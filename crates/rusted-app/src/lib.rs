//! Application wiring, configuration, tracing initialization, and startup/shutdown
//! boundaries for RUSTED AI.

pub mod benchmark;
pub mod config;
pub mod logging;
pub mod orchestrator;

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

/// Full asynchronous application runtime owning the Control Room API handler,
/// composed task service, persistence bundle, and bounded task execution loop.
pub struct ApplicationRuntime {
    config: AppConfig,
    inference: Arc<dyn InferenceEngine>,
    service: Arc<ComposedTaskService>,
    api_handler: Arc<ControlRoomApiHandler>,
}

impl ApplicationRuntime {
    /// Loads configuration, initializes `tracing`, connects & migrates SQLite persistence,
    /// reconciles interrupted tasks, and wires [`ComposedTaskService`] + [`ControlRoomApiHandler`].
    pub async fn start(config_path: Option<&Path>) -> anyhow::Result<Self> {
        let base = startup(config_path)?;
        let config = base.config().clone();
        let inference = base.inference();
        let (guest_client, vm_ready): (Arc<dyn GuestRuntimeClient>, bool) =
            Self::build_guest_client(&config)?;
        #[cfg(feature = "sqlite-sqlx")]
        let storage = {
            if let Some(parent) = config.storage.database_path.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::create_dir_all(&config.storage.artifact_dir)?;
            let mut sqlite_cfg = rusted_storage::SqliteStorageConfig::new(
                &config.storage.database_path,
                &config.storage.artifact_dir,
            );
            sqlite_cfg.max_connections = config.storage.max_connections;
            let store = rusted_storage::SqliteTaskStore::connect(sqlite_cfg)
                .await
                .map_err(|err| anyhow::anyhow!("failed to initialize SQLite storage: {err}"))?;
            StorageBundle::from_store(Arc::new(store))
        };
        #[cfg(not(feature = "sqlite-sqlx"))]
        let storage = StorageBundle::in_memory();
        Self::start_with_deps(config, inference, guest_client, storage, vm_ready).await
    }

    fn build_guest_client(
        config: &AppConfig,
    ) -> anyhow::Result<(Arc<dyn GuestRuntimeClient>, bool)> {
        let ssh_key = config.vm.runtime_dir.join("id_ed25519");
        let known_hosts = config.vm.runtime_dir.join("known_hosts");
        if config.vm.guest_image_path.exists() && ssh_key.exists() && known_hosts.exists() {
            let ssh_cfg = rusted_vm::SshManagementConfig {
                ssh_binary: std::path::PathBuf::from("/usr/bin/ssh"),
                management_host: "127.0.0.1".to_string(),
                management_port: 2222,
                guest_user: "rusted".to_string(),
                private_key_path: ssh_key,
                known_hosts_path: known_hosts,
                guest_agent_command: "rusted-guest-agent".to_string(),
                connect_timeout_secs: 10,
            };
            let transport = rusted_vm::SshGuestTransport::new(ssh_cfg)
                .map_err(|err| anyhow::anyhow!("invalid SSH guest transport config: {err}"))?;
            let qmp_path = if config.vm.qmp_socket_path.is_absolute() {
                config.vm.qmp_socket_path.clone()
            } else {
                std::env::current_dir()?.join(&config.vm.qmp_socket_path)
            };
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
                    base_image: config.vm.guest_image_path.clone(),
                    overlay_image: config.vm.overlay_image_path.clone(),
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
                    ..rusted_vm::VmNetworkConfig::default()
                },
                runtime_dir: config.vm.runtime_dir.clone(),
                display: rusted_vm::VmDisplayConfig::default(),
                timeouts: rusted_vm::VmTimeouts {
                    startup_timeout: Duration::from_secs(config.vm.startup_timeout_secs),
                    qmp_command_timeout: Duration::from_secs(10),
                    graceful_shutdown_timeout: Duration::from_secs(config.vm.shutdown_timeout_secs),
                    force_kill_timeout: Duration::from_secs(5),
                },
            };
            let supervisor = Arc::new(tokio::sync::Mutex::new(
                rusted_vm::VmSupervisor::new(vm_cfg)
                    .map_err(|err| anyhow::anyhow!("invalid VM supervisor config: {err}"))?,
            ));
            let client = rusted_vm::QemuGuestRuntimeClient::new(
                supervisor,
                Arc::new(transport),
                config.vm.runtime_dir.join("screendumps"),
            );
            return Ok((Arc::new(client), true));
        }

        warn!(
            guest_image = %config.vm.guest_image_path.display(),
            ssh_key = %ssh_key.display(),
            known_hosts = %known_hosts.display(),
            "QEMU/SSH guest runtime assets not provisioned; starting with UnavailableGuestRuntimeClient (vm_ready = false)"
        );
        Ok((
            Arc::new(UnavailableGuestRuntimeClient::new(
                config.vm.network_egress_enabled,
            )),
            false,
        ))
    }

    /// Serves the loopback-only Control Room Axum HTTP/SSE server until shutdown.
    #[cfg(feature = "axum-server")]
    pub async fn serve_control_room(&self) -> anyhow::Result<()> {
        let state = rusted_api::AppState::new(Arc::clone(&self.api_handler))
            .with_control_room_css(rusted_ui::CONTROL_ROOM_CSS);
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
                guest_client,
                storage,
                vm_ready,
            )
            .map_err(|err| anyhow::anyhow!("failed to initialize ComposedTaskService: {err}"))?,
        );
        let recovered = service
            .recover_non_terminal_tasks()
            .await
            .map_err(|err| anyhow::anyhow!("startup task recovery failed: {err}"))?;

        let bind_addr = SocketAddr::new(config.control_room.bind_addr, config.control_room.port);
        let bind_config = LoopbackBindConfig::new(bind_addr)
            .map_err(|err| anyhow::anyhow!("invalid loopback bind config: {err}"))?;
        let session_hex = generate_csprng_hex(24)?;
        let csrf_hex = generate_csprng_hex(24)?;
        let session_token = SessionToken::new(format!("rusted-sess-{session_hex}"))
            .map_err(|err| anyhow::anyhow!("failed creating session token: {err}"))?;
        let csrf_token = CsrfToken::new(format!("rusted-csrf-{csrf_hex}"))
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

        Ok(Self {
            config,
            inference,
            service,
            api_handler,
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
        self.service
            .shutdown(Duration::from_secs(self.config.vm.shutdown_timeout_secs))
            .await
            .map_err(|err| anyhow::anyhow!("graceful shutdown failed: {err}"))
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
