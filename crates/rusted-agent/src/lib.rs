//! Task lifecycle state machine, planning validation, bounded recovery, and
//! policy-gated step coordination for RUSTED AI (Milestone M2).

use rusted_policy::{
    AuthorizedToolCall, ClassifiedAction, PolicyContext, PolicyDecision, PolicyEngine, PolicyError,
};
use rusted_types::{
    ApprovalDecision, ApprovalRecord, ApprovalRequest, DomainError, ErrorCategory,
    MAX_STEP_RETRIES, PlanStepId, ScaffoldDescriptor, TaskAuditEvent, TaskAuditEventKind, TaskId,
    TaskPlan, TaskState, ToolExecutionResult, ToolExecutionStatus, ToolProposal,
};
use std::collections::{BTreeMap, BTreeSet};
use thiserror::Error;

pub mod project;

/// Crate metadata preserved for runtime inventory reporting.
pub const SCAFFOLD: ScaffoldDescriptor = ScaffoldDescriptor {
    crate_name: "rusted-agent",
    target_milestone: "M2",
    responsibility: "Task lifecycle, planning loop, state machine, and recovery coordination",
};

/// Errors returned by the agent lifecycle and step coordinator.
#[derive(Debug, Error)]
pub enum AgentError {
    /// Underlying domain or lifecycle validation error.
    #[error("agent domain error: {0}")]
    Domain(#[from] DomainError),

    /// Policy classification or authorization failure.
    #[error("agent policy error: {0}")]
    Policy(#[from] PolicyError),

    /// Coordinator operation was invoked in an invalid lifecycle state.
    #[error("invalid agent state '{state}' for operation: {operation}")]
    InvalidState {
        /// Current lifecycle state.
        state: TaskState,
        /// Attempted operation description.
        operation: String,
    },

    /// Tool execution failed at the dispatcher boundary.
    #[error("tool dispatch failed for step '{step_id}': {reason}")]
    Dispatch {
        /// Step identifier whose dispatch failed.
        step_id: PlanStepId,
        /// Failure summary.
        reason: String,
    },
}

/// Dependency descriptors retained for startup inventory visibility.
pub const DEPENDENCY_SCAFFOLDS: &[ScaffoldDescriptor] = &[
    rusted_inference::SCAFFOLD,
    rusted_policy::SCAFFOLD,
    rusted_storage::SCAFFOLD,
    rusted_tools::SCAFFOLD,
];

/// Returns the crate descriptor for runtime inventory reporting.
#[must_use]
pub const fn scaffold_info() -> ScaffoldDescriptor {
    SCAFFOLD
}

/// Narrow boundary for executing only policy-authorized tool calls.
///
/// Implementors receive [`AuthorizedToolCall`], which can only be minted by `rusted-policy`.
pub trait ToolDispatcher {
    /// Executes an authorized tool call for `step_id`, consuming the single-use token, and returns a structured result.
    fn dispatch(
        &mut self,
        step_id: &PlanStepId,
        call: AuthorizedToolCall,
    ) -> Result<ToolExecutionResult, AgentError>;
}

/// Outcome returned by evaluating/dispatching a proposed step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepDispatchOutcome {
    /// Tool executed (or returned uncertain outcome) and moved to `Observing`.
    Observing(ToolExecutionResult),
    /// Transient, idempotent failure scheduled for bounded retry in `Recovering`.
    RetryScheduled {
        /// 1-based retry attempt number (up to [`MAX_STEP_RETRIES`]).
        attempt: u8,
        /// Failure result that triggered recovery.
        result: ToolExecutionResult,
    },
    /// Step requires explicit human approval in `AwaitingApproval`.
    AwaitingApproval(ApprovalRequest),
    /// Step was denied by deterministic policy in `Blocked`.
    Blocked {
        /// Denial reason.
        reason: String,
    },
    /// Step or task failed terminally in `Failed`.
    Failed(ToolExecutionResult),
    /// Step or task was cancelled in `Cancelled`.
    Cancelled,
    /// Approval or step timed out in `TimedOut`.
    TimedOut,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingApproval {
    step_id: PlanStepId,
    proposal: ToolProposal,
    classification: ClassifiedAction,
    request: ApprovalRequest,
}

/// Single-use outcome of authorization. Persist the decision before calling dispatch.
pub enum PreparedApproval {
    /// A fresh authorization, consumed only once.
    Dispatch(PlanStepId, AuthorizedToolCall),
    /// A terminal decision which needs no dispatch.
    Settled(StepDispatchOutcome),
}

impl PreparedApproval {
    /// Consume the authorization once, after the decision has committed.
    pub fn dispatch<D: ToolDispatcher>(
        self,
        record: &mut TaskRecord,
        dispatcher: &mut D,
    ) -> Result<StepDispatchOutcome, AgentError> {
        match self {
            Self::Settled(outcome) => Ok(outcome),
            Self::Dispatch(step, call) => {
                let classification = call.classification().clone();
                let result = dispatcher.dispatch(&step, call)?;
                record.handle_tool_result(&step, &classification, result, false)
            }
        }
    }
}

/// In-memory task lifecycle state machine and audit-trail coordinator.
#[derive(Debug, Clone)]
pub struct TaskRecord {
    task_id: TaskId,
    state: TaskState,
    plan: Option<TaskPlan>,
    deadline_epoch_secs: Option<u64>,
    cancelled: bool,
    completed_steps: BTreeSet<String>,
    step_retries: BTreeMap<String, u8>,
    pending_approval: Option<PendingApproval>,
    consumed_approval_ids: BTreeSet<String>,
    approval_nonce: u64,
    approval_history: Vec<ApprovalRecord>,
    audit_log: Vec<TaskAuditEvent>,
    next_sequence: u64,
}

impl TaskRecord {
    /// Creates a new task record starting in [`TaskState::Queued`].
    #[must_use]
    pub fn new(task_id: TaskId) -> Self {
        Self::with_deadline(task_id, None)
    }

    /// Creates a new task record with an optional task-level deadline in UTC epoch seconds.
    #[must_use]
    pub fn with_deadline(task_id: TaskId, deadline_epoch_secs: Option<u64>) -> Self {
        let mut record = Self {
            task_id,
            state: TaskState::Queued,
            plan: None,
            deadline_epoch_secs,
            cancelled: false,
            completed_steps: BTreeSet::new(),
            step_retries: BTreeMap::new(),
            pending_approval: None,
            consumed_approval_ids: BTreeSet::new(),
            approval_nonce: 0,
            approval_history: Vec::new(),
            audit_log: Vec::new(),
            next_sequence: 1,
        };
        record.push_audit(
            TaskState::Queued,
            TaskAuditEventKind::StateTransition,
            None,
            "task created in queued state".to_string(),
        );
        record
    }

    /// Reconstructs an in-memory [`TaskRecord`] when resuming a persisted non-terminal task
    /// with a monotonic audit sequence continuation.
    #[must_use]
    pub fn resume_from_state(
        task_id: TaskId,
        state: TaskState,
        next_sequence: u64,
        deadline_epoch_secs: Option<u64>,
    ) -> Self {
        Self {
            task_id,
            state,
            plan: None,
            deadline_epoch_secs,
            cancelled: false,
            completed_steps: BTreeSet::new(),
            step_retries: BTreeMap::new(),
            pending_approval: None,
            consumed_approval_ids: BTreeSet::new(),
            approval_nonce: 0,
            approval_history: Vec::new(),
            audit_log: Vec::new(),
            next_sequence: next_sequence.max(1),
        }
    }

    /// Returns the task-level deadline in UTC epoch seconds, if configured.
    #[must_use]
    pub const fn deadline_epoch_secs(&self) -> Option<u64> {
        self.deadline_epoch_secs
    }

    /// Returns `true` if task cancellation has been requested.
    #[must_use]
    pub const fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    /// Returns the task identifier.
    #[must_use]
    pub const fn task_id(&self) -> &TaskId {
        &self.task_id
    }

    /// Returns the current lifecycle state.
    #[must_use]
    pub const fn state(&self) -> TaskState {
        self.state
    }

    /// Returns the validated plan, if attached.
    #[must_use]
    pub const fn plan(&self) -> Option<&TaskPlan> {
        self.plan.as_ref()
    }

    /// Returns the recorded approval history.
    #[must_use]
    pub fn approval_history(&self) -> &[ApprovalRecord] {
        &self.approval_history
    }

    /// Returns the ordered audit trail for this task.
    #[must_use]
    pub fn audit_log(&self) -> &[TaskAuditEvent] {
        &self.audit_log
    }

    /// Appends an orchestration-owned event to the ordered task audit trail.
    pub fn record_audit_event(
        &mut self,
        kind: TaskAuditEventKind,
        step_id: Option<PlanStepId>,
        summary: impl Into<String>,
    ) {
        self.push_audit(self.state, kind, step_id, summary.into());
    }

    /// Returns the number of automatic retries used for `step_id`.
    #[must_use]
    pub fn retry_count(&self, step_id: &PlanStepId) -> u8 {
        self.step_retries
            .get(step_id.as_str())
            .copied()
            .unwrap_or(0)
    }

    /// Transitions the task to `next` if permitted by the authoritative lifecycle.
    pub fn transition(
        &mut self,
        next: TaskState,
        step_id: Option<PlanStepId>,
        reason: impl Into<String>,
    ) -> Result<TaskState, AgentError> {
        let updated = self.state.transition_to(next)?;
        self.state = updated;
        self.push_audit(
            updated,
            TaskAuditEventKind::StateTransition,
            step_id,
            reason.into(),
        );
        Ok(updated)
    }

    /// Validates and attaches a [`TaskPlan`] while the task is in [`TaskState::Planning`].
    pub fn attach_plan(&mut self, plan: TaskPlan) -> Result<(), AgentError> {
        if self.state != TaskState::Planning {
            return Err(AgentError::InvalidState {
                state: self.state,
                operation: "attach_plan".to_string(),
            });
        }
        if plan.task_id != self.task_id {
            return Err(AgentError::Domain(DomainError::validation(
                "task plan task_id does not match TaskRecord task_id",
            )));
        }
        plan.validate()?;
        self.plan = Some(plan);
        Ok(())
    }

    /// Cancels a non-terminal task, clearing any pending approval and recording the last known state.
    pub fn cancel(&mut self, reason: impl Into<String>) -> Result<TaskState, AgentError> {
        if self.state.is_terminal() {
            return Err(AgentError::InvalidState {
                state: self.state,
                operation: "cancel".to_string(),
            });
        }
        self.cancelled = true;
        let reason_text = reason.into();
        if let Some(pending) = self.pending_approval.take() {
            self.approval_history.push(ApprovalRecord {
                request: pending.request,
                decision: ApprovalDecision::Cancelled,
                reviewer_note: Some(reason_text.clone()),
            });
            self.push_audit(
                self.state,
                TaskAuditEventKind::ApprovalRecorded,
                Some(pending.step_id.clone()),
                "approval cancelled due to task cancellation".to_string(),
            );
            return self.transition(TaskState::Cancelled, Some(pending.step_id), reason_text);
        }
        self.transition(TaskState::Cancelled, None, reason_text)
    }

    /// Enforces task-level and pending-approval deadlines at `now_epoch_secs`.
    ///
    /// Returns `Ok(true)` if the task transitioned to [`TaskState::TimedOut`].
    pub fn enforce_deadline(&mut self, now_epoch_secs: u64) -> Result<bool, AgentError> {
        if self.state.is_terminal() {
            return Ok(false);
        }
        if let Some(deadline) = self.deadline_epoch_secs
            && now_epoch_secs >= deadline
        {
            if let Some(pending) = self.pending_approval.take() {
                self.approval_history.push(ApprovalRecord {
                    request: pending.request,
                    decision: ApprovalDecision::TimedOut,
                    reviewer_note: Some("task deadline reached".to_string()),
                });
                self.push_audit(
                    self.state,
                    TaskAuditEventKind::ApprovalRecorded,
                    Some(pending.step_id.clone()),
                    "approval timed out due to task deadline".to_string(),
                );
                self.transition(
                    TaskState::TimedOut,
                    Some(pending.step_id),
                    "task deadline exceeded",
                )?;
            } else {
                self.transition(TaskState::TimedOut, None, "task deadline exceeded")?;
            }
            return Ok(true);
        }

        if self.state == TaskState::AwaitingApproval
            && let Some(pending) = &self.pending_approval
            && pending.request.is_expired_at(now_epoch_secs)
            && let Some(expired) = self.pending_approval.take()
        {
            self.approval_history.push(ApprovalRecord {
                request: expired.request,
                decision: ApprovalDecision::TimedOut,
                reviewer_note: Some("approval deadline reached".to_string()),
            });
            self.push_audit(
                self.state,
                TaskAuditEventKind::ApprovalRecorded,
                Some(expired.step_id.clone()),
                "approval request expired".to_string(),
            );
            self.transition(
                TaskState::TimedOut,
                Some(expired.step_id),
                "approval deadline exceeded",
            )?;
            return Ok(true);
        }

        Ok(false)
    }

    /// Evaluates a proposed tool call via `rusted-policy` at timestamp `0` and dispatches only if authorized.
    pub fn evaluate_and_dispatch_step<D: ToolDispatcher>(
        &mut self,
        context: &PolicyContext,
        step_id: &PlanStepId,
        proposal: &ToolProposal,
        dispatcher: &mut D,
    ) -> Result<StepDispatchOutcome, AgentError> {
        self.evaluate_and_dispatch_step_at(context, step_id, proposal, 0, dispatcher)
    }

    /// Evaluates a proposed tool call via `rusted-policy` at `now_epoch_secs` and dispatches only if authorized.
    pub fn evaluate_and_dispatch_step_at<D: ToolDispatcher>(
        &mut self,
        context: &PolicyContext,
        step_id: &PlanStepId,
        proposal: &ToolProposal,
        now_epoch_secs: u64,
        dispatcher: &mut D,
    ) -> Result<StepDispatchOutcome, AgentError> {
        self.evaluate_and_dispatch_step_inner(
            context,
            step_id,
            proposal,
            now_epoch_secs,
            dispatcher,
            false,
        )
    }

    /// Evaluates and dispatches a step while treating recoverable guest execution errors
    /// as observations so an adaptive loop can adjust its plan instead of failing terminally.
    pub fn evaluate_and_dispatch_recoverable_step_at<D: ToolDispatcher>(
        &mut self,
        context: &PolicyContext,
        step_id: &PlanStepId,
        proposal: &ToolProposal,
        now_epoch_secs: u64,
        dispatcher: &mut D,
    ) -> Result<StepDispatchOutcome, AgentError> {
        self.evaluate_and_dispatch_step_inner(
            context,
            step_id,
            proposal,
            now_epoch_secs,
            dispatcher,
            true,
        )
    }

    fn evaluate_and_dispatch_step_inner<D: ToolDispatcher>(
        &mut self,
        context: &PolicyContext,
        step_id: &PlanStepId,
        proposal: &ToolProposal,
        now_epoch_secs: u64,
        dispatcher: &mut D,
        allow_recoverable_observation: bool,
    ) -> Result<StepDispatchOutcome, AgentError> {
        if self.state != TaskState::Validating {
            return Err(AgentError::InvalidState {
                state: self.state,
                operation: "evaluate_and_dispatch_step".to_string(),
            });
        }
        if self.enforce_deadline(now_epoch_secs)? {
            return Ok(StepDispatchOutcome::TimedOut);
        }
        if self.cancelled {
            self.transition(
                TaskState::Cancelled,
                Some(step_id.clone()),
                "task cancelled before step dispatch",
            )?;
            return Ok(StepDispatchOutcome::Cancelled);
        }

        if let Some(plan) = &self.plan {
            let Some(step) = plan.steps.iter().find(|s| &s.id == step_id) else {
                return Err(AgentError::Domain(DomainError::validation(format!(
                    "step '{}' does not exist in attached plan",
                    step_id
                ))));
            };
            if step.tool_name != proposal.tool_name {
                return Err(AgentError::Domain(DomainError::validation(format!(
                    "proposal tool '{}' does not match planned tool '{}'",
                    proposal.tool_name, step.tool_name
                ))));
            }
            for dep in &step.depends_on {
                if !self.completed_steps.contains(dep.as_str()) {
                    return Err(AgentError::Domain(DomainError::validation(format!(
                        "step '{}' dependency '{}' has not completed verification",
                        step_id, dep
                    ))));
                }
            }
        }

        self.approval_nonce += 1;
        let approval_id = format!("{}:{}:{}", self.task_id, step_id, self.approval_nonce);
        let decision = PolicyEngine::evaluate_at(
            context,
            &self.task_id,
            step_id,
            proposal,
            now_epoch_secs,
            approval_id,
        );
        match decision {
            PolicyDecision::Denied { reason, .. } => {
                self.push_audit(
                    self.state,
                    TaskAuditEventKind::PolicyEvaluated,
                    Some(step_id.clone()),
                    format!("policy denied '{}': {reason}", proposal.tool_name),
                );
                self.transition(
                    TaskState::Blocked,
                    Some(step_id.clone()),
                    "step blocked by policy",
                )?;
                Ok(StepDispatchOutcome::Blocked { reason })
            }
            PolicyDecision::RequiresApproval {
                request,
                classification,
            } => {
                self.push_audit(
                    self.state,
                    TaskAuditEventKind::PolicyEvaluated,
                    Some(step_id.clone()),
                    format!(
                        "policy requires approval for '{}' ({:?})",
                        classification.tool_name, classification.risk_tier
                    ),
                );
                self.pending_approval = Some(PendingApproval {
                    step_id: step_id.clone(),
                    proposal: proposal.clone(),
                    classification,
                    request: request.clone(),
                });
                self.transition(
                    TaskState::AwaitingApproval,
                    Some(step_id.clone()),
                    "awaiting human approval",
                )?;
                Ok(StepDispatchOutcome::AwaitingApproval(request))
            }
            PolicyDecision::Authorized(call) => {
                let classification = call.classification().clone();
                self.push_audit(
                    self.state,
                    TaskAuditEventKind::PolicyEvaluated,
                    Some(step_id.clone()),
                    format!(
                        "policy authorized '{}' ({:?})",
                        classification.tool_name, classification.risk_tier
                    ),
                );
                self.transition(
                    TaskState::Executing,
                    Some(step_id.clone()),
                    "executing authorized step",
                )?;
                let result = dispatcher.dispatch(step_id, call)?;
                self.handle_tool_result(
                    step_id,
                    &classification,
                    result,
                    allow_recoverable_observation,
                )
            }
        }
    }

    /// Resolves a pending human approval in [`TaskState::AwaitingApproval`] at timestamp `0`.
    pub fn resolve_approval_and_dispatch<D: ToolDispatcher>(
        &mut self,
        context: &PolicyContext,
        decision: ApprovalDecision,
        reviewer_note: Option<String>,
        dispatcher: &mut D,
    ) -> Result<StepDispatchOutcome, AgentError> {
        self.resolve_approval_and_dispatch_at(context, decision, reviewer_note, 0, dispatcher)
    }

    /// Resolves a pending human approval in [`TaskState::AwaitingApproval`] at `now_epoch_secs`.
    pub fn resolve_approval_and_dispatch_at<D: ToolDispatcher>(
        &mut self,
        context: &PolicyContext,
        decision: ApprovalDecision,
        reviewer_note: Option<String>,
        now_epoch_secs: u64,
        dispatcher: &mut D,
    ) -> Result<StepDispatchOutcome, AgentError> {
        self.prepare_approval_at(context, decision, reviewer_note, now_epoch_secs)?
            .dispatch(self, dispatcher)
    }

    /// Restore an unconsumed review only if the original policy and plan still match.
    pub fn restore_pending_approval(
        &mut self,
        plan: &TaskPlan,
        context: &PolicyContext,
        request: &ApprovalRequest,
        issued_at: u64,
    ) -> Result<(), AgentError> {
        let invalid = || {
            AgentError::Domain(DomainError::validation(
                "approval scope, plan or policy changed during interruption",
            ))
        };
        plan.validate()?;
        let step = plan
            .steps
            .iter()
            .find(|step| step.id == request.step_id)
            .ok_or_else(invalid)?;
        let prefix = format!("{}:{}:", self.task_id, step.id);
        let nonce = request
            .approval_id
            .strip_prefix(&prefix)
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|n| *n > 0 && *n < u64::MAX)
            .ok_or_else(invalid)?;
        if self.state != TaskState::AwaitingApproval
            || self.pending_approval.is_some()
            || plan.task_id != self.task_id
            || step.tool_name != request.tool_name
            || self.consumed_approval_ids.contains(&request.approval_id)
        {
            return Err(invalid());
        }
        let proposal = ToolProposal {
            schema_version: rusted_types::CONTRACT_SCHEMA_VERSION,
            tool_name: request.tool_name.clone(),
            arguments: request.arguments.clone(),
        };
        let PolicyDecision::RequiresApproval {
            request: evaluated,
            classification,
        } = PolicyEngine::evaluate_at(
            context,
            &self.task_id,
            &step.id,
            &proposal,
            issued_at,
            request.approval_id.clone(),
        )
        else {
            return Err(invalid());
        };
        if &evaluated != request {
            return Err(invalid());
        }
        self.approval_nonce = nonce;
        self.plan = Some(plan.clone());
        self.pending_approval = Some(PendingApproval {
            step_id: step.id.clone(),
            proposal,
            classification,
            request: evaluated,
        });
        Ok(())
    }

    /// Checks approval, deadline and policy without performing any external effect.
    pub fn prepare_approval_at(
        &mut self,
        context: &PolicyContext,
        decision: ApprovalDecision,
        reviewer_note: Option<String>,
        now_epoch_secs: u64,
    ) -> Result<PreparedApproval, AgentError> {
        if self.state != TaskState::AwaitingApproval {
            return Err(AgentError::InvalidState {
                state: self.state,
                operation: "resolve_approval_and_dispatch".to_string(),
            });
        }
        if self.enforce_deadline(now_epoch_secs)? {
            return Ok(PreparedApproval::Settled(StepDispatchOutcome::TimedOut));
        }
        if self.cancelled {
            let _ = self.pending_approval.take();
            self.transition(
                TaskState::Cancelled,
                None,
                "task cancelled while awaiting approval",
            )?;
            return Ok(PreparedApproval::Settled(StepDispatchOutcome::Cancelled));
        }

        let Some(pending) = self.pending_approval.take() else {
            return Err(AgentError::InvalidState {
                state: self.state,
                operation: "missing pending approval record".to_string(),
            });
        };

        self.approval_history.push(ApprovalRecord {
            request: pending.request.clone(),
            decision,
            reviewer_note,
        });
        self.push_audit(
            self.state,
            TaskAuditEventKind::ApprovalRecorded,
            Some(pending.step_id.clone()),
            format!("approval decision recorded: {decision:?}"),
        );

        match decision {
            ApprovalDecision::Approved => {
                if let Err(PolicyError::CapabilityDenied { reason }) =
                    PolicyEngine::verify_context_capabilities(context, &pending.classification)
                {
                    self.push_audit(
                        self.state,
                        TaskAuditEventKind::PolicyEvaluated,
                        Some(pending.step_id.clone()),
                        format!(
                            "policy revoked '{}' after approval: {reason}",
                            pending.classification.tool_name
                        ),
                    );
                    self.transition(
                        TaskState::Blocked,
                        Some(pending.step_id),
                        "capability revoked while awaiting approval",
                    )?;
                    return Ok(PreparedApproval::Settled(StepDispatchOutcome::Blocked {
                        reason,
                    }));
                }
                let call = PolicyEngine::apply_approval(
                    &pending.request,
                    &self.task_id,
                    &pending.step_id,
                    pending.classification,
                    pending.proposal,
                    decision,
                    now_epoch_secs,
                    &mut self.consumed_approval_ids,
                )?;
                self.transition(
                    TaskState::Executing,
                    Some(pending.step_id.clone()),
                    "executing human-approved step",
                )?;
                Ok(PreparedApproval::Dispatch(pending.step_id, call))
            }
            ApprovalDecision::Rejected | ApprovalDecision::Cancelled => {
                self.transition(
                    TaskState::Cancelled,
                    Some(pending.step_id),
                    "approval rejected or cancelled",
                )?;
                Ok(PreparedApproval::Settled(StepDispatchOutcome::Cancelled))
            }
            ApprovalDecision::TimedOut => {
                self.transition(
                    TaskState::TimedOut,
                    Some(pending.step_id),
                    "approval timed out",
                )?;
                Ok(PreparedApproval::Settled(StepDispatchOutcome::TimedOut))
            }
        }
    }

    /// Records observation and verification outcome while in [`TaskState::Observing`].
    pub fn record_observation_and_verify(
        &mut self,
        step_id: &PlanStepId,
        observed_ok: bool,
        summary: impl Into<String>,
        has_more_steps: bool,
    ) -> Result<TaskState, AgentError> {
        if self.state != TaskState::Observing {
            return Err(AgentError::InvalidState {
                state: self.state,
                operation: "record_observation_and_verify".to_string(),
            });
        }
        let summary_text = summary.into();
        self.transition(
            TaskState::Verifying,
            Some(step_id.clone()),
            "verifying observed step outcome",
        )?;
        self.push_audit(
            self.state,
            TaskAuditEventKind::VerificationRecorded,
            Some(step_id.clone()),
            summary_text.clone(),
        );

        if observed_ok {
            self.completed_steps.insert(step_id.as_str().to_string());
            let next = if has_more_steps {
                TaskState::Planning
            } else {
                TaskState::Completed
            };
            self.transition(next, Some(step_id.clone()), summary_text)
        } else {
            self.transition(TaskState::Failed, Some(step_id.clone()), summary_text)
        }
    }

    /// Transitions `Observing -> Verifying -> Planning` after a recoverable step failure so
    /// the agent preserves failed-attempt evidence and adapts its strategy.
    pub fn record_recoverable_failure_and_replan(
        &mut self,
        step_id: &PlanStepId,
        summary: impl Into<String>,
    ) -> Result<TaskState, AgentError> {
        if self.state != TaskState::Observing {
            return Err(AgentError::InvalidState {
                state: self.state,
                operation: "record_recoverable_failure_and_replan".to_string(),
            });
        }
        let summary_text = summary.into();
        self.transition(
            TaskState::Verifying,
            Some(step_id.clone()),
            "verifying recoverable step failure for plan adaptation",
        )?;
        self.push_audit(
            self.state,
            TaskAuditEventKind::VerificationRecorded,
            Some(step_id.clone()),
            summary_text.clone(),
        );
        self.transition(TaskState::Planning, Some(step_id.clone()), summary_text)
    }

    fn handle_tool_result(
        &mut self,
        step_id: &PlanStepId,
        classification: &ClassifiedAction,
        result: ToolExecutionResult,
        allow_recoverable_observation: bool,
    ) -> Result<StepDispatchOutcome, AgentError> {
        self.push_audit(
            self.state,
            TaskAuditEventKind::ToolExecuted,
            Some(step_id.clone()),
            format!("tool '{}' status: {:?}", result.tool_name, result.status),
        );

        match result.status {
            ToolExecutionStatus::Succeeded => {
                self.transition(
                    TaskState::Observing,
                    Some(step_id.clone()),
                    "observing state after tool success",
                )?;
                Ok(StepDispatchOutcome::Observing(result))
            }
            ToolExecutionStatus::UnknownOutcome => {
                // Never retry blindly when post-action state is uncertain; observe first.
                self.transition(
                    TaskState::Observing,
                    Some(step_id.clone()),
                    "observing uncertain tool outcome before any retry",
                )?;
                Ok(StepDispatchOutcome::Observing(result))
            }
            ToolExecutionStatus::Cancelled => {
                self.transition(
                    TaskState::Cancelled,
                    Some(step_id.clone()),
                    "tool execution cancelled",
                )?;
                Ok(StepDispatchOutcome::Cancelled)
            }
            ToolExecutionStatus::Failed | ToolExecutionStatus::TimedOut => {
                let current_retries = self.retry_count(step_id);
                let transient = result.error_category == Some(ErrorCategory::Transient);
                if classification.idempotent && transient && current_retries < MAX_STEP_RETRIES {
                    let next_attempt = current_retries + 1;
                    self.step_retries
                        .insert(step_id.as_str().to_string(), next_attempt);
                    self.transition(
                        TaskState::Recovering,
                        Some(step_id.clone()),
                        format!(
                            "transient idempotent failure; retry {next_attempt}/{MAX_STEP_RETRIES}"
                        ),
                    )?;
                    Ok(StepDispatchOutcome::RetryScheduled {
                        attempt: next_attempt,
                        result,
                    })
                } else if allow_recoverable_observation
                    && !matches!(
                        result.error_category,
                        Some(ErrorCategory::Denied | ErrorCategory::Cancelled)
                    )
                {
                    self.transition(
                        TaskState::Observing,
                        Some(step_id.clone()),
                        "observing recoverable step failure before plan adaptation",
                    )?;
                    Ok(StepDispatchOutcome::Observing(result))
                } else {
                    self.transition(
                        TaskState::Failed,
                        Some(step_id.clone()),
                        "step failed without retry eligibility",
                    )?;
                    Ok(StepDispatchOutcome::Failed(result))
                }
            }
        }
    }

    fn push_audit(
        &mut self,
        state: TaskState,
        kind: TaskAuditEventKind,
        step_id: Option<PlanStepId>,
        summary: String,
    ) {
        let sequence = self.next_sequence;
        self.next_sequence += 1;
        self.audit_log.push(TaskAuditEvent {
            sequence,
            task_id: self.task_id.clone(),
            state,
            kind,
            step_id,
            summary,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusted_types::{CONTRACT_SCHEMA_VERSION, PlanStep};
    use serde_json::json;
    use std::collections::VecDeque;

    struct ScriptedDispatcher {
        dispatched_tools: Vec<String>,
        outcomes: VecDeque<ToolExecutionResult>,
    }

    impl ScriptedDispatcher {
        fn new(outcomes: Vec<ToolExecutionResult>) -> Self {
            Self {
                dispatched_tools: Vec::new(),
                outcomes: outcomes.into_iter().collect(),
            }
        }
    }

    impl ToolDispatcher for ScriptedDispatcher {
        fn dispatch(
            &mut self,
            step_id: &PlanStepId,
            call: AuthorizedToolCall,
        ) -> Result<ToolExecutionResult, AgentError> {
            self.dispatched_tools
                .push(call.proposal().tool_name.clone());
            self.outcomes
                .pop_front()
                .ok_or_else(|| AgentError::Dispatch {
                    step_id: step_id.clone(),
                    reason: "no scripted outcome available".to_string(),
                })
        }
    }

    fn simple_plan(
        task_id: &TaskId,
        step_id: &PlanStepId,
        tool_name: &str,
    ) -> Result<TaskPlan, Box<dyn std::error::Error>> {
        Ok(TaskPlan {
            schema_version: CONTRACT_SCHEMA_VERSION,
            task_id: task_id.clone(),
            goal: "Run verified step".to_string(),
            steps: vec![PlanStep {
                id: step_id.clone(),
                description: "Execute step".to_string(),
                tool_name: tool_name.to_string(),
                depends_on: vec![],
                expected_outcome: "Verified outcome".to_string(),
                timeout_secs: 15,
            }],
        })
    }

    #[test]
    fn denied_policy_blocks_before_dispatcher_and_records_audit()
    -> Result<(), Box<dyn std::error::Error>> {
        let task_id = TaskId::new("task-agent-deny")?;
        let step_id = PlanStepId::new("step-1")?;
        let mut record = TaskRecord::new(task_id.clone());
        record.transition(TaskState::Understanding, None, "parsed goal")?;
        record.transition(TaskState::Planning, None, "building plan")?;
        record.attach_plan(simple_plan(&task_id, &step_id, "guest_network_request")?)?;
        record.transition(TaskState::Validating, Some(step_id.clone()), "validating")?;

        let mut args = BTreeMap::new();
        args.insert("url".to_string(), json!("https://example.com"));
        let proposal = ToolProposal {
            schema_version: CONTRACT_SCHEMA_VERSION,
            tool_name: "guest_network_request".to_string(),
            arguments: args,
        };

        let mut dispatcher = ScriptedDispatcher::new(vec![]);
        let outcome = record.evaluate_and_dispatch_step(
            &PolicyContext::default(),
            &step_id,
            &proposal,
            &mut dispatcher,
        )?;
        assert!(matches!(outcome, StepDispatchOutcome::Blocked { .. }));
        assert_eq!(record.state(), TaskState::Blocked);
        assert!(dispatcher.dispatched_tools.is_empty());
        assert!(
            record
                .audit_log()
                .iter()
                .any(|e| e.kind == TaskAuditEventKind::PolicyEvaluated)
        );
        Ok(())
    }

    #[test]
    fn approval_gates_execution_and_completes_via_observe_verify()
    -> Result<(), Box<dyn std::error::Error>> {
        let task_id = TaskId::new("task-agent-approve")?;
        let step_id = PlanStepId::new("step-shell")?;
        let mut record = TaskRecord::new(task_id.clone());
        record.transition(TaskState::Understanding, None, "parsed goal")?;
        record.transition(TaskState::Planning, None, "building plan")?;
        record.attach_plan(simple_plan(&task_id, &step_id, "guest_shell")?)?;
        record.transition(TaskState::Validating, Some(step_id.clone()), "validating")?;

        let mut args = BTreeMap::new();
        args.insert("command".to_string(), json!("uname -a"));
        let proposal = ToolProposal {
            schema_version: CONTRACT_SCHEMA_VERSION,
            tool_name: "guest_shell".to_string(),
            arguments: args,
        };

        let mut dispatcher = ScriptedDispatcher::new(vec![ToolExecutionResult {
            step_id: step_id.clone(),
            tool_name: "guest_shell".to_string(),
            status: ToolExecutionStatus::Succeeded,
            error_category: None,
            summary: "Linux guest".to_string(),
            observed_state: Some("exit 0".to_string()),
        }]);

        let context = PolicyContext::with_standard_guest_capabilities();
        let first =
            record.evaluate_and_dispatch_step(&context, &step_id, &proposal, &mut dispatcher)?;
        assert!(matches!(first, StepDispatchOutcome::AwaitingApproval(_)));
        assert_eq!(record.state(), TaskState::AwaitingApproval);
        assert!(dispatcher.dispatched_tools.is_empty());

        let second = record.resolve_approval_and_dispatch(
            &context,
            ApprovalDecision::Approved,
            Some("operator approved".to_string()),
            &mut dispatcher,
        )?;
        assert!(matches!(second, StepDispatchOutcome::Observing(_)));
        assert_eq!(record.state(), TaskState::Observing);
        assert_eq!(dispatcher.dispatched_tools, vec!["guest_shell".to_string()]);
        assert_eq!(record.approval_history().len(), 1);

        let terminal = record.record_observation_and_verify(
            &step_id,
            true,
            "verified guest shell output",
            false,
        )?;
        assert_eq!(terminal, TaskState::Completed);
        Ok(())
    }

    #[test]
    fn transient_idempotent_retries_bounded_to_two_and_non_idempotent_never_retries()
    -> Result<(), Box<dyn std::error::Error>> {
        // 1. Idempotent tool retries up to MAX_STEP_RETRIES (2) then fails on 3rd failure.
        let task_id = TaskId::new("task-retry-ok")?;
        let step_id = PlanStepId::new("step-shot")?;
        let mut record = TaskRecord::new(task_id.clone());
        record.transition(TaskState::Understanding, None, "parsed")?;
        record.transition(TaskState::Planning, None, "planned")?;
        record.attach_plan(simple_plan(&task_id, &step_id, "guest_screenshot")?)?;

        let transient_fail = ToolExecutionResult {
            step_id: step_id.clone(),
            tool_name: "guest_screenshot".to_string(),
            status: ToolExecutionStatus::TimedOut,
            error_category: Some(ErrorCategory::Transient),
            summary: "transient timeout".to_string(),
            observed_state: None,
        };
        let mut dispatcher = ScriptedDispatcher::new(vec![
            transient_fail.clone(),
            transient_fail.clone(),
            transient_fail,
        ]);
        let proposal = ToolProposal {
            schema_version: CONTRACT_SCHEMA_VERSION,
            tool_name: "guest_screenshot".to_string(),
            arguments: BTreeMap::new(),
        };

        // Attempt 1 -> RetryScheduled(1)
        record.transition(TaskState::Validating, Some(step_id.clone()), "attempt 1")?;
        let out1 = record.evaluate_and_dispatch_step(
            &PolicyContext::default(),
            &step_id,
            &proposal,
            &mut dispatcher,
        )?;
        assert!(matches!(
            out1,
            StepDispatchOutcome::RetryScheduled { attempt: 1, .. }
        ));
        assert_eq!(record.state(), TaskState::Recovering);

        // Attempt 2 -> RetryScheduled(2)
        record.transition(TaskState::Validating, Some(step_id.clone()), "attempt 2")?;
        let out2 = record.evaluate_and_dispatch_step(
            &PolicyContext::default(),
            &step_id,
            &proposal,
            &mut dispatcher,
        )?;
        assert!(matches!(
            out2,
            StepDispatchOutcome::RetryScheduled { attempt: 2, .. }
        ));
        assert_eq!(record.state(), TaskState::Recovering);

        // Attempt 3 -> Failed (budget exhausted)
        record.transition(TaskState::Validating, Some(step_id.clone()), "attempt 3")?;
        let out3 = record.evaluate_and_dispatch_step(
            &PolicyContext::default(),
            &step_id,
            &proposal,
            &mut dispatcher,
        )?;
        assert!(matches!(out3, StepDispatchOutcome::Failed(_)));
        assert_eq!(record.state(), TaskState::Failed);

        // 2. Non-idempotent tool (guest_fs_write) must NEVER auto-retry even on Transient failure.
        let task_id_2 = TaskId::new("task-no-retry")?;
        let step_id_2 = PlanStepId::new("step-write")?;
        let mut record_2 = TaskRecord::new(task_id_2.clone());
        record_2.transition(TaskState::Understanding, None, "parsed")?;
        record_2.transition(TaskState::Planning, None, "planned")?;
        record_2.attach_plan(simple_plan(&task_id_2, &step_id_2, "guest_fs_write")?)?;
        record_2.transition(TaskState::Validating, Some(step_id_2.clone()), "attempt 1")?;

        let mut args = BTreeMap::new();
        args.insert("path".to_string(), json!("/tmp/out.txt"));
        let write_prop = ToolProposal {
            schema_version: CONTRACT_SCHEMA_VERSION,
            tool_name: "guest_fs_write".to_string(),
            arguments: args,
        };
        let mut write_dispatcher = ScriptedDispatcher::new(vec![ToolExecutionResult {
            step_id: step_id_2.clone(),
            tool_name: "guest_fs_write".to_string(),
            status: ToolExecutionStatus::Failed,
            error_category: Some(ErrorCategory::Transient),
            summary: "transient io failure".to_string(),
            observed_state: None,
        }]);
        let write_out = record_2.evaluate_and_dispatch_step(
            &PolicyContext::with_standard_guest_capabilities(),
            &step_id_2,
            &write_prop,
            &mut write_dispatcher,
        )?;
        assert!(matches!(write_out, StepDispatchOutcome::Failed(_)));
        assert_eq!(record_2.retry_count(&step_id_2), 0);
        assert_eq!(record_2.state(), TaskState::Failed);

        Ok(())
    }

    #[test]
    fn unknown_outcome_moves_to_observing_without_auto_retry()
    -> Result<(), Box<dyn std::error::Error>> {
        let task_id = TaskId::new("task-unknown-outcome")?;
        let step_id = PlanStepId::new("step-shot")?;
        let mut record = TaskRecord::new(task_id.clone());
        record.transition(TaskState::Understanding, None, "parsed")?;
        record.transition(TaskState::Planning, None, "planned")?;
        record.attach_plan(simple_plan(&task_id, &step_id, "guest_screenshot")?)?;
        record.transition(TaskState::Validating, Some(step_id.clone()), "validating")?;

        let mut dispatcher = ScriptedDispatcher::new(vec![ToolExecutionResult {
            step_id: step_id.clone(),
            tool_name: "guest_screenshot".to_string(),
            status: ToolExecutionStatus::UnknownOutcome,
            error_category: Some(ErrorCategory::Transient),
            summary: "uncertain response".to_string(),
            observed_state: None,
        }]);
        let proposal = ToolProposal {
            schema_version: CONTRACT_SCHEMA_VERSION,
            tool_name: "guest_screenshot".to_string(),
            arguments: BTreeMap::new(),
        };
        let out = record.evaluate_and_dispatch_step(
            &PolicyContext::default(),
            &step_id,
            &proposal,
            &mut dispatcher,
        )?;
        assert!(matches!(out, StepDispatchOutcome::Observing(_)));
        assert_eq!(record.state(), TaskState::Observing);
        assert_eq!(record.retry_count(&step_id), 0);
        Ok(())
    }

    #[test]
    fn approval_expiry_and_rejection_terminate_without_dispatch()
    -> Result<(), Box<dyn std::error::Error>> {
        // 1. Expired approval transitions to TimedOut without dispatching.
        let task_id = TaskId::new("task-appr-expire")?;
        let step_id = PlanStepId::new("step-shell")?;
        let mut record = TaskRecord::new(task_id.clone());
        record.transition(TaskState::Understanding, None, "parsed")?;
        record.transition(TaskState::Planning, None, "planned")?;
        record.attach_plan(simple_plan(&task_id, &step_id, "guest_shell")?)?;
        record.transition(TaskState::Validating, Some(step_id.clone()), "validating")?;

        let mut args = BTreeMap::new();
        args.insert("command".to_string(), json!("ls"));
        let proposal = ToolProposal {
            schema_version: CONTRACT_SCHEMA_VERSION,
            tool_name: "guest_shell".to_string(),
            arguments: args,
        };
        let context = PolicyContext::with_standard_guest_capabilities();
        let mut dispatcher = ScriptedDispatcher::new(vec![]);
        let first = record.evaluate_and_dispatch_step_at(
            &context,
            &step_id,
            &proposal,
            1000,
            &mut dispatcher,
        )?;
        let StepDispatchOutcome::AwaitingApproval(req) = first else {
            return Err("expected AwaitingApproval".into());
        };
        let outcome = record.resolve_approval_and_dispatch_at(
            &context,
            ApprovalDecision::Approved,
            Some("too late".to_string()),
            req.expires_at_epoch_secs,
            &mut dispatcher,
        )?;
        assert_eq!(outcome, StepDispatchOutcome::TimedOut);
        assert_eq!(record.state(), TaskState::TimedOut);
        assert!(dispatcher.dispatched_tools.is_empty());

        // 2. Rejected approval transitions to Cancelled without dispatching.
        let task_id_2 = TaskId::new("task-appr-reject")?;
        let step_id_2 = PlanStepId::new("step-shell")?;
        let mut record_2 = TaskRecord::new(task_id_2.clone());
        record_2.transition(TaskState::Understanding, None, "parsed")?;
        record_2.transition(TaskState::Planning, None, "planned")?;
        record_2.attach_plan(simple_plan(&task_id_2, &step_id_2, "guest_shell")?)?;
        record_2.transition(TaskState::Validating, Some(step_id_2.clone()), "validating")?;

        let _ = record_2.evaluate_and_dispatch_step_at(
            &context,
            &step_id_2,
            &proposal,
            1000,
            &mut dispatcher,
        )?;
        let rejected = record_2.resolve_approval_and_dispatch_at(
            &context,
            ApprovalDecision::Rejected,
            Some("operator denied".to_string()),
            1010,
            &mut dispatcher,
        )?;
        assert_eq!(rejected, StepDispatchOutcome::Cancelled);
        assert_eq!(record_2.state(), TaskState::Cancelled);
        assert!(dispatcher.dispatched_tools.is_empty());
        Ok(())
    }

    #[test]
    fn cancellation_and_deadline_propagate_and_preserve_audit_order()
    -> Result<(), Box<dyn std::error::Error>> {
        // 1. User cancellation while AwaitingApproval records ApprovalRecorded + Cancelled.
        let task_id = TaskId::new("task-cancel-prop")?;
        let step_id = PlanStepId::new("step-shell")?;
        let mut record = TaskRecord::new(task_id.clone());
        record.transition(TaskState::Understanding, None, "parsed")?;
        record.transition(TaskState::Planning, None, "planned")?;
        record.attach_plan(simple_plan(&task_id, &step_id, "guest_shell")?)?;
        record.transition(TaskState::Validating, Some(step_id.clone()), "validating")?;

        let mut args = BTreeMap::new();
        args.insert("command".to_string(), json!("pwd"));
        let proposal = ToolProposal {
            schema_version: CONTRACT_SCHEMA_VERSION,
            tool_name: "guest_shell".to_string(),
            arguments: args,
        };
        let mut dispatcher = ScriptedDispatcher::new(vec![]);
        let _ = record.evaluate_and_dispatch_step(
            &PolicyContext::with_standard_guest_capabilities(),
            &step_id,
            &proposal,
            &mut dispatcher,
        )?;
        assert_eq!(record.state(), TaskState::AwaitingApproval);

        let cancelled_state = record.cancel("user pressed cancel")?;
        assert_eq!(cancelled_state, TaskState::Cancelled);
        assert!(record.is_cancelled());
        assert!(record.cancel("duplicate cancel").is_err());

        // Verify strictly monotonic audit sequence numbers.
        for (idx, event) in record.audit_log().iter().enumerate() {
            assert_eq!(event.sequence, (idx as u64) + 1);
            assert_eq!(event.task_id, task_id);
        }

        // 2. Task-level deadline transitions active task to TimedOut before dispatch.
        let task_id_2 = TaskId::new("task-deadline-prop")?;
        let step_id_2 = PlanStepId::new("step-shot")?;
        let mut record_2 = TaskRecord::with_deadline(task_id_2.clone(), Some(500));
        record_2.transition(TaskState::Understanding, None, "parsed")?;
        record_2.transition(TaskState::Planning, None, "planned")?;
        record_2.attach_plan(simple_plan(&task_id_2, &step_id_2, "guest_screenshot")?)?;
        record_2.transition(TaskState::Validating, Some(step_id_2.clone()), "validating")?;

        let shot_prop = ToolProposal {
            schema_version: CONTRACT_SCHEMA_VERSION,
            tool_name: "guest_screenshot".to_string(),
            arguments: BTreeMap::new(),
        };
        let out = record_2.evaluate_and_dispatch_step_at(
            &PolicyContext::default(),
            &step_id_2,
            &shot_prop,
            500,
            &mut dispatcher,
        )?;
        assert_eq!(out, StepDispatchOutcome::TimedOut);
        assert_eq!(record_2.state(), TaskState::TimedOut);
        assert!(dispatcher.dispatched_tools.is_empty());
        Ok(())
    }

    #[test]
    fn step_dependencies_must_complete_verification_before_dispatch()
    -> Result<(), Box<dyn std::error::Error>> {
        let task_id = TaskId::new("task-deps-order")?;
        let s1 = PlanStepId::new("step-1")?;
        let s2 = PlanStepId::new("step-2")?;
        let plan = TaskPlan {
            schema_version: CONTRACT_SCHEMA_VERSION,
            task_id: task_id.clone(),
            goal: "Two-step plan".to_string(),
            steps: vec![
                PlanStep {
                    id: s1.clone(),
                    description: "Screenshot".to_string(),
                    tool_name: "guest_screenshot".to_string(),
                    depends_on: vec![],
                    expected_outcome: "Captured".to_string(),
                    timeout_secs: 15,
                },
                PlanStep {
                    id: s2.clone(),
                    description: "Read file".to_string(),
                    tool_name: "guest_fs_read".to_string(),
                    depends_on: vec![s1.clone()],
                    expected_outcome: "Read".to_string(),
                    timeout_secs: 15,
                },
            ],
        };

        let mut record = TaskRecord::new(task_id);
        record.transition(TaskState::Understanding, None, "parsed")?;
        record.transition(TaskState::Planning, None, "planned")?;
        record.attach_plan(plan)?;
        record.transition(TaskState::Validating, Some(s2.clone()), "try step-2 early")?;

        let mut args = BTreeMap::new();
        args.insert("path".to_string(), json!("/tmp/x"));
        let read_prop = ToolProposal {
            schema_version: CONTRACT_SCHEMA_VERSION,
            tool_name: "guest_fs_read".to_string(),
            arguments: args,
        };
        let mut dispatcher = ScriptedDispatcher::new(vec![]);
        assert!(
            record
                .evaluate_and_dispatch_step(
                    &PolicyContext::default(),
                    &s2,
                    &read_prop,
                    &mut dispatcher
                )
                .is_err()
        );
        assert!(dispatcher.dispatched_tools.is_empty());
        Ok(())
    }

    #[test]
    fn capability_revoked_while_awaiting_approval_blocks_without_dispatch()
    -> Result<(), Box<dyn std::error::Error>> {
        let task_id = TaskId::new("task-revoke-awaiting")?;
        let step_id = PlanStepId::new("step-shell")?;
        let mut record = TaskRecord::new(task_id.clone());
        record.transition(TaskState::Understanding, None, "parsed")?;
        record.transition(TaskState::Planning, None, "planned")?;
        record.attach_plan(simple_plan(&task_id, &step_id, "guest_shell")?)?;
        record.transition(TaskState::Validating, Some(step_id.clone()), "validating")?;

        let mut args = BTreeMap::new();
        args.insert("command".to_string(), json!("uname -a"));
        let proposal = ToolProposal {
            schema_version: CONTRACT_SCHEMA_VERSION,
            tool_name: "guest_shell".to_string(),
            arguments: args,
        };
        let mut dispatcher = ScriptedDispatcher::new(vec![]);
        let granted_ctx = PolicyContext::with_standard_guest_capabilities();
        let first = record.evaluate_and_dispatch_step_at(
            &granted_ctx,
            &step_id,
            &proposal,
            1000,
            &mut dispatcher,
        )?;
        assert!(matches!(first, StepDispatchOutcome::AwaitingApproval(_)));

        // Revoke GuestShell before approval is resolved (fall back to R0 default).
        let revoked_ctx = PolicyContext::default();
        let outcome = record.resolve_approval_and_dispatch_at(
            &revoked_ctx,
            ApprovalDecision::Approved,
            Some("approved after revoke".to_string()),
            1010,
            &mut dispatcher,
        )?;
        assert!(matches!(outcome, StepDispatchOutcome::Blocked { .. }));
        assert_eq!(record.state(), TaskState::Blocked);
        assert!(dispatcher.dispatched_tools.is_empty());
        Ok(())
    }
}
