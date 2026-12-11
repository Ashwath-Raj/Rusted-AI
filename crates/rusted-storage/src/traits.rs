//! Pure-Rust async repository traits for RUSTED AI persistence.
//!
//! Public signatures intentionally expose zero `sqlx` or backend-specific types
//! so `rusted-agent` and `rusted-app` depend only on domain contracts and `StorageError`.

use crate::error::StorageError;
use crate::models::{
    ArtifactId, ArtifactMetadata, PersistedApproval, PersistedTask, RecoveryRecord, TaskListFilter,
    ToolInvocationRecord,
};
use rusted_types::{ApprovalRecord, ApprovalRequest, TaskAuditEvent, TaskId, TaskPlan, TaskState};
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
