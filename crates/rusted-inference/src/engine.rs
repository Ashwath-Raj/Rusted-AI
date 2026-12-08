//! Runtime-agnostic [`InferenceEngine`] trait, configuration, and deterministic mock engine.

use crate::error::InferenceError;
use rusted_types::{
    CONTRACT_SCHEMA_VERSION, FinishReason, InferenceBackendKind, InferenceRequest,
    InferenceResponse, InferenceStreamChunk, ModelLoadStatus, SamplingProfile, TokenUsage,
};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::mpsc;

/// Boxed `Send` future alias for object-safe async [`InferenceEngine`] methods.
pub type InferenceFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Validated runtime configuration for `rusted-inference`.
#[derive(Debug, Clone, PartialEq)]
pub struct InferenceEngineConfig {
    /// Local path to the Gemma 4 Q4_K_M GGUF model file.
    pub model_path: PathBuf,
    /// Local path to the matching BF16 vision projector file.
    pub mmproj_path: PathBuf,
    /// Optional local directory with `config.json`, `tokenizer.json`, and processor files for offline use.
    pub tokenizer_dir: Option<PathBuf>,
    /// Selected execution backend (`Cpu` or `Cuda`).
    pub backend: InferenceBackendKind,
    /// Maximum model context window in tokens.
    pub context_length: u32,
    /// Maximum allowed image attachment size in bytes.
    pub max_image_bytes: usize,
    /// Default sampling profile for requests.
    pub default_sampling: SamplingProfile,
}

impl InferenceEngineConfig {
    /// Validates paths, backend availability, and numeric bounds.
    pub fn validate(&self) -> Result<(), InferenceError> {
        if self.model_path.as_os_str().is_empty() {
            return Err(InferenceError::InvalidConfig {
                message: "model_path must not be empty".to_string(),
            });
        }
        if self.mmproj_path.as_os_str().is_empty() {
            return Err(InferenceError::InvalidConfig {
                message: "mmproj_path must not be empty".to_string(),
            });
        }
        if self.context_length == 0 {
            return Err(InferenceError::InvalidConfig {
                message: "context_length must be greater than zero".to_string(),
            });
        }
        if self.max_image_bytes < 1024 {
            return Err(InferenceError::InvalidConfig {
                message: "max_image_bytes must be at least 1024 bytes".to_string(),
            });
        }
        if self.backend == InferenceBackendKind::Cuda && !cfg!(feature = "cuda") {
            return Err(InferenceError::BackendUnavailable {
                message: "CUDA backend requested, but `rusted-inference` was built without the `cuda` feature".to_string(),
            });
        }
        self.default_sampling.validate()?;
        Ok(())
    }
}

/// Abstract local inference engine boundary consumed by `rusted-agent`.
///
/// Implementations must not expose `mistral.rs`-specific types across this trait.
pub trait InferenceEngine: Send + Sync {
    /// Loads the configured local model and vision projector into memory.
    fn load(&self) -> InferenceFuture<'_, Result<ModelLoadStatus, InferenceError>>;

    /// Returns the current model/projector load status.
    fn status(&self) -> ModelLoadStatus;

    /// Runs a single text or multimodal inference request.
    fn infer(
        &self,
        request: InferenceRequest,
    ) -> InferenceFuture<'_, Result<InferenceResponse, InferenceError>>;

    /// Runs a streaming text or multimodal inference request over a bounded channel.
    fn infer_stream(
        &self,
        request: InferenceRequest,
    ) -> InferenceFuture<
        '_,
        Result<mpsc::Receiver<Result<InferenceStreamChunk, InferenceError>>, InferenceError>,
    >;
}

/// Deterministic in-memory mock engine for offline unit and smoke testing.
#[derive(Debug)]
pub struct MockInferenceEngine {
    config: InferenceEngineConfig,
    loaded: AtomicBool,
    canned_response: String,
}

impl MockInferenceEngine {
    /// Creates a new [`MockInferenceEngine`] returning `canned_response`.
    #[must_use]
    pub fn new(config: InferenceEngineConfig, canned_response: impl Into<String>) -> Self {
        Self {
            config,
            loaded: AtomicBool::new(false),
            canned_response: canned_response.into(),
        }
    }
}

impl InferenceEngine for MockInferenceEngine {
    fn load(&self) -> InferenceFuture<'_, Result<ModelLoadStatus, InferenceError>> {
        Box::pin(async move {
            self.config.validate()?;
            self.loaded.store(true, Ordering::SeqCst);
            Ok(self.status())
        })
    }

    fn status(&self) -> ModelLoadStatus {
        let is_loaded = self.loaded.load(Ordering::SeqCst);
        ModelLoadStatus {
            schema_version: CONTRACT_SCHEMA_VERSION,
            loaded: is_loaded,
            backend: self.config.backend,
            model_path: self.config.model_path.display().to_string(),
            mmproj_path: self.config.mmproj_path.display().to_string(),
            load_time_ms: is_loaded.then_some(1),
        }
    }

    fn infer(
        &self,
        request: InferenceRequest,
    ) -> InferenceFuture<'_, Result<InferenceResponse, InferenceError>> {
        Box::pin(async move {
            if !self.loaded.load(Ordering::SeqCst) {
                return Err(InferenceError::ModelNotLoaded);
            }
            request.validate(self.config.max_image_bytes)?;
            let has_images = request.messages.iter().any(|m| !m.images.is_empty());
            let content = if has_images {
                format!("{} [vision_ok]", self.canned_response)
            } else {
                self.canned_response.clone()
            };
            Ok(InferenceResponse {
                schema_version: CONTRACT_SCHEMA_VERSION,
                profile_id: request.sampling.profile_id,
                content,
                finish_reason: FinishReason::Stop,
                usage: Some(TokenUsage {
                    prompt_tokens: 16,
                    completion_tokens: 4,
                    total_tokens: 20,
                }),
                latency_ms: 1,
            })
        })
    }

    fn infer_stream(
        &self,
        request: InferenceRequest,
    ) -> InferenceFuture<
        '_,
        Result<mpsc::Receiver<Result<InferenceStreamChunk, InferenceError>>, InferenceError>,
    > {
        Box::pin(async move {
            if !self.loaded.load(Ordering::SeqCst) {
                return Err(InferenceError::ModelNotLoaded);
            }
            request.validate(self.config.max_image_bytes)?;
            let (tx, rx) = mpsc::channel(8);
            let text = self.canned_response.clone();
            let _ = tx
                .send(Ok(InferenceStreamChunk {
                    schema_version: CONTRACT_SCHEMA_VERSION,
                    delta: text,
                    finish_reason: Some(FinishReason::Stop),
                    is_final: true,
                }))
                .await;
            Ok(rx)
        })
    }
}
