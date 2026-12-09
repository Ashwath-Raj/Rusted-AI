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
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tracing::info;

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
        let guest_client: Arc<dyn GuestRuntimeClient> = Arc::new(
            UnavailableGuestRuntimeClient::new(config.vm.network_egress_enabled),
        );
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
        Self::start_with_deps(config, inference, guest_client, storage, false).await
    }

    /// Serves the loopback-only Control Room Axum HTTP/SSE server until shutdown.
    #[cfg(feature = "axum-server")]
    pub async fn serve_control_room(&self) -> anyhow::Result<()> {
        let state = rusted_api::AppState::new(Arc::clone(&self.api_handler));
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
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let pid = std::process::id();
        let session_token = SessionToken::new(format!("rusted-sess-{pid}-{nonce:016x}"))
            .map_err(|err| anyhow::anyhow!("failed creating session token: {err}"))?;
        let csrf_token = CsrfToken::new(format!("rusted-csrf-{pid}-{nonce:016x}"))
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
