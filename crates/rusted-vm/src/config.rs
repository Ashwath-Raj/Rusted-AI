//! Typed QEMU/KVM virtual machine configuration and argument-vector builder.
//!
//! All QEMU invocations are constructed as explicit [`OsString`] argument vectors.
//! Shell command strings, TCP QMP listeners, host-home mounts, bridged networking,
//! and inbound port forwarding are rejected by validation.

use crate::error::VmError;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Default maximum QMP JSON frame size in bytes (1 MiB).
pub const DEFAULT_MAX_QMP_FRAME_BYTES: usize = 1024 * 1024;
/// Minimum allowed QMP JSON frame size in bytes (4 KiB).
pub const MIN_QMP_FRAME_BYTES: usize = 4096;
/// Maximum allowed QMP JSON frame size in bytes (16 MiB).
pub const MAX_QMP_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// Default bounded capacity for the QMP async event queue.
pub const DEFAULT_QMP_EVENT_QUEUE_CAPACITY: usize = 128;
/// Default bounded limit for concurrent in-flight QMP commands.
pub const DEFAULT_QMP_PENDING_LIMIT: usize = 32;

/// Minimum allowed guest vCPU count.
pub const MIN_VCPUS: u16 = 1;
/// Maximum allowed guest vCPU count.
pub const MAX_VCPUS: u16 = 64;
/// Minimum allowed guest RAM in MiB.
pub const MIN_MEMORY_MIB: u32 = 512;
/// Maximum allowed guest RAM in MiB (128 GiB).
pub const MAX_MEMORY_MIB: u32 = 131_072;

/// Disk controller interface exposed to the guest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DiskInterface {
    /// Paravirtualized virtio-blk device.
    #[default]
    VirtioBlk,
}

impl DiskInterface {
    const fn qemu_if_arg(self) -> &'static str {
        match self {
            Self::VirtioBlk => "virtio",
        }
    }
}

/// Guest compute and memory resource limits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmResourceLimits {
    /// Number of virtual CPUs allocated to the guest.
    pub vcpus: u16,
    /// Guest RAM allocation in MiB.
    pub memory_mib: u32,
}

impl Default for VmResourceLimits {
    fn default() -> Self {
        Self {
            vcpus: 4,
            memory_mib: 4096,
        }
    }
}

/// Guest disk configuration using a base image and disposable QCOW2 overlay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmDiskConfig {
    /// Read-only backing base image path.
    pub base_image: PathBuf,
    /// Disposable QCOW2 overlay disk path used for task execution.
    pub overlay_image: PathBuf,
    /// Guest disk interface.
    pub interface: DiskInterface,
    /// When true, passes `snapshot=on` so writes stay ephemeral in QEMU's temporary snapshot.
    pub snapshot_mode: bool,
}

/// Private Unix-domain QMP socket configuration.
///
/// TCP QMP listeners are unrepresentable in this configuration and rejected during validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QmpSocketConfig {
    /// Path to the private Unix-domain QMP socket.
    pub socket_path: PathBuf,
    /// Maximum allowed QMP JSON frame size in bytes.
    pub max_frame_bytes: usize,
    /// Bounded capacity of the internal QMP async event channel.
    pub event_queue_capacity: usize,
    /// Maximum number of concurrent in-flight QMP commands.
    pub pending_command_limit: usize,
}

impl QmpSocketConfig {
    /// Creates a [`QmpSocketConfig`] with secure bounded defaults for the given Unix socket path.
    #[must_use]
    pub fn new(socket_path: impl Into<PathBuf>) -> Self {
        Self {
            socket_path: socket_path.into(),
            max_frame_bytes: DEFAULT_MAX_QMP_FRAME_BYTES,
            event_queue_capacity: DEFAULT_QMP_EVENT_QUEUE_CAPACITY,
            pending_command_limit: DEFAULT_QMP_PENDING_LIMIT,
        }
    }
}

/// Guest outbound network policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GuestEgressPolicy {
    /// External guest network egress is disabled (baseline default).
    #[default]
    Denied,
    /// External egress is explicitly approved for a specific task capability.
    Approved,
}

/// Private host-to-guest management network backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrivateManagementNetwork {
    /// Isolated QEMU user-mode network; `restrict=on` is enforced when egress is denied.
    IsolatedUserNet {
        /// QEMU netdev identifier.
        netdev_id: String,
        /// Private subnet CIDR (for example `10.42.0.0/24`).
        subnet_cidr: String,
    },
    /// Pre-configured host-private TAP interface with no bridge or external routing.
    PrivateTap {
        /// QEMU netdev identifier.
        netdev_id: String,
        /// Host TAP interface name.
        interface_name: String,
    },
}

impl Default for PrivateManagementNetwork {
    fn default() -> Self {
        Self::IsolatedUserNet {
            netdev_id: "mgmt0".to_string(),
            subnet_cidr: "10.42.0.0/24".to_string(),
        }
    }
}

/// Guest network isolation configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct VmNetworkConfig {
    /// Whether external guest egress is denied (default) or explicitly approved.
    pub egress_policy: GuestEgressPolicy,
    /// Private management network backend.
    pub management_net: PrivateManagementNetwork,
    /// Must remain `false` in the baseline design; bridged networking is prohibited.
    pub allow_bridged: bool,
    /// Must remain `false` in the baseline design; inbound port forwarding is prohibited.
    pub allow_inbound_forwarding: bool,
}

/// Guest display backend configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum VmDisplayConfig {
    /// Headless guest with no display frontend; screenshots use QMP `screendump`.
    #[default]
    None,
    /// VNC listener bound strictly to loopback (`127.0.0.1:<display_offset>`).
    VncLoopback {
        /// VNC display number offset (port `5900 + display_offset`).
        display_offset: u16,
        /// Enables QEMU `qemu-vdagent` bidirectional clipboard (`com.redhat.spice.0`).
        #[serde(default)]
        clipboard: bool,
    },
}

/// Lifecycle and QMP operation timeouts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmTimeouts {
    /// Maximum time to wait for QEMU to open the QMP socket and complete `qmp_capabilities`.
    pub startup_timeout: Duration,
    /// Default deadline for individual QMP commands.
    pub qmp_command_timeout: Duration,
    /// Maximum time to wait for graceful guest shutdown after `system_powerdown`.
    pub graceful_shutdown_timeout: Duration,
    /// Maximum time to wait after sending SIGKILL to the owned QEMU child process.
    pub force_kill_timeout: Duration,
}

impl Default for VmTimeouts {
    fn default() -> Self {
        Self {
            startup_timeout: Duration::from_secs(30),
            qmp_command_timeout: Duration::from_secs(5),
            graceful_shutdown_timeout: Duration::from_secs(15),
            force_kill_timeout: Duration::from_secs(5),
        }
    }
}

/// Complete typed configuration for a supervised QEMU/KVM Ubuntu guest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmConfig {
    /// Unique identifier for this VM instance (`[a-zA-Z0-9_-]+`, max 64 chars).
    pub vm_id: String,
    /// Path to the `qemu-system-*` executable.
    pub qemu_binary: PathBuf,
    /// Whether to enable `-enable-kvm`.
    pub enable_kvm: bool,
    /// QEMU machine type (for example `"q35"`).
    pub machine_type: String,
    /// QEMU CPU model (for example `"host"` or `"qemu64"`).
    pub cpu_model: String,
    /// vCPU and memory limits.
    pub resources: VmResourceLimits,
    /// Base image and disposable overlay configuration.
    pub disk: VmDiskConfig,
    /// Private Unix-domain QMP socket configuration.
    pub qmp: QmpSocketConfig,
    /// Network isolation and private management network configuration.
    pub network: VmNetworkConfig,
    /// Per-VM runtime directory for QMP socket and ephemeral runtime artifacts.
    pub runtime_dir: PathBuf,
    /// Display configuration.
    pub display: VmDisplayConfig,
    /// Lifecycle and QMP operation timeouts.
    pub timeouts: VmTimeouts,
}

impl VmConfig {
    /// Validates all configuration fields and security/isolation invariants.
    pub fn validate(&self) -> Result<(), VmError> {
        validate_identifier("vm_id", &self.vm_id, 64)?;

        if self.qemu_binary.as_os_str().is_empty() {
            return Err(VmError::InvalidConfig {
                message: "qemu_binary must not be empty".to_string(),
            });
        }
        validate_safe_path("qemu_binary", &self.qemu_binary, false)?;

        validate_qemu_token("machine_type", &self.machine_type)?;
        validate_qemu_token("cpu_model", &self.cpu_model)?;

        if !(MIN_VCPUS..=MAX_VCPUS).contains(&self.resources.vcpus) {
            return Err(VmError::InvalidConfig {
                message: format!(
                    "vcpus {} out of bounds ({MIN_VCPUS}..={MAX_VCPUS})",
                    self.resources.vcpus
                ),
            });
        }
        if !(MIN_MEMORY_MIB..=MAX_MEMORY_MIB).contains(&self.resources.memory_mib) {
            return Err(VmError::InvalidConfig {
                message: format!(
                    "memory_mib {} out of bounds ({MIN_MEMORY_MIB}..={MAX_MEMORY_MIB})",
                    self.resources.memory_mib
                ),
            });
        }

        validate_safe_path("disk.base_image", &self.disk.base_image, true)?;
        validate_safe_path("disk.overlay_image", &self.disk.overlay_image, true)?;
        if self.disk.base_image == self.disk.overlay_image {
            return Err(VmError::PolicyViolation {
                message: "disk.overlay_image must be distinct from disk.base_image".to_string(),
            });
        }

        validate_qmp_socket_config(&self.qmp)?;
        validate_network_config(&self.network)?;

        if self.runtime_dir.as_os_str().is_empty() {
            return Err(VmError::InvalidConfig {
                message: "runtime_dir must not be empty".to_string(),
            });
        }
        validate_safe_path("runtime_dir", &self.runtime_dir, false)?;

        if self.timeouts.startup_timeout.is_zero()
            || self.timeouts.qmp_command_timeout.is_zero()
            || self.timeouts.graceful_shutdown_timeout.is_zero()
            || self.timeouts.force_kill_timeout.is_zero()
        {
            return Err(VmError::InvalidConfig {
                message: "all VM timeouts must be non-zero".to_string(),
            });
        }

        Ok(())
    }

    /// Builds an explicit QEMU argument vector without shell interpolation.
    pub fn build_qemu_argv(&self) -> Result<Vec<OsString>, VmError> {
        self.validate()?;

        let mut argv: Vec<OsString> = Vec::with_capacity(28);
        argv.push(OsString::from("-nodefaults"));
        argv.push(OsString::from("-no-user-config"));

        argv.push(OsString::from("-name"));
        argv.push(OsString::from(format!("rusted-{}", self.vm_id)));

        argv.push(OsString::from("-machine"));
        let machine_arg = if self.enable_kvm {
            format!("{},accel=kvm", self.machine_type)
        } else {
            self.machine_type.clone()
        };
        argv.push(OsString::from(machine_arg));

        argv.push(OsString::from("-cpu"));
        argv.push(OsString::from(&self.cpu_model));

        argv.push(OsString::from("-smp"));
        argv.push(OsString::from(self.resources.vcpus.to_string()));

        argv.push(OsString::from("-m"));
        argv.push(OsString::from(format!("{}M", self.resources.memory_mib)));

        // Disposable overlay disk only; no host-home or virtfs/9p/virtiofs mounts.
        argv.push(OsString::from("-drive"));
        let mut drive_arg = format!(
            "file={},if={},format=qcow2,cache=writeback",
            self.disk.overlay_image.display(),
            self.disk.interface.qemu_if_arg()
        );
        if self.disk.snapshot_mode {
            drive_arg.push_str(",snapshot=on");
        }
        argv.push(OsString::from(drive_arg));

        // Private Unix-domain QMP socket; never TCP.
        argv.push(OsString::from("-chardev"));
        argv.push(OsString::from(format!(
            "socket,id=qmp,path={},server=on,wait=off",
            self.qmp.socket_path.display()
        )));
        argv.push(OsString::from("-mon"));
        argv.push(OsString::from("chardev=qmp,mode=control"));

        // Private management network with default-denied external egress.
        let netdev_id = match &self.network.management_net {
            PrivateManagementNetwork::IsolatedUserNet {
                netdev_id,
                subnet_cidr,
            } => {
                argv.push(OsString::from("-netdev"));
                let restrict = match self.network.egress_policy {
                    GuestEgressPolicy::Denied => ",restrict=on",
                    GuestEgressPolicy::Approved => "",
                };
                argv.push(OsString::from(format!(
                    "user,id={netdev_id},net={subnet_cidr}{restrict}"
                )));
                netdev_id.as_str()
            }
            PrivateManagementNetwork::PrivateTap {
                netdev_id,
                interface_name,
            } => {
                argv.push(OsString::from("-netdev"));
                argv.push(OsString::from(format!(
                    "tap,id={netdev_id},ifname={interface_name},script=no,downscript=no"
                )));
                netdev_id.as_str()
            }
        };
        argv.push(OsString::from("-device"));
        argv.push(OsString::from(format!("virtio-net-pci,netdev={netdev_id}")));

        match self.display {
            VmDisplayConfig::None => {
                argv.push(OsString::from("-display"));
                argv.push(OsString::from("none"));
            }
            VmDisplayConfig::VncLoopback {
                display_offset,
                clipboard,
            } => {
                argv.push(OsString::from("-device"));
                argv.push(OsString::from("virtio-vga"));
                argv.push(OsString::from("-device"));
                argv.push(OsString::from("qemu-xhci"));
                argv.push(OsString::from("-device"));
                argv.push(OsString::from("usb-kbd"));
                argv.push(OsString::from("-device"));
                argv.push(OsString::from("usb-tablet"));
                if clipboard {
                    argv.push(OsString::from("-device"));
                    argv.push(OsString::from("virtio-serial-pci,id=virtio-serial0"));
                    argv.push(OsString::from("-chardev"));
                    argv.push(OsString::from(
                        "qemu-vdagent,id=vdagent0,clipboard=on,mouse=off",
                    ));
                    argv.push(OsString::from("-device"));
                    argv.push(OsString::from(
                        "virtserialport,bus=virtio-serial0.0,chardev=vdagent0,name=com.redhat.spice.0",
                    ));
                }
                argv.push(OsString::from("-vnc"));
                argv.push(OsString::from(format!("127.0.0.1:{display_offset}")));
            }
        }

        verify_no_tcp_qmp_in_argv(&argv)?;
        Ok(argv)
    }
}

/// Verifies that a constructed QEMU argument vector does not configure a TCP QMP listener.
pub fn verify_no_tcp_qmp_in_argv(argv: &[OsString]) -> Result<(), VmError> {
    let mut prev_was_qmp_flag = false;
    for arg in argv {
        let text = arg.to_string_lossy();
        let lower = text.to_ascii_lowercase();
        if (prev_was_qmp_flag
            && (lower.starts_with("tcp:")
                || lower.starts_with("http:")
                || lower.starts_with("https:")
                || lower.starts_with("ws:")
                || lower.starts_with("wss:")))
            || (lower.contains("qmp") && lower.contains("tcp:"))
            || (lower.contains("chardev") && lower.contains("tcp:"))
            || (lower.starts_with("tcp:") && lower.contains("qmp"))
        {
            return Err(VmError::PolicyViolation {
                message: format!("TCP QMP listener is forbidden in QEMU arguments: {text}"),
            });
        }
        prev_was_qmp_flag = matches!(lower.as_str(), "-qmp" | "-qmp-pretty");
    }
    Ok(())
}

fn validate_qmp_socket_config(qmp: &QmpSocketConfig) -> Result<(), VmError> {
    if qmp.socket_path.as_os_str().is_empty() {
        return Err(VmError::InvalidConfig {
            message: "qmp.socket_path must not be empty".to_string(),
        });
    }
    let raw = qmp.socket_path.to_string_lossy();
    let lower = raw.to_ascii_lowercase();
    if lower.starts_with("tcp:")
        || lower.starts_with("udp:")
        || lower.starts_with("fd:")
        || lower.starts_with("unix:")
        || lower.starts_with("http:")
        || lower.starts_with("https:")
        || lower.starts_with("ws:")
        || lower.starts_with("wss:")
        || raw.contains(':')
    {
        return Err(VmError::PolicyViolation {
            message: format!(
                "qmp.socket_path must be a local Unix-domain socket path, not '{raw}'"
            ),
        });
    }
    validate_safe_path("qmp.socket_path", &qmp.socket_path, true)?;

    if !(MIN_QMP_FRAME_BYTES..=MAX_QMP_FRAME_BYTES).contains(&qmp.max_frame_bytes) {
        return Err(VmError::InvalidConfig {
            message: format!(
                "qmp.max_frame_bytes {} out of bounds ({MIN_QMP_FRAME_BYTES}..={MAX_QMP_FRAME_BYTES})",
                qmp.max_frame_bytes
            ),
        });
    }
    if !(8..=4096).contains(&qmp.event_queue_capacity) {
        return Err(VmError::InvalidConfig {
            message: format!(
                "qmp.event_queue_capacity {} out of bounds (8..=4096)",
                qmp.event_queue_capacity
            ),
        });
    }
    if !(1..=256).contains(&qmp.pending_command_limit) {
        return Err(VmError::InvalidConfig {
            message: format!(
                "qmp.pending_command_limit {} out of bounds (1..=256)",
                qmp.pending_command_limit
            ),
        });
    }
    Ok(())
}

fn validate_network_config(network: &VmNetworkConfig) -> Result<(), VmError> {
    if network.allow_bridged {
        return Err(VmError::PolicyViolation {
            message: "bridged guest networking is prohibited in the baseline design".to_string(),
        });
    }
    if network.allow_inbound_forwarding {
        return Err(VmError::PolicyViolation {
            message: "inbound guest port forwarding is prohibited in the baseline design"
                .to_string(),
        });
    }
    match &network.management_net {
        PrivateManagementNetwork::IsolatedUserNet {
            netdev_id,
            subnet_cidr,
        } => {
            validate_identifier("network.management_net.netdev_id", netdev_id, 32)?;
            validate_cidr("network.management_net.subnet_cidr", subnet_cidr)?;
        }
        PrivateManagementNetwork::PrivateTap {
            netdev_id,
            interface_name,
        } => {
            validate_identifier("network.management_net.netdev_id", netdev_id, 32)?;
            validate_identifier("network.management_net.interface_name", interface_name, 15)?;
        }
    }
    Ok(())
}

fn validate_identifier(field: &str, value: &str, max_len: usize) -> Result<(), VmError> {
    if value.is_empty() || value.len() > max_len {
        return Err(VmError::InvalidConfig {
            message: format!("{field} length must be 1..={max_len}"),
        });
    }
    if !value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(VmError::InvalidConfig {
            message: format!("{field} must contain only ASCII alphanumeric, '-', or '_'"),
        });
    }
    Ok(())
}

fn validate_qemu_token(field: &str, value: &str) -> Result<(), VmError> {
    if value.is_empty() || value.len() > 64 {
        return Err(VmError::InvalidConfig {
            message: format!("{field} length must be 1..=64"),
        });
    }
    if !value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
    {
        return Err(VmError::InvalidConfig {
            message: format!("{field} contains disallowed characters"),
        });
    }
    Ok(())
}

fn validate_cidr(field: &str, value: &str) -> Result<(), VmError> {
    let Some((ip, prefix)) = value.split_once('/') else {
        return Err(VmError::InvalidConfig {
            message: format!("{field} must be in CIDR notation"),
        });
    };
    if ip.parse::<std::net::Ipv4Addr>().is_err() {
        return Err(VmError::InvalidConfig {
            message: format!("{field} has invalid IPv4 address"),
        });
    }
    let Ok(prefix_len) = prefix.parse::<u8>() else {
        return Err(VmError::InvalidConfig {
            message: format!("{field} has invalid prefix length"),
        });
    };
    if !(8..=30).contains(&prefix_len) {
        return Err(VmError::InvalidConfig {
            message: format!("{field} prefix length must be 8..=30"),
        });
    }
    Ok(())
}

pub(crate) fn validate_safe_path(
    field: &str,
    path: &Path,
    forbid_qemu_option_delimiters: bool,
) -> Result<(), VmError> {
    if path.as_os_str().is_empty() {
        return Err(VmError::InvalidConfig {
            message: format!("{field} must not be empty"),
        });
    }
    if path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(VmError::PolicyViolation {
            message: format!("{field} must not contain '..' path traversal"),
        });
    }
    let text = path.to_string_lossy();
    let lower = text.to_ascii_lowercase();
    if lower.starts_with("fd:")
        || lower.starts_with("tcp:")
        || lower.starts_with("udp:")
        || lower.starts_with("http:")
        || lower.starts_with("https:")
        || lower.starts_with("ws:")
        || lower.starts_with("wss:")
    {
        return Err(VmError::PolicyViolation {
            message: format!("{field} must be a filesystem path, not a URI/fd descriptor"),
        });
    }
    if text.bytes().any(|b| b.is_ascii_control()) {
        return Err(VmError::InvalidConfig {
            message: format!("{field} contains control characters"),
        });
    }
    if forbid_qemu_option_delimiters
        && (text.contains(',') || text.contains('=') || text.contains(';'))
    {
        return Err(VmError::InvalidConfig {
            message: format!("{field} contains disallowed QEMU option-injection characters"),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_valid_config() -> VmConfig {
        VmConfig {
            vm_id: "task-001".to_string(),
            qemu_binary: PathBuf::from("/usr/bin/qemu-system-x86_64"),
            enable_kvm: true,
            machine_type: "q35".to_string(),
            cpu_model: "host".to_string(),
            resources: VmResourceLimits::default(),
            disk: VmDiskConfig {
                base_image: PathBuf::from("/var/lib/rusted/ubuntu-base.qcow2"),
                overlay_image: PathBuf::from("/tmp/rusted-runtime/overlay.qcow2"),
                interface: DiskInterface::VirtioBlk,
                snapshot_mode: false,
            },
            qmp: QmpSocketConfig::new("/tmp/rusted-runtime/qmp.sock"),
            network: VmNetworkConfig::default(),
            runtime_dir: PathBuf::from("/tmp/rusted-runtime"),
            display: VmDisplayConfig::None,
            timeouts: VmTimeouts::default(),
        }
    }

    #[test]
    fn valid_config_builds_isolated_argv_without_tcp_qmp() -> Result<(), VmError> {
        let cfg = sample_valid_config();
        let argv = cfg.build_qemu_argv()?;
        let joined: Vec<String> = argv
            .iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();

        assert!(joined.iter().any(|a| a.contains("restrict=on")));
        assert!(joined.iter().any(|a| a.contains("socket,id=qmp,path=")));
        assert!(!joined.iter().any(|a| a.contains("tcp:")));
        assert!(!joined.iter().any(|a| a.contains("virtfs")));
        assert!(!joined.iter().any(|a| a.contains("hostfwd")));
        verify_no_tcp_qmp_in_argv(&argv)?;
        Ok(())
    }

    #[test]
    fn invalid_vm_config_rejects_bad_limits_and_empty_fields() {
        let mut cfg = sample_valid_config();
        cfg.vm_id = "bad id!".to_string();
        assert!(matches!(cfg.validate(), Err(VmError::InvalidConfig { .. })));

        let mut cfg = sample_valid_config();
        cfg.resources.vcpus = 0;
        assert!(matches!(cfg.validate(), Err(VmError::InvalidConfig { .. })));

        let mut cfg = sample_valid_config();
        cfg.resources.memory_mib = 128;
        assert!(matches!(cfg.validate(), Err(VmError::InvalidConfig { .. })));

        let mut cfg = sample_valid_config();
        cfg.disk.overlay_image = cfg.disk.base_image.clone();
        assert!(matches!(
            cfg.validate(),
            Err(VmError::PolicyViolation { .. })
        ));
    }

    #[test]
    fn no_tcp_qmp_listener_or_bridged_networking_allowed() {
        let mut cfg = sample_valid_config();
        cfg.qmp.socket_path = PathBuf::from("tcp:127.0.0.1:4444");
        assert!(matches!(
            cfg.validate(),
            Err(VmError::PolicyViolation { .. })
        ));

        let mut cfg = sample_valid_config();
        cfg.network.allow_bridged = true;
        assert!(matches!(
            cfg.validate(),
            Err(VmError::PolicyViolation { .. })
        ));

        let mut cfg = sample_valid_config();
        cfg.network.allow_inbound_forwarding = true;
        assert!(matches!(
            cfg.validate(),
            Err(VmError::PolicyViolation { .. })
        ));

        let bad_argv = vec![
            OsString::from("-chardev"),
            OsString::from("socket,id=qmp,host=127.0.0.1,port=4444,tcp:127.0.0.1:4444"),
        ];
        assert!(matches!(
            verify_no_tcp_qmp_in_argv(&bad_argv),
            Err(VmError::PolicyViolation { .. })
        ));
    }

    #[test]
    fn rejects_fd_descriptor_path_traversal_and_option_injection() {
        let mut cfg = sample_valid_config();
        cfg.qmp.socket_path = PathBuf::from("fd:3");
        assert!(matches!(
            cfg.validate(),
            Err(VmError::PolicyViolation { .. })
        ));

        let mut cfg = sample_valid_config();
        cfg.disk.overlay_image = PathBuf::from("fd:4");
        assert!(matches!(
            cfg.validate(),
            Err(VmError::PolicyViolation { .. })
        ));

        let mut cfg = sample_valid_config();
        cfg.disk.overlay_image = PathBuf::from("/tmp/rusted-runtime/../escape.qcow2");
        assert!(matches!(
            cfg.validate(),
            Err(VmError::PolicyViolation { .. })
        ));

        let mut cfg = sample_valid_config();
        cfg.runtime_dir = PathBuf::from("/tmp/../etc");
        assert!(matches!(
            cfg.validate(),
            Err(VmError::PolicyViolation { .. })
        ));

        let mut cfg = sample_valid_config();
        cfg.disk.overlay_image = PathBuf::from("/tmp/overlay,snapshot=off.qcow2");
        assert!(matches!(cfg.validate(), Err(VmError::InvalidConfig { .. })));

        let mut cfg = sample_valid_config();
        cfg.qmp.socket_path = PathBuf::from("/tmp/qmp=bad.sock");
        assert!(matches!(cfg.validate(), Err(VmError::InvalidConfig { .. })));
    }

    #[test]
    fn vnc_clipboard_adds_qemu_vdagent_and_preserves_isolation() -> Result<(), VmError> {
        let mut cfg = sample_valid_config();
        cfg.network.management_net = PrivateManagementNetwork::PrivateTap {
            netdev_id: "mgmt0".to_string(),
            interface_name: "rustedtap0".to_string(),
        };
        cfg.display = VmDisplayConfig::VncLoopback {
            display_offset: 0,
            clipboard: true,
        };
        let argv = cfg.build_qemu_argv()?;
        let joined: Vec<String> = argv
            .iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();

        assert!(
            joined
                .iter()
                .any(|a| a == "virtio-serial-pci,id=virtio-serial0")
        );
        assert!(
            joined
                .iter()
                .any(|a| a == "qemu-vdagent,id=vdagent0,clipboard=on,mouse=off")
        );
        assert!(
            joined.iter().any(|a| a
                == "virtserialport,bus=virtio-serial0.0,chardev=vdagent0,name=com.redhat.spice.0")
        );
        assert!(joined.iter().any(|a| a == "127.0.0.1:0"));
        assert!(!joined.iter().any(|a| a.contains("spice,port=")));
        verify_no_tcp_qmp_in_argv(&argv)?;
        Ok(())
    }
}
