//! QEMU/KVM guest lifecycle supervisor and private Unix-domain QMP client for `rusted-vm`.
//!
//! **Target milestone:** M3 — VM and isolation.
//! **Owns:** QEMU process configuration, private Unix-domain QMP client, guest health and lifecycle.
//! **Must not own:** Model prompts, task planning, or raw QMP exposure to tools/models.

pub mod config;
pub mod display_observer;
pub mod error;
pub mod firewall;
pub mod guest;
mod qmp;
pub mod ssh_transport;
pub mod supervisor;

pub use config::{
    DEFAULT_MAX_QMP_FRAME_BYTES, DEFAULT_QMP_EVENT_QUEUE_CAPACITY, DEFAULT_QMP_PENDING_LIMIT,
    DiskInterface, GuestEgressPolicy, MAX_MEMORY_MIB, MAX_QMP_FRAME_BYTES, MAX_VCPUS,
    MIN_MEMORY_MIB, MIN_QMP_FRAME_BYTES, MIN_VCPUS, PrivateManagementNetwork, QmpSocketConfig,
    VmConfig, VmDiskConfig, VmDisplayConfig, VmNetworkConfig, VmResourceLimits, VmTimeouts,
    verify_no_tcp_qmp_in_argv,
};
pub use display_observer::{DisplayChangeReason, DisplayObserverConfig, DisplayObserverWireEvent};
pub use error::{VmError, VmLifecycleState};
pub use firewall::{
    DEFAULT_HOST_EGRESS_HELPER, HostEgressCommand, HostEgressFirewall, NftablesHostFirewall,
};
pub use guest::{
    DisplayChangeNotification, DisplayObserverEvent, DisplayObserverSubscription,
    DisplayStreamStatus, GuestExecRequest, GuestExecResponse, GuestRuntimeClient, GuiAction,
    MouseButton, NetworkEgressState, VmFuture,
};
pub use qmp::{QmpEvent, QmpTimestamp};
pub use rusted_types::ScaffoldDescriptor;
pub use ssh_transport::{
    GuestChannelEnvelope, GuestChannelResponse, GuestChannelResult, GuestManagementOp,
    MAX_ENVELOPE_BYTES, MAX_SYNC_FILES, MAX_SYNC_TOTAL_BYTES, PROTOTYPE_PERSISTENT_EGRESS_PROFILE,
    QemuGuestRuntimeClient, SshGuestTransport, SshManagementConfig, WorkspaceTransferFile,
    sha256_hex,
};
pub use supervisor::{
    QemuGuestStatus, ShutdownOutcome, VmRuntimeInfo, VmStatus, VmSupervisor,
    verify_qemu_clipboard_support,
};

/// M0 scaffolding metadata for `rusted-vm` (preserved for workspace compatibility).
pub const SCAFFOLD: ScaffoldDescriptor = ScaffoldDescriptor {
    crate_name: "rusted-vm",
    target_milestone: "M3",
    responsibility: "QEMU/KVM lifecycle, Unix-domain QMP client, and guest communication",
};

/// Returns the scaffolding descriptor for `rusted-vm`.
#[must_use]
pub const fn scaffold_info() -> ScaffoldDescriptor {
    SCAFFOLD
}

// A sibling test can fork while this process holds a writable descriptor,
// making exec fail with ETXTBSY. Only the installer opens the executable
// itself for writing, and exits before the test can try to run it.
#[cfg(test)]
fn install_fixture(path: &std::path::Path, content: impl AsRef<[u8]>) -> std::io::Result<()> {
    let source = path.with_extension("source");
    std::fs::write(&source, content)?;
    let status = std::process::Command::new("install")
        .args(["-m", "700", "--"])
        .arg(&source)
        .arg(path)
        .status()?;
    std::fs::remove_file(source)?;
    if !status.success() {
        return Err(std::io::Error::other("failed to install test fixture"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaffold_identifies_m3_target() {
        let info = scaffold_info();
        assert_eq!(info.crate_name, "rusted-vm");
        assert_eq!(info.target_milestone, "M3");
    }
}
