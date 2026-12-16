//! Hierarchical subtask, plan revision, GUI action evidence, and operator
//! conversation contracts for persistent adaptive execution.

use crate::{CONTRACT_SCHEMA_VERSION, DomainError, TaskId};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Maximum character length of a [`SubtaskId`].
pub const MAX_SUBTASK_ID_LEN: usize = 64;

/// Maximum character length of a short conversation/observation title or hypothesis.
pub const MAX_SUBTASK_TEXT_LEN: usize = 4_096;

/// Validated identifier for a persistent child subtask under a parent task.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SubtaskId(String);

impl SubtaskId {
    /// Creates a validated [`SubtaskId`] (`1..=64` ASCII alphanumeric, `-`, or `_`).
    pub fn new(raw: impl Into<String>) -> Result<Self, DomainError> {
        let value = raw.into();
        if value.is_empty() || value.len() > MAX_SUBTASK_ID_LEN {
            return Err(DomainError::validation(format!(
                "subtask id must be 1..={MAX_SUBTASK_ID_LEN} characters"
            )));
        }
        if !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(DomainError::validation(
                "subtask id must contain only ASCII alphanumeric, '-', or '_' characters",
            ));
        }
        Ok(Self(value))
    }

    /// Returns the underlying identifier slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SubtaskId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Lifecycle status of a child subtask.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubtaskStatus {
    /// Waiting on dependencies or scheduling.
    Pending,
    /// Dependencies satisfied and ready for execution.
    Ready,
    /// Actively executing a guest or browser action.
    Executing,
    /// Observing guest desktop state after an action.
    Observing,
    /// Verifying observed outcome against subtask criteria.
    Verifying,
    /// Retrying a transient or recovered failure.
    Retrying,
    /// Adapting strategy or plan after an unexpected state.
    Adapting,
    /// Paused awaiting explicit operator approval.
    AwaitingApproval,
    /// Blocked by policy denial, missing capability, or unmet prerequisite.
    Blocked,
    /// Verified complete.
    Completed,
    /// Failed terminally.
    Failed,
    /// Marked irrelevant/superseded after replanning.
    Skipped,
}

impl SubtaskStatus {
    /// Returns `true` when this subtask requires no further execution.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Skipped)
    }
}

/// Persistent child subtask belonging to a parent task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubtaskRecord {
    /// Stable subtask identifier.
    pub subtask_id: SubtaskId,
    /// Parent task identifier.
    pub parent_task_id: TaskId,
    /// Short human-readable subtask title.
    pub title: String,
    /// Detailed description of the subtask objective.
    pub description: String,
    /// Current subtask lifecycle status.
    pub status: SubtaskStatus,
    /// Relative execution priority (`1` = highest).
    pub priority: u8,
    /// Subtasks that must complete (or be skipped) before this subtask executes.
    #[serde(default)]
    pub dependencies: Vec<SubtaskId>,
    /// Number of execution attempts made on this subtask.
    pub attempts: u32,
    /// Latest grounded visual or tool observation for this subtask.
    pub latest_observation: Option<String>,
    /// Current working hypothesis explaining the next step or adaptation.
    pub current_hypothesis: Option<String>,
    /// Explicit verifiable completion criteria for this subtask.
    pub completion_criteria: String,
    /// Evidence references (screenshot IDs, URLs, lesson IDs, audit IDs).
    #[serde(default)]
    pub evidence_refs: Vec<String>,
    /// Creation timestamp (UTC epoch seconds).
    pub created_at_epoch_secs: u64,
    /// Timestamp when execution first started, if any.
    pub started_at_epoch_secs: Option<u64>,
    /// Timestamp when terminal status was reached, if any.
    pub completed_at_epoch_secs: Option<u64>,
    /// Failure or blocker explanation, if any.
    pub failure_reason: Option<String>,
    /// Plan revision counter when last updated.
    pub revision: u32,
}

impl SubtaskRecord {
    /// Validates structural bounds and timestamps on this subtask record.
    pub fn validate(&self) -> Result<(), DomainError> {
        SubtaskId::new(self.subtask_id.as_str())?;
        if self.title.trim().is_empty() {
            return Err(DomainError::validation("subtask title must not be empty"));
        }
        if self.completion_criteria.trim().is_empty() {
            return Err(DomainError::validation(
                "subtask completion_criteria must not be empty",
            ));
        }
        for dep in &self.dependencies {
            if dep == &self.subtask_id {
                return Err(DomainError::validation(format!(
                    "subtask '{}' cannot depend on itself",
                    self.subtask_id
                )));
            }
        }
        Ok(())
    }
}

/// Recorded plan revision explaining why subtasks were added, split, reordered, or skipped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanRevisionRecord {
    /// Schema version matching [`CONTRACT_SCHEMA_VERSION`].
    pub schema_version: u32,
    /// Parent task identifier.
    pub task_id: TaskId,
    /// Monotonic revision index (`1`, `2`, ...).
    pub revision: u32,
    /// Why the plan was created or revised.
    pub reason: String,
    /// Human-readable summary of the adaptation.
    pub adaptation_note: String,
    /// Subtask IDs introduced or updated in this revision.
    #[serde(default)]
    pub added_subtasks: Vec<SubtaskId>,
    /// Subtask IDs marked skipped in this revision.
    #[serde(default)]
    pub skipped_subtasks: Vec<SubtaskId>,
    /// Timestamp (UTC epoch seconds).
    pub created_at_epoch_secs: u64,
}

impl PlanRevisionRecord {
    /// Creates a new validated [`PlanRevisionRecord`].
    #[must_use]
    pub fn new(
        task_id: TaskId,
        revision: u32,
        reason: impl Into<String>,
        adaptation_note: impl Into<String>,
        created_at_epoch_secs: u64,
    ) -> Self {
        Self {
            schema_version: CONTRACT_SCHEMA_VERSION,
            task_id,
            revision,
            reason: reason.into(),
            adaptation_note: adaptation_note.into(),
            added_subtasks: Vec::new(),
            skipped_subtasks: Vec::new(),
            created_at_epoch_secs,
        }
    }
}

/// Visual grounding record tying every GUI action to pre- and post-action screenshots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuiActionAuditRecord {
    /// Unique action identifier within the task.
    pub action_id: String,
    /// Parent task identifier.
    pub task_id: TaskId,
    /// Optional active subtask identifier.
    pub subtask_id: Option<SubtaskId>,
    /// Screenshot ID observed before proposing/dispatching this action.
    pub basis_screenshot_id: String,
    /// Canonical GUI action type (e.g. `click`, `type`, `scroll`, `hotkey`).
    pub action_type: String,
    /// Coordinates or key sequence target summary.
    pub target_summary: String,
    /// Why the agent performed this action.
    pub purpose: String,
    /// Expected visible screen transition.
    pub expected_result: String,
    /// Observed execution result or error detail.
    pub execution_result: String,
    /// Follow-up screenshot ID captured immediately after execution.
    pub followup_screenshot_id: Option<String>,
    /// Whether the action dispatch and visual check succeeded.
    pub succeeded: bool,
    /// UTC epoch seconds.
    pub recorded_at_epoch_secs: u64,
}

/// Role of a conversational message rendered in the Control Room Agent Chat panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversationRole {
    /// Message or steering instruction from the human operator.
    Operator,
    /// Readable assistant response or summary.
    Assistant,
    /// Concise live progress update tied to a state transition or observation.
    Status,
    /// Structured decision summary (hypothesis + evidence + selected action).
    Decision,
    /// Plan adaptation message after a failure or unexpected screen state.
    Adaptation,
    /// Grounded evidence / verification / source URL attachment card.
    Evidence,
}

/// Human-readable Markdown message displayed in the Control Room conversational interface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentConversationMessage {
    /// Monotonic sequence within the task conversation.
    pub seq: u64,
    /// Owning task identifier.
    pub task_id: TaskId,
    /// Message role determining visual styling.
    pub role: ConversationRole,
    /// Markdown content safe for operator display (no raw JSON dumps or secrets).
    pub markdown: String,
    /// Optional active subtask identifier.
    pub subtask_id: Option<SubtaskId>,
    /// Referenced Control Room screenshot IDs.
    #[serde(default)]
    pub screenshot_ids: Vec<String>,
    /// Referenced verified HTTP/HTTPS evidence URLs.
    #[serde(default)]
    pub links: Vec<String>,
    /// UTC epoch seconds.
    pub created_at_epoch_secs: u64,
}

/// Structured, safe reasoning/adaptation card (no raw chain-of-thought exposure).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReasoningDecisionSummary {
    /// Optional active subtask identifier.
    pub subtask_id: Option<SubtaskId>,
    /// Current hypothesis.
    pub hypothesis: String,
    /// Selected action or plan revision decision.
    pub decision: String,
    /// Observed visual or tool evidence motivating the decision.
    pub evidence: String,
    /// Strategy adaptation if replacing an earlier failed attempt.
    pub adaptation: Option<String>,
    /// Observed post-action outcome, once known.
    pub outcome: Option<String>,
    /// UTC epoch seconds.
    pub recorded_at_epoch_secs: u64,
}

/// Durable operator control and guest reconciliation state for a task.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TaskExecutionControls {
    /// Whether the operator has paused execution without cancelling the task.
    pub paused: bool,
    /// Currently active subtask identifier.
    pub active_subtask_id: Option<SubtaskId>,
    /// Queued or applied operator steering notes / reconsider requests.
    pub operator_instructions: Vec<String>,
    /// Parent-task acceptance criteria verified before completion.
    pub completion_criteria: Option<String>,
    /// Last known guest/browser summary (URL, window hint, screenshot ID) for restart reconciliation.
    pub last_browser_state: Option<String>,
}

/// Signal emitted when the agent repeats identical actions or makes zero visual progress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoProgressSignal {
    /// Description of the repeated failure or stagnation pattern.
    pub pattern: String,
    /// Number of consecutive matching failures/no-op attempts.
    pub repeated_count: u32,
    /// Subtask currently stuck, if any.
    pub stagnant_subtask_id: Option<SubtaskId>,
    /// Concrete guidance injected into the next observation turn.
    pub suggested_adaptation: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subtask_validation_rejects_self_dependency_and_accepts_valid_record()
    -> Result<(), Box<dyn std::error::Error>> {
        let sub_id = SubtaskId::new("sub-open-brave")?;
        let task_id = TaskId::new("task-1")?;
        let mut record = SubtaskRecord {
            subtask_id: sub_id.clone(),
            parent_task_id: task_id,
            title: "Open Brave Browser".to_string(),
            description: "Launch Brave inside the Ubuntu guest desktop".to_string(),
            status: SubtaskStatus::Ready,
            priority: 1,
            dependencies: Vec::new(),
            attempts: 0,
            latest_observation: None,
            current_hypothesis: Some("Brave will render on :0".to_string()),
            completion_criteria: "Screenshot shows Brave browser window".to_string(),
            evidence_refs: Vec::new(),
            created_at_epoch_secs: 10,
            started_at_epoch_secs: None,
            completed_at_epoch_secs: None,
            failure_reason: None,
            revision: 1,
        };
        record.validate()?;
        record.dependencies.push(sub_id);
        assert!(record.validate().is_err());
        Ok(())
    }
}
