use super::*;
use crate::projects::{ProjectRepository, stale, validate};
use rusted_types::project::{Project, ProjectEvent, ProjectSummary};

impl ProjectRepository for InMemoryTaskStore {
    fn list_projects(&self) -> StorageFuture<'_, Result<Vec<ProjectSummary>, StorageError>> {
        Box::pin(async move {
            let mut rows: Vec<_> = self
                .state
                .read()
                .await
                .projects
                .values()
                .map(|(p, _)| ProjectSummary::from(p))
                .collect();
            rows.sort_by(|a, b| {
                b.updated_at
                    .cmp(&a.updated_at)
                    .then_with(|| a.id.cmp(&b.id))
            });
            Ok(rows)
        })
    }

    fn project<'a>(
        &'a self,
        id: &'a str,
    ) -> StorageFuture<'a, Result<Option<Project>, StorageError>> {
        Box::pin(async move {
            Ok(self
                .state
                .read()
                .await
                .projects
                .get(id)
                .map(|(p, _)| p.clone()))
        })
    }

    fn event_window<'a>(
        &'a self,
        id: &'a str,
        revision: u64,
        limit: u64,
    ) -> StorageFuture<'a, Result<Vec<ProjectEvent>, StorageError>> {
        Box::pin(async move {
            Ok(self
                .state
                .read()
                .await
                .projects
                .get(id)
                .map(|(_, events)| {
                    let end = events.partition_point(|e| e.revision <= revision);
                    events[end.saturating_sub(usize::try_from(limit).unwrap_or(usize::MAX))..end]
                        .to_vec()
                })
                .unwrap_or_default())
        })
    }

    fn save_project<'a>(
        &'a self,
        p: &'a Project,
        event: &'a ProjectEvent,
    ) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            validate(p, event)?;
            let mut state = self.state.write().await;
            if let Some(s) = crate::projects::reservation(p)?
                && state.projects.values().any(|(saved, _)| {
                    saved
                        .personal
                        .submissions
                        .iter()
                        .any(|prior| prior.identity == s.identity || prior.run == s.run)
                })
            {
                return Err(crate::projects::duplicate_submission());
            }
            let row = state.projects.get_mut(&p.id);
            if row.as_ref().map_or(0, |r| r.0.revision) != p.revision - 1 {
                return Err(stale());
            }
            if let Some((project, events)) = row {
                *project = p.clone();
                events.push(event.clone());
            } else {
                state
                    .projects
                    .insert(p.id.clone(), (p.clone(), vec![event.clone()]));
            }
            Ok(())
        })
    }

    fn delete_project<'a>(
        &'a self,
        id: &'a str,
        revision: u64,
    ) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            let mut state = self.state.write().await;
            if state.projects.get(id).map(|(p, _)| p.revision) != Some(revision) {
                return Err(stale());
            }
            state.projects.remove(id);
            state.project_cleanup.insert(id.to_owned());
            Ok(())
        })
    }
    fn cleanup_queue(&self) -> StorageFuture<'_, Result<Vec<String>, StorageError>> {
        Box::pin(async move {
            Ok(self
                .state
                .read()
                .await
                .project_cleanup
                .iter()
                .cloned()
                .collect())
        })
    }
    fn finish_cleanup<'a>(&'a self, id: &'a str) -> StorageFuture<'a, Result<(), StorageError>> {
        Box::pin(async move {
            self.state.write().await.project_cleanup.remove(id);
            Ok(())
        })
    }
}
