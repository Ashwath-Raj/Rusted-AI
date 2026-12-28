//! Host-side network egress enforcement for the isolated QEMU guest.
//!
//! Ensures guest internet egress is enforced outside the guest VM and cannot
//! be bypassed by arbitrary guest processes. Only fixed, non-interactive
//! invocations of the privileged `rusted-ai-egress-ctl` helper are permitted.

use crate::error::VmError;
use std::io::{Read, Write};
use std::os::{fd::OwnedFd, unix::net::UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const HELPER_TIMEOUT: Duration = Duration::from_secs(4);

/// Default path to the narrow, least-privilege host nftables helper script.
pub const DEFAULT_HOST_EGRESS_HELPER: &str = "/usr/local/sbin/rusted-ai-egress-ctl";

/// Fixed operational command passed to the host egress firewall helper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostEgressCommand {
    /// Enforce default-denied forwarding for the guest TAP interface.
    Deny,
    /// Permit task-scoped outbound NAT forwarding for the guest TAP interface.
    Allow,
    /// A short-lived approval with a kernel-enforced expiry.
    Lease(u64),
    /// Query current host firewall/TAP readiness without changing rules.
    Status,
    /// Only a helper with kernel-enforced deadlines can answer this query.
    ProjectStatus,
}

impl HostEgressCommand {
    /// Exact CLI verb passed to `rusted-ai-egress-ctl`.
    #[must_use]
    pub const fn as_arg(self) -> &'static str {
        match self {
            Self::Deny => "deny",
            Self::Allow => "allow",
            Self::Lease(_) => "lease",
            Self::Status => "status",
            Self::ProjectStatus => "project-status",
        }
    }
}

/// Abstract host-side network egress firewall boundary.
pub trait HostEgressFirewall: Send + Sync {
    /// Ensures the host-side guest firewall starts in the default-denied state.
    fn enforce_default_denied(&self) -> Result<(), VmError>;

    /// Enables task-scoped guest outbound forwarding via the host firewall.
    fn enable_task_egress(&self, task_id: &str) -> Result<(), VmError>;

    /// A project requires a firewall-enforced deadline even on process loss.
    fn enable_project_lease(&self, _task_id: &str, _seconds: u64) -> Result<(), VmError> {
        Err(VmError::PolicyViolation {
            message: "Timed project network access is unavailable.".into(),
        })
    }

    /// Immediately revokes guest outbound forwarding on completion, failure, or cancellation.
    fn revoke_egress(&self, reason: &str) -> Result<(), VmError>;

    /// Queries the host firewall status string (`deny`/`allow`).
    fn probe_status(&self) -> Result<String, VmError>;

    /// Distinguish a timed lease from the legacy, unbounded allow rule.
    fn probe_project_status(&self) -> Result<String, VmError> {
        Err(VmError::ProjectEgressUnavailable)
    }

    /// Returns `true` when backed by a real host-level firewall (`nftables`).
    fn is_host_enforced(&self) -> bool {
        true
    }
}

/// Linux `nftables` host egress controller invoking `sudo -n` with a fixed helper and verb.
///
/// Fails closed if `sudo -n` or the helper binary is missing, unexecutable, or exits non-zero.
#[derive(Debug, Clone)]
pub struct NftablesHostFirewall {
    helper_path: PathBuf,
}

impl Default for NftablesHostFirewall {
    fn default() -> Self {
        Self {
            helper_path: PathBuf::from(DEFAULT_HOST_EGRESS_HELPER),
        }
    }
}

impl NftablesHostFirewall {
    /// Creates an [`NftablesHostFirewall`] using an explicit validated helper path.
    pub fn new(helper_path: impl Into<PathBuf>) -> Result<Self, VmError> {
        let path = helper_path.into();
        if !path.is_absolute() {
            return Err(VmError::InvalidConfig {
                message: format!(
                    "host egress firewall helper path '{}' must be absolute",
                    path.display()
                ),
            });
        }
        let raw = path.to_str().ok_or_else(|| VmError::InvalidConfig {
            message: "host egress firewall helper path must be valid UTF-8".to_string(),
        })?;
        if raw.chars().any(char::is_whitespace) || raw.contains('\0') {
            return Err(VmError::InvalidConfig {
                message: "host egress firewall helper path contains forbidden whitespace/NUL"
                    .to_string(),
            });
        }
        Ok(Self { helper_path: path })
    }

    /// Returns the configured helper path.
    #[must_use]
    pub fn helper_path(&self) -> &Path {
        &self.helper_path
    }

    fn run_helper(&self, cmd: HostEgressCommand) -> Result<String, VmError> {
        if !self.helper_path.is_file() {
            return Err(VmError::PolicyViolation {
                message: format!(
                    "host egress firewall helper '{}' is not installed; run scripts/setup-host-tap-and-firewall.sh with sudo",
                    self.helper_path.display()
                ),
            });
        }

        if matches!(cmd,HostEgressCommand::Lease(s) if !(1..=600).contains(&s)) {
            return Err(VmError::PolicyViolation {
                message: "Invalid network deadline".into(),
            });
        }
        // A descendant may retain stdout after the foreground process exits.
        // Never block on EOF, inherit a terminal, or collect arbitrary stderr.
        let (reply, writer) = UnixStream::pair().map_err(|_| unavailable(cmd))?;
        reply.set_nonblocking(true).map_err(|_| unavailable(cmd))?;
        let mut child = Command::new("/usr/bin/sudo")
            .arg("-n")
            .arg(&self.helper_path)
            .arg(cmd.as_arg())
            .stdin(if matches!(cmd, HostEgressCommand::Lease(_)) {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::from(OwnedFd::from(writer)))
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| VmError::PolicyViolation {
                message: format!(
                    "failed invoking host egress firewall helper '{}': {err}",
                    self.helper_path.display()
                ),
            })?;

        if let HostEgressCommand::Lease(seconds) = cmd
            && !child
                .stdin
                .take()
                .is_some_and(|mut pipe| writeln!(pipe, "{seconds}").is_ok())
        {
            stop_helper(child);
            return Err(VmError::PolicyViolation {
                message: "Unable to specify the network deadline.".into(),
            });
        }
        confirmation(child, reply, cmd, HELPER_TIMEOUT)
    }
}

fn unavailable(cmd: HostEgressCommand) -> VmError {
    VmError::PolicyViolation {
        message: format!(
            "Cannot confirm guest firewall '{}'. Check the TAP and updated host helper.",
            cmd.as_arg()
        ),
    }
}

fn stop_helper(mut child: Child) {
    if child.kill().is_ok() {
        let _ = child.wait();
    } else {
        let _ = child.try_wait();
    }
}

fn confirmation(
    mut child: Child,
    reply: UnixStream,
    cmd: HostEgressCommand,
    timeout: Duration,
) -> Result<String, VmError> {
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return Err(unavailable(cmd)),
            Ok(None) if started.elapsed() < timeout => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                stop_helper(child);
                return Err(unavailable(cmd));
            }
        }
    }
    let mut text = String::new();
    let size = reply
        .take(65)
        .read_to_string(&mut text)
        .map_err(|_| unavailable(cmd))?;
    let value = text.trim();
    let expected = match cmd {
        HostEgressCommand::Status => matches!(value, "deny" | "allow"),
        HostEgressCommand::ProjectStatus => matches!(value, "timed-deny" | "timed-allow"),
        _ => value == cmd.as_arg(),
    };
    if size > 64 || !expected {
        return Err(unavailable(cmd));
    }
    Ok(value.strip_prefix("timed-").unwrap_or(value).to_owned())
}

impl HostEgressFirewall for NftablesHostFirewall {
    fn enforce_default_denied(&self) -> Result<(), VmError> {
        self.run_helper(HostEgressCommand::Deny).map(|_| ())
    }

    fn enable_task_egress(&self, _task_id: &str) -> Result<(), VmError> {
        self.run_helper(HostEgressCommand::Allow).map(|_| ())
    }

    fn enable_project_lease(&self, _task_id: &str, seconds: u64) -> Result<(), VmError> {
        self.run_helper(HostEgressCommand::Lease(seconds))
            .map(|_| ())
    }

    fn revoke_egress(&self, _reason: &str) -> Result<(), VmError> {
        self.run_helper(HostEgressCommand::Deny).map(|_| ())
    }

    fn probe_status(&self) -> Result<String, VmError> {
        self.run_helper(HostEgressCommand::Status)
    }

    fn probe_project_status(&self) -> Result<String, VmError> {
        self.run_helper(HostEgressCommand::ProjectStatus)
            .map_err(|_| VmError::ProjectEgressUnavailable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sys_009_helper_requires_timely_exact_acknowledgement()
    -> Result<(), Box<dyn std::error::Error>> {
        let response = |text: &str, cmd| -> Result<_, Box<dyn std::error::Error>> {
            let (reader, writer) = UnixStream::pair()?;
            reader.set_nonblocking(true)?;
            let child = Command::new("/usr/bin/printf")
                .args(["%s", text])
                .stdout(Stdio::from(OwnedFd::from(writer)))
                .spawn()?;
            Ok(confirmation(child, reader, cmd, HELPER_TIMEOUT))
        };
        use HostEgressCommand::*;
        assert_eq!(response("deny\n", Status)??, "deny");
        assert_eq!(response("allow\n", Status)??, "allow");
        assert_eq!(response("timed-deny\n", ProjectStatus)??, "deny");
        assert_eq!(response("timed-allow\n", ProjectStatus)??, "allow");
        assert!(response("deny\n", ProjectStatus)?.is_err());
        assert!(response("allow\n", ProjectStatus)?.is_err());
        assert!(response("timed-allow\n", Status)?.is_err());
        assert_eq!(response("lease\n", Lease(10))??, "lease");
        assert!(response("allow", Deny)?.is_err());
        assert!(response("lease", Status)?.is_err());
        assert!(response("allow\ndeny", Status)?.is_err());
        assert!(response(&format!("{}allow", " ".repeat(64)), Status)?.is_err());
        let (reader, _held) = UnixStream::pair()?;
        reader.set_nonblocking(true)?;
        let child = Command::new("/usr/bin/true").spawn()?;
        assert!(confirmation(child, reader, Status, HELPER_TIMEOUT).is_err());
        let (reader, _held) = UnixStream::pair()?;
        reader.set_nonblocking(true)?;
        let child = Command::new("/usr/bin/sleep").arg("10").spawn()?;
        let started = Instant::now();
        assert!(confirmation(child, reader, Status, Duration::from_millis(50)).is_err());
        assert!(started.elapsed() < Duration::from_secs(3));
        Ok(())
    }

    #[test]
    fn nftables_firewall_rejects_relative_or_unsafe_helper_paths() {
        assert!(matches!(
            NftablesHostFirewall::new("relative/rusted-ai-egress-ctl"),
            Err(VmError::InvalidConfig { .. })
        ));
        assert!(matches!(
            NftablesHostFirewall::new("/usr/local/sbin/rusted ctl"),
            Err(VmError::InvalidConfig { .. })
        ));
    }

    #[test]
    fn nftables_firewall_fails_closed_when_helper_missing() -> Result<(), Box<dyn std::error::Error>>
    {
        let fw = NftablesHostFirewall::new("/nonexistent/rusted-ai-egress-ctl")?;
        assert!(matches!(
            fw.enable_task_egress("task-1"),
            Err(VmError::PolicyViolation { .. })
        ));
        assert!(matches!(
            fw.enforce_default_denied(),
            Err(VmError::PolicyViolation { .. })
        ));
        Ok(())
    }
}
