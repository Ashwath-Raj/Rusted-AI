//! Native Tao + Wry desktop window shell hosting the startup splash and Control Room.
//!
//! Creates the main OS window immediately on launch with an industrial matte-graphite
//! startup splash, runs [`ApplicationRuntime::start_interruptible`] asynchronously on the
//! Tokio runtime without blocking the Tao/GTK event loop, and transitions the existing
//! WebView seamlessly to the loopback Control Room once ready.

use anyhow::Context;
use serde::Deserialize;
use std::net::SocketAddr;
use std::path::PathBuf;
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
    RuntimeReady { control_room_url: String },
    RetryStartup,
    QuitApp,
    OpenDetachedVm,
    CloseDetachedVm,
    SetFullscreen { target: String, fullscreen: bool },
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
    let signal = {
        let _entered = tokio_rt.enter();
        crate::shutdown_signal()?
    };
    tokio_rt.spawn(async move {
        signal.await;
        let _ = sig_proxy.send_event(DesktopEvent::ShutdownRequested);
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

    let mut worker = Some(spawn_background_startup(
        config_path.clone(),
        &tokio_rt,
        &proxy,
        app_t0,
    ));

    let mut detached_vm: Option<(Window, WebView)> = None;
    let mut main_window_opt: Option<Window> = Some(main_window);
    let mut main_webview_opt: Option<WebView> = Some(main_webview);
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
                control_room_url,
            }) => {
                vm_window_url = Some(format!("{control_room_url}vm-window"));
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
                if worker.as_ref().is_some_and(|w| w.task.is_finished()) {
                    info!("operator requested startup retry");
                    worker = Some(spawn_background_startup(
                        config_path.clone(), &tokio_rt, &proxy, Instant::now(),
                    ));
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
                if let Some(worker) = worker.take() {
                    let _ = worker.stop.send(());
                    if let Err(err) = tokio_rt.block_on(worker.task) {
                        error!(error = %err, "desktop runtime worker failed");
                    }
                }
            }
            _ => {}
        }
    });
}

// The worker owns the runtime until the event loop has requested shutdown.
// A queued RuntimeReady notification must never be the sole owner of a VM.
struct DesktopWorker {
    stop: tokio::sync::oneshot::Sender<()>,
    task: tokio::task::JoinHandle<()>,
}

fn spawn_background_startup(
    config_path: Option<PathBuf>,
    tokio_rt: &tokio::runtime::Runtime,
    proxy: &EventLoopProxy<DesktopEvent>,
    t0: Instant,
) -> DesktopWorker {
    let tx_proxy = proxy.clone();
    let (stop, stop_rx) = tokio::sync::oneshot::channel();
    let task = tokio_rt.spawn(async move {
        let observer = |ev: StartupEvent| {
            let _ = tx_proxy.send_event(DesktopEvent::StartupProgress(ev));
        };
        let mut shutdown = std::pin::pin!(async { let _ = stop_rx.await; });
        let runtime = match ApplicationRuntime::start_interruptible(
            config_path.as_deref(), &observer, &mut shutdown,
        ).await {
            Ok(Some(runtime)) => runtime,
            Ok(None) => return,
            Err(err) => {
                error!(error = %err, "background runtime startup failed");
                return;
            }
        };
        let bind_addr = runtime.api_handler().bind_config().socket_addr();
        let state = runtime.control_room_app_state();
        let server = tokio::spawn(async move {
            if let Err(err) = rusted_api::serve_control_room(state).await {
                error!(error = %err, "Control Room Axum server exited with error");
            }
        });

        let ready = tokio::task::spawn_blocking(move || {
            wait_for_loopback_ready(bind_addr, Duration::from_secs(10))
        });
        tokio::select! {
            () = &mut shutdown => {}
            result = ready => {
                match result.context("readiness check task failed").and_then(|result| result) {
                    Ok(()) => {
                        let total_ms = t0.elapsed().as_millis() as u64;
                        for status in [StartupEventStatus::Started, StartupEventStatus::Completed] {
                            let mut ev = StartupEvent::new(StartupStage::Ready, status);
                            ev.elapsed_ms = Some(total_ms);
                            observer(ev);
                        }
                        info!(total_startup_ms = total_ms, %bind_addr, "time_to_control_room_ms recorded; Control Room ready");
                        if tx_proxy.send_event(DesktopEvent::RuntimeReady {
                            control_room_url: format!("http://{bind_addr}/"),
                        }).is_ok() {
                            shutdown.await;
                        }
                    }
                    Err(err) => {
                        let mut fail = StartupEvent::new(StartupStage::InitializingControlRoom, StartupEventStatus::Failed);
                        fail.error = Some(err.to_string());
                        observer(fail);
                    }
                }
            }
        }
        server.abort();
        let _ = server.await;
        if let Err(err) = runtime.shutdown().await {
            error!(error = %err, "error during desktop runtime shutdown");
        }
    });
    DesktopWorker { stop, task }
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
