//! A review can outlive its worker. Only a durable, unconsumed request from
//! the commit-before-dispatch protocol can be reconstructed.
use super::*;
use rusted_types::ApprovalRequest;
use serde::{Deserialize, Serialize};

const PREFIX: &str = "pending-review-v1 ";

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Review {
    pub request: ApprovalRequest,
    pub call_id: String,
    pub issued_at: u64,
    pub deadline: Option<u64>,
    pub iteration: usize,
}

impl Review {
    pub(super) fn checkpoint(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self).map(|json| format!("{PREFIX}{json}"))
    }

    pub(super) fn step_number(&self) -> Option<usize> {
        self.request
            .step_id
            .as_str()
            .strip_prefix("step-")?
            .parse()
            .ok()
    }

    fn from_audit(events: &[TaskAuditEvent]) -> Option<Self> {
        let event = events
            .iter()
            .rev()
            .find(|ev| ev.kind == TaskAuditEventKind::PolicyEvaluated)?;
        let saved: Self = serde_json::from_str(event.summary.strip_prefix(PREFIX)?).ok()?;
        (event.state == TaskState::AwaitingApproval
            && event.task_id == saved.request.task_id
            && event.step_id.as_ref() == Some(&saved.request.step_id)
            && !saved.call_id.trim().is_empty()
            && events
                .iter()
                .filter(|e| e.sequence > event.sequence)
                .all(|e| {
                    e.state == TaskState::AwaitingApproval
                        && e.kind == TaskAuditEventKind::StateTransition
                }))
        .then_some(saved)
    }
}

impl ComposedTaskService {
    pub(super) async fn restore_review(
        &self,
        task: &PersistedTask,
        events: &[TaskAuditEvent],
        policy: &PolicyContext,
    ) -> Result<Option<(TaskRecord, Review)>, ApiError> {
        let Some(saved) = Review::from_audit(events) else {
            return Ok(None);
        };
        let Some(plan) = task.plan.as_ref() else {
            return Ok(None);
        };
        let pending = self
            .storage
            .approvals
            .list_pending_approvals(Some(&task.task_id))
            .await
            .map_err(map_storage_err)?;
        let [row] = pending.as_slice() else {
            return Ok(None);
        };
        let max = self.config.limits.max_task_steps.saturating_mul(2);
        let Some(step) = saved.step_number() else {
            return Ok(None);
        };
        if saved.request != row.request
            || step == 0
            || step > max
            || saved.iteration >= max
            || task.objective != plan.goal
            || saved.issued_at > epoch_secs()
            || self
                .storage
                .tasks
                .list_tool_invocations(&task.task_id)
                .await
                .map_err(map_storage_err)?
                .iter()
                .any(|inv| inv.result.step_id == saved.request.step_id)
        {
            return Ok(None);
        }
        let mut record = TaskRecord::resume_from_state(
            task.task_id.clone(),
            task.state,
            events.last().map_or(1, |ev| ev.sequence + 1),
            saved.deadline,
        );
        if record
            .restore_pending_approval(plan, policy, &saved.request, saved.issued_at)
            .is_err()
        {
            return Ok(None);
        }
        Ok(Some((record, saved)))
    }

    /// Fail closed on pre-protocol rows, scope changes and interrupted dispatch.
    /// A previous process may have reached the guest without persisting a result.
    pub(super) async fn reconcile_review(
        &self,
        task: &PersistedTask,
        events: &[TaskAuditEvent],
    ) -> Result<bool, ApiError> {
        let (target, reason) = if task.state == TaskState::AwaitingApproval {
            if task.plan.is_none() {
                // A pre-checkpoint record without a plan uses the original timeout path.
                return Ok(false);
            }
            let policy = self.build_policy_context(None);
            let restored = self.restore_review(task, events, &policy).await?;
            match restored {
                Some((_, saved))
                    if saved.request.is_expired_at(epoch_secs())
                        || saved.deadline.is_some_and(|d| d <= epoch_secs()) =>
                {
                    (
                        TaskState::TimedOut,
                        "Interrupted approval expired before startup",
                    )
                }
                Some(_) => return Ok(false),
                None => (
                    TaskState::Blocked,
                    "Approval cannot be safely reconstructed. Review scope and guest state before starting a new task.",
                ),
            }
        } else if task.state.can_transition_to(TaskState::Failed)
            && self
                .storage
                .approvals
                .list_approvals(&task.task_id)
                .await
                .map_err(map_storage_err)?
                .iter()
                .any(|p| p.decision == Some(rusted_types::ApprovalDecision::Approved))
        {
            (
                TaskState::Failed,
                "Interrupted after approval. Outcome uncertain. Inspect the guest and audit before resubmitting. No action replayed.",
            )
        } else {
            return Ok(false);
        };
        let event = TaskAuditEvent {
            sequence: events.last().map_or(1, |ev| ev.sequence + 1),
            task_id: task.task_id.clone(),
            state: target,
            kind: TaskAuditEventKind::StateTransition,
            step_id: None,
            summary: reason.to_owned(),
        };
        self.storage
            .tasks
            .update_task_state_and_audit(
                &task.task_id,
                target,
                task.plan.as_ref(),
                Some(reason),
                &[event],
            )
            .await
            .map_err(map_storage_err)?;
        Ok(true)
    }
}
