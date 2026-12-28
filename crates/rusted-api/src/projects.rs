//! Local operator boundary for persistent engineering projects.

use crate::{ApiError, ApiFuture};
use rusted_types::project::{
    NewProject, ProjectAction, ProjectDownload, ProjectQuery, ProjectView,
};
use std::sync::Arc;

/// Application-owned, revision-checked operations. Implementations must recheck
/// the policy and commit a one-time claim before any guest or host action.
pub trait ProjectService: Send + Sync {
    /// A local human action. Never expose this through JSON or a model tool.
    fn vm_internet(
        self: Arc<Self>,
        action: rusted_types::project::VmInternetAction,
        revision: u64,
    ) -> ApiFuture<'static, Result<(), ApiError>>;
    /// Local speech is limited to uncommitted drafts, never approvals.
    fn transcribe(&self, wav: Vec<u8>, language: String)
    -> ApiFuture<'_, Result<String, ApiError>>;
    /// Synthesize only a displayed, revision-bound summary from verified results.
    fn playback<'a>(
        &'a self,
        id: &'a str,
        revision: u64,
    ) -> ApiFuture<'a, Result<Vec<u8>, ApiError>>;
    /// Assemble the view, including the exact pending scope where applicable.
    fn view<'a>(
        &'a self,
        id: Option<&'a str>,
        query: ProjectQuery,
    ) -> ApiFuture<'a, Result<ProjectView, ApiError>>;
    /// Create a project and snapshot the optional named workspace.
    fn create(self: Arc<Self>, new: NewProject) -> ApiFuture<'static, Result<String, ApiError>>;
    /// An explicit operator action. Returns immediately after durable claim for long operations.
    fn act(
        self: Arc<Self>,
        id: String,
        revision: u64,
        action: ProjectAction,
    ) -> ApiFuture<'static, Result<(), ApiError>>;
    /// ZIP, report or a verified attachment selected by hash within this project.
    fn download<'a>(
        &'a self,
        id: &'a str,
        item: &'a str,
    ) -> ApiFuture<'a, Result<ProjectDownload, ApiError>>;
}
