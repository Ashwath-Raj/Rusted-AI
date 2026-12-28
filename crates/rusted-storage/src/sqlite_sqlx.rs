//! Production SQLite persistence backend powered by `sqlx::SqlitePool`.
//!
//! Gated behind `#[cfg(feature = "sqlite-sqlx")]` until `sqlx` is added to the
//! workspace `Cargo.toml` and `Cargo.lock` after the disk/online resource gate clears.

use crate::error::StorageError;
use crate::models::{
    ArtifactId, ArtifactKind, ArtifactMetadata, PersistedApproval, PersistedTask, RecoveryRecord,
    RuntimeFingerprint, Sha256Hex, TaskListFilter, ToolInvocationRecord, validate_no_secrets,
};
use crate::sqlite::SqliteStorageConfig;
use crate::traits::{
    ApprovalRepository, ArtifactRepository, AuditRepository, HierarchyAndLearningRepository,
    StorageFuture, TaskRepository,
};
use rusted_types::{
    AgentConversationMessage, ApprovalRecord, ApprovalRequest, Capability, ErrorCategory,
    GuiActionAuditRecord, PlanRevisionRecord, PlanStep, PlanStepId, ReusableSkill, RiskTier,
    SubtaskRecord, TaskAuditEvent, TaskExecutionControls, TaskId, TaskPlan, TaskState,
    TemporaryLesson, ToolExecutionResult, ToolExecutionStatus,
};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteRow};
use sqlx::{Row, Sqlite, SqlitePool, Transaction};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};
use tracing::debug;

mod projects;

/// Production SQLite-backed repository implementation using `sqlx::SqlitePool`.
#[derive(Debug, Clone)]
pub struct SqliteTaskStore {
    pool: SqlitePool,
    config: SqliteStorageConfig,
}

impl SqliteTaskStore {
    /// Connects to SQLite with `PRAGMA foreign_keys = ON` on every connection and runs
    /// embedded migrations (`./migrations`).
    pub async fn connect(config: SqliteStorageConfig) -> Result<Self, StorageError> {
        let is_memory = config.database_path.as_os_str() == ":memory:";
        let mut connect_opts = if is_memory {
            SqliteConnectOptions::new().in_memory(true)
        } else {
            SqliteConnectOptions::new()
                .filename(&config.database_path)
                .create_if_missing(true)
                .journal_mode(SqliteJournalMode::Wal)
        };
        connect_opts = connect_opts.foreign_keys(true);

        let max_conns = if is_memory {
            1
        } else {
            config.max_connections.max(1)
        };

        let pool = SqlitePoolOptions::new()
            .max_connections(max_conns)
            .connect_with(connect_opts)
            .await
            .map_err(map_sqlx_error)?;

        sqlx::migrate!("./migrations")
            .run(&pool)
            .await
            .map_err(|err| StorageError::Backend {
                message: format!("sqlite migration failed: {err}"),
            })?;

        debug!(
            database = %config.database_path.display(),
            "connected SqliteTaskStore and applied migrations"
        );
        Ok(Self { pool, config })
    }

    /// Returns the store configuration.
    #[must_use]
    pub const fn config(&self) -> &SqliteStorageConfig {
        &self.config
    }
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn to_i64(value: u64, field: &str) -> Result<i64, StorageError> {
    i64::try_from(value).map_err(|_| StorageError::InvalidData {
        message: format!("{field} exceeds SQLite signed 64-bit integer range"),
    })
}

fn from_i64(value: i64, field: &str) -> Result<u64, StorageError> {
    u64::try_from(value).map_err(|_| StorageError::InvalidData {
        message: format!("{field} is negative ({value}) in SQLite"),
    })
}

fn map_sqlx_error(err: sqlx::Error) -> StorageError {
    if let sqlx::Error::Database(db_err) = &err {
        let msg = db_err.message();
        if msg.contains("FOREIGN KEY constraint failed") {
            return StorageError::ForeignKeyViolation {
                parent: "task",
                id: msg.to_string(),
            };
        }
        if msg.contains("UNIQUE constraint failed") || msg.contains("PRIMARY KEY constraint failed")
        {
            return StorageError::Conflict {
                message: msg.to_string(),
            };
        }
        if msg.contains("CHECK constraint failed") {
            return StorageError::InvalidData {
                message: msg.to_string(),
            };
        }
    }
    StorageError::Backend {
        message: err.to_string(),
    }
}

fn parse_enum_json<T: serde::de::DeserializeOwned>(
    raw: &str,
    field: &str,
) -> Result<T, StorageError> {
    let quoted = serde_json::to_string(raw).map_err(|e| StorageError::Serialization {
        message: format!("failed to quote {field}: {e}"),
    })?;
    serde_json::from_str(&quoted).map_err(|e| StorageError::InvalidData {
        message: format!("invalid {field} '{raw}': {e}"),
    })
}

fn serialize_enum_label<T: serde::Serialize>(
    value: &T,
    field: &str,
) -> Result<String, StorageError> {
    let json = serde_json::to_value(value).map_err(|e| StorageError::Serialization {
        message: format!("failed to serialize {field}: {e}"),
    })?;
    json.as_str()
        .map(ToOwned::to_owned)
        .ok_or_else(|| StorageError::Serialization {
            message: format!("{field} did not serialize to a string label"),
        })
}

async fn insert_plan_tx(
    tx: &mut Transaction<'_, Sqlite>,
    plan: &TaskPlan,
    attached_at: u64,
) -> Result<(), StorageError> {
    let schema_ver = i64::from(plan.schema_version);
    let attached_i64 = to_i64(attached_at, "attached_at_epoch_secs")?;

    sqlx::query(
        "INSERT INTO task_plans (task_id, schema_version, goal, attached_at_epoch_secs)
         VALUES (?, ?, ?, ?)
         ON CONFLICT(task_id) DO UPDATE SET
            schema_version = excluded.schema_version,
            goal = excluded.goal,
            attached_at_epoch_secs = excluded.attached_at_epoch_secs",
    )
    .bind(plan.task_id.as_str())
    .bind(schema_ver)
    .bind(&plan.goal)
    .bind(attached_i64)
    .execute(&mut **tx)
    .await
    .map_err(map_sqlx_error)?;

    sqlx::query("DELETE FROM plan_steps WHERE task_id = ?")
        .bind(plan.task_id.as_str())
        .execute(&mut **tx)
        .await
        .map_err(map_sqlx_error)?;

    for (idx, step) in plan.steps.iter().enumerate() {
        let step_order = i64::try_from(idx).map_err(|_| StorageError::InvalidData {
            message: "plan step index exceeds i64".to_string(),
        })?;
        let depends_json =
            serde_json::to_string(&step.depends_on).map_err(|e| StorageError::Serialization {
                message: format!("failed to serialize depends_on: {e}"),
            })?;
        let timeout_i64 = to_i64(step.timeout_secs, "timeout_secs")?;

        sqlx::query(
            "INSERT INTO plan_steps (
                task_id, step_id, step_order, description, tool_name,
                depends_on_json, expected_outcome, timeout_secs
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(plan.task_id.as_str())
        .bind(step.id.as_str())
        .bind(step_order)
        .bind(&step.description)
        .bind(&step.tool_name)
        .bind(depends_json)
        .bind(&step.expected_outcome)
        .bind(timeout_i64)
        .execute(&mut **tx)
        .await
        .map_err(map_sqlx_error)?;
    }

    Ok(())
}

async fn append_events_tx(
    tx: &mut Transaction<'_, Sqlite>,
    task_id: &TaskId,
    events: &[TaskAuditEvent],
) -> Result<(), StorageError> {
    if events.is_empty() {
        return Ok(());
    }

    let row = sqlx::query(
        "SELECT COALESCE(MAX(sequence), 0) AS max_seq FROM task_audit_events WHERE task_id = ?",
    )
    .bind(task_id.as_str())
    .fetch_one(&mut **tx)
    .await
    .map_err(map_sqlx_error)?;

    let max_seq_i64: i64 = row.try_get("max_seq").map_err(map_sqlx_error)?;
    let start_seq = from_i64(max_seq_i64, "max_seq")? + 1;
    let recorded_at = to_i64(now_epoch_secs(), "recorded_at_epoch_secs")?;

    for (expected_seq, event) in (start_seq..).zip(events.iter()) {
        if &event.task_id != task_id {
            return Err(StorageError::InvalidData {
                message: format!(
                    "audit event task_id '{}' does not match target task '{}'",
                    event.task_id, task_id
                ),
            });
        }
        crate::models::validate_audit_event(event)?;
        if event.sequence != expected_seq {
            return Err(StorageError::Conflict {
                message: format!(
                    "audit event sequence {} out of order for task '{}' (expected {})",
                    event.sequence, task_id, expected_seq
                ),
            });
        }

        let seq_i64 = to_i64(event.sequence, "sequence")?;
        let state_label = serialize_enum_label(&event.state, "task_audit_event.state")?;
        let kind_label = serialize_enum_label(&event.kind, "task_audit_event.kind")?;
        let step_str = event.step_id.as_ref().map(PlanStepId::as_str);

        sqlx::query(
            "INSERT INTO task_audit_events (
                task_id, sequence, state, kind, step_id, summary, recorded_at_epoch_secs
             ) VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(task_id.as_str())
        .bind(seq_i64)
        .bind(state_label)
        .bind(kind_label)
        .bind(step_str)
        .bind(&event.summary)
        .bind(recorded_at)
        .execute(&mut **tx)
        .await
        .map_err(map_sqlx_error)?;
    }

    Ok(())
}

async fn load_plan(pool: &SqlitePool, task_id: &TaskId) -> Result<Option<TaskPlan>, StorageError> {
    let plan_row = sqlx::query("SELECT schema_version, goal FROM task_plans WHERE task_id = ?")
        .bind(task_id.as_str())
        .fetch_optional(pool)
        .await
        .map_err(map_sqlx_error)?;

    let Some(plan_row) = plan_row else {
        return Ok(None);
    };

    let schema_ver_i64: i64 = plan_row.try_get("schema_version").map_err(map_sqlx_error)?;
    let schema_version = u32::try_from(schema_ver_i64).map_err(|_| StorageError::InvalidData {
        message: format!("invalid schema_version {schema_ver_i64}"),
    })?;
    let goal: String = plan_row.try_get("goal").map_err(map_sqlx_error)?;

    let step_rows = sqlx::query(
        "SELECT step_id, description, tool_name, depends_on_json, expected_outcome, timeout_secs
         FROM plan_steps WHERE task_id = ? ORDER BY step_order ASC",
    )
    .bind(task_id.as_str())
    .fetch_all(pool)
    .await
    .map_err(map_sqlx_error)?;

    let mut steps = Vec::with_capacity(step_rows.len());
    for row in step_rows {
        let step_id_raw: String = row.try_get("step_id").map_err(map_sqlx_error)?;
        let description: String = row.try_get("description").map_err(map_sqlx_error)?;
        let tool_name: String = row.try_get("tool_name").map_err(map_sqlx_error)?;
        let depends_json: String = row.try_get("depends_on_json").map_err(map_sqlx_error)?;
        let expected_outcome: String = row.try_get("expected_outcome").map_err(map_sqlx_error)?;
        let timeout_i64: i64 = row.try_get("timeout_secs").map_err(map_sqlx_error)?;

        let depends_on: Vec<PlanStepId> =
            serde_json::from_str(&depends_json).map_err(|e| StorageError::Serialization {
                message: format!("failed to parse depends_on_json: {e}"),
            })?;

        steps.push(PlanStep {
            id: PlanStepId::new(step_id_raw)?,
            description,
            tool_name,
            depends_on,
            expected_outcome,
            timeout_secs: from_i64(timeout_i64, "timeout_secs")?,
        });
    }

    Ok(Some(TaskPlan {
        schema_version,
        task_id: task_id.clone(),
        goal,
        steps,
    }))
}

async fn hydrate_task(pool: &SqlitePool, row: &SqliteRow) -> Result<PersistedTask, StorageError> {
    let task_id_raw: String = row.try_get("task_id").map_err(map_sqlx_error)?;
    let task_id = TaskId::new(task_id_raw)?;
    let objective: String = row.try_get("objective").map_err(map_sqlx_error)?;
    let state_raw: String = row.try_get("state").map_err(map_sqlx_error)?;
    let state: TaskState = parse_enum_json(&state_raw, "tasks.state")?;
    let terminal_summary: Option<String> =
        row.try_get("terminal_summary").map_err(map_sqlx_error)?;
    let model_id: String = row.try_get("model_id").map_err(map_sqlx_error)?;
    let sampling_profile_id: String = row.try_get("sampling_profile_id").map_err(map_sqlx_error)?;
    let vm_profile_id: String = row.try_get("vm_profile_id").map_err(map_sqlx_error)?;
    let workspace_grant_id: Option<String> =
        row.try_get("workspace_grant_id").map_err(map_sqlx_error)?;
    let created_i64: i64 = row
        .try_get("created_at_epoch_secs")
        .map_err(map_sqlx_error)?;
    let updated_i64: i64 = row
        .try_get("updated_at_epoch_secs")
        .map_err(map_sqlx_error)?;

    let plan = load_plan(pool, &task_id).await?;

    Ok(PersistedTask {
        task_id,
        objective,
        state,
        plan,
        workspace_grant_id,
        created_at_epoch_secs: from_i64(created_i64, "created_at_epoch_secs")?,
        updated_at_epoch_secs: from_i64(updated_i64, "updated_at_epoch_secs")?,
        terminal_summary,
        runtime_fingerprint: RuntimeFingerprint {
            model_id,
            sampling_profile_id,
            vm_profile_id,
        },
    })
}

fn decode_approval_row(row: &SqliteRow) -> Result<PersistedApproval, StorageError> {
    let approval_id: String = row.try_get("approval_id").map_err(map_sqlx_error)?;
    let task_id_raw: String = row.try_get("task_id").map_err(map_sqlx_error)?;
    let step_id_raw: String = row.try_get("step_id").map_err(map_sqlx_error)?;
    let tool_name: String = row.try_get("tool_name").map_err(map_sqlx_error)?;
    let arguments_json: String = row.try_get("arguments_json").map_err(map_sqlx_error)?;
    let risk_tier_raw: String = row.try_get("risk_tier").map_err(map_sqlx_error)?;
    let capabilities_json: String = row.try_get("capabilities_json").map_err(map_sqlx_error)?;
    let reason: String = row.try_get("reason").map_err(map_sqlx_error)?;
    let expires_i64: i64 = row
        .try_get("expires_at_epoch_secs")
        .map_err(map_sqlx_error)?;
    let decision_raw: Option<String> = row.try_get("decision").map_err(map_sqlx_error)?;
    let reviewer_note: Option<String> = row.try_get("reviewer_note").map_err(map_sqlx_error)?;
    let created_i64: i64 = row
        .try_get("created_at_epoch_secs")
        .map_err(map_sqlx_error)?;
    let resolved_i64: Option<i64> = row
        .try_get("resolved_at_epoch_secs")
        .map_err(map_sqlx_error)?;

    let arguments: BTreeMap<String, serde_json::Value> = serde_json::from_str(&arguments_json)
        .map_err(|e| StorageError::Serialization {
            message: format!("failed to parse approval arguments_json: {e}"),
        })?;
    let risk_tier: RiskTier = parse_enum_json(&risk_tier_raw, "approvals.risk_tier")?;
    let capabilities: BTreeSet<Capability> =
        serde_json::from_str(&capabilities_json).map_err(|e| StorageError::Serialization {
            message: format!("failed to parse approval capabilities_json: {e}"),
        })?;
    let decision = match decision_raw {
        Some(raw) => Some(parse_enum_json(&raw, "approvals.decision")?),
        None => None,
    };
    let resolved_at_epoch_secs = match resolved_i64 {
        Some(val) => Some(from_i64(val, "resolved_at_epoch_secs")?),
        None => None,
    };

    Ok(PersistedApproval {
        request: ApprovalRequest {
            approval_id,
            task_id: TaskId::new(task_id_raw)?,
            step_id: PlanStepId::new(step_id_raw)?,
            tool_name,
            arguments,
            risk_tier,
            capabilities,
            reason,
            expires_at_epoch_secs: from_i64(expires_i64, "expires_at_epoch_secs")?,
        },
        decision,
        reviewer_note,
        created_at_epoch_secs: from_i64(created_i64, "created_at_epoch_secs")?,
        resolved_at_epoch_secs,
    })
}

fn decode_artifact_row(row: &SqliteRow) -> Result<ArtifactMetadata, StorageError> {
    let artifact_id_raw: String = row.try_get("artifact_id").map_err(map_sqlx_error)?;
    let task_id_raw: String = row.try_get("task_id").map_err(map_sqlx_error)?;
    let step_id_raw: Option<String> = row.try_get("step_id").map_err(map_sqlx_error)?;
    let kind_raw: String = row.try_get("kind").map_err(map_sqlx_error)?;
    let relative_path: String = row.try_get("relative_path").map_err(map_sqlx_error)?;
    let media_type: String = row.try_get("media_type").map_err(map_sqlx_error)?;
    let sha256_raw: String = row.try_get("sha256_hex").map_err(map_sqlx_error)?;
    let byte_len_i64: i64 = row.try_get("byte_len").map_err(map_sqlx_error)?;
    let created_i64: i64 = row
        .try_get("created_at_epoch_secs")
        .map_err(map_sqlx_error)?;

    let step_id = match step_id_raw {
        Some(raw) => Some(PlanStepId::new(raw)?),
        None => None,
    };
    let kind: ArtifactKind = parse_enum_json(&kind_raw, "artifacts.kind")?;

    Ok(ArtifactMetadata {
        artifact_id: ArtifactId::new(artifact_id_raw)?,
        task_id: TaskId::new(task_id_raw)?,
        step_id,
        kind,
        relative_path,
        media_type,
        sha256_hex: Sha256Hex::new(sha256_raw)?,
        byte_len: from_i64(byte_len_i64, "byte_len")?,
        created_at_epoch_secs: from_i64(created_i64, "created_at_epoch_secs")?,
    })
}

impl TaskRepository for SqliteTaskStore {
    fn create_task<'a>(
        &'a self,
        task: &'a PersistedTask,
    ) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            task.validate()?;
            let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;

            let state_label = serialize_enum_label(&task.state, "tasks.state")?;
            let created_i64 = to_i64(task.created_at_epoch_secs, "created_at_epoch_secs")?;
            let updated_i64 = to_i64(task.updated_at_epoch_secs, "updated_at_epoch_secs")?;

            sqlx::query(
                "INSERT INTO tasks (
                    task_id, objective, state, terminal_summary,
                    model_id, sampling_profile_id, vm_profile_id,
                    workspace_grant_id, created_at_epoch_secs, updated_at_epoch_secs
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(task.task_id.as_str())
            .bind(&task.objective)
            .bind(state_label)
            .bind(&task.terminal_summary)
            .bind(&task.runtime_fingerprint.model_id)
            .bind(&task.runtime_fingerprint.sampling_profile_id)
            .bind(&task.runtime_fingerprint.vm_profile_id)
            .bind(&task.workspace_grant_id)
            .bind(created_i64)
            .bind(updated_i64)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;

            if let Some(plan) = &task.plan {
                insert_plan_tx(&mut tx, plan, task.updated_at_epoch_secs).await?;
            }

            tx.commit().await.map_err(map_sqlx_error)?;
            Ok(())
        })
    }

    fn get_task<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Option<PersistedTask>, StorageError>> {
        Box::pin(async move {
            let row = sqlx::query("SELECT * FROM tasks WHERE task_id = ?")
                .bind(task_id.as_str())
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx_error)?;

            match row {
                Some(r) => Ok(Some(hydrate_task(&self.pool, &r).await?)),
                None => Ok(None),
            }
        })
    }

    fn list_tasks<'a>(
        &'a self,
        filter: TaskListFilter,
    ) -> StorageFuture<'a, Result<Vec<PersistedTask>, StorageError>> {
        Box::pin(async move {
            let rows =
                sqlx::query("SELECT * FROM tasks ORDER BY created_at_epoch_secs ASC, task_id ASC")
                    .fetch_all(&self.pool)
                    .await
                    .map_err(map_sqlx_error)?;

            let mut tasks = Vec::new();
            for row in rows {
                let task = hydrate_task(&self.pool, &row).await?;
                if let Some(states) = &filter.states
                    && !states.contains(&task.state)
                {
                    continue;
                }
                tasks.push(task);
            }

            let offset = filter.offset.unwrap_or(0);
            let iter = tasks.into_iter().skip(offset);
            let result = match filter.limit {
                Some(limit) => iter.take(limit).collect(),
                None => iter.collect(),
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

            let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
            let row = sqlx::query("SELECT state FROM tasks WHERE task_id = ?")
                .bind(task_id.as_str())
                .fetch_optional(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;

            let Some(row) = row else {
                return Err(StorageError::NotFound {
                    entity: "task",
                    id: task_id.to_string(),
                });
            };

            let current_state_raw: String = row.try_get("state").map_err(map_sqlx_error)?;
            let current_state: TaskState = parse_enum_json(&current_state_raw, "tasks.state")?;
            if current_state != new_state {
                current_state.transition_to(new_state)?;
            } else if current_state.is_terminal() {
                return Err(StorageError::InvalidData {
                    message: format!("cannot modify terminal task in state '{current_state}'"),
                });
            }

            let updated_secs = now_epoch_secs();
            let updated_i64 = to_i64(updated_secs, "updated_at_epoch_secs")?;
            let new_state_label = serialize_enum_label(&new_state, "tasks.state")?;

            sqlx::query(
                "UPDATE tasks SET state = ?, terminal_summary = CASE WHEN ? THEN ? ELSE terminal_summary END,
                 updated_at_epoch_secs = MAX(updated_at_epoch_secs, ?)
                 WHERE task_id = ?",
            )
            .bind(new_state_label)
            .bind(new_state.is_terminal())
            .bind(terminal_summary)
            .bind(updated_i64)
            .bind(task_id.as_str())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;

            if new_state.is_terminal() {
                let decision = if new_state == TaskState::TimedOut {
                    "timed_out"
                } else {
                    "cancelled"
                };
                sqlx::query("UPDATE approvals SET decision = ?, resolved_at_epoch_secs = MAX(created_at_epoch_secs, ?) WHERE task_id = ? AND decision IS NULL")
                    .bind(decision).bind(updated_i64).bind(task_id.as_str())
                    .execute(&mut *tx).await.map_err(map_sqlx_error)?;
            }

            if let Some(p) = plan {
                insert_plan_tx(&mut tx, p, updated_secs).await?;
            }

            append_events_tx(&mut tx, task_id, events).await?;
            tx.commit().await.map_err(map_sqlx_error)?;
            Ok(())
        })
    }

    fn list_recoverable_tasks<'a>(
        &'a self,
    ) -> StorageFuture<'a, Result<Vec<PersistedTask>, StorageError>> {
        Box::pin(async move {
            let rows = sqlx::query(
                "SELECT * FROM tasks
                 WHERE state NOT IN (
                     'completed', 'partially_completed', 'blocked',
                     'failed', 'cancelled', 'timed_out'
                 )
                 ORDER BY updated_at_epoch_secs ASC, task_id ASC",
            )
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            let mut recoverable = Vec::with_capacity(rows.len());
            for row in rows {
                recoverable.push(hydrate_task(&self.pool, &row).await?);
            }
            Ok(recoverable)
        })
    }

    fn record_recovery<'a>(
        &'a self,
        record: &'a RecoveryRecord,
    ) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            record.validate()?;
            let prior_label = serialize_enum_label(&record.prior_state, "prior_state")?;
            let recovered_label = serialize_enum_label(&record.recovered_state, "recovered_state")?;
            let reconciled_i64: i64 = i64::from(record.reconciled);
            let recorded_i64 = to_i64(record.recorded_at_epoch_secs, "recorded_at_epoch_secs")?;

            sqlx::query(
                "INSERT INTO recovery_records (
                    recovery_id, task_id, step_id, prior_state, recovered_state,
                    reason, reconciled, recorded_at_epoch_secs
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&record.recovery_id)
            .bind(record.task_id.as_str())
            .bind(record.step_id.as_ref().map(PlanStepId::as_str))
            .bind(prior_label)
            .bind(recovered_label)
            .bind(&record.reason)
            .bind(reconciled_i64)
            .bind(recorded_i64)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
            Ok(())
        })
    }

    fn list_recovery_records<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Vec<RecoveryRecord>, StorageError>> {
        Box::pin(async move {
            let rows = sqlx::query(
                "SELECT * FROM recovery_records WHERE task_id = ?
                 ORDER BY recorded_at_epoch_secs ASC, recovery_id ASC",
            )
            .bind(task_id.as_str())
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            let mut out = Vec::with_capacity(rows.len());
            for row in rows {
                let recovery_id: String = row.try_get("recovery_id").map_err(map_sqlx_error)?;
                let step_raw: Option<String> = row.try_get("step_id").map_err(map_sqlx_error)?;
                let prior_raw: String = row.try_get("prior_state").map_err(map_sqlx_error)?;
                let rec_raw: String = row.try_get("recovered_state").map_err(map_sqlx_error)?;
                let reason: String = row.try_get("reason").map_err(map_sqlx_error)?;
                let reconciled_i64: i64 = row.try_get("reconciled").map_err(map_sqlx_error)?;
                let recorded_i64: i64 = row
                    .try_get("recorded_at_epoch_secs")
                    .map_err(map_sqlx_error)?;

                out.push(RecoveryRecord {
                    recovery_id,
                    task_id: task_id.clone(),
                    step_id: match step_raw {
                        Some(raw) => Some(PlanStepId::new(raw)?),
                        None => None,
                    },
                    prior_state: parse_enum_json(&prior_raw, "recovery.prior_state")?,
                    recovered_state: parse_enum_json(&rec_raw, "recovery.recovered_state")?,
                    reason,
                    reconciled: reconciled_i64 != 0,
                    recorded_at_epoch_secs: from_i64(recorded_i64, "recorded_at_epoch_secs")?,
                });
            }
            Ok(out)
        })
    }

    fn record_tool_invocation<'a>(
        &'a self,
        invocation: &'a ToolInvocationRecord,
    ) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            invocation.validate()?;
            let status_label =
                serialize_enum_label(&invocation.result.status, "tool_invocation.status")?;
            let err_cat_label = match invocation.result.error_category {
                Some(cat) => Some(serialize_enum_label(
                    &cat,
                    "tool_invocation.error_category",
                )?),
                None => None,
            };
            let recorded_i64 = to_i64(invocation.recorded_at_epoch_secs, "recorded_at_epoch_secs")?;

            sqlx::query(
                "INSERT INTO tool_invocations (
                    invocation_id, task_id, step_id, tool_name, status,
                    error_category, summary, observed_state, recorded_at_epoch_secs
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&invocation.invocation_id)
            .bind(invocation.task_id.as_str())
            .bind(invocation.result.step_id.as_str())
            .bind(&invocation.result.tool_name)
            .bind(status_label)
            .bind(err_cat_label)
            .bind(&invocation.result.summary)
            .bind(&invocation.result.observed_state)
            .bind(recorded_i64)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
            Ok(())
        })
    }

    fn list_tool_invocations<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Vec<ToolInvocationRecord>, StorageError>> {
        Box::pin(async move {
            let rows = sqlx::query(
                "SELECT * FROM tool_invocations WHERE task_id = ?
                 ORDER BY recorded_at_epoch_secs ASC, invocation_id ASC",
            )
            .bind(task_id.as_str())
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            let mut out = Vec::with_capacity(rows.len());
            for row in rows {
                let invocation_id: String = row.try_get("invocation_id").map_err(map_sqlx_error)?;
                let step_raw: String = row.try_get("step_id").map_err(map_sqlx_error)?;
                let tool_name: String = row.try_get("tool_name").map_err(map_sqlx_error)?;
                let status_raw: String = row.try_get("status").map_err(map_sqlx_error)?;
                let err_cat_raw: Option<String> =
                    row.try_get("error_category").map_err(map_sqlx_error)?;
                let summary: String = row.try_get("summary").map_err(map_sqlx_error)?;
                let observed_state: Option<String> =
                    row.try_get("observed_state").map_err(map_sqlx_error)?;
                let recorded_i64: i64 = row
                    .try_get("recorded_at_epoch_secs")
                    .map_err(map_sqlx_error)?;

                let status: ToolExecutionStatus =
                    parse_enum_json(&status_raw, "tool_invocations.status")?;
                let error_category = match err_cat_raw {
                    Some(raw) => Some(parse_enum_json::<ErrorCategory>(
                        &raw,
                        "tool_invocations.error_category",
                    )?),
                    None => None,
                };

                out.push(ToolInvocationRecord {
                    invocation_id,
                    task_id: task_id.clone(),
                    result: ToolExecutionResult {
                        step_id: PlanStepId::new(step_raw)?,
                        tool_name,
                        status,
                        error_category,
                        summary,
                        observed_state,
                    },
                    recorded_at_epoch_secs: from_i64(recorded_i64, "recorded_at_epoch_secs")?,
                });
            }
            Ok(out)
        })
    }
}

impl ApprovalRepository for SqliteTaskStore {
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

            let arguments_json =
                serde_json::to_string(&req.arguments).map_err(|e| StorageError::Serialization {
                    message: format!("failed to serialize approval arguments: {e}"),
                })?;
            let risk_label = serialize_enum_label(&req.risk_tier, "approvals.risk_tier")?;
            let capabilities_json = serde_json::to_string(&req.capabilities).map_err(|e| {
                StorageError::Serialization {
                    message: format!("failed to serialize approval capabilities: {e}"),
                }
            })?;
            let expires_i64 = to_i64(req.expires_at_epoch_secs, "expires_at_epoch_secs")?;
            let created_i64 = to_i64(now_epoch_secs(), "created_at_epoch_secs")?;

            sqlx::query(
                "INSERT INTO approvals (
                    approval_id, task_id, step_id, tool_name, arguments_json,
                    risk_tier, capabilities_json, reason, expires_at_epoch_secs,
                    decision, reviewer_note, created_at_epoch_secs, resolved_at_epoch_secs
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, NULL, ?, NULL)",
            )
            .bind(&req.approval_id)
            .bind(req.task_id.as_str())
            .bind(req.step_id.as_str())
            .bind(&req.tool_name)
            .bind(arguments_json)
            .bind(risk_label)
            .bind(capabilities_json)
            .bind(&req.reason)
            .bind(expires_i64)
            .bind(created_i64)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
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

            let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
            let approval_id = &record.request.approval_id;

            let approval_row = sqlx::query("SELECT * FROM approvals WHERE approval_id = ?")
                .bind(approval_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;

            let Some(approval_row) = approval_row else {
                return Err(StorageError::NotFound {
                    entity: "approval",
                    id: approval_id.clone(),
                });
            };
            let persisted = decode_approval_row(&approval_row)?;
            if persisted.decision.is_some() {
                return Err(StorageError::Conflict {
                    message: format!("approval '{approval_id}' is already resolved"),
                });
            }
            if persisted.request != record.request {
                return Err(StorageError::InvalidData {
                    message: format!(
                        "approval '{approval_id}' request payload does not match persisted request"
                    ),
                });
            }

            let task_id = &record.request.task_id;
            let task_row = sqlx::query("SELECT state FROM tasks WHERE task_id = ?")
                .bind(task_id.as_str())
                .fetch_optional(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;

            let Some(task_row) = task_row else {
                return Err(StorageError::ForeignKeyViolation {
                    parent: "task",
                    id: task_id.to_string(),
                });
            };
            let current_state_raw: String = task_row.try_get("state").map_err(map_sqlx_error)?;
            let current_state: TaskState = parse_enum_json(&current_state_raw, "tasks.state")?;
            if current_state != TaskState::AwaitingApproval {
                return Err(StorageError::Conflict {
                    message: format!(
                        "task '{}' is in state '{}', expected 'awaiting_approval'",
                        task_id, current_state
                    ),
                });
            }
            if current_state != new_state {
                current_state.transition_to(new_state)?;
            } else if current_state.is_terminal() {
                return Err(StorageError::InvalidData {
                    message: format!("cannot modify terminal task in state '{current_state}'"),
                });
            }

            let decision_label = serialize_enum_label(&record.decision, "approvals.decision")?;
            let resolved_i64 = to_i64(
                now_epoch_secs().max(persisted.created_at_epoch_secs),
                "resolved_at_epoch_secs",
            )?;

            let updated = sqlx::query(
                "UPDATE approvals
                 SET decision = ?, reviewer_note = ?, resolved_at_epoch_secs = ?
                 WHERE approval_id = ? AND decision IS NULL",
            )
            .bind(decision_label)
            .bind(&record.reviewer_note)
            .bind(resolved_i64)
            .bind(approval_id)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;

            if updated.rows_affected() != 1 {
                return Err(StorageError::Conflict {
                    message: format!("approval '{approval_id}' already consumed"),
                });
            }

            let new_state_label = serialize_enum_label(&new_state, "tasks.state")?;
            sqlx::query(
                "UPDATE tasks SET state = ?, updated_at_epoch_secs = MAX(updated_at_epoch_secs, ?)
                 WHERE task_id = ?",
            )
            .bind(new_state_label)
            .bind(resolved_i64)
            .bind(task_id.as_str())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;

            append_events_tx(&mut tx, task_id, std::slice::from_ref(event)).await?;
            tx.commit().await.map_err(map_sqlx_error)?;
            Ok(())
        })
    }

    fn list_approvals<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Vec<PersistedApproval>, StorageError>> {
        Box::pin(async move {
            let rows = sqlx::query(
                "SELECT * FROM approvals WHERE task_id = ?
                 ORDER BY created_at_epoch_secs ASC, approval_id ASC",
            )
            .bind(task_id.as_str())
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            rows.iter().map(decode_approval_row).collect()
        })
    }

    fn list_pending_approvals<'a>(
        &'a self,
        task_id: Option<&'a TaskId>,
    ) -> StorageFuture<'a, Result<Vec<PersistedApproval>, StorageError>> {
        Box::pin(async move {
            let rows = match task_id {
                Some(id) => sqlx::query(
                    "SELECT * FROM approvals WHERE decision IS NULL AND task_id = ?
                     ORDER BY created_at_epoch_secs ASC, approval_id ASC",
                )
                .bind(id.as_str())
                .fetch_all(&self.pool)
                .await
                .map_err(map_sqlx_error)?,
                None => sqlx::query(
                    "SELECT * FROM approvals WHERE decision IS NULL
                     ORDER BY created_at_epoch_secs ASC, approval_id ASC",
                )
                .fetch_all(&self.pool)
                .await
                .map_err(map_sqlx_error)?,
            };

            rows.iter().map(decode_approval_row).collect()
        })
    }
}

impl AuditRepository for SqliteTaskStore {
    fn append_events<'a>(
        &'a self,
        task_id: &'a TaskId,
        events: &'a [TaskAuditEvent],
    ) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
            let exists = sqlx::query("SELECT 1 FROM tasks WHERE task_id = ?")
                .bind(task_id.as_str())
                .fetch_optional(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;

            if exists.is_none() {
                return Err(StorageError::ForeignKeyViolation {
                    parent: "task",
                    id: task_id.to_string(),
                });
            }

            append_events_tx(&mut tx, task_id, events).await?;
            tx.commit().await.map_err(map_sqlx_error)?;
            Ok(())
        })
    }

    fn list_events<'a>(
        &'a self,
        task_id: &'a TaskId,
        after_sequence: Option<u64>,
    ) -> StorageFuture<'a, Result<Vec<TaskAuditEvent>, StorageError>> {
        Box::pin(async move {
            let rows = match after_sequence {
                Some(seq) => {
                    let seq_i64 = to_i64(seq, "after_sequence")?;
                    sqlx::query(
                        "SELECT * FROM task_audit_events
                         WHERE task_id = ? AND sequence > ?
                         ORDER BY sequence ASC",
                    )
                    .bind(task_id.as_str())
                    .bind(seq_i64)
                    .fetch_all(&self.pool)
                    .await
                    .map_err(map_sqlx_error)?
                }
                None => sqlx::query(
                    "SELECT * FROM task_audit_events
                     WHERE task_id = ?
                     ORDER BY sequence ASC",
                )
                .bind(task_id.as_str())
                .fetch_all(&self.pool)
                .await
                .map_err(map_sqlx_error)?,
            };

            let mut out = Vec::with_capacity(rows.len());
            for row in rows {
                let seq_i64: i64 = row.try_get("sequence").map_err(map_sqlx_error)?;
                let state_raw: String = row.try_get("state").map_err(map_sqlx_error)?;
                let kind_raw: String = row.try_get("kind").map_err(map_sqlx_error)?;
                let step_raw: Option<String> = row.try_get("step_id").map_err(map_sqlx_error)?;
                let summary: String = row.try_get("summary").map_err(map_sqlx_error)?;

                out.push(TaskAuditEvent {
                    sequence: from_i64(seq_i64, "sequence")?,
                    task_id: task_id.clone(),
                    state: parse_enum_json(&state_raw, "task_audit_events.state")?,
                    kind: parse_enum_json(&kind_raw, "task_audit_events.kind")?,
                    step_id: match step_raw {
                        Some(raw) => Some(PlanStepId::new(raw)?),
                        None => None,
                    },
                    summary,
                });
            }
            Ok(out)
        })
    }
}

impl ArtifactRepository for SqliteTaskStore {
    fn register_artifact<'a>(
        &'a self,
        meta: &'a ArtifactMetadata,
    ) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            meta.validate()?;
            let kind_label = serialize_enum_label(&meta.kind, "artifacts.kind")?;
            let byte_len_i64 = to_i64(meta.byte_len, "byte_len")?;
            let created_i64 = to_i64(meta.created_at_epoch_secs, "created_at_epoch_secs")?;

            sqlx::query(
                "INSERT INTO artifacts (
                    artifact_id, task_id, step_id, kind, relative_path,
                    media_type, sha256_hex, byte_len, created_at_epoch_secs
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(meta.artifact_id.as_str())
            .bind(meta.task_id.as_str())
            .bind(meta.step_id.as_ref().map(PlanStepId::as_str))
            .bind(kind_label)
            .bind(&meta.relative_path)
            .bind(&meta.media_type)
            .bind(meta.sha256_hex.as_str())
            .bind(byte_len_i64)
            .bind(created_i64)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
            Ok(())
        })
    }

    fn get_artifact<'a>(
        &'a self,
        task_id: &'a TaskId,
        artifact_id: &'a ArtifactId,
    ) -> StorageFuture<'a, Result<Option<ArtifactMetadata>, StorageError>> {
        Box::pin(async move {
            let row = sqlx::query("SELECT * FROM artifacts WHERE task_id = ? AND artifact_id = ?")
                .bind(task_id.as_str())
                .bind(artifact_id.as_str())
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx_error)?;

            match row {
                Some(r) => Ok(Some(decode_artifact_row(&r)?)),
                None => Ok(None),
            }
        })
    }

    fn list_artifacts<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Vec<ArtifactMetadata>, StorageError>> {
        Box::pin(async move {
            let rows = sqlx::query(
                "SELECT * FROM artifacts WHERE task_id = ?
                 ORDER BY created_at_epoch_secs ASC, artifact_id ASC",
            )
            .bind(task_id.as_str())
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            rows.iter().map(decode_artifact_row).collect()
        })
    }
}

fn encode_payload_json<T: serde::Serialize>(
    value: &T,
    field: &str,
) -> Result<String, StorageError> {
    serde_json::to_string(value).map_err(|e| StorageError::Serialization {
        message: format!("failed to serialize {field}: {e}"),
    })
}

fn decode_payload_json<T: serde::de::DeserializeOwned>(
    raw: &str,
    field: &str,
) -> Result<T, StorageError> {
    serde_json::from_str(raw).map_err(|e| StorageError::InvalidData {
        message: format!("invalid {field} JSON: {e}"),
    })
}

impl HierarchyAndLearningRepository for SqliteTaskStore {
    fn recent_workflows(
        &self,
    ) -> StorageFuture<'_, Result<Vec<rusted_types::learning::WorkflowTrace>, StorageError>> {
        Box::pin(async move {
            use rusted_types::learning::WorkflowTrace;
            // Project only names and the typed observation. Never load prompt text,
            // tool arguments, model output, or screenshots into the memory graph.
            let rows = sqlx::query(
                "SELECT t.task_id,t.updated_at_epoch_secs,
                  (SELECT json_group_array(tool_name) FROM
                    (SELECT tool_name FROM tool_invocations i
                     WHERE i.task_id=t.task_id AND status='succeeded' ORDER BY i.rowid LIMIT 32)) AS steps,
                  (SELECT substr(summary,9) FROM task_audit_events a
                     WHERE a.task_id=t.task_id AND kind='learning_recorded'
                     AND summary GLOB 'grid-v1 *' ORDER BY sequence DESC LIMIT 1) AS observation,
                  (SELECT substr(summary,8) FROM task_audit_events a
                     WHERE a.task_id=t.task_id AND kind='learning_recorded'
                     AND summary GLOB 'app-v1 *' ORDER BY sequence DESC LIMIT 1) AS desktop
                 FROM tasks t WHERE t.state='completed'
                 ORDER BY t.updated_at_epoch_secs DESC,t.task_id DESC LIMIT 128"
            ).fetch_all(&self.pool).await.map_err(map_sqlx_error)?;
            rows.into_iter()
                .map(|row| {
                    let id: String = row.try_get("task_id").map_err(map_sqlx_error)?;
                    let steps: String = row.try_get("steps").map_err(map_sqlx_error)?;
                    let grid: Option<String> =
                        row.try_get("observation").map_err(map_sqlx_error)?;
                    Ok(WorkflowTrace {
                        task_id: TaskId::new(id)?,
                        updated_at_epoch_secs: from_i64(
                            row.try_get("updated_at_epoch_secs")
                                .map_err(map_sqlx_error)?,
                            "updated_at_epoch_secs",
                        )?,
                        steps: serde_json::from_str(&steps).map_err(|e| {
                            StorageError::InvalidData {
                                message: e.to_string(),
                            }
                        })?,
                        grid: grid.and_then(|g| serde_json::from_str(&g).ok()),
                        desktop: row
                            .try_get::<Option<String>, _>("desktop")
                            .map_err(map_sqlx_error)?
                            .and_then(|data| serde_json::from_str(&data).ok()),
                    })
                })
                .collect()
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
            let payload_json = encode_payload_json(subtask, "subtask")?;
            let status_str = serialize_enum_label(&subtask.status, "subtask.status")?;
            let created_i64 = to_i64(subtask.created_at_epoch_secs, "subtask.created_at")?;
            let updated_i64 = to_i64(now_epoch_secs(), "subtask.updated_at")?;
            let priority_i64 = i64::from(subtask.priority);

            sqlx::query(
                "INSERT INTO task_subtasks (
                    parent_task_id, subtask_id, payload_json, priority, status,
                    created_at_epoch_secs, updated_at_epoch_secs
                 ) VALUES (?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(parent_task_id, subtask_id) DO UPDATE SET
                    payload_json = excluded.payload_json,
                    priority = excluded.priority,
                    status = excluded.status,
                    updated_at_epoch_secs = excluded.updated_at_epoch_secs",
            )
            .bind(subtask.parent_task_id.as_str())
            .bind(subtask.subtask_id.as_str())
            .bind(payload_json)
            .bind(priority_i64)
            .bind(status_str)
            .bind(created_i64)
            .bind(updated_i64)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
            Ok(())
        })
    }

    fn list_subtasks<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Vec<SubtaskRecord>, StorageError>> {
        Box::pin(async move {
            let rows = sqlx::query(
                "SELECT payload_json FROM task_subtasks WHERE parent_task_id = ?
                 ORDER BY priority ASC, created_at_epoch_secs ASC, subtask_id ASC",
            )
            .bind(task_id.as_str())
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
            rows.iter()
                .map(|r| decode_payload_json::<SubtaskRecord>(r.get("payload_json"), "subtask"))
                .collect()
        })
    }

    fn record_plan_revision<'a>(
        &'a self,
        revision: &'a PlanRevisionRecord,
    ) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            validate_no_secrets(&revision.reason, "plan_revision.reason")?;
            validate_no_secrets(&revision.adaptation_note, "plan_revision.adaptation_note")?;
            let payload_json = encode_payload_json(revision, "plan_revision")?;
            let created_i64 = to_i64(revision.created_at_epoch_secs, "plan_revision.created_at")?;
            let rev_i64 = i64::from(revision.revision);
            sqlx::query(
                "INSERT INTO task_plan_revisions (
                    task_id, revision, payload_json, created_at_epoch_secs
                 ) VALUES (?, ?, ?, ?)
                 ON CONFLICT(task_id, revision) DO UPDATE SET
                    payload_json = excluded.payload_json",
            )
            .bind(revision.task_id.as_str())
            .bind(rev_i64)
            .bind(payload_json)
            .bind(created_i64)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
            Ok(())
        })
    }

    fn list_plan_revisions<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Vec<PlanRevisionRecord>, StorageError>> {
        Box::pin(async move {
            let rows = sqlx::query(
                "SELECT payload_json FROM task_plan_revisions WHERE task_id = ?
                 ORDER BY revision ASC",
            )
            .bind(task_id.as_str())
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
            rows.iter()
                .map(|r| {
                    decode_payload_json::<PlanRevisionRecord>(
                        r.get("payload_json"),
                        "plan_revision",
                    )
                })
                .collect()
        })
    }

    fn append_conversation_message<'a>(
        &'a self,
        msg: &'a AgentConversationMessage,
    ) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            validate_no_secrets(&msg.markdown, "conversation.markdown")?;
            let payload_json = encode_payload_json(msg, "conversation_message")?;
            let role_str = serialize_enum_label(&msg.role, "conversation.role")?;
            let seq_i64 = to_i64(msg.seq, "conversation.seq")?;
            let created_i64 = to_i64(msg.created_at_epoch_secs, "conversation.created_at")?;
            sqlx::query(
                "INSERT INTO task_conversation_messages (
                    task_id, seq, role, payload_json, created_at_epoch_secs
                 ) VALUES (?, ?, ?, ?, ?)
                 ON CONFLICT(task_id, seq) DO UPDATE SET
                    role = excluded.role,
                    payload_json = excluded.payload_json",
            )
            .bind(msg.task_id.as_str())
            .bind(seq_i64)
            .bind(role_str)
            .bind(payload_json)
            .bind(created_i64)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
            Ok(())
        })
    }

    fn list_conversation_messages<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Vec<AgentConversationMessage>, StorageError>> {
        Box::pin(async move {
            let rows = sqlx::query(
                "SELECT payload_json FROM task_conversation_messages WHERE task_id = ?
                 ORDER BY seq ASC",
            )
            .bind(task_id.as_str())
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
            rows.iter()
                .map(|r| {
                    decode_payload_json::<AgentConversationMessage>(
                        r.get("payload_json"),
                        "conversation_message",
                    )
                })
                .collect()
        })
    }

    fn record_gui_action<'a>(
        &'a self,
        action: &'a GuiActionAuditRecord,
    ) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            validate_no_secrets(&action.purpose, "gui_action.purpose")?;
            validate_no_secrets(&action.execution_result, "gui_action.execution_result")?;
            let payload_json = encode_payload_json(action, "gui_action")?;
            let recorded_i64 = to_i64(action.recorded_at_epoch_secs, "gui_action.recorded_at")?;
            sqlx::query(
                "INSERT INTO task_gui_actions (
                    task_id, action_id, payload_json, recorded_at_epoch_secs
                 ) VALUES (?, ?, ?, ?)
                 ON CONFLICT(task_id, action_id) DO UPDATE SET
                    payload_json = excluded.payload_json",
            )
            .bind(action.task_id.as_str())
            .bind(&action.action_id)
            .bind(payload_json)
            .bind(recorded_i64)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
            Ok(())
        })
    }

    fn list_gui_actions<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Vec<GuiActionAuditRecord>, StorageError>> {
        Box::pin(async move {
            let rows = sqlx::query(
                "SELECT payload_json FROM task_gui_actions WHERE task_id = ?
                 ORDER BY recorded_at_epoch_secs ASC, action_id ASC",
            )
            .bind(task_id.as_str())
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
            rows.iter()
                .map(|r| {
                    decode_payload_json::<GuiActionAuditRecord>(r.get("payload_json"), "gui_action")
                })
                .collect()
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
            let payload_json = encode_payload_json(controls, "task_controls")?;
            let updated_i64 = to_i64(now_epoch_secs(), "task_controls.updated_at")?;
            sqlx::query(
                "INSERT INTO task_runtime_state (task_id, payload_json, updated_at_epoch_secs)
                 VALUES (?, ?, ?)
                 ON CONFLICT(task_id) DO UPDATE SET
                    payload_json = excluded.payload_json,
                    updated_at_epoch_secs = excluded.updated_at_epoch_secs",
            )
            .bind(task_id.as_str())
            .bind(payload_json)
            .bind(updated_i64)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
            Ok(())
        })
    }

    fn load_task_controls<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> StorageFuture<'a, Result<Option<TaskExecutionControls>, StorageError>> {
        Box::pin(async move {
            let row = sqlx::query("SELECT payload_json FROM task_runtime_state WHERE task_id = ?")
                .bind(task_id.as_str())
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx_error)?;
            match row {
                Some(r) => Ok(Some(decode_payload_json::<TaskExecutionControls>(
                    r.get("payload_json"),
                    "task_controls",
                )?)),
                None => Ok(None),
            }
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
            let category_str = serialize_enum_label(&lesson.category, "lesson.category")?;
            let status_str = serialize_enum_label(&lesson.status, "lesson.status")?;
            let payload_json = encode_payload_json(lesson, "lesson")?;
            let updated_i64 = to_i64(lesson.updated_at_epoch_secs, "lesson.updated_at")?;
            sqlx::query(
                "INSERT INTO learning_lessons (
                    lesson_id, task_id, category, status, payload_json, updated_at_epoch_secs
                 ) VALUES (?, ?, ?, ?, ?, ?)
                 ON CONFLICT(lesson_id) DO UPDATE SET
                    task_id = excluded.task_id,
                    category = excluded.category,
                    status = excluded.status,
                    payload_json = excluded.payload_json,
                    updated_at_epoch_secs = excluded.updated_at_epoch_secs",
            )
            .bind(&lesson.lesson_id)
            .bind(lesson.task_id.as_ref().map(TaskId::as_str))
            .bind(category_str)
            .bind(status_str)
            .bind(payload_json)
            .bind(updated_i64)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
            Ok(())
        })
    }

    fn get_lesson<'a>(
        &'a self,
        lesson_id: &'a str,
    ) -> StorageFuture<'a, Result<Option<TemporaryLesson>, StorageError>> {
        Box::pin(async move {
            let row = sqlx::query("SELECT payload_json FROM learning_lessons WHERE lesson_id = ?")
                .bind(lesson_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx_error)?;
            match row {
                Some(r) => Ok(Some(decode_payload_json::<TemporaryLesson>(
                    r.get("payload_json"),
                    "lesson",
                )?)),
                None => Ok(None),
            }
        })
    }

    fn list_lessons(&self) -> StorageFuture<'_, Result<Vec<TemporaryLesson>, StorageError>> {
        Box::pin(async move {
            let rows = sqlx::query(
                "SELECT payload_json FROM learning_lessons
                 ORDER BY updated_at_epoch_secs DESC, lesson_id ASC",
            )
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
            rows.iter()
                .map(|r| decode_payload_json::<TemporaryLesson>(r.get("payload_json"), "lesson"))
                .collect()
        })
    }

    fn delete_lesson<'a>(
        &'a self,
        lesson_id: &'a str,
    ) -> StorageFuture<'a, Result<bool, StorageError>> {
        Box::pin(async move {
            let result = sqlx::query("DELETE FROM learning_lessons WHERE lesson_id = ?")
                .bind(lesson_id)
                .execute(&self.pool)
                .await
                .map_err(map_sqlx_error)?;
            Ok(result.rows_affected() > 0)
        })
    }

    fn upsert_skill<'a>(
        &'a self,
        skill: &'a ReusableSkill,
    ) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            validate_no_secrets(&skill.lesson, "skill.lesson")?;
            let category_str = serialize_enum_label(&skill.category, "skill.category")?;
            let version_i64 = i64::from(skill.version);
            let payload_json = encode_payload_json(skill, "skill")?;
            let verified_i64 = to_i64(
                skill.last_verified_epoch_secs,
                "skill.last_verified_epoch_secs",
            )?;
            sqlx::query(
                "INSERT INTO learning_skills (
                    skill_id, category, version, payload_json, last_verified_epoch_secs
                 ) VALUES (?, ?, ?, ?, ?)
                 ON CONFLICT(skill_id) DO UPDATE SET
                    category = excluded.category,
                    version = excluded.version,
                    payload_json = excluded.payload_json,
                    last_verified_epoch_secs = excluded.last_verified_epoch_secs",
            )
            .bind(&skill.skill_id)
            .bind(category_str)
            .bind(version_i64)
            .bind(payload_json)
            .bind(verified_i64)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
            Ok(())
        })
    }

    fn get_skill<'a>(
        &'a self,
        skill_id: &'a str,
    ) -> StorageFuture<'a, Result<Option<ReusableSkill>, StorageError>> {
        Box::pin(async move {
            let row = sqlx::query("SELECT payload_json FROM learning_skills WHERE skill_id = ?")
                .bind(skill_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx_error)?;
            match row {
                Some(r) => Ok(Some(decode_payload_json::<ReusableSkill>(
                    r.get("payload_json"),
                    "skill",
                )?)),
                None => Ok(None),
            }
        })
    }

    fn list_skills(&self) -> StorageFuture<'_, Result<Vec<ReusableSkill>, StorageError>> {
        Box::pin(async move {
            let rows = sqlx::query(
                "SELECT payload_json FROM learning_skills
                 ORDER BY last_verified_epoch_secs DESC, skill_id ASC",
            )
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
            rows.iter()
                .map(|r| decode_payload_json::<ReusableSkill>(r.get("payload_json"), "skill"))
                .collect()
        })
    }
}

#[cfg(all(test, feature = "sqlite-sqlx"))]
mod tests {
    use super::*;
    use rusted_types::{ApprovalDecision, CONTRACT_SCHEMA_VERSION, PlanStep, TaskAuditEventKind};
    use std::path::PathBuf;

    async fn connect_memory_store() -> Result<SqliteTaskStore, StorageError> {
        let cfg = SqliteStorageConfig::new(":memory:", PathBuf::from("/tmp/rusted-artifacts"));
        SqliteTaskStore::connect(cfg).await
    }

    #[tokio::test]
    async fn recovery_lookup_includes_private_reviews_claims_and_legacy_rows()
    -> Result<(), StorageError> {
        use crate::projects::ProjectRepository;
        let store = connect_memory_store().await?;
        let idle = r#"{"private_session":false,"pending":null,"in_flight":null}"#;
        let fixtures = [
            ("idle", idle),
            ("legacy", r#"{"pending":null,"in_flight":null}"#),
            (
                "review",
                r#"{"private_session":false,"pending":{},"in_flight":null}"#,
            ),
            (
                "claim",
                r#"{"private_session":false,"pending":null,"in_flight":{}}"#,
            ),
            (
                "private",
                r#"{"private_session":true,"pending":null,"in_flight":null}"#,
            ),
            (
                "ambiguous",
                r#"{"private_session":0,"pending":null,"in_flight":null}"#,
            ),
        ];
        for (id, state) in fixtures {
            sqlx::query(
                "INSERT INTO engineering_projects(project_id, revision, updated_at, summary_json, state_json)
                 VALUES(?, 1, 1, '{}', ?)",
            )
            .bind(id)
            .bind(state)
            .execute(&store.pool)
            .await
            .map_err(map_sqlx_error)?;
        }
        assert_eq!(
            store.recovery_ids().await?,
            ["ambiguous", "claim", "legacy", "private", "review"]
        );
        sqlx::query("UPDATE engineering_projects SET state_json = ?")
            .bind(idle)
            .execute(&store.pool)
            .await
            .map_err(map_sqlx_error)?;
        assert!(store.recovery_ids().await?.is_empty());
        Ok(())
    }

    fn sample_task(
        id: &str,
        state: TaskState,
        updated_at: u64,
    ) -> Result<PersistedTask, StorageError> {
        Ok(PersistedTask {
            task_id: TaskId::new(id)?,
            objective: "Verify SQLx persistence".to_string(),
            state,
            plan: None,
            workspace_grant_id: Some("grant-sqlx".to_string()),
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

    #[tokio::test]
    async fn workflow_projection_requires_completion_and_typed_observation()
    -> Result<(), Box<dyn std::error::Error>> {
        use rusted_types::learning::{GridLayout, GridObservation, LayoutCheck};
        let store = connect_memory_store().await?;
        let grid = GridObservation {
            browser_version: Some("Brave 1".into()),
            layout: GridLayout {
                display: (1024, 768),
                span: (20, 1000),
                row: (200, 180),
            },
            check: LayoutCheck::New,
            source: None,
            evidence: "art-1".into(),
        };
        let app = rusted_types::learning::AppWorkflow {
            browser: None,
            application: "Sample".into(),
            intent: "digest".into(),
            actions: vec![],
            check: LayoutCheck::New,
            source: None,
            evidence: "art-2".into(),
        };
        for (id, state, kind) in [
            (
                "failed",
                TaskState::Failed,
                TaskAuditEventKind::LearningRecorded,
            ),
            (
                "text",
                TaskState::Completed,
                TaskAuditEventKind::InferenceResponse,
            ),
            (
                "valid",
                TaskState::Completed,
                TaskAuditEventKind::LearningRecorded,
            ),
        ] {
            let task = sample_task(id, TaskState::Verifying, 1_700_000_012)?;
            store.create_task(&task).await?;
            let event = TaskAuditEvent {
                sequence: 1,
                task_id: task.task_id.clone(),
                state: TaskState::Verifying,
                kind,
                step_id: None,
                summary: format!("grid-v1 {}", serde_json::to_string(&grid)?),
            };
            let app_event = TaskAuditEvent {
                sequence: 2,
                summary: format!("app-v1 {}", serde_json::to_string(&app)?),
                ..event.clone()
            };
            store
                .update_task_state_and_audit(
                    &task.task_id,
                    state,
                    None,
                    Some("done"),
                    &[event, app_event],
                )
                .await?;
        }
        let records = store.recent_workflows().await?;
        assert_eq!(records.len(), 2);
        assert_eq!(
            records
                .iter()
                .filter_map(|w| w.grid.clone())
                .collect::<Vec<_>>(),
            vec![grid]
        );
        assert!(records.iter().all(|w| w.task_id.as_str() != "failed"));
        assert_eq!(
            records
                .iter()
                .filter_map(|w| w.desktop.clone())
                .collect::<Vec<_>>(),
            vec![app]
        );
        Ok(())
    }

    #[tokio::test]
    async fn sqlite_migrations_foreign_keys_and_atomic_state_audit()
    -> Result<(), Box<dyn std::error::Error>> {
        let store = connect_memory_store().await?;

        // Foreign key enforcement must reject orphan audit events.
        let orphan_task_id = TaskId::new("missing-sqlx-task")?;
        let orphan_event = TaskAuditEvent {
            sequence: 1,
            task_id: orphan_task_id.clone(),
            state: TaskState::Queued,
            kind: TaskAuditEventKind::StateTransition,
            step_id: None,
            summary: "Should fail FK".to_string(),
        };
        assert!(matches!(
            store.append_events(&orphan_task_id, &[orphan_event]).await,
            Err(StorageError::ForeignKeyViolation { .. })
        ));

        let task = sample_task("sqlx-task-1", TaskState::Queued, 1_700_000_010)?;
        let task_id = task.task_id.clone();
        store.create_task(&task).await?;

        let s1 = PlanStepId::new("step_1")?;
        let plan = TaskPlan {
            schema_version: CONTRACT_SCHEMA_VERSION,
            task_id: task_id.clone(),
            goal: "Inspect guest".to_string(),
            steps: vec![PlanStep {
                id: s1.clone(),
                description: "Capture screenshot".to_string(),
                tool_name: "guest_screenshot".to_string(),
                depends_on: vec![],
                expected_outcome: "PNG captured".to_string(),
                timeout_secs: 15,
            }],
        };

        let e1 = TaskAuditEvent {
            sequence: 1,
            task_id: task_id.clone(),
            state: TaskState::Understanding,
            kind: TaskAuditEventKind::StateTransition,
            step_id: None,
            summary: "Entered understanding".to_string(),
        };
        store
            .update_task_state_and_audit(&task_id, TaskState::Understanding, None, None, &[e1])
            .await?;

        let e2 = TaskAuditEvent {
            sequence: 2,
            task_id: task_id.clone(),
            state: TaskState::Planning,
            kind: TaskAuditEventKind::StateTransition,
            step_id: Some(s1),
            summary: "Attached plan".to_string(),
        };
        store
            .update_task_state_and_audit(&task_id, TaskState::Planning, Some(&plan), None, &[e2])
            .await?;

        let fetched = store.get_task(&task_id).await?;
        let Some(fetched) = fetched else {
            return Err("expected task from sqlite".into());
        };
        assert_eq!(fetched.state, TaskState::Planning);
        assert_eq!(fetched.plan, Some(plan));
        let e3 = TaskAuditEvent {
            sequence: 3,
            task_id: task_id.clone(),
            state: TaskState::Completed,
            kind: TaskAuditEventKind::StateTransition,
            step_id: None,
            summary: "text-only response persisted".to_string(),
        };
        store
            .update_task_state_and_audit(
                &task_id,
                TaskState::Completed,
                None,
                Some("RUSTED AI ONLINE."),
                &[e3],
            )
            .await?;
        let completed = store.get_task(&task_id).await?;
        let Some(completed) = completed else {
            return Err("expected completed task from sqlite".into());
        };
        assert_eq!(completed.state, TaskState::Completed);
        assert_eq!(
            completed.terminal_summary.as_deref(),
            Some("RUSTED AI ONLINE.")
        );
        let inference_events = [
            TaskAuditEvent {
                sequence: 4,
                task_id: task_id.clone(),
                state: TaskState::Completed,
                kind: TaskAuditEventKind::InferenceRequest,
                step_id: None,
                summary: r#"{"messages":[{"content":"ping"}]}"#.to_string(),
            },
            TaskAuditEvent {
                sequence: 5,
                task_id: task_id.clone(),
                state: TaskState::Completed,
                kind: TaskAuditEventKind::InferenceResponse,
                step_id: None,
                summary: r#"{"content":"RUSTED AI ONLINE."}"#.to_string(),
            },
        ];
        store.append_events(&task_id, &inference_events).await?;
        let persisted_events = store.list_events(&task_id, None).await?;
        assert_eq!(persisted_events.len(), 5);
        assert!(
            persisted_events
                .iter()
                .any(|event| event.kind == TaskAuditEventKind::InferenceRequest)
        );
        assert!(
            persisted_events
                .iter()
                .any(|event| event.kind == TaskAuditEventKind::InferenceResponse)
        );
        Ok(())
    }

    #[tokio::test]
    async fn terminal_transition_closes_outstanding_approvals()
    -> Result<(), Box<dyn std::error::Error>> {
        for (state, decision) in [
            (TaskState::Cancelled, ApprovalDecision::Cancelled),
            (TaskState::TimedOut, ApprovalDecision::TimedOut),
        ] {
            let store = connect_memory_store().await?;
            let task = sample_task(
                "terminal-approval",
                TaskState::AwaitingApproval,
                1_700_000_050,
            )?;
            store.create_task(&task).await?;
            let req = ApprovalRequest {
                approval_id: "pending".into(),
                task_id: task.task_id.clone(),
                step_id: PlanStepId::new("step_1")?,
                tool_name: "guest_fs_write".into(),
                arguments: BTreeMap::new(),
                risk_tier: RiskTier::Medium,
                capabilities: BTreeSet::from([Capability::GuestFilesystemWrite]),
                reason: "Review write".into(),
                expires_at_epoch_secs: 1_700_000_300,
            };
            store.record_pending_approval(&req).await?;
            store
                .update_task_state_and_audit(&task.task_id, state, None, Some("stopped"), &[])
                .await?;
            assert!(store.list_pending_approvals(None).await?.is_empty());
            let approvals = store.list_approvals(&task.task_id).await?;
            assert_eq!(approvals[0].decision, Some(decision));
            assert!(approvals[0].resolved_at_epoch_secs.is_some());
        }
        Ok(())
    }

    #[tokio::test]
    async fn sqlite_approvals_artifacts_and_recovery() -> Result<(), Box<dyn std::error::Error>> {
        let store = connect_memory_store().await?;
        let task = sample_task("sqlx-task-2", TaskState::AwaitingApproval, 1_700_000_050)?;
        let task_id = task.task_id.clone();
        store.create_task(&task).await?;

        let mut caps = BTreeSet::new();
        caps.insert(Capability::WorkspaceCopyBack);
        let req = ApprovalRequest {
            approval_id: "sqlx-appr-1".to_string(),
            task_id: task_id.clone(),
            step_id: PlanStepId::new("step_1")?,
            tool_name: "workspace_copy_back".to_string(),
            arguments: BTreeMap::new(),
            risk_tier: RiskTier::High,
            capabilities: caps,
            reason: "Copy back reviewed file".to_string(),
            expires_at_epoch_secs: 1_700_000_300,
        };
        store.record_pending_approval(&req).await?;
        assert_eq!(store.list_pending_approvals(Some(&task_id)).await?.len(), 1);

        let record = ApprovalRecord {
            request: req,
            decision: ApprovalDecision::Approved,
            reviewer_note: Some("Looks good".to_string()),
        };
        let event = TaskAuditEvent {
            sequence: 1,
            task_id: task_id.clone(),
            state: TaskState::Executing,
            kind: TaskAuditEventKind::ApprovalRecorded,
            step_id: Some(PlanStepId::new("step_1")?),
            summary: "Approved copy back".to_string(),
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

        let meta = ArtifactMetadata {
            artifact_id: ArtifactId::new("sqlx-art-1")?,
            task_id: task_id.clone(),
            step_id: Some(PlanStepId::new("step_1")?),
            kind: ArtifactKind::Screenshot,
            relative_path: "sqlx-task-2/shot.png".to_string(),
            media_type: "image/png".to_string(),
            sha256_hex: Sha256Hex::new(
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            )?,
            byte_len: 2048,
            created_at_epoch_secs: 1_700_000_060,
        };
        store.register_artifact(&meta).await?;
        assert_eq!(store.list_artifacts(&task_id).await?, vec![meta]);

        let recoverable = store.list_recoverable_tasks().await?;
        assert_eq!(recoverable.len(), 1);
        assert_eq!(recoverable[0].task_id, task_id);

        let rec = RecoveryRecord {
            recovery_id: "sqlx-rec-1".to_string(),
            task_id: task_id.clone(),
            step_id: Some(PlanStepId::new("step_1")?),
            prior_state: TaskState::Executing,
            recovered_state: TaskState::Recovering,
            reason: "Restarted mid-execution".to_string(),
            reconciled: false,
            recorded_at_epoch_secs: 1_700_000_100,
        };
        store.record_recovery(&rec).await?;
        assert_eq!(store.list_recovery_records(&task_id).await?, vec![rec]);

        let sub = rusted_types::SubtaskRecord {
            subtask_id: rusted_types::SubtaskId::new("sub-open-brave")?,
            parent_task_id: task_id.clone(),
            title: "Open Brave Browser".to_string(),
            description: "Launch Brave inside the guest desktop".to_string(),
            status: rusted_types::SubtaskStatus::Executing,
            priority: 1,
            dependencies: Vec::new(),
            attempts: 1,
            latest_observation: Some("Brave window visible".to_string()),
            current_hypothesis: Some("Address bar ready".to_string()),
            completion_criteria: "Brave visible on screen".to_string(),
            evidence_refs: vec!["shot-1".to_string()],
            created_at_epoch_secs: 1_700_000_010,
            started_at_epoch_secs: Some(1_700_000_011),
            completed_at_epoch_secs: None,
            failure_reason: None,
            revision: 1,
        };
        store.upsert_subtask(&sub).await?;
        assert_eq!(store.list_subtasks(&task_id).await?, vec![sub]);

        let rev = rusted_types::PlanRevisionRecord::new(
            task_id.clone(),
            1,
            "initial decomposition",
            "Created Brave workflow subtasks",
            1_700_000_012,
        );
        store.record_plan_revision(&rev).await?;
        assert_eq!(store.list_plan_revisions(&task_id).await?, vec![rev]);

        let msg = rusted_types::AgentConversationMessage {
            seq: 1,
            task_id: task_id.clone(),
            role: rusted_types::ConversationRole::Status,
            markdown: "Opened Brave and inspecting search interface.".to_string(),
            subtask_id: Some(rusted_types::SubtaskId::new("sub-open-brave")?),
            screenshot_ids: vec!["shot-1".to_string()],
            links: Vec::new(),
            created_at_epoch_secs: 1_700_000_013,
        };
        store.append_conversation_message(&msg).await?;
        assert_eq!(store.list_conversation_messages(&task_id).await?, vec![msg]);

        let lesson = rusted_types::TemporaryLesson {
            lesson_id: "sqlx-lesson-1".to_string(),
            task_id: Some(task_id.clone()),
            title: "Address bar focus".to_string(),
            category: rusted_types::SkillCategory::Navigation,
            observation: "Address bar at top".to_string(),
            attempt: "Ctrl+L".to_string(),
            result: "Selected address bar".to_string(),
            reusable_lesson: "Press Ctrl+L to focus Brave address bar".to_string(),
            verified: true,
            browser_version: Some("Brave 1.x".to_string()),
            ui_state: Some("browser_window".to_string()),
            screenshot_refs: vec!["shot-1".to_string()],
            confidence: 0.9,
            status: rusted_types::MemoryNoteStatus::Temporary,
            markdown_path: "scratch/sess-1/temporary-lessons.md".to_string(),
            markdown_body: "# Address bar focus".to_string(),
            created_at_epoch_secs: 1_700_000_020,
            updated_at_epoch_secs: 1_700_000_020,
        };
        store.upsert_lesson(&lesson).await?;
        assert_eq!(store.list_lessons().await?, vec![lesson]);

        let skill = rusted_types::ReusableSkill {
            skill_id: "sqlx-skill-1".to_string(),
            title: "Focus Brave Address Bar".to_string(),
            category: rusted_types::SkillCategory::Navigation,
            lesson: "Use Ctrl+L to focus Brave address bar before typing URLs".to_string(),
            evidence: vec!["shot-1".to_string()],
            version: 1,
            confidence: 0.95,
            browser_version: Some("Brave 1.x".to_string()),
            last_verified_epoch_secs: 1_700_000_025,
            related_task_ids: vec![task_id],
            markdown_path: "browser/brave/navigation.md".to_string(),
            previous_versions: Vec::new(),
        };
        store.upsert_skill(&skill).await?;
        assert_eq!(store.list_skills().await?, vec![skill]);
        Ok(())
    }
}
