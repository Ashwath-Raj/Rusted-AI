//! Application wiring, configuration, tracing initialization, and startup/shutdown
//! boundaries for RUSTED AI.

pub mod adaptive_loop;
mod app_learning;
pub mod benchmark;
pub mod config;
#[cfg(all(feature = "desktop", feature = "axum-server"))]
pub mod desktop;
mod discovery;
pub mod learning_memory;
pub mod logging;
pub mod orchestrator;
mod research;
#[cfg(all(feature = "desktop", feature = "axum-server"))]
pub mod splash;
#[cfg(test)]
mod startup_tests;

use crate::config::AppConfig;
use crate::orchestrator::{ComposedTaskService, StorageBundle, UnavailableGuestRuntimeClient};
use rusted_api::{
    ApiSecurityGuard, ControlRoomApiHandler, ControlRoomService, CsrfToken, LoopbackBindConfig,
    SessionToken,
};
use rusted_inference::{InferenceEngine, InferenceEngineConfig, MistralRsEngine};
use rusted_types::ScaffoldDescriptor;
use rusted_vm::GuestRuntimeClient;
use std::io::Read;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tracing::{info, warn};

/// Runtime handle produced by [`startup`], holding immutable validated configuration
/// and wired subsystem adapters.
#[derive(Debug, Clone)]
pub struct AppRuntime {
    config: AppConfig,
    inference: Arc<MistralRsEngine>,
}

impl AppRuntime {
    /// Returns the immutable validated application configuration.
    #[must_use]
    pub const fn config(&self) -> &AppConfig {
        &self.config
    }

    /// Returns the wired local Gemma 4 inference engine.
    #[must_use]
    pub fn inference(&self) -> Arc<dyn InferenceEngine> {
        Arc::clone(&self.inference) as Arc<dyn InferenceEngine>
    }

    /// Returns the scaffolding descriptors for all wired subsystem crates.
    #[must_use]
    pub fn scaffold_inventory(&self) -> Vec<ScaffoldDescriptor> {
        vec![
            rusted_inference::scaffold_info(),
            rusted_policy::scaffold_info(),
            rusted_agent::scaffold_info(),
            rusted_tools::scaffold_info(),
            rusted_vm::scaffold_info(),
            rusted_workspace::scaffold_info(),
            rusted_storage::scaffold_info(),
            rusted_api::scaffold_info(),
            rusted_ui::scaffold_info(),
        ]
    }
}

/// Loads configuration, validates invariants, initializes `tracing`, and returns [`AppRuntime`].
pub fn startup(config_path: Option<&Path>) -> anyhow::Result<AppRuntime> {
    let config = AppConfig::load_or_default(config_path)?;
    logging::init_tracing(&config.logging)?;

    let engine_config = InferenceEngineConfig {
        model_path: config.inference.model_path.clone(),
        mmproj_path: config.inference.mmproj_path.clone(),
        tokenizer_dir: config.inference.tokenizer_dir.clone(),
        backend: config.inference.backend,
        context_length: config.inference.context_length,
        max_image_bytes: config.inference.max_image_bytes,
        max_image_dimension: config.inference.max_image_dimension,
        max_decoded_image_bytes: config.inference.max_decoded_image_bytes,
        stream_channel_capacity: config.inference.stream_channel_capacity,
        default_timeout_secs: config.limits.default_tool_timeout_secs,
        default_sampling: config.inference.sampling.clone(),
        max_num_seqs: 1,
        gpu_layers: config.inference.gpu_layers,
    };
    let inference = Arc::new(MistralRsEngine::new(engine_config)?);

    let runtime = AppRuntime { config, inference };
    let scaffolds = runtime.scaffold_inventory();

    info!(
        schema_version = runtime.config().schema_version,
        bind_addr = %runtime.config().control_room.bind_addr,
        port = runtime.config().control_room.port,
        network_egress_enabled = runtime.config().vm.network_egress_enabled,
        inference_backend = ?runtime.config().inference.backend,
        scaffold_count = scaffolds.len(),
        "RUSTED AI runtime initialized"
    );

    Ok(runtime)
}

/// Real startup stages emitted during [`ApplicationRuntime::start_with_observer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupStage {
    /// 1. Initializing RUSTED AI runtime.
    InitializingRuntime,
    /// 2. Loading application configuration.
    LoadingConfig,
    /// 3. Initializing Rust services (inference + SQLite persistence).
    InitializingServices,
    /// 4. Starting QEMU supervisor.
    StartingQemu,
    /// 5. Establishing QMP connection.
    EstablishingQmp,
    /// 6. Booting isolated Ubuntu guest.
    BootingGuest,
    /// 7. Waiting for authenticated guest SSH.
    WaitingGuestSsh,
    /// 8. Initializing the Control Room.
    InitializingControlRoom,
    /// 9. Application ready.
    Ready,
}

impl StartupStage {
    /// Zero-based stage index (`0..=8`).
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::InitializingRuntime => 0,
            Self::LoadingConfig => 1,
            Self::InitializingServices => 2,
            Self::StartingQemu => 3,
            Self::EstablishingQmp => 4,
            Self::BootingGuest => 5,
            Self::WaitingGuestSsh => 6,
            Self::InitializingControlRoom => 7,
            Self::Ready => 8,
        }
    }

    /// Human-readable stage title.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::InitializingRuntime => "Initializing RUSTED AI runtime",
            Self::LoadingConfig => "Loading application configuration",
            Self::InitializingServices => "Initializing Rust services",
            Self::StartingQemu => "Starting QEMU supervisor",
            Self::EstablishingQmp => "Establishing QMP connection",
            Self::BootingGuest => "Booting isolated Ubuntu guest",
            Self::WaitingGuestSsh => "Waiting for authenticated guest SSH",
            Self::InitializingControlRoom => "Initializing the Control Room",
            Self::Ready => "Application ready",
        }
    }

    /// Concise operational description for the stage.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::InitializingRuntime => "Preparing local runtime state and diagnostics.",
            Self::LoadingConfig => "Validating TOML configuration and security boundaries.",
            Self::InitializingServices => "Initializing local inference handle and SQLite store.",
            Self::StartingQemu => "Launching isolated QEMU/KVM guest process.",
            Self::EstablishingQmp => "Completing QMP Unix-socket control handshake.",
            Self::BootingGuest => "Waiting for guest kernel and desktop services.",
            Self::WaitingGuestSsh => "Verifying pinned-host SSH guest-agent channel.",
            Self::InitializingControlRoom => "Binding loopback Control Room HTTP/SSE server.",
            Self::Ready => "Control Room ready; transitioning to operator console.",
        }
    }
}

/// Lifecycle status of a [`StartupEvent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StartupEventStatus {
    /// Stage began execution.
    Started,
    /// Stage succeeded.
    Completed,
    /// Stage skipped (for example VM assets not provisioned).
    Skipped,
    /// Stage failed with an explicit error.
    Failed,
}

/// Real-time startup stage notification emitted to the native splash shell.
#[derive(Debug, Clone, serde::Serialize)]
pub struct StartupEvent {
    /// Zero-based stage index.
    pub stage_index: usize,
    /// Stage status.
    pub status: StartupEventStatus,
    /// Human-readable stage title.
    pub title: &'static str,
    /// Stage description.
    pub description: &'static str,
    /// Elapsed milliseconds since startup began (for completed/failed events).
    pub elapsed_ms: Option<u64>,
    /// Optional VM connection status label.
    pub vm_status: Option<&'static str>,
    /// Redacted error message if `status == Failed`.
    pub error: Option<String>,
}

impl StartupEvent {
    /// Constructs a [`StartupEvent`] for `stage`.
    #[must_use]
    pub fn new(stage: StartupStage, status: StartupEventStatus) -> Self {
        Self {
            stage_index: stage.index(),
            status,
            title: stage.title(),
            description: stage.description(),
            elapsed_ms: None,
            vm_status: None,
            error: None,
        }
    }
}

/// Install process signal listeners inside Tokio **before** starting any VM.
/// Keep the same future through startup and serving so a signal cannot fall
/// between the two phases. Library callers can supply their own cancellation.
pub fn shutdown_signal() -> std::io::Result<impl Future<Output = ()>> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut hangup = signal(SignalKind::hangup())?;
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
            _ = hangup.recv() => {}
        }
    })
}

type SharedVm = Arc<tokio::sync::Mutex<rusted_vm::VmSupervisor>>;

/// Explicit launch choice. Skipping a configured guest never authorizes
/// execution on the host and does not modify the on-disk configuration.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestStartup {
    /// Boot the provisioned desktop with its normal firewall checks.
    #[default]
    Configured,
    /// Only make local projects, inference and file inspection available.
    Skip,
}

/// Full asynchronous application runtime owning the Control Room API handler,
/// composed task service, persistence bundle, and bounded task execution loop.
pub struct ApplicationRuntime {
    config: AppConfig,
    inference: Arc<dyn InferenceEngine>,
    guest_client: Arc<dyn GuestRuntimeClient>,
    service: Arc<ComposedTaskService>,
    api_handler: Arc<ControlRoomApiHandler>,
    session_token: String,
    csrf_token: String,
    vm_supervisor: Option<SharedVm>,
    idle_unload: Option<tokio::task::JoinHandle<()>>,
    // Held until all normal runtime owners are dropped, including shutdown.
    _instance: Option<InstanceLease>,
}

/// Protect recovery and the VM even when two configurations use different
/// Control Room ports, runtime directories or aliases for the same files.
struct InstanceLease(Vec<std::fs::File>);

impl InstanceLease {
    fn acquire(config: &AppConfig, guest: GuestStartup) -> anyhow::Result<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        let mut lease = Self(Vec::new());
        let database = &config.storage.database_path;
        if database.as_os_str() != ":memory:" {
            if let Some(parent) = database.parent().filter(|p| !p.as_os_str().is_empty()) {
                std::fs::create_dir_all(parent)?;
            }
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(database)?;
            file.try_lock().map_err(|_| {
                anyhow::anyhow!("Another instance owns this task database or it cannot be locked")
            })?;
            lease.0.push(file);
        }
        if guest == GuestStartup::Configured
            && config.vm.overlay_image_path.try_exists()?
            && config.vm.guest_image_path.try_exists()?
        {
            let overlay = std::fs::File::open(&config.vm.overlay_image_path)?;
            overlay.try_lock().map_err(|_| {
                anyhow::anyhow!("Another instance owns this VM overlay or it cannot be locked")
            })?;
            lease.0.push(overlay);
        }
        Ok(lease)
    }
}

impl Drop for InstanceLease {
    fn drop(&mut self) {
        for file in &self.0 {
            let _ = file.unlock();
        }
    }
}

impl ApplicationRuntime {
    /// Loads configuration, initializes `tracing`, connects & migrates SQLite persistence,
    /// reconciles interrupted tasks, and wires [`ComposedTaskService`] + [`ControlRoomApiHandler`].
    pub async fn start(config_path: Option<&Path>) -> anyhow::Result<Self> {
        Self::start_with_observer(config_path, &|_| {}).await
    }

    /// Same as [`ApplicationRuntime::start`], emitting real [`StartupEvent`] progress
    /// notifications for each completed/failed initialization stage.
    pub async fn start_with_observer<F>(
        config_path: Option<&Path>,
        observer: &F,
    ) -> anyhow::Result<Self>
    where
        F: Fn(StartupEvent) + Send + Sync,
    {
        Self::start_interruptible(config_path, observer, std::future::pending())
            .await?
            .ok_or_else(|| anyhow::anyhow!("unexpected startup cancellation"))
    }

    /// Returns `None` after a requested startup cancellation has finished cleanup.
    pub async fn start_interruptible(
        config_path: Option<&Path>,
        observer: &(impl Fn(StartupEvent) + Send + Sync),
        stop: impl Future<Output = ()>,
    ) -> anyhow::Result<Option<Self>> {
        Self::start_with_guest(config_path, observer, stop, GuestStartup::Configured).await
    }

    /// Starts with an explicit guest choice for this process only. A failed
    /// boot still returns an error and never becomes an implicit mode switch.
    pub async fn start_with_guest(
        config_path: Option<&Path>,
        observer: &(impl Fn(StartupEvent) + Send + Sync),
        stop: impl Future<Output = ()>,
        guest: GuestStartup,
    ) -> anyhow::Result<Option<Self>> {
        let startup_t0 = std::time::Instant::now();
        let emit_started = |stage: StartupStage, vm_status: Option<&'static str>| {
            let mut ev = StartupEvent::new(stage, StartupEventStatus::Started);
            ev.vm_status = vm_status;
            observer(ev);
        };
        let emit_done = |stage: StartupStage, elapsed_ms: u64, vm_status: Option<&'static str>| {
            let mut ev = StartupEvent::new(stage, StartupEventStatus::Completed);
            ev.elapsed_ms = Some(elapsed_ms);
            ev.vm_status = vm_status;
            observer(ev);
        };
        let emit_failed = |stage: StartupStage, err: &anyhow::Error| -> anyhow::Error {
            let mut ev = StartupEvent::new(stage, StartupEventStatus::Failed);
            ev.elapsed_ms = Some(startup_t0.elapsed().as_millis() as u64);
            ev.vm_status = Some("Failed");
            ev.error = Some(rusted_storage::redact_secrets(&err.to_string()));
            observer(ev);
            anyhow::anyhow!("{err}")
        };

        // Stage 0: Initializing runtime
        emit_started(StartupStage::InitializingRuntime, Some("Pending"));
        emit_done(
            StartupStage::InitializingRuntime,
            startup_t0.elapsed().as_millis() as u64,
            None,
        );

        // Stage 1: Loading configuration
        let s1 = std::time::Instant::now();
        emit_started(StartupStage::LoadingConfig, None);
        let base = match startup(config_path) {
            Ok(b) => b,
            Err(err) => return Err(emit_failed(StartupStage::LoadingConfig, &err)),
        };
        let mut config = base.config().clone();
        if guest == GuestStartup::Skip {
            config.vm.network_egress_enabled = false;
            config.control_room.start_in_projects = true;
        }
        let inference = base.inference();
        emit_done(
            StartupStage::LoadingConfig,
            s1.elapsed().as_millis() as u64,
            None,
        );

        // Stage 2: Initializing Rust services (SQLite persistence + migrations)
        let s2 = std::time::Instant::now();
        emit_started(StartupStage::InitializingServices, None);
        let instance = InstanceLease::acquire(&config, guest)
            .map_err(|err| emit_failed(StartupStage::InitializingServices, &err))?;
        #[cfg(feature = "sqlite-sqlx")]
        let storage = {
            if let Some(parent) = config.storage.database_path.parent()
                && !parent.as_os_str().is_empty()
                && let Err(err) = std::fs::create_dir_all(parent)
            {
                return Err(emit_failed(
                    StartupStage::InitializingServices,
                    &anyhow::Error::from(err),
                ));
            }
            if let Err(err) = std::fs::create_dir_all(&config.storage.artifact_dir) {
                return Err(emit_failed(
                    StartupStage::InitializingServices,
                    &anyhow::Error::from(err),
                ));
            }
            let mut sqlite_cfg = rusted_storage::SqliteStorageConfig::new(
                &config.storage.database_path,
                &config.storage.artifact_dir,
            );
            sqlite_cfg.max_connections = config.storage.max_connections;
            let store = match rusted_storage::SqliteTaskStore::connect(sqlite_cfg).await {
                Ok(s) => s,
                Err(err) => {
                    return Err(emit_failed(
                        StartupStage::InitializingServices,
                        &anyhow::anyhow!("failed to initialize SQLite storage: {err}"),
                    ));
                }
            };
            StorageBundle::from_store(Arc::new(store))
        };
        #[cfg(not(feature = "sqlite-sqlx"))]
        let storage = StorageBundle::in_memory();
        emit_done(
            StartupStage::InitializingServices,
            s2.elapsed().as_millis() as u64,
            None,
        );

        // Stages 3..=6: QEMU supervisor, QMP handshake, guest boot, authenticated SSH
        let prepared = if guest == GuestStartup::Skip {
            info!("opening local projects without starting a guest");
            Self::skip_guest_stages(observer, "Offline (Skipped by operator)");
            None
        } else {
            Self::prepare_guest(&config, startup_t0, observer)?
        };
        let vm_ready = prepared.is_some();
        let (guest_client, vm_supervisor): (Arc<dyn GuestRuntimeClient>, Option<SharedVm>) =
            if let Some(guest) = prepared {
                if !guest.boot(&config, startup_t0, observer, stop).await? {
                    return Ok(None);
                }
                (guest.client, Some(guest.supervisor))
            } else {
                (
                    Arc::new(UnavailableGuestRuntimeClient::new(
                        config.vm.network_egress_enabled,
                    )),
                    None,
                )
            };

        // Stage 7: Initializing Control Room (task service + recovery + API handler)
        let s7 = std::time::Instant::now();
        emit_started(
            StartupStage::InitializingControlRoom,
            Some(if vm_ready { "Connected" } else { "Offline" }),
        );
        let mut runtime =
            match Self::start_with_deps(config, inference, guest_client, storage, vm_ready).await {
                Ok(rt) => rt,
                Err(err) => {
                    if let Some(supervisor) = vm_supervisor {
                        supervisor.lock().await.shutdown().await?;
                    }
                    return Err(emit_failed(StartupStage::InitializingControlRoom, &err));
                }
            };
        runtime.vm_supervisor = vm_supervisor;
        runtime._instance = Some(instance);
        emit_done(
            StartupStage::InitializingControlRoom,
            s7.elapsed().as_millis() as u64,
            None,
        );
        info!(
            total_runtime_init_ms = startup_t0.elapsed().as_millis() as u64,
            vm_ready = vm_ready,
            "ApplicationRuntime initialization complete"
        );
        Ok(Some(runtime))
    }

    fn prepare_guest<F>(
        config: &AppConfig,
        startup_t0: std::time::Instant,
        observer: &F,
    ) -> anyhow::Result<Option<PreparedGuest>>
    where
        F: Fn(StartupEvent) + Send + Sync,
    {
        let cwd = std::env::current_dir()?;
        let abs = |p: &Path| -> std::path::PathBuf {
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                cwd.join(p)
            }
        };
        let runtime_dir = abs(&config.vm.runtime_dir);
        let base_image = abs(&config.vm.guest_image_path);
        let overlay_image = abs(&config.vm.overlay_image_path);
        let qmp_path = abs(&config.vm.qmp_socket_path);
        let ssh_key = runtime_dir.join("id_ed25519");
        let known_hosts = runtime_dir.join("known_hosts");

        if base_image.exists() && overlay_image.exists() && ssh_key.exists() && known_hosts.exists()
        {
            let fail_stage = |stage, msg| startup_failure(observer, startup_t0, stage, msg);
            let s3 = std::time::Instant::now();
            let mut ev3 =
                StartupEvent::new(StartupStage::StartingQemu, StartupEventStatus::Started);
            ev3.vm_status = Some("Starting QEMU");
            observer(ev3);

            let ssh_cfg = rusted_vm::SshManagementConfig {
                ssh_binary: std::path::PathBuf::from("/usr/bin/ssh"),
                management_host: "169.254.42.2".to_string(),
                management_port: 22,
                guest_user: "rusted".to_string(),
                private_key_path: ssh_key,
                known_hosts_path: known_hosts,
                guest_agent_command: "/usr/local/bin/rusted-guest-agent".to_string(),
                connect_timeout_secs: 10,
            };
            let transport = rusted_vm::SshGuestTransport::new(ssh_cfg).map_err(|err| {
                fail_stage(
                    StartupStage::StartingQemu,
                    format!("invalid SSH guest transport config: {err}"),
                )
            })?;
            let vm_cfg = rusted_vm::VmConfig {
                vm_id: config.vm.vm_id.clone(),
                qemu_binary: config.vm.qemu_binary.clone(),
                enable_kvm: Path::new("/dev/kvm").exists(),
                machine_type: "q35".to_string(),
                cpu_model: "host".to_string(),
                resources: rusted_vm::VmResourceLimits {
                    memory_mib: config.vm.memory_mb,
                    vcpus: config.vm.vcpus,
                },
                disk: rusted_vm::VmDiskConfig {
                    base_image,
                    overlay_image,
                    interface: rusted_vm::DiskInterface::default(),
                    snapshot_mode: config.vm.snapshot_mode,
                },
                qmp: rusted_vm::QmpSocketConfig::new(qmp_path),
                network: rusted_vm::VmNetworkConfig {
                    egress_policy: if config.vm.network_egress_enabled {
                        rusted_vm::GuestEgressPolicy::Approved
                    } else {
                        rusted_vm::GuestEgressPolicy::Denied
                    },
                    management_net: rusted_vm::PrivateManagementNetwork::PrivateTap {
                        netdev_id: "mgmt0".to_string(),
                        interface_name: "rustedtap0".to_string(),
                    },
                    ..rusted_vm::VmNetworkConfig::default()
                },
                runtime_dir: runtime_dir.join("ephemeral"),
                display: rusted_vm::VmDisplayConfig::VncLoopback {
                    display_offset: 0,
                    clipboard: false,
                },
                timeouts: rusted_vm::VmTimeouts {
                    startup_timeout: Duration::from_secs(config.vm.startup_timeout_secs),
                    qmp_command_timeout: Duration::from_secs(10),
                    graceful_shutdown_timeout: Duration::from_secs(config.vm.shutdown_timeout_secs),
                    force_kill_timeout: Duration::from_secs(5),
                },
            };
            let supervisor = Arc::new(tokio::sync::Mutex::new(
                rusted_vm::VmSupervisor::new(vm_cfg).map_err(|err| {
                    fail_stage(
                        StartupStage::StartingQemu,
                        format!("invalid VM supervisor config: {err}"),
                    )
                })?,
            ));

            let client = Arc::new(rusted_vm::QemuGuestRuntimeClient::new(
                Arc::clone(&supervisor),
                Arc::new(transport),
                runtime_dir.join("screendumps"),
            ));
            // Enforce isolation before a guest can send its first packet on the TAP.
            client.enforce_default_denied_egress().map_err(|err| {
                fail_stage(
                    StartupStage::StartingQemu,
                    format!("failed enforcing default-denied host guest egress firewall: {err}"),
                )
            })?;

            return Ok(Some(PreparedGuest {
                client,
                supervisor,
                started: s3,
            }));
        }

        warn!(
            guest_image = %base_image.display(),
            overlay_image = %overlay_image.display(),
            ssh_key = %ssh_key.display(),
            known_hosts = %known_hosts.display(),
            "QEMU/SSH guest runtime assets not provisioned; starting with UnavailableGuestRuntimeClient (vm_ready = false)"
        );
        Self::skip_guest_stages(observer, "Offline (Assets Not Provisioned)");
        Ok(None)
    }

    fn skip_guest_stages(observer: &impl Fn(StartupEvent), reason: &'static str) {
        for stage in [
            StartupStage::StartingQemu,
            StartupStage::EstablishingQmp,
            StartupStage::BootingGuest,
            StartupStage::WaitingGuestSsh,
        ] {
            let mut ev = StartupEvent::new(stage, StartupEventStatus::Skipped);
            ev.vm_status = Some(reason);
            observer(ev);
        }
    }

    /// Returns the desktop session token for the loopback Control Room.
    #[must_use]
    pub fn session_token_for_desktop(&self) -> &str {
        &self.session_token
    }

    /// Returns the desktop CSRF token for the loopback Control Room.
    #[must_use]
    pub fn csrf_token_for_desktop(&self) -> &str {
        &self.csrf_token
    }

    /// Builds the configured Control Room [`rusted_api::AppState`] with static UI assets.
    #[cfg(feature = "axum-server")]
    #[must_use]
    pub fn control_room_app_state(&self) -> rusted_api::AppState {
        rusted_api::AppState::new(Arc::clone(&self.api_handler))
            .with_projects(self.service(), rusted_ui::render_project)
            .with_control_room_css(rusted_ui::CONTROL_ROOM_CSS)
            .with_control_room_js(rusted_ui::CONTROL_ROOM_JS)
            .with_brand_mark_svg(rusted_ui::RUSTED_AI_MARK_SVG)
            .with_browser_credentials(self.session_token.clone(), self.csrf_token.clone())
    }

    /// Serves the loopback-only Control Room Axum HTTP/SSE server until shutdown.
    #[cfg(feature = "axum-server")]
    pub async fn serve_control_room(&self) -> anyhow::Result<()> {
        let state = self.control_room_app_state();
        rusted_api::serve_control_room(state)
            .await
            .map_err(|err| anyhow::anyhow!("control room server failed: {err}"))
    }

    /// Starts [`ApplicationRuntime`] with injected subsystem adapters (for tests or custom hosts).
    pub async fn start_with_deps(
        config: AppConfig,
        inference: Arc<dyn InferenceEngine>,
        guest_client: Arc<dyn GuestRuntimeClient>,
        storage: StorageBundle,
        vm_ready: bool,
    ) -> anyhow::Result<Self> {
        let service = Arc::new(
            ComposedTaskService::new(
                config.clone(),
                Arc::clone(&inference),
                Arc::clone(&guest_client),
                storage,
                vm_ready,
            )
            .map_err(|err| anyhow::anyhow!("failed to initialize ComposedTaskService: {err}"))?,
        );
        let recovered = service
            .recover_non_terminal_tasks()
            .await
            .map_err(|err| anyhow::anyhow!("startup task recovery failed: {err}"))?;
        if vm_ready
            && let Ok(ver) = guest_client
                .probe_brave_version(Duration::from_secs(5))
                .await
        {
            service.set_detected_brave_version(Some(ver)).await;
        }

        let bind_addr = SocketAddr::new(config.control_room.bind_addr, config.control_room.port);
        let bind_config = LoopbackBindConfig::new(bind_addr)
            .map_err(|err| anyhow::anyhow!("invalid loopback bind config: {err}"))?;
        let session_hex = generate_csprng_hex(24)?;
        let csrf_hex = generate_csprng_hex(24)?;
        let session_token_value = format!("rusted-sess-{session_hex}");
        let csrf_token_value = format!("rusted-csrf-{csrf_hex}");
        let session_token = SessionToken::new(session_token_value.clone())
            .map_err(|err| anyhow::anyhow!("failed creating session token: {err}"))?;
        let csrf_token = CsrfToken::new(csrf_token_value.clone())
            .map_err(|err| anyhow::anyhow!("failed creating csrf token: {err}"))?;
        let guard = ApiSecurityGuard::new(
            &bind_config,
            session_token,
            csrf_token,
            config.control_room.max_body_bytes,
        )
        .map_err(|err| anyhow::anyhow!("failed creating API security guard: {err}"))?;

        let api_handler = Arc::new(ControlRoomApiHandler::new(
            bind_config,
            guard,
            Arc::clone(&service) as Arc<dyn ControlRoomService>,
        ));

        info!(
            bind_addr = %api_handler.bind_config().socket_addr(),
            max_concurrent_tasks = config.limits.max_concurrent_tasks,
            recovered_tasks = recovered,
            "RUSTED AI ApplicationRuntime started"
        );

        let idle = Duration::from_secs(config.inference.idle_unload_secs);
        let idle_unload = (!idle.is_zero()).then(|| {
            // The timer cannot retain the runtime, the SQLite store or the model.
            let service = Arc::downgrade(&service);
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(idle.min(Duration::from_secs(30))).await;
                    let Some(service) = service.upgrade() else {
                        break;
                    };
                    service.try_release_model(idle).await;
                }
            })
        });

        Ok(Self {
            config,
            inference,
            guest_client,
            service,
            api_handler,
            session_token: session_token_value,
            csrf_token: csrf_token_value,
            vm_supervisor: None,
            idle_unload,
            _instance: None,
        })
    }

    /// Returns the immutable validated application configuration.
    #[must_use]
    pub const fn config(&self) -> &AppConfig {
        &self.config
    }

    /// Returns the wired local Gemma 4 inference engine.
    #[must_use]
    pub fn inference(&self) -> Arc<dyn InferenceEngine> {
        Arc::clone(&self.inference)
    }

    /// Returns the wired guest runtime client (QEMU/SSH or unavailable stub).
    #[must_use]
    pub fn guest_client(&self) -> Arc<dyn GuestRuntimeClient> {
        Arc::clone(&self.guest_client)
    }

    /// Returns the composed Control Room task service.
    #[must_use]
    pub fn service(&self) -> Arc<ComposedTaskService> {
        Arc::clone(&self.service)
    }

    /// Returns the security-enforcing Control Room API handler.
    #[must_use]
    pub fn api_handler(&self) -> Arc<ControlRoomApiHandler> {
        Arc::clone(&self.api_handler)
    }

    /// Returns the scaffolding descriptors for all wired subsystem crates.
    #[must_use]
    pub fn scaffold_inventory(&self) -> Vec<ScaffoldDescriptor> {
        vec![
            rusted_inference::scaffold_info(),
            rusted_policy::scaffold_info(),
            rusted_agent::scaffold_info(),
            rusted_tools::scaffold_info(),
            rusted_vm::scaffold_info(),
            rusted_workspace::scaffold_info(),
            rusted_storage::scaffold_info(),
            rusted_api::scaffold_info(),
            rusted_ui::scaffold_info(),
        ]
    }

    /// Gracefully cancels active tasks and drains runtime handles.
    pub async fn shutdown(&self) -> anyhow::Result<()> {
        if let Some(timer) = &self.idle_unload {
            timer.abort();
        }
        let svc_res = self
            .service
            .shutdown(Duration::from_secs(self.config.vm.shutdown_timeout_secs))
            .await;
        if let Some(supervisor) = &self.vm_supervisor {
            let mut guard = supervisor.lock().await;
            guard.shutdown().await?;
        }
        svc_res.map_err(|err| anyhow::anyhow!("graceful shutdown failed: {err}"))
    }
}

fn startup_failure(
    observer: &impl Fn(StartupEvent),
    startup_t0: std::time::Instant,
    stage: StartupStage,
    msg: String,
) -> anyhow::Error {
    let mut ev = StartupEvent::new(stage, StartupEventStatus::Failed);
    ev.elapsed_ms = Some(startup_t0.elapsed().as_millis() as u64);
    ev.vm_status = Some("Failed");
    ev.error = Some(rusted_storage::redact_secrets(&msg));
    observer(ev);
    anyhow::anyhow!("{msg}")
}

struct PreparedGuest {
    client: Arc<rusted_vm::QemuGuestRuntimeClient>,
    supervisor: SharedVm,
    started: std::time::Instant,
}

impl PreparedGuest {
    async fn boot(
        &self,
        config: &AppConfig,
        startup_t0: std::time::Instant,
        observer: &(impl Fn(StartupEvent) + Send + Sync),
        stop: impl Future<Output = ()>,
    ) -> anyhow::Result<bool> {
        // Drop the losing future (including any supervisor mutex guard and
        // in-flight SSH probe) before acquiring the lock for teardown.
        let result = tokio::select! {
            biased;
            () = stop => Ok(false),
            result = self.wait_ready(config, startup_t0, observer) => result.map(|()| true),
        };
        if !matches!(result, Ok(true)) {
            let mut supervisor = self.supervisor.lock().await;
            let pid = supervisor.status().pid;
            let outcome = supervisor.abort_startup().await?;
            info!(
                ?pid,
                ?outcome,
                "startup stopped; supervised VM cleanup complete"
            );
        }
        result
    }

    async fn wait_ready(
        &self,
        config: &AppConfig,
        startup_t0: std::time::Instant,
        observer: &(impl Fn(StartupEvent) + Send + Sync),
    ) -> anyhow::Result<()> {
        let fail_stage = |stage, msg| startup_failure(observer, startup_t0, stage, msg);
        let Self {
            supervisor,
            client,
            started: s3,
        } = self;
        let mut ev4 = StartupEvent::new(StartupStage::EstablishingQmp, StartupEventStatus::Started);
        ev4.vm_status = Some("QMP Handshake");
        observer(ev4);

        let runtime_info = {
            let mut guard = supervisor.lock().await;
            guard.start().await.map_err(|err| {
                fail_stage(
                    StartupStage::EstablishingQmp,
                    format!("failed starting supervised QEMU VM: {err}"),
                )
            })?
        };
        let time_to_qmp_ms = startup_t0.elapsed().as_millis() as u64;
        info!(
            vm_id = %runtime_info.vm_id,
            pid = ?runtime_info.pid,
            qmp_socket = %runtime_info.qmp_socket_path.display(),
            time_to_qmp_ms = time_to_qmp_ms,
            "QEMU supervisor started and QMP handshake succeeded"
        );
        let mut ev3_done =
            StartupEvent::new(StartupStage::StartingQemu, StartupEventStatus::Completed);
        ev3_done.elapsed_ms = Some(s3.elapsed().as_millis() as u64);
        observer(ev3_done);
        let mut ev4_done =
            StartupEvent::new(StartupStage::EstablishingQmp, StartupEventStatus::Completed);
        ev4_done.elapsed_ms = Some(time_to_qmp_ms);
        ev4_done.vm_status = Some("QMP Connected");
        observer(ev4_done);

        let s5 = std::time::Instant::now();
        let mut ev5 = StartupEvent::new(StartupStage::BootingGuest, StartupEventStatus::Started);
        ev5.vm_status = Some("Booting Guest OS");
        observer(ev5);

        if config.vm.network_egress_enabled
            && let Err(err) =
                client.enable_persistent_egress(rusted_vm::PROTOTYPE_PERSISTENT_EGRESS_PROFILE)
        {
            return Err(fail_stage(
                StartupStage::BootingGuest,
                format!("failed enabling persistent guest egress firewall: {err}"),
            ));
        }

        let deadline = tokio::time::Instant::now()
            + Duration::from_secs(config.vm.startup_timeout_secs.max(30));
        let mut ssh_ready = false;
        let mut boot_announced = false;
        let mut last_err = String::new();
        let probe = rusted_vm::GuestExecRequest {
            program: "uname".to_string(),
            args: vec!["-a".to_string()],
            working_dir: None,
            max_output_bytes: 1024,
        };
        while tokio::time::Instant::now() < deadline {
            let qmp_ok = {
                let mut guard = supervisor.lock().await;
                guard.health_check().await.is_ok()
            };
            if qmp_ok {
                if !boot_announced {
                    boot_announced = true;
                    let mut ev5_done = StartupEvent::new(
                        StartupStage::BootingGuest,
                        StartupEventStatus::Completed,
                    );
                    ev5_done.elapsed_ms = Some(s5.elapsed().as_millis() as u64);
                    observer(ev5_done);
                    let mut ev6 = StartupEvent::new(
                        StartupStage::WaitingGuestSsh,
                        StartupEventStatus::Started,
                    );
                    ev6.vm_status = Some("Awaiting Guest SSH");
                    observer(ev6);
                    info!("waiting for authenticated guest SSH readiness");
                }
                match client
                    .exec_guest_command(&probe, Duration::from_secs(5))
                    .await
                {
                    Ok(resp) if resp.exit_code == 0 => {
                        ssh_ready = true;
                        break;
                    }
                    Ok(resp) => {
                        last_err = format!("exit={} stderr={}", resp.exit_code, resp.stderr);
                    }
                    Err(err) => {
                        last_err = err.to_string();
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        if !ssh_ready {
            return Err(fail_stage(
                StartupStage::WaitingGuestSsh,
                format!(
                    "supervised QEMU VM started but authenticated SSH rusted-guest-agent readiness check timed out (last_err: {last_err})"
                ),
            ));
        }

        let time_to_ssh_ms = startup_t0.elapsed().as_millis() as u64;
        info!(
            time_to_ssh_ms = time_to_ssh_ms,
            "QMP + authenticated SSH rusted-guest-agent readiness verified (vm_ready = true)"
        );
        let mut ev6_done =
            StartupEvent::new(StartupStage::WaitingGuestSsh, StartupEventStatus::Completed);
        ev6_done.elapsed_ms = Some(time_to_ssh_ms);
        ev6_done.vm_status = Some("SSH Verified");
        observer(ev6_done);
        Ok(())
    }
}

fn generate_csprng_hex(len_bytes: usize) -> anyhow::Result<String> {
    let mut buf = vec![0_u8; len_bytes];
    let mut file = std::fs::File::open("/dev/urandom")
        .map_err(|err| anyhow::anyhow!("failed opening /dev/urandom for token entropy: {err}"))?;
    file.read_exact(&mut buf)
        .map_err(|err| anyhow::anyhow!("failed reading /dev/urandom for token entropy: {err}"))?;
    let mut out = String::with_capacity(len_bytes * 2);
    for byte in buf {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sys_006_exclusive_database_and_overlay_before_recovery() -> anyhow::Result<()> {
        let root = std::env::temp_dir().join(generate_csprng_hex(16)?);
        std::fs::create_dir(&root)?;
        let mut config = AppConfig::default();
        config.storage.database_path = root.join("one.db");
        config.vm.guest_image_path = root.join("base");
        config.vm.overlay_image_path = root.join("overlay");
        std::fs::write(&config.vm.guest_image_path, b"base")?;
        std::fs::write(&config.vm.overlay_image_path, b"overlay")?;
        let first = InstanceLease::acquire(&config, GuestStartup::Configured)?;
        assert!(InstanceLease::acquire(&config, GuestStartup::Configured).is_err());
        assert!(InstanceLease::acquire(&config, GuestStartup::Skip).is_err());
        config.storage.database_path = root.join("two.db");
        assert!(InstanceLease::acquire(&config, GuestStartup::Configured).is_err());
        let local = InstanceLease::acquire(&config, GuestStartup::Skip)?;
        assert!(InstanceLease::acquire(&config, GuestStartup::Skip).is_err());
        drop(local);
        drop(first);
        drop(InstanceLease::acquire(&config, GuestStartup::Configured)?);
        std::fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn startup_wires_all_nine_subsystem_scaffolds() -> anyhow::Result<()> {
        let runtime = startup(None)?;
        let inventory = runtime.scaffold_inventory();
        assert_eq!(inventory.len(), 9);

        let inf_status = runtime.inference().status();
        assert!(!inf_status.loaded);
        assert_eq!(inf_status.backend, rusted_types::InferenceBackendKind::Cpu);
        Ok(())
    }
}
