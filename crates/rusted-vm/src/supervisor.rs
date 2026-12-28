//! Trusted QEMU/KVM process supervisor and typed VM lifecycle interface.
//!
//! Owns the QEMU child process, private QMP Unix-domain client, and per-VM runtime
//! directory. Raw QMP commands are never exposed outside `rusted-vm`.

mod socket;
use crate::config::{VmConfig, VmDisplayConfig, validate_safe_path};
use crate::error::{VmError, VmLifecycleState};
use crate::qmp::{QmpClient, QmpClientConfig, QmpEvent};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::{Duration, Instant};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;

/// Guest execution state reported by QEMU `query-status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QemuGuestStatus {
    /// Guest vCPUs are actively running.
    Running,
    /// Guest vCPUs are paused.
    Paused,
    /// Guest has entered shutdown state.
    Shutdown,
    /// Another QEMU run-state string.
    Other(String),
}

impl QemuGuestStatus {
    fn from_qmp_str(raw: &str) -> Self {
        match raw {
            "running" => Self::Running,
            "paused" => Self::Paused,
            "shutdown" => Self::Shutdown,
            other => Self::Other(other.to_string()),
        }
    }
}

/// Snapshot of the supervised VM's lifecycle and health status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmStatus {
    /// Configured VM identifier.
    pub vm_id: String,
    /// Supervisor lifecycle state.
    pub state: VmLifecycleState,
    /// OS process ID of the owned QEMU child, if spawned and not yet reaped.
    pub pid: Option<u32>,
    /// Whether the private Unix-domain QMP session is currently connected.
    pub qmp_connected: bool,
    /// Last observed QEMU guest run state, when queried.
    pub qemu_status: Option<QemuGuestStatus>,
    /// Last recorded error message, if the VM entered `Failed`.
    pub last_error: Option<String>,
}

/// Runtime metadata returned when a VM starts successfully.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmRuntimeInfo {
    /// Configured VM identifier.
    pub vm_id: String,
    /// OS process ID of the owned QEMU child.
    pub pid: Option<u32>,
    /// Path to the private Unix-domain QMP socket.
    pub qmp_socket_path: PathBuf,
    /// Per-VM runtime directory path.
    pub runtime_dir: PathBuf,
}

/// Outcome of a VM shutdown request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShutdownOutcome {
    /// VM was already stopped.
    AlreadyStopped,
    /// Guest exited cleanly within the graceful shutdown timeout.
    Graceful {
        /// Process exit code if available.
        exit_code: Option<i32>,
    },
    /// Graceful shutdown timed out or QMP was unavailable; owned child was force-killed.
    ForcedKill,
}

/// Trusted host-side supervisor for a single QEMU/KVM Ubuntu guest instance.
pub struct VmSupervisor {
    config: VmConfig,
    state: VmLifecycleState,
    runtime_prepared: bool,
    socket_lock: Option<socket::Lease>,
    child: Option<Child>,
    qmp: Option<QmpClient>,
    event_rx: Option<mpsc::Receiver<QmpEvent>>,
    last_error: Option<String>,
}

impl VmSupervisor {
    /// Creates a new [`VmSupervisor`] after validating the [`VmConfig`].
    pub fn new(config: VmConfig) -> Result<Self, VmError> {
        config.validate()?;
        Ok(Self {
            config,
            state: VmLifecycleState::Stopped,
            runtime_prepared: false,
            socket_lock: None,
            child: None,
            qmp: None,
            event_rx: None,
            last_error: None,
        })
    }

    /// Returns the immutable VM configuration.
    #[must_use]
    pub const fn config(&self) -> &VmConfig {
        &self.config
    }

    /// Returns the current [`VmLifecycleState`].
    #[must_use]
    pub const fn state(&self) -> VmLifecycleState {
        self.state
    }

    /// Returns a non-blocking snapshot of the current [`VmStatus`].
    #[must_use]
    pub fn status(&self) -> VmStatus {
        VmStatus {
            vm_id: self.config.vm_id.clone(),
            state: self.state,
            pid: self.child.as_ref().and_then(Child::id),
            qmp_connected: self.qmp.as_ref().is_some_and(QmpClient::is_connected),
            qemu_status: None,
            last_error: self.last_error.clone(),
        }
    }

    /// Takes ownership of the bounded QMP async event receiver for this VM run.
    pub fn take_event_receiver(&mut self) -> Option<mpsc::Receiver<QmpEvent>> {
        self.event_rx.take()
    }

    /// Starts the QEMU child process, connects over the private QMP Unix socket,
    /// and completes `qmp_capabilities` negotiation within `startup_timeout`.
    pub async fn start(&mut self) -> Result<VmRuntimeInfo, VmError> {
        if !matches!(
            self.state,
            VmLifecycleState::Stopped | VmLifecycleState::Failed
        ) {
            return Err(VmError::InvalidStateTransition {
                from: self.state,
                action: "start",
            });
        }

        self.state = VmLifecycleState::Starting;
        self.last_error = None;

        if let Err(err) = self.prepare_runtime_dir().await {
            self.state = VmLifecycleState::Failed;
            self.last_error = Some(err.to_string());
            return Err(err);
        }

        let argv = match self.config.build_qemu_argv() {
            Ok(args) => args,
            Err(err) => {
                self.state = VmLifecycleState::Failed;
                self.last_error = Some(err.to_string());
                return Err(err);
            }
        };

        if matches!(
            self.config.display,
            VmDisplayConfig::VncLoopback {
                clipboard: true,
                ..
            }
        ) && let Err(err) = verify_qemu_clipboard_support(&self.config.qemu_binary).await
        {
            self.state = VmLifecycleState::Failed;
            self.last_error = Some(err.to_string());
            return Err(err);
        }

        tracing::info!(
            vm_id = %self.config.vm_id,
            binary = %self.config.qemu_binary.display(),
            qmp_socket = %self.config.qmp.socket_path.display(),
            "starting supervised QEMU guest"
        );

        let child = Command::new(&self.config.qemu_binary)
            .args(&argv)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .map_err(|err| {
                let vm_err = VmError::ProcessSpawnFailed {
                    detail: format!(
                        "failed to spawn '{}': {err}",
                        self.config.qemu_binary.display()
                    ),
                };
                self.state = VmLifecycleState::Failed;
                self.last_error = Some(vm_err.to_string());
                vm_err
            })?;

        self.child = Some(child);

        match self.wait_for_qmp_ready().await {
            Ok((qmp_client, event_rx)) => {
                if let Err(err) = socket::remember(&self.config.qmp.socket_path) {
                    self.terminate_owned_child().await?;
                    self.cleanup_runtime_dir().await?;
                    self.state = VmLifecycleState::Failed;
                    return Err(err);
                }
                self.qmp = Some(qmp_client);
                self.event_rx = Some(event_rx);
                self.state = VmLifecycleState::Running;
                Ok(VmRuntimeInfo {
                    vm_id: self.config.vm_id.clone(),
                    pid: self.child.as_ref().and_then(Child::id),
                    qmp_socket_path: self.config.qmp.socket_path.clone(),
                    runtime_dir: self.config.runtime_dir.clone(),
                })
            }
            Err(err) => {
                self.terminate_owned_child().await?;
                self.cleanup_runtime_dir().await?;
                self.state = VmLifecycleState::Failed;
                self.last_error = Some(err.to_string());
                Err(err)
            }
        }
    }

    /// Verifies that the owned child process is alive and queries QMP `query-status`.
    pub async fn health_check(&mut self) -> Result<VmStatus, VmError> {
        self.ensure_child_alive().await?;

        if self.state != VmLifecycleState::Running {
            return Err(VmError::InvalidStateTransition {
                from: self.state,
                action: "health_check",
            });
        }

        let val = self
            .execute_qmp(
                "query-status",
                None,
                self.config.timeouts.qmp_command_timeout,
            )
            .await?;

        let guest_status = val
            .get("status")
            .and_then(Value::as_str)
            .map(QemuGuestStatus::from_qmp_str);

        Ok(VmStatus {
            vm_id: self.config.vm_id.clone(),
            state: self.state,
            pid: self.child.as_ref().and_then(Child::id),
            qmp_connected: self.qmp.as_ref().is_some_and(QmpClient::is_connected),
            qemu_status: guest_status,
            last_error: self.last_error.clone(),
        })
    }

    /// Requests a guest reset via QMP `system_reset` and verifies QMP responsiveness.
    pub async fn reset(&mut self) -> Result<(), VmError> {
        self.ensure_child_alive().await?;

        if self.state != VmLifecycleState::Running {
            return Err(VmError::InvalidStateTransition {
                from: self.state,
                action: "reset",
            });
        }

        let timeout = self.config.timeouts.qmp_command_timeout;
        self.execute_qmp("system_reset", None, timeout).await?;
        self.execute_qmp("query-status", None, timeout).await?;
        Ok(())
    }

    /// Captures a guest display screenshot to `output_path` via QMP `screendump`.
    pub async fn capture_screendump(&mut self, output_path: &Path) -> Result<PathBuf, VmError> {
        self.ensure_child_alive().await?;

        if self.state != VmLifecycleState::Running {
            return Err(VmError::InvalidStateTransition {
                from: self.state,
                action: "capture_screendump",
            });
        }

        validate_safe_path("screendump.output_path", output_path, true)?;
        let args = serde_json::json!({
            "filename": output_path.to_string_lossy(),
        });
        let timeout = self.config.timeouts.qmp_command_timeout;
        self.execute_qmp("screendump", Some(args), timeout).await?;
        Ok(output_path.to_path_buf())
    }

    /// Gracefully shuts down the guest via QMP `system_powerdown` with a bounded wait,
    /// escalating to force-killing the owned child process only if needed, then cleans up
    /// the runtime directory.
    pub async fn shutdown(&mut self) -> Result<ShutdownOutcome, VmError> {
        self.stop("system_powerdown").await
    }

    /// Stop an incomplete boot. Disposable snapshots can quit via QMP even
    /// before the guest has an ACPI listener. Persistent disks keep normal
    /// powerdown semantics.
    pub async fn abort_startup(&mut self) -> Result<ShutdownOutcome, VmError> {
        if self.config.disk.snapshot_mode {
            self.stop("quit").await
        } else {
            self.shutdown().await
        }
    }

    async fn stop(&mut self, command: &str) -> Result<ShutdownOutcome, VmError> {
        if self.state == VmLifecycleState::Stopped && self.child.is_none() {
            return Ok(ShutdownOutcome::AlreadyStopped);
        }

        self.state = VmLifecycleState::Stopping;

        if let Some(child) = self.child.as_mut() {
            if let Ok(Some(exit_status)) = child.try_wait() {
                self.child = None;
                self.shutdown_qmp().await;
                self.cleanup_runtime_dir().await?;
                self.state = VmLifecycleState::Stopped;
                return Ok(ShutdownOutcome::Graceful {
                    exit_code: exit_status.code(),
                });
            }
        } else {
            self.shutdown_qmp().await;
            self.cleanup_runtime_dir().await?;
            self.state = VmLifecycleState::Stopped;
            return Ok(ShutdownOutcome::AlreadyStopped);
        }

        if let Some(qmp) = self.qmp.as_ref()
            && qmp.is_connected()
        {
            let _ = qmp
                .execute(command, None, self.config.timeouts.qmp_command_timeout)
                .await;
        } else if command == "quit" {
            // Cancellation can win before the QMP handshake has completed.
            self.terminate_owned_child().await?;
            self.shutdown_qmp().await;
            self.cleanup_runtime_dir().await?;
            self.state = VmLifecycleState::Stopped;
            return Ok(ShutdownOutcome::ForcedKill);
        }

        let graceful_timeout = self.config.timeouts.graceful_shutdown_timeout;
        let outcome = if let Some(child) = self.child.as_mut() {
            match tokio::time::timeout(graceful_timeout, child.wait()).await {
                Ok(Ok(exit_status)) => {
                    self.child = None;
                    ShutdownOutcome::Graceful {
                        exit_code: exit_status.code(),
                    }
                }
                Ok(Err(err)) => {
                    tracing::warn!(error = %err, "waiting for QEMU child failed; escalating to kill");
                    self.terminate_owned_child().await?;
                    ShutdownOutcome::ForcedKill
                }
                Err(_) => {
                    tracing::warn!(
                        vm_id = %self.config.vm_id,
                        timeout = ?graceful_timeout,
                        "graceful guest shutdown timed out; force-terminating owned child"
                    );
                    self.terminate_owned_child().await?;
                    ShutdownOutcome::ForcedKill
                }
            }
        } else {
            ShutdownOutcome::AlreadyStopped
        };

        self.shutdown_qmp().await;
        self.cleanup_runtime_dir().await?;
        self.state = VmLifecycleState::Stopped;
        Ok(outcome)
    }

    async fn prepare_runtime_dir(&mut self) -> Result<(), VmError> {
        tokio::fs::create_dir_all(&self.config.runtime_dir)
            .await
            .map_err(|source| VmError::Io {
                operation: "create VM runtime directory",
                source,
            })?;
        enforce_unix_mode(&self.config.runtime_dir, 0o700, "set runtime_dir mode 0700").await?;

        if let Some(parent) = self.config.qmp.socket_path.parent()
            && !parent.as_os_str().is_empty()
            && parent != self.config.runtime_dir
        {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|source| VmError::Io {
                    operation: "create QMP socket parent directory",
                    source,
                })?;
            enforce_unix_mode(parent, 0o700, "set QMP parent dir mode 0700").await?;
        }

        self.socket_lock = Some(socket::claim(&self.config.qmp.socket_path).await?);
        self.runtime_prepared = true;
        Ok(())
    }

    async fn cleanup_runtime_dir(&mut self) -> Result<(), VmError> {
        if !self.runtime_prepared {
            return Ok(());
        }
        if let Err(source) = tokio::fs::remove_file(&self.config.qmp.socket_path).await
            && source.kind() != std::io::ErrorKind::NotFound
        {
            return Err(VmError::Io {
                operation: "remove QMP socket",
                source,
            });
        }
        socket::forget(&self.config.qmp.socket_path);
        self.socket_lock = None;
        if let Err(source) = tokio::fs::remove_dir(&self.config.runtime_dir).await
            && !matches!(
                source.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::DirectoryNotEmpty
            )
        {
            return Err(VmError::Io {
                operation: "remove VM runtime directory",
                source,
            });
        }
        self.runtime_prepared = false;
        Ok(())
    }

    async fn wait_for_qmp_ready(
        &mut self,
    ) -> Result<(QmpClient, mpsc::Receiver<QmpEvent>), VmError> {
        let startup_timeout = self.config.timeouts.startup_timeout;
        let deadline = Instant::now() + startup_timeout;
        let poll_interval = Duration::from_millis(20);

        loop {
            self.ensure_child_alive().await?;

            let now = Instant::now();
            if now >= deadline {
                return Err(VmError::StartupTimeout {
                    timeout: startup_timeout,
                    detail: format!(
                        "QMP socket '{}' did not become ready in time",
                        self.config.qmp.socket_path.display()
                    ),
                });
            }

            if self.config.qmp.socket_path.exists() {
                if let Err(err) = enforce_unix_mode(
                    &self.config.qmp.socket_path,
                    0o600,
                    "set QMP socket mode 0600",
                )
                .await
                {
                    if matches!(
                        err,
                        VmError::Io { ref source, .. }
                            if source.kind() == std::io::ErrorKind::NotFound
                    ) {
                        tokio::time::sleep(poll_interval).await;
                        continue;
                    }
                    return Err(err);
                }
                let remaining = deadline.saturating_duration_since(now);
                let qmp_cfg = QmpClientConfig {
                    connect_timeout: remaining.min(self.config.timeouts.qmp_command_timeout),
                    max_frame_bytes: self.config.qmp.max_frame_bytes,
                    event_queue_capacity: self.config.qmp.event_queue_capacity,
                    pending_command_limit: self.config.qmp.pending_command_limit,
                };
                match QmpClient::connect(&self.config.qmp.socket_path, qmp_cfg).await {
                    Ok(pair) => return Ok(pair),
                    Err(VmError::Io { .. }) => {
                        // Socket file appeared before listen/accept was ready; retry until deadline.
                    }
                    Err(err) => return Err(err),
                }
            }

            tokio::time::sleep(poll_interval).await;
        }
    }

    async fn ensure_child_alive(&mut self) -> Result<(), VmError> {
        let Some(child) = self.child.as_mut() else {
            return Ok(());
        };

        match child.try_wait() {
            Ok(Some(exit_status)) => {
                self.child = None;
                self.shutdown_qmp().await;
                self.state = VmLifecycleState::Failed;
                let err = unexpected_exit_error(exit_status);
                self.last_error = Some(err.to_string());
                Err(err)
            }
            Ok(None) => Ok(()),
            Err(source) => Err(VmError::Io {
                operation: "poll QEMU child status",
                source,
            }),
        }
    }

    async fn execute_qmp(
        &self,
        command: &str,
        arguments: Option<Value>,
        timeout: Duration,
    ) -> Result<Value, VmError> {
        let Some(qmp) = self.qmp.as_ref() else {
            return Err(VmError::QmpDisconnected {
                detail: "QMP client is not connected".to_string(),
            });
        };
        qmp.execute(command, arguments, timeout).await
    }

    async fn terminate_owned_child(&mut self) -> Result<(), VmError> {
        if let Some(child) = self.child.as_mut() {
            let timeout = self.config.timeouts.force_kill_timeout;
            tokio::time::timeout(timeout, child.kill())
                .await
                .map_err(|_| VmError::ShutdownTimeout {
                    timeout,
                    detail: "waiting for the owned QEMU child to exit".into(),
                })?
                .map_err(|source| VmError::Io {
                    operation: "terminate and reap QEMU child",
                    source,
                })?;
            self.child = None;
        }
        Ok(())
    }

    async fn shutdown_qmp(&mut self) {
        self.event_rx = None;
        if let Some(mut qmp) = self.qmp.take() {
            qmp.shutdown().await;
        }
    }
}

impl Drop for VmSupervisor {
    fn drop(&mut self) {
        if self.runtime_prepared {
            let _ = std::fs::remove_file(&self.config.qmp.socket_path);
            socket::forget(&self.config.qmp.socket_path);
        }
    }
}

async fn enforce_unix_mode(path: &Path, mode: u32, operation: &'static str) -> Result<(), VmError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = std::fs::Permissions::from_mode(mode);
        tokio::fs::set_permissions(path, perms)
            .await
            .map_err(|source| VmError::Io { operation, source })?;
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode, operation);
    }
    Ok(())
}

fn unexpected_exit_error(status: ExitStatus) -> VmError {
    #[cfg(unix)]
    let signal = {
        use std::os::unix::process::ExitStatusExt;
        status.signal()
    };
    #[cfg(not(unix))]
    let signal = None;

    VmError::ProcessExitedUnexpectedly {
        exit_code: status.code(),
        signal,
        detail: "QEMU child process exited while supervised".to_string(),
    }
}

/// Probes `qemu_binary` for `qemu-vdagent` + `clipboard=on` support before launching a clipboard-enabled VM.
pub async fn verify_qemu_clipboard_support(qemu_binary: &Path) -> Result<(), VmError> {
    let help_output = tokio::time::timeout(
        Duration::from_secs(5),
        Command::new(qemu_binary)
            .args(["-chardev", "help"])
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output(),
    )
    .await
    .map_err(|_| VmError::InvalidConfig {
        message: format!(
            "timed out probing '{}' for available chardev backends",
            qemu_binary.display()
        ),
    })?
    .map_err(|err| VmError::ProcessSpawnFailed {
        detail: format!(
            "failed probing '{}' for available chardev backends: {err}",
            qemu_binary.display()
        ),
    })?;

    let help_combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&help_output.stdout),
        String::from_utf8_lossy(&help_output.stderr)
    );
    let has_backend = help_output.status.success()
        && help_combined
            .lines()
            .any(|line| line.trim() == "qemu-vdagent");
    if !has_backend {
        return Err(VmError::InvalidConfig {
            message: format!(
                "QEMU binary '{}' does not list qemu-vdagent in '-chardev help' (SPICE vdagent support required): {}",
                qemu_binary.display(),
                help_combined.trim()
            ),
        });
    }

    let opts_output = tokio::time::timeout(
        Duration::from_secs(5),
        Command::new(qemu_binary)
            .args(["-chardev", "qemu-vdagent,help"])
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output(),
    )
    .await
    .map_err(|_| VmError::InvalidConfig {
        message: format!(
            "timed out probing '{}' for qemu-vdagent clipboard option",
            qemu_binary.display()
        ),
    })?
    .map_err(|err| VmError::ProcessSpawnFailed {
        detail: format!(
            "failed probing '{}' for qemu-vdagent clipboard option: {err}",
            qemu_binary.display()
        ),
    })?;

    // Note: QEMU 10.x prints chardev options including `clipboard=<bool (on/off)>`
    // and returns exit status 1 for `-chardev <type>,help`.
    let opts_combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&opts_output.stdout),
        String::from_utf8_lossy(&opts_output.stderr)
    );
    if !opts_combined.contains("clipboard=") {
        return Err(VmError::InvalidConfig {
            message: format!(
                "QEMU binary '{}' does not support qemu-vdagent clipboard=on (SPICE vdagent support required): {}",
                qemu_binary.display(),
                opts_combined.trim()
            ),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{
        DiskInterface, QmpSocketConfig, VmDiskConfig, VmDisplayConfig, VmNetworkConfig,
        VmResourceLimits, VmTimeouts,
    };
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixListener;

    struct TestWorkspace {
        root: PathBuf,
    }

    impl TestWorkspace {
        fn new(label: &str) -> Result<Self, std::io::Error> {
            let pid = std::process::id();
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let root = std::env::temp_dir().join(format!("rusted-vm-sup-{label}-{pid}-{nanos}"));
            std::fs::create_dir_all(&root)?;
            Ok(Self { root })
        }

        fn write_fake_binary(
            &self,
            name: &str,
            script_body: &str,
        ) -> Result<PathBuf, std::io::Error> {
            let path = self.root.join(name);
            let content = format!("#!/bin/sh\n{script_body}\n");
            crate::install_fixture(&path, content)?;
            Ok(path)
        }

        fn vm_config(&self, fake_bin: PathBuf) -> VmConfig {
            let runtime_dir = self.root.join("runtime");
            VmConfig {
                vm_id: "test-vm".to_string(),
                qemu_binary: fake_bin,
                enable_kvm: false,
                machine_type: "q35".to_string(),
                cpu_model: "qemu64".to_string(),
                resources: VmResourceLimits::default(),
                disk: VmDiskConfig {
                    base_image: self.root.join("base.qcow2"),
                    overlay_image: self.root.join("overlay.qcow2"),
                    interface: DiskInterface::VirtioBlk,
                    snapshot_mode: false,
                },
                qmp: QmpSocketConfig::new(runtime_dir.join("qmp.sock")),
                network: VmNetworkConfig::default(),
                runtime_dir,
                display: VmDisplayConfig::None,
                timeouts: VmTimeouts {
                    startup_timeout: Duration::from_secs(2),
                    qmp_command_timeout: Duration::from_secs(1),
                    graceful_shutdown_timeout: Duration::from_millis(250),
                    force_kill_timeout: Duration::from_secs(1),
                },
            }
        }
    }

    impl Drop for TestWorkspace {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    const GREETING: &str = "{\"QMP\":{\"version\":{\"qemu\":{\"micro\":0,\"minor\":2,\"major\":8},\"package\":\"\"},\"capabilities\":[]}}\n";

    async fn spawn_fake_qmp_server(
        socket_path: PathBuf,
        keepalive_file: Option<PathBuf>,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            // Wait briefly for VmSupervisor::prepare_runtime_dir to run first.
            tokio::time::sleep(Duration::from_millis(30)).await;
            if let Some(parent) = socket_path.parent() {
                let _ = tokio::fs::create_dir_all(parent).await;
            }
            let _ = tokio::fs::remove_file(&socket_path).await;
            let Ok(listener) = UnixListener::bind(&socket_path) else {
                return;
            };
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let (r, mut w) = stream.into_split();
            let mut lines = BufReader::new(r).lines();
            let _ = w.write_all(GREETING.as_bytes()).await;

            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(val) = serde_json::from_str::<Value>(&line) else {
                    break;
                };
                let id = val.get("id").and_then(Value::as_u64).unwrap_or(0);
                let cmd = val.get("execute").and_then(Value::as_str).unwrap_or("");
                let resp = match cmd {
                    "query-status" => serde_json::json!({
                        "return": { "status": "running", "running": true },
                        "id": id
                    }),
                    "system_powerdown" => {
                        if let Some(ref marker) = keepalive_file {
                            let _ = std::fs::remove_file(marker);
                        }
                        serde_json::json!({ "return": {}, "id": id })
                    }
                    _ => serde_json::json!({ "return": {}, "id": id }),
                };
                let mut out = serde_json::to_vec(&resp).unwrap_or_default();
                out.push(b'\n');
                if w.write_all(&out).await.is_err() {
                    break;
                }
            }
        })
    }

    #[tokio::test]
    async fn supervisor_graceful_shutdown_and_health_check()
    -> Result<(), Box<dyn std::error::Error>> {
        let ws = TestWorkspace::new("graceful")?;
        let keepalive = ws.root.join("keepalive");
        std::fs::write(&keepalive, b"1")?;

        let bin = ws.write_fake_binary(
            "fake-qemu.sh",
            &format!(
                "while [ -f \"{}\" ]; do sleep 0.02; done\nexit 0",
                keepalive.display()
            ),
        )?;
        let cfg = ws.vm_config(bin);
        let sock = cfg.qmp.socket_path.clone();
        let runtime_dir = cfg.runtime_dir.clone();

        let mut supervisor = VmSupervisor::new(cfg)?;
        let qmp_srv = spawn_fake_qmp_server(sock.clone(), Some(keepalive)).await;

        let info = supervisor.start().await?;
        assert!(info.pid.is_some());
        assert_eq!(supervisor.state(), VmLifecycleState::Running);

        let dir_mode = std::fs::metadata(&runtime_dir)?.permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        let sock_mode = std::fs::metadata(&sock)?.permissions().mode() & 0o777;
        assert_eq!(sock_mode, 0o600);

        let status = supervisor.health_check().await?;
        assert_eq!(status.qemu_status, Some(QemuGuestStatus::Running));

        supervisor.reset().await?;

        let outcome = supervisor.shutdown().await?;
        assert_eq!(outcome, ShutdownOutcome::Graceful { exit_code: Some(0) });
        assert_eq!(supervisor.state(), VmLifecycleState::Stopped);
        assert!(!runtime_dir.exists());

        let _ = qmp_srv.await;
        Ok(())
    }

    #[tokio::test]
    async fn cancelled_snapshot_before_qmp_reaps_child() -> Result<(), Box<dyn std::error::Error>> {
        let ws = TestWorkspace::new("early-stop")?;
        let marker = ws.root.join("launched");
        let bin = ws.write_fake_binary(
            "fake-qemu.sh",
            &format!("touch '{}'\nexec sleep 60", marker.display()),
        )?;
        let mut cfg = ws.vm_config(bin);
        cfg.disk.snapshot_mode = true;
        let mut supervisor = VmSupervisor::new(cfg)?;
        tokio::select! {
            result = supervisor.start() => return Err(format!("unexpected start result: {result:?}").into()),
            () = async {
                while !marker.exists() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            } => {}
        }
        let pid = supervisor.status().pid.ok_or("expected a running child")?;
        assert!(!supervisor.status().qmp_connected);
        assert_eq!(
            supervisor.abort_startup().await?,
            ShutdownOutcome::ForcedKill
        );
        assert!(!Path::new(&format!("/proc/{pid}")).exists());
        assert!(!supervisor.config().runtime_dir.exists());
        assert_eq!(
            supervisor.shutdown().await?,
            ShutdownOutcome::AlreadyStopped
        );
        Ok(())
    }

    #[tokio::test]
    async fn stale_qmp_requires_recorded_identity_dead_listener_and_exclusive_lock()
    -> Result<(), Box<dyn std::error::Error>> {
        let ws = TestWorkspace::new("socket")?;
        let path = ws.root.join("control.sock");
        let listener = UnixListener::bind(&path)?;
        assert!(socket::claim(&path).await.is_err());
        socket::remember(&path)?;
        assert!(socket::claim(&path).await.is_err());
        drop(listener);
        // Concurrent process-spawn tests can briefly inherit the listener until
        // exec. Prove it is actually dead before testing stale-socket recovery.
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                match tokio::net::UnixStream::connect(&path).await {
                    Ok(_) => tokio::time::sleep(Duration::from_millis(10)).await,
                    Err(err) if err.kind() == std::io::ErrorKind::ConnectionRefused => {
                        return Ok(());
                    }
                    Err(err) => return Err(err),
                }
            }
        })
        .await??;
        let guard = socket::claim(&path).await?;
        assert!(!path.exists());
        assert!(socket::claim(&path).await.is_err());
        drop(guard);
        let original = UnixListener::bind(&path)?;
        socket::remember(&path)?;
        drop(original);
        std::fs::remove_file(&path)?;
        let replacement = UnixListener::bind(&path)?;
        assert!(socket::claim(&path).await.is_err());
        tokio::net::UnixStream::connect(&path).await?;
        drop(replacement);
        Ok(())
    }

    #[tokio::test]
    async fn failed_launch_preserves_existing_socket() -> Result<(), Box<dyn std::error::Error>> {
        let ws = TestWorkspace::new("occupied")?;
        let cfg = ws.vm_config(ws.write_fake_binary("fake-qemu.sh", "exit 1")?);
        std::fs::create_dir(&cfg.runtime_dir)?;
        let socket = cfg.qmp.socket_path.clone();
        let _listener = UnixListener::bind(&socket)?;
        drop(VmSupervisor::new(cfg.clone())?);
        let mut supervisor = VmSupervisor::new(cfg)?;
        assert!(matches!(
            supervisor.start().await,
            Err(VmError::InvalidConfig { .. })
        ));
        supervisor.abort_startup().await?;
        drop(supervisor);
        tokio::net::UnixStream::connect(socket).await?;
        Ok(())
    }

    #[tokio::test]
    async fn supervisor_escalates_to_force_kill_on_shutdown_timeout()
    -> Result<(), Box<dyn std::error::Error>> {
        let ws = TestWorkspace::new("escalate")?;
        // Replace the shell so killing the supervised PID also closes the
        // fixture's descriptors. An orphaned sleep holds test pipes open.
        let bin = ws.write_fake_binary("fake-qemu-hang.sh", "exec sleep 60")?;
        let mut cfg = ws.vm_config(bin);
        cfg.timeouts.graceful_shutdown_timeout = Duration::from_millis(80);
        let sock = cfg.qmp.socket_path.clone();
        let runtime_dir = cfg.runtime_dir.clone();

        let mut supervisor = VmSupervisor::new(cfg)?;
        // No keepalive file passed, so system_powerdown does not cause child exit.
        let qmp_srv = spawn_fake_qmp_server(sock, None).await;

        supervisor.start().await?;
        let outcome = supervisor.shutdown().await?;
        assert_eq!(outcome, ShutdownOutcome::ForcedKill);
        assert_eq!(supervisor.state(), VmLifecycleState::Stopped);
        assert!(!runtime_dir.exists());

        let _ = qmp_srv.await;
        Ok(())
    }

    #[tokio::test]
    async fn supervisor_detects_process_crash_and_startup_timeout()
    -> Result<(), Box<dyn std::error::Error>> {
        // Immediate process crash
        let ws_crash = TestWorkspace::new("crash")?;
        let crash_bin = ws_crash.write_fake_binary("fake-qemu-crash.sh", "exit 42")?;
        let mut sup_crash = VmSupervisor::new(ws_crash.vm_config(crash_bin))?;
        let err = sup_crash.start().await;
        assert!(matches!(
            err,
            Err(VmError::ProcessExitedUnexpectedly {
                exit_code: Some(42),
                ..
            })
        ));
        assert_eq!(sup_crash.state(), VmLifecycleState::Failed);

        // Startup timeout when QMP socket never appears
        let ws_to = TestWorkspace::new("timeout")?;
        let hang_bin = ws_to.write_fake_binary("fake-qemu-noqmp.sh", "exec sleep 60")?;
        let mut cfg_to = ws_to.vm_config(hang_bin);
        cfg_to.timeouts.startup_timeout = Duration::from_millis(100);
        let runtime_dir = cfg_to.runtime_dir.clone();
        let mut sup_to = VmSupervisor::new(cfg_to)?;
        let err_to = sup_to.start().await;
        assert!(matches!(err_to, Err(VmError::StartupTimeout { .. })));
        assert_eq!(sup_to.state(), VmLifecycleState::Failed);
        assert!(!runtime_dir.exists());
        Ok(())
    }

    #[tokio::test]
    async fn supervisor_verifies_qemu_vdagent_clipboard_support_and_fails_when_unsupported()
    -> Result<(), Box<dyn std::error::Error>> {
        let ws = TestWorkspace::new("vdagent-check")?;
        let unsupported_bin = ws.write_fake_binary(
            "fake-qemu-no-vdagent.sh",
            "if [ \"$1\" = \"-chardev\" ]; then echo \"chardev 'qemu-vdagent' not found\" >&2; exit 1; fi\nsleep 5\n",
        )?;
        let mut cfg = ws.vm_config(unsupported_bin);
        cfg.display = VmDisplayConfig::VncLoopback {
            display_offset: 0,
            clipboard: true,
        };
        let mut sup = VmSupervisor::new(cfg)?;
        let err = sup.start().await;
        assert!(matches!(err, Err(VmError::InvalidConfig { .. })));
        assert_eq!(sup.state(), VmLifecycleState::Failed);

        let ok_bin = ws.write_fake_binary(
            "fake-qemu-vdagent.sh",
            "if [ \"$1\" = \"-chardev\" ] && [ \"$2\" = \"help\" ]; then echo \"  qemu-vdagent\"; exit 0; fi\nif [ \"$1\" = \"-chardev\" ] && [ \"$2\" = \"qemu-vdagent,help\" ]; then echo \"clipboard=<bool (on/off)>\"; exit 1; fi\n",
        )?;
        verify_qemu_clipboard_support(&ok_bin).await?;
        Ok(())
    }
}
