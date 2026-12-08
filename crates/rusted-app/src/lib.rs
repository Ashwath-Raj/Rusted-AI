//! Application wiring, configuration, tracing initialization, and startup/shutdown
//! boundaries for RUSTED AI.

pub mod config;
pub mod logging;

use crate::config::AppConfig;
use rusted_inference::{InferenceEngine, InferenceEngineConfig, MistralRsEngine};
use rusted_types::ScaffoldDescriptor;
use std::path::Path;
use std::sync::Arc;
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
