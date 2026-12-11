//! Shared, runtime-agnostic inference contracts for RUSTED AI.
//!
//! These types define the boundary between orchestration (`rusted-agent`),
//! inference (`rusted-inference`), and configuration (`rusted-app`) without
//! leaking `mistral.rs`-specific types into the rest of the workspace.

use crate::{CONTRACT_SCHEMA_VERSION, DomainError, TaskId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Default upstream model repository ID per ADR-0002 (addendum 2026-12-08).
pub const DEFAULT_GEMMA4_MODEL_REPO: &str = "google/gemma-4-E2B-it";

/// Default GGUF weights/projector repository ID per `docs/research/MODEL_COMPATIBILITY.md`.
pub const DEFAULT_GEMMA4_GGUF_REPO: &str = "lmstudio-community/gemma-4-E2B-it-GGUF";

/// Default main GGUF filename per `docs/research/MODEL_COMPATIBILITY.md`.
pub const DEFAULT_GEMMA4_GGUF_FILENAME: &str = "gemma-4-E2B-it-Q4_K_M.gguf";

/// Default BF16 vision projector filename per `docs/research/MODEL_COMPATIBILITY.md`.
pub const DEFAULT_GEMMA4_MMPROJ_FILENAME: &str = "mmproj-gemma-4-E2B-it-BF16.gguf";

/// Maximum permitted inference request or default timeout in seconds (1 hour).
pub const MAX_INFERENCE_TIMEOUT_SECS: u64 = 3_600;

/// Default maximum decoded image width or height in pixels.
pub const DEFAULT_MAX_IMAGE_DIMENSION: u32 = 8_192;

/// Default maximum decoded image pixel buffer allocation in bytes (128 MiB).
pub const DEFAULT_MAX_DECODED_IMAGE_BYTES: u64 = 128 * 1024 * 1024;

/// Default bounded streaming output channel capacity.
pub const DEFAULT_STREAM_CHANNEL_CAPACITY: usize = 64;

/// Maximum permitted tool identifier length in bytes.
pub const MAX_TOOL_NAME_LEN: usize = 128;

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
    /// Result returned by an externally authorized tool invocation.
    Tool,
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
    /// Native tool calls attached to an assistant message.
    #[serde(default)]
    pub tool_calls: Vec<InferenceToolCall>,
    /// Call identifier for a tool-result message.
    #[serde(default)]
    pub tool_call_id: Option<String>,
}

/// Runtime-neutral assistant tool-call message retained for the next inference turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InferenceToolCall {
    /// Tool call identifier returned by the inference runtime.
    pub id: String,
    /// Tool function name.
    pub name: String,
    /// Original JSON arguments string returned by the runtime.
    pub arguments_json: String,
}

impl InferenceMessage {
    /// Creates a text-only message.
    #[must_use]
    pub fn text(role: InferenceRole, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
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
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }

    /// Creates an assistant message containing native tool calls.
    #[must_use]
    pub fn assistant_tool_calls(
        content: impl Into<String>,
        tool_calls: Vec<InferenceToolCall>,
    ) -> Self {
        Self {
            role: InferenceRole::Assistant,
            content: content.into(),
            images: Vec::new(),
            tool_calls,
            tool_call_id: None,
        }
    }

    /// Creates a tool-result message linked to the originating native tool call.
    #[must_use]
    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: InferenceRole::Tool,
            content: content.into(),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: Some(tool_call_id.into()),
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

/// Typed schema definition for a tool exposed to the model as a proposal target.
///
/// Providing [`ToolDefinition`]s informs prompt/grammar formatting only. It never registers
/// callbacks or grants execution authority; `rusted-policy` remains the sole authorizer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolDefinition {
    /// Unique ASCII identifier for the tool (`[A-Za-z0-9_-]+`).
    pub name: String,
    /// Concise description of the tool's purpose and boundary.
    pub description: String,
    /// JSON Schema object (`{"type": "object", ...}`) defining expected arguments.
    pub parameters_schema: serde_json::Value,
    /// Optional flag requesting strict schema-constrained argument generation.
    #[serde(default)]
    pub strict: Option<bool>,
}

impl ToolDefinition {
    /// Creates a new [`ToolDefinition`].
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        parameters_schema: serde_json::Value,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            parameters_schema,
            strict: None,
        }
    }

    /// Sets the optional `strict` schema-enforcement flag.
    #[must_use]
    pub const fn with_strict(mut self, strict: bool) -> Self {
        self.strict = Some(strict);
        self
    }

    /// Validates tool identifier syntax, description presence, and JSON-object parameter schema.
    pub fn validate(&self) -> Result<(), DomainError> {
        let name = self.name.as_str();
        if name.is_empty() || name.len() > MAX_TOOL_NAME_LEN {
            return Err(DomainError::Invalid {
                message: format!(
                    "tool definition name must be 1..={MAX_TOOL_NAME_LEN} bytes (got {})",
                    name.len()
                ),
            });
        }
        if !name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
        {
            return Err(DomainError::Invalid {
                message: format!(
                    "tool definition name '{name}' must contain only ASCII alphanumeric, '_', or '-' characters"
                ),
            });
        }
        if self.description.trim().is_empty() {
            return Err(DomainError::Invalid {
                message: format!("tool definition '{name}' description must not be empty"),
            });
        }
        let Some(schema_obj) = self.parameters_schema.as_object() else {
            return Err(DomainError::Invalid {
                message: format!(
                    "tool definition '{name}' parameters_schema must be a JSON object"
                ),
            });
        };
        if let Some(schema_type) = schema_obj.get("type")
            && schema_type.as_str() != Some("object")
        {
            return Err(DomainError::Invalid {
                message: format!(
                    "tool definition '{name}' parameters_schema root \"type\" must be \"object\""
                ),
            });
        }
        Ok(())
    }
}

/// Policy controlling whether the model may or must propose tool calls for a request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolChoiceMode {
    /// Disallow tool calls for this request.
    None,
    /// Allow the model to emit text or propose declared tools.
    Auto,
    /// Require the model to propose at least one declared tool.
    Required,
    /// Force selection of a specific tool declared in [`InferenceRequest::tools`].
    Named(String),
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
    /// Optional typed tool definitions offered as untrusted proposal targets.
    #[serde(default)]
    pub tools: Vec<ToolDefinition>,
    /// Optional tool-selection mode governing [`Self::tools`].
    #[serde(default)]
    pub tool_choice: Option<ToolChoiceMode>,
    /// Optional per-request extended-thinking override (`None` preserves runtime default).
    #[serde(default)]
    pub enable_thinking: Option<bool>,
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
            tools: Vec::new(),
            tool_choice: None,
            enable_thinking: None,
        }
    }

    /// Attaches an explicit per-request timeout in seconds.
    #[must_use]
    pub const fn with_timeout_secs(mut self, timeout_secs: u64) -> Self {
        self.timeout_secs = Some(timeout_secs);
        self
    }

    /// Attaches typed tool definitions to the request.
    #[must_use]
    pub fn with_tools(mut self, tools: Vec<ToolDefinition>) -> Self {
        self.tools = tools;
        self
    }

    /// Attaches an explicit [`ToolChoiceMode`] to the request.
    #[must_use]
    pub fn with_tool_choice(mut self, tool_choice: ToolChoiceMode) -> Self {
        self.tool_choice = Some(tool_choice);
        self
    }

    /// Explicitly enables or disables extended thinking (`None` preserves runtime default).
    #[must_use]
    pub const fn with_enable_thinking(mut self, enable_thinking: bool) -> Self {
        self.enable_thinking = Some(enable_thinking);
        self
    }

    /// Returns the effective allowlist of tool names permitted as native tool calls for this request.
    #[must_use]
    pub fn effective_allowed_tool_names(&self) -> Vec<&str> {
        match &self.tool_choice {
            Some(ToolChoiceMode::None) => Vec::new(),
            Some(ToolChoiceMode::Named(target)) => self
                .tools
                .iter()
                .filter(|tool| tool.name == *target)
                .map(|tool| tool.name.as_str())
                .collect(),
            Some(ToolChoiceMode::Auto | ToolChoiceMode::Required) | None => {
                self.tools.iter().map(|tool| tool.name.as_str()).collect()
            }
        }
    }

    /// Validates schema version, message non-emptiness, image size bounds, timeout, tool schemas, and sampling bounds.
    pub fn validate(&self, max_image_bytes: usize) -> Result<(), DomainError> {
        if self.schema_version != CONTRACT_SCHEMA_VERSION {
            return Err(DomainError::Invalid {
                message: format!(
                    "unsupported inference request schema_version {} (expected {CONTRACT_SCHEMA_VERSION})",
                    self.schema_version
                ),
            });
        }
        if let Some(timeout_secs) = self.timeout_secs {
            if timeout_secs == 0 {
                return Err(DomainError::Invalid {
                    message: "inference request timeout_secs must be greater than zero".to_string(),
                });
            }
            if timeout_secs > MAX_INFERENCE_TIMEOUT_SECS {
                return Err(DomainError::Invalid {
                    message: format!(
                        "inference request timeout_secs {timeout_secs} exceeds maximum allowed {MAX_INFERENCE_TIMEOUT_SECS}s"
                    ),
                });
            }
        }
        if self.messages.is_empty() {
            return Err(DomainError::Invalid {
                message: "inference request must contain at least one message".to_string(),
            });
        }
        for message in &self.messages {
            match message.role {
                InferenceRole::Tool => {
                    if message
                        .tool_call_id
                        .as_deref()
                        .is_none_or(|id| id.trim().is_empty())
                        || !message.tool_calls.is_empty()
                        || !message.images.is_empty()
                    {
                        return Err(DomainError::Invalid {
                            message:
                                "tool message must have a tool_call_id and no call/image metadata"
                                    .to_string(),
                        });
                    }
                }
                InferenceRole::Assistant => {
                    if message.tool_call_id.is_some()
                        || message.tool_calls.iter().any(|call| {
                            call.id.trim().is_empty()
                                || call.name.trim().is_empty()
                                || call.arguments_json.trim().is_empty()
                        })
                    {
                        return Err(DomainError::Invalid {
                            message: "assistant tool-call metadata is incomplete".to_string(),
                        });
                    }
                }
                InferenceRole::System | InferenceRole::User => {
                    if message.tool_call_id.is_some() || !message.tool_calls.is_empty() {
                        return Err(DomainError::Invalid {
                            message: "tool-call metadata is only valid on assistant/tool messages"
                                .to_string(),
                        });
                    }
                }
            }
            let empty_native_tool_call =
                message.role == InferenceRole::Assistant && !message.tool_calls.is_empty();
            if message.content.trim().is_empty()
                && message.images.is_empty()
                && !empty_native_tool_call
            {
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

        let mut seen_tools = BTreeSet::new();
        for tool in &self.tools {
            tool.validate()?;
            if !seen_tools.insert(tool.name.as_str()) {
                return Err(DomainError::Invalid {
                    message: format!("duplicate tool definition name '{}'", tool.name),
                });
            }
        }

        match &self.tool_choice {
            Some(ToolChoiceMode::Required) if self.tools.is_empty() => {
                return Err(DomainError::Invalid {
                    message: "tool_choice 'required' requires at least one tool definition"
                        .to_string(),
                });
            }
            Some(ToolChoiceMode::Named(name)) => {
                if name.trim().is_empty() {
                    return Err(DomainError::Invalid {
                        message: "tool_choice named target must not be empty".to_string(),
                    });
                }
                if !seen_tools.contains(name.as_str()) {
                    return Err(DomainError::Invalid {
                        message: format!("tool_choice references undeclared tool '{name}'"),
                    });
                }
            }
            _ => {}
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
    /// Optional runtime-assigned tool-call identifier.
    #[serde(default)]
    pub id: Option<String>,
    /// Optional zero-based call index within the response.
    #[serde(default)]
    pub index: Option<usize>,
    /// Name of the tool proposed by the model.
    pub tool_name: String,
    /// Raw JSON argument payload emitted by the model.
    pub arguments_json: String,
}

impl RawToolCallProposal {
    /// Creates a new [`RawToolCallProposal`] without runtime call metadata.
    #[must_use]
    pub fn new(tool_name: impl Into<String>, arguments_json: impl Into<String>) -> Self {
        Self {
            id: None,
            index: None,
            tool_name: tool_name.into(),
            arguments_json: arguments_json.into(),
        }
    }
}

/// Incremental native tool-call delta emitted during streaming inference.
///
/// Arguments may arrive fragmented across multiple [`InferenceStreamChunk`] items sharing the
/// same `index` before stream finalization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCallDelta {
    /// Zero-based tool-call slot index used to reassemble fragmented deltas.
    pub index: usize,
    /// Optional runtime-assigned tool-call identifier.
    #[serde(default)]
    pub id: Option<String>,
    /// Optional tool name (typically emitted on the first delta for `index`).
    #[serde(default)]
    pub tool_name: Option<String>,
    /// Incremental raw JSON argument fragment.
    #[serde(default)]
    pub arguments_delta: String,
}

/// Structured tool proposal parsed from untrusted model output.
///
/// This is a *proposal* only; `rusted-policy` must authorize before any tool executes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolProposal {
    /// Schema version of the tool proposal contract.
    pub schema_version: u32,
    /// Name of the requested tool.
    pub tool_name: String,
    /// Typed JSON argument map for the requested tool.
    pub arguments: BTreeMap<String, serde_json::Value>,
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
    /// Schema- and allowlist-validated untrusted tool proposals (still gated by `rusted-policy`).
    #[serde(default)]
    pub tool_proposals: Vec<ToolProposal>,
}

/// Incremental streaming token/text/tool-call chunk emitted during streaming inference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InferenceStreamChunk {
    /// Schema version of this chunk contract.
    pub schema_version: u32,
    /// Incremental text delta.
    pub delta: String,
    /// Incremental native tool-call fragments observed in this chunk.
    #[serde(default)]
    pub tool_call_deltas: Vec<ToolCallDelta>,
    /// Reassembled untrusted native tool-call proposals populated on the terminal chunk.
    #[serde(default)]
    pub completed_tool_calls: Vec<RawToolCallProposal>,
    /// Allowlist- and JSON-object-validated untrusted tool proposals populated on the terminal chunk.
    #[serde(default)]
    pub tool_proposals: Vec<ToolProposal>,
    /// Optional token usage counters when reported by the runtime on the terminal chunk.
    #[serde(default)]
    pub usage: Option<TokenUsage>,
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
    fn inference_request_validates_messages_timeouts_and_image_limits() -> Result<(), DomainError> {
        let empty_req = InferenceRequest::new(None, Vec::new(), SamplingProfile::default());
        assert!(matches!(
            empty_req.validate(1024),
            Err(DomainError::Invalid { .. })
        ));

        let zero_timeout = InferenceRequest::new(
            None,
            vec![InferenceMessage::text(InferenceRole::User, "hi")],
            SamplingProfile::default(),
        )
        .with_timeout_secs(0);
        assert!(matches!(
            zero_timeout.validate(1024),
            Err(DomainError::Invalid { .. })
        ));

        let huge_timeout = InferenceRequest::new(
            None,
            vec![InferenceMessage::text(InferenceRole::User, "hi")],
            SamplingProfile::default(),
        )
        .with_timeout_secs(MAX_INFERENCE_TIMEOUT_SECS + 1);
        assert!(matches!(
            huge_timeout.validate(1024),
            Err(DomainError::Invalid { .. })
        ));

        let extreme_timeout = InferenceRequest::new(
            None,
            vec![InferenceMessage::text(InferenceRole::User, "hi")],
            SamplingProfile::default(),
        )
        .with_timeout_secs(u64::MAX);
        assert!(matches!(
            extreme_timeout.validate(1024),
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
        )
        .with_timeout_secs(MAX_INFERENCE_TIMEOUT_SECS);
        req.validate(1024)?;
        Ok(())
    }

    #[test]
    fn tool_definitions_and_tool_choice_validate_strictly() -> Result<(), DomainError> {
        let screenshot_tool = ToolDefinition::new(
            "guest_screenshot",
            "Captures the Ubuntu guest desktop display.",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "display": { "type": "integer", "minimum": 0 }
                },
                "required": ["display"]
            }),
        )
        .with_strict(true);
        screenshot_tool.validate()?;

        let req = InferenceRequest::new(
            None,
            vec![InferenceMessage::text(
                InferenceRole::User,
                "Observe screen",
            )],
            SamplingProfile::default(),
        )
        .with_tools(vec![screenshot_tool.clone()])
        .with_tool_choice(ToolChoiceMode::Named("guest_screenshot".to_string()));
        req.validate(1024)?;
        assert_eq!(req.effective_allowed_tool_names(), vec!["guest_screenshot"]);

        // Invalid tool name characters
        let bad_name = ToolDefinition::new(
            "guest shell; rm -rf /",
            "invalid name",
            serde_json::json!({"type": "object"}),
        );
        assert!(matches!(
            bad_name.validate(),
            Err(DomainError::Invalid { .. })
        ));

        // Empty description
        let bad_desc =
            ToolDefinition::new("guest_shell", "   ", serde_json::json!({"type": "object"}));
        assert!(matches!(
            bad_desc.validate(),
            Err(DomainError::Invalid { .. })
        ));

        // Non-object JSON schema
        let bad_schema_scalar =
            ToolDefinition::new("guest_shell", "Run guest cmd", serde_json::json!("string"));
        assert!(matches!(
            bad_schema_scalar.validate(),
            Err(DomainError::Invalid { .. })
        ));

        let bad_schema_type = ToolDefinition::new(
            "guest_shell",
            "Run guest cmd",
            serde_json::json!({"type": "array"}),
        );
        assert!(matches!(
            bad_schema_type.validate(),
            Err(DomainError::Invalid { .. })
        ));

        // Duplicate tool names
        let dup_req = InferenceRequest::new(
            None,
            vec![InferenceMessage::text(InferenceRole::User, "dup")],
            SamplingProfile::default(),
        )
        .with_tools(vec![screenshot_tool.clone(), screenshot_tool.clone()]);
        assert!(matches!(
            dup_req.validate(1024),
            Err(DomainError::Invalid { .. })
        ));

        // Required choice without tools
        let required_empty = InferenceRequest::new(
            None,
            vec![InferenceMessage::text(InferenceRole::User, "req")],
            SamplingProfile::default(),
        )
        .with_tool_choice(ToolChoiceMode::Required);
        assert!(matches!(
            required_empty.validate(1024),
            Err(DomainError::Invalid { .. })
        ));

        // Named choice referencing undeclared tool
        let undeclared_choice = InferenceRequest::new(
            None,
            vec![InferenceMessage::text(InferenceRole::User, "named")],
            SamplingProfile::default(),
        )
        .with_tools(vec![screenshot_tool])
        .with_tool_choice(ToolChoiceMode::Named("host_shell".to_string()));
        assert!(matches!(
            undeclared_choice.validate(1024),
            Err(DomainError::Invalid { .. })
        ));

        Ok(())
    }

    #[test]
    fn inference_contracts_roundtrip_json() -> Result<(), Box<dyn std::error::Error>> {
        let tool = ToolDefinition::new(
            "guest_screenshot",
            "Capture guest screen",
            serde_json::json!({"type": "object", "properties": {}}),
        );
        let req = InferenceRequest::new(
            Some(TaskId::new("task-42")?),
            vec![InferenceMessage::text(InferenceRole::User, "Hello")],
            SamplingProfile::default(),
        )
        .with_tools(vec![tool])
        .with_tool_choice(ToolChoiceMode::Auto);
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
            tool_proposals: Vec::new(),
        };
        let resp_json = serde_json::to_string(&resp)?;
        let decoded_resp: InferenceResponse = serde_json::from_str(&resp_json)?;
        assert_eq!(decoded_resp, resp);
        Ok(())
    }

    #[test]
    fn inference_request_enable_thinking_roundtrips_and_defaults_backward_compatibly()
    -> Result<(), Box<dyn std::error::Error>> {
        let base = InferenceRequest::new(
            None,
            vec![InferenceMessage::text(InferenceRole::User, "Ping")],
            SamplingProfile::default(),
        );
        assert_eq!(base.enable_thinking, None);

        for (expected, req) in [
            (None, base.clone()),
            (Some(false), base.clone().with_enable_thinking(false)),
            (Some(true), base.with_enable_thinking(true)),
        ] {
            assert_eq!(req.enable_thinking, expected);
            let json = serde_json::to_string(&req)?;
            let decoded: InferenceRequest = serde_json::from_str(&json)?;
            assert_eq!(decoded.enable_thinking, expected);
            assert_eq!(decoded, req);
        }

        // Legacy payload omitting `enable_thinking` must deserialize as `None`.
        let legacy_json = serde_json::json!({
            "schema_version": CONTRACT_SCHEMA_VERSION,
            "task_id": null,
            "messages": [{"role": "user", "content": "Legacy"}],
            "sampling": SamplingProfile::default()
        });
        let legacy_decoded: InferenceRequest = serde_json::from_value(legacy_json)?;
        assert_eq!(legacy_decoded.enable_thinking, None);
        Ok(())
    }
}
