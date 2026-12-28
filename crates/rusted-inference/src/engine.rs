//! Runtime-agnostic [`InferenceEngine`] trait, configuration, cancellation/deadline helpers,
//! streaming backpressure primitives, and deterministic mock engine.

use crate::error::InferenceError;
use crate::parser::{ToolCallStreamAccumulator, parse_native_tool_calls};
use rusted_types::{
    CONTRACT_SCHEMA_VERSION, DEFAULT_MAX_DECODED_IMAGE_BYTES, DEFAULT_MAX_IMAGE_DIMENSION,
    DEFAULT_STREAM_CHANNEL_CAPACITY, FinishReason, InferenceBackendKind, InferenceRequest,
    InferenceResponse, InferenceStreamChunk, MAX_INFERENCE_TIMEOUT_SECS, ModelLoadStatus,
    RawToolCallProposal, SamplingProfile, TokenUsage, ToolCallDelta,
};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::{Mutex, mpsc, watch};
use tokio::time::Instant;

/// Bounded grace window for delivering a terminal stream error when the output channel is full.
const TERMINAL_ERROR_DELIVERY_GRACE: Duration = Duration::from_millis(50);

/// Boxed `Send` future alias for object-safe async [`InferenceEngine`] methods.
pub type InferenceFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Lifecycle stage of an inference operation, recorded in timeout and cancellation diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InferenceStage {
    /// Model and projector initialization.
    ModelLoad,
    /// Schema, boundary, and image-size validation.
    RequestValidation,
    /// Image decoding and runtime request construction.
    RequestPreparation,
    /// Submitting the prepared request to the inference runner queue.
    ModelSubmission,
    /// Non-streaming prompt prefill and token generation.
    ModelExecution,
    /// Waiting for the first streaming response event (prompt prefill / TTFT).
    AwaitingFirstToken,
    /// Waiting for subsequent streaming decode chunks after the first token.
    StreamingDecode,
    /// Delivering a streaming chunk across the bounded output channel.
    StreamChannelDelivery,
}

impl InferenceStage {
    /// Stable diagnostic label for logs and error messages.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ModelLoad => "model_load",
            Self::RequestValidation => "request_validation",
            Self::RequestPreparation => "request_preparation",
            Self::ModelSubmission => "model_submission",
            Self::ModelExecution => "model_execution",
            Self::AwaitingFirstToken => "awaiting_first_token",
            Self::StreamingDecode => "streaming_decode",
            Self::StreamChannelDelivery => "stream_channel_delivery",
        }
    }
}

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
    /// Maximum allowed compressed image attachment size in bytes.
    pub max_image_bytes: usize,
    /// Maximum allowed decoded image width or height in pixels.
    pub max_image_dimension: u32,
    /// Maximum allowed decoded image pixel buffer allocation in bytes.
    pub max_decoded_image_bytes: u64,
    /// Bounded streaming output channel capacity (`>= 1`).
    pub stream_channel_capacity: usize,
    /// Default absolute deadline in seconds for load, infer, and stream calls (`NFR-007`).
    pub default_timeout_secs: u64,
    /// Default sampling profile for requests.
    pub default_sampling: SamplingProfile,
    /// Maximum concurrent sequences allocated in the KV/activation cache (`>= 1`).
    pub max_num_seqs: usize,
    /// Optional explicit CUDA transformer layer count (when `None`, uses automatic device mapping).
    pub gpu_layers: Option<usize>,
}

impl InferenceEngineConfig {
    /// Creates an [`InferenceEngineConfig`] with standard resource limits for the given paths.
    #[must_use]
    pub fn with_defaults(
        model_path: PathBuf,
        mmproj_path: PathBuf,
        tokenizer_dir: PathBuf,
        backend: InferenceBackendKind,
    ) -> Self {
        Self {
            model_path,
            mmproj_path,
            tokenizer_dir,
            backend,
            context_length: 8192,
            max_image_bytes: 16 * 1024 * 1024,
            max_image_dimension: DEFAULT_MAX_IMAGE_DIMENSION,
            max_decoded_image_bytes: DEFAULT_MAX_DECODED_IMAGE_BYTES,
            stream_channel_capacity: DEFAULT_STREAM_CHANNEL_CAPACITY,
            default_timeout_secs: 60,
            default_sampling: SamplingProfile::default(),
            max_num_seqs: 1,
            gpu_layers: None,
        }
    }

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
        if self.max_image_dimension == 0 {
            return Err(InferenceError::InvalidConfig {
                message: "max_image_dimension must be greater than zero".to_string(),
            });
        }
        if self.max_decoded_image_bytes < 4096 {
            return Err(InferenceError::InvalidConfig {
                message: "max_decoded_image_bytes must be at least 4096 bytes".to_string(),
            });
        }
        if self.stream_channel_capacity == 0 {
            return Err(InferenceError::InvalidConfig {
                message: "stream_channel_capacity must be at least 1".to_string(),
            });
        }
        if self.default_timeout_secs == 0 || self.default_timeout_secs > MAX_INFERENCE_TIMEOUT_SECS
        {
            return Err(InferenceError::InvalidConfig {
                message: format!(
                    "default_timeout_secs {} must be within 1..={MAX_INFERENCE_TIMEOUT_SECS}",
                    self.default_timeout_secs
                ),
            });
        }
        if self.backend == InferenceBackendKind::Cuda && !cfg!(feature = "cuda") {
            return Err(InferenceError::BackendUnavailable {
                message: "CUDA backend requested, but `rusted-inference` was built without the `cuda` feature".to_string(),
            });
        }
        if self.max_num_seqs == 0 || self.max_num_seqs > 32 {
            return Err(InferenceError::InvalidConfig {
                message: "max_num_seqs must be within 1..=32".to_string(),
            });
        }
        if self.gpu_layers.is_some_and(|n| n > 256) {
            return Err(InferenceError::InvalidConfig {
                message: "gpu_layers must be <= 256".to_string(),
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

/// Computes a single monotonic request deadline using overflow-checked arithmetic.
pub(crate) fn resolve_request_deadline(
    started_at: Instant,
    request_timeout_secs: Option<u64>,
    default_timeout_secs: u64,
) -> Result<(u64, Instant), InferenceError> {
    let timeout_secs = match request_timeout_secs {
        Some(0) => {
            return Err(InferenceError::InvalidRequest {
                message: "inference request timeout_secs must be greater than zero".to_string(),
            });
        }
        Some(secs) if secs > MAX_INFERENCE_TIMEOUT_SECS => {
            return Err(InferenceError::InvalidRequest {
                message: format!(
                    "inference request timeout_secs {secs} exceeds maximum allowed {MAX_INFERENCE_TIMEOUT_SECS}s"
                ),
            });
        }
        Some(secs) => secs,
        None => default_timeout_secs,
    };

    if timeout_secs == 0 || timeout_secs > MAX_INFERENCE_TIMEOUT_SECS {
        return Err(InferenceError::InvalidConfig {
            message: format!(
                "effective timeout_secs {timeout_secs} must be within 1..={MAX_INFERENCE_TIMEOUT_SECS}"
            ),
        });
    }

    let deadline = started_at
        .checked_add(Duration::from_secs(timeout_secs))
        .ok_or_else(|| InferenceError::InvalidRequest {
            message: format!("inference timeout_secs {timeout_secs} overflowed monotonic clock"),
        })?;

    Ok((timeout_secs, deadline))
}

/// Returns `Err(InferenceError::Timeout)` if the monotonic `deadline` has already elapsed.
pub(crate) fn ensure_before_deadline(
    deadline: Instant,
    timeout_secs: u64,
    stage: InferenceStage,
) -> Result<(), InferenceError> {
    if Instant::now() >= deadline {
        return Err(InferenceError::Timeout {
            message: format!(
                "inference exceeded deadline of {timeout_secs}s at stage={}",
                stage.as_str()
            ),
        });
    }
    Ok(())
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

/// Runs `fut` bounded by an absolute `deadline` and explicit `cancel` receiver, annotating errors with `stage`.
pub(crate) async fn execute_stage_with_deadline_and_cancel<F, T>(
    fut: F,
    deadline: Instant,
    timeout_secs: u64,
    stage: InferenceStage,
    cancel: &mut watch::Receiver<bool>,
) -> Result<T, InferenceError>
where
    F: Future<Output = Result<T, InferenceError>>,
{
    if *cancel.borrow() {
        return Err(InferenceError::Cancelled {
            message: format!("inference cancelled prior to stage={}", stage.as_str()),
        });
    }
    ensure_before_deadline(deadline, timeout_secs, stage)?;

    tokio::select! {
        biased;
        () = wait_for_cancel(cancel) => {
            Err(InferenceError::Cancelled {
                message: format!("inference cancelled during stage={}", stage.as_str()),
            })
        }
        timed = tokio::time::timeout_at(deadline, fut) => {
            timed.map_err(|_| InferenceError::Timeout {
                message: format!(
                    "inference exceeded deadline of {timeout_secs}s during stage={}",
                    stage.as_str()
                ),
            })?
        }
    }
}

/// Runs `fut` bounded by an absolute `deadline` and explicit `cancel` receiver.
#[cfg(test)]
pub(crate) async fn execute_with_deadline_and_cancel<F, T>(
    fut: F,
    deadline: Instant,
    timeout_secs: u64,
    cancel: &mut watch::Receiver<bool>,
) -> Result<T, InferenceError>
where
    F: Future<Output = Result<T, InferenceError>>,
{
    execute_stage_with_deadline_and_cancel(
        fut,
        deadline,
        timeout_secs,
        InferenceStage::ModelExecution,
        cancel,
    )
    .await
}

/// Outcome of attempting to deliver an [`InferenceStreamChunk`] over a bounded output channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StreamSendOutcome {
    /// Chunk was delivered to the consumer channel.
    Sent,
    /// Consumer dropped its `Receiver`; producer should stop cleanly.
    ReceiverDropped,
    /// Explicit cancellation arrived while waiting for channel capacity.
    Cancelled,
    /// Absolute request deadline expired while waiting for channel capacity.
    TimedOut,
}

/// Delivers `chunk` to `tx` while respecting both `deadline` and `cancel` under backpressure.
pub(crate) async fn send_stream_chunk_bounded(
    tx: &mpsc::Sender<Result<InferenceStreamChunk, InferenceError>>,
    chunk: InferenceStreamChunk,
    deadline: Instant,
    cancel: &mut watch::Receiver<bool>,
) -> StreamSendOutcome {
    if tx.is_closed() {
        return StreamSendOutcome::ReceiverDropped;
    }
    if *cancel.borrow() {
        return StreamSendOutcome::Cancelled;
    }
    if Instant::now() >= deadline {
        return StreamSendOutcome::TimedOut;
    }

    tokio::select! {
        biased;
        () = wait_for_cancel(cancel) => StreamSendOutcome::Cancelled,
        timed = tokio::time::timeout_at(deadline, tx.send(Ok(chunk))) => {
            match timed {
                Ok(Ok(())) => StreamSendOutcome::Sent,
                Ok(Err(_)) => StreamSendOutcome::ReceiverDropped,
                Err(_) => StreamSendOutcome::TimedOut,
            }
        }
    }
}

/// Attempts to deliver a terminal [`InferenceError`] to `tx` without blocking indefinitely
/// when the consumer is stalled.
pub(crate) async fn deliver_terminal_stream_error(
    tx: &mpsc::Sender<Result<InferenceStreamChunk, InferenceError>>,
    err: InferenceError,
) {
    if tx.is_closed() {
        return;
    }
    match tx.try_send(Err(err)) {
        Ok(()) | Err(mpsc::error::TrySendError::Closed(_)) => {}
        Err(mpsc::error::TrySendError::Full(item)) => {
            let _ = tokio::time::timeout(TERMINAL_ERROR_DELIVERY_GRACE, tx.send(item)).await;
        }
    }
}

/// Abstract local inference engine boundary consumed by `rusted-agent`.
///
/// Implementations must not expose `mistral.rs`-specific types across this trait.
pub trait InferenceEngine: Send + Sync {
    /// Count a tool-free, non-thinking system/user exchange with the loaded
    /// chat template. This includes the reply prefix and excludes image tokens.
    /// An engine without a tokenizer can decline to report a measurement.
    fn chat_text_tokens(
        &self,
        _system: String,
        _user: String,
    ) -> InferenceFuture<'_, Result<Option<usize>, InferenceError>> {
        Box::pin(async { Ok(None) })
    }

    /// Release a cached model only if no load or request owns it and the
    /// minimum time since last use has elapsed. Zero is a manual request.
    /// May perform device cleanup on the calling thread. Use a blocking worker.
    /// Engines without a releasable cache leave their state untouched.
    fn try_release(&self, _idle_for: Duration) -> bool {
        false
    }

    /// Loads the configured local model and vision projector into memory (single-flight & idempotent).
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

/// Scripted streaming event for [`MockInferenceEngine`] deterministic testing.
#[derive(Debug, Clone)]
pub struct MockStreamStep {
    /// Text delta emitted for this chunk.
    pub delta: String,
    /// Native tool-call deltas emitted for this chunk.
    pub tool_call_deltas: Vec<ToolCallDelta>,
    /// Optional finish reason marking this step as final.
    pub finish_reason: Option<FinishReason>,
}

/// Deterministic in-memory mock engine for offline unit and smoke testing.
#[derive(Debug)]
pub struct MockInferenceEngine {
    config: InferenceEngineConfig,
    loaded: AtomicBool,
    load_guard: Mutex<()>,
    load_attempts: AtomicUsize,
    remaining_load_failures: AtomicUsize,
    canned_response: String,
    canned_tool_calls: Vec<RawToolCallProposal>,
    scripted_stream: Option<Vec<MockStreamStep>>,
    simulated_load_delay: Option<Duration>,
    simulated_prep_delay: Option<Duration>,
    simulated_delay: Option<Duration>,
    simulated_chunk_delay: Option<Duration>,
}

impl MockInferenceEngine {
    /// Creates a new [`MockInferenceEngine`] returning `canned_response`.
    #[must_use]
    pub fn new(config: InferenceEngineConfig, canned_response: impl Into<String>) -> Self {
        Self {
            config,
            loaded: AtomicBool::new(false),
            load_guard: Mutex::new(()),
            load_attempts: AtomicUsize::new(0),
            remaining_load_failures: AtomicUsize::new(0),
            canned_response: canned_response.into(),
            canned_tool_calls: Vec::new(),
            scripted_stream: None,
            simulated_load_delay: None,
            simulated_prep_delay: None,
            simulated_delay: None,
            simulated_chunk_delay: None,
        }
    }

    /// Configures an artificial execution delay for deterministic timeout/cancellation tests.
    #[must_use]
    pub const fn with_simulated_delay(mut self, delay: Duration) -> Self {
        self.simulated_delay = Some(delay);
        self
    }

    /// Configures an artificial request-preparation delay (before execution/streaming).
    #[must_use]
    pub const fn with_simulated_prep_delay(mut self, delay: Duration) -> Self {
        self.simulated_prep_delay = Some(delay);
        self
    }

    /// Configures an artificial per-chunk generation delay during streaming.
    #[must_use]
    pub const fn with_simulated_chunk_delay(mut self, delay: Duration) -> Self {
        self.simulated_chunk_delay = Some(delay);
        self
    }

    /// Configures an artificial model-load delay.
    #[must_use]
    pub const fn with_simulated_load_delay(mut self, delay: Duration) -> Self {
        self.simulated_load_delay = Some(delay);
        self
    }

    /// Causes the first `failures` initialization attempts to fail with `ModelLoadFailed`.
    #[must_use]
    pub fn with_transient_load_failures(self, failures: usize) -> Self {
        self.remaining_load_failures
            .store(failures, Ordering::SeqCst);
        self
    }

    /// Configures native [`RawToolCallProposal`]s returned by non-streaming `infer`.
    #[must_use]
    pub fn with_canned_tool_calls(mut self, calls: Vec<RawToolCallProposal>) -> Self {
        self.canned_tool_calls = calls;
        self
    }

    /// Configures a multi-step scripted stream for backpressure and tool-delta testing.
    #[must_use]
    pub fn with_scripted_stream(mut self, steps: Vec<MockStreamStep>) -> Self {
        self.scripted_stream = Some(steps);
        self
    }

    /// Returns how many times model initialization was actually attempted.
    #[must_use]
    pub fn load_attempts(&self) -> usize {
        self.load_attempts.load(Ordering::SeqCst)
    }
}

impl InferenceEngine for MockInferenceEngine {
    fn try_release(&self, idle_for: Duration) -> bool {
        let Ok(_guard) = self.load_guard.try_lock() else {
            return false;
        };
        idle_for.is_zero() && self.loaded.swap(false, Ordering::AcqRel)
    }

    fn load(&self) -> InferenceFuture<'_, Result<ModelLoadStatus, InferenceError>> {
        Box::pin(async move {
            let started_at = Instant::now();
            self.config.validate()?;
            let (timeout_secs, deadline) =
                resolve_request_deadline(started_at, None, self.config.default_timeout_secs)?;

            if self.loaded.load(Ordering::Acquire) {
                return Ok(self.status());
            }

            let _guard = tokio::time::timeout_at(deadline, self.load_guard.lock())
                .await
                .map_err(|_| InferenceError::Timeout {
                    message: format!(
                        "model load exceeded deadline of {timeout_secs}s while awaiting initialization guard"
                    ),
                })?;

            if self.loaded.load(Ordering::Acquire) {
                return Ok(self.status());
            }

            self.load_attempts.fetch_add(1, Ordering::SeqCst);

            if let Some(delay) = self.simulated_load_delay {
                tokio::time::timeout_at(deadline, tokio::time::sleep(delay))
                    .await
                    .map_err(|_| InferenceError::Timeout {
                        message: format!("model load exceeded deadline of {timeout_secs}s"),
                    })?;
            }

            let prev_failures =
                self.remaining_load_failures
                    .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                        (n > 0).then(|| n - 1)
                    });
            if prev_failures.is_ok() {
                return Err(InferenceError::ModelLoadFailed {
                    message: "simulated model initialization failure".to_string(),
                });
            }

            self.loaded.store(true, Ordering::Release);
            Ok(self.status())
        })
    }

    fn status(&self) -> ModelLoadStatus {
        let is_loaded = self.loaded.load(Ordering::Acquire);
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
            let started_at = Instant::now();
            if *cancel.borrow() {
                return Err(InferenceError::Cancelled {
                    message: "inference cancelled prior to execution".to_string(),
                });
            }
            let (timeout_secs, deadline) = resolve_request_deadline(
                started_at,
                request.timeout_secs,
                self.config.default_timeout_secs,
            )?;
            if !self.loaded.load(Ordering::Acquire) {
                return Err(InferenceError::ModelNotLoaded);
            }
            request.validate(self.config.max_image_bytes)?;
            ensure_before_deadline(deadline, timeout_secs, InferenceStage::RequestValidation)?;

            if let Some(prep_delay) = self.simulated_prep_delay {
                execute_stage_with_deadline_and_cancel(
                    async move {
                        tokio::time::sleep(prep_delay).await;
                        Ok(())
                    },
                    deadline,
                    timeout_secs,
                    InferenceStage::RequestPreparation,
                    &mut cancel,
                )
                .await?;
            }

            let delay = self.simulated_delay;
            let has_images = request.messages.iter().any(|m| !m.images.is_empty());
            let canned = self.canned_response.clone();
            let raw_tool_calls = self.canned_tool_calls.clone();
            let allowed_names: Vec<String> = request
                .effective_allowed_tool_names()
                .into_iter()
                .map(ToString::to_string)
                .collect();
            let profile_id = request.sampling.profile_id.clone();

            execute_stage_with_deadline_and_cancel(
                async move {
                    if let Some(d) = delay {
                        tokio::time::sleep(d).await;
                    }
                    let allowed_refs: Vec<&str> =
                        allowed_names.iter().map(String::as_str).collect();
                    let tool_proposals = if raw_tool_calls.is_empty() {
                        Vec::new()
                    } else {
                        parse_native_tool_calls(&raw_tool_calls, &allowed_refs)?
                    };

                    let content = if has_images {
                        format!("{canned} [vision_ok]")
                    } else {
                        canned
                    };
                    let finish_reason = if tool_proposals.is_empty() {
                        FinishReason::Stop
                    } else {
                        FinishReason::ToolCalls
                    };
                    Ok(InferenceResponse {
                        schema_version: CONTRACT_SCHEMA_VERSION,
                        profile_id,
                        content,
                        finish_reason,
                        usage: Some(TokenUsage {
                            prompt_tokens: 16,
                            completion_tokens: 4,
                            total_tokens: 20,
                        }),
                        latency_ms: 1,
                        raw_tool_calls,
                        tool_proposals,
                    })
                },
                deadline,
                timeout_secs,
                InferenceStage::ModelExecution,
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
            let (tx, rx) = watch::channel(false);
            let res = self.infer_stream_cancellable(request, rx).await;
            drop(tx);
            res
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
            let started_at = Instant::now();
            if *cancel.borrow() {
                return Err(InferenceError::Cancelled {
                    message: "streaming inference cancelled prior to execution".to_string(),
                });
            }
            let (timeout_secs, deadline) = resolve_request_deadline(
                started_at,
                request.timeout_secs,
                self.config.default_timeout_secs,
            )?;
            if !self.loaded.load(Ordering::Acquire) {
                return Err(InferenceError::ModelNotLoaded);
            }
            request.validate(self.config.max_image_bytes)?;
            ensure_before_deadline(deadline, timeout_secs, InferenceStage::RequestValidation)?;

            if let Some(prep_delay) = self.simulated_prep_delay {
                execute_stage_with_deadline_and_cancel(
                    async move {
                        tokio::time::sleep(prep_delay).await;
                        Ok(())
                    },
                    deadline,
                    timeout_secs,
                    InferenceStage::RequestPreparation,
                    &mut cancel,
                )
                .await?;
            }

            let delay = self.simulated_delay;
            let chunk_delay = self.simulated_chunk_delay;
            let steps = self.scripted_stream.clone().unwrap_or_else(|| {
                vec![MockStreamStep {
                    delta: self.canned_response.clone(),
                    tool_call_deltas: Vec::new(),
                    finish_reason: Some(FinishReason::Stop),
                }]
            });
            let allowed_names: Vec<String> = request
                .effective_allowed_tool_names()
                .into_iter()
                .map(ToString::to_string)
                .collect();
            let (tx, rx) = mpsc::channel(self.config.stream_channel_capacity);

            tokio::spawn(async move {
                if let Some(initial_delay) = delay
                    && let Err(err) = execute_stage_with_deadline_and_cancel(
                        async move {
                            tokio::time::sleep(initial_delay).await;
                            Ok(())
                        },
                        deadline,
                        timeout_secs,
                        InferenceStage::AwaitingFirstToken,
                        &mut cancel,
                    )
                    .await
                {
                    deliver_terminal_stream_error(&tx, err).await;
                    return;
                }

                let allowed_refs: Vec<&str> = allowed_names.iter().map(String::as_str).collect();
                let mut tool_acc = ToolCallStreamAccumulator::new();
                let mut sent_final = false;

                for (idx, step) in steps.into_iter().enumerate() {
                    if tx.is_closed() {
                        return;
                    }
                    if idx > 0
                        && let Some(per_chunk_delay) = chunk_delay
                        && let Err(err) = execute_stage_with_deadline_and_cancel(
                            async move {
                                tokio::time::sleep(per_chunk_delay).await;
                                Ok(())
                            },
                            deadline,
                            timeout_secs,
                            InferenceStage::StreamingDecode,
                            &mut cancel,
                        )
                        .await
                    {
                        deliver_terminal_stream_error(&tx, err).await;
                        return;
                    }

                    for tc_delta in &step.tool_call_deltas {
                        if let Err(err) = tool_acc.push_delta(tc_delta) {
                            deliver_terminal_stream_error(&tx, err).await;
                            return;
                        }
                    }

                    let is_final = step.finish_reason.is_some();
                    let (completed_tool_calls, tool_proposals) = if is_final && tool_acc.has_calls()
                    {
                        let acc = std::mem::take(&mut tool_acc);
                        match acc.finalize_and_validate(&allowed_refs) {
                            Ok(pair) => pair,
                            Err(err) => {
                                deliver_terminal_stream_error(&tx, err).await;
                                return;
                            }
                        }
                    } else {
                        (Vec::new(), Vec::new())
                    };

                    if is_final {
                        sent_final = true;
                    }

                    let chunk = InferenceStreamChunk {
                        schema_version: CONTRACT_SCHEMA_VERSION,
                        delta: step.delta,
                        tool_call_deltas: step.tool_call_deltas,
                        completed_tool_calls,
                        tool_proposals,
                        usage: is_final.then_some(TokenUsage {
                            prompt_tokens: 16,
                            completion_tokens: 4,
                            total_tokens: 20,
                        }),
                        finish_reason: step.finish_reason,
                        is_final,
                    };

                    match send_stream_chunk_bounded(&tx, chunk, deadline, &mut cancel).await {
                        StreamSendOutcome::Sent => {
                            if is_final {
                                return;
                            }
                        }
                        StreamSendOutcome::ReceiverDropped => return,
                        StreamSendOutcome::Cancelled => {
                            deliver_terminal_stream_error(
                                &tx,
                                InferenceError::Cancelled {
                                    message: format!(
                                        "streaming inference cancelled during stage={}",
                                        InferenceStage::StreamChannelDelivery.as_str()
                                    ),
                                },
                            )
                            .await;
                            return;
                        }
                        StreamSendOutcome::TimedOut => {
                            deliver_terminal_stream_error(
                                &tx,
                                InferenceError::Timeout {
                                    message: format!(
                                        "streaming inference exceeded deadline of {timeout_secs}s during stage={}",
                                        InferenceStage::StreamChannelDelivery.as_str()
                                    ),
                                },
                            )
                            .await;
                            return;
                        }
                    }
                }

                if !sent_final && tool_acc.has_calls() {
                    deliver_terminal_stream_error(
                        &tx,
                        InferenceError::MalformedModelOutput {
                            message:
                                "incomplete streaming tool-call response ended without finish_reason"
                                    .to_string(),
                        },
                    )
                    .await;
                }
            });

            Ok(rx)
        })
    }
}
