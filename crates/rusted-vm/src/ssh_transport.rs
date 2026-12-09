//! Authenticated SSH-over-private-management-network guest transport (ADR-0004).
//!
//! Uses explicit argument vectors to `/usr/bin/ssh` with `StrictHostKeyChecking=yes`,
//! pinned `UserKnownHostsFile`, `BatchMode=yes`, `0600` per-install/ephemeral keys,
//! an unprivileged guest user (never `root`), and structured JSON request/response
//! envelopes correlated by monotonic `correlation_id`.

use crate::config::validate_safe_path;
use crate::error::VmError;
use crate::guest::{
    GuestExecRequest, GuestExecResponse, GuestRuntimeClient, GuiAction, NetworkEgressState,
    VmFuture,
};
use crate::supervisor::VmSupervisor;
use rusted_types::{ImageFormat, ImageInput};
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::Mutex;

/// Maximum JSON response envelope size accepted from the guest management channel (8 MiB).
pub const MAX_ENVELOPE_BYTES: usize = 8 * 1024 * 1024;

/// Configuration for the authenticated private host/guest SSH management channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SshManagementConfig {
    /// Path to the host `ssh` client executable (default `/usr/bin/ssh`).
    pub ssh_binary: PathBuf,
    /// Private management IP or loopback forward address (never `0.0.0.0`).
    pub management_host: String,
    /// Private management SSH port.
    pub management_port: u16,
    /// Unprivileged guest account name (must not be `root`).
    pub guest_user: String,
    /// Path to the host-owned `0600` Ed25519 private key.
    pub private_key_path: PathBuf,
    /// Path to the pinned `known_hosts` file for guest host-key verification.
    pub known_hosts_path: PathBuf,
    /// Fixed guest management helper binary invoked inside the guest.
    pub guest_agent_command: String,
    /// SSH connection timeout in seconds.
    pub connect_timeout_secs: u64,
}

impl SshManagementConfig {
    /// Validates security invariants for the private management SSH channel.
    pub fn validate(&self) -> Result<(), VmError> {
        validate_safe_path(&self.ssh_binary, "ssh_binary")?;
        validate_safe_path(&self.private_key_path, "private_key_path")?;
        validate_safe_path(&self.known_hosts_path, "known_hosts_path")?;

        let host = self.management_host.trim();
        if host.is_empty()
            || host == "0.0.0.0"
            || host == "::"
            || host.contains(char::is_whitespace)
            || host.contains('\0')
            || host.starts_with('-')
        {
            return Err(VmError::InvalidConfig {
                field: "management_host",
                reason: "management_host must be a valid private/loopback address".to_string(),
            });
        }

        if self.management_port == 0 {
            return Err(VmError::InvalidConfig {
                field: "management_port",
                reason: "management_port must be non-zero".to_string(),
            });
        }

        let user = self.guest_user.trim();
        if user.is_empty()
            || user == "root"
            || !user
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(VmError::InvalidConfig {
                field: "guest_user",
                reason: "guest_user must be a non-empty unprivileged ASCII username (never root)"
                    .to_string(),
            });
        }

        let cmd = self.guest_agent_command.trim();
        if cmd.is_empty()
            || cmd.contains('\0')
            || cmd.contains('\n')
            || cmd.contains(';')
            || cmd.contains('&')
            || cmd.contains('|')
        {
            return Err(VmError::InvalidConfig {
                field: "guest_agent_command",
                reason: "guest_agent_command must be a fixed single command without shell metacharacters"
                    .to_string(),
            });
        }

        if self.connect_timeout_secs == 0 || self.connect_timeout_secs > 60 {
            return Err(VmError::InvalidConfig {
                field: "connect_timeout_secs",
                reason: "connect_timeout_secs must be within 1..=60".to_string(),
            });
        }

        Ok(())
    }

    /// Verifies that `private_key_path` exists and has `0600` or `0400` permissions on Unix.
    pub fn verify_key_permissions(&self) -> Result<(), VmError> {
        let meta = std::fs::metadata(&self.private_key_path).map_err(|err| VmError::Io {
            operation: "stat private_key_path",
            message: err.to_string(),
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = meta.permissions().mode() & 0o777;
            if mode & 0o177 != 0 {
                return Err(VmError::InvalidConfig {
                    field: "private_key_path",
                    reason: format!(
                        "private key permissions {mode:#o} are too permissive; require 0600 or 0400"
                    ),
                });
            }
        }
        Ok(())
    }
}

/// Fixed management operations sent inside [`GuestChannelEnvelope`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum GuestManagementOp {
    /// Execute a bounded, non-shell-interpolated program inside the guest.
    Exec(GuestExecRequest),
    /// Read up to `max_bytes` from a guest workspace file.
    ReadFile {
        /// Guest-relative or scoped workspace path.
        guest_path: String,
        /// Maximum bytes to return.
        max_bytes: usize,
    },
    /// Write bytes to a guest workspace file.
    WriteFile {
        /// Guest-scoped path.
        guest_path: String,
        /// File bytes to write.
        contents: Vec<u8>,
        /// Whether missing parent directories inside the guest workspace may be created.
        create_parents: bool,
    },
    /// List entries inside a guest workspace directory.
    ListDir {
        /// Guest-scoped directory path.
        guest_path: String,
        /// Maximum entries to return.
        max_entries: usize,
    },
    /// Execute an outbound HTTP/HTTPS request inside the guest (only when egress is enabled).
    NetworkRequest {
        /// HTTP method.
        method: String,
        /// Validated target URL.
        url: String,
        /// Maximum response bytes.
        max_response_bytes: usize,
    },
    /// Stage or return a bounded workspace snapshot.
    SyncWorkspace {
        /// Direction (`to_guest` or `from_guest`).
        direction: String,
        /// Target guest workspace path.
        guest_path: String,
    },
}

/// Structured request envelope transmitted over the authenticated SSH channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestChannelEnvelope {
    /// Protocol schema version (`1`).
    pub protocol_version: u32,
    /// Monotonic request correlation identifier.
    pub correlation_id: u64,
    /// Fixed typed operation.
    pub operation: GuestManagementOp,
}

/// Structured response payload returned by the guest management endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GuestChannelResult {
    /// Command execution result.
    Exec(GuestExecResponse),
    /// File bytes read from the guest.
    FileBytes {
        /// Bytes read.
        bytes: Vec<u8>,
    },
    /// Write acknowledgement.
    WriteAck {
        /// Bytes written.
        bytes_written: usize,
    },
    /// Directory entry listing.
    DirEntries {
        /// Relative entry names.
        entries: Vec<String>,
    },
    /// Outbound network response (when egress was explicitly enabled).
    Network {
        /// HTTP status code.
        status_code: u16,
        /// Response body bytes.
        body: Vec<u8>,
        /// Whether response body was truncated.
        truncated: bool,
    },
    /// Workspace sync acknowledgement.
    SyncAck {
        /// Number of files synchronized.
        file_count: usize,
    },
}

/// Structured response envelope received over the authenticated SSH channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestChannelResponse {
    /// Protocol schema version (`1`).
    pub protocol_version: u32,
    /// Matching request correlation identifier.
    pub correlation_id: u64,
    /// Whether the guest operation succeeded.
    pub ok: bool,
    /// Optional structured result payload on success.
    pub result: Option<GuestChannelResult>,
    /// Optional concise error message on failure.
    pub error: Option<String>,
}

/// Authenticated SSH-over-private-network transport to the Ubuntu Desktop guest.
pub struct SshGuestTransport {
    config: SshManagementConfig,
    next_correlation_id: AtomicU64,
    egress_state: std::sync::RwLock<NetworkEgressState>,
}

impl SshGuestTransport {
    /// Constructs a validated [`SshGuestTransport`].
    pub fn new(config: SshManagementConfig) -> Result<Self, VmError> {
        config.validate()?;
        Ok(Self {
            config,
            next_correlation_id: AtomicU64::new(1),
            egress_state: std::sync::RwLock::new(NetworkEgressState::Disabled),
        })
    }

    /// Generates an ephemeral Ed25519 management keypair (`0600` private key) using `/usr/bin/ssh-keygen`.
    pub async fn generate_ephemeral_keypair(
        ssh_keygen_binary: &Path,
        private_key_path: &Path,
    ) -> Result<(), VmError> {
        validate_safe_path(ssh_keygen_binary, "ssh_keygen_binary")?;
        validate_safe_path(private_key_path, "private_key_path")?;

        if let Some(parent) = private_key_path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|err| VmError::Io {
                    operation: "create_dir_all for ssh key",
                    message: err.to_string(),
                })?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                tokio::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
                    .await
                    .map_err(|err| VmError::Io {
                        operation: "chmod 0700 ssh key dir",
                        message: err.to_string(),
                    })?;
            }
        }

        let status = Command::new(ssh_keygen_binary)
            .arg("-t")
            .arg("ed25519")
            .arg("-N")
            .arg("")
            .arg("-q")
            .arg("-f")
            .arg(private_key_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .status()
            .await
            .map_err(|err| VmError::Io {
                operation: "spawn ssh-keygen",
                message: err.to_string(),
            })?;

        if !status.success() {
            return Err(VmError::GuestChannel {
                message: format!("ssh-keygen exited with status {:?}", status.code()),
            });
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(private_key_path, std::fs::Permissions::from_mode(0o600))
                .await
                .map_err(|err| VmError::Io {
                    operation: "chmod 0600 ssh private key",
                    message: err.to_string(),
                })?;
        }
        Ok(())
    }

    /// Updates the runtime's view of the guest network egress policy.
    pub fn set_egress_state(&self, state: NetworkEgressState) {
        if let Ok(mut guard) = self.egress_state.write() {
            *guard = state;
        }
    }

    /// Returns the current network egress state.
    #[must_use]
    pub fn current_egress_state(&self) -> NetworkEgressState {
        self.egress_state
            .read()
            .map_or(NetworkEgressState::Disabled, |guard| guard.clone())
    }

    /// Builds the explicit, non-shell-interpolated `ssh` argument vector.
    #[must_use]
    pub fn build_ssh_argv(&self) -> Vec<OsString> {
        let mut argv = Vec::new();
        argv.push(OsString::from("-o"));
        argv.push(OsString::from("BatchMode=yes"));
        argv.push(OsString::from("-o"));
        argv.push(OsString::from("StrictHostKeyChecking=yes"));
        argv.push(OsString::from("-o"));
        argv.push(OsString::from(format!(
            "UserKnownHostsFile={}",
            self.config.known_hosts_path.display()
        )));
        argv.push(OsString::from("-o"));
        argv.push(OsString::from("IdentitiesOnly=yes"));
        argv.push(OsString::from("-o"));
        argv.push(OsString::from("ControlMaster=no"));
        argv.push(OsString::from("-o"));
        argv.push(OsString::from("ForwardAgent=no"));
        argv.push(OsString::from("-o"));
        argv.push(OsString::from("ForwardX11=no"));
        argv.push(OsString::from("-o"));
        argv.push(OsString::from("ClearAllForwardings=yes"));
        argv.push(OsString::from("-o"));
        argv.push(OsString::from("PermitLocalCommand=no"));
        argv.push(OsString::from("-o"));
        argv.push(OsString::from("Tunnel=no"));
        argv.push(OsString::from("-o"));
        argv.push(OsString::from(format!(
            "ConnectTimeout={}",
            self.config.connect_timeout_secs
        )));
        argv.push(OsString::from("-i"));
        argv.push(self.config.private_key_path.as_os_str().to_os_string());
        argv.push(OsString::from("-p"));
        argv.push(OsString::from(self.config.management_port.to_string()));
        argv.push(OsString::from(format!(
            "{}@{}",
            self.config.guest_user, self.config.management_host
        )));
        argv.push(OsString::from(&self.config.guest_agent_command));
        argv
    }

    /// Sends a structured [`GuestChannelEnvelope`] over the authenticated SSH channel
    /// and validates the correlated [`GuestChannelResponse`].
    pub async fn send_envelope(
        &self,
        operation: GuestManagementOp,
        timeout: Duration,
    ) -> Result<GuestChannelResult, VmError> {
        self.config.validate()?;
        self.config.verify_key_permissions()?;

        if matches!(operation, GuestManagementOp::NetworkRequest { .. })
            && matches!(self.current_egress_state(), NetworkEgressState::Disabled)
        {
            return Err(VmError::GuestChannel {
                message: "guest external network egress is disabled by default policy".to_string(),
            });
        }

        let correlation_id = self.next_correlation_id.fetch_add(1, Ordering::Relaxed);
        let envelope = GuestChannelEnvelope {
            protocol_version: 1,
            correlation_id,
            operation,
        };
        let encoded = serde_json::to_vec(&envelope).map_err(|err| VmError::QmpProtocol {
            message: format!("failed to serialize guest envelope: {err}"),
        })?;

        let argv = self.build_ssh_argv();
        let mut child = Command::new(&self.config.ssh_binary)
            .args(&argv)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|err| VmError::GuestChannel {
                message: format!("failed to spawn ssh transport: {err}"),
            })?;

        let work = async {
            if let Some(mut stdin) = child.stdin.take() {
                stdin
                    .write_all(&encoded)
                    .await
                    .map_err(|err| VmError::GuestChannel {
                        message: format!("failed writing guest envelope to ssh stdin: {err}"),
                    })?;
                stdin
                    .write_all(b"\n")
                    .await
                    .map_err(|err| VmError::GuestChannel {
                        message: format!("failed flushing newline to ssh stdin: {err}"),
                    })?;
                stdin
                    .shutdown()
                    .await
                    .map_err(|err| VmError::GuestChannel {
                        message: format!("failed closing ssh stdin: {err}"),
                    })?;
            }

            let mut stdout_buf = Vec::new();
            if let Some(stdout) = child.stdout.take() {
                stdout
                    .take((MAX_ENVELOPE_BYTES + 1) as u64)
                    .read_to_end(&mut stdout_buf)
                    .await
                    .map_err(|err| VmError::GuestChannel {
                        message: format!("failed reading ssh stdout: {err}"),
                    })?;
                if stdout_buf.len() > MAX_ENVELOPE_BYTES {
                    return Err(VmError::GuestChannel {
                        message: format!(
                            "guest response envelope exceeded {MAX_ENVELOPE_BYTES} byte limit"
                        ),
                    });
                }
            }

            let mut stderr_buf = Vec::new();
            if let Some(stderr) = child.stderr.take() {
                stderr
                    .take(16 * 1024)
                    .read_to_end(&mut stderr_buf)
                    .await
                    .map_err(|err| VmError::GuestChannel {
                        message: format!("failed reading ssh stderr: {err}"),
                    })?;
            }

            let status = child.wait().await.map_err(|err| VmError::GuestChannel {
                message: format!("failed waiting for ssh transport: {err}"),
            })?;

            if !status.success() {
                let stderr_msg = String::from_utf8_lossy(&stderr_buf);
                return Err(VmError::GuestChannel {
                    message: format!(
                        "ssh guest transport exited with {:?}: {}",
                        status.code(),
                        stderr_msg.trim()
                    ),
                });
            }

            let response: GuestChannelResponse =
                serde_json::from_slice(&stdout_buf).map_err(|err| VmError::GuestChannel {
                    message: format!("malformed guest response envelope: {err}"),
                })?;

            if response.protocol_version != 1 {
                return Err(VmError::GuestChannel {
                    message: format!(
                        "unsupported guest protocol_version {}",
                        response.protocol_version
                    ),
                });
            }
            if response.correlation_id != correlation_id {
                return Err(VmError::GuestChannel {
                    message: format!(
                        "guest correlation_id mismatch: expected {correlation_id}, got {}",
                        response.correlation_id
                    ),
                });
            }
            if !response.ok {
                return Err(VmError::GuestChannel {
                    message: response
                        .error
                        .unwrap_or_else(|| "guest management operation failed".to_string()),
                });
            }

            response.result.ok_or_else(|| VmError::GuestChannel {
                message: "guest response marked ok=true without result payload".to_string(),
            })
        };

        match tokio::time::timeout(timeout, work).await {
            Ok(res) => res,
            Err(_) => {
                let _ = child.kill().await;
                Err(VmError::Timeout {
                    operation: "ssh guest management request",
                    timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
                })
            }
        }
    }
}

/// Combined QEMU supervisor (QMP screenshot/input) + SSH private management transport
/// implementing [`GuestRuntimeClient`].
pub struct QemuGuestRuntimeClient {
    supervisor: Arc<Mutex<VmSupervisor>>,
    transport: Arc<SshGuestTransport>,
    screenshot_scratch_dir: PathBuf,
}

impl QemuGuestRuntimeClient {
    /// Constructs a [`QemuGuestRuntimeClient`].
    #[must_use]
    pub fn new(
        supervisor: Arc<Mutex<VmSupervisor>>,
        transport: Arc<SshGuestTransport>,
        screenshot_scratch_dir: PathBuf,
    ) -> Self {
        Self {
            supervisor,
            transport,
            screenshot_scratch_dir,
        }
    }

    /// Returns a reference to the underlying [`SshGuestTransport`].
    #[must_use]
    pub fn transport(&self) -> &Arc<SshGuestTransport> {
        &self.transport
    }
}

impl GuestRuntimeClient for QemuGuestRuntimeClient {
    fn capture_screenshot(
        &self,
        max_bytes: usize,
        timeout: Duration,
    ) -> VmFuture<'_, Result<ImageInput, VmError>> {
        Box::pin(async move {
            tokio::fs::create_dir_all(&self.screenshot_scratch_dir)
                .await
                .map_err(|err| VmError::Io {
                    operation: "create screenshot scratch dir",
                    message: err.to_string(),
                })?;
            let out_path = self.screenshot_scratch_dir.join("screendump.ppm");

            let dump_fut = async {
                let mut sup = self.supervisor.lock().await;
                sup.capture_screendump(&out_path).await
            };
            let captured_path = tokio::time::timeout(timeout, dump_fut)
                .await
                .map_err(|_| VmError::Timeout {
                    operation: "capture_screenshot",
                    timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
                })??;

            let bytes = tokio::fs::read(&captured_path)
                .await
                .map_err(|err| VmError::Io {
                    operation: "read screendump",
                    message: err.to_string(),
                })?;
            if bytes.len() > max_bytes {
                return Err(VmError::InvalidConfig {
                    field: "screenshot.max_bytes",
                    reason: format!(
                        "captured screenshot {} bytes exceeds {max_bytes} limit",
                        bytes.len()
                    ),
                });
            }

            ImageInput::new(ImageFormat::Png, bytes).map_err(|err| VmError::GuestChannel {
                message: format!("invalid screenshot image payload: {err}"),
            })
        })
    }

    fn send_gui_action(
        &self,
        action: &GuiAction,
        timeout: Duration,
    ) -> VmFuture<'_, Result<(), VmError>> {
        let action = action.clone();
        Box::pin(async move {
            let exec_req = GuestExecRequest {
                program: "rusted-gui-input".to_string(),
                args: vec![
                    serde_json::to_string(&action).map_err(|err| VmError::QmpProtocol {
                        message: format!("failed to serialize gui action: {err}"),
                    })?,
                ],
                working_dir: None,
                max_output_bytes: 4096,
            };
            let _ = self
                .transport
                .send_envelope(GuestManagementOp::Exec(exec_req), timeout)
                .await?;
            Ok(())
        })
    }

    fn exec_guest_command(
        &self,
        req: &GuestExecRequest,
        timeout: Duration,
    ) -> VmFuture<'_, Result<GuestExecResponse, VmError>> {
        let req = req.clone();
        Box::pin(async move {
            match self
                .transport
                .send_envelope(GuestManagementOp::Exec(req), timeout)
                .await?
            {
                GuestChannelResult::Exec(resp) => Ok(resp),
                other => Err(VmError::GuestChannel {
                    message: format!("unexpected guest exec response variant: {other:?}"),
                }),
            }
        })
    }

    fn transfer_to_guest(
        &self,
        _staging_dir: &Path,
        guest_dest: &str,
        timeout: Duration,
    ) -> VmFuture<'_, Result<(), VmError>> {
        let guest_path = guest_dest.to_string();
        Box::pin(async move {
            match self
                .transport
                .send_envelope(
                    GuestManagementOp::SyncWorkspace {
                        direction: "to_guest".to_string(),
                        guest_path,
                    },
                    timeout,
                )
                .await?
            {
                GuestChannelResult::SyncAck { .. } => Ok(()),
                other => Err(VmError::GuestChannel {
                    message: format!("unexpected workspace sync response: {other:?}"),
                }),
            }
        })
    }

    fn transfer_from_guest(
        &self,
        guest_src: &str,
        _return_dir: &Path,
        timeout: Duration,
    ) -> VmFuture<'_, Result<(), VmError>> {
        let guest_path = guest_src.to_string();
        Box::pin(async move {
            match self
                .transport
                .send_envelope(
                    GuestManagementOp::SyncWorkspace {
                        direction: "from_guest".to_string(),
                        guest_path,
                    },
                    timeout,
                )
                .await?
            {
                GuestChannelResult::SyncAck { .. } => Ok(()),
                other => Err(VmError::GuestChannel {
                    message: format!("unexpected workspace sync response: {other:?}"),
                }),
            }
        })
    }

    fn egress_state(&self) -> NetworkEgressState {
        self.transport.current_egress_state()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_ssh_config(dir: &Path) -> Result<SshManagementConfig, Box<dyn std::error::Error>> {
        let ssh_bin = dir.join("fake_ssh.sh");
        let key_path = dir.join("id_ed25519");
        let known_hosts = dir.join("known_hosts");
        std::fs::write(&ssh_bin, "#!/bin/sh\necho '{}'\n")?;
        std::fs::write(&key_path, "fake-key")?;
        std::fs::write(&known_hosts, "127.0.0.1 ssh-ed25519 AAAA\n")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&ssh_bin, std::fs::Permissions::from_mode(0o700))?;
            std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(SshManagementConfig {
            ssh_binary: ssh_bin,
            management_host: "127.0.0.1".to_string(),
            management_port: 2222,
            guest_user: "rusted".to_string(),
            private_key_path: key_path,
            known_hosts_path: known_hosts,
            guest_agent_command: "rusted-guest-agent".to_string(),
            connect_timeout_secs: 10,
        })
    }

    #[test]
    fn ssh_config_rejects_root_wildcard_and_insecure_key_permissions()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = std::env::temp_dir().join("rusted_ssh_cfg_test");
        let _ = std::fs::remove_dir_all(&temp);
        std::fs::create_dir_all(&temp)?;
        let cfg = sample_ssh_config(&temp)?;
        cfg.validate()?;
        cfg.verify_key_permissions()?;

        let mut root_cfg = cfg.clone();
        root_cfg.guest_user = "root".to_string();
        assert!(root_cfg.validate().is_err());

        let mut wildcard_cfg = cfg.clone();
        wildcard_cfg.management_host = "0.0.0.0".to_string();
        assert!(wildcard_cfg.validate().is_err());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(
                &cfg.private_key_path,
                std::fs::Permissions::from_mode(0o644),
            )?;
            assert!(cfg.verify_key_permissions().is_err());
        }

        let _ = std::fs::remove_dir_all(&temp);
        Ok(())
    }

    #[test]
    fn ssh_argv_enforces_strict_host_key_checking_and_batch_mode()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = std::env::temp_dir().join("rusted_ssh_argv_test");
        let _ = std::fs::remove_dir_all(&temp);
        std::fs::create_dir_all(&temp)?;
        let cfg = sample_ssh_config(&temp)?;
        let transport = SshGuestTransport::new(cfg)?;
        let argv: Vec<String> = transport
            .build_ssh_argv()
            .into_iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        assert!(argv.contains(&"BatchMode=yes".to_string()));
        assert!(argv.contains(&"StrictHostKeyChecking=yes".to_string()));
        assert!(argv.contains(&"IdentitiesOnly=yes".to_string()));
        assert!(argv.contains(&"rusted@127.0.0.1".to_string()));
        let _ = std::fs::remove_dir_all(&temp);
        Ok(())
    }

    #[tokio::test]
    async fn ssh_transport_correlates_envelopes_and_rejects_egress_when_disabled()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = std::env::temp_dir().join("rusted_ssh_exec_test");
        let _ = std::fs::remove_dir_all(&temp);
        std::fs::create_dir_all(&temp)?;
        let mut cfg = sample_ssh_config(&temp)?;
        let fake_ssh = temp.join("fake_ssh_echo.sh");
        std::fs::write(
            &fake_ssh,
            "#!/bin/sh\nread _line\nprintf '{\"protocol_version\":1,\"correlation_id\":1,\"ok\":true,\"result\":{\"kind\":\"exec\",\"exit_code\":0,\"stdout\":\"ok\",\"stderr\":\"\",\"truncated\":false},\"error\":null}'\n",
        )?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake_ssh, std::fs::Permissions::from_mode(0o700))?;
        }
        cfg.ssh_binary = fake_ssh;
        let transport = SshGuestTransport::new(cfg)?;

        let egress_err = transport
            .send_envelope(
                GuestManagementOp::NetworkRequest {
                    method: "GET".to_string(),
                    url: "https://example.com".to_string(),
                    max_response_bytes: 1024,
                },
                Duration::from_secs(2),
            )
            .await;
        assert!(egress_err.is_err());

        let ok_res = transport
            .send_envelope(
                GuestManagementOp::Exec(GuestExecRequest {
                    program: "uname".to_string(),
                    args: vec!["-a".to_string()],
                    working_dir: None,
                    max_output_bytes: 4096,
                }),
                Duration::from_secs(2),
            )
            .await?;
        assert!(matches!(ok_res, GuestChannelResult::Exec(_)));

        let _ = std::fs::remove_dir_all(&temp);
        Ok(())
    }
}
