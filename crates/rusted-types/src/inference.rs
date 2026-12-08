//! Shared, runtime-agnostic inference contracts for RUSTED AI.
//!
//! These types define the boundary between orchestration (`rusted-agent`),
//! inference (`rusted-inference`), and configuration (`rusted-app`) without
//! leaking `mistral.rs`-specific types into the rest of the workspace.

use crate::{CONTRACT_SCHEMA_VERSION, DomainError, TaskId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Default model repository ID per ADR-0002.
pub const DEFAULT_GEMMA4_MODEL_REPO: &str = "HauhauCS/Gemma4-12B-QAT-Uncensored-HauhauCS-Balanced";

/// Default main GGUF filename per `docs/research/MODEL_COMPATIBILITY.md`.
pub const DEFAULT_GEMMA4_GGUF_FILENAME: &str =
    "Gemma4-12B-QAT-Uncensored-HauhauCS-Balanced-Q4_K_M.gguf";

/// Default BF16 vision projector filename per `docs/research/MODEL_COMPATIBILITY.md`.
pub const DEFAULT_GEMMA4_MMPROJ_FILENAME: &str =
    "mmproj-Gemma4-12B-QAT-Uncensored-HauhauCS-Balanced-BF16.gguf";

/// Execution backend selected for local inference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InferenceBackendKind {
    /// CPU execution profile (default when CUDA is unavailable or unconfigured).
    Cpu,
    /// NVIDIA CUDA execution profile (requires `cuda` build feature and driver/toolkit).
    Cuda,
}

/// Role of a message in a multimodal chat request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InferenceRole {
    /// System instructions establishing agent behavior.
    System,
    /// User prompt or observation context.
    User,
    /// Assistant prior turn.
    Assistant,
}

/// Supported encoded image formats for vision input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageFormat {
    /// PNG image bytes (standard for guest screenshots).
    Png,
    /// JPEG image bytes.
    Jpeg,
    /// WebP image bytes.
    Webp,
}

/// Bounded image payload attached to an [`InferenceMessage`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageInput {
    /// Image encoding format.
    pub format: ImageFormat,
    /// Raw encoded image bytes.
    pub bytes: Vec<u8>,
}

impl ImageInput {
    /// Creates a new [`ImageInput`] after validating non-empty, bounded byte length.
    pub fn new(format: ImageFormat, bytes: Vec<u8>, max_bytes: usize) -> Result<Self, DomainError> {
        if bytes.is_empty() {
            return Err(DomainError::Invalid {
                message: "image input bytes must not be empty".to_string(),
            });
        }
        if bytes.len() > max_bytes {
            return Err(DomainError::Invalid {
                message: format!(
                    "image input size {} bytes exceeds limit of {} bytes",
                    bytes.len(),
                    max_bytes
                ),
            });
        }
        Ok(Self { format, bytes })
    }
}

/// A single text or multimodal message in an [`InferenceRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InferenceMessage {
    /// Message author role.
    pub role: InferenceRole,
    /// Text content of the message.
    pub content: String,
    /// Optional attached images (only valid for Gemma 4 multimodal user turns).
    #[serde(default)]
    pub images: Vec<ImageInput>,
}

impl InferenceMessage {
    /// Creates a text-only message.
    #[must_use]
    pub fn text(role: InferenceRole, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
            images: Vec::new(),
        }
    }

    /// Creates a multimodal message with attached images.
    #[must_use]
    pub fn with_images(
        role: InferenceRole,
        content: impl Into<String>,
        images: Vec<ImageInput>,
    ) -> Self {
        Self {
            role,
            content: content.into(),
            images,
        }
    }
}

/// Versioned sampling profile recorded with each inference run.
///
/// Defaults match the baseline profile documented in `docs/research/MODEL_COMPATIBILITY.md`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SamplingProfile {
    /// Stable identifier for this sampling configuration.
    pub profile_id: String,
    /// Sampling temperature (`>= 0.0`).
    pub temperature: f64,
    /// Top-k cutoff (`>= 1`).
    pub top_k: usize,
    /// Nucleus top-p (`0.0 < top_p <= 1.0`).
    pub top_p: f64,
    /// Min-p threshold (`0.0 <= min_p <= 1.0`).
    pub min_p: f64,
    /// Repetition penalty (`>= 1.0`).
    pub repeat_penalty: f32,
    /// Maximum generated completion tokens (`>= 1`).
    pub max_tokens: usize,
}

impl Default for SamplingProfile {
    fn default() -> Self {
        Self {
            profile_id: "gemma4-balanced-v1".to_string(),
            temperature: 0.6,
            top_k: 64,
            top_p: 0.9,
            min_p: 0.05,
            repeat_penalty: 1.1,
            max_tokens: 2048,
        }
    }
}

impl SamplingProfile {
    /// Validates all sampling parameter bounds.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.profile_id.trim().is_empty() {
            return Err(DomainError::Invalid {
                message: "sampling.profile_id must not be empty".to_string(),
            });
        }
        if !self.temperature.is_finite() || self.temperature < 0.0 || self.temperature > 2.0 {
            return Err(DomainError::Invalid {
                message: format!(
                    "sampling.temperature {} must be within [0.0, 2.0]",
                    self.temperature
                ),
            });
        }
        if self.top_k == 0 {
            return Err(DomainError::Invalid {
                message: "sampling.top_k must be at least 1".to_string(),
            });
        }
        if !self.top_p.is_finite() || self.top_p <= 0.0 || self.top_p > 1.0 {
            return Err(DomainError::Invalid {
                message: format!("sampling.top_p {} must be within (0.0, 1.0]", self.top_p),
            });
        }
        if !self.min_p.is_finite() || self.min_p < 0.0 || self.min_p > 1.0 {
            return Err(DomainError::Invalid {
                message: format!("sampling.min_p {} must be within [0.0, 1.0]", self.min_p),
            });
        }
        if !self.repeat_penalty.is_finite()
            || self.repeat_penalty < 1.0
            || self.repeat_penalty > 2.0
        {
            return Err(DomainError::Invalid {
                message: format!(
                    "sampling.repeat_penalty {} must be within [1.0, 2.0]",
                    self.repeat_penalty
                ),
            });
        }
        if self.max_tokens == 0 {
            return Err(DomainError::Invalid {
                message: "sampling.max_tokens must be at least 1".to_string(),
            });
        }
        Ok(())
    }
}

/// Typed inference request passed across the `rusted-agent` / `rusted-inference` boundary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InferenceRequest {
    /// Schema version of this request contract.
    pub schema_version: u32,
    /// Optional associated task identifier for tracing and audit correlation.
    pub task_id: Option<TaskId>,
    /// Ordered conversation turns.
    pub messages: Vec<InferenceMessage>,
    /// Named sampling profile for this request.
    pub sampling: SamplingProfile,
    /// Optional per-request execution deadline in seconds (`NFR-007`).
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

impl InferenceRequest {
    /// Creates a new versioned [`InferenceRequest`].
    #[must_use]
    pub fn new(
        task_id: Option<TaskId>,
        messages: Vec<InferenceMessage>,
        sampling: SamplingProfile,
    ) -> Self {
        Self {
            schema_version: CONTRACT_SCHEMA_VERSION,
            task_id,
            messages,
            sampling,
            timeout_secs: None,
        }
    }

    /// Attaches an explicit per-request timeout in seconds.
    #[must_use]
    pub const fn with_timeout_secs(mut self, timeout_secs: u64) -> Self {
        self.timeout_secs = Some(timeout_secs);
        self
    }

    /// Validates schema version, message non-emptiness, image size bounds, timeout, and sampling bounds.
    pub fn validate(&self, max_image_bytes: usize) -> Result<(), DomainError> {
        if self.schema_version != CONTRACT_SCHEMA_VERSION {
            return Err(DomainError::Invalid {
                message: format!(
                    "unsupported inference request schema_version {} (expected {CONTRACT_SCHEMA_VERSION})",
                    self.schema_version
                ),
            });
        }
        if matches!(self.timeout_secs, Some(0)) {
            return Err(DomainError::Invalid {
                message: "inference request timeout_secs must be greater than zero".to_string(),
            });
        }
        if self.messages.is_empty() {
            return Err(DomainError::Invalid {
                message: "inference request must contain at least one message".to_string(),
            });
        }
        for message in &self.messages {
            if message.content.trim().is_empty() && message.images.is_empty() {
                return Err(DomainError::Invalid {
                    message: "inference message must contain text or image input".to_string(),
                });
            }
            for img in &message.images {
                if img.bytes.is_empty() {
                    return Err(DomainError::Invalid {
                        message: "inference image attachment must not be empty".to_string(),
                    });
                }
                if img.bytes.len() > max_image_bytes {
                    return Err(DomainError::Invalid {
                        message: format!(
                            "inference image attachment {} bytes exceeds limit of {} bytes",
                            img.bytes.len(),
                            max_image_bytes
                        ),
                    });
                }
            }
        }
        self.sampling.validate()?;
        Ok(())
    }
}

/// Token accounting reported by the inference runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TokenUsage {
    /// Prompt tokens processed.
    pub prompt_tokens: usize,
    /// Completion tokens generated.
    pub completion_tokens: usize,
    /// Total tokens (`prompt_tokens + completion_tokens`).
    pub total_tokens: usize,
}

/// Reason generation terminated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinishReason {
    /// Model emitted an end-of-sequence or stop token.
    Stop,
    /// Generation reached `max_tokens`.
    Length,
    /// Model emitted a tool-call sequence.
    ToolCalls,
    /// Generation terminated due to an error.
    Error,
    /// Runtime-reported reason not in the standard set.
    Other(String),
}

/// Untrusted raw tool-call proposal emitted via runtime native tool-call fields.
///
/// Must still be parsed and validated into [`ToolProposal`] and authorized by `rusted-policy`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawToolCallProposal {
    /// Name of the tool proposed by the model.
    pub tool_name: String,
    /// Raw JSON argument payload emitted by the model.
    pub arguments_json: String,
}

/// Completed inference response returned by `rusted-inference`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InferenceResponse {
    /// Schema version of this response contract.
    pub schema_version: u32,
    /// Sampling profile identifier used for generation.
    pub profile_id: String,
    /// Generated assistant text.
    pub content: String,
    /// Termination reason.
    pub finish_reason: FinishReason,
    /// Optional token usage counters.
    pub usage: Option<TokenUsage>,
    /// Wall-clock generation latency in milliseconds.
    pub latency_ms: u64,
    /// Untrusted native tool-call proposals emitted by the runtime (if any).
    #[serde(default)]
    pub raw_tool_calls: Vec<RawToolCallProposal>,
}

/// Incremental streaming token/text chunk emitted during streaming inference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InferenceStreamChunk {
    /// Schema version of this chunk contract.
    pub schema_version: u32,
    /// Incremental text delta.
    pub delta: String,
    /// Present on the final chunk if generation finished.
    pub finish_reason: Option<FinishReason>,
    /// True when this is the terminal chunk of the stream.
    pub is_final: bool,
}

/// Current load and artifact identity status of the local Gemma 4 model/projector pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelLoadStatus {
    /// Schema version of this status contract.
    pub schema_version: u32,
    /// Whether the model and projector are currently loaded in memory.
    pub loaded: bool,
    /// Configured execution backend.
    pub backend: InferenceBackendKind,
    /// Configured main GGUF path.
    pub model_path: String,
    /// Configured BF16 vision projector path.
    pub mmproj_path: String,
    /// Optional load duration in milliseconds when loaded.
    pub load_time_ms: Option<u64>,
}

/// Structured tool proposal parsed from untrusted model output.
///
/// This is a *proposal* only; `rusted-policy` must authorize before any tool executes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolProposal {
    /// Schema version of the tool proposal contract.
    pub schema_version: u32,
    /// Name of the requested tool.
    pub tool_name: String,
    /// Typed JSON argument map for the requested tool.
    pub arguments: BTreeMap<String, serde_json::Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampling_profile_defaults_match_compatibility_baseline() -> Result<(), DomainError> {
        let profile = SamplingProfile::default();
        profile.validate()?;
        assert_eq!(profile.profile_id, "gemma4-balanced-v1");
        assert!((profile.temperature - 0.6).abs() < f64::EPSILON);
        assert_eq!(profile.top_k, 64);
        assert!((profile.top_p - 0.9).abs() < f64::EPSILON);
        assert!((profile.min_p - 0.05).abs() < f64::EPSILON);
        assert!((profile.repeat_penalty - 1.1).abs() < f32::EPSILON);
        assert_eq!(profile.max_tokens, 2048);
        Ok(())
    }

    #[test]
    fn sampling_profile_rejects_out_of_range_values() {
        let bad_temp = SamplingProfile {
            temperature: -0.1,
            ..Default::default()
        };
        assert!(matches!(
            bad_temp.validate(),
            Err(DomainError::Invalid { .. })
        ));

        let bad_top_p = SamplingProfile {
            top_p: 0.0,
            ..Default::default()
        };
        assert!(matches!(
            bad_top_p.validate(),
            Err(DomainError::Invalid { .. })
        ));

        let bad_repeat = SamplingProfile {
            repeat_penalty: 0.9,
            ..Default::default()
        };
        assert!(matches!(
            bad_repeat.validate(),
            Err(DomainError::Invalid { .. })
        ));
    }

    #[test]
    fn inference_request_validates_messages_and_image_limits() -> Result<(), DomainError> {
        let empty_req = InferenceRequest::new(None, Vec::new(), SamplingProfile::default());
        assert!(matches!(
            empty_req.validate(1024),
            Err(DomainError::Invalid { .. })
        ));

        let oversized = ImageInput::new(ImageFormat::Png, vec![1, 2, 3, 4], 2);
        assert!(matches!(oversized, Err(DomainError::Invalid { .. })));

        let img = ImageInput::new(ImageFormat::Png, vec![1, 2, 3], 1024)?;
        let req = InferenceRequest::new(
            Some(TaskId::new("task-1")?),
            vec![InferenceMessage::with_images(
                InferenceRole::User,
                "Describe the desktop.",
                vec![img],
            )],
            SamplingProfile::default(),
        );
        req.validate(1024)?;
        Ok(())
    }

    #[test]
    fn inference_contracts_roundtrip_json() -> Result<(), Box<dyn std::error::Error>> {
        let req = InferenceRequest::new(
            Some(TaskId::new("task-42")?),
            vec![InferenceMessage::text(InferenceRole::User, "Hello")],
            SamplingProfile::default(),
        );
        let json = serde_json::to_string(&req)?;
        let decoded: InferenceRequest = serde_json::from_str(&json)?;
        assert_eq!(decoded, req);

        let resp = InferenceResponse {
            schema_version: CONTRACT_SCHEMA_VERSION,
            profile_id: "gemma4-balanced-v1".to_string(),
            content: "Ready".to_string(),
            finish_reason: FinishReason::Stop,
            usage: Some(TokenUsage {
                prompt_tokens: 10,
                completion_tokens: 2,
                total_tokens: 12,
            }),
            latency_ms: 15,
            raw_tool_calls: Vec::new(),
        };
        let resp_json = serde_json::to_string(&resp)?;
        let decoded_resp: InferenceResponse = serde_json::from_str(&resp_json)?;
        assert_eq!(decoded_resp, resp);
        Ok(())
    }
}
