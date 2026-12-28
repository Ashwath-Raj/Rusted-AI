use super::*;
use crate::projects::{ProjectRepository, stale, validate};
use rusted_types::project::{Project, ProjectEvent, ProjectSummary};

impl SqliteTaskStore {
    fn project_summaries(
        &self,
        limit: i64,
    ) -> StorageFuture<'_, Result<Vec<ProjectSummary>, StorageError>> {
        Box::pin(async move {
            sqlx::query("SELECT summary_json FROM engineering_projects ORDER BY updated_at DESC, project_id LIMIT ?")
                .bind(limit)
                .fetch_all(&self.pool).await.map_err(map_sqlx_error)?.iter()
                .map(|r|decode_payload_json(r.get("summary_json"),"project summary")).collect()
        })
    }
}

impl ProjectRepository for SqliteTaskStore {
    fn recovery_ids(&self) -> StorageFuture<'_, Result<Vec<String>, StorageError>> {
        Box::pin(async move {
            sqlx::query_scalar(
                "SELECT project_id FROM engineering_projects
                 WHERE needs_recovery = 1 ORDER BY updated_at DESC, project_id",
            )
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)
        })
    }

    fn list_projects(&self) -> StorageFuture<'_, Result<Vec<ProjectSummary>, StorageError>> {
        self.project_summaries(i64::MAX)
    }

    fn recent_projects(&self) -> StorageFuture<'_, Result<Vec<ProjectSummary>, StorageError>> {
        self.project_summaries(rusted_types::project::limits::RECENT_PROJECTS as i64)
    }

    fn project<'a>(
        &'a self,
        id: &'a str,
    ) -> StorageFuture<'a, Result<Option<Project>, StorageError>> {
        Box::pin(async move {
            let row = sqlx::query(
                "SELECT revision, state_json FROM engineering_projects WHERE project_id = ?",
            )
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
            let Some(row) = row else { return Ok(None) };
            let project: Project = decode_payload_json(row.get("state_json"), "project state")?;
            if project.id != id
                || project.revision != from_i64(row.get("revision"), "revision")?
                || project.schema_version != rusted_types::CONTRACT_SCHEMA_VERSION
            {
                return Err(stale());
            }
            Ok(Some(project))
        })
    }

    fn event_window<'a>(
        &'a self,
        id: &'a str,
        revision: u64,
        limit: u64,
    ) -> StorageFuture<'a, Result<Vec<ProjectEvent>, StorageError>> {
        Box::pin(async move {
            sqlx::query("SELECT event_json FROM engineering_events WHERE project_id = ? AND revision <= ? ORDER BY revision DESC LIMIT ?")
                .bind(id).bind(to_i64(revision,"revision")?).bind(to_i64(limit,"limit")?)
                .fetch_all(&self.pool).await.map_err(map_sqlx_error)?.iter().rev()
                .map(|r|decode_payload_json(r.get("event_json"),"project event")).collect()
        })
    }

    fn save_project<'a>(
        &'a self,
        p: &'a Project,
        event: &'a ProjectEvent,
    ) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            validate(p, event)?;
            let state = encode_payload_json(p, "project state")?;
            let summary = encode_payload_json(&ProjectSummary::from(p), "project summary")?;
            let event = encode_payload_json(event, "project event")?;
            let revision = to_i64(p.revision, "revision")?;
            let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
            let statement = if revision == 1 {
                sqlx::query(
                    "INSERT INTO engineering_projects(revision, updated_at, summary_json, state_json, project_id) VALUES (?,?,?,?,?)",
                )
            } else {
                sqlx::query(
                    "UPDATE engineering_projects SET revision=?,updated_at=?,summary_json=?,state_json=? WHERE project_id=? AND revision=?",
                )
            };
            let statement = statement
                .bind(revision)
                .bind(to_i64(p.updated_at, "updated_at")?)
                .bind(summary)
                .bind(state)
                .bind(&p.id);
            let statement = if revision == 1 {
                statement
            } else {
                statement.bind(revision - 1)
            };
            if statement
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?
                .rows_affected()
                != 1
            {
                return Err(stale());
            }
            if let Some(s) = crate::projects::reservation(p)? {
                let inserted=sqlx::query("INSERT INTO external_reservations(identity,project_id,run) VALUES(?,?,?) ON CONFLICT DO NOTHING")
                    .bind(&s.identity).bind(&p.id).bind(&s.run).execute(&mut *tx).await.map_err(map_sqlx_error)?;
                if inserted.rows_affected() != 1 {
                    return Err(crate::projects::duplicate_submission());
                }
            }
            sqlx::query(
                "INSERT INTO engineering_events(project_id, revision, event_json) VALUES(?,?,?)",
            )
            .bind(&p.id)
            .bind(revision)
            .bind(event)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
            tx.commit().await.map_err(map_sqlx_error)
        })
    }

    fn delete_project<'a>(
        &'a self,
        id: &'a str,
        revision: u64,
    ) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
            let rows =
                sqlx::query("DELETE FROM engineering_projects WHERE project_id=? AND revision=?")
                    .bind(id)
                    .bind(to_i64(revision, "revision")?)
                    .execute(&mut *tx)
                    .await
                    .map_err(map_sqlx_error)?
                    .rows_affected();
            if rows != 1 {
                return Err(stale());
            }
            sqlx::query("INSERT INTO engineering_cleanup(project_id) VALUES (?)")
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
            tx.commit().await.map_err(map_sqlx_error)
        })
    }
    fn cleanup_queue(&self) -> StorageFuture<'_, Result<Vec<String>, StorageError>> {
        Box::pin(async move {
            Ok(sqlx::query("SELECT project_id FROM engineering_cleanup WHERE NOT EXISTS (SELECT 1 FROM engineering_projects p WHERE p.project_id=engineering_cleanup.project_id)")
                .fetch_all(&self.pool).await.map_err(map_sqlx_error)?.iter().map(|r|r.get("project_id")).collect())
        })
    }
    fn finish_cleanup<'a>(&'a self, id: &'a str) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            sqlx::query("DELETE FROM engineering_cleanup WHERE project_id=?")
                .bind(id)
                .execute(&self.pool)
                .await
                .map_err(map_sqlx_error)?;
            Ok(())
        })
    }
}
