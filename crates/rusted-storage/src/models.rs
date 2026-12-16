//! Pure-Rust persistence models, validated metadata types, and secret-hygiene helpers.

use crate::error::StorageError;
use rusted_types::{
    ApprovalDecision, ApprovalRequest, PlanStepId, TaskAuditEvent, TaskId, TaskPlan, TaskState,
    ToolExecutionResult,
};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Maximum character length of an [`ArtifactId`].
pub const MAX_ARTIFACT_ID_LEN: usize = 64;

/// Runtime configuration fingerprint recorded with each persisted task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeFingerprint {
    /// Model identifier used for reasoning and visual perception.
    pub model_id: String,
    /// Sampling profile identifier.
    pub sampling_profile_id: String,
    /// Isolated guest VM profile identifier.
    pub vm_profile_id: String,
}

impl RuntimeFingerprint {
    /// Validates that all fingerprint identifiers are non-empty.
    pub fn validate(&self) -> Result<(), StorageError> {
        if self.model_id.trim().is_empty() {
            return Err(StorageError::InvalidData {
                message: "runtime_fingerprint.model_id must not be empty".to_string(),
            });
        }
        if self.sampling_profile_id.trim().is_empty() {
            return Err(StorageError::InvalidData {
                message: "runtime_fingerprint.sampling_profile_id must not be empty".to_string(),
            });
        }
        if self.vm_profile_id.trim().is_empty() {
            return Err(StorageError::InvalidData {
                message: "runtime_fingerprint.vm_profile_id must not be empty".to_string(),
            });
        }
        Ok(())
    }
}

/// Durable task record owned by `rusted-storage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PersistedTask {
    /// Unique task identifier.
    pub task_id: TaskId,
    /// User-supplied task objective.
    pub objective: String,
    /// Current authoritative lifecycle state.
    pub state: TaskState,
    /// Optional validated execution plan attached to the task.
    pub plan: Option<TaskPlan>,
    /// Optional workspace grant identifier associated with the task.
    pub workspace_grant_id: Option<String>,
    /// UTC epoch seconds when the task was created.
    pub created_at_epoch_secs: u64,
    /// UTC epoch seconds when the task was last updated.
    pub updated_at_epoch_secs: u64,
    /// Optional concise terminal summary recorded on completion or failure.
    pub terminal_summary: Option<String>,
    /// Deterministic runtime fingerprint for reproducibility and recovery.
    pub runtime_fingerprint: RuntimeFingerprint,
}

impl PersistedTask {
    /// Validates structural invariants and secret hygiene on this task record.
    pub fn validate(&self) -> Result<(), StorageError> {
        if self.objective.trim().is_empty() {
            return Err(StorageError::InvalidData {
                message: "task objective must not be empty".to_string(),
            });
        }
        if self.updated_at_epoch_secs < self.created_at_epoch_secs {
            return Err(StorageError::InvalidData {
                message: "updated_at_epoch_secs must be >= created_at_epoch_secs".to_string(),
            });
        }
        self.runtime_fingerprint.validate()?;
        if let Some(plan) = &self.plan {
            plan.validate()?;
            if plan.task_id != self.task_id {
                return Err(StorageError::InvalidData {
                    message: format!(
                        "plan task_id '{}' does not match task '{}'",
                        plan.task_id, self.task_id
                    ),
                });
            }
        }
        if let Some(summary) = &self.terminal_summary {
            validate_no_secrets(summary, "terminal_summary")?;
        }
        Ok(())
    }
}

/// Filter parameters for querying persisted tasks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskListFilter {
    /// Optional set of lifecycle states to include; `None` matches all states.
    pub states: Option<Vec<TaskState>>,
    /// Optional maximum number of tasks to return.
    pub limit: Option<usize>,
    /// Optional pagination offset.
    pub offset: Option<usize>,
}

/// Persisted approval entry combining the original request and optional resolution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PersistedApproval {
    /// Original approval request bound to a specific task and step.
    pub request: ApprovalRequest,
    /// Recorded operator or timeout decision, or `None` while pending.
    pub decision: Option<ApprovalDecision>,
    /// Optional non-secret reviewer note.
    pub reviewer_note: Option<String>,
    /// UTC epoch seconds when the pending approval was recorded.
    pub created_at_epoch_secs: u64,
    /// UTC epoch seconds when the approval was resolved, if resolved.
    pub resolved_at_epoch_secs: Option<u64>,
}

/// Validated identifier for a persisted artifact.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ArtifactId(String);

impl ArtifactId {
    /// Creates a validated [`ArtifactId`] containing ASCII alphanumeric, `-`, or `_`.
    pub fn new(raw: impl Into<String>) -> Result<Self, StorageError> {
        let value = raw.into();
        if value.is_empty() || value.len() > MAX_ARTIFACT_ID_LEN {
            return Err(StorageError::InvalidData {
                message: format!("artifact_id must be 1..={MAX_ARTIFACT_ID_LEN} characters"),
            });
        }
        if !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        {
            return Err(StorageError::InvalidData {
                message: "artifact_id must contain only ASCII alphanumeric, '-', or '_' characters"
                    .to_string(),
            });
        }
        Ok(Self(value))
    }

    /// Returns the underlying identifier string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ArtifactId {
    type Error = StorageError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<ArtifactId> for String {
    fn from(value: ArtifactId) -> Self {
        value.0
    }
}

impl fmt::Display for ArtifactId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Classification of an external artifact whose bytes live in the controlled artifact directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    /// Guest display screenshot stored on disk outside SQLite.
    Screenshot,
    /// Guest execution or system log file.
    GuestLog,
    /// Serialized workspace staging or copy-back manifest.
    WorkspaceManifest,
    /// Large tool output offloaded to an artifact file.
    ToolOutput,
    /// Any other bounded task artifact.
    Other,
}

/// Validated 64-character lowercase hexadecimal SHA-256 digest.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Sha256Hex(String);

impl Sha256Hex {
    /// Validates and constructs a [`Sha256Hex`] digest.
    pub fn new(raw: impl Into<String>) -> Result<Self, StorageError> {
        let value = raw.into();
        if value.len() != 64 {
            return Err(StorageError::InvalidData {
                message: "sha256_hex must be exactly 64 hexadecimal characters".to_string(),
            });
        }
        if !value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(StorageError::InvalidData {
                message: "sha256_hex must contain only lowercase hexadecimal digits".to_string(),
            });
        }
        Ok(Self(value))
    }

    /// Returns the 64-character lowercase hex string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Sha256Hex {
    type Error = StorageError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<Sha256Hex> for String {
    fn from(value: Sha256Hex) -> Self {
        value.0
    }
}

impl fmt::Display for Sha256Hex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Metadata for an artifact stored on disk (path + SHA-256 + byte length, never raw bytes).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactMetadata {
    /// Unique artifact identifier.
    pub artifact_id: ArtifactId,
    /// Owning task identifier.
    pub task_id: TaskId,
    /// Optional plan step that produced the artifact.
    pub step_id: Option<PlanStepId>,
    /// Logical artifact kind.
    pub kind: ArtifactKind,
    /// Relative path within the controlled artifact directory (no `..` or leading `/`).
    pub relative_path: String,
    /// MIME media type (e.g. `image/png`, `text/plain`).
    pub media_type: String,
    /// Lowercase SHA-256 hex digest of the artifact bytes on disk.
    pub sha256_hex: Sha256Hex,
    /// Exact byte length of the artifact file on disk.
    pub byte_len: u64,
    /// UTC epoch seconds when the artifact was registered.
    pub created_at_epoch_secs: u64,
}

impl ArtifactMetadata {
    /// Validates artifact metadata invariants, ensuring safe relative paths and non-empty fields.
    pub fn validate(&self) -> Result<(), StorageError> {
        ArtifactId::new(self.artifact_id.as_str())?;
        Sha256Hex::new(self.sha256_hex.as_str())?;
        validate_relative_artifact_path(&self.relative_path)?;
        if self.media_type.trim().is_empty() {
            return Err(StorageError::InvalidData {
                message: "artifact media_type must not be empty".to_string(),
            });
        }
        Ok(())
    }
}

/// Persisted tool invocation outcome record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolInvocationRecord {
    /// Unique invocation identifier.
    pub invocation_id: String,
    /// Owning task identifier.
    pub task_id: TaskId,
    /// Structured tool execution result.
    pub result: ToolExecutionResult,
    /// UTC epoch seconds when the tool invocation was recorded.
    pub recorded_at_epoch_secs: u64,
}

impl ToolInvocationRecord {
    /// Validates tool invocation invariants and secret hygiene.
    pub fn validate(&self) -> Result<(), StorageError> {
        if self.invocation_id.trim().is_empty() {
            return Err(StorageError::InvalidData {
                message: "invocation_id must not be empty".to_string(),
            });
        }
        validate_no_secrets(&self.result.summary, "tool_invocation.summary")?;
        if let Some(observed) = &self.result.observed_state {
            validate_no_secrets(observed, "tool_invocation.observed_state")?;
        }
        Ok(())
    }
}

/// Persisted crash/restart recovery record for an interrupted task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecoveryRecord {
    /// Unique recovery record identifier.
    pub recovery_id: String,
    /// Task identifier undergoing recovery.
    pub task_id: TaskId,
    /// Optional interrupted plan step identifier.
    pub step_id: Option<PlanStepId>,
    /// Task state observed before recovery.
    pub prior_state: TaskState,
    /// Task state recorded after recovery reconciliation.
    pub recovered_state: TaskState,
    /// Concise non-secret explanation of the recovery action.
    pub reason: String,
    /// Whether post-crash state reconciliation has completed.
    pub reconciled: bool,
    /// UTC epoch seconds when this recovery record was persisted.
    pub recorded_at_epoch_secs: u64,
}

impl RecoveryRecord {
    /// Validates recovery record invariants and secret hygiene.
    pub fn validate(&self) -> Result<(), StorageError> {
        if self.recovery_id.trim().is_empty() {
            return Err(StorageError::InvalidData {
                message: "recovery_id must not be empty".to_string(),
            });
        }
        if self.reason.trim().is_empty() {
            return Err(StorageError::InvalidData {
                message: "recovery reason must not be empty".to_string(),
            });
        }
        validate_no_secrets(&self.reason, "recovery.reason")?;
        Ok(())
    }
}

fn validate_relative_artifact_path(path: &str) -> Result<(), StorageError> {
    if path.trim().is_empty() {
        return Err(StorageError::InvalidData {
            message: "artifact relative_path must not be empty".to_string(),
        });
    }
    if path.starts_with('/') || path.starts_with('\\') || path.contains('\0') {
        return Err(StorageError::InvalidData {
            message: "artifact relative_path must be relative and must not contain NUL".to_string(),
        });
    }
    if path
        .split(['/', '\\'])
        .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(StorageError::InvalidData {
            message: "artifact relative_path must not contain empty, '.', or '..' segments"
                .to_string(),
        });
    }
    Ok(())
}

/// Sensitive markers that must never appear unredacted in persisted audit or summary text.
const SECRET_CASE_SENSITIVE_PREFIXES: &[&str] = &[
    "-----BEGIN ",
    "sk-",
    "ghp_",
    "gho_",
    "xoxb-",
    "xoxp-",
    "AKIA",
];

const SECRET_CASE_INSENSITIVE_MARKERS: &[&str] = &[
    "authorization: bearer ",
    "bearer ",
    "password=",
    "secret=",
    "api_key=",
    "apikey=",
    "access_token=",
    "private_key=",
];

fn contains_prefix_at_boundary(input: &str, prefix: &str) -> bool {
    let bytes = input.as_bytes();
    let mut from = 0usize;
    while let Some(rel) = input[from..].find(prefix) {
        let idx = from + rel;
        let boundary_ok = idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric();
        if boundary_ok {
            return true;
        }
        from = idx + prefix.len();
    }
    false
}

/// Returns `true` if `input` appears to contain unredacted credential or secret material.
#[must_use]
pub fn contains_potential_secret(input: &str) -> bool {
    if SECRET_CASE_SENSITIVE_PREFIXES
        .iter()
        .any(|marker| contains_prefix_at_boundary(input, marker))
    {
        return true;
    }
    let lower = input.to_ascii_lowercase();
    for marker in SECRET_CASE_INSENSITIVE_MARKERS {
        let mut search_from = 0usize;
        while let Some(pos) = lower[search_from..].find(marker) {
            let after = &lower[search_from + pos + marker.len()..];
            if !after.trim_start().starts_with("[redacted]") {
                return true;
            }
            search_from += pos + marker.len();
        }
    }
    false
}

/// Redacts recognized secret-bearing fragments from `input` before persistence or logging.
#[must_use]
pub fn redact_secrets(input: &str) -> String {
    if !contains_potential_secret(input) {
        return input.to_string();
    }

    let mut redacted_tokens = Vec::new();
    let mut redact_next = false;

    for token in input.split_whitespace() {
        if redact_next {
            redacted_tokens.push("[REDACTED]".to_string());
            redact_next = false;
            continue;
        }

        let lower = token.to_ascii_lowercase();
        if lower == "bearer" || lower == "authorization:" {
            redacted_tokens.push(token.to_string());
            if lower == "bearer" {
                redact_next = true;
            }
            continue;
        }

        if let Some((key, _val)) = token.split_once('=') {
            let key_lower = key.to_ascii_lowercase();
            if matches!(
                key_lower.as_str(),
                "password" | "secret" | "api_key" | "apikey" | "access_token" | "private_key"
            ) {
                redacted_tokens.push(format!("{key}=[REDACTED]"));
                continue;
            }
        }

        if SECRET_CASE_SENSITIVE_PREFIXES
            .iter()
            .any(|prefix| contains_prefix_at_boundary(token, prefix))
            || token.contains("BEGIN")
        {
            redacted_tokens.push("[REDACTED]".to_string());
            continue;
        }

        redacted_tokens.push(token.to_string());
    }

    redacted_tokens.join(" ")
}

/// Rejects unredacted secret-like material in a persisted text field.
pub fn validate_no_secrets(text: &str, field_name: &str) -> Result<(), StorageError> {
    if contains_potential_secret(text) {
        return Err(StorageError::InvalidData {
            message: format!(
                "{field_name} appears to contain unredacted secret material; redact before persisting"
            ),
        });
    }
    Ok(())
}

/// Validates a [`TaskAuditEvent`] for non-empty summary and secret hygiene.
pub fn validate_audit_event(event: &TaskAuditEvent) -> Result<(), StorageError> {
    if event.sequence == 0 {
        return Err(StorageError::InvalidData {
            message: "audit event sequence must be >= 1".to_string(),
        });
    }
    if event.summary.trim().is_empty() {
        return Err(StorageError::InvalidData {
            message: "audit event summary must not be empty".to_string(),
        });
    }
    validate_no_secrets(&event.summary, "audit_event.summary")
}
