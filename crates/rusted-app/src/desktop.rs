//! Native Tao + Wry desktop window shell hosting the loopback Control Room.
//!
//! Launches the main Autonomous Operations Console in a native OS window and
//! supports detaching the Live VM view into an independently resizable second
//! native OS window sharing the same WebKitGTK `WebContext` (and `HttpOnly`
//! session cookie).

use anyhow::Context;
use serde::Deserialize;
use std::net::SocketAddr;
use std::time::{Duration, Instant};
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
#[cfg(target_os = "linux")]
use tao::platform::unix::WindowExtUnix;
use tao::window::{Fullscreen, Window, WindowBuilder, WindowId};
use tracing::{error, info, warn};
#[cfg(target_os = "linux")]
use wry::WebViewBuilderExtUnix;
use wry::{WebContext, WebView, WebViewBuilder};

use crate::ApplicationRuntime;

#[derive(Debug, Clone)]
enum DesktopEvent {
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

/// Runs the native Tao + Wry desktop event loop on the main thread until the
/// main window is closed or a shutdown signal arrives, then shuts down the
/// Tokio-backed [`ApplicationRuntime`].
pub fn run_desktop_shell(
    bind_addr: SocketAddr,
    tokio_rt: tokio::runtime::Runtime,
    runtime: ApplicationRuntime,
) -> anyhow::Result<()> {
    let base_url = format!("http://{bind_addr}");
    let main_url = format!("{base_url}/");
    let vm_url = format!("{base_url}/vm-window");

    let event_loop = EventLoopBuilder::<DesktopEvent>::with_user_event().build();
    let proxy: EventLoopProxy<DesktopEvent> = event_loop.create_proxy();

    // Forward Ctrl+C into the Tao event loop so terminal signals shut down cleanly.
    let sig_proxy = proxy.clone();
    tokio_rt.spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            let _ = sig_proxy.send_event(DesktopEvent::ShutdownRequested);
        }
    });

    if std::env::var("RUSTED_AI_NATIVE_SMOKE").as_deref() == Ok("1") {
        let smoke_proxy = proxy.clone();
        tokio_rt.spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            let _ = smoke_proxy.send_event(DesktopEvent::RunMainScript(
                "document.getElementById('vm-capture-btn')?.click();".to_string(),
            ));
            tokio::time::sleep(Duration::from_secs(2)).await;
            let _ = smoke_proxy.send_event(DesktopEvent::RunMainScript(
                "document.getElementById('vm-detach-btn')?.click();".to_string(),
            ));
            tokio::time::sleep(Duration::from_secs(2)).await;
            let _ = smoke_proxy.send_event(DesktopEvent::ResizeDetachedVm(1024.0, 700.0));
            tokio::time::sleep(Duration::from_secs(5)).await;
            let _ = smoke_proxy.send_event(DesktopEvent::CloseDetachedVm);
            tokio::time::sleep(Duration::from_secs(1)).await;
            let _ = smoke_proxy.send_event(DesktopEvent::RunMainScript(
                "document.getElementById('vm-detach-btn')?.click();".to_string(),
            ));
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

    let mut web_context = WebContext::default();

    let main_window = WindowBuilder::new()
        .with_title("RUSTED AI — Autonomous Operations Console")
        .with_inner_size(LogicalSize::new(1536.0_f64, 1024.0_f64))
        .with_min_inner_size(LogicalSize::new(800.0_f64, 600.0_f64))
        .build(&event_loop)
        .context("failed creating main native desktop window")?;
    let main_window_id: WindowId = main_window.id();

    let main_proxy = proxy.clone();
    let main_builder = WebViewBuilder::with_web_context(&mut web_context)
        .with_url(&main_url)
        .with_ipc_handler(move |req| {
            handle_ipc(&main_proxy, req.body());
        });
    let main_webview = build_webview(main_builder, &main_window)
        .context("failed creating main WebKitGTK WebView")?;

    let mut detached_vm: Option<(Window, WebView)> = None;
    let mut main_window_opt: Option<Window> = Some(main_window);
    let mut main_webview_opt: Option<WebView> = Some(main_webview);
    let mut runtime_opt: Option<ApplicationRuntime> = Some(runtime);

    info!(url = %main_url, "native Tao/Wry desktop Control Room launched");

    event_loop.run(move |event, event_loop_target, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::UserEvent(DesktopEvent::OpenDetachedVm) => {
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
                            .with_url(&vm_url)
                            .with_ipc_handler(move |req| {
                                handle_ipc(&vm_proxy, req.body());
                            });
                        match build_webview(vm_builder, &vm_win) {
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
            Event::UserEvent(DesktopEvent::ShutdownRequested) => {
                *control_flow = ControlFlow::Exit;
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

fn build_webview(builder: WebViewBuilder<'_>, window: &Window) -> anyhow::Result<WebView> {
    #[cfg(target_os = "linux")]
    {
        let vbox = window
            .default_vbox()
            .context("tao window missing GTK default_vbox")?;
        builder.build_gtk(vbox).map_err(anyhow::Error::from)
    }
    #[cfg(not(target_os = "linux"))]
    {
        builder.build(window).map_err(anyhow::Error::from)
    }
}

fn handle_ipc(proxy: &EventLoopProxy<DesktopEvent>, body: &str) {
    match serde_json::from_str::<IpcMessage>(body) {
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
