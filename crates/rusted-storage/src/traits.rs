//! Pure-Rust async repository traits for RUSTED AI persistence.
//!
//! Public signatures intentionally expose zero `sqlx` or backend-specific types
//! so `rusted-agent` and `rusted-app` depend only on domain contracts and `StorageError`.

use crate::error::StorageError;
use crate::models::{
    ArtifactId, ArtifactMetadata, PersistedApproval, PersistedTask, RecoveryRecord, TaskListFilter,
    ToolInvocationRecord,
};
use rusted_types::{
    AgentConversationMessage, ApprovalRecord, ApprovalRequest, GuiActionAuditRecord,
    PlanRevisionRecord, ReusableSkill, SubtaskRecord, TaskAuditEvent, TaskExecutionControls,
    TaskId, TaskPlan, TaskState, TemporaryLesson,
};
use std::future::Future;
use std::pin::Pin;

/// Dyn-compatible boxed future returned by async storage repository methods.
pub type StorageFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Repository managing durable task lifecycle state, plans, recovery records, and tool invocations.
pub trait TaskRepository: Send + Sync {
    /// Persists a newly created task record.
    fn create_task<'a>(
        &'a self,
        task: &'a PersistedTask,
    ) -> StorageFuture<'a, Result<(), StorageError>>;

    /// Fetches a task by its [`TaskId`], returning `None` if absent.
    fn get_task<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Option<PersistedTask>, StorageError>>;

    /// Lists tasks matching `filter`.
    fn list_tasks<'a>(
        &'a self,
        filter: TaskListFilter,
    ) -> StorageFuture<'a, Result<Vec<PersistedTask>, StorageError>>;

    /// Atomically updates a task's lifecycle state (and optional plan) together with audit events.
    fn update_task_state_and_audit<'a>(
        &'a self,
        task_id: &'a TaskId,
        new_state: TaskState,
        plan: Option<&'a TaskPlan>,
        terminal_summary: Option<&'a str>,
        events: &'a [TaskAuditEvent],
    ) -> StorageFuture<'a, Result<(), StorageError>>;

    /// Lists non-terminal tasks requiring crash/restart inspection or recovery.
    fn list_recoverable_tasks<'a>(
        &'a self,
    ) -> StorageFuture<'a, Result<Vec<PersistedTask>, StorageError>>;

    /// Persists a crash/restart recovery record for an existing task.
    fn record_recovery<'a>(
        &'a self,
        record: &'a RecoveryRecord,
    ) -> StorageFuture<'a, Result<(), StorageError>>;

    /// Lists recovery records associated with `task_id`.
    fn list_recovery_records<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Vec<RecoveryRecord>, StorageError>>;

    /// Persists a tool invocation outcome record for an existing task.
    fn record_tool_invocation<'a>(
        &'a self,
        invocation: &'a ToolInvocationRecord,
    ) -> StorageFuture<'a, Result<(), StorageError>>;

    /// Lists recorded tool invocations for `task_id`.
    fn list_tool_invocations<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Vec<ToolInvocationRecord>, StorageError>>;
}

/// Repository managing human-in-the-loop approval requests and resolutions.
pub trait ApprovalRepository: Send + Sync {
    /// Records a new pending [`ApprovalRequest`] for an existing task.
    fn record_pending_approval<'a>(
        &'a self,
        req: &'a ApprovalRequest,
    ) -> StorageFuture<'a, Result<(), StorageError>>;

    /// Atomically resolves an approval, transitions the task state, and appends an audit event.
    fn resolve_approval<'a>(
        &'a self,
        record: &'a ApprovalRecord,
        new_state: TaskState,
        event: &'a TaskAuditEvent,
    ) -> StorageFuture<'a, Result<(), StorageError>>;

    /// Lists all approval entries (pending and resolved) for `task_id`.
    fn list_approvals<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Vec<PersistedApproval>, StorageError>>;

    /// Lists unresolved pending approvals, optionally scoped to `task_id`.
    fn list_pending_approvals<'a>(
        &'a self,
        task_id: Option<&'a TaskId>,
    ) -> StorageFuture<'a, Result<Vec<PersistedApproval>, StorageError>>;
}

/// Repository managing append-only per-task audit trails.
pub trait AuditRepository: Send + Sync {
    /// Appends one or more validated, non-secret audit events for `task_id`.
    fn append_events<'a>(
        &'a self,
        task_id: &'a TaskId,
        events: &'a [TaskAuditEvent],
    ) -> StorageFuture<'a, Result<(), StorageError>>;

    /// Lists audit events for `task_id`, optionally after `after_sequence`.
    fn list_events<'a>(
        &'a self,
        task_id: &'a TaskId,
        after_sequence: Option<u64>,
    ) -> StorageFuture<'a, Result<Vec<TaskAuditEvent>, StorageError>>;
}

/// Repository managing external artifact metadata (path, SHA-256, byte length).
pub trait ArtifactRepository: Send + Sync {
    /// Registers metadata for an artifact belonging to an existing task.
    fn register_artifact<'a>(
        &'a self,
        meta: &'a ArtifactMetadata,
    ) -> StorageFuture<'a, Result<(), StorageError>>;

    /// Retrieves metadata for `artifact_id` scoped to `task_id`.
    fn get_artifact<'a>(
        &'a self,
        task_id: &'a TaskId,
        artifact_id: &'a ArtifactId,
    ) -> StorageFuture<'a, Result<Option<ArtifactMetadata>, StorageError>>;

    /// Lists all artifact metadata entries registered for `task_id`.
    fn list_artifacts<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Vec<ArtifactMetadata>, StorageError>>;
}

/// Repository managing persistent subtasks, plan revisions, operator conversation,
/// GUI action audit records, execution controls, and Brave Browser learning memory.
pub trait HierarchyAndLearningRepository: Send + Sync {
    /// Bounded projection of completed workflows and their trusted layout observations.
    fn recent_workflows(
        &self,
    ) -> StorageFuture<'_, Result<Vec<rusted_types::learning::WorkflowTrace>, StorageError>>;

    /// Creates or updates a child subtask under an existing parent task.
    fn upsert_subtask<'a>(
        &'a self,
        subtask: &'a SubtaskRecord,
    ) -> StorageFuture<'a, Result<(), StorageError>>;

    /// Lists all child subtasks belonging to `task_id`.
    fn list_subtasks<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Vec<SubtaskRecord>, StorageError>>;

    /// Persists a plan revision record for `revision.task_id`.
    fn record_plan_revision<'a>(
        &'a self,
        revision: &'a PlanRevisionRecord,
    ) -> StorageFuture<'a, Result<(), StorageError>>;

    /// Lists all recorded plan revisions for `task_id`.
    fn list_plan_revisions<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Vec<PlanRevisionRecord>, StorageError>>;

    /// Appends a conversational operator/agent message for `msg.task_id`.
    fn append_conversation_message<'a>(
        &'a self,
        msg: &'a AgentConversationMessage,
    ) -> StorageFuture<'a, Result<(), StorageError>>;

    /// Lists all conversation messages for `task_id` in ascending sequence order.
    fn list_conversation_messages<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Vec<AgentConversationMessage>, StorageError>>;

    /// Records a visually grounded GUI action audit record for `action.task_id`.
    fn record_gui_action<'a>(
        &'a self,
        action: &'a GuiActionAuditRecord,
    ) -> StorageFuture<'a, Result<(), StorageError>>;

    /// Lists GUI action audit records for `task_id`.
    fn list_gui_actions<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Vec<GuiActionAuditRecord>, StorageError>>;

    /// Saves pause/resume/steering/reconciliation controls for `task_id`.
    fn save_task_controls<'a>(
        &'a self,
        task_id: &'a TaskId,
        controls: &'a TaskExecutionControls,
    ) -> StorageFuture<'a, Result<(), StorageError>>;

    /// Loads saved execution controls for `task_id`.
    fn load_task_controls<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Option<TaskExecutionControls>, StorageError>>;

    /// Creates or updates a temporary/governed Brave learning note.
    fn upsert_lesson<'a>(
        &'a self,
        lesson: &'a TemporaryLesson,
    ) -> StorageFuture<'a, Result<(), StorageError>>;

    /// Fetches a single learning note by `lesson_id`.
    fn get_lesson<'a>(
        &'a self,
        lesson_id: &'a str,
    ) -> StorageFuture<'a, Result<Option<TemporaryLesson>, StorageError>>;

    /// Lists all recorded learning notes ordered by most recently updated.
    fn list_lessons(&self) -> StorageFuture<'_, Result<Vec<TemporaryLesson>, StorageError>>;

    /// Deletes a temporary learning note by `lesson_id`.
    fn delete_lesson<'a>(
        &'a self,
        lesson_id: &'a str,
    ) -> StorageFuture<'a, Result<bool, StorageError>>;

    /// Creates or updates a versioned reusable Brave Browser skill.
    fn upsert_skill<'a>(
        &'a self,
        skill: &'a ReusableSkill,
    ) -> StorageFuture<'a, Result<(), StorageError>>;

    /// Fetches a single reusable skill by `skill_id`.
    fn get_skill<'a>(
        &'a self,
        skill_id: &'a str,
    ) -> StorageFuture<'a, Result<Option<ReusableSkill>, StorageError>>;

    /// Lists all reusable Brave Browser skills.
    fn list_skills(&self) -> StorageFuture<'_, Result<Vec<ReusableSkill>, StorageError>>;
}
