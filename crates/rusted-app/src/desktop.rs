//! Native Tao + Wry desktop window shell hosting the startup splash and Control Room.
//!
//! Creates the main OS window immediately on launch with an industrial matte-graphite
//! startup splash, runs [`ApplicationRuntime::start_with_observer`] asynchronously on the
//! Tokio runtime without blocking the Tao/GTK event loop, and transitions the existing
//! WebView seamlessly to the loopback Control Room once ready.

use anyhow::Context;
use serde::Deserialize;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
#[cfg(target_os = "linux")]
use tao::platform::unix::WindowExtUnix;
use tao::window::{Fullscreen, Window, WindowBuilder, WindowId};
use tracing::{error, info, warn};
use wry::{WebContext, WebView, WebViewBuilder};
#[cfg(target_os = "linux")]
use wry::{WebViewBuilderExtUnix, WebViewExtUnix};

use crate::splash::render_splash_html;
use crate::{ApplicationRuntime, StartupEvent, StartupEventStatus, StartupStage};

enum DesktopEvent {
    StartupProgress(StartupEvent),
    RuntimeReady {
        runtime: Box<ApplicationRuntime>,
        control_room_url: String,
    },
    RetryStartup,
    QuitApp,
    OpenDetachedVm,
    CloseDetachedVm,
    SetFullscreen {
        target: String,
        fullscreen: bool,
    },
    ScreenshotCaptured(String),
    RunMainScript(String),
    ResizeDetachedVm(f64, f64),
    ShutdownRequested,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum IpcMessage {
    RetryStartup,
    QuitApp,
    DetachVm,
    RestoreVm,
    ToggleFullscreen {
        #[serde(default)]
        window: String,
        fullscreen: bool,
    },
    ScreenshotCaptured {
        screenshot_id: String,
    },
}

/// Waits until the loopback Control Room TCP listener accepts connections.
pub fn wait_for_loopback_ready(addr: SocketAddr, timeout: Duration) -> anyhow::Result<()> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    anyhow::bail!("timed out waiting for Control Room loopback listener on {addr}")
}

/// Launches the native Tao + Wry window immediately with the startup splash,
/// initializes [`ApplicationRuntime`] asynchronously on `tokio_rt`, and transitions
/// the same window into the Control Room once ready.
pub fn run_desktop_with_splash(
    config_path: Option<PathBuf>,
    tokio_rt: tokio::runtime::Runtime,
) -> anyhow::Result<()> {
    let app_t0 = Instant::now();
    info!("native desktop startup began");

    let event_loop = EventLoopBuilder::<DesktopEvent>::with_user_event().build();
    let proxy: EventLoopProxy<DesktopEvent> = event_loop.create_proxy();

    let sig_proxy = proxy.clone();
    tokio_rt.spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            let _ = sig_proxy.send_event(DesktopEvent::ShutdownRequested);
        }
    });

    let mut web_context = WebContext::default();

    let main_window = WindowBuilder::new()
        .with_title("RUSTED AI — Autonomous Operations Console")
        .with_inner_size(LogicalSize::new(1536.0_f64, 1024.0_f64))
        .with_min_inner_size(LogicalSize::new(800.0_f64, 600.0_f64))
        .build(&event_loop)
        .context("failed creating main native desktop window")?;
    let main_window_id: WindowId = main_window.id();

    let splash_html = render_splash_html(rusted_ui::RUSTED_AI_MARK_SVG);
    let main_proxy = proxy.clone();
    let main_builder = WebViewBuilder::with_web_context(&mut web_context)
        .with_background_color((11, 17, 24, 255))
        .with_html(splash_html)
        .with_ipc_handler(move |req| {
            handle_ipc(&main_proxy, req.body());
        });
    let main_webview = build_webview("main", main_builder, &main_window)
        .context("failed creating main WebKitGTK WebView")?;

    let time_to_window_ms = app_t0.elapsed().as_millis() as u64;
    info!(
        time_to_native_window_ms = time_to_window_ms,
        "native Tao/Wry splash window visible"
    );

    let init_in_flight = Arc::new(AtomicBool::new(false));
    spawn_background_startup(
        config_path.clone(),
        &tokio_rt,
        &proxy,
        &init_in_flight,
        app_t0,
    );

    let mut detached_vm: Option<(Window, WebView)> = None;
    let mut main_window_opt: Option<Window> = Some(main_window);
    let mut main_webview_opt: Option<WebView> = Some(main_webview);
    let mut runtime_opt: Option<ApplicationRuntime> = None;
    let mut vm_window_url: Option<String> = None;

    event_loop.run(move |event, event_loop_target, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::UserEvent(DesktopEvent::StartupProgress(ev)) => {
                if let Some(ref view) = main_webview_opt
                    && let Ok(json) = serde_json::to_string(&ev)
                {
                    let script = format!(
                        "window.__rustedSplashUpdate && window.__rustedSplashUpdate({json});"
                    );
                    let _ = view.evaluate_script(&script);
                }
            }
            Event::UserEvent(DesktopEvent::RuntimeReady {
                runtime,
                control_room_url,
            }) => {
                vm_window_url = Some(format!("{control_room_url}vm-window"));
                runtime_opt = Some(*runtime);
                if let Some(ref view) = main_webview_opt {
                    info!(url = %control_room_url, "transitioning native WebView from splash to Control Room");
                    if let Err(err) = view.load_url(&control_room_url) {
                        error!(error = %err, "failed navigating WebView to Control Room");
                    }
                }
                if std::env::var("RUSTED_AI_NATIVE_SMOKE").as_deref() == Ok("1") {
                    spawn_native_smoke_driver(&tokio_rt, &proxy);
                }
            }
            Event::UserEvent(DesktopEvent::RetryStartup) => {
                if !init_in_flight.load(Ordering::Acquire) && runtime_opt.is_none() {
                    info!("operator requested startup retry");
                    spawn_background_startup(
                        config_path.clone(),
                        &tokio_rt,
                        &proxy,
                        &init_in_flight,
                        Instant::now(),
                    );
                }
            }
            Event::UserEvent(DesktopEvent::QuitApp)
            | Event::UserEvent(DesktopEvent::ShutdownRequested) => {
                *control_flow = ControlFlow::Exit;
            }
            Event::UserEvent(DesktopEvent::OpenDetachedVm) => {
                let Some(ref vm_url) = vm_window_url else {
                    warn!("cannot detach VM window before Control Room is ready");
                    return;
                };
                if let Some((ref win, _)) = detached_vm {
                    win.set_focus();
                    return;
                }
                match WindowBuilder::new()
                    .with_title("RUSTED AI — Detached VM Display")
                    .with_inner_size(LogicalSize::new(960.0_f64, 640.0_f64))
                    .with_min_inner_size(LogicalSize::new(480.0_f64, 360.0_f64))
                    .build(event_loop_target)
                {
                    Ok(vm_win) => {
                        let vm_proxy = proxy.clone();
                        let vm_builder = WebViewBuilder::with_web_context(&mut web_context)
                            .with_background_color((11, 17, 24, 255))
                            .with_url(vm_url)
                            .with_ipc_handler(move |req| {
                                handle_ipc(&vm_proxy, req.body());
                            });
                        match build_webview("detached_vm", vm_builder, &vm_win) {
                            Ok(vm_view) => {
                                info!("opened detached native VM window");
                                detached_vm = Some((vm_win, vm_view));
                            }
                            Err(err) => {
                                error!(error = %err, "failed creating detached VM WebView");
                            }
                        }
                    }
                    Err(err) => {
                        error!(error = %err, "failed creating detached VM window");
                    }
                }
            }
            Event::UserEvent(DesktopEvent::CloseDetachedVm) => {
                if detached_vm.take().is_some() {
                    info!("closed detached native VM window; restored to main console");
                    if let Some(ref view) = main_webview_opt {
                        let _ = view.evaluate_script(
                            "window.__rustedNotifyVmRestored && window.__rustedNotifyVmRestored();",
                        );
                    }
                }
            }
            Event::UserEvent(DesktopEvent::SetFullscreen { target, fullscreen }) => {
                let fs = fullscreen.then_some(Fullscreen::Borderless(None));
                if target == "vm" {
                    if let Some((ref win, _)) = detached_vm {
                        win.set_fullscreen(fs);
                    }
                } else if let Some(ref win) = main_window_opt {
                    win.set_fullscreen(fs);
                }
            }
            Event::UserEvent(DesktopEvent::ScreenshotCaptured(shot_id)) => {
                let safe_id: String = shot_id
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                    .collect();
                let script = format!(
                    "window.__rustedNotifyScreenshotCaptured && window.__rustedNotifyScreenshotCaptured('{safe_id}');"
                );
                if let Some(ref view) = main_webview_opt {
                    let _ = view.evaluate_script(&script);
                }
                if let Some((_, ref view)) = detached_vm {
                    let _ = view.evaluate_script(&script);
                }
            }
            Event::UserEvent(DesktopEvent::RunMainScript(script)) => {
                if let Some(ref view) = main_webview_opt {
                    let _ = view.evaluate_script(&script);
                }
            }
            Event::UserEvent(DesktopEvent::ResizeDetachedVm(w, h)) => {
                if let Some((ref win, _)) = detached_vm {
                    win.set_inner_size(LogicalSize::new(w, h));
                    info!(width = w, height = h, "resized detached native VM window");
                }
            }
            Event::WindowEvent {
                window_id,
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if window_id == main_window_id {
                    info!("main native window closed; shutting down RUSTED AI");
                    *control_flow = ControlFlow::Exit;
                } else if detached_vm
                    .as_ref()
                    .is_some_and(|(win, _)| win.id() == window_id)
                {
                    detached_vm.take();
                    info!("detached VM window closed by operator; notified main console");
                    if let Some(ref view) = main_webview_opt {
                        let _ = view.evaluate_script(
                            "window.__rustedNotifyVmRestored && window.__rustedNotifyVmRestored();",
                        );
                    }
                }
            }
            Event::LoopDestroyed => {
                detached_vm.take();
                main_webview_opt.take();
                main_window_opt.take();
                shutdown_runtime(&tokio_rt, &mut runtime_opt);
            }
            _ => {}
        }
    });
}

fn spawn_background_startup(
    config_path: Option<PathBuf>,
    tokio_rt: &tokio::runtime::Runtime,
    proxy: &EventLoopProxy<DesktopEvent>,
    init_in_flight: &Arc<AtomicBool>,
    t0: Instant,
) {
    if init_in_flight.swap(true, Ordering::AcqRel) {
        return;
    }
    let in_flight = Arc::clone(init_in_flight);
    let tx_proxy = proxy.clone();

    tokio_rt.spawn(async move {
        let obs_proxy = tx_proxy.clone();
        let observer = move |ev: StartupEvent| {
            let _ = obs_proxy.send_event(DesktopEvent::StartupProgress(ev));
        };

        let result =
            ApplicationRuntime::start_with_observer(config_path.as_deref(), &observer).await;
        match result {
            Ok(runtime) => {
                let bind_addr = runtime.api_handler().bind_config().socket_addr();
                let state = rusted_api::AppState::new(runtime.api_handler())
                    .with_control_room_css(rusted_ui::CONTROL_ROOM_CSS)
                    .with_control_room_js(rusted_ui::CONTROL_ROOM_JS)
                    .with_brand_mark_svg(rusted_ui::RUSTED_AI_MARK_SVG)
                    .with_browser_credentials(
                        runtime.session_token_for_desktop().to_string(),
                        runtime.csrf_token_for_desktop().to_string(),
                    );
                tokio::spawn(async move {
                    if let Err(err) = rusted_api::serve_control_room(state).await {
                        error!(error = %err, "Control Room Axum server exited with error");
                    }
                });

                let ready_res = tokio::task::spawn_blocking(move || {
                    wait_for_loopback_ready(bind_addr, Duration::from_secs(10))
                })
                .await;

                match ready_res {
                    Ok(Ok(())) => {
                        let total_ms = t0.elapsed().as_millis() as u64;
                        let mut ev_ready =
                            StartupEvent::new(StartupStage::Ready, StartupEventStatus::Started);
                        ev_ready.elapsed_ms = Some(total_ms);
                        observer(ev_ready);
                        let mut ev_done =
                            StartupEvent::new(StartupStage::Ready, StartupEventStatus::Completed);
                        ev_done.elapsed_ms = Some(total_ms);
                        observer(ev_done);
                        info!(
                            total_startup_ms = total_ms,
                            bind_addr = %bind_addr,
                            "time_to_control_room_ms recorded; Control Room ready"
                        );
                        in_flight.store(false, Ordering::Release);
                        let _ =
                            proxy_send_ready(&tx_proxy, runtime, format!("http://{bind_addr}/"));
                    }
                    Ok(Err(err)) => {
                        let mut fail = StartupEvent::new(
                            StartupStage::InitializingControlRoom,
                            StartupEventStatus::Failed,
                        );
                        fail.error = Some(err.to_string());
                        observer(fail);
                        let _ = runtime.shutdown().await;
                        in_flight.store(false, Ordering::Release);
                    }
                    Err(err) => {
                        let mut fail = StartupEvent::new(
                            StartupStage::InitializingControlRoom,
                            StartupEventStatus::Failed,
                        );
                        fail.error = Some(format!("readiness check task failed: {err}"));
                        observer(fail);
                        let _ = runtime.shutdown().await;
                        in_flight.store(false, Ordering::Release);
                    }
                }
            }
            Err(err) => {
                error!(error = %err, "background runtime startup failed");
                in_flight.store(false, Ordering::Release);
            }
        }
    });
}

fn proxy_send_ready(
    proxy: &EventLoopProxy<DesktopEvent>,
    runtime: ApplicationRuntime,
    control_room_url: String,
) -> Result<(), String> {
    proxy
        .send_event(DesktopEvent::RuntimeReady {
            runtime: Box::new(runtime),
            control_room_url,
        })
        .map_err(|_| "desktop event loop closed".to_string())
}

fn spawn_native_smoke_driver(
    tokio_rt: &tokio::runtime::Runtime,
    proxy: &EventLoopProxy<DesktopEvent>,
) {
    let smoke_proxy = proxy.clone();
    tokio_rt.spawn(async move {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let _ = smoke_proxy.send_event(DesktopEvent::RunMainScript(
            "document.getElementById('vm-capture-btn')?.click();".to_string(),
        ));
        tokio::time::sleep(Duration::from_secs(2)).await;
        let _ = smoke_proxy.send_event(DesktopEvent::RunMainScript(
            "document.getElementById('vm-detach-btn')?.click();".to_string(),
        ));
        tokio::time::sleep(Duration::from_secs(2)).await;
        let _ = smoke_proxy.send_event(DesktopEvent::ResizeDetachedVm(1024.0, 700.0));
        tokio::time::sleep(Duration::from_secs(2)).await;
        let _ = smoke_proxy.send_event(DesktopEvent::CloseDetachedVm);
        tokio::time::sleep(Duration::from_secs(1)).await;
        let _ = smoke_proxy.send_event(DesktopEvent::SetFullscreen {
            target: "main".to_string(),
            fullscreen: true,
        });
        tokio::time::sleep(Duration::from_secs(1)).await;
        let _ = smoke_proxy.send_event(DesktopEvent::SetFullscreen {
            target: "main".to_string(),
            fullscreen: false,
        });
        tokio::time::sleep(Duration::from_secs(1)).await;
        let _ = smoke_proxy.send_event(DesktopEvent::ShutdownRequested);
    });
}

fn build_webview(
    label: &str,
    builder: WebViewBuilder<'_>,
    window: &Window,
) -> anyhow::Result<WebView> {
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::{ContainerExt, WidgetExt};
        use webkit2gtk::{HardwareAccelerationPolicy, SettingsExt, WebViewExt};

        let vbox = window
            .default_vbox()
            .context("tao window missing GTK default_vbox")?;
        let view = builder.build_gtk(vbox).map_err(anyhow::Error::from)?;
        let gtk_view = view.webview();

        if let Some(settings) = WebViewExt::settings(&gtk_view) {
            settings.set_hardware_acceleration_policy(HardwareAccelerationPolicy::Never);
            info!(
                window = label,
                "configured WebKitGTK HardwareAccelerationPolicy::Never for reliable Wayland/X11 rendering"
            );
        }

        gtk_view.set_hexpand(true);
        gtk_view.set_vexpand(true);
        gtk_view.show_all();
        vbox.show_all();

        let alloc = gtk_view.allocation();
        info!(
            window = label,
            vbox_children = vbox.children().len(),
            visible = gtk_view.is_visible(),
            realized = gtk_view.is_realized(),
            mapped = gtk_view.is_mapped(),
            alloc_width = alloc.width(),
            alloc_height = alloc.height(),
            "GTK WebView widget hierarchy initialized"
        );

        let size_label = label.to_string();
        gtk_view.connect_size_allocate(move |w, rect| {
            info!(
                window = %size_label,
                alloc_width = rect.width(),
                alloc_height = rect.height(),
                visible = w.is_visible(),
                mapped = w.is_mapped(),
                "GTK WebView size-allocate"
            );
        });

        let load_label = label.to_string();
        gtk_view.connect_load_changed(move |w, event| {
            info!(
                window = %load_label,
                event = ?event,
                uri = ?w.uri(),
                "WebKitGTK load-changed"
            );
        });

        let err_label = label.to_string();
        gtk_view.connect_load_failed(move |_w, _event, uri, err| {
            error!(
                window = %err_label,
                uri = uri,
                error = %err,
                "WebKitGTK load-failed"
            );
            false
        });

        Ok(view)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = label;
        builder.build(window).map_err(anyhow::Error::from)
    }
}

fn handle_ipc(proxy: &EventLoopProxy<DesktopEvent>, body: &str) {
    match serde_json::from_str::<IpcMessage>(body) {
        Ok(IpcMessage::RetryStartup) => {
            let _ = proxy.send_event(DesktopEvent::RetryStartup);
        }
        Ok(IpcMessage::QuitApp) => {
            let _ = proxy.send_event(DesktopEvent::QuitApp);
        }
        Ok(IpcMessage::DetachVm) => {
            let _ = proxy.send_event(DesktopEvent::OpenDetachedVm);
        }
        Ok(IpcMessage::RestoreVm) => {
            let _ = proxy.send_event(DesktopEvent::CloseDetachedVm);
        }
        Ok(IpcMessage::ToggleFullscreen { window, fullscreen }) => {
            let _ = proxy.send_event(DesktopEvent::SetFullscreen {
                target: window,
                fullscreen,
            });
        }
        Ok(IpcMessage::ScreenshotCaptured { screenshot_id }) => {
            let _ = proxy.send_event(DesktopEvent::ScreenshotCaptured(screenshot_id));
        }
        Err(err) => {
            warn!(error = %err, "ignored malformed desktop IPC message");
        }
    }
}

fn shutdown_runtime(
    tokio_rt: &tokio::runtime::Runtime,
    runtime_opt: &mut Option<ApplicationRuntime>,
) {
    if let Some(rt) = runtime_opt.take()
        && let Err(err) = tokio_rt.block_on(rt.shutdown())
    {
        error!(error = %err, "error during desktop runtime shutdown");
    }
}
