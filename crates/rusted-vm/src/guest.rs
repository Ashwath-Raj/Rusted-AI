//! Typed guest runtime interface consumed by `rusted-tools`.
//!
//! Exposes high-level, bounded guest operations without leaking raw QMP commands,
//! Unix socket paths, or SSH/management credentials.

use crate::display_observer::DisplayChangeReason;
use crate::error::VmError;
use rusted_types::ImageInput;
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::time::Duration;
use tokio::sync::{mpsc, watch};

/// Boxed `Send` future returned by [`GuestRuntimeClient`] methods.
pub type VmFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Mouse button identifier for [`GuiAction::Click`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    /// Primary left mouse button.
    Left,
    /// Secondary right mouse button.
    Right,
    /// Middle mouse button.
    Middle,
}

/// Typed GUI input action executed inside the Ubuntu guest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GuiAction {
    /// Move pointer to absolute screen coordinates.
    Move {
        /// Horizontal pixel coordinate.
        x: i32,
        /// Vertical pixel coordinate.
        y: i32,
    },
    /// Click a mouse button at absolute screen coordinates.
    Click {
        /// Mouse button to click.
        button: MouseButton,
        /// Horizontal pixel coordinate.
        x: i32,
        /// Vertical pixel coordinate.
        y: i32,
    },
    /// Double-click a mouse button at absolute screen coordinates.
    DoubleClick {
        /// Mouse button to double-click.
        button: MouseButton,
        /// Horizontal pixel coordinate.
        x: i32,
        /// Vertical pixel coordinate.
        y: i32,
    },
    /// Press, drag, and release a mouse button between two screen coordinates.
    Drag {
        /// Mouse button to hold while dragging.
        button: MouseButton,
        /// Starting horizontal pixel coordinate.
        from_x: i32,
        /// Starting vertical pixel coordinate.
        from_y: i32,
        /// Ending horizontal pixel coordinate.
        to_x: i32,
        /// Ending vertical pixel coordinate.
        to_y: i32,
    },
    /// Type UTF-8 text into the currently focused guest window.
    TypeText {
        /// Text payload to type.
        text: String,
    },
    /// Press a named key or key combination (for example `"Return"` or `"ctrl+c"`).
    KeyPress {
        /// Key identifier.
        key: String,
    },
    /// Press an explicit chord/hotkey sequence (for example `["ctrl", "l"]`).
    Hotkey {
        /// Ordered key sequence combined with `+`.
        keys: Vec<String>,
    },
    /// Scroll the mouse wheel at the current pointer location.
    Scroll {
        /// Horizontal scroll delta.
        dx: i32,
        /// Vertical scroll delta.
        dy: i32,
    },
}

/// Typed request to execute a command inside the unprivileged guest environment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestExecRequest {
    /// Executable path or command name inside the guest.
    pub program: String,
    /// Explicit argument vector (no shell interpolation).
    pub args: Vec<String>,
    /// Optional working directory inside the guest.
    pub working_dir: Option<String>,
    /// Maximum combined stdout/stderr bytes to capture.
    pub max_output_bytes: usize,
}

/// Structured result of executing a command inside the guest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestExecResponse {
    /// Process exit code returned by the guest command.
    pub exit_code: i32,
    /// Captured standard output (bounded by `max_output_bytes`).
    pub stdout: String,
    /// Captured standard error (bounded by `max_output_bytes`).
    pub stderr: String,
    /// Whether stdout or stderr was truncated at `max_output_bytes`.
    pub truncated: bool,
}

/// Current external network egress state of the guest VM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum NetworkEgressState {
    /// External egress is disabled (baseline default).
    #[default]
    Disabled,
    /// External egress is enabled under an explicitly approved capability profile.
    Enabled {
        /// Approved network profile identifier.
        profile_id: String,
    },
}

/// Narrow typed interface consumed by `rusted-tools` to operate the guest VM.
///
/// Implementations own QMP and private guest-channel transport details internally.
pub trait GuestRuntimeClient: Send + Sync {
    /// Verify the project helper and an unprivileged guest login with no
    /// project contents, profile names, commands or destination in the probe.
    /// For a network capability also confirm timed access is supported.
    fn check_project_account(
        &self,
        _timeout: Duration,
        _requires_lease: bool,
    ) -> VmFuture<'_, Result<(), VmError>> {
        Box::pin(async { Err(VmError::NotImplemented) })
    }

    /// Enable a project lease with independent, crash-safe expiry.
    fn begin_project_lease(&self, _id: &str, _seconds: u64) -> Result<(), VmError> {
        Err(VmError::NotImplemented)
    }
    /// Start a scoped, interactive operator session. This is not a project run.
    fn begin_manual_lease(&self, _owner: &str, _seconds: u64) -> Result<(), VmError> {
        Err(VmError::NotImplemented)
    }
    /// Extend an active, matching operator scope. Never restore an expired lease.
    fn renew_manual_lease(&self, _id: &str, _seconds: u64) -> Result<(), VmError> {
        Err(VmError::NotImplemented)
    }
    /// Bind a separately approved web operation without changing the firewall.
    fn bind_session_web(&self, _owner: &str, _run: &str, _seconds: u64) -> Result<(), VmError> {
        Err(VmError::NotImplemented)
    }
    /// Withdraw only the matching browser operation's authority.
    fn unbind_session_web(&self, _owner: &str, _run: &str) -> Result<(), VmError> {
        Err(VmError::NotImplemented)
    }
    /// Issue one typed, visible guest browser interaction.
    fn website(
        &self,
        _request: rusted_types::web::BrowserStep,
        _timeout: Duration,
    ) -> VmFuture<'_, Result<rusted_types::web::PageState, VmError>> {
        Box::pin(async { Err(VmError::NotImplemented) })
    }
    /// Run or reconcile a bounded project process through the guest agent.
    fn project_process(
        &self,
        _request: rusted_types::project::GuestProcess,
        _timeout: Duration,
    ) -> VmFuture<'_, Result<rusted_types::project::ProcessState, VmError>> {
        Box::pin(async { Err(VmError::NotImplemented) })
    }

    /// Probe the actual host firewall separately from the cached guest state.
    fn verify_project_egress(&self, _enabled: bool) -> Result<(), VmError> {
        Err(VmError::NotImplemented)
    }

    /// Captures a bounded guest screenshot as a typed [`ImageInput`].
    fn capture_screenshot(
        &self,
        max_bytes: usize,
        timeout: Duration,
    ) -> VmFuture<'_, Result<ImageInput, VmError>>;

    /// Dispatches a typed GUI input action to the guest.
    fn send_gui_action(
        &self,
        action: &GuiAction,
        timeout: Duration,
    ) -> VmFuture<'_, Result<(), VmError>>;

    /// Executes a typed, bounded command inside the unprivileged guest.
    fn exec_guest_command(
        &self,
        req: &GuestExecRequest,
        timeout: Duration,
    ) -> VmFuture<'_, Result<GuestExecResponse, VmError>>;

    /// Reads one bounded file through the confined guest agent.
    fn read_file(
        &self,
        _path: String,
        _max_bytes: usize,
        _timeout: Duration,
    ) -> VmFuture<'_, Result<Vec<u8>, VmError>> {
        Box::pin(async { Err(VmError::NotImplemented) })
    }

    /// Writes one file and requires an acknowledgement for every byte.
    fn write_file(
        &self,
        _path: String,
        _contents: Vec<u8>,
        _create_parents: bool,
        _timeout: Duration,
    ) -> VmFuture<'_, Result<(), VmError>> {
        Box::pin(async { Err(VmError::NotImplemented) })
    }

    /// Transfers staged task files from a host staging directory into the guest workspace.
    fn transfer_to_guest(
        &self,
        staging_dir: &Path,
        guest_dest: &str,
        timeout: Duration,
    ) -> VmFuture<'_, Result<(), VmError>>;

    /// Transfers guest-modified files from the guest workspace to a host return directory.
    fn transfer_from_guest(
        &self,
        guest_src: &str,
        return_dir: &Path,
        timeout: Duration,
    ) -> VmFuture<'_, Result<(), VmError>>;

    /// Returns the guest's current external network egress state.
    fn egress_state(&self) -> NetworkEgressState;

    /// Updates the task-scoped external network egress state (revoked on task termination).
    fn set_egress_state(&self, _state: NetworkEgressState) {}

    /// Fallibly updates both the host-side network egress firewall (when attached) and
    /// the guest transport egress state, failing closed if host enforcement fails.
    fn try_set_egress_state(&self, state: NetworkEgressState) -> Result<(), VmError> {
        self.set_egress_state(state);
        Ok(())
    }

    /// Returns `true` when this runtime client enforces egress at the host firewall layer.
    fn is_host_firewall_enforced(&self) -> bool {
        false
    }

    /// Starts a long-lived, authenticated guest display-change subscription cancelled by `cancel`.
    fn subscribe_display_changes(
        &self,
        _cancel: watch::Receiver<bool>,
    ) -> VmFuture<'_, Result<DisplayObserverSubscription, VmError>> {
        Box::pin(async { Err(VmError::NotImplemented) })
    }

    /// Reads the current X11 clipboard text inside the guest display (`DISPLAY=:0`).
    fn read_clipboard(
        &self,
        _max_bytes: usize,
        _timeout: Duration,
    ) -> VmFuture<'_, Result<String, VmError>> {
        Box::pin(async { Err(VmError::NotImplemented) })
    }

    /// Writes UTF-8 text to the X11 clipboard inside the guest display (`DISPLAY=:0`).
    fn write_clipboard(
        &self,
        _text: &str,
        _timeout: Duration,
    ) -> VmFuture<'_, Result<(), VmError>> {
        Box::pin(async { Err(VmError::NotImplemented) })
    }

    /// Probes the installed `brave-browser --version` inside the isolated guest VM.
    fn probe_brave_version(&self, _timeout: Duration) -> VmFuture<'_, Result<String, VmError>> {
        Box::pin(async { Err(VmError::NotImplemented) })
    }
}

/// Live connection state of the event-driven guest display observer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplayStreamStatus {
    /// Observer is disconnected or VM is stopped.
    Disconnected,
    /// Establishing the authenticated guest observer stream.
    Connecting,
    /// Receiving live X11 DAMAGE notifications from the guest display.
    Live,
    /// Observer disconnected unexpectedly; attempting bounded reconnect while VM is healthy.
    Reconnecting,
    /// Guest display observer binary or X11 DAMAGE extension is unavailable.
    Unavailable,
}

/// Compact typed notification emitted when the guest X11 display changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayChangeNotification {
    /// Monotonic observer sequence number.
    pub seq: u64,
    /// Current guest display width in pixels.
    pub width: u32,
    /// Current guest display height in pixels.
    pub height: u32,
    /// Cause of the display change.
    pub reason: DisplayChangeReason,
}

/// Events yielded by [`DisplayObserverSubscription`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisplayObserverEvent {
    /// Observer stream status transition.
    Status {
        /// Current stream state.
        status: DisplayStreamStatus,
        /// Optional non-secret diagnostic detail.
        detail: Option<String>,
    },
    /// Guest X11 display changed; host should capture a QMP screenshot.
    DisplayChanged(DisplayChangeNotification),
}

/// Active guest display-change subscription. Dropping it cancels and aborts the
/// underlying observer task cleanly without leaking child SSH processes.
pub struct DisplayObserverSubscription {
    /// Receiver for typed display-change and status events.
    pub rx: mpsc::Receiver<DisplayObserverEvent>,
    cancel_tx: watch::Sender<bool>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl DisplayObserverSubscription {
    /// Constructs a [`DisplayObserverSubscription`] from its channel, cancel sender, and handle.
    #[must_use]
    pub fn new(
        rx: mpsc::Receiver<DisplayObserverEvent>,
        cancel_tx: watch::Sender<bool>,
        task: tokio::task::JoinHandle<()>,
    ) -> Self {
        Self {
            rx,
            cancel_tx,
            task: Some(task),
        }
    }

    /// Gracefully signals cancellation and aborts the observer task if still running.
    pub fn cancel(&mut self) {
        let _ = self.cancel_tx.send(true);
        if let Some(handle) = self.task.take() {
            handle.abort();
        }
    }
}

impl Drop for DisplayObserverSubscription {
    fn drop(&mut self) {
        self.cancel();
    }
}
