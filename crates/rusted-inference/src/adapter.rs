//! Embedded `mistral.rs` Rust SDK adapter for Gemma 4 text and vision inference.

use crate::engine::{
    InferenceEngine, InferenceEngineConfig, InferenceFuture, execute_with_deadline_and_cancel,
    wait_for_cancel,
};
use crate::error::InferenceError;
use mistralrs::{
    GgufModelBuilder, Model, MultimodalMessages, RequestBuilder, Response, SamplingParams,
    TextMessageRole,
};
use rusted_types::{
    CONTRACT_SCHEMA_VERSION, FinishReason, ImageFormat, InferenceBackendKind, InferenceRequest,
    InferenceResponse, InferenceRole, InferenceStreamChunk, ModelLoadStatus, RawToolCallProposal,
    TokenUsage,
};
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant as TokioInstant;
use tracing::{Instrument, debug, error, info, info_span, warn};

const STREAM_CHANNEL_CAPACITY: usize = 64;

struct LoadedModel {
    model: Arc<Model>,
    load_time_ms: u64,
}

/// Embedded `mistral.rs` runtime adapter for the selected Gemma 4 GGUF and BF16 projector.
pub struct MistralRsEngine {
    config: InferenceEngineConfig,
    state: RwLock<Option<LoadedModel>>,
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
            state: RwLock::new(None),
        })
    }

    fn is_loaded(&self) -> bool {
        self.state
            .read()
            .map(|guard| guard.is_some())
            .unwrap_or(false)
    }

    fn loaded_model(&self) -> Result<Arc<Model>, InferenceError> {
        let guard = self
            .state
            .read()
            .map_err(|_| InferenceError::ModelLoadFailed {
                message: "inference engine state lock poisoned".to_string(),
            })?;
        guard
            .as_ref()
            .map(|loaded| Arc::clone(&loaded.model))
            .ok_or(InferenceError::ModelNotLoaded)
    }
}

impl InferenceEngine for MistralRsEngine {
    fn load(&self) -> InferenceFuture<'_, Result<ModelLoadStatus, InferenceError>> {
        Box::pin(async move {
            self.config.validate()?;

            if !self.config.model_path.is_file() {
                return Err(InferenceError::AssetNotFound {
                    path: self.config.model_path.clone(),
                });
            }
            if !self.config.mmproj_path.is_file() {
                return Err(InferenceError::AssetNotFound {
                    path: self.config.mmproj_path.clone(),
                });
            }

            let (model_dir, model_file) = split_dir_and_file(&self.config.model_path)?;
            let mmproj_file = file_name_str(&self.config.mmproj_path)?;

            let span = info_span!(
                "inference.load",
                backend = ?self.config.backend,
                model_file = %model_file,
                mmproj_file = %mmproj_file,
            );

            async move {
                let start = Instant::now();
                let mut builder = GgufModelBuilder::new(model_dir, vec![model_file])
                    .with_mmproj_files(vec![mmproj_file])
                    .with_max_model_len(self.config.context_length as usize);

                let tok_dir = &self.config.tokenizer_dir;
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
                builder = builder.with_tok_model_id(tok_str);

                if self.config.backend == InferenceBackendKind::Cpu {
                    builder = builder.with_force_cpu();
                }

                let load_timeout = Duration::from_secs(self.config.default_timeout_secs);
                let model = tokio::time::timeout(load_timeout, builder.build())
                    .await
                    .map_err(|_| InferenceError::Timeout {
                        message: format!(
                            "model load exceeded deadline of {}s",
                            self.config.default_timeout_secs
                        ),
                    })?
                    .map_err(|err| InferenceError::ModelLoadFailed {
                        message: err.to_string(),
                    })?;

                let elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);

                {
                    let mut guard =
                        self.state
                            .write()
                            .map_err(|_| InferenceError::ModelLoadFailed {
                                message: "inference engine state lock poisoned".to_string(),
                            })?;
                    *guard = Some(LoadedModel {
                        model: Arc::new(model),
                        load_time_ms: elapsed_ms,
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
            if *cancel.borrow() {
                return Err(InferenceError::Cancelled {
                    message: "inference cancelled prior to execution".to_string(),
                });
            }
            request.validate(self.config.max_image_bytes)?;
            let model = self.loaded_model()?;
            let profile_id = request.sampling.profile_id.clone();
            let has_images = request.messages.iter().any(|m| !m.images.is_empty());
            let timeout_secs = request
                .timeout_secs
                .unwrap_or(self.config.default_timeout_secs);

            let span = info_span!(
                "inference.infer",
                profile_id = %profile_id,
                has_images = has_images,
                message_count = request.messages.len(),
                timeout_secs = timeout_secs,
            );

            async move {
                let req_builder = build_request_async(request).await?;
                let start = Instant::now();
                let deadline = TokioInstant::now() + Duration::from_secs(timeout_secs);

                let response = execute_with_deadline_and_cancel(
                    async move {
                        model.send_chat_request(req_builder).await.map_err(|err| {
                            InferenceError::InferenceFailed {
                                message: err.to_string(),
                            }
                        })
                    },
                    deadline,
                    timeout_secs,
                    &mut cancel,
                )
                .await?;

                let latency_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
                let choice = response.choices.first().ok_or_else(|| {
                    InferenceError::MalformedModelOutput {
                        message: "mistral.rs returned zero completion choices".to_string(),
                    }
                })?;

                let content = choice.message.content.clone().unwrap_or_default();
                let finish_reason = map_finish_reason(&choice.finish_reason);
                let usage = Some(TokenUsage {
                    prompt_tokens: response.usage.prompt_tokens,
                    completion_tokens: response.usage.completion_tokens,
                    total_tokens: response.usage.total_tokens,
                });
                let raw_tool_calls = choice
                    .message
                    .tool_calls
                    .as_ref()
                    .map(|calls| {
                        calls
                            .iter()
                            .map(|call| RawToolCallProposal {
                                tool_name: call.function.name.clone(),
                                arguments_json: call.function.arguments.clone(),
                            })
                            .collect()
                    })
                    .unwrap_or_default();

                debug!(
                    latency_ms = latency_ms,
                    finish_reason = ?finish_reason,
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
            if *cancel.borrow() {
                return Err(InferenceError::Cancelled {
                    message: "streaming inference cancelled prior to execution".to_string(),
                });
            }
            request.validate(self.config.max_image_bytes)?;
            let model = self.loaded_model()?;
            let timeout_secs = request
                .timeout_secs
                .unwrap_or(self.config.default_timeout_secs);
            let req_builder = build_request_async(request).await?;
            let (tx, rx) = mpsc::channel(STREAM_CHANNEL_CAPACITY);

            tokio::spawn(async move {
                let deadline = TokioInstant::now() + Duration::from_secs(timeout_secs);
                let mut stream = match execute_with_deadline_and_cancel(
                    async {
                        model.stream_chat_request(req_builder).await.map_err(|err| {
                            InferenceError::InferenceFailed {
                                message: err.to_string(),
                            }
                        })
                    },
                    deadline,
                    timeout_secs,
                    &mut cancel,
                )
                .await
                {
                    Ok(s) => s,
                    Err(err) => {
                        let _ = tx.send(Err(err)).await;
                        return;
                    }
                };

                let mut sent_final = false;
                loop {
                    let item = tokio::select! {
                        () = wait_for_cancel(&mut cancel) => {
                            let _ = tx
                                .send(Err(InferenceError::Cancelled {
                                    message: "streaming inference cancelled".to_string(),
                                }))
                                .await;
                            break;
                        }
                        next_item = tokio::time::timeout_at(deadline, stream.next()) => {
                            match next_item {
                                Ok(Some(item)) => item,
                                Ok(None) => break,
                                Err(_) => {
                                    let _ = tx
                                        .send(Err(InferenceError::Timeout {
                                            message: format!(
                                                "streaming inference exceeded overall deadline of {timeout_secs}s"
                                            ),
                                        }))
                                        .await;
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
                            let finish_reason =
                                choice.finish_reason.as_deref().map(map_finish_reason);
                            let is_final = finish_reason.is_some();
                            if is_final {
                                sent_final = true;
                            }
                            if tx
                                .send(Ok(InferenceStreamChunk {
                                    schema_version: CONTRACT_SCHEMA_VERSION,
                                    delta,
                                    finish_reason,
                                    is_final,
                                }))
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                        Response::InternalError(err) | Response::ValidationError(err) => {
                            error!(error = %err, "mistral.rs stream error");
                            let _ = tx
                                .send(Err(InferenceError::InferenceFailed {
                                    message: err.to_string(),
                                }))
                                .await;
                            break;
                        }
                        Response::ModelError(msg, _) => {
                            error!(error = %msg, "mistral.rs model stream error");
                            let _ = tx
                                .send(Err(InferenceError::InferenceFailed { message: msg }))
                                .await;
                            break;
                        }
                        Response::Done(_) => {
                            if !sent_final {
                                let _ = tx
                                    .send(Ok(InferenceStreamChunk {
                                        schema_version: CONTRACT_SCHEMA_VERSION,
                                        delta: String::new(),
                                        finish_reason: Some(FinishReason::Stop),
                                        is_final: true,
                                    }))
                                    .await;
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

async fn build_request_async(request: InferenceRequest) -> Result<RequestBuilder, InferenceError> {
    tokio::task::spawn_blocking(move || build_request(&request))
        .await
        .map_err(|err| InferenceError::InferenceFailed {
            message: format!("request preparation task failed: {err}"),
        })?
}

fn build_request(request: &InferenceRequest) -> Result<RequestBuilder, InferenceError> {
    let mut messages = MultimodalMessages::new();

    for msg in &request.messages {
        let role = match msg.role {
            InferenceRole::System => TextMessageRole::System,
            InferenceRole::User => TextMessageRole::User,
            InferenceRole::Assistant => TextMessageRole::Assistant,
        };

        if msg.images.is_empty() {
            messages = messages.add_message(role, msg.content.clone());
        } else {
            let mut decoded_images = Vec::with_capacity(msg.images.len());
            for img in &msg.images {
                let fmt = match img.format {
                    ImageFormat::Png => image::ImageFormat::Png,
                    ImageFormat::Jpeg => image::ImageFormat::Jpeg,
                    ImageFormat::Webp => image::ImageFormat::WebP,
                };
                let dynamic_img =
                    image::load_from_memory_with_format(&img.bytes, fmt).map_err(|err| {
                        InferenceError::InvalidRequest {
                            message: format!("failed to decode image attachment: {err}"),
                        }
                    })?;
                decoded_images.push(dynamic_img);
            }
            messages = messages.add_image_message(role, msg.content.clone(), decoded_images);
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

    let builder = RequestBuilder::from(messages).set_sampling(params);

    Ok(builder)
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
