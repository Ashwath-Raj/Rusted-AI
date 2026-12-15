//! Host-side network egress enforcement for the isolated QEMU guest.
//!
//! Ensures guest internet egress is enforced outside the guest VM and cannot
//! be bypassed by arbitrary guest processes. Only fixed, non-interactive
//! invocations of the privileged `rusted-ai-egress-ctl` helper are permitted.

use crate::error::VmError;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Default path to the narrow, least-privilege host nftables helper script.
pub const DEFAULT_HOST_EGRESS_HELPER: &str = "/usr/local/sbin/rusted-ai-egress-ctl";

/// Fixed operational command passed to the host egress firewall helper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostEgressCommand {
    /// Enforce default-denied forwarding for the guest TAP interface.
    Deny,
    /// Permit task-scoped outbound NAT forwarding for the guest TAP interface.
    Allow,
    /// Query current host firewall/TAP readiness without changing rules.
    Status,
}

impl HostEgressCommand {
    /// Exact CLI verb passed to `rusted-ai-egress-ctl`.
    #[must_use]
    pub const fn as_arg(self) -> &'static str {
        match self {
            Self::Deny => "deny",
            Self::Allow => "allow",
            Self::Status => "status",
        }
    }
}

/// Abstract host-side network egress firewall boundary.
pub trait HostEgressFirewall: Send + Sync {
    /// Ensures the host-side guest firewall starts in the default-denied state.
    fn enforce_default_denied(&self) -> Result<(), VmError>;

    /// Enables task-scoped guest outbound forwarding via the host firewall.
    fn enable_task_egress(&self, task_id: &str) -> Result<(), VmError>;

    /// Immediately revokes guest outbound forwarding on completion, failure, or cancellation.
    fn revoke_egress(&self, reason: &str) -> Result<(), VmError>;

    /// Queries the host firewall status string (`deny`/`allow`).
    fn probe_status(&self) -> Result<String, VmError>;

    /// Returns `true` when backed by a real host-level firewall (`nftables`).
    fn is_host_enforced(&self) -> bool {
        true
    }
}

/// Linux `nftables` host egress controller invoking `sudo -n <helper> <allow|deny|status>`.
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

        let output = Command::new("sudo")
            .arg("-n")
            .arg(&self.helper_path)
            .arg(cmd.as_arg())
            .output()
            .map_err(|err| VmError::PolicyViolation {
                message: format!(
                    "failed invoking host egress firewall helper '{}': {err}",
                    self.helper_path.display()
                ),
            })?;

        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if !output.status.success() {
            let detail = if stderr.is_empty() { stdout } else { stderr };
            return Err(VmError::PolicyViolation {
                message: format!(
                    "host egress firewall command '{}' failed ({}): {detail}",
                    cmd.as_arg(),
                    output.status
                ),
            });
        }
        Ok(stdout)
    }
}

impl HostEgressFirewall for NftablesHostFirewall {
    fn enforce_default_denied(&self) -> Result<(), VmError> {
        self.run_helper(HostEgressCommand::Deny).map(|_| ())
    }

    fn enable_task_egress(&self, _task_id: &str) -> Result<(), VmError> {
        self.run_helper(HostEgressCommand::Allow).map(|_| ())
    }

    fn revoke_egress(&self, _reason: &str) -> Result<(), VmError> {
        self.run_helper(HostEgressCommand::Deny).map(|_| ())
    }

    fn probe_status(&self) -> Result<String, VmError> {
        self.run_helper(HostEgressCommand::Status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
