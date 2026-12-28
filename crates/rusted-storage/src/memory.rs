//! Thread-safe, transactional in-memory reference store implementing all repository traits.

use crate::error::StorageError;
use crate::models::{
    ArtifactId, ArtifactMetadata, PersistedApproval, PersistedTask, RecoveryRecord, TaskListFilter,
    ToolInvocationRecord, validate_audit_event, validate_no_secrets,
};
use crate::traits::{
    ApprovalRepository, ArtifactRepository, AuditRepository, HierarchyAndLearningRepository,
    StorageFuture, TaskRepository,
};
use rusted_types::{
    AgentConversationMessage, ApprovalRecord, ApprovalRequest, GuiActionAuditRecord,
    PlanRevisionRecord, ReusableSkill, SubtaskRecord, TaskAuditEvent, TaskExecutionControls,
    TaskId, TaskPlan, TaskState, TemporaryLesson,
};
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::sync::RwLock;
use tracing::debug;

mod projects;

#[derive(Debug, Default)]
struct StoreState {
    project_cleanup: std::collections::BTreeSet<String>,
    projects: BTreeMap<
        String,
        (
            rusted_types::project::Project,
            Vec<rusted_types::project::ProjectEvent>,
        ),
    >,
    tasks: BTreeMap<String, PersistedTask>,
    audit_events: BTreeMap<String, Vec<TaskAuditEvent>>,
    approvals: BTreeMap<String, PersistedApproval>,
    artifacts: BTreeMap<String, ArtifactMetadata>,
    tool_invocations: BTreeMap<String, Vec<ToolInvocationRecord>>,
    recovery_records: BTreeMap<String, Vec<RecoveryRecord>>,
    subtasks: BTreeMap<String, BTreeMap<String, SubtaskRecord>>,
    plan_revisions: BTreeMap<String, Vec<PlanRevisionRecord>>,
    conversations: BTreeMap<String, Vec<AgentConversationMessage>>,
    gui_actions: BTreeMap<String, Vec<GuiActionAuditRecord>>,
    controls: BTreeMap<String, TaskExecutionControls>,
    lessons: BTreeMap<String, TemporaryLesson>,
    skills: BTreeMap<String, ReusableSkill>,
}

/// Thread-safe, transactional in-memory reference store for **tests and in-memory
/// prototyping only** (not production persistence; use [`crate::SqliteTaskStore`]
/// with `sqlite-sqlx` for durable storage per ADR-0007).
///
/// Enforces foreign-key checks, authoritative [`TaskState`] transitions, monotonic
/// audit event sequencing, atomic multi-record updates, and secret-hygiene validation.
#[derive(Debug, Clone, Default)]
pub struct InMemoryTaskStore {
    state: Arc<RwLock<StoreState>>,
}

impl InMemoryTaskStore {
    /// Creates a new empty [`InMemoryTaskStore`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

fn validate_events_batch(
    task_id: &TaskId,
    existing: &[TaskAuditEvent],
    incoming: &[TaskAuditEvent],
) -> Result<(), StorageError> {
    let start_seq = existing.last().map_or(1, |e| e.sequence + 1);
    for (expected_seq, event) in (start_seq..).zip(incoming.iter()) {
        if &event.task_id != task_id {
            return Err(StorageError::InvalidData {
                message: format!(
                    "audit event task_id '{}' does not match target task '{}'",
                    event.task_id, task_id
                ),
            });
        }
        validate_audit_event(event)?;
        if event.sequence != expected_seq {
            return Err(StorageError::Conflict {
                message: format!(
                    "audit event sequence {} out of order for task '{}' (expected {})",
                    event.sequence, task_id, expected_seq
                ),
            });
        }
    }
    Ok(())
}

impl TaskRepository for InMemoryTaskStore {
    fn create_task<'a>(
        &'a self,
        task: &'a PersistedTask,
    ) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            task.validate()?;
            let mut guard = self.state.write().await;
            let key = task.task_id.as_str().to_string();
            if guard.tasks.contains_key(&key) {
                return Err(StorageError::Conflict {
                    message: format!("task '{}' already exists", task.task_id),
                });
            }
            guard.tasks.insert(key.clone(), task.clone());
            guard.audit_events.insert(key, Vec::new());
            debug!(task_id = %task.task_id, state = %task.state, "persisted new task");
            Ok(())
        })
    }

    fn get_task<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Option<PersistedTask>, StorageError>> {
        Box::pin(async move {
            let guard = self.state.read().await;
            Ok(guard.tasks.get(task_id.as_str()).cloned())
        })
    }

    fn list_tasks<'a>(
        &'a self,
        filter: TaskListFilter,
    ) -> StorageFuture<'a, Result<Vec<PersistedTask>, StorageError>> {
        Box::pin(async move {
            let guard = self.state.read().await;
            let mut items: Vec<PersistedTask> = guard
                .tasks
                .values()
                .filter(|task| match &filter.states {
                    Some(states) => states.contains(&task.state),
                    None => true,
                })
                .cloned()
                .collect();

            items.sort_by(|a, b| {
                a.created_at_epoch_secs
                    .cmp(&b.created_at_epoch_secs)
                    .then_with(|| a.task_id.as_str().cmp(b.task_id.as_str()))
            });

            let offset = filter.offset.unwrap_or(0);
            let sliced = items.into_iter().skip(offset);
            let result = match filter.limit {
                Some(limit) => sliced.take(limit).collect(),
                None => sliced.collect(),
            };
            Ok(result)
        })
    }

    fn update_task_state_and_audit<'a>(
        &'a self,
        task_id: &'a TaskId,
        new_state: TaskState,
        plan: Option<&'a TaskPlan>,
        terminal_summary: Option<&'a str>,
        events: &'a [TaskAuditEvent],
    ) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            if let Some(p) = plan {
                p.validate()?;
                if &p.task_id != task_id {
                    return Err(StorageError::InvalidData {
                        message: format!(
                            "plan task_id '{}' does not match target task '{}'",
                            p.task_id, task_id
                        ),
                    });
                }
            }

            let mut guard = self.state.write().await;
            let key = task_id.as_str();
            let current_task = guard.tasks.get(key).ok_or_else(|| StorageError::NotFound {
                entity: "task",
                id: task_id.to_string(),
            })?;

            if current_task.state != new_state {
                current_task.state.transition_to(new_state)?;
            } else if current_task.state.is_terminal() {
                return Err(StorageError::InvalidData {
                    message: format!(
                        "cannot modify terminal task in state '{}'",
                        current_task.state
                    ),
                });
            }

            let existing_events = guard
                .audit_events
                .get(key)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            validate_events_batch(task_id, existing_events, events)?;

            // Resolve outstanding reviews in the same critical section as the terminal state.
            if new_state.is_terminal() {
                for approval in guard
                    .approvals
                    .values_mut()
                    .filter(|a| &a.request.task_id == task_id && a.decision.is_none())
                {
                    approval.decision = Some(if new_state == TaskState::TimedOut {
                        rusted_types::ApprovalDecision::TimedOut
                    } else {
                        rusted_types::ApprovalDecision::Cancelled
                    });
                    approval.resolved_at_epoch_secs = Some(approval.created_at_epoch_secs);
                }
            }
            if let Some(task_mut) = guard.tasks.get_mut(key) {
                task_mut.state = new_state;
                if new_state.is_terminal() {
                    task_mut.terminal_summary = terminal_summary.map(str::to_owned);
                }
                if let Some(p) = plan {
                    task_mut.plan = Some(p.clone());
                }
            }
            guard
                .audit_events
                .entry(key.to_string())
                .or_default()
                .extend_from_slice(events);

            debug!(
                task_id = %task_id,
                new_state = %new_state,
                event_count = events.len(),
                "atomically updated task state and audit events"
            );
            Ok(())
        })
    }

    fn list_recoverable_tasks<'a>(
        &'a self,
    ) -> StorageFuture<'a, Result<Vec<PersistedTask>, StorageError>> {
        Box::pin(async move {
            let guard = self.state.read().await;
            let mut recoverable: Vec<PersistedTask> = guard
                .tasks
                .values()
                .filter(|task| !task.state.is_terminal())
                .cloned()
                .collect();
            recoverable.sort_by(|a, b| {
                a.updated_at_epoch_secs
                    .cmp(&b.updated_at_epoch_secs)
                    .then_with(|| a.task_id.as_str().cmp(b.task_id.as_str()))
            });
            Ok(recoverable)
        })
    }

    fn record_recovery<'a>(
        &'a self,
        record: &'a RecoveryRecord,
    ) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            record.validate()?;
            let mut guard = self.state.write().await;
            let key = record.task_id.as_str();
            if !guard.tasks.contains_key(key) {
                return Err(StorageError::ForeignKeyViolation {
                    parent: "task",
                    id: record.task_id.to_string(),
                });
            }
            let entries = guard.recovery_records.entry(key.to_string()).or_default();
            if entries.iter().any(|r| r.recovery_id == record.recovery_id) {
                return Err(StorageError::Conflict {
                    message: format!("recovery record '{}' already exists", record.recovery_id),
                });
            }
            entries.push(record.clone());
            Ok(())
        })
    }

    fn list_recovery_records<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Vec<RecoveryRecord>, StorageError>> {
        Box::pin(async move {
            let guard = self.state.read().await;
            Ok(guard
                .recovery_records
                .get(task_id.as_str())
                .cloned()
                .unwrap_or_default())
        })
    }

    fn record_tool_invocation<'a>(
        &'a self,
        invocation: &'a ToolInvocationRecord,
    ) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            invocation.validate()?;
            let mut guard = self.state.write().await;
            let key = invocation.task_id.as_str();
            if !guard.tasks.contains_key(key) {
                return Err(StorageError::ForeignKeyViolation {
                    parent: "task",
                    id: invocation.task_id.to_string(),
                });
            }
            let entries = guard.tool_invocations.entry(key.to_string()).or_default();
            if entries
                .iter()
                .any(|item| item.invocation_id == invocation.invocation_id)
            {
                return Err(StorageError::Conflict {
                    message: format!(
                        "tool invocation '{}' already exists",
                        invocation.invocation_id
                    ),
                });
            }
            entries.push(invocation.clone());
            Ok(())
        })
    }

    fn list_tool_invocations<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Vec<ToolInvocationRecord>, StorageError>> {
        Box::pin(async move {
            let guard = self.state.read().await;
            Ok(guard
                .tool_invocations
                .get(task_id.as_str())
                .cloned()
                .unwrap_or_default())
        })
    }
}

impl ApprovalRepository for InMemoryTaskStore {
    fn record_pending_approval<'a>(
        &'a self,
        req: &'a ApprovalRequest,
    ) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            if req.approval_id.trim().is_empty() {
                return Err(StorageError::InvalidData {
                    message: "approval_id must not be empty".to_string(),
                });
            }
            validate_no_secrets(&req.reason, "approval.reason")?;

            let mut guard = self.state.write().await;
            if !guard.tasks.contains_key(req.task_id.as_str()) {
                return Err(StorageError::ForeignKeyViolation {
                    parent: "task",
                    id: req.task_id.to_string(),
                });
            }
            if guard.approvals.contains_key(&req.approval_id) {
                return Err(StorageError::Conflict {
                    message: format!("approval '{}' already exists", req.approval_id),
                });
            }

            guard.approvals.insert(
                req.approval_id.clone(),
                PersistedApproval {
                    request: req.clone(),
                    decision: None,
                    reviewer_note: None,
                    created_at_epoch_secs: req.expires_at_epoch_secs,
                    resolved_at_epoch_secs: None,
                },
            );
            Ok(())
        })
    }

    fn resolve_approval<'a>(
        &'a self,
        record: &'a ApprovalRecord,
        new_state: TaskState,
        event: &'a TaskAuditEvent,
    ) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            if let Some(note) = &record.reviewer_note {
                validate_no_secrets(note, "approval.reviewer_note")?;
            }

            let mut guard = self.state.write().await;
            let approval_id = &record.request.approval_id;
            let existing =
                guard
                    .approvals
                    .get(approval_id)
                    .ok_or_else(|| StorageError::NotFound {
                        entity: "approval",
                        id: approval_id.clone(),
                    })?;

            if existing.decision.is_some() {
                return Err(StorageError::Conflict {
                    message: format!("approval '{approval_id}' is already resolved"),
                });
            }
            if existing.request != record.request {
                return Err(StorageError::InvalidData {
                    message: format!(
                        "approval '{approval_id}' request payload does not match persisted request"
                    ),
                });
            }

            let task_id = &record.request.task_id;
            let task = guard.tasks.get(task_id.as_str()).ok_or_else(|| {
                StorageError::ForeignKeyViolation {
                    parent: "task",
                    id: task_id.to_string(),
                }
            })?;

            if task.state != TaskState::AwaitingApproval {
                return Err(StorageError::Conflict {
                    message: format!(
                        "task '{}' is in state '{}', expected 'awaiting_approval'",
                        task_id, task.state
                    ),
                });
            }
            task.state.transition_to(new_state)?;

            let existing_events = guard
                .audit_events
                .get(task_id.as_str())
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            validate_events_batch(task_id, existing_events, std::slice::from_ref(event))?;

            // Commit approval resolution, task state transition, and audit event atomically.
            if let Some(approval_mut) = guard.approvals.get_mut(approval_id) {
                approval_mut.decision = Some(record.decision);
                approval_mut.reviewer_note = record.reviewer_note.clone();
                approval_mut.resolved_at_epoch_secs = Some(approval_mut.created_at_epoch_secs);
            }
            if let Some(task_mut) = guard.tasks.get_mut(task_id.as_str()) {
                task_mut.state = new_state;
            }
            guard
                .audit_events
                .entry(task_id.as_str().to_string())
                .or_default()
                .push(event.clone());

            Ok(())
        })
    }

    fn list_approvals<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Vec<PersistedApproval>, StorageError>> {
        Box::pin(async move {
            let guard = self.state.read().await;
            let items = guard
                .approvals
                .values()
                .filter(|entry| &entry.request.task_id == task_id)
                .cloned()
                .collect();
            Ok(items)
        })
    }

    fn list_pending_approvals<'a>(
        &'a self,
        task_id: Option<&'a TaskId>,
    ) -> StorageFuture<'a, Result<Vec<PersistedApproval>, StorageError>> {
        Box::pin(async move {
            let guard = self.state.read().await;
            let items = guard
                .approvals
                .values()
                .filter(|entry| {
                    entry.decision.is_none()
                        && match task_id {
                            Some(id) => &entry.request.task_id == id,
                            None => true,
                        }
                })
                .cloned()
                .collect();
            Ok(items)
        })
    }
}

impl AuditRepository for InMemoryTaskStore {
    fn append_events<'a>(
        &'a self,
        task_id: &'a TaskId,
        events: &'a [TaskAuditEvent],
    ) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            let mut guard = self.state.write().await;
            let key = task_id.as_str();
            if !guard.tasks.contains_key(key) {
                return Err(StorageError::ForeignKeyViolation {
                    parent: "task",
                    id: task_id.to_string(),
                });
            }
            let existing = guard
                .audit_events
                .get(key)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            validate_events_batch(task_id, existing, events)?;

            guard
                .audit_events
                .entry(key.to_string())
                .or_default()
                .extend_from_slice(events);
            Ok(())
        })
    }

    fn list_events<'a>(
        &'a self,
        task_id: &'a TaskId,
        after_sequence: Option<u64>,
    ) -> StorageFuture<'a, Result<Vec<TaskAuditEvent>, StorageError>> {
        Box::pin(async move {
            let guard = self.state.read().await;
            let events = guard
                .audit_events
                .get(task_id.as_str())
                .map(|items| match after_sequence {
                    Some(seq) => items.iter().filter(|e| e.sequence > seq).cloned().collect(),
                    None => items.clone(),
                })
                .unwrap_or_default();
            Ok(events)
        })
    }
}

impl ArtifactRepository for InMemoryTaskStore {
    fn register_artifact<'a>(
        &'a self,
        meta: &'a ArtifactMetadata,
    ) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            meta.validate()?;
            let mut guard = self.state.write().await;
            if !guard.tasks.contains_key(meta.task_id.as_str()) {
                return Err(StorageError::ForeignKeyViolation {
                    parent: "task",
                    id: meta.task_id.to_string(),
                });
            }
            let key = meta.artifact_id.as_str().to_string();
            if guard.artifacts.contains_key(&key) {
                return Err(StorageError::Conflict {
                    message: format!("artifact '{}' already registered", meta.artifact_id),
                });
            }
            guard.artifacts.insert(key, meta.clone());
            Ok(())
        })
    }

    fn get_artifact<'a>(
        &'a self,
        task_id: &'a TaskId,
        artifact_id: &'a ArtifactId,
    ) -> StorageFuture<'a, Result<Option<ArtifactMetadata>, StorageError>> {
        Box::pin(async move {
            let guard = self.state.read().await;
            let found = guard
                .artifacts
                .get(artifact_id.as_str())
                .filter(|meta| &meta.task_id == task_id)
                .cloned();
            Ok(found)
        })
    }

    fn list_artifacts<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Vec<ArtifactMetadata>, StorageError>> {
        Box::pin(async move {
            let guard = self.state.read().await;
            let mut items: Vec<ArtifactMetadata> = guard
                .artifacts
                .values()
                .filter(|meta| &meta.task_id == task_id)
                .cloned()
                .collect();
            items.sort_by(|a, b| {
                a.created_at_epoch_secs
                    .cmp(&b.created_at_epoch_secs)
                    .then_with(|| a.artifact_id.cmp(&b.artifact_id))
            });
            Ok(items)
        })
    }
}

impl HierarchyAndLearningRepository for InMemoryTaskStore {
    fn recent_workflows(
        &self,
    ) -> StorageFuture<'_, Result<Vec<rusted_types::learning::WorkflowTrace>, StorageError>> {
        Box::pin(async move {
            use rusted_types::learning::WorkflowTrace;
            let guard = self.state.read().await;
            let mut tasks: Vec<_> = guard
                .tasks
                .values()
                .filter(|t| t.state == TaskState::Completed)
                .collect();
            tasks.sort_by_key(|t| std::cmp::Reverse((t.updated_at_epoch_secs, t.task_id.as_str())));
            Ok(tasks
                .into_iter()
                .take(128)
                .map(|task| {
                    let id = task.task_id.as_str();
                    let steps = guard
                        .tool_invocations
                        .get(id)
                        .into_iter()
                        .flatten()
                        .filter(|v| v.result.status == rusted_types::ToolExecutionStatus::Succeeded)
                        .take(32)
                        .map(|v| v.result.tool_name.clone())
                        .collect();
                    let grid = guard
                        .audit_events
                        .get(id)
                        .into_iter()
                        .flatten()
                        .rev()
                        .find(|e| {
                            e.kind == rusted_types::TaskAuditEventKind::LearningRecorded
                                && e.summary.starts_with("grid-v1 ")
                        })
                        .and_then(|e| serde_json::from_str(&e.summary[8..]).ok());
                    WorkflowTrace {
                        task_id: task.task_id.clone(),
                        updated_at_epoch_secs: task.updated_at_epoch_secs,
                        steps,
                        desktop: guard
                            .audit_events
                            .get(id)
                            .into_iter()
                            .flatten()
                            .rev()
                            .find(|e| {
                                e.kind == rusted_types::TaskAuditEventKind::LearningRecorded
                                    && e.summary.starts_with("app-v1 ")
                            })
                            .and_then(|e| serde_json::from_str(&e.summary[7..]).ok()),
                        grid,
                    }
                })
                .collect())
        })
    }

    fn upsert_subtask<'a>(
        &'a self,
        subtask: &'a SubtaskRecord,
    ) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            subtask
                .validate()
                .map_err(|err| StorageError::InvalidData {
                    message: err.to_string(),
                })?;
            validate_no_secrets(&subtask.title, "subtask.title")?;
            validate_no_secrets(&subtask.description, "subtask.description")?;
            let mut guard = self.state.write().await;
            let parent_key = subtask.parent_task_id.as_str().to_string();
            if !guard.tasks.contains_key(&parent_key) {
                return Err(StorageError::ForeignKeyViolation {
                    parent: "tasks",
                    id: parent_key,
                });
            }
            guard
                .subtasks
                .entry(parent_key)
                .or_default()
                .insert(subtask.subtask_id.as_str().to_string(), subtask.clone());
            Ok(())
        })
    }

    fn list_subtasks<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Vec<SubtaskRecord>, StorageError>> {
        Box::pin(async move {
            let guard = self.state.read().await;
            let mut list: Vec<SubtaskRecord> = guard
                .subtasks
                .get(task_id.as_str())
                .map(|m| m.values().cloned().collect())
                .unwrap_or_default();
            list.sort_by(|a, b| {
                a.priority
                    .cmp(&b.priority)
                    .then_with(|| a.created_at_epoch_secs.cmp(&b.created_at_epoch_secs))
                    .then_with(|| a.subtask_id.cmp(&b.subtask_id))
            });
            Ok(list)
        })
    }

    fn record_plan_revision<'a>(
        &'a self,
        revision: &'a PlanRevisionRecord,
    ) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            validate_no_secrets(&revision.reason, "plan_revision.reason")?;
            validate_no_secrets(&revision.adaptation_note, "plan_revision.adaptation_note")?;
            let mut guard = self.state.write().await;
            let key = revision.task_id.as_str().to_string();
            if !guard.tasks.contains_key(&key) {
                return Err(StorageError::ForeignKeyViolation {
                    parent: "tasks",
                    id: key,
                });
            }
            let entry = guard.plan_revisions.entry(key).or_default();
            entry.retain(|r| r.revision != revision.revision);
            entry.push(revision.clone());
            entry.sort_by_key(|r| r.revision);
            Ok(())
        })
    }

    fn list_plan_revisions<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Vec<PlanRevisionRecord>, StorageError>> {
        Box::pin(async move {
            let guard = self.state.read().await;
            Ok(guard
                .plan_revisions
                .get(task_id.as_str())
                .cloned()
                .unwrap_or_default())
        })
    }

    fn append_conversation_message<'a>(
        &'a self,
        msg: &'a AgentConversationMessage,
    ) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            validate_no_secrets(&msg.markdown, "conversation.markdown")?;
            let mut guard = self.state.write().await;
            let key = msg.task_id.as_str().to_string();
            if !guard.tasks.contains_key(&key) {
                return Err(StorageError::ForeignKeyViolation {
                    parent: "tasks",
                    id: key,
                });
            }
            let entry = guard.conversations.entry(key).or_default();
            entry.retain(|m| m.seq != msg.seq);
            entry.push(msg.clone());
            entry.sort_by_key(|m| m.seq);
            Ok(())
        })
    }

    fn list_conversation_messages<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Vec<AgentConversationMessage>, StorageError>> {
        Box::pin(async move {
            let guard = self.state.read().await;
            Ok(guard
                .conversations
                .get(task_id.as_str())
                .cloned()
                .unwrap_or_default())
        })
    }

    fn record_gui_action<'a>(
        &'a self,
        action: &'a GuiActionAuditRecord,
    ) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            validate_no_secrets(&action.purpose, "gui_action.purpose")?;
            validate_no_secrets(&action.execution_result, "gui_action.execution_result")?;
            let mut guard = self.state.write().await;
            let key = action.task_id.as_str().to_string();
            if !guard.tasks.contains_key(&key) {
                return Err(StorageError::ForeignKeyViolation {
                    parent: "tasks",
                    id: key,
                });
            }
            let entry = guard.gui_actions.entry(key).or_default();
            entry.retain(|a| a.action_id != action.action_id);
            entry.push(action.clone());
            entry.sort_by_key(|a| a.recorded_at_epoch_secs);
            Ok(())
        })
    }

    fn list_gui_actions<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Vec<GuiActionAuditRecord>, StorageError>> {
        Box::pin(async move {
            let guard = self.state.read().await;
            Ok(guard
                .gui_actions
                .get(task_id.as_str())
                .cloned()
                .unwrap_or_default())
        })
    }

    fn save_task_controls<'a>(
        &'a self,
        task_id: &'a TaskId,
        controls: &'a TaskExecutionControls,
    ) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            for note in &controls.operator_instructions {
                validate_no_secrets(note, "controls.operator_instruction")?;
            }
            let mut guard = self.state.write().await;
            let key = task_id.as_str().to_string();
            if !guard.tasks.contains_key(&key) {
                return Err(StorageError::ForeignKeyViolation {
                    parent: "tasks",
                    id: key,
                });
            }
            guard.controls.insert(key, controls.clone());
            Ok(())
        })
    }

    fn load_task_controls<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Option<TaskExecutionControls>, StorageError>> {
        Box::pin(async move {
            let guard = self.state.read().await;
            Ok(guard.controls.get(task_id.as_str()).cloned())
        })
    }

    fn upsert_lesson<'a>(
        &'a self,
        lesson: &'a TemporaryLesson,
    ) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            lesson.validate().map_err(|err| StorageError::InvalidData {
                message: err.to_string(),
            })?;
            validate_no_secrets(&lesson.markdown_body, "lesson.markdown_body")?;
            let mut guard = self.state.write().await;
            guard
                .lessons
                .insert(lesson.lesson_id.clone(), lesson.clone());
            Ok(())
        })
    }

    fn get_lesson<'a>(
        &'a self,
        lesson_id: &'a str,
    ) -> StorageFuture<'a, Result<Option<TemporaryLesson>, StorageError>> {
        Box::pin(async move {
            let guard = self.state.read().await;
            Ok(guard.lessons.get(lesson_id).cloned())
        })
    }

    fn list_lessons(&self) -> StorageFuture<'_, Result<Vec<TemporaryLesson>, StorageError>> {
        Box::pin(async move {
            let guard = self.state.read().await;
            let mut items: Vec<TemporaryLesson> = guard.lessons.values().cloned().collect();
            items.sort_by(|a, b| {
                b.updated_at_epoch_secs
                    .cmp(&a.updated_at_epoch_secs)
                    .then_with(|| a.lesson_id.cmp(&b.lesson_id))
            });
            Ok(items)
        })
    }

    fn delete_lesson<'a>(
        &'a self,
        lesson_id: &'a str,
    ) -> StorageFuture<'a, Result<bool, StorageError>> {
        Box::pin(async move {
            let mut guard = self.state.write().await;
            Ok(guard.lessons.remove(lesson_id).is_some())
        })
    }

    fn upsert_skill<'a>(
        &'a self,
        skill: &'a ReusableSkill,
    ) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            validate_no_secrets(&skill.lesson, "skill.lesson")?;
            let mut guard = self.state.write().await;
            guard.skills.insert(skill.skill_id.clone(), skill.clone());
            Ok(())
        })
    }

    fn get_skill<'a>(
        &'a self,
        skill_id: &'a str,
    ) -> StorageFuture<'a, Result<Option<ReusableSkill>, StorageError>> {
        Box::pin(async move {
            let guard = self.state.read().await;
            Ok(guard.skills.get(skill_id).cloned())
        })
    }

    fn list_skills(&self) -> StorageFuture<'_, Result<Vec<ReusableSkill>, StorageError>> {
        Box::pin(async move {
            let guard = self.state.read().await;
            let mut items: Vec<ReusableSkill> = guard.skills.values().cloned().collect();
            items.sort_by(|a, b| {
                b.last_verified_epoch_secs
                    .cmp(&a.last_verified_epoch_secs)
                    .then_with(|| a.skill_id.cmp(&b.skill_id))
            });
            Ok(items)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ArtifactKind, RuntimeFingerprint, Sha256Hex, redact_secrets};
    use rusted_types::{
        ApprovalDecision, CONTRACT_SCHEMA_VERSION, Capability, PlanStep, PlanStepId, RiskTier,
        TaskAuditEventKind,
    };
    use std::collections::BTreeSet;

    fn sample_task(
        id: &str,
        state: TaskState,
        updated_at: u64,
    ) -> Result<PersistedTask, StorageError> {
        Ok(PersistedTask {
            task_id: TaskId::new(id)?,
            objective: "Inspect guest workspace".to_string(),
            state,
            plan: None,
            workspace_grant_id: Some("grant-1".to_string()),
            created_at_epoch_secs: 1_700_000_000,
            updated_at_epoch_secs: updated_at,
            terminal_summary: None,
            runtime_fingerprint: RuntimeFingerprint {
                model_id: "gemma4-12b-qat".to_string(),
                sampling_profile_id: "deterministic-v1".to_string(),
                vm_profile_id: "ubuntu-desktop-isolated".to_string(),
            },
        })
    }

    fn sample_plan(task_id: &TaskId) -> Result<TaskPlan, StorageError> {
        let step_id = PlanStepId::new("step_1")?;
        Ok(TaskPlan {
            schema_version: CONTRACT_SCHEMA_VERSION,
            task_id: task_id.clone(),
            goal: "Capture screenshot".to_string(),
            steps: vec![PlanStep {
                id: step_id,
                description: "Capture guest screenshot".to_string(),
                tool_name: "guest_screenshot".to_string(),
                depends_on: vec![],
                expected_outcome: "PNG screenshot saved".to_string(),
                timeout_secs: 15,
            }],
        })
    }

    #[tokio::test]
    async fn atomic_state_and_audit_commits_and_rolls_back_on_error()
    -> Result<(), Box<dyn std::error::Error>> {
        let store = InMemoryTaskStore::new();
        let task = sample_task("task-atomic-1", TaskState::Queued, 1_700_000_000)?;
        let task_id = task.task_id.clone();
        store.create_task(&task).await?;

        let event1 = TaskAuditEvent {
            sequence: 1,
            task_id: task_id.clone(),
            state: TaskState::Understanding,
            kind: TaskAuditEventKind::StateTransition,
            step_id: None,
            summary: "Transitioned to understanding".to_string(),
        };
        store
            .update_task_state_and_audit(&task_id, TaskState::Understanding, None, None, &[event1])
            .await?;

        // Attempt an illegal transition (Understanding -> Executing) with a valid event:
        // neither state nor audit log may mutate.
        let bad_transition_event = TaskAuditEvent {
            sequence: 2,
            task_id: task_id.clone(),
            state: TaskState::Executing,
            kind: TaskAuditEventKind::StateTransition,
            step_id: None,
            summary: "Illegal jump".to_string(),
        };
        let err = store
            .update_task_state_and_audit(
                &task_id,
                TaskState::Executing,
                None,
                None,
                &[bad_transition_event],
            )
            .await;
        assert!(matches!(err, Err(StorageError::InvalidData { .. })));

        // Attempt a legal transition with a plan and a sequence-gap audit event:
        // state, plan, and audit events must all remain unchanged.
        let plan = sample_plan(&task_id)?;
        let gap_event = TaskAuditEvent {
            sequence: 3,
            task_id: task_id.clone(),
            state: TaskState::Planning,
            kind: TaskAuditEventKind::StateTransition,
            step_id: None,
            summary: "Sequence gap should roll back".to_string(),
        };
        let gap_err = store
            .update_task_state_and_audit(
                &task_id,
                TaskState::Planning,
                Some(&plan),
                None,
                &[gap_event],
            )
            .await;
        assert!(matches!(gap_err, Err(StorageError::Conflict { .. })));

        let persisted = store.get_task(&task_id).await?;
        let Some(persisted) = persisted else {
            return Err("expected persisted task".into());
        };
        assert_eq!(persisted.state, TaskState::Understanding);
        assert!(persisted.plan.is_none());
        let events = store.list_events(&task_id, None).await?;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].sequence, 1);

        // Now perform a valid transition with plan + sequence 2.
        let valid_event = TaskAuditEvent {
            sequence: 2,
            task_id: task_id.clone(),
            state: TaskState::Planning,
            kind: TaskAuditEventKind::StateTransition,
            step_id: None,
            summary: "Attached validated plan".to_string(),
        };
        store
            .update_task_state_and_audit(
                &task_id,
                TaskState::Planning,
                Some(&plan),
                None,
                &[valid_event],
            )
            .await?;

        let updated = store.get_task(&task_id).await?;
        let Some(updated) = updated else {
            return Err("expected updated task".into());
        };
        assert_eq!(updated.state, TaskState::Planning);
        assert!(updated.plan.is_some());
        assert_eq!(store.list_events(&task_id, Some(1)).await?.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn secret_redacting_audit_validation_rejects_raw_secrets_and_redacts_cleanly()
    -> Result<(), Box<dyn std::error::Error>> {
        let store = InMemoryTaskStore::new();
        let task = sample_task("task-secret-1", TaskState::Queued, 1_700_000_000)?;
        let task_id = task.task_id.clone();
        store.create_task(&task).await?;

        let raw_summary = "Failed request with Authorization: Bearer sk-secret12345";
        let bad_event = TaskAuditEvent {
            sequence: 1,
            task_id: task_id.clone(),
            state: TaskState::Understanding,
            kind: TaskAuditEventKind::ToolExecuted,
            step_id: None,
            summary: raw_summary.to_string(),
        };
        let err = store.append_events(&task_id, &[bad_event]).await;
        assert!(matches!(err, Err(StorageError::InvalidData { .. })));
        assert!(store.list_events(&task_id, None).await?.is_empty());

        let sanitized = redact_secrets(raw_summary);
        assert!(!sanitized.contains("sk-secret12345"));
        assert!(sanitized.contains("[REDACTED]"));

        let clean_event = TaskAuditEvent {
            sequence: 1,
            task_id: task_id.clone(),
            state: TaskState::Understanding,
            kind: TaskAuditEventKind::ToolExecuted,
            step_id: None,
            summary: sanitized,
        };
        store.append_events(&task_id, &[clean_event]).await?;
        assert_eq!(store.list_events(&task_id, None).await?.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn approval_lifecycle_enforces_fk_and_resolves_atomically()
    -> Result<(), Box<dyn std::error::Error>> {
        let store = InMemoryTaskStore::new();
        let missing_task_id = TaskId::new("missing-task")?;
        let mut caps = BTreeSet::new();
        caps.insert(Capability::WorkspaceCopyBack);

        let orphan_req = ApprovalRequest {
            approval_id: "appr-orphan".to_string(),
            task_id: missing_task_id,
            step_id: PlanStepId::new("step_1")?,
            tool_name: "workspace_copy_back".to_string(),
            arguments: BTreeMap::new(),
            risk_tier: RiskTier::High,
            capabilities: caps.clone(),
            reason: "Copy reviewed output back to host".to_string(),
            expires_at_epoch_secs: 1_700_000_300,
        };
        let fk_err = store.record_pending_approval(&orphan_req).await;
        assert!(matches!(
            fk_err,
            Err(StorageError::ForeignKeyViolation { .. })
        ));

        let task = sample_task("task-appr-1", TaskState::AwaitingApproval, 1_700_000_050)?;
        let task_id = task.task_id.clone();
        store.create_task(&task).await?;

        let req = ApprovalRequest {
            approval_id: "appr-1".to_string(),
            task_id: task_id.clone(),
            step_id: PlanStepId::new("step_1")?,
            tool_name: "workspace_copy_back".to_string(),
            arguments: BTreeMap::new(),
            risk_tier: RiskTier::High,
            capabilities: caps,
            reason: "Copy reviewed output back to host".to_string(),
            expires_at_epoch_secs: 1_700_000_300,
        };
        store.record_pending_approval(&req).await?;
        assert_eq!(store.list_pending_approvals(Some(&task_id)).await?.len(), 1);

        let record = ApprovalRecord {
            request: req,
            decision: ApprovalDecision::Approved,
            reviewer_note: Some("Verified diff".to_string()),
        };
        let event = TaskAuditEvent {
            sequence: 1,
            task_id: task_id.clone(),
            state: TaskState::Executing,
            kind: TaskAuditEventKind::ApprovalRecorded,
            step_id: Some(PlanStepId::new("step_1")?),
            summary: "Operator approved workspace_copy_back".to_string(),
        };
        store
            .resolve_approval(&record, TaskState::Executing, &event)
            .await?;

        assert!(
            store
                .list_pending_approvals(Some(&task_id))
                .await?
                .is_empty()
        );
        let approvals = store.list_approvals(&task_id).await?;
        assert_eq!(approvals.len(), 1);
        assert_eq!(approvals[0].decision, Some(ApprovalDecision::Approved));

        let persisted = store.get_task(&task_id).await?;
        let Some(persisted) = persisted else {
            return Err("expected task after approval".into());
        };
        assert_eq!(persisted.state, TaskState::Executing);
        assert_eq!(store.list_events(&task_id, None).await?.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn artifact_metadata_enforces_fk_path_and_sha256_without_blobs()
    -> Result<(), Box<dyn std::error::Error>> {
        let store = InMemoryTaskStore::new();
        let task = sample_task("task-art-1", TaskState::Observing, 1_700_000_010)?;
        let task_id = task.task_id.clone();
        store.create_task(&task).await?;

        let valid_sha =
            Sha256Hex::new("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")?;
        let bad_path_meta = ArtifactMetadata {
            artifact_id: ArtifactId::new("art-bad")?,
            task_id: task_id.clone(),
            step_id: None,
            kind: ArtifactKind::Screenshot,
            relative_path: "../escape.png".to_string(),
            media_type: "image/png".to_string(),
            sha256_hex: valid_sha.clone(),
            byte_len: 1024,
            created_at_epoch_secs: 1_700_000_011,
        };
        assert!(matches!(
            store.register_artifact(&bad_path_meta).await,
            Err(StorageError::InvalidData { .. })
        ));

        let valid_meta = ArtifactMetadata {
            artifact_id: ArtifactId::new("art-1")?,
            task_id: task_id.clone(),
            step_id: Some(PlanStepId::new("step_1")?),
            kind: ArtifactKind::Screenshot,
            relative_path: "task-art-1/step_1.png".to_string(),
            media_type: "image/png".to_string(),
            sha256_hex: valid_sha,
            byte_len: 4096,
            created_at_epoch_secs: 1_700_000_012,
        };
        store.register_artifact(&valid_meta).await?;

        let fetched = store
            .get_artifact(&task_id, &ArtifactId::new("art-1")?)
            .await?;
        assert_eq!(fetched, Some(valid_meta.clone()));
        assert_eq!(store.list_artifacts(&task_id).await?, vec![valid_meta]);
        Ok(())
    }

    #[tokio::test]
    async fn crash_restart_recovery_queries_and_records() -> Result<(), Box<dyn std::error::Error>>
    {
        let store = InMemoryTaskStore::new();
        let active = sample_task("task-rec-1", TaskState::Executing, 1_700_000_100)?;
        let completed = sample_task("task-rec-2", TaskState::Completed, 1_700_000_200)?;
        let waiting = sample_task("task-rec-3", TaskState::AwaitingApproval, 1_700_000_050)?;

        store.create_task(&active).await?;
        store.create_task(&completed).await?;
        store.create_task(&waiting).await?;

        let recoverable = store.list_recoverable_tasks().await?;
        assert_eq!(recoverable.len(), 2);
        assert_eq!(recoverable[0].task_id.as_str(), "task-rec-3");
        assert_eq!(recoverable[1].task_id.as_str(), "task-rec-1");

        let rec = RecoveryRecord {
            recovery_id: "rec-1".to_string(),
            task_id: active.task_id.clone(),
            step_id: Some(PlanStepId::new("step_1")?),
            prior_state: TaskState::Executing,
            recovered_state: TaskState::Recovering,
            reason: "Process restarted while step_1 was executing; observing guest state"
                .to_string(),
            reconciled: false,
            recorded_at_epoch_secs: 1_700_000_300,
        };
        store.record_recovery(&rec).await?;
        let records = store.list_recovery_records(&active.task_id).await?;
        assert_eq!(records, vec![rec]);
        Ok(())
    }
}
