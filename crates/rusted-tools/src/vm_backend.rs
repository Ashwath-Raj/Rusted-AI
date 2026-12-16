//! Production [`GuestRuntimeBackend`] adapter backed by `rusted_vm::GuestRuntimeClient`
//! and an authenticated guest-management channel.
//!
//! Raw QMP sockets, QEMU process handles, and SSH/management credentials remain
//! encapsulated inside `rusted-vm` and the channel implementation.

use crate::backend::{
    BoxFuture, GuestExecRequest, GuestExecResponse, GuestNetworkExecRequest, GuestNetworkResponse,
    GuestRuntimeBackend, GuestWriteReceipt, NetworkEgressState, WorkspaceTransferReceipt,
};
use crate::error::ToolError;
use crate::schema::{GuestRelativePath, GuiAction, MouseButton, WorkspaceRelativePath};
use rusted_types::ImageInput;
use rusted_vm::{
    GuestExecRequest as VmGuestExecRequest, GuestRuntimeClient, GuiAction as VmGuiAction,
    MouseButton as VmMouseButton, NetworkEgressState as VmNetworkEgressState, VmError,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// Default guest-side task workspace root directory.
pub const DEFAULT_GUEST_WORKSPACE_ROOT: &str = "/home/rusted/workspace";

/// Authenticated guest-management channel abstraction for file and policy-gated
/// network operations executed inside the isolated guest.
pub trait GuestManagementChannel: Send + Sync {
    /// Reads up to `max_bytes` from `guest_path` inside the guest.
    fn read_guest_file(
        &self,
        guest_path: &str,
        max_bytes: usize,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<Vec<u8>, VmError>>;

    /// Writes `contents` to `guest_path` inside the guest.
    fn write_guest_file(
        &self,
        guest_path: &str,
        contents: &[u8],
        create_parents: bool,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<GuestWriteReceipt, VmError>>;

    /// Executes an outbound HTTPS request from inside the guest (only invoked when egress is enabled).
    fn execute_network_request(
        &self,
        req: &GuestNetworkExecRequest,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<GuestNetworkResponse, VmError>>;
}

/// Host staging/return directories and guest workspace root used for workspace transfers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VmWorkspacePaths {
    /// Host-side task staging directory managed by `rusted-workspace`.
    pub staging_dir: PathBuf,
    /// Host-side task return directory for copy-back staging.
    pub return_dir: PathBuf,
    /// Guest-side workspace root directory.
    pub guest_workspace_root: String,
}

impl VmWorkspacePaths {
    /// Validates and constructs [`VmWorkspacePaths`].
    pub fn new(
        staging_dir: PathBuf,
        return_dir: PathBuf,
        guest_workspace_root: impl Into<String>,
    ) -> Result<Self, ToolError> {
        let guest_root = guest_workspace_root.into();
        let trimmed = guest_root.trim();
        if trimmed.is_empty()
            || trimmed.contains('\0')
            || trimmed.contains("..")
            || !trimmed.starts_with('/')
        {
            return Err(ToolError::Validation {
                field: "guest_workspace_root".to_string(),
                reason: "guest_workspace_root must be an absolute path without '..' or NUL bytes"
                    .to_string(),
            });
        }
        if staging_dir.as_os_str().is_empty() || return_dir.as_os_str().is_empty() {
            return Err(ToolError::Validation {
                field: "workspace_paths".to_string(),
                reason: "staging_dir and return_dir must not be empty".to_string(),
            });
        }
        Ok(Self {
            staging_dir,
            return_dir,
            guest_workspace_root: trimmed.trim_end_matches('/').to_string(),
        })
    }

    fn resolve_guest_path(&self, rel: &str) -> String {
        format!("{}/{}", self.guest_workspace_root, rel)
    }
}

/// Production [`GuestRuntimeBackend`] wired to `rusted_vm::GuestRuntimeClient`
/// and an authenticated [`GuestManagementChannel`].
pub struct VmGuestRuntimeBackend {
    client: Arc<dyn GuestRuntimeClient>,
    channel: Arc<dyn GuestManagementChannel>,
    workspace_paths: VmWorkspacePaths,
}

impl VmGuestRuntimeBackend {
    /// Creates a new [`VmGuestRuntimeBackend`].
    #[must_use]
    pub fn new(
        client: Arc<dyn GuestRuntimeClient>,
        channel: Arc<dyn GuestManagementChannel>,
        workspace_paths: VmWorkspacePaths,
    ) -> Self {
        Self {
            client,
            channel,
            workspace_paths,
        }
    }
}

fn map_mouse_button(button: MouseButton) -> VmMouseButton {
    match button {
        MouseButton::Left => VmMouseButton::Left,
        MouseButton::Right => VmMouseButton::Right,
        MouseButton::Middle => VmMouseButton::Middle,
    }
}

fn map_gui_action(action: &GuiAction) -> VmGuiAction {
    match action {
        GuiAction::Move { x, y } => VmGuiAction::Move { x: *x, y: *y },
        GuiAction::Click { button, x, y } => VmGuiAction::Click {
            button: map_mouse_button(*button),
            x: *x,
            y: *y,
        },
        GuiAction::DoubleClick { button, x, y } => VmGuiAction::DoubleClick {
            button: map_mouse_button(*button),
            x: *x,
            y: *y,
        },
        GuiAction::Drag {
            button,
            from_x,
            from_y,
            to_x,
            to_y,
        } => VmGuiAction::Drag {
            button: map_mouse_button(*button),
            from_x: *from_x,
            from_y: *from_y,
            to_x: *to_x,
            to_y: *to_y,
        },
        GuiAction::TypeText { text } => VmGuiAction::TypeText {
            text: text.as_str().to_string(),
        },
        GuiAction::KeyPress { key } => VmGuiAction::KeyPress {
            key: key.as_str().to_string(),
        },
        GuiAction::Hotkey { keys } => VmGuiAction::Hotkey {
            keys: keys.iter().map(|k| k.as_str().to_string()).collect(),
        },
        GuiAction::Scroll { dx, dy } => VmGuiAction::Scroll { dx: *dx, dy: *dy },
    }
}

fn map_egress_state(state: VmNetworkEgressState) -> NetworkEgressState {
    match state {
        VmNetworkEgressState::Disabled => NetworkEgressState::Disabled,
        VmNetworkEgressState::Enabled { profile_id } => NetworkEgressState::Enabled { profile_id },
    }
}

impl GuestRuntimeBackend for VmGuestRuntimeBackend {
    fn capture_screenshot(
        &self,
        max_bytes: usize,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<ImageInput, VmError>> {
        self.client.capture_screenshot(max_bytes, timeout)
    }

    fn send_gui_action(
        &self,
        action: &GuiAction,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<(), VmError>> {
        let vm_action = map_gui_action(action);
        Box::pin(async move { self.client.send_gui_action(&vm_action, timeout).await })
    }

    fn exec_guest_command(
        &self,
        req: &GuestExecRequest,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<GuestExecResponse, VmError>> {
        let vm_req = VmGuestExecRequest {
            program: req.command.clone(),
            args: req.args.clone(),
            working_dir: req
                .working_dir
                .as_ref()
                .map(|dir| self.workspace_paths.resolve_guest_path(dir.as_str())),
            max_output_bytes: req.max_output_bytes,
        };
        Box::pin(async move {
            let resp = self.client.exec_guest_command(&vm_req, timeout).await?;
            Ok(GuestExecResponse {
                exit_code: resp.exit_code,
                stdout: resp.stdout,
                stderr: resp.stderr,
                truncated: resp.truncated,
            })
        })
    }

    fn read_guest_file(
        &self,
        path: &GuestRelativePath,
        max_bytes: usize,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<Vec<u8>, VmError>> {
        let guest_path = self.workspace_paths.resolve_guest_path(path.as_str());
        Box::pin(async move {
            self.channel
                .read_guest_file(&guest_path, max_bytes, timeout)
                .await
        })
    }

    fn write_guest_file(
        &self,
        path: &GuestRelativePath,
        contents: &[u8],
        create_parents: bool,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<GuestWriteReceipt, VmError>> {
        let guest_path = self.workspace_paths.resolve_guest_path(path.as_str());
        let owned = contents.to_vec();
        Box::pin(async move {
            self.channel
                .write_guest_file(&guest_path, &owned, create_parents, timeout)
                .await
        })
    }

    fn network_request(
        &self,
        req: &GuestNetworkExecRequest,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<GuestNetworkResponse, VmError>> {
        if matches!(self.client.egress_state(), VmNetworkEgressState::Disabled) {
            return Box::pin(async {
                Err(VmError::PolicyViolation {
                    message: "guest network egress is disabled by VM runtime policy".to_string(),
                })
            });
        }
        let cloned_req = req.clone();
        Box::pin(async move {
            self.channel
                .execute_network_request(&cloned_req, timeout)
                .await
        })
    }

    fn stage_workspace_path(
        &self,
        path: &WorkspaceRelativePath,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<WorkspaceTransferReceipt, VmError>> {
        let rel = path.clone();
        let host_staging = self.workspace_paths.staging_dir.join(rel.as_str());
        let guest_dest = self.workspace_paths.resolve_guest_path(rel.as_str());
        Box::pin(async move {
            self.client
                .transfer_to_guest(&host_staging, &guest_dest, timeout)
                .await?;
            Ok(WorkspaceTransferReceipt {
                rel_path: rel,
                files_transferred: 1,
                bytes_transferred: 0,
                manifest_hash: "staged-via-guest-client".to_string(),
            })
        })
    }

    fn copy_back_workspace_path(
        &self,
        path: &WorkspaceRelativePath,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<WorkspaceTransferReceipt, VmError>> {
        let rel = path.clone();
        let guest_src = self.workspace_paths.resolve_guest_path(rel.as_str());
        let host_return = self.workspace_paths.return_dir.join(rel.as_str());
        Box::pin(async move {
            self.client
                .transfer_from_guest(&guest_src, &host_return, timeout)
                .await?;
            Ok(WorkspaceTransferReceipt {
                rel_path: rel,
                files_transferred: 1,
                bytes_transferred: 0,
                manifest_hash: "returned-via-guest-client".to_string(),
            })
        })
    }

    fn egress_state(&self) -> NetworkEgressState {
        map_egress_state(self.client.egress_state())
    }

    fn launch_guest_browser(
        &self,
        url: &crate::schema::ValidatedHttpsUrl,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<(), VmError>> {
        self.launch_brave_browser(Some(url), timeout)
    }

    fn launch_brave_browser(
        &self,
        url: Option<&crate::schema::ValidatedHttpsUrl>,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<(), VmError>> {
        let target_url = url.map(|u| u.as_str().to_string());
        Box::pin(async move {
            if target_url.is_some() && matches!(self.egress_state(), NetworkEgressState::Disabled) {
                return Err(VmError::PolicyViolation {
                    message: "guest external network egress is disabled by default policy"
                        .to_string(),
                });
            }
            let mut args = vec![
                "-f".to_string(),
                "brave-browser".to_string(),
                "--display=:0".to_string(),
                "--no-first-run".to_string(),
            ];
            if let Some(url_str) = target_url {
                args.push(url_str);
            }
            let req = VmGuestExecRequest {
                program: "setsid".to_string(),
                args,
                working_dir: None,
                max_output_bytes: 2048,
            };
            let resp = self.client.exec_guest_command(&req, timeout).await?;
            if resp.exit_code != 0 {
                return Err(VmError::GuestChannel {
                    detail: format!(
                        "Brave Browser launch failed inside guest (exit {}): {}",
                        resp.exit_code,
                        resp.stderr.trim()
                    ),
                });
            }
            Ok(())
        })
    }

    fn read_clipboard(
        &self,
        max_bytes: usize,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<String, VmError>> {
        self.client.read_clipboard(max_bytes, timeout)
    }

    fn write_clipboard(&self, text: &str, timeout: Duration) -> BoxFuture<'_, Result<(), VmError>> {
        self.client.write_clipboard(text, timeout)
    }
}

/// Concrete [`GuestManagementChannel`] backed by [`rusted_vm::SshGuestTransport`].
///
/// Routes guest file reads, file writes, and policy-gated outbound network requests
/// over the authenticated private host/guest SSH channel without exposing raw QMP
/// or executing anything on the host.
pub struct SshGuestManagementChannel {
    transport: Arc<rusted_vm::SshGuestTransport>,
}

impl SshGuestManagementChannel {
    /// Wraps an [`Arc<rusted_vm::SshGuestTransport>`] as a [`GuestManagementChannel`].
    #[must_use]
    pub fn new(transport: Arc<rusted_vm::SshGuestTransport>) -> Self {
        Self { transport }
    }
}

impl GuestManagementChannel for SshGuestManagementChannel {
    fn read_guest_file(
        &self,
        guest_path: &str,
        max_bytes: usize,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<Vec<u8>, VmError>> {
        let path = guest_path.to_string();
        Box::pin(async move {
            match self
                .transport
                .send_envelope(
                    rusted_vm::GuestManagementOp::ReadFile {
                        guest_path: path,
                        max_bytes,
                    },
                    timeout,
                )
                .await?
            {
                rusted_vm::GuestChannelResult::FileBytes { bytes } => Ok(bytes),
                other => Err(VmError::GuestChannel {
                    detail: format!("unexpected guest ReadFile response: {other:?}"),
                }),
            }
        })
    }

    fn write_guest_file(
        &self,
        guest_path: &str,
        contents: &[u8],
        create_parents: bool,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<GuestWriteReceipt, VmError>> {
        let path = guest_path.to_string();
        let owned = contents.to_vec();
        Box::pin(async move {
            match self
                .transport
                .send_envelope(
                    rusted_vm::GuestManagementOp::WriteFile {
                        guest_path: path.clone(),
                        contents: owned,
                        create_parents,
                    },
                    timeout,
                )
                .await?
            {
                rusted_vm::GuestChannelResult::WriteAck { bytes_written } => {
                    Ok(GuestWriteReceipt {
                        bytes_written,
                        created_parents: create_parents,
                    })
                }
                other => Err(VmError::GuestChannel {
                    detail: format!("unexpected guest WriteFile response: {other:?}"),
                }),
            }
        })
    }

    fn execute_network_request(
        &self,
        req: &GuestNetworkExecRequest,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<GuestNetworkResponse, VmError>> {
        let method = format!("{:?}", req.method);
        let url = req.url.as_str().to_string();
        let max_response_bytes = req.max_response_bytes;
        Box::pin(async move {
            match self
                .transport
                .send_envelope(
                    rusted_vm::GuestManagementOp::NetworkRequest {
                        method,
                        url,
                        max_response_bytes,
                    },
                    timeout,
                )
                .await?
            {
                rusted_vm::GuestChannelResult::Network {
                    status_code,
                    body,
                    truncated: _,
                } => Ok(GuestNetworkResponse { status_code, body }),
                other => Err(VmError::GuestChannel {
                    detail: format!("unexpected guest NetworkRequest response: {other:?}"),
                }),
            }
        })
    }
}
