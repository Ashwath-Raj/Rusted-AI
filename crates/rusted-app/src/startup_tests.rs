//! Live startup regression. Run alone because the signals target this test process.

use super::*;
use rusted_vm::{
    QemuGuestRuntimeClient, QmpSocketConfig, SshGuestTransport, SshManagementConfig, VmConfig,
    VmDiskConfig, VmLifecycleState, VmResourceLimits, VmSupervisor, VmTimeouts,
};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use tokio::io::AsyncReadExt;
use tokio::time::timeout;

#[tokio::test]
#[ignore = "requires Linux KVM, QEMU and a provisioned guest overlay; run alone"]
async fn interrupt_before_ssh_ready() -> anyhow::Result<()> {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    let root = std::env::temp_dir().join(format!("rusted-boot-{}", generate_csprng_hex(8)?));
    std::fs::DirBuilder::new().mode(0o700).create(&root)?;
    let key = root.join("empty-key");
    let hosts = root.join("known_hosts");
    std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&key)?;
    std::fs::write(&hosts, b"")?;
    let vm = VmConfig {
        vm_id: "interrupt-test".into(),
        qemu_binary: "/usr/bin/qemu-system-x86_64".into(),
        enable_kvm: true,
        machine_type: "q35".into(),
        cpu_model: "host".into(),
        resources: VmResourceLimits {
            memory_mib: 1024,
            vcpus: 1,
        },
        disk: VmDiskConfig {
            base_image: repo.join("vm/ubuntu-desktop-guest.qcow2"),
            overlay_image: repo.join("state/vm-runtime/guest-overlay.qcow2"),
            interface: Default::default(),
            snapshot_mode: true,
        },
        qmp: QmpSocketConfig::new(root.join("control.sock")),
        network: Default::default(), // restricted user network, no TAP or forwards
        runtime_dir: root.join("ephemeral"),
        display: Default::default(),
        timeouts: VmTimeouts {
            startup_timeout: Duration::from_secs(10),
            qmp_command_timeout: Duration::from_secs(2),
            graceful_shutdown_timeout: Duration::from_secs(2),
            force_kill_timeout: Duration::from_secs(2),
        },
    };
    // Withhold the server greeting. An accepted OpenSSH connection establishes
    // the exact pre-authentication boundary independently of guest boot speed.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let transport = Arc::new(SshGuestTransport::new(SshManagementConfig {
        ssh_binary: "/usr/bin/ssh".into(),
        management_host: "127.0.0.1".into(),
        management_port: listener.local_addr()?.port(),
        guest_user: "rusted".into(),
        private_key_path: key,
        known_hosts_path: hosts,
        guest_agent_command: "/usr/local/bin/rusted-guest-agent".into(),
        connect_timeout_secs: 10,
    })?);
    let config = AppConfig::default();
    for signal in ["-INT", "-TERM", "-HUP"] {
        let supervisor = Arc::new(tokio::sync::Mutex::new(VmSupervisor::new(vm.clone())?));
        let guest = PreparedGuest {
            client: Arc::new(QemuGuestRuntimeClient::new(
                supervisor.clone(),
                transport.clone(),
                root.join("shots"),
            )),
            supervisor,
            started: std::time::Instant::now(),
        };
        let mut boot =
            std::pin::pin!(guest.boot(&config, guest.started, &|_| {}, shutdown_signal()?));
        let (mut peer, _) = tokio::select! {
            result = &mut boot => anyhow::bail!("boot ended before SSH probe: {result:?}"),
            accepted = timeout(Duration::from_secs(15), listener.accept()) => accepted??,
        };
        let mut protocol = [0_u8; 8];
        timeout(Duration::from_secs(2), peer.read_exact(&mut protocol)).await??;
        assert_eq!(&protocol, b"SSH-2.0-");
        let status = guest.supervisor.lock().await.status();
        let pid = status
            .pid
            .ok_or_else(|| anyhow::anyhow!("missing QEMU PID"))?;
        let proc = std::path::PathBuf::from(format!("/proc/{pid}"));
        assert!(proc.exists() && status.qmp_connected && vm.qmp.socket_path.exists());
        let start = std::time::Instant::now();
        assert!(
            std::process::Command::new("/bin/kill")
                .arg(signal)
                .arg(std::process::id().to_string())
                .status()?
                .success()
        );
        assert!(!timeout(Duration::from_secs(8), &mut boot).await??);
        let status = guest.supervisor.lock().await.status();
        assert_eq!(status.state, VmLifecycleState::Stopped);
        assert!(status.pid.is_none() && !status.qmp_connected);
        assert!(!proc.exists() && !vm.qmp.socket_path.exists() && !vm.runtime_dir.exists());
        timeout(Duration::from_secs(2), peer.read_to_end(&mut Vec::new())).await??;
        eprintln!(
            "{signal} while SSH pending: QEMU {pid} reaped, probe and paths closed in {:?}",
            start.elapsed()
        );
    }
    std::fs::remove_dir_all(root)?;
    Ok(())
}
