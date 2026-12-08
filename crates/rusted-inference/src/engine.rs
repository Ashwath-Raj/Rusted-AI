//! Runtime-agnostic [`InferenceEngine`] trait, configuration, cancellation/deadline helpers,
//! and deterministic mock engine.

use crate::error::InferenceError;
use rusted_types::{
    CONTRACT_SCHEMA_VERSION, FinishReason, InferenceBackendKind, InferenceRequest,
    InferenceResponse, InferenceStreamChunk, ModelLoadStatus, SamplingProfile, TokenUsage,
};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

/// Boxed `Send` future alias for object-safe async [`InferenceEngine`] methods.
pub type InferenceFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Validated runtime configuration for `rusted-inference`.
#[derive(Debug, Clone, PartialEq)]
pub struct InferenceEngineConfig {
    /// Local path to the Gemma 4 Q4_K_M GGUF model file.
    pub model_path: PathBuf,
    /// Local path to the matching BF16 vision projector file.
    pub mmproj_path: PathBuf,
    /// Local directory containing `config.json` and `tokenizer.json` required by multimodal GGUF.
    pub tokenizer_dir: PathBuf,
    /// Selected execution backend (`Cpu` or `Cuda`).
    pub backend: InferenceBackendKind,
    /// Maximum model context window in tokens.
    pub context_length: u32,
    /// Maximum allowed image attachment size in bytes.
    pub max_image_bytes: usize,
    /// Default absolute deadline in seconds for load, infer, and stream calls (`NFR-007`).
    pub default_timeout_secs: u64,
    /// Default sampling profile for requests.
    pub default_sampling: SamplingProfile,
}

impl InferenceEngineConfig {
    /// Validates paths, directory co-location, backend availability, and numeric bounds.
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
        if self.tokenizer_dir.as_os_str().is_empty() {
            return Err(InferenceError::InvalidConfig {
                message: "tokenizer_dir must not be empty (required for Gemma 4 config.json and tokenizer.json)".to_string(),
            });
        }
        if normalized_parent(&self.model_path) != normalized_parent(&self.mmproj_path) {
            return Err(InferenceError::InvalidConfig {
                message: format!(
                    "model_path ('{}') and mmproj_path ('{}') must reside in the same directory for GgufModelBuilder",
                    self.model_path.display(),
                    self.mmproj_path.display()
                ),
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
        if self.default_timeout_secs == 0 {
            return Err(InferenceError::InvalidConfig {
                message: "default_timeout_secs must be greater than zero".to_string(),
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

fn normalized_parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

/// Waits until `cancel` receives `true`.
///
/// Explicit semantics:
/// - If the current value is `true`, returns immediately.
/// - Receiving `false` does **not** trigger cancellation; the loop continues waiting.
/// - Channel closure (`Err` from `changed()`) while `false` does **not** trigger cancellation;
///   it awaits `std::future::pending()` so normal execution or deadline enforcement proceeds.
pub(crate) async fn wait_for_cancel(cancel: &mut watch::Receiver<bool>) {
    loop {
        if *cancel.borrow_and_update() {
            return;
        }
        if cancel.changed().await.is_err() {
            std::future::pending::<()>().await;
            return;
        }
    }
}

/// Runs `fut` bounded by an absolute `deadline` and explicit `cancel` receiver.
pub(crate) async fn execute_with_deadline_and_cancel<F, T>(
    fut: F,
    deadline: Instant,
    timeout_secs: u64,
    cancel: &mut watch::Receiver<bool>,
) -> Result<T, InferenceError>
where
    F: Future<Output = Result<T, InferenceError>>,
{
    if *cancel.borrow() {
        return Err(InferenceError::Cancelled {
            message: "inference cancelled prior to execution".to_string(),
        });
    }

    tokio::select! {
        () = wait_for_cancel(cancel) => {
            Err(InferenceError::Cancelled {
                message: "inference cancelled while awaiting model response".to_string(),
            })
        }
        timed = tokio::time::timeout_at(deadline, fut) => {
            timed.map_err(|_| InferenceError::Timeout {
                message: format!("inference exceeded deadline of {timeout_secs}s"),
            })?
        }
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

    /// Runs a single text or multimodal inference request with the configured deadline.
    fn infer(
        &self,
        request: InferenceRequest,
    ) -> InferenceFuture<'_, Result<InferenceResponse, InferenceError>>;

    /// Runs a single text or multimodal inference request with explicit cancellation propagation.
    fn infer_cancellable(
        &self,
        request: InferenceRequest,
        cancel: watch::Receiver<bool>,
    ) -> InferenceFuture<'_, Result<InferenceResponse, InferenceError>>;

    /// Runs a streaming text or multimodal inference request over a bounded channel.
    fn infer_stream(
        &self,
        request: InferenceRequest,
    ) -> InferenceFuture<
        '_,
        Result<mpsc::Receiver<Result<InferenceStreamChunk, InferenceError>>, InferenceError>,
    >;

    /// Runs a streaming text or multimodal inference request with explicit cancellation
    /// and an absolute overall request deadline.
    fn infer_stream_cancellable(
        &self,
        request: InferenceRequest,
        cancel: watch::Receiver<bool>,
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
    simulated_delay: Option<Duration>,
}

impl MockInferenceEngine {
    /// Creates a new [`MockInferenceEngine`] returning `canned_response`.
    #[must_use]
    pub fn new(config: InferenceEngineConfig, canned_response: impl Into<String>) -> Self {
        Self {
            config,
            loaded: AtomicBool::new(false),
            canned_response: canned_response.into(),
            simulated_delay: None,
        }
    }

    /// Configures an artificial per-operation delay for deterministic timeout/cancellation tests.
    #[must_use]
    pub const fn with_simulated_delay(mut self, delay: Duration) -> Self {
        self.simulated_delay = Some(delay);
        self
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
            let (tx, rx) = watch::channel(false);
            let res = self.infer_cancellable(request, rx).await;
            drop(tx);
            res
        })
    }

    fn infer_cancellable(
        &self,
        request: InferenceRequest,
        mut cancel: watch::Receiver<bool>,
    ) -> InferenceFuture<'_, Result<InferenceResponse, InferenceError>> {
        Box::pin(async move {
            if !self.loaded.load(Ordering::SeqCst) {
                return Err(InferenceError::ModelNotLoaded);
            }
            request.validate(self.config.max_image_bytes)?;
            let timeout_secs = request
                .timeout_secs
                .unwrap_or(self.config.default_timeout_secs);
            let deadline = Instant::now() + Duration::from_secs(timeout_secs);
            let delay = self.simulated_delay;
            let has_images = request.messages.iter().any(|m| !m.images.is_empty());
            let canned = self.canned_response.clone();

            execute_with_deadline_and_cancel(
                async move {
                    if let Some(d) = delay {
                        tokio::time::sleep(d).await;
                    }
                    let content = if has_images {
                        format!("{canned} [vision_ok]")
                    } else {
                        canned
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
                        raw_tool_calls: Vec::new(),
                    })
                },
                deadline,
                timeout_secs,
                &mut cancel,
            )
            .await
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
            let (_tx, rx) = watch::channel(false);
            self.infer_stream_cancellable(request, rx).await
        })
    }

    fn infer_stream_cancellable(
        &self,
        request: InferenceRequest,
        mut cancel: watch::Receiver<bool>,
    ) -> InferenceFuture<
        '_,
        Result<mpsc::Receiver<Result<InferenceStreamChunk, InferenceError>>, InferenceError>,
    > {
        Box::pin(async move {
            if *cancel.borrow() {
                return Err(InferenceError::Cancelled {
                    message: "streaming inference cancelled prior to execution".to_string(),
                });
            }
            if !self.loaded.load(Ordering::SeqCst) {
                return Err(InferenceError::ModelNotLoaded);
            }
            request.validate(self.config.max_image_bytes)?;
            let timeout_secs = request
                .timeout_secs
                .unwrap_or(self.config.default_timeout_secs);
            let deadline = Instant::now() + Duration::from_secs(timeout_secs);
            let delay = self.simulated_delay;
            let text = self.canned_response.clone();
            let (tx, rx) = mpsc::channel(8);

            tokio::spawn(async move {
                let res = execute_with_deadline_and_cancel(
                    async move {
                        if let Some(d) = delay {
                            tokio::time::sleep(d).await;
                        }
                        Ok(InferenceStreamChunk {
                            schema_version: CONTRACT_SCHEMA_VERSION,
                            delta: text,
                            finish_reason: Some(FinishReason::Stop),
                            is_final: true,
                        })
                    },
                    deadline,
                    timeout_secs,
                    &mut cancel,
                )
                .await;
                let _ = tx.send(res).await;
            });

            Ok(rx)
        })
    }
}
