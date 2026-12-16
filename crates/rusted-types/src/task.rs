//! Versioned task lifecycle, plan, capability, approval, and audit contracts.
//!
//! These contracts define the deterministic Rust-owned structures used by
//! `rusted-policy` and `rusted-agent` in Milestone M2.

use crate::{CONTRACT_SCHEMA_VERSION, DomainError, ErrorCategory, TaskId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

/// Maximum number of steps permitted in a single [`TaskPlan`].
pub const MAX_PLAN_STEPS: usize = 64;

/// Maximum number of automatic retries permitted for a transient, idempotent step failure.
pub const MAX_STEP_RETRIES: u8 = 2;

/// Maximum character length of a [`PlanStepId`].
pub const MAX_STEP_ID_LEN: usize = 64;

/// Default time-to-live (in seconds) for human approval requests.
pub const DEFAULT_APPROVAL_TTL_SECS: u64 = 300;

/// Authoritative 15-state task lifecycle defined in `docs/architecture/AGENT_LIFECYCLE.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    /// Task has been accepted and is waiting to start.
    Queued,
    /// Task goal and workspace/context inputs are being interpreted.
    Understanding,
    /// Execution plan or replanning step is being constructed.
    Planning,
    /// Proposed step/tool call is undergoing deterministic schema and policy validation.
    Validating,
    /// Execution is paused pending explicit human approval.
    AwaitingApproval,
    /// Policy-authorized step is executing inside the isolated environment.
    Executing,
    /// Post-action guest/workspace state is being observed.
    Observing,
    /// Observed state is being verified against step/task completion criteria.
    Verifying,
    /// Bounded recovery is being evaluated after a step failure.
    Recovering,
    /// Task completed and verified successfully.
    Completed,
    /// Task finished with partial verified progress and documented remaining gaps.
    PartiallyCompleted,
    /// Task cannot proceed due to policy denial, missing capability, or unmet prerequisite.
    Blocked,
    /// Task failed terminally.
    Failed,
    /// Task was cancelled by the user or rejected during approval.
    Cancelled,
    /// Task or approval exceeded its configured deadline.
    TimedOut,
}

impl TaskState {
    /// Returns `true` if this state is terminal and permits no further transitions.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed
                | Self::PartiallyCompleted
                | Self::Blocked
                | Self::Failed
                | Self::Cancelled
                | Self::TimedOut
        )
    }

    /// Returns `true` if transitioning from `self` to `next` is permitted by the lifecycle.
    #[must_use]
    pub const fn can_transition_to(self, next: Self) -> bool {
        match self {
            Self::Queued => matches!(next, Self::Understanding | Self::Cancelled | Self::TimedOut),
            Self::Understanding => matches!(
                next,
                Self::Planning | Self::Blocked | Self::Failed | Self::Cancelled | Self::TimedOut
            ),
            Self::Planning => matches!(
                next,
                Self::Validating
                    | Self::Completed
                    | Self::PartiallyCompleted
                    | Self::Blocked
                    | Self::Failed
                    | Self::Cancelled
                    | Self::TimedOut
            ),
            Self::Validating => matches!(
                next,
                Self::Executing
                    | Self::AwaitingApproval
                    | Self::Blocked
                    | Self::Failed
                    | Self::Cancelled
                    | Self::TimedOut
            ),
            Self::AwaitingApproval => matches!(
                next,
                Self::Executing | Self::Blocked | Self::Failed | Self::Cancelled | Self::TimedOut
            ),
            Self::Executing => matches!(
                next,
                Self::Observing
                    | Self::Recovering
                    | Self::Failed
                    | Self::Cancelled
                    | Self::TimedOut
            ),
            Self::Observing => matches!(
                next,
                Self::Verifying
                    | Self::Recovering
                    | Self::Failed
                    | Self::Cancelled
                    | Self::TimedOut
            ),
            Self::Verifying => matches!(
                next,
                Self::Planning
                    | Self::Completed
                    | Self::PartiallyCompleted
                    | Self::Recovering
                    | Self::Blocked
                    | Self::Failed
                    | Self::Cancelled
                    | Self::TimedOut
            ),
            Self::Recovering => matches!(
                next,
                Self::Validating
                    | Self::Planning
                    | Self::Blocked
                    | Self::Failed
                    | Self::Cancelled
                    | Self::TimedOut
            ),
            Self::Completed
            | Self::PartiallyCompleted
            | Self::Blocked
            | Self::Failed
            | Self::Cancelled
            | Self::TimedOut => false,
        }
    }

    /// Attempts to transition from `self` to `next`, returning an explicit [`DomainError`] if illegal.
    pub fn transition_to(self, next: Self) -> Result<Self, DomainError> {
        if self.can_transition_to(next) {
            Ok(next)
        } else {
            Err(DomainError::validation(format!(
                "illegal task state transition from {self} to {next}"
            )))
        }
    }
}

impl fmt::Display for TaskState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::Queued => "queued",
            Self::Understanding => "understanding",
            Self::Planning => "planning",
            Self::Validating => "validating",
            Self::AwaitingApproval => "awaiting_approval",
            Self::Executing => "executing",
            Self::Observing => "observing",
            Self::Verifying => "verifying",
            Self::Recovering => "recovering",
            Self::Completed => "completed",
            Self::PartiallyCompleted => "partially_completed",
            Self::Blocked => "blocked",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timed_out",
        };
        f.write_str(label)
    }
}

/// Fine-grained capabilities required by guest or workspace actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// Read-only inspection of guest files or status.
    GuestRead,
    /// Execute bounded shell commands inside the isolated guest.
    GuestShell,
    /// Write or modify files inside the isolated guest.
    GuestFilesystemWrite,
    /// Capture screenshots or observe GUI state inside the guest.
    GuestGuiObserve,
    /// Send mouse/keyboard input to the guest GUI.
    GuestGuiInput,
    /// Perform outbound network requests from the guest (denied by default).
    GuestNetworkEgress,
    /// Stage host-authorized files into the task workspace.
    WorkspaceStage,
    /// Copy reviewed task outputs back from the workspace.
    WorkspaceCopyBack,
    /// Perform a destructive or non-idempotent operation.
    DestructiveAction,
}

/// Deterministic risk tier assigned by Rust policy logic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskTier {
    /// Read-only or low-impact observation inside the guest.
    Low,
    /// Bounded guest state change that is reversible or isolated.
    Medium,
    /// Shell execution, GUI input, network egress, or host workspace copy-back.
    High,
    /// Destructive or irreversible action requiring explicit human confirmation.
    Critical,
}

/// Validated identifier for a step within a [`TaskPlan`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PlanStepId(String);

impl PlanStepId {
    /// Creates a validated [`PlanStepId`] from a string slice.
    pub fn new(raw: impl Into<String>) -> Result<Self, DomainError> {
        let value = raw.into();
        if value.is_empty() || value.len() > MAX_STEP_ID_LEN {
            return Err(DomainError::validation(format!(
                "plan step id must be 1..={MAX_STEP_ID_LEN} characters"
            )));
        }
        if !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        {
            return Err(DomainError::validation(
                "plan step id must contain only ASCII alphanumeric, '-', or '_' characters",
            ));
        }
        Ok(Self(value))
    }

    /// Returns the underlying identifier string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PlanStepId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Single planned step inside a [`TaskPlan`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanStep {
    /// Unique identifier for this step within the plan.
    pub id: PlanStepId,
    /// Human-readable description of the intended step.
    pub description: String,
    /// Target typed tool name expected to execute this step.
    pub tool_name: String,
    /// Step identifiers that must complete before this step may execute.
    #[serde(default)]
    pub depends_on: Vec<PlanStepId>,
    /// Verifiable expected post-condition for this step.
    pub expected_outcome: String,
    /// Step-level timeout budget in seconds.
    pub timeout_secs: u64,
}

/// Versioned task execution plan validated before dispatch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskPlan {
    /// Schema version matching [`CONTRACT_SCHEMA_VERSION`].
    pub schema_version: u32,
    /// Task identifier owning this plan.
    pub task_id: TaskId,
    /// Concise goal statement for the task.
    pub goal: String,
    /// Ordered list of planned steps forming a directed acyclic graph.
    pub steps: Vec<PlanStep>,
}

impl TaskPlan {
    /// Validates structural invariants and acyclicity of this plan.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.schema_version != CONTRACT_SCHEMA_VERSION {
            return Err(DomainError::validation(format!(
                "unsupported task plan schema_version {} (expected {})",
                self.schema_version, CONTRACT_SCHEMA_VERSION
            )));
        }
        if self.goal.trim().is_empty() {
            return Err(DomainError::validation("task plan goal must not be empty"));
        }
        if self.steps.is_empty() {
            return Err(DomainError::validation(
                "task plan must contain at least one step",
            ));
        }
        if self.steps.len() > MAX_PLAN_STEPS {
            return Err(DomainError::validation(format!(
                "task plan exceeds maximum of {MAX_PLAN_STEPS} steps"
            )));
        }

        let mut index_by_id: BTreeMap<&str, usize> = BTreeMap::new();
        for (idx, step) in self.steps.iter().enumerate() {
            // Re-validate deserialized PlanStepId values.
            PlanStepId::new(step.id.as_str())?;
            if step.description.trim().is_empty() {
                return Err(DomainError::validation(format!(
                    "step '{}' description must not be empty",
                    step.id
                )));
            }
            if step.tool_name.trim().is_empty() || step.tool_name.len() > crate::MAX_TOOL_NAME_LEN {
                return Err(DomainError::validation(format!(
                    "step '{}' tool_name must be 1..={} characters",
                    step.id,
                    crate::MAX_TOOL_NAME_LEN
                )));
            }
            if step.expected_outcome.trim().is_empty() {
                return Err(DomainError::validation(format!(
                    "step '{}' expected_outcome must not be empty",
                    step.id
                )));
            }
            if step.timeout_secs == 0 {
                return Err(DomainError::validation(format!(
                    "step '{}' timeout_secs must be greater than zero",
                    step.id
                )));
            }
            if index_by_id.insert(step.id.as_str(), idx).is_some() {
                return Err(DomainError::validation(format!(
                    "duplicate plan step id '{}'",
                    step.id
                )));
            }
        }

        // Verify dependencies exist, disallow self-dependencies, and check acyclicity via Kahn's algorithm.
        let step_count = self.steps.len();
        let mut indegree = vec![0usize; step_count];
        let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); step_count];

        for (idx, step) in self.steps.iter().enumerate() {
            let mut seen_deps = BTreeSet::new();
            for dep in &step.depends_on {
                if dep == &step.id {
                    return Err(DomainError::validation(format!(
                        "step '{}' cannot depend on itself",
                        step.id
                    )));
                }
                let Some(&dep_idx) = index_by_id.get(dep.as_str()) else {
                    return Err(DomainError::validation(format!(
                        "step '{}' depends on unknown step '{}'",
                        step.id, dep
                    )));
                };
                if seen_deps.insert(dep_idx) {
                    dependents[dep_idx].push(idx);
                    indegree[idx] += 1;
                }
            }
        }

        let mut queue: VecDeque<usize> = indegree
            .iter()
            .enumerate()
            .filter_map(|(idx, &deg)| if deg == 0 { Some(idx) } else { None })
            .collect();

        let mut visited = 0usize;
        while let Some(node) = queue.pop_front() {
            visited += 1;
            for &next in &dependents[node] {
                indegree[next] -= 1;
                if indegree[next] == 0 {
                    queue.push_back(next);
                }
            }
        }

        if visited != step_count {
            return Err(DomainError::validation(
                "task plan contains a dependency cycle",
            ));
        }

        Ok(())
    }
}

/// Outcome status of a dispatched tool execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolExecutionStatus {
    /// Tool returned a structured success result; still requires observation/verification.
    Succeeded,
    /// Tool failed with an explicit error.
    Failed,
    /// Tool exceeded its execution deadline.
    TimedOut,
    /// Tool execution was cancelled.
    Cancelled,
    /// Tool outcome could not be confirmed; must be observed before retrying.
    UnknownOutcome,
}

/// Structured result returned after attempting an authorized tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolExecutionResult {
    /// Plan step identifier associated with this tool execution.
    pub step_id: PlanStepId,
    /// Executed tool name.
    pub tool_name: String,
    /// Execution status.
    pub status: ToolExecutionStatus,
    /// Optional error classification used to govern bounded retry eligibility.
    pub error_category: Option<ErrorCategory>,
    /// Concise summary of the execution output or failure.
    pub summary: String,
    /// Optional observed post-execution state evidence.
    pub observed_state: Option<String>,
}

/// Human approval decision for an `AwaitingApproval` step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    /// Human operator explicitly approved the step.
    Approved,
    /// Human operator rejected the step.
    Rejected,
    /// Approval request expired before a decision was recorded.
    TimedOut,
    /// Approval request was cancelled.
    Cancelled,
}

/// Request surfaced to the operator when policy requires explicit approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalRequest {
    /// Unique identifier for this approval request to prevent replay.
    pub approval_id: String,
    /// Task awaiting approval.
    pub task_id: TaskId,
    /// Plan step requiring approval.
    pub step_id: PlanStepId,
    /// Tool name proposed for execution.
    pub tool_name: String,
    /// Canonical tool arguments bound to this approval request.
    #[serde(default)]
    pub arguments: BTreeMap<String, serde_json::Value>,
    /// Risk tier assigned deterministically by `rusted-policy`.
    pub risk_tier: RiskTier,
    /// Capabilities required by the action.
    pub capabilities: BTreeSet<Capability>,
    /// Policy reason explaining why approval is required.
    pub reason: String,
    /// Deterministic UTC epoch timestamp (seconds) at which this request expires.
    pub expires_at_epoch_secs: u64,
}

impl ApprovalRequest {
    /// Returns `true` if this approval request has reached or passed its expiration timestamp.
    #[must_use]
    pub const fn is_expired_at(&self, now_epoch_secs: u64) -> bool {
        now_epoch_secs >= self.expires_at_epoch_secs
    }
}

/// Recorded approval decision for auditability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalRecord {
    /// Original approval request.
    pub request: ApprovalRequest,
    /// Decision recorded by the operator or timeout handler.
    pub decision: ApprovalDecision,
    /// Optional operator note.
    pub reviewer_note: Option<String>,
}

/// Classification of a recorded [`TaskAuditEvent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskAuditEventKind {
    /// Lifecycle state transition.
    StateTransition,
    /// Deterministic policy decision for a proposed step.
    PolicyEvaluated,
    /// Human approval decision or timeout.
    ApprovalRecorded,
    /// Authorized tool execution outcome.
    ToolExecuted,
    /// Verification outcome for a step or task.
    VerificationRecorded,
    /// Full request context sent to the local inference runtime (secret-redacted).
    InferenceRequest,
    /// Model response, including generated tool call names and arguments (secret-redacted).
    InferenceResponse,
    /// Child subtask created, updated, or completed.
    SubtaskUpdated,
    /// Dynamic plan revision recorded after failure or new observation.
    PlanAdapted,
    /// Temporary or reusable Brave learning update recorded.
    LearningRecorded,
    /// Operator pause, resume, steering instruction, or reconsider intervention.
    OperatorIntervention,
    /// Visually grounded GUI interaction outcome recorded.
    GuiActionRecorded,
    /// Task pause or resume toggle.
    PauseToggled,
}

/// Structured audit trail entry recorded during task execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskAuditEvent {
    /// Monotonic per-task event sequence number.
    pub sequence: u64,
    /// Task identifier.
    pub task_id: TaskId,
    /// Task state after or during the event.
    pub state: TaskState,
    /// Event kind.
    pub kind: TaskAuditEventKind,
    /// Optional plan step associated with the event.
    pub step_id: Option<PlanStepId>,
    /// Concise, non-secret summary of the event.
    pub summary: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_state_enforces_authoritative_transitions() -> Result<(), Box<dyn std::error::Error>> {
        let state = TaskState::Queued;
        let state = state.transition_to(TaskState::Understanding)?;
        let state = state.transition_to(TaskState::Planning)?;
        let state = state.transition_to(TaskState::Validating)?;
        let state = state.transition_to(TaskState::AwaitingApproval)?;
        let state = state.transition_to(TaskState::Executing)?;
        let state = state.transition_to(TaskState::Observing)?;
        let state = state.transition_to(TaskState::Verifying)?;
        let state = state.transition_to(TaskState::Completed)?;
        assert!(state.is_terminal());

        // Illegal direct jump from Queued to Executing must fail.
        let illegal = TaskState::Queued.transition_to(TaskState::Executing);
        assert!(illegal.is_err());

        // Terminal states must not transition anywhere.
        let post_terminal = TaskState::Completed.transition_to(TaskState::Planning);
        assert!(post_terminal.is_err());
        Ok(())
    }

    #[test]
    fn task_plan_validation_accepts_valid_dag_and_rejects_cycles()
    -> Result<(), Box<dyn std::error::Error>> {
        let s1 = PlanStepId::new("step_1")?;
        let s2 = PlanStepId::new("step_2")?;
        let valid_plan = TaskPlan {
            schema_version: CONTRACT_SCHEMA_VERSION,
            task_id: TaskId::new("task-1")?,
            goal: "Inspect guest status".to_string(),
            steps: vec![
                PlanStep {
                    id: s1.clone(),
                    description: "Capture guest screenshot".to_string(),
                    tool_name: "guest_screenshot".to_string(),
                    depends_on: vec![],
                    expected_outcome: "Screenshot bytes captured".to_string(),
                    timeout_secs: 15,
                },
                PlanStep {
                    id: s2.clone(),
                    description: "Read guest log".to_string(),
                    tool_name: "guest_fs_read".to_string(),
                    depends_on: vec![s1.clone()],
                    expected_outcome: "Log content read".to_string(),
                    timeout_secs: 15,
                },
            ],
        };
        valid_plan.validate()?;

        // Cycle between step_1 and step_2 must be rejected.
        let mut cyclic_plan = valid_plan.clone();
        cyclic_plan.steps[0].depends_on.push(s2);
        assert!(cyclic_plan.validate().is_err());

        // Self dependency must be rejected.
        let mut self_dep_plan = valid_plan.clone();
        self_dep_plan.steps[0].depends_on.push(s1);
        assert!(self_dep_plan.validate().is_err());

        // Unknown dependency must be rejected.
        let mut missing_dep_plan = valid_plan;
        missing_dep_plan.steps[1]
            .depends_on
            .push(PlanStepId::new("missing_step")?);
        assert!(missing_dep_plan.validate().is_err());

        Ok(())
    }

    #[test]
    fn task_contracts_roundtrip_json() -> Result<(), Box<dyn std::error::Error>> {
        let event = TaskAuditEvent {
            sequence: 1,
            task_id: TaskId::new("task-json-1")?,
            state: TaskState::Validating,
            kind: TaskAuditEventKind::PolicyEvaluated,
            step_id: Some(PlanStepId::new("step-a")?),
            summary: "Evaluated guest_screenshot".to_string(),
        };
        let encoded = serde_json::to_string(&event)?;
        let decoded: TaskAuditEvent = serde_json::from_str(&encoded)?;
        assert_eq!(event, decoded);
        Ok(())
    }

    #[test]
    fn task_state_exhaustive_transition_matrix_and_terminal_immutability() {
        let all_states = [
            TaskState::Queued,
            TaskState::Understanding,
            TaskState::Planning,
            TaskState::Validating,
            TaskState::AwaitingApproval,
            TaskState::Executing,
            TaskState::Observing,
            TaskState::Verifying,
            TaskState::Recovering,
            TaskState::Completed,
            TaskState::PartiallyCompleted,
            TaskState::Blocked,
            TaskState::Failed,
            TaskState::Cancelled,
            TaskState::TimedOut,
        ];

        let expected_allowed = |from: TaskState, to: TaskState| -> bool {
            match from {
                TaskState::Queued => {
                    matches!(
                        to,
                        TaskState::Understanding | TaskState::Cancelled | TaskState::TimedOut
                    )
                }
                TaskState::Understanding => matches!(
                    to,
                    TaskState::Planning
                        | TaskState::Blocked
                        | TaskState::Failed
                        | TaskState::Cancelled
                        | TaskState::TimedOut
                ),
                TaskState::Planning => matches!(
                    to,
                    TaskState::Validating
                        | TaskState::Completed
                        | TaskState::PartiallyCompleted
                        | TaskState::Blocked
                        | TaskState::Failed
                        | TaskState::Cancelled
                        | TaskState::TimedOut
                ),
                TaskState::Validating => matches!(
                    to,
                    TaskState::Executing
                        | TaskState::AwaitingApproval
                        | TaskState::Blocked
                        | TaskState::Failed
                        | TaskState::Cancelled
                        | TaskState::TimedOut
                ),
                TaskState::AwaitingApproval => matches!(
                    to,
                    TaskState::Executing
                        | TaskState::Blocked
                        | TaskState::Failed
                        | TaskState::Cancelled
                        | TaskState::TimedOut
                ),
                TaskState::Executing => matches!(
                    to,
                    TaskState::Observing
                        | TaskState::Recovering
                        | TaskState::Failed
                        | TaskState::Cancelled
                        | TaskState::TimedOut
                ),
                TaskState::Observing => matches!(
                    to,
                    TaskState::Verifying
                        | TaskState::Recovering
                        | TaskState::Failed
                        | TaskState::Cancelled
                        | TaskState::TimedOut
                ),
                TaskState::Verifying => matches!(
                    to,
                    TaskState::Planning
                        | TaskState::Completed
                        | TaskState::PartiallyCompleted
                        | TaskState::Recovering
                        | TaskState::Blocked
                        | TaskState::Failed
                        | TaskState::Cancelled
                        | TaskState::TimedOut
                ),
                TaskState::Recovering => matches!(
                    to,
                    TaskState::Validating
                        | TaskState::Planning
                        | TaskState::Blocked
                        | TaskState::Failed
                        | TaskState::Cancelled
                        | TaskState::TimedOut
                ),
                TaskState::Completed
                | TaskState::PartiallyCompleted
                | TaskState::Blocked
                | TaskState::Failed
                | TaskState::Cancelled
                | TaskState::TimedOut => false,
            }
        };

        for from in all_states {
            for to in all_states {
                let allowed = expected_allowed(from, to);
                assert_eq!(from.can_transition_to(to), allowed);
                assert_eq!(from.transition_to(to).is_ok(), allowed);
            }
            if from.is_terminal() {
                for to in all_states {
                    assert!(!from.can_transition_to(to));
                    assert!(from.transition_to(to).is_err());
                }
            }
        }
    }

    #[test]
    fn task_plan_rejects_malformed_plans_and_three_node_cycles()
    -> Result<(), Box<dyn std::error::Error>> {
        let task_id = TaskId::new("task-malformed")?;
        let s1 = PlanStepId::new("s1")?;
        let s2 = PlanStepId::new("s2")?;
        let s3 = PlanStepId::new("s3")?;

        let base_step = |id: PlanStepId, deps: Vec<PlanStepId>| PlanStep {
            id,
            description: "desc".to_string(),
            tool_name: "guest_screenshot".to_string(),
            depends_on: deps,
            expected_outcome: "ok".to_string(),
            timeout_secs: 10,
        };

        // Wrong schema_version
        let bad_schema = TaskPlan {
            schema_version: CONTRACT_SCHEMA_VERSION + 1,
            task_id: task_id.clone(),
            goal: "Goal".to_string(),
            steps: vec![base_step(s1.clone(), vec![])],
        };
        assert!(bad_schema.validate().is_err());

        // Empty goal
        let empty_goal = TaskPlan {
            schema_version: CONTRACT_SCHEMA_VERSION,
            task_id: task_id.clone(),
            goal: "   ".to_string(),
            steps: vec![base_step(s1.clone(), vec![])],
        };
        assert!(empty_goal.validate().is_err());

        // Empty steps
        let empty_steps = TaskPlan {
            schema_version: CONTRACT_SCHEMA_VERSION,
            task_id: task_id.clone(),
            goal: "Goal".to_string(),
            steps: vec![],
        };
        assert!(empty_steps.validate().is_err());

        // Zero timeout
        let mut zero_timeout_step = base_step(s1.clone(), vec![]);
        zero_timeout_step.timeout_secs = 0;
        let zero_timeout = TaskPlan {
            schema_version: CONTRACT_SCHEMA_VERSION,
            task_id: task_id.clone(),
            goal: "Goal".to_string(),
            steps: vec![zero_timeout_step],
        };
        assert!(zero_timeout.validate().is_err());

        // Duplicate step ID
        let dup_steps = TaskPlan {
            schema_version: CONTRACT_SCHEMA_VERSION,
            task_id: task_id.clone(),
            goal: "Goal".to_string(),
            steps: vec![base_step(s1.clone(), vec![]), base_step(s1.clone(), vec![])],
        };
        assert!(dup_steps.validate().is_err());

        // Exceeds MAX_PLAN_STEPS
        let mut too_many = Vec::with_capacity(MAX_PLAN_STEPS + 1);
        for idx in 0..=MAX_PLAN_STEPS {
            too_many.push(base_step(PlanStepId::new(format!("step_{idx}"))?, vec![]));
        }
        let oversized = TaskPlan {
            schema_version: CONTRACT_SCHEMA_VERSION,
            task_id: task_id.clone(),
            goal: "Goal".to_string(),
            steps: too_many,
        };
        assert!(oversized.validate().is_err());

        // 3-node cycle: s1 -> s2 -> s3 -> s1
        let three_cycle = TaskPlan {
            schema_version: CONTRACT_SCHEMA_VERSION,
            task_id: task_id.clone(),
            goal: "Goal".to_string(),
            steps: vec![
                base_step(s1.clone(), vec![s3.clone()]),
                base_step(s2.clone(), vec![s1.clone()]),
                base_step(s3.clone(), vec![s2.clone()]),
            ],
        };
        assert!(three_cycle.validate().is_err());

        // Valid diamond DAG: s1 -> {s2, s3} -> s4
        let s4 = PlanStepId::new("s4")?;
        let diamond = TaskPlan {
            schema_version: CONTRACT_SCHEMA_VERSION,
            task_id,
            goal: "Diamond DAG".to_string(),
            steps: vec![
                base_step(s1.clone(), vec![]),
                base_step(s2.clone(), vec![s1.clone()]),
                base_step(s3.clone(), vec![s1]),
                base_step(s4, vec![s2, s3]),
            ],
        };
        diamond.validate()?;
        Ok(())
    }
}
