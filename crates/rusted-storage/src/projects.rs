//! Atomic engineering project snapshots and a separate, ordered journal.
use crate::{StorageError, StorageFuture};
use rusted_types::project::{Project, ProjectEvent, ProjectSummary};

/// Project persistence shared by the production and reference stores.
pub trait ProjectRepository: Send + Sync {
    /// Lightweight navigation without source, dossier, command or event payloads.
    fn list_projects(&self) -> StorageFuture<'_, Result<Vec<ProjectSummary>, StorageError>>;
    /// Projects that may hold a review, an interrupted claim or a private
    /// desktop session, including completed projects. A store without an
    /// index must return every ID. Full state is rechecked before recovery.
    fn recovery_ids(&self) -> StorageFuture<'_, Result<Vec<String>, StorageError>> {
        Box::pin(async move {
            let all = self.list_projects().await?;
            Ok(all.into_iter().map(|project| project.id).collect())
        })
    }
    /// Limit workspace navigation without changing the complete list for
    /// explicit directory searches and JSON clients.
    fn recent_projects(&self) -> StorageFuture<'_, Result<Vec<ProjectSummary>, StorageError>> {
        Box::pin(async move {
            let mut rows = self.list_projects().await?;
            rows.truncate(rusted_types::project::limits::RECENT_PROJECTS);
            Ok(rows)
        })
    }
    /// Read current project state.
    fn project<'a>(
        &'a self,
        id: &'a str,
    ) -> StorageFuture<'a, Result<Option<Project>, StorageError>>;
    /// Read the ordered evidence journal.
    fn project_events<'a>(
        &'a self,
        id: &'a str,
    ) -> StorageFuture<'a, Result<Vec<ProjectEvent>, StorageError>> {
        self.event_window(id, i64::MAX as u64, i64::MAX as u64)
    }
    /// Read the newest events at or before a captured revision, in time order.
    fn event_window<'a>(
        &'a self,
        id: &'a str,
        revision: u64,
        limit: u64,
    ) -> StorageFuture<'a, Result<Vec<ProjectEvent>, StorageError>>;
    /// Compare-and-swap and append one evidence event in the same transaction.
    fn save_project<'a>(
        &'a self,
        p: &'a Project,
        event: &'a ProjectEvent,
    ) -> StorageFuture<'a, Result<(), StorageError>>;
    /// Delete only the exact reviewed project revision and its journal.
    fn delete_project<'a>(
        &'a self,
        id: &'a str,
        revision: u64,
    ) -> StorageFuture<'a, Result<(), StorageError>>;
    /// Committed removals that still have a private vault to clean up.
    fn cleanup_queue(&self) -> StorageFuture<'_, Result<Vec<String>, StorageError>>;
    /// Forget the opaque cleanup ID only after the private files are gone.
    fn finish_cleanup<'a>(&'a self, id: &'a str) -> StorageFuture<'a, Result<(), StorageError>>;
}

pub(crate) fn stale() -> StorageError {
    StorageError::Conflict {
        message: "Project changed. Reload before reviewing this operation.".to_owned(),
    }
}

pub(crate) fn duplicate_submission() -> StorageError {
    StorageError::Conflict{message:"This application or message was already reserved in a saved project. Inspect the website. Nothing was repeated.".into()}
}

pub(crate) fn reservation(
    p: &Project,
) -> Result<Option<&rusted_types::personal::Submission>, StorageError> {
    if p.in_flight.as_ref().is_some_and(|claim| {
        matches!(
            claim.operation,
            rusted_types::project::Operation::Private {
                purpose: rusted_types::personal::Purpose::Submit,
                ..
            }
        )
    }) {
        let s = p
            .personal
            .submissions
            .last()
            .filter(|s| Some(&s.draft) == p.personal.draft.as_ref() && s.confirmed.is_none())
            .ok_or_else(stale)?;
        return Ok(Some(s));
    }
    Ok(None)
}

pub(crate) fn validate(p: &Project, e: &ProjectEvent) -> Result<(), StorageError> {
    if p.schema_version != rusted_types::CONTRACT_SCHEMA_VERSION
        || p.revision == 0
        || p.revision > i64::MAX as u64
        || p.updated_at != e.at
        || e.state != p.task.state
        || p.task.id != e.task_id
        || e.revision != p.revision
        || e.tree.as_ref() != Some(&p.current.tree)
        || e.request.as_ref() != p.pending.as_ref().map(|r| &r.request)
        || matches!(&e.review, Some(rusted_types::project::ReviewUpdate::Approved(id))
            if p.in_flight.as_ref().is_none_or(|c| &c.request.approval_id != id))
        || p.task.plan.task_id != p.task.id
        || e.note.len() > 4096
        || p.task.note.len() > 4096
        || p.pending.is_some() != (p.task.state == rusted_types::TaskState::AwaitingApproval)
        || p.in_flight.is_some() && p.pending.is_some()
        || [
            &p.name,
            &p.task.brief.objective,
            &p.task.brief.dossier,
            &e.note,
            &p.task.note,
        ]
        .iter()
        .any(|v| rusted_types::privacy::sensitive(v))
        || p.advice
            .iter()
            .any(|r| r.answer.len() > 16384 || rusted_types::privacy::sensitive(&r.answer))
        || p.reports.iter().flat_map(|r| &r.commands).any(|c| {
            rusted_types::privacy::sensitive(&c.stdout)
                || rusted_types::privacy::sensitive(&c.stderr)
        })
    {
        return Err(StorageError::InvalidData {
            message: "Invalid project revision, event or sensitive content".into(),
        });
    }
    p.task.plan.validate()?;
    Ok(())
}
