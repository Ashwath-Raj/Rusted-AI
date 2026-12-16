//! Narrow guest runtime backend trait consumed by [`crate::GuestToolExecutor`].
//!
//! This boundary decouples `rusted-tools` from QEMU/QMP/SSH transport internals
//! in `rusted-vm` and enables deterministic unit testing with a mock backend.

use crate::schema::{
    GuestRelativePath, GuiAction, HttpMethod, ValidatedHttpsUrl, WorkspaceRelativePath,
};
use rusted_types::ImageInput;
use rusted_vm::VmError;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

/// Object-safe future type returned by [`GuestRuntimeBackend`] methods.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Guest outbound network egress state reported by the VM runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkEgressState {
    /// Outbound guest network egress is disabled (baseline isolation default).
    Disabled,
    /// Outbound guest network egress is enabled under an explicit approved profile.
    Enabled {
        /// Active network policy profile identifier.
        profile_id: String,
    },
}

/// Discrete executable invocation sent to the unprivileged guest environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestExecRequest {
    /// Bare executable name (no shell interpolation).
    pub command: String,
    /// Discrete argument vector.
    pub args: Vec<String>,
    /// Optional guest-relative working directory.
    pub working_dir: Option<GuestRelativePath>,
    /// Maximum output bytes per stream before truncation.
    pub max_output_bytes: usize,
}

/// Structured output returned by a guest command execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestExecResponse {
    /// Process exit code.
    pub exit_code: i32,
    /// Captured standard output.
    pub stdout: String,
    /// Captured standard error.
    pub stderr: String,
    /// Whether the backend already truncated stdout or stderr.
    pub truncated: bool,
}

/// Receipt returned after writing a file inside the guest workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestWriteReceipt {
    /// Number of bytes written.
    pub bytes_written: usize,
    /// Whether missing parent directories were created.
    pub created_parents: bool,
}

/// Typed outbound HTTPS request executed inside the guest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestNetworkExecRequest {
    /// HTTP method.
    pub method: HttpMethod,
    /// Validated HTTPS URL.
    pub url: ValidatedHttpsUrl,
    /// Maximum response body size in bytes.
    pub max_response_bytes: usize,
}

/// Bounded response returned from `guest_network_request`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestNetworkResponse {
    /// HTTP status code.
    pub status_code: u16,
    /// Raw response body bytes.
    pub body: Vec<u8>,
}

/// Receipt returned after staging or copying back workspace paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceTransferReceipt {
    /// Normalized workspace-relative path.
    pub rel_path: WorkspaceRelativePath,
    /// Count of files transferred.
    pub files_transferred: usize,
    /// Total bytes transferred.
    pub bytes_transferred: u64,
    /// Content manifest digest (e.g. `sha256:...`).
    pub manifest_hash: String,
}

/// Narrow async backend trait for guest VM and workspace-transfer operations.
pub trait GuestRuntimeBackend: Send + Sync {
    /// Captures a guest display screenshot bounded by `max_bytes`.
    fn capture_screenshot(
        &self,
        max_bytes: usize,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<ImageInput, VmError>>;

    /// Dispatches a typed GUI input event to the guest display.
    fn send_gui_action(
        &self,
        action: &GuiAction,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<(), VmError>>;

    /// Executes a discrete command inside the unprivileged guest environment.
    fn exec_guest_command(
        &self,
        req: &GuestExecRequest,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<GuestExecResponse, VmError>>;

    /// Reads at most `max_bytes` from `path` inside the guest workspace.
    fn read_guest_file(
        &self,
        path: &GuestRelativePath,
        max_bytes: usize,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<Vec<u8>, VmError>>;

    /// Writes `contents` to `path` inside the guest workspace.
    fn write_guest_file(
        &self,
        path: &GuestRelativePath,
        contents: &[u8],
        create_parents: bool,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<GuestWriteReceipt, VmError>>;

    /// Executes an outbound HTTPS request from inside the guest.
    fn network_request(
        &self,
        req: &GuestNetworkExecRequest,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<GuestNetworkResponse, VmError>>;

    /// Stages a granted host workspace relative path into the guest workspace.
    fn stage_workspace_path(
        &self,
        path: &WorkspaceRelativePath,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<WorkspaceTransferReceipt, VmError>>;

    /// Copies back an approved guest-modified relative path via the workspace broker.
    fn copy_back_workspace_path(
        &self,
        path: &WorkspaceRelativePath,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<WorkspaceTransferReceipt, VmError>>;

    /// Launches the visible guest browser (`brave-browser`) to a validated HTTPS URL when egress is enabled.
    fn launch_guest_browser(
        &self,
        _url: &crate::schema::ValidatedHttpsUrl,
        _timeout: Duration,
    ) -> BoxFuture<'_, Result<(), VmError>> {
        Box::pin(async {
            Err(VmError::PolicyViolation {
                message: "guest browser launch is not supported by this backend".to_string(),
            })
        })
    }

    /// Launches Brave Browser inside the isolated guest display (with optional initial URL).
    fn launch_brave_browser(
        &self,
        _url: Option<&crate::schema::ValidatedHttpsUrl>,
        _timeout: Duration,
    ) -> BoxFuture<'_, Result<(), VmError>> {
        Box::pin(async {
            Err(VmError::PolicyViolation {
                message: "Brave Browser launch is not supported by this backend".to_string(),
            })
        })
    }

    /// Reads bounded UTF-8 text from the guest X11 clipboard (`DISPLAY=:0`).
    fn read_clipboard(
        &self,
        _max_bytes: usize,
        _timeout: Duration,
    ) -> BoxFuture<'_, Result<String, VmError>> {
        Box::pin(async { Err(VmError::NotImplemented) })
    }

    /// Writes bounded UTF-8 text to the guest X11 clipboard (`DISPLAY=:0`).
    fn write_clipboard(
        &self,
        _text: &str,
        _timeout: Duration,
    ) -> BoxFuture<'_, Result<(), VmError>> {
        Box::pin(async { Err(VmError::NotImplemented) })
    }

    /// Returns the current guest outbound network egress state.
    fn egress_state(&self) -> NetworkEgressState;
}
