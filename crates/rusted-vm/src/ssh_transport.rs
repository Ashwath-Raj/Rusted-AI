//! Authenticated SSH-over-private-management-network guest transport (ADR-0004).
//!
//! Uses explicit argument vectors to `/usr/bin/ssh` with `StrictHostKeyChecking=yes`,
//! pinned `UserKnownHostsFile`, `BatchMode=yes`, `0600` per-install/ephemeral keys,
//! an unprivileged guest user (never `root`), and structured JSON request/response
//! envelopes correlated by monotonic `correlation_id`.

use crate::config::validate_safe_path;
use crate::display_observer::DisplayObserverWireEvent;
use crate::error::VmError;
use crate::firewall::{HostEgressFirewall, NftablesHostFirewall};
use crate::guest::{
    DisplayChangeNotification, DisplayObserverEvent, DisplayObserverSubscription,
    DisplayStreamStatus, GuestExecRequest, GuestExecResponse, GuestRuntimeClient, GuiAction,
    NetworkEgressState, VmFuture,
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
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Mutex, mpsc, watch};

/// Maximum JSON response envelope size accepted from the guest management channel (8 MiB).
pub const MAX_ENVELOPE_BYTES: usize = 8 * 1024 * 1024;
/// Maximum number of files permitted in a single bounded workspace sync operation.
pub const MAX_SYNC_FILES: usize = 256;
/// Maximum total raw file bytes permitted in a single bounded workspace sync operation (2 MiB).
pub const MAX_SYNC_TOTAL_BYTES: usize = 2 * 1024 * 1024;

/// Single regular file entry transferred inside a bounded workspace sync operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceTransferFile {
    /// Safe relative path within the workspace root (no leading `/`, no `..`, no NUL).
    pub relative_path: String,
    /// Raw file bytes.
    pub contents: Vec<u8>,
    /// Lowercase 64-character hex SHA-256 digest of `contents`.
    pub sha256_hex: String,
}

/// Computes lowercase hex FIPS 180-4 SHA-256 digest of `bytes`.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}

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
        validate_safe_path("ssh_binary", &self.ssh_binary, true)?;
        validate_safe_path("private_key_path", &self.private_key_path, true)?;
        validate_safe_path("known_hosts_path", &self.known_hosts_path, true)?;

        let host = self.management_host.trim();
        if host.is_empty()
            || host == "0.0.0.0"
            || host == "::"
            || host.contains(char::is_whitespace)
            || host.contains('\0')
            || host.starts_with('-')
        {
            return Err(VmError::InvalidConfig {
                message: "management_host must be a valid private/loopback address".to_string(),
            });
        }

        if self.management_port == 0 {
            return Err(VmError::InvalidConfig {
                message: "management_port must be non-zero".to_string(),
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
                message: "guest_user must be a non-empty unprivileged ASCII username (never root)"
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
                message: "guest_agent_command must be a fixed single command without shell metacharacters"
                    .to_string(),
            });
        }

        if self.connect_timeout_secs == 0 || self.connect_timeout_secs > 60 {
            return Err(VmError::InvalidConfig {
                message: "connect_timeout_secs must be within 1..=60".to_string(),
            });
        }

        Ok(())
    }

    /// Verifies that `private_key_path` exists and has `0600` or `0400` permissions on Unix.
    pub fn verify_key_permissions(&self) -> Result<(), VmError> {
        let meta = std::fs::metadata(&self.private_key_path).map_err(|source| VmError::Io {
            operation: "stat private_key_path",
            source,
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = meta.permissions().mode() & 0o777;
            if mode & 0o177 != 0 {
                return Err(VmError::InvalidConfig {
                    message: format!(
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
    /// Check the Projects helper and its account before staging or connecting.
    ProjectAccount,
    /// One interaction in the isolated browser profile.
    Website(rusted_types::web::BrowserStep),
    /// One fixed sandboxed project command or its reconciliation record.
    ProjectProcess(rusted_types::project::GuestProcess),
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
        /// Files to transfer when `direction == "to_guest"`.
        #[serde(default)]
        files: Vec<WorkspaceTransferFile>,
    },
    /// Read UTF-8 text from the guest X11 clipboard (`DISPLAY=:0`).
    ClipboardRead {
        /// Maximum clipboard bytes to return.
        max_bytes: usize,
    },
    /// Write UTF-8 text into the guest X11 clipboard (`DISPLAY=:0`).
    ClipboardWrite {
        /// UTF-8 payload to copy into the guest clipboard.
        text: String,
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
    /// The isolated helper confirmed a supported, non-administrative account.
    ProjectAccount,
    /// Visible, bounded browser observations.
    Website(rusted_types::web::PageState),
    /// Durable guest project command observation.
    ProjectProcess(rusted_types::project::ProcessState),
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
        /// Files returned when `direction == "from_guest"`.
        #[serde(default)]
        files: Vec<WorkspaceTransferFile>,
    },
    /// UTF-8 clipboard text returned from the guest display.
    Clipboard {
        /// Current clipboard text.
        text: String,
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
        validate_safe_path("ssh_keygen_binary", ssh_keygen_binary, true)?;
        validate_safe_path("private_key_path", private_key_path, true)?;

        if let Some(parent) = private_key_path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|source| VmError::Io {
                    operation: "create_dir_all for ssh key",
                    source,
                })?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                tokio::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
                    .await
                    .map_err(|source| VmError::Io {
                        operation: "chmod 0700 ssh key dir",
                        source,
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
            .map_err(|source| VmError::Io {
                operation: "spawn ssh-keygen",
                source,
            })?;

        if !status.success() {
            return Err(VmError::GuestChannel {
                detail: format!("ssh-keygen exited with status {:?}", status.code()),
            });
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(private_key_path, std::fs::Permissions::from_mode(0o600))
                .await
                .map_err(|source| VmError::Io {
                    operation: "chmod 0600 ssh private key",
                    source,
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
        // This point-to-point management connection has its own key and
        // pinned host identity. Never inherit workstation proxy, multiplexing,
        // forwarding or identity settings from system or user SSH profiles.
        let mut argv: Vec<_> = [
            "-F",
            "/dev/null",
            "-T",
            "-o",
            "GlobalKnownHostsFile=/dev/null",
            "-o",
            "IdentityAgent=none",
            "-o",
            "PasswordAuthentication=no",
            "-o",
            "KbdInteractiveAuthentication=no",
            "-o",
            "UpdateHostKeys=no",
            "-o",
            "HostKeyAlgorithms=ssh-ed25519",
        ]
        .into_iter()
        .map(OsString::from)
        .collect();
        argv.push(OsString::from("-o"));
        argv.push(OsString::from("BatchMode=yes"));
        argv.push(OsString::from("-o"));
        argv.push(OsString::from("StrictHostKeyChecking=yes"));
        argv.push(OsString::from("-o"));
        argv.push(OsString::from(format!(
            "UserKnownHostsFile=\"{}\"",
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

        let online_recipe = matches!(&operation, GuestManagementOp::ProjectProcess(rusted_types::project::GuestProcess {action:rusted_types::project::ProcessAction::Start {recipe,..},..}) if recipe.network());
        if (matches!(
            operation,
            GuestManagementOp::NetworkRequest { .. } | GuestManagementOp::Website(_)
        ) || online_recipe)
            && matches!(self.current_egress_state(), NetworkEgressState::Disabled)
        {
            return Err(VmError::PolicyViolation {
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
            detail: format!("failed to serialize guest envelope: {err}"),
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
                detail: format!("failed to spawn ssh transport: {err}"),
            })?;

        let work = async {
            if let Some(mut stdin) = child.stdin.take() {
                stdin
                    .write_all(&encoded)
                    .await
                    .map_err(|err| VmError::GuestChannel {
                        detail: format!("failed writing guest envelope to ssh stdin: {err}"),
                    })?;
                stdin
                    .write_all(b"\n")
                    .await
                    .map_err(|err| VmError::GuestChannel {
                        detail: format!("failed flushing newline to ssh stdin: {err}"),
                    })?;
                stdin
                    .shutdown()
                    .await
                    .map_err(|err| VmError::GuestChannel {
                        detail: format!("failed closing ssh stdin: {err}"),
                    })?;
            }

            let mut stdout_buf = Vec::new();
            if let Some(stdout) = child.stdout.take() {
                stdout
                    .take((MAX_ENVELOPE_BYTES + 1) as u64)
                    .read_to_end(&mut stdout_buf)
                    .await
                    .map_err(|err| VmError::GuestChannel {
                        detail: format!("failed reading ssh stdout: {err}"),
                    })?;
                if stdout_buf.len() > MAX_ENVELOPE_BYTES {
                    return Err(VmError::GuestChannel {
                        detail: format!(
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
                        detail: format!("failed reading ssh stderr: {err}"),
                    })?;
            }

            let status = child.wait().await.map_err(|err| VmError::GuestChannel {
                detail: format!("failed waiting for ssh transport: {err}"),
            })?;

            if !status.success() {
                let stderr_msg = String::from_utf8_lossy(&stderr_buf);
                return Err(VmError::GuestChannel {
                    detail: format!(
                        "ssh guest transport exited with {:?}: {}",
                        status.code(),
                        stderr_msg.trim()
                    ),
                });
            }

            let response: GuestChannelResponse =
                serde_json::from_slice(&stdout_buf).map_err(|err| VmError::GuestChannel {
                    detail: format!("malformed guest response envelope: {err}"),
                })?;

            if response.protocol_version != 1 {
                return Err(VmError::GuestChannel {
                    detail: format!(
                        "unsupported guest protocol_version {}",
                        response.protocol_version
                    ),
                });
            }
            if response.correlation_id != correlation_id {
                return Err(VmError::GuestChannel {
                    detail: format!(
                        "guest correlation_id mismatch: expected {correlation_id}, got {}",
                        response.correlation_id
                    ),
                });
            }
            if !response.ok {
                return Err(VmError::GuestChannel {
                    detail: response
                        .error
                        .unwrap_or_else(|| "guest management operation failed".to_string()),
                });
            }

            response.result.ok_or_else(|| VmError::GuestChannel {
                detail: "guest response marked ok=true without result payload".to_string(),
            })
        };

        match tokio::time::timeout(timeout, work).await {
            Ok(res) => res,
            Err(_) => {
                let _ = child.kill().await;
                Err(VmError::GuestTimeout {
                    operation: "ssh guest management request",
                    timeout,
                })
            }
        }
    }
}

/// Decodes a binary P6 PPM image produced by QEMU `screendump` into PNG bytes
/// while enforcing strict width/height and pixel allocation bounds.
fn ppm_p6_to_png(ppm_bytes: &[u8], max_dimension: u32) -> Result<Vec<u8>, VmError> {
    let mut idx = 0usize;
    let mut tokens: Vec<String> = Vec::with_capacity(4);
    while tokens.len() < 4 && idx < ppm_bytes.len() {
        while idx < ppm_bytes.len() && ppm_bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        if idx < ppm_bytes.len() && ppm_bytes[idx] == b'#' {
            while idx < ppm_bytes.len() && ppm_bytes[idx] != b'\n' {
                idx += 1;
            }
            continue;
        }
        let start = idx;
        while idx < ppm_bytes.len() && !ppm_bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        if start < idx {
            let tok =
                std::str::from_utf8(&ppm_bytes[start..idx]).map_err(|_| VmError::GuestChannel {
                    detail: "non-UTF8 PPM header".to_string(),
                })?;
            tokens.push(tok.to_string());
        }
    }
    if tokens.len() != 4 || tokens[0] != "P6" {
        return Err(VmError::GuestChannel {
            detail: "expected P6 PPM header from QEMU screendump".to_string(),
        });
    }
    // Single whitespace byte separates header from binary RGB raster.
    if idx >= ppm_bytes.len() {
        return Err(VmError::GuestChannel {
            detail: "truncated P6 PPM image body".to_string(),
        });
    }
    idx += 1;
    let width: u32 = tokens[1].parse().map_err(|_| VmError::GuestChannel {
        detail: "invalid PPM width".to_string(),
    })?;
    let height: u32 = tokens[2].parse().map_err(|_| VmError::GuestChannel {
        detail: "invalid PPM height".to_string(),
    })?;
    let maxval: u32 = tokens[3].parse().map_err(|_| VmError::GuestChannel {
        detail: "invalid PPM maxval".to_string(),
    })?;
    if width == 0 || height == 0 || width > max_dimension || height > max_dimension || maxval != 255
    {
        return Err(VmError::GuestChannel {
            detail: format!("PPM dimensions {width}x{height} (maxval {maxval}) exceed safe bounds"),
        });
    }
    let expected_rgb = usize::try_from(width)
        .ok()
        .and_then(|w| usize::try_from(height).ok().and_then(|h| w.checked_mul(h)))
        .and_then(|px| px.checked_mul(3))
        .ok_or_else(|| VmError::GuestChannel {
            detail: "PPM pixel buffer size overflow".to_string(),
        })?;
    let rgb = ppm_bytes
        .get(idx..idx + expected_rgb)
        .ok_or_else(|| VmError::GuestChannel {
            detail: "truncated P6 PPM raster bytes".to_string(),
        })?;
    let img = image::RgbImage::from_raw(width, height, rgb.to_vec()).ok_or_else(|| {
        VmError::GuestChannel {
            detail: "failed constructing RGB image from PPM raster".to_string(),
        }
    })?;
    let mut cursor = std::io::Cursor::new(Vec::new());
    img.write_to(&mut cursor, image::ImageFormat::Png)
        .map_err(|err| VmError::GuestChannel {
            detail: format!("failed encoding screenshot as PNG: {err}"),
        })?;
    Ok(cursor.into_inner())
}

/// Stable profile identifier used when persistent prototype egress is enabled at startup.
pub const PROTOTYPE_PERSISTENT_EGRESS_PROFILE: &str = "prototype-unrestricted";

/// Combined QEMU supervisor (QMP screenshot/input) + SSH private management transport
/// implementing [`GuestRuntimeClient`].
pub struct QemuGuestRuntimeClient {
    supervisor: Arc<Mutex<VmSupervisor>>,
    transport: Arc<SshGuestTransport>,
    screenshot_scratch_dir: PathBuf,
    host_firewall: Option<Arc<dyn HostEgressFirewall>>,
    session_web: std::sync::Mutex<Option<WebScope>>,
    screenshot_capture_lock: tokio::sync::Mutex<()>,
}

struct WebScope {
    owner: String,
    run: String,
    expires: std::time::Instant,
}

fn manual_profile(id: &str) -> bool {
    id.strip_prefix("vm-internet-").is_some_and(|key| {
        key.len() == 32
            && key
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    })
}

impl QemuGuestRuntimeClient {
    /// Constructs a [`QemuGuestRuntimeClient`] backed by the host-side `nftables` egress firewall.
    #[must_use]
    pub fn new(
        supervisor: Arc<Mutex<VmSupervisor>>,
        transport: Arc<SshGuestTransport>,
        screenshot_scratch_dir: PathBuf,
    ) -> Self {
        Self::with_host_firewall(
            supervisor,
            transport,
            screenshot_scratch_dir,
            Some(Arc::new(NftablesHostFirewall::default())),
        )
    }

    /// Constructs a [`QemuGuestRuntimeClient`] with an explicit host firewall implementation.
    #[must_use]
    pub fn with_host_firewall(
        supervisor: Arc<Mutex<VmSupervisor>>,
        transport: Arc<SshGuestTransport>,
        screenshot_scratch_dir: PathBuf,
        host_firewall: Option<Arc<dyn HostEgressFirewall>>,
    ) -> Self {
        Self {
            supervisor,
            transport,
            screenshot_scratch_dir,
            host_firewall,
            session_web: std::sync::Mutex::new(None),
            screenshot_capture_lock: tokio::sync::Mutex::new(()),
        }
    }

    /// Ensures the host-side firewall starts in default-denied mode when attached.
    pub fn enforce_default_denied_egress(&self) -> Result<(), VmError> {
        if let Some(fw) = &self.host_firewall {
            fw.enforce_default_denied()?;
        }
        self.transport
            .set_egress_state(NetworkEgressState::Disabled);
        Ok(())
    }

    /// Enables persistent unrestricted prototype egress at runtime startup and verifies
    /// host firewall status before setting transport egress to `Enabled`.
    pub fn enable_persistent_egress(&self, profile_id: &str) -> Result<(), VmError> {
        if let Some(fw) = &self.host_firewall {
            fw.enable_task_egress(profile_id)?;
            let status = fw.probe_status()?;
            if status != "allow" {
                return Err(VmError::PolicyViolation {
                    message: format!(
                        "host egress firewall reported '{status}' after requesting 'allow'"
                    ),
                });
            }
        }
        self.transport
            .set_egress_state(NetworkEgressState::Enabled {
                profile_id: profile_id.to_string(),
            });
        Ok(())
    }

    /// Returns a reference to the underlying [`SshGuestTransport`].
    #[must_use]
    pub fn transport(&self) -> &Arc<SshGuestTransport> {
        &self.transport
    }
}

fn confirm_project_egress(
    firewall: &dyn HostEgressFirewall,
    transport: &SshGuestTransport,
    enabled: bool,
    requires_lease: bool,
) -> Result<(), VmError> {
    let observed = if requires_lease {
        firewall.probe_project_status()?
    } else {
        firewall.probe_status()?
    };
    if firewall.is_host_enforced()
        && observed.trim() == if enabled { "allow" } else { "deny" }
        && matches!(
            transport.current_egress_state(),
            NetworkEgressState::Enabled { .. }
        ) == enabled
    {
        return Ok(());
    }
    Err(VmError::PolicyViolation {
        message: "Cannot verify the host firewall state.".into(),
    })
}

impl GuestRuntimeClient for QemuGuestRuntimeClient {
    fn check_project_account(
        &self,
        timeout: Duration,
        requires_lease: bool,
    ) -> VmFuture<'_, Result<(), VmError>> {
        Box::pin(async move {
            let manual = requires_lease
                && matches!(self.egress_state(),
                NetworkEgressState::Enabled{profile_id} if manual_profile(&profile_id));
            if !manual && self.egress_state() != NetworkEgressState::Disabled {
                return Err(VmError::PolicyViolation {
                    message: "Project preparation requires an offline guest.".into(),
                });
            }
            // Normal QEMU clients have an independent host firewall. A client
            // without one cannot obtain a network lease even after this check.
            if let Some(firewall) = self.host_firewall.clone() {
                // The bounded status helper runs a subprocess. Only its
                // read-only probe may outlive cancellation of this future.
                let transport = Arc::clone(&self.transport);
                tokio::task::spawn_blocking(move || {
                    confirm_project_egress(firewall.as_ref(), &transport, manual, requires_lease)
                })
                .await
                .map_err(|_| VmError::PolicyViolation {
                    message: "The host firewall check did not finish.".into(),
                })??;
            } else if requires_lease {
                return Err(VmError::ProjectEgressUnavailable);
            }
            match self
                .transport
                .send_envelope(GuestManagementOp::ProjectAccount, timeout)
                .await?
            {
                GuestChannelResult::ProjectAccount => Ok(()),
                _ => Err(VmError::GuestChannel {
                    detail: "The project helper did not confirm its account.".into(),
                }),
            }
        })
    }

    fn capture_screenshot(
        &self,
        max_bytes: usize,
        timeout: Duration,
    ) -> VmFuture<'_, Result<ImageInput, VmError>> {
        Box::pin(async move {
            let _capture_guard = self.screenshot_capture_lock.lock().await;
            tokio::fs::create_dir_all(&self.screenshot_scratch_dir)
                .await
                .map_err(|source| VmError::Io {
                    operation: "create screenshot scratch dir",
                    source,
                })?;
            let out_path = self.screenshot_scratch_dir.join("screendump.ppm");
            let _ = tokio::fs::remove_file(&out_path).await;

            let dump_fut = async {
                let mut sup = self.supervisor.lock().await;
                sup.capture_screendump(&out_path).await
            };
            let captured_path = tokio::time::timeout(timeout, dump_fut)
                .await
                .map_err(|_| VmError::GuestTimeout {
                    operation: "capture_screenshot",
                    timeout,
                })??;

            // Bound raw PPM file size before reading (max 4096x4096x3 + header ~ 48 MiB).
            let meta = tokio::fs::metadata(&captured_path)
                .await
                .map_err(|source| VmError::Io {
                    operation: "stat screendump",
                    source,
                })?;
            const MAX_RAW_PPM_BYTES: u64 = 52 * 1024 * 1024;
            if meta.len() > MAX_RAW_PPM_BYTES {
                let _ = tokio::fs::remove_file(&captured_path).await;
                return Err(VmError::InvalidConfig {
                    message: format!(
                        "raw screendump {} bytes exceeds {} limit",
                        meta.len(),
                        MAX_RAW_PPM_BYTES
                    ),
                });
            }

            let ppm_bytes = tokio::fs::read(&captured_path)
                .await
                .map_err(|source| VmError::Io {
                    operation: "read screendump",
                    source,
                });
            let _ = tokio::fs::remove_file(&captured_path).await;
            let ppm_bytes = ppm_bytes?;

            let png_bytes = ppm_p6_to_png(&ppm_bytes, 4096)?;
            if png_bytes.len() > max_bytes {
                return Err(VmError::InvalidConfig {
                    message: format!(
                        "captured PNG screenshot {} bytes exceeds {max_bytes} limit",
                        png_bytes.len()
                    ),
                });
            }

            ImageInput::new(ImageFormat::Png, png_bytes, max_bytes).map_err(|err| {
                VmError::GuestChannel {
                    detail: format!("invalid screenshot image payload: {err}"),
                }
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
                        detail: format!("failed to serialize gui action: {err}"),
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

    fn read_clipboard(
        &self,
        max_bytes: usize,
        timeout: Duration,
    ) -> VmFuture<'_, Result<String, VmError>> {
        Box::pin(async move {
            match self
                .transport
                .send_envelope(GuestManagementOp::ClipboardRead { max_bytes }, timeout)
                .await?
            {
                GuestChannelResult::Clipboard { text } => Ok(text),
                other => Err(VmError::GuestChannel {
                    detail: format!("unexpected clipboard read response: {other:?}"),
                }),
            }
        })
    }

    fn write_clipboard(&self, text: &str, timeout: Duration) -> VmFuture<'_, Result<(), VmError>> {
        let payload = text.to_string();
        Box::pin(async move {
            match self
                .transport
                .send_envelope(GuestManagementOp::ClipboardWrite { text: payload }, timeout)
                .await?
            {
                GuestChannelResult::Clipboard { .. } | GuestChannelResult::WriteAck { .. } => {
                    Ok(())
                }
                other => Err(VmError::GuestChannel {
                    detail: format!("unexpected clipboard write response: {other:?}"),
                }),
            }
        })
    }

    fn probe_brave_version(&self, timeout: Duration) -> VmFuture<'_, Result<String, VmError>> {
        Box::pin(async move {
            let req = GuestExecRequest {
                program: "brave-browser".to_string(),
                args: vec!["--version".to_string()],
                working_dir: None,
                max_output_bytes: 512,
            };
            let resp = self.exec_guest_command(&req, timeout).await?;
            if resp.exit_code != 0 {
                return Err(VmError::GuestChannel {
                    detail: format!(
                        "brave-browser --version failed (exit {}): {}",
                        resp.exit_code,
                        resp.stderr.trim()
                    ),
                });
            }
            Ok(resp.stdout.trim().to_string())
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
                    detail: format!("unexpected guest exec response variant: {other:?}"),
                }),
            }
        })
    }

    /// Reads one bounded file through the confined guest agent.
    fn read_file(
        &self,
        path: String,
        max_bytes: usize,
        timeout: Duration,
    ) -> VmFuture<'_, Result<Vec<u8>, VmError>> {
        Box::pin(async move {
            match self
                .transport
                .send_envelope(
                    GuestManagementOp::ReadFile {
                        guest_path: path,
                        max_bytes,
                    },
                    timeout,
                )
                .await?
            {
                GuestChannelResult::FileBytes { bytes } if bytes.len() <= max_bytes => Ok(bytes),
                _ => Err(VmError::GuestChannel {
                    detail: "invalid or oversized ReadFile response".into(),
                }),
            }
        })
    }

    /// Writes one file and requires an acknowledgement for every byte.
    fn write_file(
        &self,
        path: String,
        contents: Vec<u8>,
        create_parents: bool,
        timeout: Duration,
    ) -> VmFuture<'_, Result<(), VmError>> {
        Box::pin(async move {
            let expected = contents.len();
            match self
                .transport
                .send_envelope(
                    GuestManagementOp::WriteFile {
                        guest_path: path,
                        contents,
                        create_parents,
                    },
                    timeout,
                )
                .await?
            {
                GuestChannelResult::WriteAck { bytes_written } if bytes_written == expected => {
                    Ok(())
                }
                _ => Err(VmError::GuestChannel {
                    detail: "missing or incomplete WriteFile acknowledgement".into(),
                }),
            }
        })
    }

    fn transfer_to_guest(
        &self,
        staging_dir: &Path,
        guest_dest: &str,
        timeout: Duration,
    ) -> VmFuture<'_, Result<(), VmError>> {
        let staging_dir = staging_dir.to_path_buf();
        let guest_path = guest_dest.to_string();
        Box::pin(async move {
            let files = tokio::task::spawn_blocking(move || collect_workspace_files(&staging_dir))
                .await
                .map_err(|err| VmError::GuestChannel {
                    detail: format!("staging walk task failed: {err}"),
                })??;
            let expected_count = files.len();
            match self
                .transport
                .send_envelope(
                    GuestManagementOp::SyncWorkspace {
                        direction: "to_guest".to_string(),
                        guest_path,
                        files,
                    },
                    timeout,
                )
                .await?
            {
                GuestChannelResult::SyncAck { file_count, .. } => {
                    if file_count != expected_count {
                        return Err(VmError::GuestChannel {
                            detail: format!(
                                "workspace transfer_to_guest count mismatch: sent {expected_count}, guest wrote {file_count}"
                            ),
                        });
                    }
                    Ok(())
                }
                other => Err(VmError::GuestChannel {
                    detail: format!("unexpected workspace sync response: {other:?}"),
                }),
            }
        })
    }

    fn transfer_from_guest(
        &self,
        guest_src: &str,
        return_dir: &Path,
        timeout: Duration,
    ) -> VmFuture<'_, Result<(), VmError>> {
        let guest_path = guest_src.to_string();
        let return_dir = return_dir.to_path_buf();
        Box::pin(async move {
            match self
                .transport
                .send_envelope(
                    GuestManagementOp::SyncWorkspace {
                        direction: "from_guest".to_string(),
                        guest_path,
                        files: Vec::new(),
                    },
                    timeout,
                )
                .await?
            {
                GuestChannelResult::SyncAck { file_count, files } => {
                    if file_count != files.len() {
                        return Err(VmError::GuestChannel {
                            detail: format!(
                                "workspace transfer_from_guest count mismatch: header {file_count}, payload {}",
                                files.len()
                            ),
                        });
                    }
                    tokio::task::spawn_blocking(move || write_workspace_files(&return_dir, &files))
                        .await
                        .map_err(|err| VmError::GuestChannel {
                            detail: format!("return write task failed: {err}"),
                        })??;
                    Ok(())
                }
                other => Err(VmError::GuestChannel {
                    detail: format!("unexpected workspace sync response: {other:?}"),
                }),
            }
        })
    }

    fn egress_state(&self) -> NetworkEgressState {
        self.transport.current_egress_state()
    }

    fn website(
        &self,
        request: rusted_types::web::BrowserStep,
        timeout: Duration,
    ) -> VmFuture<'_, Result<rusted_types::web::PageState, VmError>> {
        Box::pin(async move {
            let permitted = match self.egress_state() {
                NetworkEgressState::Enabled { profile_id } if manual_profile(&profile_id) => {
                    self.session_web.lock().is_ok_and(|binding| {
                        binding.as_ref().is_some_and(|scope| {
                            scope.owner == profile_id
                                && scope.run == request.run
                                && scope.expires > std::time::Instant::now()
                        })
                    })
                }
                NetworkEgressState::Enabled { profile_id } => profile_id == request.run,
                NetworkEgressState::Disabled => false,
            };
            if !permitted {
                return Err(VmError::PolicyViolation {
                    message: "Browser approval and egress profiles differ".into(),
                });
            }
            match self
                .transport
                .send_envelope(GuestManagementOp::Website(request), timeout)
                .await?
            {
                GuestChannelResult::Website(page) => Ok(page),
                _ => Err(VmError::GuestChannel {
                    detail: "Missing browser observation".into(),
                }),
            }
        })
    }

    fn project_process(
        &self,
        request: rusted_types::project::GuestProcess,
        timeout: Duration,
    ) -> VmFuture<'_, Result<rusted_types::project::ProcessState, VmError>> {
        Box::pin(async move {
            if let rusted_types::project::ProcessAction::Start { recipe, .. } = request.action {
                match self.transport.current_egress_state() {
                    NetworkEgressState::Disabled if !recipe.network() => {}
                    NetworkEgressState::Enabled { profile_id }
                        if recipe.network() && profile_id == request.run => {}
                    _ => {
                        return Err(VmError::PolicyViolation {
                            message: "The recipe and approved guest network scope differ".into(),
                        });
                    }
                }
            }
            match self
                .transport
                .send_envelope(GuestManagementOp::ProjectProcess(request), timeout)
                .await?
            {
                GuestChannelResult::ProjectProcess(state) => Ok(state),
                _ => Err(VmError::GuestChannel {
                    detail: "Missing project process receipt".into(),
                }),
            }
        })
    }

    fn begin_project_lease(&self, id: &str, seconds: u64) -> Result<(), VmError> {
        if id.len() != 64
            || !id
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            || !(1..=600).contains(&seconds)
        {
            return Err(VmError::PolicyViolation {
                message: "Invalid project network scope.".into(),
            });
        }
        self.verify_project_egress(false)?;
        let fw = self.host_firewall.as_ref().ok_or(VmError::NotImplemented)?;
        fw.enable_project_lease(id, seconds)?;
        self.transport
            .set_egress_state(NetworkEgressState::Enabled {
                profile_id: id.to_owned(),
            });
        Ok(())
    }

    fn begin_manual_lease(&self, owner: &str, seconds: u64) -> Result<(), VmError> {
        if !manual_profile(owner) || !(1..=90).contains(&seconds) {
            return Err(VmError::ProjectEgressUnavailable);
        }
        self.verify_project_egress(false)?;
        self.host_firewall
            .as_ref()
            .ok_or(VmError::NotImplemented)?
            .enable_project_lease(owner, seconds)?;
        self.transport
            .set_egress_state(NetworkEgressState::Enabled {
                profile_id: owner.into(),
            });
        self.verify_project_egress(true)
    }

    fn bind_session_web(&self, owner: &str, run: &str, seconds: u64) -> Result<(), VmError> {
        if !manual_profile(owner)
            || !(1..=600).contains(&seconds)
            || run.len() != 64
            || !run
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(VmError::ProjectEgressUnavailable);
        }
        self.verify_project_egress(true)?;
        let mut scope = self
            .session_web
            .lock()
            .map_err(|_| VmError::ProjectEgressUnavailable)?;
        if scope.is_some()
            || !matches!(self.egress_state(),
            NetworkEgressState::Enabled {profile_id} if owner == profile_id)
        {
            return Err(VmError::ProjectEgressUnavailable);
        }
        *scope = Some(WebScope {
            owner: owner.into(),
            run: run.into(),
            expires: std::time::Instant::now() + Duration::from_secs(seconds),
        });
        Ok(())
    }

    fn unbind_session_web(&self, owner: &str, run: &str) -> Result<(), VmError> {
        let mut scope = self
            .session_web
            .lock()
            .map_err(|_| VmError::ProjectEgressUnavailable)?;
        if !scope
            .as_ref()
            .is_some_and(|s| s.owner == owner && s.run == run)
        {
            return Err(VmError::ProjectEgressUnavailable);
        }
        *scope = None;
        Ok(())
    }

    fn renew_manual_lease(&self, id: &str, seconds: u64) -> Result<(), VmError> {
        if !manual_profile(id)
            || !(1..=90).contains(&seconds)
            || !matches!(self.egress_state(), NetworkEgressState::Enabled { profile_id } if profile_id == id)
        {
            return Err(VmError::ProjectEgressUnavailable);
        }
        self.verify_project_egress(true)?;
        self.host_firewall
            .as_ref()
            .ok_or(VmError::NotImplemented)?
            .enable_project_lease(id, seconds)?;
        self.verify_project_egress(true)
    }

    fn verify_project_egress(&self, enabled: bool) -> Result<(), VmError> {
        let firewall = self
            .host_firewall
            .as_deref()
            .ok_or(VmError::NotImplemented)?;
        confirm_project_egress(firewall, &self.transport, enabled, true)
    }

    fn set_egress_state(&self, state: NetworkEgressState) {
        let _ = self.try_set_egress_state(state);
    }

    fn try_set_egress_state(&self, state: NetworkEgressState) -> Result<(), VmError> {
        match state {
            NetworkEgressState::Disabled => {
                self.transport
                    .set_egress_state(NetworkEgressState::Disabled);
                if let Ok(mut scope) = self.session_web.lock() {
                    *scope = None;
                }
                if let Some(fw) = &self.host_firewall {
                    fw.revoke_egress("task_scope_revoked")?;
                }
                Ok(())
            }
            NetworkEgressState::Enabled { ref profile_id } => {
                if let Some(fw) = &self.host_firewall {
                    fw.enable_task_egress(profile_id)?;
                }
                self.transport.set_egress_state(state);
                Ok(())
            }
        }
    }

    fn is_host_firewall_enforced(&self) -> bool {
        self.host_firewall
            .as_ref()
            .is_some_and(|fw| fw.is_host_enforced())
    }

    fn subscribe_display_changes(
        &self,
        mut external_cancel: watch::Receiver<bool>,
    ) -> VmFuture<'_, Result<DisplayObserverSubscription, VmError>> {
        Box::pin(async move {
            let supervisor = Arc::clone(&self.supervisor);
            let transport = Arc::clone(&self.transport);
            let observer_cmd = std::env::var("RUSTED_DISPLAY_OBSERVER_CMD")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "/usr/local/bin/rusted-display-observer".to_string());

            let (tx, rx) = mpsc::channel::<DisplayObserverEvent>(64);
            let (internal_cancel_tx, mut internal_cancel_rx) = watch::channel(false);

            let task = tokio::spawn(async move {
                let mut backoff_ms = 1_000_u64;
                loop {
                    if *external_cancel.borrow() || *internal_cancel_rx.borrow() || tx.is_closed() {
                        break;
                    }
                    let _ = tx
                        .send(DisplayObserverEvent::Status {
                            status: DisplayStreamStatus::Connecting,
                            detail: Some("connecting to guest X11 display observer".to_string()),
                        })
                        .await;

                    let mut argv = transport.build_ssh_argv();
                    argv.push(OsString::from("-o"));
                    argv.push(OsString::from("ServerAliveInterval=10"));
                    argv.push(OsString::from("-o"));
                    argv.push(OsString::from("ServerAliveCountMax=2"));
                    argv.push(OsString::from(format!(
                        "{}@{}",
                        transport.config.guest_user, transport.config.management_host
                    )));
                    argv.push(OsString::from(&observer_cmd));

                    let mut cmd = Command::new(&transport.config.ssh_binary);
                    cmd.args(&argv)
                        .stdin(Stdio::null())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped())
                        .kill_on_drop(true);

                    let mut child = match cmd.spawn() {
                        Ok(c) => c,
                        Err(err) => {
                            let _ = tx
                                .send(DisplayObserverEvent::Status {
                                    status: DisplayStreamStatus::Disconnected,
                                    detail: Some(format!("failed spawning observer ssh: {err}")),
                                })
                                .await;
                            break;
                        }
                    };

                    let Some(stdout) = child.stdout.take() else {
                        let _ = child.kill().await;
                        let _ = child.wait().await;
                        break;
                    };
                    let mut lines = BufReader::new(stdout).lines();
                    let disconnected_reason: Option<String>;

                    loop {
                        tokio::select! {
                            biased;
                            _ = external_cancel.changed() => {
                                if *external_cancel.borrow() {
                                    let _ = child.kill().await;
                                    let _ = child.wait().await;
                                    let _ = tx.send(DisplayObserverEvent::Status {
                                        status: DisplayStreamStatus::Disconnected,
                                        detail: Some("display observer stopped on shutdown".to_string()),
                                    }).await;
                                    return;
                                }
                            }
                            _ = internal_cancel_rx.changed() => {
                                if *internal_cancel_rx.borrow() {
                                    let _ = child.kill().await;
                                    let _ = child.wait().await;
                                    return;
                                }
                            }
                            line_res = lines.next_line() => {
                                match line_res {
                                    Ok(Some(line)) => {
                                        if line.trim().is_empty() {
                                            continue;
                                        }
                                        match serde_json::from_str::<DisplayObserverWireEvent>(&line) {
                                            Ok(DisplayObserverWireEvent::Connected { display, width, height }) => {
                                                backoff_ms = 1_000;
                                                let _ = tx.send(DisplayObserverEvent::Status {
                                                    status: DisplayStreamStatus::Live,
                                                    detail: Some(format!("{display} ({width}x{height})")),
                                                }).await;
                                            }
                                            Ok(DisplayObserverWireEvent::Changed { seq, width, height, region_count: _, reason }) => {
                                                if tx.send(DisplayObserverEvent::DisplayChanged(DisplayChangeNotification {
                                                    seq,
                                                    width,
                                                    height,
                                                    reason,
                                                })).await.is_err() {
                                                    let _ = child.kill().await;
                                                    let _ = child.wait().await;
                                                    return;
                                                }
                                            }
                                            Ok(DisplayObserverWireEvent::Disconnected { reason }) => {
                                                disconnected_reason = Some(reason);
                                                break;
                                            }
                                            Err(err) => {
                                                tracing::warn!("ignoring malformed display observer line: {err}");
                                            }
                                        }
                                    }
                                    Ok(None) => {
                                        disconnected_reason = Some("guest display observer stream closed".to_string());
                                        break;
                                    }
                                    Err(err) => {
                                        disconnected_reason = Some(format!("observer read error: {err}"));
                                        break;
                                    }
                                }
                            }
                        }
                    }

                    let _ = child.kill().await;
                    let _ = child.wait().await;

                    if *external_cancel.borrow() || *internal_cancel_rx.borrow() || tx.is_closed() {
                        break;
                    }

                    let healthy = {
                        let mut guard = supervisor.lock().await;
                        guard.health_check().await.is_ok()
                    };
                    if !healthy {
                        let _ = tx
                            .send(DisplayObserverEvent::Status {
                                status: DisplayStreamStatus::Disconnected,
                                detail: Some("VM offline or unhealthy".to_string()),
                            })
                            .await;
                        break;
                    }

                    let _ = tx
                        .send(DisplayObserverEvent::Status {
                            status: DisplayStreamStatus::Reconnecting,
                            detail: disconnected_reason,
                        })
                        .await;
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_millis(backoff_ms)) => {}
                        _ = external_cancel.changed() => {
                            if *external_cancel.borrow() {
                                break;
                            }
                        }
                        _ = internal_cancel_rx.changed() => {
                            if *internal_cancel_rx.borrow() {
                                break;
                            }
                        }
                    }
                    backoff_ms = (backoff_ms * 2).min(8_000);
                }
            });

            Ok(DisplayObserverSubscription::new(
                rx,
                internal_cancel_tx,
                task,
            ))
        })
    }
}

fn collect_workspace_files(root: &Path) -> Result<Vec<WorkspaceTransferFile>, VmError> {
    let meta = std::fs::symlink_metadata(root).map_err(|err| VmError::GuestChannel {
        detail: format!("failed inspecting staging directory: {err}"),
    })?;
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
        return Err(VmError::GuestChannel {
            detail: "staging root must be a regular non-symlink directory".to_string(),
        });
    }
    let mut out = Vec::new();
    let mut total_bytes: usize = 0;
    collect_workspace_files_rec(root, root, &mut out, &mut total_bytes)?;
    out.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    Ok(out)
}

fn collect_workspace_files_rec(
    root: &Path,
    current: &Path,
    out: &mut Vec<WorkspaceTransferFile>,
    total_bytes: &mut usize,
) -> Result<(), VmError> {
    let entries = std::fs::read_dir(current).map_err(|err| VmError::GuestChannel {
        detail: format!("failed reading staging directory: {err}"),
    })?;
    for entry in entries {
        let entry = entry.map_err(|err| VmError::GuestChannel {
            detail: format!("failed reading staging entry: {err}"),
        })?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|err| VmError::GuestChannel {
            detail: format!("failed stating staging entry: {err}"),
        })?;
        if meta.file_type().is_symlink() {
            return Err(VmError::GuestChannel {
                detail: format!(
                    "symlinks are forbidden in workspace sync: {}",
                    path.display()
                ),
            });
        }
        if meta.file_type().is_dir() {
            collect_workspace_files_rec(root, &path, out, total_bytes)?;
            continue;
        }
        if !meta.file_type().is_file() {
            return Err(VmError::GuestChannel {
                detail: format!(
                    "non-regular file is forbidden in workspace sync: {}",
                    path.display()
                ),
            });
        }
        if out.len() >= MAX_SYNC_FILES {
            return Err(VmError::GuestChannel {
                detail: format!("workspace sync exceeds {MAX_SYNC_FILES} file limit"),
            });
        }
        let rel = path.strip_prefix(root).map_err(|_| VmError::GuestChannel {
            detail: "workspace sync path escaped staging root".to_string(),
        })?;
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        validate_safe_path("relative_path", Path::new(&rel_str), false)?;
        let contents = std::fs::read(&path).map_err(|err| VmError::GuestChannel {
            detail: format!("failed reading staging file {rel_str}: {err}"),
        })?;
        *total_bytes = total_bytes
            .checked_add(contents.len())
            .filter(|&sum| sum <= MAX_SYNC_TOTAL_BYTES)
            .ok_or_else(|| VmError::GuestChannel {
                detail: format!("workspace sync exceeds {MAX_SYNC_TOTAL_BYTES} total byte limit"),
            })?;
        let digest = sha256_hex(&contents);
        out.push(WorkspaceTransferFile {
            relative_path: rel_str,
            contents,
            sha256_hex: digest,
        });
    }
    Ok(())
}

fn write_workspace_files(root: &Path, files: &[WorkspaceTransferFile]) -> Result<(), VmError> {
    if files.len() > MAX_SYNC_FILES {
        return Err(VmError::GuestChannel {
            detail: format!("workspace return exceeds {MAX_SYNC_FILES} file limit"),
        });
    }
    std::fs::create_dir_all(root).map_err(|err| VmError::GuestChannel {
        detail: format!("failed creating workspace return directory: {err}"),
    })?;
    let root_meta = std::fs::symlink_metadata(root).map_err(|err| VmError::GuestChannel {
        detail: format!("failed stating workspace return directory: {err}"),
    })?;
    if root_meta.file_type().is_symlink() || !root_meta.file_type().is_dir() {
        return Err(VmError::GuestChannel {
            detail: "workspace return root must be a regular non-symlink directory".to_string(),
        });
    }
    let mut total_bytes: usize = 0;
    for file in files {
        validate_safe_path("relative_path", Path::new(&file.relative_path), false)?;
        total_bytes = total_bytes
            .checked_add(file.contents.len())
            .filter(|&sum| sum <= MAX_SYNC_TOTAL_BYTES)
            .ok_or_else(|| VmError::GuestChannel {
                detail: format!("workspace return exceeds {MAX_SYNC_TOTAL_BYTES} total byte limit"),
            })?;
        let actual_digest = sha256_hex(&file.contents);
        if actual_digest != file.sha256_hex {
            return Err(VmError::GuestChannel {
                detail: format!(
                    "SHA-256 mismatch for returned workspace file {}",
                    file.relative_path
                ),
            });
        }
        let dest = root.join(&file.relative_path);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|err| VmError::GuestChannel {
                detail: format!("failed creating parent directory: {err}"),
            })?;
        }
        if let Ok(meta) = std::fs::symlink_metadata(&dest)
            && (meta.file_type().is_symlink() || !meta.file_type().is_file())
        {
            return Err(VmError::GuestChannel {
                detail: format!(
                    "refusing to overwrite symlink or non-regular file at {}",
                    file.relative_path
                ),
            });
        }
        std::fs::write(&dest, &file.contents).map_err(|err| VmError::GuestChannel {
            detail: format!(
                "failed writing returned workspace file {}: {err}",
                file.relative_path
            ),
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_ssh_config(dir: &Path) -> Result<SshManagementConfig, Box<dyn std::error::Error>> {
        let ssh_bin = dir.join("fake_ssh.sh");
        let key_path = dir.join("id_ed25519");
        let known_hosts = dir.join("known_hosts");
        crate::install_fixture(&ssh_bin, "#!/bin/sh\necho '{}'\n")?;
        std::fs::write(&key_path, "fake-key")?;
        std::fs::write(&known_hosts, "127.0.0.1 ssh-ed25519 AAAA\n")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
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
        let temp = std::env::temp_dir().join(format!("rusted_ssh_cfg_test-{}", std::process::id()));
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
        let temp =
            std::env::temp_dir().join(format!("rusted_ssh_argv_test-{}", std::process::id()));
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
        assert!(argv.starts_with(&["-F".to_owned(), "/dev/null".to_owned(), "-T".to_owned()]));
        assert!(argv.contains(&"IdentityAgent=none".to_owned()));
        assert!(argv.contains(&"GlobalKnownHostsFile=/dev/null".to_owned()));
        assert!(argv.contains(&"StrictHostKeyChecking=yes".to_string()));
        assert!(argv.contains(&"IdentitiesOnly=yes".to_string()));
        assert!(argv.contains(&"rusted@127.0.0.1".to_string()));
        let _ = std::fs::remove_dir_all(&temp);
        Ok(())
    }

    #[tokio::test]
    async fn ssh_transport_correlates_envelopes_and_rejects_egress_when_disabled()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp =
            std::env::temp_dir().join(format!("rusted_ssh_exec_test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        std::fs::create_dir_all(&temp)?;
        let mut cfg = sample_ssh_config(&temp)?;
        let fake_ssh = temp.join("fake_ssh_echo.sh");
        crate::install_fixture(
            &fake_ssh,
            "#!/bin/sh\nread _line\nprintf '{\"protocol_version\":1,\"correlation_id\":1,\"ok\":true,\"result\":{\"kind\":\"exec\",\"exit_code\":0,\"stdout\":\"ok\",\"stderr\":\"\",\"truncated\":false},\"error\":null}'\n",
        )?;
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

    #[test]
    fn workspace_transfer_roundtrip_verifies_sha256_and_rejects_tampering()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = std::env::temp_dir().join(format!(
            "rusted_workspace_transfer_test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&temp);
        let src = temp.join("src");
        let dst = temp.join("dst");
        std::fs::create_dir_all(src.join("nested"))?;
        std::fs::write(src.join("hello.txt"), b"hello rusted")?;
        std::fs::write(src.join("nested/data.bin"), [1_u8, 2, 3, 4])?;

        let collected = collect_workspace_files(&src)?;
        assert_eq!(collected.len(), 2);
        assert_eq!(collected[0].relative_path, "hello.txt");
        assert_eq!(collected[1].relative_path, "nested/data.bin");

        write_workspace_files(&dst, &collected)?;
        assert_eq!(std::fs::read(dst.join("hello.txt"))?, b"hello rusted");
        assert_eq!(std::fs::read(dst.join("nested/data.bin"))?, [1, 2, 3, 4]);

        let mut tampered = collected;
        tampered[0].contents.push(b'!');
        let Err(err) = write_workspace_files(&dst, &tampered) else {
            return Err("tampered digest must fail".into());
        };
        assert!(err.to_string().contains("SHA-256 mismatch"));

        let traversal = vec![WorkspaceTransferFile {
            relative_path: "../escape.txt".to_string(),
            contents: b"bad".to_vec(),
            sha256_hex: sha256_hex(b"bad"),
        }];
        assert!(write_workspace_files(&dst, &traversal).is_err());

        let _ = std::fs::remove_dir_all(&temp);
        Ok(())
    }

    struct StubHostFirewall {
        timed: bool,
        fail_allow: bool,
        calls: std::sync::Mutex<Vec<String>>,
        first_probe: std::sync::OnceLock<std::thread::ThreadId>,
    }

    impl HostEgressFirewall for StubHostFirewall {
        fn enable_project_lease(&self, owner: &str, seconds: u64) -> Result<(), VmError> {
            assert!(self.timed && (1..=90).contains(&seconds));
            self.enable_task_egress(owner)
        }

        fn probe_project_status(&self) -> Result<String, VmError> {
            if self.timed {
                self.probe_status()
            } else {
                Err(VmError::ProjectEgressUnavailable)
            }
        }
        fn enforce_default_denied(&self) -> Result<(), VmError> {
            if let Ok(mut g) = self.calls.lock() {
                g.push("deny-default".to_string());
            }
            Ok(())
        }

        fn enable_task_egress(&self, task_id: &str) -> Result<(), VmError> {
            if let Ok(mut g) = self.calls.lock() {
                g.push(format!("allow:{task_id}"));
            }
            if self.fail_allow {
                return Err(VmError::PolicyViolation {
                    message: "host firewall allow rejected".to_string(),
                });
            }
            Ok(())
        }

        fn revoke_egress(&self, reason: &str) -> Result<(), VmError> {
            if let Ok(mut g) = self.calls.lock() {
                g.push(format!("revoke:{reason}"));
            }
            Ok(())
        }

        fn probe_status(&self) -> Result<String, VmError> {
            self.first_probe.get_or_init(|| std::thread::current().id());
            let allowed = self
                .calls
                .lock()
                .ok()
                .and_then(|g| g.last().map(|s| s.starts_with("allow:")))
                .unwrap_or(false);
            Ok(if allowed && !self.fail_allow {
                "allow".to_string()
            } else {
                "deny".to_string()
            })
        }
    }

    #[tokio::test]
    async fn qemu_guest_client_fails_closed_when_host_firewall_denies_or_revokes()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp =
            std::env::temp_dir().join(format!("rusted_vm_fw_fail_closed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        std::fs::create_dir_all(&temp)?;
        let key_path = temp.join("id_ed25519");
        let known_hosts = temp.join("known_hosts");
        std::fs::write(&key_path, "dummy-key")?;
        std::fs::write(
            &known_hosts,
            "169.254.42.2 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAA\n",
        )?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600))?;
        }

        let transport = Arc::new(SshGuestTransport::new(SshManagementConfig {
            ssh_binary: PathBuf::from("/usr/bin/ssh"),
            management_host: "169.254.42.2".to_string(),
            management_port: 22,
            guest_user: "rusted".to_string(),
            private_key_path: key_path,
            known_hosts_path: known_hosts,
            guest_agent_command: "/usr/local/bin/rusted-guest-agent".to_string(),
            connect_timeout_secs: 5,
        })?);
        let sup = Arc::new(tokio::sync::Mutex::new(VmSupervisor::new(
            crate::config::VmConfig {
                vm_id: "fw-test-vm".to_string(),
                qemu_binary: PathBuf::from("/usr/bin/qemu-system-x86_64"),
                enable_kvm: true,
                machine_type: "q35".to_string(),
                cpu_model: "host".to_string(),
                resources: crate::config::VmResourceLimits::default(),
                disk: crate::config::VmDiskConfig {
                    base_image: PathBuf::from("/var/lib/rusted/ubuntu-base.qcow2"),
                    overlay_image: temp.join("overlay.qcow2"),
                    interface: crate::config::DiskInterface::VirtioBlk,
                    snapshot_mode: false,
                },
                qmp: crate::config::QmpSocketConfig::new(temp.join("qmp.sock")),
                network: crate::config::VmNetworkConfig::default(),
                runtime_dir: temp.clone(),
                display: crate::config::VmDisplayConfig::None,
                timeouts: crate::config::VmTimeouts::default(),
            },
        )?));

        // 1. Failing host firewall keeps transport egress Disabled (fail closed).
        let failing_fw = Arc::new(StubHostFirewall {
            timed: false,
            fail_allow: true,
            calls: std::sync::Mutex::new(Vec::new()),
            first_probe: Default::default(),
        });
        let client_fail = QemuGuestRuntimeClient::with_host_firewall(
            Arc::clone(&sup),
            Arc::clone(&transport),
            temp.join("shots"),
            Some(failing_fw),
        );
        assert!(client_fail.is_host_firewall_enforced());
        assert!(
            client_fail
                .try_set_egress_state(NetworkEgressState::Enabled {
                    profile_id: "task-1".to_string()
                })
                .is_err()
        );
        assert_eq!(client_fail.egress_state(), NetworkEgressState::Disabled);

        // 2. Working host firewall transitions deny -> allow -> revoke cleanly.
        let ok_fw = Arc::new(StubHostFirewall {
            timed: false,
            fail_allow: false,
            calls: std::sync::Mutex::new(Vec::new()),
            first_probe: Default::default(),
        });
        let client_ok = QemuGuestRuntimeClient::with_host_firewall(
            sup,
            transport,
            temp.join("shots"),
            Some(Arc::clone(&ok_fw) as Arc<dyn HostEgressFirewall>),
        );
        client_ok.enforce_default_denied_egress()?;
        client_ok.try_set_egress_state(NetworkEgressState::Enabled {
            profile_id: "task-2".to_string(),
        })?;
        assert!(matches!(
            client_ok.egress_state(),
            NetworkEgressState::Enabled { .. }
        ));
        client_ok.try_set_egress_state(NetworkEgressState::Disabled)?;
        assert_eq!(client_ok.egress_state(), NetworkEgressState::Disabled);

        {
            let calls = ok_fw.calls.lock().map_err(|_| "lock poisoned")?;
            assert_eq!(
                *calls,
                vec!["deny-default", "allow:task-2", "revoke:task_scope_revoked"]
            );
        }

        // A mismatch must fail before preparing an SSH request. The helper
        // must not run on this single-threaded async executor.
        let next = || {
            client_ok
                .transport()
                .next_correlation_id
                .load(Ordering::Relaxed)
        };
        let before = next();
        ok_fw.enable_task_egress("external")?;
        assert!(matches!(
            client_ok
                .check_project_account(Duration::from_secs(1), false)
                .await,
            Err(VmError::PolicyViolation { .. })
        ));
        assert_eq!(next(), before);
        let thread = ok_fw.first_probe.get().ok_or("missing firewall probe")?;
        assert_ne!(*thread, std::thread::current().id());
        ok_fw.revoke_egress("test")?;
        // A legacy firewall can report "deny" but has no project lease.
        assert!(matches!(
            client_ok
                .check_project_account(Duration::from_secs(1), true)
                .await,
            Err(VmError::ProjectEgressUnavailable)
        ));
        assert!(client_ok.verify_project_egress(false).is_err());
        assert_eq!(next(), before);

        client_ok.enable_persistent_egress(PROTOTYPE_PERSISTENT_EGRESS_PROFILE)?;
        assert_eq!(
            client_ok.egress_state(),
            NetworkEgressState::Enabled {
                profile_id: PROTOTYPE_PERSISTENT_EGRESS_PROFILE.to_string(),
            }
        );

        // The operator grant gives no browser run permission. A nested web
        // action has its own ID and cannot reconnect a disconnected guest.
        let timed = Arc::new(StubHostFirewall {
            timed: true,
            fail_allow: false,
            calls: Default::default(),
            first_probe: Default::default(),
        });
        let client = QemuGuestRuntimeClient::with_host_firewall(
            client_ok.supervisor.clone(),
            client_ok.transport.clone(),
            temp.join("manual"),
            Some(timed.clone()),
        );
        client.enforce_default_denied_egress()?;
        let owner = format!("vm-internet-{}", "d".repeat(32));
        let run = "c".repeat(64);
        client.begin_manual_lease(&owner, 90)?;
        assert!(client.bind_session_web("wrong", &run, 30).is_err());
        client.bind_session_web(&owner, &run, 30)?;
        assert!(client.bind_session_web(&owner, &run, 30).is_err());
        assert!(client.unbind_session_web(&owner, "other").is_err());
        client.renew_manual_lease(&owner, 90)?;
        client.unbind_session_web(&owner, &run)?;
        client.verify_project_egress(true)?;
        timed.revoke_egress("expiry")?;
        assert!(client.renew_manual_lease(&owner, 90).is_err());
        assert_eq!(timed.probe_status()?, "deny");
        client.try_set_egress_state(NetworkEgressState::Disabled)?;
        assert!(client.bind_session_web(&owner, &run, 30).is_err());
        assert!(client.renew_manual_lease(&owner, 90).is_err());
        client.verify_project_egress(false)?;

        let _ = std::fs::remove_dir_all(&temp);
        Ok(())
    }

    #[tokio::test]
    async fn display_observer_subscription_streams_events_and_kills_child_on_cancel()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp =
            std::env::temp_dir().join(format!("rusted_vm_display_sub_test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        std::fs::create_dir_all(&temp)?;

        let key_path = temp.join("id_ed25519");
        let known_hosts = temp.join("known_hosts");
        let fake_ssh = temp.join("fake_ssh.sh");
        let pid_file = temp.join("child.pid");
        std::fs::write(&key_path, "dummy-key")?;
        std::fs::write(
            &known_hosts,
            "169.254.42.2 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAA\n",
        )?;
        crate::install_fixture(
            &fake_ssh,
            format!(
                "#!/bin/sh\necho $$ > \"{}\"\necho '{{\"type\":\"connected\",\"display\":\":0\",\"width\":1280,\"height\":800}}'\necho '{{\"type\":\"changed\",\"seq\":1,\"width\":1280,\"height\":800,\"region_count\":2,\"reason\":\"damage\"}}'\nexec sleep 30\n",
                pid_file.display()
            ),
        )?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600))?;
        }

        let transport = Arc::new(SshGuestTransport::new(SshManagementConfig {
            ssh_binary: fake_ssh.clone(),
            management_host: "169.254.42.2".to_string(),
            management_port: 22,
            guest_user: "rusted".to_string(),
            private_key_path: key_path.clone(),
            known_hosts_path: known_hosts.clone(),
            guest_agent_command: "/usr/local/bin/rusted-guest-agent".to_string(),
            connect_timeout_secs: 5,
        })?);
        let sup = Arc::new(tokio::sync::Mutex::new(VmSupervisor::new(
            crate::config::VmConfig {
                vm_id: "obs-test-vm".to_string(),
                qemu_binary: PathBuf::from("/usr/bin/qemu-system-x86_64"),
                enable_kvm: true,
                machine_type: "q35".to_string(),
                cpu_model: "host".to_string(),
                resources: crate::config::VmResourceLimits::default(),
                disk: crate::config::VmDiskConfig {
                    base_image: PathBuf::from("/var/lib/rusted/ubuntu-base.qcow2"),
                    overlay_image: temp.join("overlay.qcow2"),
                    interface: crate::config::DiskInterface::VirtioBlk,
                    snapshot_mode: false,
                },
                qmp: crate::config::QmpSocketConfig::new(temp.join("qmp.sock")),
                network: crate::config::VmNetworkConfig::default(),
                runtime_dir: temp.clone(),
                display: crate::config::VmDisplayConfig::None,
                timeouts: crate::config::VmTimeouts::default(),
            },
        )?));

        let client = QemuGuestRuntimeClient::with_host_firewall(
            Arc::clone(&sup),
            Arc::clone(&transport),
            temp.join("shots"),
            None,
        );
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let mut sub = client.subscribe_display_changes(cancel_rx).await?;

        let ev1 = tokio::time::timeout(Duration::from_secs(3), sub.rx.recv())
            .await?
            .ok_or("expected Connecting")?;
        assert!(matches!(
            ev1,
            DisplayObserverEvent::Status {
                status: DisplayStreamStatus::Connecting,
                ..
            }
        ));
        let ev2 = tokio::time::timeout(Duration::from_secs(3), sub.rx.recv())
            .await?
            .ok_or("expected Live")?;
        assert!(matches!(
            ev2,
            DisplayObserverEvent::Status {
                status: DisplayStreamStatus::Live,
                ..
            }
        ));
        let ev3 = tokio::time::timeout(Duration::from_secs(3), sub.rx.recv())
            .await?
            .ok_or("expected DisplayChanged")?;
        assert!(matches!(
            ev3,
            DisplayObserverEvent::DisplayChanged(DisplayChangeNotification {
                seq: 1,
                width: 1280,
                height: 800,
                ..
            })
        ));

        let pid_str = std::fs::read_to_string(&pid_file)?;
        let child_pid = pid_str.trim();
        assert!(!child_pid.is_empty());

        cancel_tx.send(true)?;
        let ev4 = tokio::time::timeout(Duration::from_secs(3), sub.rx.recv())
            .await?
            .ok_or("expected Disconnected on cancel")?;
        assert!(matches!(
            ev4,
            DisplayObserverEvent::Status {
                status: DisplayStreamStatus::Disconnected,
                ..
            }
        ));
        // Give kernel a brief moment to reap the killed child process.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !PathBuf::from(format!("/proc/{child_pid}")).exists(),
            "child observer process {child_pid} leaked after cancellation"
        );

        // Dead observer when VM is stopped reports Disconnected cleanly.
        let dead_ssh = temp.join("dead_ssh.sh");
        crate::install_fixture(&dead_ssh, "#!/bin/sh\nexit 1\n")?;
        let dead_transport = Arc::new(SshGuestTransport::new(SshManagementConfig {
            ssh_binary: dead_ssh,
            management_host: "169.254.42.2".to_string(),
            management_port: 22,
            guest_user: "rusted".to_string(),
            private_key_path: key_path,
            known_hosts_path: known_hosts,
            guest_agent_command: "/usr/local/bin/rusted-guest-agent".to_string(),
            connect_timeout_secs: 5,
        })?);
        let dead_client = QemuGuestRuntimeClient::with_host_firewall(
            sup,
            dead_transport,
            temp.join("shots2"),
            None,
        );
        let (_tx2, rx2) = watch::channel(false);
        let mut sub2 = dead_client.subscribe_display_changes(rx2).await?;
        let mut saw_disconnected = false;
        for _ in 0..4 {
            match tokio::time::timeout(Duration::from_secs(2), sub2.rx.recv()).await {
                Ok(Some(DisplayObserverEvent::Status {
                    status: DisplayStreamStatus::Disconnected,
                    ..
                })) => {
                    saw_disconnected = true;
                    break;
                }
                Ok(Some(_)) => continue,
                _ => break,
            }
        }
        assert!(
            saw_disconnected,
            "expected Disconnected when dead observer exits on offline VM"
        );

        let _ = std::fs::remove_dir_all(&temp);
        Ok(())
    }
}
