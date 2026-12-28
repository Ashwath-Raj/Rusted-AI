//! Embedded `mistral.rs` Rust SDK adapter for Gemma 4 text and vision inference.
//!
//! # Runtime Cancellation & Resource-Safety Guarantees
//!
//! At pinned `mistral.rs` `v0.9.5` (`rev = 465191d0b0a7e2432d327b0de06204ab3f94d3a2`):
//! - `Model::send_chat_request` and `Model::stream_chat_request` communicate with the engine
//!   thread over an internal bounded `mpsc::channel(1)`. Dropping the response future or
//!   dropping [`mistralrs::Stream`] drops the response `Receiver`, making
//!   `NormalRequest::response.is_closed() == true`.
//! - Queued requests are discarded before execution at `Engine::add_request` checkpoints when
//!   `response.is_closed()` is observed, and active decode sequences are marked
//!   `StopReason::Canceled` on the next `DefaultScheduler` / `PagedAttentionScheduler` tick.
//! - **Runtime limitation:** `mistral.rs` cannot preemptively interrupt an already-executing
//!   synchronous tensor forward pass (such as a long CPU prompt-prefill step or single decode
//!   step) mid-kernel; backend cleanup occurs at the next prefill/scheduler checkpoint.
//! - **Blocking image preparation limitation:** `tokio::task::spawn_blocking` cannot preempt an
//!   in-flight synchronous single-image decode mid-frame. [`MistralRsEngine`] checks cancellation
//!   and the monotonic request deadline before each image decode, aborts queued blocking handles,
//!   and enforces strict [`image::Limits`] (`max_image_width`, `max_image_height`, `max_alloc`)
//!   so no single image can trigger unbounded CPU or memory consumption.

use crate::engine::{
    InferenceEngine, InferenceEngineConfig, InferenceFuture, InferenceStage, StreamSendOutcome,
    deliver_terminal_stream_error, ensure_before_deadline, execute_stage_with_deadline_and_cancel,
    resolve_request_deadline, send_stream_chunk_bounded, wait_for_cancel,
};
use crate::error::InferenceError;
use crate::parser::{ToolCallStreamAccumulator, parse_native_tool_calls};
use mistralrs::{
    CalledFunction, ChatCompletionResponse, DeviceLayerMapMetadata, DeviceMapMetadata, Function,
    GgufModelBuilder, Model, RequestBuilder, Response, SamplingParams, TextMessageRole, Tool,
    ToolCallResponse, ToolCallType, ToolChoice, ToolType, Usage,
};
use rusted_types::{
    CONTRACT_SCHEMA_VERSION, FinishReason, ImageFormat, ImageInput, InferenceBackendKind,
    InferenceRequest, InferenceResponse, InferenceRole, InferenceStreamChunk, ModelLoadStatus,
    RawToolCallProposal, TokenUsage, ToolCallDelta, ToolChoiceMode, ToolDefinition,
};
use std::collections::HashMap;
use std::io::Cursor;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Instant;
use tokio::sync::{Mutex, mpsc, watch};
use tokio::time::Instant as TokioInstant;
use tracing::{Instrument, debug, error, info, info_span, warn};

#[cfg(test)]
mod benchmark;

/// Decoded image dimension and memory allocation bounds enforced via [`image::Limits`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ImageDecodeLimits {
    pub(crate) max_width: u32,
    pub(crate) max_height: u32,
    pub(crate) max_decoded_bytes: u64,
}

impl From<&InferenceEngineConfig> for ImageDecodeLimits {
    fn from(cfg: &InferenceEngineConfig) -> Self {
        Self {
            max_width: cfg.max_image_dimension,
            max_height: cfg.max_image_dimension,
            max_decoded_bytes: cfg.max_decoded_image_bytes,
        }
    }
}

pub(crate) enum BackendStream<'a> {
    Mistral(std::pin::Pin<Box<dyn futures::Stream<Item = Response> + Send + 'a>>),
    #[cfg(test)]
    Channel(mpsc::Receiver<Response>),
}

impl BackendStream<'_> {
    async fn next(&mut self) -> Option<Response> {
        use futures::StreamExt;
        match self {
            Self::Mistral(stream) => stream.next().await,
            #[cfg(test)]
            Self::Channel(rx) => rx.recv().await,
        }
    }
}

pub(crate) trait BackendModel: Send + Sync {
    fn chat_text_tokens(
        &self,
        _system: String,
        _user: String,
    ) -> InferenceFuture<'_, Result<Option<usize>, InferenceError>> {
        Box::pin(async { Ok(None) })
    }

    // Called with the sole reference by the blocking release worker.
    fn release(self: Arc<Self>) {
        drop(self);
    }

    fn send_chat(
        &self,
        request: RequestBuilder,
    ) -> InferenceFuture<'_, Result<ChatCompletionResponse, InferenceError>>;

    fn stream_chat(
        &self,
        request: RequestBuilder,
    ) -> InferenceFuture<'_, Result<BackendStream<'_>, InferenceError>>;
}

struct RealMistralModel(Model, #[allow(dead_code)] crate::broker::Residency);

impl BackendModel for RealMistralModel {
    fn chat_text_tokens(
        &self,
        system: String,
        user: String,
    ) -> InferenceFuture<'_, Result<Option<usize>, InferenceError>> {
        Box::pin(async move {
            let messages = mistralrs::TextMessages::new()
                .add_message(TextMessageRole::System, system)
                .add_message(TextMessageRole::User, user);
            // Match the normal chat path in the pinned engine's add_request.
            self.0
                .tokenize(
                    either::Either::Left(messages),
                    None,
                    true,
                    true,
                    Some(false),
                )
                .await
                .map(|tokens| Some(tokens.len()))
                .map_err(|_| InferenceError::InvalidRequest {
                    message: "Could not measure the local chat input.".into(),
                })
        })
    }

    #[cfg(feature = "cuda")]
    fn release(self: Arc<Self>) {
        let Ok(Self(model, _residency)) = Arc::try_unwrap(self) else {
            return;
        };
        let device = model.config().map(|config| config.device);
        // The SDK terminates its engine asynchronously. Keep the reservation
        // through teardown and trim only this process's inactive allocations.
        // Establish the context on this blocking worker before any CUDA
        // destructors run. The final synchronization still follows teardown.
        if let Ok(ref cuda @ mistralrs::Device::Cuda(_)) = device
            && let Err(error) = mistralrs::core::MemoryUsage.synchronize_cuda_context(cuda)
        {
            warn!(%error, "could not synchronize CUDA before model shutdown");
        }
        drop(model);
        match device {
            Ok(device @ mistralrs::Device::Cuda(_)) => {
                if let Err(error) = release_cuda_pool(&device) {
                    warn!(%error, "could not trim the CUDA memory pool after unload");
                }
            }
            Ok(_) => {}
            Err(error) => warn!(%error, "could not identify the loaded device for cleanup"),
        }
    }

    fn send_chat(
        &self,
        request: RequestBuilder,
    ) -> InferenceFuture<'_, Result<ChatCompletionResponse, InferenceError>> {
        Box::pin(async move {
            self.0
                .send_chat_request(request)
                .await
                .map_err(|err| InferenceError::InferenceFailed {
                    message: err.to_string(),
                })
        })
    }

    fn stream_chat(
        &self,
        request: RequestBuilder,
    ) -> InferenceFuture<'_, Result<BackendStream<'_>, InferenceError>> {
        Box::pin(async move {
            let stream = self.0.stream_chat_request(request).await.map_err(|err| {
                InferenceError::InferenceFailed {
                    message: err.to_string(),
                }
            })?;
            Ok(BackendStream::Mistral(Box::pin(stream)))
        })
    }
}

pub(crate) trait BackendLoader: Send + Sync {
    fn load<'a>(
        &'a self,
        config: &'a InferenceEngineConfig,
    ) -> InferenceFuture<'a, Result<Arc<dyn BackendModel>, InferenceError>>;
}

#[derive(Default)]
struct GgufMistralLoader {
    // The SDK caches temporary workspaces by device identity and CUDA stream.
    // Keep that identity stable across reloads, without pinning the pipeline.
    #[cfg(feature = "cuda")]
    device: std::sync::OnceLock<mistralrs::Device>,
}

impl BackendLoader for GgufMistralLoader {
    fn load<'a>(
        &'a self,
        config: &'a InferenceEngineConfig,
    ) -> InferenceFuture<'a, Result<Arc<dyn BackendModel>, InferenceError>> {
        Box::pin(async move {
            if !config.model_path.is_file() {
                return Err(InferenceError::AssetNotFound {
                    path: config.model_path.clone(),
                });
            }
            if !config.mmproj_path.is_file() {
                return Err(InferenceError::AssetNotFound {
                    path: config.mmproj_path.clone(),
                });
            }

            let tok_dir = &config.tokenizer_dir;
            if !tok_dir.is_dir() {
                return Err(InferenceError::AssetNotFound {
                    path: tok_dir.clone(),
                });
            }
            let config_json = tok_dir.join("config.json");
            if !config_json.is_file() {
                return Err(InferenceError::AssetNotFound { path: config_json });
            }
            let tokenizer_json = tok_dir.join("tokenizer.json");
            if !tokenizer_json.is_file() {
                return Err(InferenceError::AssetNotFound {
                    path: tokenizer_json,
                });
            }
            let tok_str = tok_dir
                .to_str()
                .ok_or_else(|| InferenceError::InvalidConfig {
                    message: "tokenizer_dir contains non-UTF-8 characters".to_string(),
                })?;

            let (model_dir, model_file) = split_dir_and_file(&config.model_path)?;
            let mmproj_file = file_name_str(&config.mmproj_path)?;

            let resident = crate::broker::admit_baseline(config).await?;
            let mut builder = GgufModelBuilder::new(model_dir, vec![model_file])
                .with_mmproj_files(vec![mmproj_file])
                .with_max_model_len(config.context_length as usize)
                .with_max_num_seqs(config.max_num_seqs)
                .with_prefix_cache_n(None)
                .with_tok_model_id(tok_str)
                .with_logging();

            if config.backend == InferenceBackendKind::Cpu {
                builder = builder.with_force_cpu();
            } else if let Some(layers) = config.gpu_layers {
                builder =
                    builder.with_device_mapping(DeviceMapMetadata::from_num_device_layers(vec![
                        DeviceLayerMapMetadata { ordinal: 0, layers },
                    ]));
            }

            // Bound CUDA activation memory on the 6 GiB RTX 3050.
            if config.backend == InferenceBackendKind::Cuda {
                #[cfg(feature = "cuda")]
                if let Some(device) = self.device.get() {
                    builder = builder.with_device(device.clone());
                }
                let paged_attn = mistralrs::PagedAttentionConfig::new(
                    None,
                    mistralrs::MemoryGoal::Auto,
                    mistralrs::PagedCacheType::Auto,
                )
                .and_then(|paged| {
                    paged.with_execution_limits(mistralrs::core::ExecutionMemoryLimits {
                        max_num_seqs: config.max_num_seqs,
                        max_num_batched_tokens: 512,
                        max_prefill_chunk_tokens: 128,
                    })
                })
                .map_err(|err| InferenceError::ModelLoadFailed {
                    message: format!("invalid CUDA execution memory limits: {err}"),
                })?;

                builder = builder.with_paged_attn(paged_attn);
            }

            let model = builder
                .build()
                .await
                .map_err(|err| InferenceError::ModelLoadFailed {
                    message: err.to_string(),
                })?;

            #[cfg(feature = "cuda")]
            if config.backend == InferenceBackendKind::Cuda && self.device.get().is_none() {
                let device = model
                    .config()
                    .map_err(|err| InferenceError::ModelLoadFailed {
                        message: err.to_string(),
                    })?
                    .device;
                if !matches!(device, mistralrs::Device::Cuda(_)) {
                    return Err(InferenceError::ModelLoadFailed {
                        message: "The CUDA profile did not load on the selected GPU.".into(),
                    });
                }
                let _ = self.device.set(device);
            }
            Ok(Arc::new(RealMistralModel(model, resident)) as Arc<dyn BackendModel>)
        })
    }
}

#[cfg(feature = "cuda")]
fn release_cuda_pool(device: &mistralrs::Device) -> mistralrs::Result<()> {
    use mistralrs::core::MemoryUsage;
    use std::time::Duration;

    // Dropping the runner sends Terminate. Give the engine a bounded window
    // to finish freeing the weights before asking CUDA to return unused pages.
    let start = Instant::now();
    let Some(initial) = MemoryUsage.query_cuda_memory_pool(device)? else {
        return Ok(());
    };
    while start.elapsed() < Duration::from_secs(2) {
        let usage = match MemoryUsage.query_cuda_memory_pool(device) {
            Ok(Some(usage)) => usage,
            Ok(None) => return Ok(()),
            Err(error) => {
                // cudarc can surface a deferred drop error once on the
                // worker while the engine thread is still releasing tensors.
                // Never attempt a trim without a successful synchronization.
                warn!(%error, "CUDA cleanup reported a deferred error");
                break;
            }
        };
        // Shared SDK workspaces can stay resident on the device after
        // the model is gone. They are still in use and cannot be trimmed.
        if usage.used <= 64 * 1024 * 1024 {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    MemoryUsage.synchronize_cuda_context(device)?;
    MemoryUsage.trim_cuda_memory_pool(device, 0)?;
    if let Some(after) = MemoryUsage.query_cuda_memory_pool(device)? {
        info!(
            before_bytes = initial.reserved,
            after_bytes = after.reserved,
            in_use = after.used,
            elapsed_ms = start.elapsed().as_millis(),
            "trimmed CUDA model cache"
        );
    }
    Ok(())
}

struct LoadedModel {
    model: Arc<dyn BackendModel>,
    load_time_ms: u64,
    last_use: Instant,
}

// A streamed request moves this guard into its producer task. Start the
// idle clock when the request ends, including cancellation and errors.
struct ModelUse {
    model: Arc<dyn BackendModel>,
    state: Arc<RwLock<Option<LoadedModel>>>,
}

impl Drop for ModelUse {
    fn drop(&mut self) {
        // The model Arc prevents replacement until this guard is dropped.
        if let Ok(mut state) = self.state.write()
            && let Some(entry) = state.as_mut()
        {
            entry.last_use = Instant::now();
        }
    }
}

/// Embedded `mistral.rs` runtime adapter for the selected Gemma 4 GGUF and BF16 projector.
pub struct MistralRsEngine {
    config: InferenceEngineConfig,
    state: Arc<RwLock<Option<LoadedModel>>>,
    load_guard: Mutex<()>,
    measurement_guard: Arc<Mutex<()>>,
    loader: Arc<dyn BackendLoader>,
}

impl std::fmt::Debug for MistralRsEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MistralRsEngine")
            .field("config", &self.config)
            .field("loaded", &self.is_loaded())
            .finish()
    }
}

impl MistralRsEngine {
    /// Creates a new uninitialized [`MistralRsEngine`] after validating configuration.
    pub fn new(config: InferenceEngineConfig) -> Result<Self, InferenceError> {
        config.validate()?;
        Ok(Self {
            config,
            state: Arc::new(RwLock::new(None)),
            load_guard: Mutex::new(()),
            measurement_guard: Arc::new(Mutex::new(())),
            loader: Arc::new(GgufMistralLoader::default()),
        })
    }

    #[cfg(test)]
    pub(crate) fn with_test_loader(
        config: InferenceEngineConfig,
        loader: Arc<dyn BackendLoader>,
    ) -> Result<Self, InferenceError> {
        config.validate()?;
        Ok(Self {
            config,
            state: Arc::new(RwLock::new(None)),
            load_guard: Mutex::new(()),
            measurement_guard: Arc::new(Mutex::new(())),
            loader,
        })
    }

    fn is_loaded(&self) -> bool {
        self.state
            .read()
            .map(|guard| guard.is_some())
            .unwrap_or(false)
    }

    fn cached_load_status(&self) -> Result<Option<ModelLoadStatus>, InferenceError> {
        let mut guard = self
            .state
            .write()
            .map_err(|_| InferenceError::ModelLoadFailed {
                message: "inference engine state lock poisoned".to_string(),
            })?;
        Ok(guard.as_mut().map(|entry| {
            entry.last_use = Instant::now();
            ModelLoadStatus {
                schema_version: CONTRACT_SCHEMA_VERSION,
                loaded: true,
                backend: self.config.backend,
                model_path: self.config.model_path.display().to_string(),
                mmproj_path: self.config.mmproj_path.display().to_string(),
                load_time_ms: Some(entry.load_time_ms),
            }
        }))
    }

    fn loaded_model(&self) -> Result<ModelUse, InferenceError> {
        let guard = self
            .state
            .read()
            .map_err(|_| InferenceError::ModelLoadFailed {
                message: "inference engine state lock poisoned".to_string(),
            })?;
        let loaded = guard.as_ref().ok_or(InferenceError::ModelNotLoaded)?;
        Ok(ModelUse {
            model: Arc::clone(&loaded.model),
            state: Arc::clone(&self.state),
        })
    }
}

impl InferenceEngine for MistralRsEngine {
    fn chat_text_tokens(
        &self,
        system: String,
        user: String,
    ) -> InferenceFuture<'_, Result<Option<usize>, InferenceError>> {
        Box::pin(async move {
            if system.len().saturating_add(user.len()) > 64 * 1024 {
                return Err(InferenceError::InvalidRequest {
                    message: "The local chat input is too long to measure.".into(),
                });
            }
            // Wait before spawning. Even a series of cancelled requests can
            // leave at most one tokenizer reply outstanding on this engine.
            let guard = self.measurement_guard.clone().lock_owned().await;
            let active = self.loaded_model()?;
            // This SDK expects a live receiver for successful tokenization.
            // If the caller cancels, drain that one bounded reply and keep the
            // model borrowed until it arrives. Never start generation here.
            tokio::spawn(async move {
                let _guard = guard;
                active.model.chat_text_tokens(system, user).await
            })
            .await
            .map_err(|_| InferenceError::InferenceFailed {
                message: "Local token inspection stopped.".into(),
            })?
        })
    }

    fn try_release(&self, idle_for: std::time::Duration) -> bool {
        let Ok(_load) = self.load_guard.try_lock() else {
            return false;
        };
        let Ok(mut state) = self.state.try_write() else {
            return false;
        };
        let Some(entry) = state.as_mut() else {
            return false;
        };
        // All requests, including channel-backed streams, borrow this Arc.
        // Require exclusive access while new borrowers are locked out.
        if entry.last_use.elapsed() < idle_for || Arc::get_mut(&mut entry.model).is_none() {
            return false;
        }
        let Some(resident) = state.take() else {
            return false;
        };
        drop(state);
        // Drop the entire SDK handle and its lease. The next request has
        // to pass the normal digest, memory and device gates again.
        resident.model.release();
        info!("released the idle Gemma model and projector");
        true
    }

    fn load(&self) -> InferenceFuture<'_, Result<ModelLoadStatus, InferenceError>> {
        Box::pin(async move {
            let started_at = TokioInstant::now();
            self.config.validate()?;
            let (timeout_secs, load_deadline) =
                resolve_request_deadline(started_at, None, self.config.default_timeout_secs)?;

            // Fast-path check without holding RwLock across `.await`.
            if let Some(existing) = self.cached_load_status()? {
                return Ok(existing);
            }

            // Single-flight initialization lock bounded by the load deadline.
            let _init_permit = tokio::time::timeout_at(load_deadline, self.load_guard.lock())
                .await
                .map_err(|_| InferenceError::Timeout {
                    message: format!(
                        "model load exceeded deadline of {timeout_secs}s while awaiting initialization lock"
                    ),
                })?;

            // Re-check after acquiring single-flight guard so concurrent callers reuse the loaded model.
            if let Some(existing) = self.cached_load_status()? {
                return Ok(existing);
            }

            let model_display = self.config.model_path.display().to_string();
            let mmproj_display = self.config.mmproj_path.display().to_string();

            let span = info_span!(
                "inference.load",
                backend = ?self.config.backend,
                model_path = %model_display,
                mmproj_path = %mmproj_display,
            );

            async move {
                let start = Instant::now();
                let backend_model =
                    tokio::time::timeout_at(load_deadline, self.loader.load(&self.config))
                        .await
                        .map_err(|_| InferenceError::Timeout {
                            message: format!(
                                "model load exceeded deadline of {timeout_secs}s during stage={}",
                                InferenceStage::ModelLoad.as_str()
                            ),
                        })??;

                let elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);

                {
                    let mut guard =
                        self.state
                            .write()
                            .map_err(|_| InferenceError::ModelLoadFailed {
                                message: "inference engine state lock poisoned".to_string(),
                            })?;
                    *guard = Some(LoadedModel {
                        model: backend_model,
                        load_time_ms: elapsed_ms,
                        last_use: Instant::now(),
                    });
                }

                info!(
                    load_time_ms = elapsed_ms,
                    "Gemma 4 model and projector loaded"
                );
                Ok(self.status())
            }
            .instrument(span)
            .await
        })
    }

    fn status(&self) -> ModelLoadStatus {
        let (loaded, load_time_ms) = self
            .state
            .read()
            .map(|guard| match guard.as_ref() {
                Some(entry) => (true, Some(entry.load_time_ms)),
                None => (false, None),
            })
            .unwrap_or((false, None));

        ModelLoadStatus {
            schema_version: CONTRACT_SCHEMA_VERSION,
            loaded,
            backend: self.config.backend,
            model_path: self.config.model_path.display().to_string(),
            mmproj_path: self.config.mmproj_path.display().to_string(),
            load_time_ms,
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
            let started_instant = TokioInstant::now();
            let wall_start = Instant::now();

            if *cancel.borrow() {
                return Err(InferenceError::Cancelled {
                    message: "inference cancelled prior to execution".to_string(),
                });
            }

            let (timeout_secs, deadline) = resolve_request_deadline(
                started_instant,
                request.timeout_secs,
                self.config.default_timeout_secs,
            )?;
            request.validate(self.config.max_image_bytes)?;
            ensure_before_deadline(deadline, timeout_secs, InferenceStage::RequestValidation)?;
            let active = self.loaded_model()?;

            let profile_id = request.sampling.profile_id.clone();
            let has_images = request.messages.iter().any(|m| !m.images.is_empty());
            let allowed_names: Vec<String> = request
                .effective_allowed_tool_names()
                .into_iter()
                .map(ToString::to_string)
                .collect();
            let image_limits = ImageDecodeLimits::from(&self.config);
            let backend = self.config.backend;

            let span = info_span!(
                "inference.infer",
                backend = ?backend,
                profile_id = %profile_id,
                has_images = has_images,
                message_count = request.messages.len(),
                tool_count = request.tools.len(),
                timeout_secs = timeout_secs,
            );

            async move {
                let prep_start = Instant::now();
                let req_builder = prepare_request_with_deadline_and_cancel(
                    request,
                    image_limits,
                    deadline,
                    timeout_secs,
                    &mut cancel,
                )
                .await?;
                let prep_ms = u64::try_from(prep_start.elapsed().as_millis()).unwrap_or(u64::MAX);

                let exec_start = Instant::now();
                let response = execute_stage_with_deadline_and_cancel(
                    async { active.model.send_chat(req_builder).await },
                    deadline,
                    timeout_secs,
                    InferenceStage::ModelExecution,
                    &mut cancel,
                )
                .await
                .map_err(|err| annotate_stage_timing(err, prep_ms, None, 0))?;
                let exec_ms = u64::try_from(exec_start.elapsed().as_millis()).unwrap_or(u64::MAX);
                let latency_ms =
                    u64::try_from(wall_start.elapsed().as_millis()).unwrap_or(u64::MAX);

                let choice = response.choices.first().ok_or_else(|| {
                    InferenceError::MalformedModelOutput {
                        message: "mistral.rs returned zero completion choices".to_string(),
                    }
                })?;

                let content = choice.message.content.clone().unwrap_or_default();
                let finish_reason = map_finish_reason(&choice.finish_reason);
                let usage = Some(map_usage(&response.usage));
                let raw_tool_calls = choice
                    .message
                    .tool_calls
                    .as_deref()
                    .map(extract_raw_tool_calls)
                    .unwrap_or_default();

                let allowed_refs: Vec<&str> = allowed_names.iter().map(String::as_str).collect();
                let tool_proposals = if raw_tool_calls.is_empty() {
                    Vec::new()
                } else {
                    parse_native_tool_calls(&raw_tool_calls, &allowed_refs)?
                };

                debug!(
                    prep_ms = prep_ms,
                    exec_ms = exec_ms,
                    prefill_secs = response.usage.total_prompt_time_sec,
                    decode_secs = response.usage.total_completion_time_sec,
                    decode_tokens_per_sec = response.usage.avg_compl_tok_per_sec,
                    latency_ms = latency_ms,
                    finish_reason = ?finish_reason,
                    prompt_tokens = usage.as_ref().map(|u| u.prompt_tokens),
                    completion_tokens = usage.as_ref().map(|u| u.completion_tokens),
                    content_bytes = content.len(),
                    tool_call_count = tool_proposals.len(),
                    "inference request completed"
                );

                Ok(InferenceResponse {
                    schema_version: CONTRACT_SCHEMA_VERSION,
                    profile_id,
                    content,
                    finish_reason,
                    usage,
                    latency_ms,
                    raw_tool_calls,
                    tool_proposals,
                })
            }
            .instrument(span)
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
            let started_instant = TokioInstant::now();

            if *cancel.borrow() {
                return Err(InferenceError::Cancelled {
                    message: "streaming inference cancelled prior to execution".to_string(),
                });
            }

            let (timeout_secs, deadline) = resolve_request_deadline(
                started_instant,
                request.timeout_secs,
                self.config.default_timeout_secs,
            )?;
            request.validate(self.config.max_image_bytes)?;
            ensure_before_deadline(deadline, timeout_secs, InferenceStage::RequestValidation)?;
            let active = self.loaded_model()?;

            let allowed_names: Vec<String> = request
                .effective_allowed_tool_names()
                .into_iter()
                .map(ToString::to_string)
                .collect();
            let image_limits = ImageDecodeLimits::from(&self.config);
            let channel_capacity = self.config.stream_channel_capacity;

            let prep_start = Instant::now();
            let req_builder = prepare_request_with_deadline_and_cancel(
                request,
                image_limits,
                deadline,
                timeout_secs,
                &mut cancel,
            )
            .await?;
            let prep_ms = u64::try_from(prep_start.elapsed().as_millis()).unwrap_or(u64::MAX);

            let (tx, rx) = mpsc::channel(channel_capacity);

            tokio::spawn(async move {
                if tx.is_closed() {
                    return;
                }

                let submit_start = Instant::now();
                let mut stream = match execute_stage_with_deadline_and_cancel(
                    async { active.model.stream_chat(req_builder).await },
                    deadline,
                    timeout_secs,
                    InferenceStage::ModelSubmission,
                    &mut cancel,
                )
                .await
                {
                    Ok(s) => s,
                    Err(err) => {
                        let annotated = annotate_stage_timing(err, prep_ms, None, 0);
                        deliver_terminal_stream_error(&tx, annotated).await;
                        return;
                    }
                };
                let submit_ms =
                    u64::try_from(submit_start.elapsed().as_millis()).unwrap_or(u64::MAX);

                let allowed_refs: Vec<&str> = allowed_names.iter().map(String::as_str).collect();
                let mut tool_acc = ToolCallStreamAccumulator::new();
                let mut sent_final = false;
                let mut chunks_emitted: usize = 0;

                loop {
                    if tx.is_closed() {
                        drop(stream);
                        break;
                    }

                    let wait_stage = if chunks_emitted == 0 {
                        InferenceStage::AwaitingFirstToken
                    } else {
                        InferenceStage::StreamingDecode
                    };

                    let item = tokio::select! {
                        biased;
                        () = wait_for_cancel(&mut cancel) => {
                            drop(stream);
                            let err = annotate_stage_timing(
                                InferenceError::Cancelled {
                                    message: format!(
                                        "streaming inference cancelled during stage={}",
                                        wait_stage.as_str()
                                    ),
                                },
                                prep_ms,
                                Some(submit_ms),
                                chunks_emitted,
                            );
                            deliver_terminal_stream_error(&tx, err).await;
                            break;
                        }
                        next_item = tokio::time::timeout_at(deadline, stream.next()) => {
                            match next_item {
                                Ok(Some(item)) => item,
                                Ok(None) => {
                                    drop(stream);
                                    if !sent_final && tool_acc.has_calls() {
                                        deliver_terminal_stream_error(
                                            &tx,
                                            InferenceError::MalformedModelOutput {
                                                message: "incomplete streaming tool-call response ended without finish_reason".to_string(),
                                            },
                                        )
                                        .await;
                                    }
                                    break;
                                }
                                Err(_) => {
                                    drop(stream);
                                    let err = annotate_stage_timing(
                                        InferenceError::Timeout {
                                            message: format!(
                                                "streaming inference exceeded overall deadline of {timeout_secs}s during stage={}",
                                                wait_stage.as_str()
                                            ),
                                        },
                                        prep_ms,
                                        Some(submit_ms),
                                        chunks_emitted,
                                    );
                                    deliver_terminal_stream_error(&tx, err).await;
                                    break;
                                }
                            }
                        }
                    };

                    match item {
                        Response::Chunk(chunk) => {
                            let Some(choice) = chunk.choices.first() else {
                                continue;
                            };
                            let delta = choice.delta.content.clone().unwrap_or_default();
                            let tool_call_deltas = choice
                                .delta
                                .tool_calls
                                .as_deref()
                                .map(extract_tool_call_deltas)
                                .unwrap_or_default();

                            let mut delta_err = None;
                            for tc_delta in &tool_call_deltas {
                                if let Err(err) = tool_acc.push_delta(tc_delta) {
                                    delta_err = Some(err);
                                    break;
                                }
                            }
                            if let Some(err) = delta_err {
                                drop(stream);
                                deliver_terminal_stream_error(&tx, err).await;
                                break;
                            }

                            let finish_reason =
                                choice.finish_reason.as_deref().map(map_finish_reason);
                            let is_final = finish_reason.is_some();
                            let (completed_tool_calls, tool_proposals) =
                                if is_final && tool_acc.has_calls() {
                                    let acc = std::mem::take(&mut tool_acc);
                                    match acc.finalize_and_validate(&allowed_refs) {
                                        Ok(pair) => pair,
                                        Err(err) => {
                                            drop(stream);
                                            deliver_terminal_stream_error(&tx, err).await;
                                            break;
                                        }
                                    }
                                } else {
                                    (Vec::new(), Vec::new())
                                };

                            if is_final {
                                sent_final = true;
                            }

                            let stream_chunk = InferenceStreamChunk {
                                schema_version: CONTRACT_SCHEMA_VERSION,
                                delta,
                                tool_call_deltas,
                                completed_tool_calls,
                                tool_proposals,
                                usage: chunk.usage.as_ref().map(map_usage),
                                finish_reason,
                                is_final,
                            };

                            match send_stream_chunk_bounded(
                                &tx,
                                stream_chunk,
                                deadline,
                                &mut cancel,
                            )
                            .await
                            {
                                StreamSendOutcome::Sent => {
                                    chunks_emitted = chunks_emitted.saturating_add(1);
                                    if is_final {
                                        drop(stream);
                                        break;
                                    }
                                }
                                StreamSendOutcome::ReceiverDropped => {
                                    drop(stream);
                                    break;
                                }
                                StreamSendOutcome::Cancelled => {
                                    drop(stream);
                                    let err = annotate_stage_timing(
                                        InferenceError::Cancelled {
                                            message: format!(
                                                "streaming inference cancelled during stage={}",
                                                InferenceStage::StreamChannelDelivery.as_str()
                                            ),
                                        },
                                        prep_ms,
                                        Some(submit_ms),
                                        chunks_emitted,
                                    );
                                    deliver_terminal_stream_error(&tx, err).await;
                                    break;
                                }
                                StreamSendOutcome::TimedOut => {
                                    drop(stream);
                                    let err = annotate_stage_timing(
                                        InferenceError::Timeout {
                                            message: format!(
                                                "streaming inference exceeded overall deadline of {timeout_secs}s during stage={}",
                                                InferenceStage::StreamChannelDelivery.as_str()
                                            ),
                                        },
                                        prep_ms,
                                        Some(submit_ms),
                                        chunks_emitted,
                                    );
                                    deliver_terminal_stream_error(&tx, err).await;
                                    break;
                                }
                            }
                        }
                        Response::InternalError(err) | Response::ValidationError(err) => {
                            error!(error = %err, "mistral.rs stream error");
                            drop(stream);
                            deliver_terminal_stream_error(
                                &tx,
                                InferenceError::InferenceFailed {
                                    message: err.to_string(),
                                },
                            )
                            .await;
                            break;
                        }
                        Response::ModelError(msg, _) => {
                            error!(error = %msg, "mistral.rs model stream error");
                            drop(stream);
                            deliver_terminal_stream_error(
                                &tx,
                                InferenceError::InferenceFailed { message: msg },
                            )
                            .await;
                            break;
                        }
                        Response::Done(done_resp) => {
                            drop(stream);
                            if !sent_final {
                                let finish_reason = done_resp
                                    .choices
                                    .first()
                                    .map(|c| map_finish_reason(&c.finish_reason))
                                    .unwrap_or(FinishReason::Stop);

                                let finalized = if tool_acc.has_calls() {
                                    tool_acc.finalize_and_validate(&allowed_refs)
                                } else if let Some(calls) = done_resp
                                    .choices
                                    .first()
                                    .and_then(|c| c.message.tool_calls.as_deref())
                                    .filter(|c| !c.is_empty())
                                {
                                    let raw = extract_raw_tool_calls(calls);
                                    parse_native_tool_calls(&raw, &allowed_refs)
                                        .map(|props| (raw, props))
                                } else {
                                    Ok((Vec::new(), Vec::new()))
                                };

                                match finalized {
                                    Ok((completed_tool_calls, tool_proposals)) => {
                                        let final_chunk = InferenceStreamChunk {
                                            schema_version: CONTRACT_SCHEMA_VERSION,
                                            delta: String::new(),
                                            tool_call_deltas: Vec::new(),
                                            completed_tool_calls,
                                            tool_proposals,
                                            usage: Some(map_usage(&done_resp.usage)),
                                            finish_reason: Some(finish_reason),
                                            is_final: true,
                                        };
                                        match send_stream_chunk_bounded(
                                            &tx,
                                            final_chunk,
                                            deadline,
                                            &mut cancel,
                                        )
                                        .await
                                        {
                                            StreamSendOutcome::Sent
                                            | StreamSendOutcome::ReceiverDropped => {}
                                            StreamSendOutcome::Cancelled => {
                                                deliver_terminal_stream_error(
                                                    &tx,
                                                    InferenceError::Cancelled {
                                                        message: format!(
                                                            "streaming inference cancelled during stage={}",
                                                            InferenceStage::StreamChannelDelivery
                                                                .as_str()
                                                        ),
                                                    },
                                                )
                                                .await;
                                            }
                                            StreamSendOutcome::TimedOut => {
                                                deliver_terminal_stream_error(
                                                    &tx,
                                                    InferenceError::Timeout {
                                                        message: format!(
                                                            "streaming inference exceeded overall deadline of {timeout_secs}s during stage={}",
                                                            InferenceStage::StreamChannelDelivery
                                                                .as_str()
                                                        ),
                                                    },
                                                )
                                                .await;
                                            }
                                        }
                                    }
                                    Err(err) => {
                                        deliver_terminal_stream_error(&tx, err).await;
                                    }
                                }
                            }
                            break;
                        }
                        _ => {
                            warn!("ignoring unhandled mistral.rs stream response variant");
                        }
                    }
                }
            });

            Ok(rx)
        })
    }
}

fn annotate_stage_timing(
    err: InferenceError,
    prep_ms: u64,
    submit_ms: Option<u64>,
    chunks_emitted: usize,
) -> InferenceError {
    let suffix = match submit_ms {
        Some(sub_ms) => {
            format!(" [prep_ms={prep_ms}, submit_ms={sub_ms}, chunks_emitted={chunks_emitted}]")
        }
        None => format!(" [prep_ms={prep_ms}]"),
    };
    match err {
        InferenceError::Timeout { message } => InferenceError::Timeout {
            message: format!("{message}{suffix}"),
        },
        InferenceError::Cancelled { message } => InferenceError::Cancelled {
            message: format!("{message}{suffix}"),
        },
        other => other,
    }
}

async fn prepare_request_with_deadline_and_cancel(
    request: InferenceRequest,
    image_limits: ImageDecodeLimits,
    deadline: TokioInstant,
    timeout_secs: u64,
    cancel: &mut watch::Receiver<bool>,
) -> Result<RequestBuilder, InferenceError> {
    if *cancel.borrow() {
        return Err(InferenceError::Cancelled {
            message: format!(
                "inference cancelled prior to stage={}",
                InferenceStage::RequestPreparation.as_str()
            ),
        });
    }
    ensure_before_deadline(deadline, timeout_secs, InferenceStage::RequestPreparation)?;

    let abort_flag = Arc::new(AtomicBool::new(false));
    let worker_abort = Arc::clone(&abort_flag);

    let mut blocking_handle = tokio::task::spawn_blocking(move || {
        build_request(
            &request,
            image_limits,
            deadline,
            timeout_secs,
            &worker_abort,
        )
    });

    tokio::select! {
        biased;
        () = wait_for_cancel(cancel) => {
            abort_flag.store(true, Ordering::Release);
            blocking_handle.abort();
            Err(InferenceError::Cancelled {
                message: format!(
                    "inference cancelled during stage={}",
                    InferenceStage::RequestPreparation.as_str()
                ),
            })
        }
        timed = tokio::time::timeout_at(deadline, &mut blocking_handle) => {
            match timed {
                Ok(Ok(result)) => result,
                Ok(Err(join_err)) => Err(InferenceError::InferenceFailed {
                    message: format!("request preparation task failed: {join_err}"),
                }),
                Err(_) => {
                    abort_flag.store(true, Ordering::Release);
                    blocking_handle.abort();
                    Err(InferenceError::Timeout {
                        message: format!(
                            "inference exceeded deadline of {timeout_secs}s during stage={}",
                            InferenceStage::RequestPreparation.as_str()
                        ),
                    })
                }
            }
        }
    }
}

pub(crate) fn decode_image_with_limits(
    img: &ImageInput,
    limits_cfg: ImageDecodeLimits,
) -> Result<image::DynamicImage, InferenceError> {
    let fmt = match img.format {
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Webp => image::ImageFormat::WebP,
    };

    let mut limits = image::Limits::default();
    limits.max_image_width = Some(limits_cfg.max_width);
    limits.max_image_height = Some(limits_cfg.max_height);
    limits.max_alloc = Some(limits_cfg.max_decoded_bytes);

    let mut reader = image::ImageReader::with_format(Cursor::new(&img.bytes), fmt);
    reader.limits(limits);

    let dynamic_img = reader
        .decode()
        .map_err(|err| InferenceError::InvalidRequest {
            message: format!("failed to decode image attachment within resource limits: {err}"),
        })?;

    if dynamic_img.width() > limits_cfg.max_width || dynamic_img.height() > limits_cfg.max_height {
        return Err(InferenceError::InvalidRequest {
            message: format!(
                "decoded image dimensions {}x{} exceed limit {}x{}",
                dynamic_img.width(),
                dynamic_img.height(),
                limits_cfg.max_width,
                limits_cfg.max_height
            ),
        });
    }

    Ok(dynamic_img)
}

pub(crate) fn convert_tools_and_choice(
    tools: &[ToolDefinition],
    choice: Option<&ToolChoiceMode>,
) -> Result<Option<(Vec<Tool>, ToolChoice)>, InferenceError> {
    if tools.is_empty() {
        return match choice {
            Some(ToolChoiceMode::Required) => Err(InferenceError::InvalidRequest {
                message: "tool_choice 'required' requires at least one tool definition".to_string(),
            }),
            Some(ToolChoiceMode::Named(name)) => Err(InferenceError::InvalidRequest {
                message: format!(
                    "tool_choice references undeclared tool '{name}' with empty tools list"
                ),
            }),
            None | Some(ToolChoiceMode::Auto | ToolChoiceMode::None) => Ok(None),
        };
    }

    let mut converted_tools = Vec::with_capacity(tools.len());
    for def in tools {
        def.validate()?;
        let schema_obj =
            def.parameters_schema
                .as_object()
                .ok_or_else(|| InferenceError::InvalidRequest {
                    message: format!(
                        "tool '{}' parameters_schema must be a JSON object",
                        def.name
                    ),
                })?;
        let parameters: HashMap<String, serde_json::Value> = schema_obj
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();

        converted_tools.push(Tool {
            tp: ToolType::Function,
            function: Function {
                name: def.name.clone(),
                description: Some(def.description.clone()),
                parameters: Some(parameters),
                strict: def.strict,
            },
        });
    }

    let converted_choice = match choice {
        None | Some(ToolChoiceMode::Auto) => ToolChoice::Auto,
        Some(ToolChoiceMode::None) => ToolChoice::None,
        Some(ToolChoiceMode::Required) => ToolChoice::Required,
        Some(ToolChoiceMode::Named(target)) => {
            let matched = converted_tools
                .iter()
                .find(|tool| tool.function.name == *target)
                .cloned()
                .ok_or_else(|| InferenceError::InvalidRequest {
                    message: format!("tool_choice references undeclared tool '{target}'"),
                })?;
            ToolChoice::Tool(matched)
        }
    };

    Ok(Some((converted_tools, converted_choice)))
}

fn build_request(
    request: &InferenceRequest,
    image_limits: ImageDecodeLimits,
    deadline: TokioInstant,
    timeout_secs: u64,
    abort_flag: &AtomicBool,
) -> Result<RequestBuilder, InferenceError> {
    let mut builder = RequestBuilder::new();

    for msg in &request.messages {
        if abort_flag.load(Ordering::Acquire) {
            return Err(InferenceError::Cancelled {
                message: format!(
                    "inference cancelled during stage={}",
                    InferenceStage::RequestPreparation.as_str()
                ),
            });
        }
        ensure_before_deadline(deadline, timeout_secs, InferenceStage::RequestPreparation)?;

        let role = match msg.role {
            InferenceRole::System => TextMessageRole::System,
            InferenceRole::User => TextMessageRole::User,
            InferenceRole::Assistant => TextMessageRole::Assistant,
            InferenceRole::Tool => TextMessageRole::Tool,
        };

        if msg.role == InferenceRole::Tool {
            let Some(tool_call_id) = msg.tool_call_id.as_deref() else {
                return Err(InferenceError::InvalidRequest {
                    message: "tool-result message must include tool_call_id".to_string(),
                });
            };
            builder = builder.add_tool_message(&msg.content, tool_call_id);
        } else if !msg.tool_calls.is_empty() {
            let calls = msg
                .tool_calls
                .iter()
                .enumerate()
                .map(|(index, call)| ToolCallResponse {
                    index,
                    id: call.id.clone(),
                    tp: ToolCallType::Function,
                    function: CalledFunction {
                        name: call.name.clone(),
                        arguments: call.arguments_json.clone(),
                    },
                })
                .collect();
            builder = builder.add_message_with_tool_call(role, &msg.content, calls);
        } else if !msg.images.is_empty() {
            let mut decoded_images = Vec::with_capacity(msg.images.len());
            for img in &msg.images {
                if abort_flag.load(Ordering::Acquire) {
                    return Err(InferenceError::Cancelled {
                        message: format!(
                            "inference cancelled between image decodes during stage={}",
                            InferenceStage::RequestPreparation.as_str()
                        ),
                    });
                }
                ensure_before_deadline(deadline, timeout_secs, InferenceStage::RequestPreparation)?;
                let dynamic_img = decode_image_with_limits(img, image_limits)?;
                decoded_images.push(dynamic_img);
            }
            builder = builder.add_image_message(role, &msg.content, decoded_images);
        } else {
            builder = builder.add_message(role, &msg.content);
        }
    }

    let sampling = &request.sampling;
    let mut params = SamplingParams::neutral();
    params.temperature = Some(sampling.temperature);
    params.top_k = Some(sampling.top_k);
    params.top_p = Some(sampling.top_p);
    params.min_p = Some(sampling.min_p);
    params.repetition_penalty = Some(sampling.repeat_penalty);
    params.max_len = Some(sampling.max_tokens);

    builder = builder.set_sampling(params);

    // Security invariant: only pass declarative tool schemas and selection policy.
    // Never register callbacks, `with_max_tool_rounds`, `with_tool_dispatch_url`,
    // shell execution, or code execution on `RequestBuilder`.
    if let Some((mistral_tools, mistral_choice)) =
        convert_tools_and_choice(&request.tools, request.tool_choice.as_ref())?
    {
        builder = builder
            .set_tools(mistral_tools)
            .set_tool_choice(mistral_choice);
    }

    if let Some(thinking) = request.enable_thinking {
        builder = builder.enable_thinking(thinking);
    }

    Ok(builder)
}

fn extract_raw_tool_calls(calls: &[ToolCallResponse]) -> Vec<RawToolCallProposal> {
    calls
        .iter()
        .map(|call| RawToolCallProposal {
            id: (!call.id.is_empty()).then(|| call.id.clone()),
            index: Some(call.index),
            tool_name: call.function.name.clone(),
            arguments_json: call.function.arguments.clone(),
        })
        .collect()
}

fn extract_tool_call_deltas(calls: &[ToolCallResponse]) -> Vec<ToolCallDelta> {
    calls
        .iter()
        .map(|call| ToolCallDelta {
            index: call.index,
            id: (!call.id.is_empty()).then(|| call.id.clone()),
            tool_name: (!call.function.name.is_empty()).then(|| call.function.name.clone()),
            arguments_delta: call.function.arguments.clone(),
        })
        .collect()
}

const fn map_usage(usage: &Usage) -> TokenUsage {
    TokenUsage {
        prompt_tokens: usage.prompt_tokens,
        completion_tokens: usage.completion_tokens,
        total_tokens: usage.total_tokens,
    }
}

fn map_finish_reason(raw: &str) -> FinishReason {
    match raw {
        "stop" | "eos" => FinishReason::Stop,
        "length" => FinishReason::Length,
        "tool_calls" => FinishReason::ToolCalls,
        "error" => FinishReason::Error,
        other => FinishReason::Other(other.to_string()),
    }
}

fn split_dir_and_file(path: &Path) -> Result<(String, String), InferenceError> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let dir_str = parent
        .to_str()
        .ok_or_else(|| InferenceError::InvalidConfig {
            message: "model_path directory contains non-UTF-8 characters".to_string(),
        })?
        .to_string();
    let file_str = file_name_str(path)?;
    Ok((dir_str, file_str))
}

fn file_name_str(path: &Path) -> Result<String, InferenceError> {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(ToString::to_string)
        .ok_or_else(|| InferenceError::InvalidConfig {
            message: format!("path '{}' has no valid UTF-8 filename", path.display()),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, Rgba, RgbaImage};
    use mistralrs::{
        CalledFunction, ChatCompletionChunkResponse, Choice, ChunkChoice, Delta, RequestLike,
        ResponseMessage, ToolCallType,
    };
    use rusted_types::{InferenceMessage, SamplingProfile};
    use std::path::PathBuf;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    fn adapter_test_config() -> InferenceEngineConfig {
        InferenceEngineConfig::with_defaults(
            PathBuf::from("models/test.gguf"),
            PathBuf::from("models/mmproj.gguf"),
            PathBuf::from("models/metadata"),
            InferenceBackendKind::Cpu,
        )
    }

    fn dummy_usage() -> Usage {
        Usage {
            completion_tokens: 5,
            prompt_tokens: 10,
            total_tokens: 15,
            prompt_tokens_details: None,
            avg_tok_per_sec: 10.0,
            avg_prompt_tok_per_sec: 20.0,
            avg_compl_tok_per_sec: 10.0,
            total_time_sec: 1.5,
            total_prompt_time_sec: 0.5,
            total_completion_time_sec: 1.0,
        }
    }

    fn make_png(width: u32, height: u32) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let img = RgbaImage::from_pixel(width, height, Rgba([10, 20, 30, 255]));
        let dyn_img = DynamicImage::ImageRgba8(img);
        let mut out = Vec::new();
        dyn_img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)?;
        Ok(out)
    }

    struct FakeBackendModel {
        non_stream_response: Option<ChatCompletionResponse>,
        non_stream_delay: Duration,
        stream_factory: Option<Arc<dyn Fn() -> mpsc::Receiver<Response> + Send + Sync + 'static>>,
    }

    impl BackendModel for FakeBackendModel {
        fn send_chat(
            &self,
            _request: RequestBuilder,
        ) -> InferenceFuture<'_, Result<ChatCompletionResponse, InferenceError>> {
            let resp = self.non_stream_response.clone();
            let delay = self.non_stream_delay;
            Box::pin(async move {
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                resp.ok_or_else(|| InferenceError::InferenceFailed {
                    message: "no fake response configured".to_string(),
                })
            })
        }

        fn stream_chat(
            &self,
            _request: RequestBuilder,
        ) -> InferenceFuture<'_, Result<BackendStream<'_>, InferenceError>> {
            let factory = self.stream_factory.clone();
            Box::pin(async move {
                let Some(f) = factory else {
                    return Err(InferenceError::InferenceFailed {
                        message: "no fake stream configured".to_string(),
                    });
                };
                Ok(BackendStream::Channel(f()))
            })
        }
    }

    struct CountingFakeLoader {
        calls: AtomicUsize,
        fail_first: AtomicUsize,
        delay: Duration,
        model: Arc<dyn BackendModel>,
    }

    impl BackendLoader for CountingFakeLoader {
        fn load<'a>(
            &'a self,
            _config: &'a InferenceEngineConfig,
        ) -> InferenceFuture<'a, Result<Arc<dyn BackendModel>, InferenceError>> {
            Box::pin(async move {
                self.calls.fetch_add(1, Ordering::SeqCst);
                if !self.delay.is_zero() {
                    tokio::time::sleep(self.delay).await;
                }
                if self
                    .fail_first
                    .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                        (n > 0).then(|| n - 1)
                    })
                    .is_ok()
                {
                    return Err(InferenceError::ModelLoadFailed {
                        message: "injected loader failure".to_string(),
                    });
                }
                Ok(Arc::clone(&self.model))
            })
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn loc_004_cancelling_measurements_bounds_detached_work_and_preserves_the_lease()
    -> Result<(), Box<dyn std::error::Error>> {
        let engine = MistralRsEngine::new(adapter_test_config())?;
        assert!(matches!(
            engine
                .chat_text_tokens("x".repeat(64 * 1024), "y".into())
                .await,
            Err(InferenceError::InvalidRequest { .. })
        ));
        let backend = Arc::new(FakeBackendModel {
            non_stream_response: None,
            non_stream_delay: Duration::ZERO,
            stream_factory: None,
        });
        *engine.state.write().map_err(|_| "poisoned")? = Some(LoadedModel {
            model: backend.clone(),
            load_time_ms: 6,
            last_use: Instant::now(),
        });
        // Poll each caller once and cancel without yielding to the worker.
        for _ in 0..16 {
            tokio::select! {
                biased;
                _ = engine.chat_text_tokens("system".into(), "question".into()) => {
                    return Err("the tokenizer should still be pending".into());
                }
                () = std::future::ready(()) => {}
            }
        }
        assert_eq!(Arc::strong_count(&backend), 3);
        drop(backend);
        assert!(!engine.try_release(Duration::ZERO));
        let drained =
            tokio::time::timeout(Duration::from_secs(1), engine.measurement_guard.lock()).await?;
        drop(drained);
        assert!(engine.try_release(Duration::ZERO));
        Ok(())
    }

    #[tokio::test]
    async fn loc_004_only_an_idle_exclusively_owned_model_can_be_released()
    -> Result<(), Box<dyn std::error::Error>> {
        let engine = MistralRsEngine::new(adapter_test_config())?;
        let release = || engine.try_release(Duration::ZERO);
        assert!(!release());
        *engine.state.write().map_err(|_| "poisoned")? = Some(LoadedModel {
            model: Arc::new(FakeBackendModel {
                non_stream_response: None,
                non_stream_delay: Duration::ZERO,
                stream_factory: None,
            }),
            load_time_ms: 6,
            last_use: Instant::now(),
        });
        assert!(!engine.try_release(Duration::from_secs(600)));
        let loading = engine.load_guard.lock().await;
        assert!(!release());
        drop(loading);
        let age = || -> Result<(), Box<dyn std::error::Error>> {
            engine
                .state
                .write()
                .map_err(|_| "poisoned")?
                .as_mut()
                .ok_or("missing")?
                .last_use = Instant::now() - Duration::from_secs(601);
            Ok(())
        };
        let stream = engine.loaded_model()?;
        age()?;
        assert!(!release());
        assert!(!engine.try_release(Duration::from_secs(600)));
        drop(stream);
        assert!(!engine.try_release(Duration::from_secs(600)));
        age()?;
        assert!(engine.load().await?.loaded);
        assert!(!engine.try_release(Duration::from_secs(600)));
        age()?;
        assert!(engine.status().loaded);
        assert!(engine.try_release(Duration::from_secs(600)));
        assert!(!engine.status().loaded);
        assert!(engine.status().load_time_ms.is_none());
        assert!(!release());
        Ok(())
    }

    #[tokio::test]
    async fn single_flight_load_is_idempotent_concurrent_safe_and_recoverable()
    -> Result<(), Box<dyn std::error::Error>> {
        let model: Arc<dyn BackendModel> = Arc::new(FakeBackendModel {
            non_stream_response: None,
            non_stream_delay: Duration::ZERO,
            stream_factory: None,
        });
        let loader = Arc::new(CountingFakeLoader {
            calls: AtomicUsize::new(0),
            fail_first: AtomicUsize::new(1),
            delay: Duration::from_millis(25),
            model,
        });

        let engine = Arc::new(MistralRsEngine::with_test_loader(
            adapter_test_config(),
            loader.clone(),
        )?);

        // 1. First load fails; engine must remain unloaded.
        let first_attempt = engine.load().await;
        assert!(matches!(
            first_attempt,
            Err(InferenceError::ModelLoadFailed { .. })
        ));
        assert!(!engine.status().loaded);
        assert_eq!(loader.calls.load(Ordering::SeqCst), 1);

        // 2. Concurrent retry across 8 tasks builds the model only once.
        let mut handles = Vec::new();
        for _ in 0..8 {
            let eng = Arc::clone(&engine);
            handles.push(tokio::spawn(async move { eng.load().await }));
        }
        for handle in handles {
            let status = handle.await??;
            assert!(status.loaded);
        }
        assert_eq!(loader.calls.load(Ordering::SeqCst), 2);

        // 3. Subsequent repeated load returns cached status without invoking loader.
        let cached = engine.load().await?;
        assert!(cached.loaded);
        assert_eq!(loader.calls.load(Ordering::SeqCst), 2);
        Ok(())
    }

    #[test]
    fn image_decoder_enforces_dimension_and_memory_limits() -> Result<(), Box<dyn std::error::Error>>
    {
        // A 512x512 solid-color PNG compresses to ~1 KB (well below max_image_bytes),
        // but decodes to 1 MiB (512 * 512 * 4 bytes RGBA).
        let png_bytes = make_png(512, 512)?;
        assert!(png_bytes.len() < 16 * 1024);
        let input = ImageInput::new(ImageFormat::Png, png_bytes, 64 * 1024)?;

        // Reject when dimension exceeds max_width/max_height.
        let small_dim_limits = ImageDecodeLimits {
            max_width: 256,
            max_height: 256,
            max_decoded_bytes: 16 * 1024 * 1024,
        };
        assert!(matches!(
            decode_image_with_limits(&input, small_dim_limits),
            Err(InferenceError::InvalidRequest { .. })
        ));

        // Reject when uncompressed pixel allocation exceeds max_decoded_bytes.
        let small_alloc_limits = ImageDecodeLimits {
            max_width: 4096,
            max_height: 4096,
            max_decoded_bytes: 128 * 1024, // 128 KiB < 1 MiB decoded buffer
        };
        assert!(matches!(
            decode_image_with_limits(&input, small_alloc_limits),
            Err(InferenceError::InvalidRequest { .. })
        ));

        // Succeeds within valid limits.
        let valid_limits = ImageDecodeLimits {
            max_width: 1024,
            max_height: 1024,
            max_decoded_bytes: 4 * 1024 * 1024,
        };
        let decoded = decode_image_with_limits(&input, valid_limits)?;
        assert_eq!((decoded.width(), decoded.height()), (512, 512));
        Ok(())
    }

    #[test]
    fn request_builder_propagates_tools_without_enabling_auto_execution()
    -> Result<(), Box<dyn std::error::Error>> {
        let screenshot_def = ToolDefinition::new(
            "guest_screenshot",
            "Capture Ubuntu guest desktop screenshot",
            serde_json::json!({
                "type": "object",
                "properties": { "display": { "type": "integer" } },
                "required": ["display"]
            }),
        )
        .with_strict(true);

        let req = InferenceRequest::new(
            None,
            vec![InferenceMessage::text(
                InferenceRole::User,
                "Inspect the desktop",
            )],
            SamplingProfile::default(),
        )
        .with_tools(vec![screenshot_def])
        .with_tool_choice(ToolChoiceMode::Named("guest_screenshot".to_string()));

        let abort = AtomicBool::new(false);
        let mut builder = build_request(
            &req,
            ImageDecodeLimits {
                max_width: 1024,
                max_height: 1024,
                max_decoded_bytes: 4 * 1024 * 1024,
            },
            TokioInstant::now() + Duration::from_secs(30),
            30,
            &abort,
        )?;

        // Verify mistral.rs RequestLike metadata: tools wired, zero auto-execution/shell/code/URL.
        assert!(!builder.enable_shell());
        assert!(!builder.enable_code_execution());
        assert!(builder.max_tool_rounds().is_none());
        assert!(builder.tool_dispatch_url().is_none());

        let (tools, choice) = builder
            .take_tools()
            .ok_or("expected tools on RequestBuilder")?;
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].function.name, "guest_screenshot");
        assert_eq!(tools[0].function.strict, Some(true));
        assert_eq!(choice.forced_function_name(), Some("guest_screenshot"));
        Ok(())
    }

    #[test]
    fn request_builder_preserves_assistant_tool_calls_and_linked_tool_results()
    -> Result<(), Box<dyn std::error::Error>> {
        use mistralrs::RequestMessage;
        use rusted_types::InferenceToolCall;

        let request = InferenceRequest::new(
            None,
            vec![
                InferenceMessage::text(InferenceRole::User, "Create and verify a file"),
                InferenceMessage::assistant_tool_calls(
                    "",
                    vec![InferenceToolCall {
                        id: "call-proof-1".to_string(),
                        name: "guest_fs_write".to_string(),
                        arguments_json: r#"{"path":"proof.txt","contents":"verified"}"#.to_string(),
                    }],
                ),
                InferenceMessage::tool_result(
                    "call-proof-1",
                    r#"{"status":"succeeded","observed_state":"verified"}"#,
                ),
            ],
            SamplingProfile::default(),
        );
        request.validate(1024)?;
        let mut builder = build_request(
            &request,
            ImageDecodeLimits {
                max_width: 1024,
                max_height: 1024,
                max_decoded_bytes: 4 * 1024 * 1024,
            },
            TokioInstant::now() + Duration::from_secs(30),
            30,
            &AtomicBool::new(false),
        )?;
        let messages = builder.take_messages();
        let RequestMessage::Chat { messages, .. } = messages else {
            return Err(format!("expected text chat request, got {messages:?}").into());
        };
        let transcript = format!("{messages:?}");
        assert!(transcript.contains("call-proof-1"));
        assert!(transcript.contains("guest_fs_write"));
        assert!(transcript.contains("tool_call_id"));
        assert!(transcript.contains("verified"));
        Ok(())
    }

    #[test]
    fn request_builder_propagates_enable_thinking_states() -> Result<(), Box<dyn std::error::Error>>
    {
        use mistralrs::RequestMessage;

        let limits = ImageDecodeLimits {
            max_width: 1024,
            max_height: 1024,
            max_decoded_bytes: 4 * 1024 * 1024,
        };
        let abort = AtomicBool::new(false);
        let deadline = TokioInstant::now() + Duration::from_secs(30);

        let base = InferenceRequest::new(
            None,
            vec![InferenceMessage::text(InferenceRole::User, "Ping")],
            SamplingProfile::default(),
        );

        for (expected, req) in [
            (None, base.clone()),
            (Some(false), base.clone().with_enable_thinking(false)),
            (Some(true), base.with_enable_thinking(true)),
        ] {
            let mut builder = build_request(&req, limits, deadline, 30, &abort)?;
            match builder.take_messages() {
                RequestMessage::MultimodalChat {
                    enable_thinking, ..
                }
                | RequestMessage::Chat {
                    enable_thinking, ..
                } => {
                    assert_eq!(enable_thinking, expected);
                }
                other => {
                    return Err(format!("unexpected RequestMessage variant: {other:?}").into());
                }
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn adapter_extracts_and_validates_non_streaming_native_tool_calls()
    -> Result<(), Box<dyn std::error::Error>> {
        let screenshot_def = ToolDefinition::new(
            "guest_screenshot",
            "Capture desktop",
            serde_json::json!({"type": "object", "properties": {"display": {"type": "integer"}}}),
        );
        let shell_def = ToolDefinition::new(
            "guest_shell",
            "Execute command inside isolated guest",
            serde_json::json!({"type": "object", "properties": {"cmd": {"type": "string"}}}),
        );

        let chat_resp = ChatCompletionResponse {
            id: "resp-1".to_string(),
            choices: vec![Choice {
                finish_reason: "tool_calls".to_string(),
                stop_sequence: None,
                index: 0,
                message: ResponseMessage {
                    content: None,
                    role: "assistant".to_string(),
                    tool_calls: Some(vec![
                        ToolCallResponse {
                            index: 0,
                            id: "call_a".to_string(),
                            tp: ToolCallType::Function,
                            function: CalledFunction {
                                name: "guest_screenshot".to_string(),
                                arguments: r#"{"display":0}"#.to_string(),
                            },
                        },
                        ToolCallResponse {
                            index: 1,
                            id: "call_b".to_string(),
                            tp: ToolCallType::Function,
                            function: CalledFunction {
                                name: "guest_shell".to_string(),
                                arguments: r#"{"cmd":"uname -a"}"#.to_string(),
                            },
                        },
                    ]),
                    reasoning_content: None,
                },
                logprobs: None,
            }],
            created: 0,
            model: "gemma4".to_string(),
            system_fingerprint: "local".to_string(),
            object: "chat.completion".to_string(),
            usage: dummy_usage(),
            adapter_generation: None,
            agentic_tool_calls: None,
            files: None,
            session_id: None,
        };

        let model: Arc<dyn BackendModel> = Arc::new(FakeBackendModel {
            non_stream_response: Some(chat_resp),
            non_stream_delay: Duration::ZERO,
            stream_factory: None,
        });
        let loader = Arc::new(CountingFakeLoader {
            calls: AtomicUsize::new(0),
            fail_first: AtomicUsize::new(0),
            delay: Duration::ZERO,
            model,
        });
        let engine = MistralRsEngine::with_test_loader(adapter_test_config(), loader)?;
        engine.load().await?;

        // Valid when both tools are declared.
        let ok_req = InferenceRequest::new(
            None,
            vec![InferenceMessage::text(InferenceRole::User, "act")],
            SamplingProfile::default(),
        )
        .with_tools(vec![screenshot_def.clone(), shell_def]);
        let resp = engine.infer(ok_req).await?;
        assert_eq!(resp.finish_reason, FinishReason::ToolCalls);
        assert_eq!(resp.raw_tool_calls.len(), 2);
        assert_eq!(resp.tool_proposals.len(), 2);
        assert_eq!(resp.tool_proposals[0].tool_name, "guest_screenshot");
        assert_eq!(resp.tool_proposals[1].tool_name, "guest_shell");

        // Rejected when second tool (`guest_shell`) is NOT in the request's declared allowlist.
        let restricted_req = InferenceRequest::new(
            None,
            vec![InferenceMessage::text(InferenceRole::User, "act")],
            SamplingProfile::default(),
        )
        .with_tools(vec![screenshot_def]);
        let denied = engine.infer(restricted_req).await;
        assert!(matches!(
            denied,
            Err(InferenceError::MalformedModelOutput { .. })
        ));
        Ok(())
    }

    #[tokio::test]
    async fn adapter_streaming_reassembles_fragmented_tool_calls_and_handles_stalled_consumer()
    -> Result<(), Box<dyn std::error::Error>> {
        let screenshot_def = ToolDefinition::new(
            "guest_screenshot",
            "Capture desktop",
            serde_json::json!({"type": "object", "properties": {"display": {"type": "integer"}}}),
        );

        let stream_dropped = Arc::new(AtomicBool::new(false));
        let stream_dropped_clone = Arc::clone(&stream_dropped);

        let factory: Arc<dyn Fn() -> mpsc::Receiver<Response> + Send + Sync> =
            Arc::new(move || {
                let (tx, rx) = mpsc::channel(8);
                let dropped_flag = Arc::clone(&stream_dropped_clone);
                tokio::spawn(async move {
                    let mk_chunk = |tc: ToolCallResponse, finish: Option<&str>| {
                        Response::Chunk(ChatCompletionChunkResponse {
                            id: "stream-1".to_string(),
                            choices: vec![ChunkChoice {
                                finish_reason: finish.map(ToString::to_string),
                                stop_sequence: None,
                                index: 0,
                                delta: Delta {
                                    content: None,
                                    role: "assistant".to_string(),
                                    tool_calls: Some(vec![tc]),
                                    reasoning_content: None,
                                },
                                logprobs: None,
                            }],
                            created: 0,
                            model: "gemma4".to_string(),
                            system_fingerprint: "local".to_string(),
                            object: "chat.completion.chunk".to_string(),
                            usage: finish.map(|_| dummy_usage()),
                            adapter_generation: None,
                            session_id: None,
                        })
                    };

                    let _ = tx
                        .send(mk_chunk(
                            ToolCallResponse {
                                index: 0,
                                id: "call_1".to_string(),
                                tp: ToolCallType::Function,
                                function: CalledFunction {
                                    name: "guest_screenshot".to_string(),
                                    arguments: r#"{"disp"#.to_string(),
                                },
                            },
                            None,
                        ))
                        .await;
                    let _ = tx
                        .send(mk_chunk(
                            ToolCallResponse {
                                index: 0,
                                id: String::new(),
                                tp: ToolCallType::Function,
                                function: CalledFunction {
                                    name: String::new(),
                                    arguments: r#"lay":0}"#.to_string(),
                                },
                            },
                            Some("tool_calls"),
                        ))
                        .await;
                    tx.closed().await;
                    dropped_flag.store(true, Ordering::Release);
                });
                rx
            });

        let mut cfg = adapter_test_config();
        cfg.stream_channel_capacity = 1;
        let model: Arc<dyn BackendModel> = Arc::new(FakeBackendModel {
            non_stream_response: None,
            non_stream_delay: Duration::ZERO,
            stream_factory: Some(factory),
        });
        let loader = Arc::new(CountingFakeLoader {
            calls: AtomicUsize::new(0),
            fail_first: AtomicUsize::new(0),
            delay: Duration::ZERO,
            model,
        });
        let engine = MistralRsEngine::with_test_loader(cfg, loader)?;
        engine.load().await?;

        // 1. Complete fragmented tool-call stream reassembly.
        let req = InferenceRequest::new(
            None,
            vec![InferenceMessage::text(InferenceRole::User, "observe")],
            SamplingProfile::default(),
        )
        .with_tools(vec![screenshot_def.clone()]);

        let mut rx = engine.infer_stream(req.clone()).await?;
        let first = rx.recv().await.ok_or("missing chunk 1")??;
        assert!(!first.is_final);
        assert_eq!(first.tool_call_deltas.len(), 1);
        assert_eq!(first.tool_call_deltas[0].arguments_delta, r#"{"disp"#);

        let second = rx.recv().await.ok_or("missing chunk 2")??;
        assert!(second.is_final);
        assert_eq!(second.finish_reason, Some(FinishReason::ToolCalls));
        assert_eq!(second.tool_proposals.len(), 1);
        assert_eq!(second.tool_proposals[0].tool_name, "guest_screenshot");
        assert_eq!(
            second.tool_proposals[0].arguments.get("display"),
            Some(&serde_json::json!(0))
        );
        assert!(rx.recv().await.is_none());

        // 2. Stalled consumer with capacity=1 cancelled while blocked on channel delivery.
        stream_dropped.store(false, Ordering::Release);
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let stalled_rx = engine.infer_stream_cancellable(req, cancel_rx).await?;
        // Give producer time to fill the 1-slot channel and block on sending chunk 2.
        tokio::time::sleep(Duration::from_millis(30)).await;
        cancel_tx.send(true)?;
        // Producer must drop the backend stream promptly even though `stalled_rx` has not been read!
        tokio::time::timeout(Duration::from_millis(300), async {
            while !stream_dropped.load(Ordering::Acquire) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;
        drop(stalled_rx);
        Ok(())
    }

    #[test]
    fn adapter_preserves_native_tool_calls_and_results_alongside_images()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut png_bytes = Vec::new();
        let img = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            8,
            8,
            image::Rgba([220, 20, 20, 255]),
        ));
        img.write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)?;
        let img_input = ImageInput::new(ImageFormat::Png, png_bytes, 1024 * 1024)?;

        let req = InferenceRequest::new(
            None,
            vec![
                InferenceMessage::text(InferenceRole::User, "Find honeybee images"),
                InferenceMessage::assistant_tool_calls(
                    "",
                    vec![rusted_types::InferenceToolCall {
                        id: "call-123".to_string(),
                        name: "guest_browser_search_images".to_string(),
                        arguments_json: r#"{"query":"honeybee"}"#.to_string(),
                    }],
                ),
                InferenceMessage::tool_result("call-123", r#"{"status":"succeeded"}"#),
                InferenceMessage::with_images(
                    InferenceRole::User,
                    "Inspect this guest screenshot",
                    vec![img_input],
                ),
            ],
            SamplingProfile::default(),
        );
        let mut builder = build_request(
            &req,
            ImageDecodeLimits {
                max_width: 256,
                max_height: 256,
                max_decoded_bytes: 1024 * 1024,
            },
            TokioInstant::now() + Duration::from_secs(30),
            30,
            &AtomicBool::new(false),
        )?;
        use mistralrs::RequestLike;
        let mistralrs::RequestMessage::MultimodalChat {
            messages, images, ..
        } = builder.take_messages()
        else {
            return Err("expected MultimodalChat RequestMessage when image is attached".into());
        };
        assert_eq!(images.len(), 1);
        assert_eq!(messages.len(), 4);
        assert_eq!(
            messages[1].get("role").and_then(|v| v.as_ref().left()),
            Some(&"assistant".to_string())
        );
        assert!(messages[1].contains_key("tool_calls"));
        assert_eq!(
            messages[2].get("role").and_then(|v| v.as_ref().left()),
            Some(&"tool".to_string())
        );
        assert_eq!(
            messages[2]
                .get("tool_call_id")
                .and_then(|v| v.as_ref().left()),
            Some(&"call-123".to_string())
        );
        Ok(())
    }
}
