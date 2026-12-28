//! Composition of the project lifecycle with SQLx, private storage, guest tools
//! and the loopback application service. No API input can select a host path.
use super::*;
use rusted_agent::project as engine;
use rusted_api::ProjectService;
use rusted_policy::{PolicyDecision, PolicyEngine};
use rusted_types::{privacy, project::*};
use rusted_workspace::project::{self as files, Incoming, ProjectError, ProjectVault, SourceTree};

mod delivery;
mod dispatch;
mod handoff;
pub(super) mod internet;
mod local;
mod personal;
mod presentation;
mod reasoning;
mod recovery;
mod voice;

type Result<T> = std::result::Result<T, ApiError>;
enum Candidate {
    Artifact(Incoming),
    Edit(EditedFile),
    Restore(String),
}
const EGRESS_PROFILE: &str = "Projects require a guest with internet access off by default. Set vm.network_egress_enabled to false and restart. Local checkpoints remain available.";

pub(super) struct Job {
    cancel: CancellationToken,
    takeover: Arc<AtomicBool>,
    handle: JoinHandle<()>,
}

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::InvalidRequest {
        message: message.into(),
    }
}
fn conflict(message: impl Into<String>) -> ApiError {
    ApiError::Conflict {
        message: message.into(),
    }
}
fn file_error(error: ProjectError) -> ApiError {
    invalid(error.to_string())
}
fn new_id(prefix: &str) -> Result<String> {
    crate::generate_csprng_hex(16)
        .map(|s| format!("{prefix}-{s}"))
        .map_err(|_| ApiError::Internal)
}
fn new_task_id() -> Result<TaskId> {
    Ok(TaskId::new(new_id("eng")?)?)
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| ApiError::Internal)?
}

impl ComposedTaskService {
    fn project_grant(&self, id: Option<&str>, task: &TaskId) -> Result<Option<WorkspaceGrant>> {
        let Some(id) = id else { return Ok(None) };
        let grants = self.grants.lock().map_err(|_| ApiError::Internal)?;
        let mut grant = grants
            .get(id)
            .ok_or_else(|| invalid("This workspace grant is unavailable."))?
            .bind_to_task(task.clone(), None);
        grant.limits.max_files = grant.limits.max_files.min(files::MAX_FILES);
        grant.limits.max_total_bytes = grant
            .limits
            .max_total_bytes
            .min(files::MAX_TREE_BYTES as u64);
        grant.limits.max_single_file_bytes = grant
            .limits
            .max_single_file_bytes
            .min(grant.limits.max_total_bytes);
        for ignored in [
            ".git",
            "target",
            "node_modules",
            "dist",
            ".venv",
            "__pycache__",
            ".cache",
            ".next",
        ] {
            grant.exclude_globs.push(format!("{ignored}/**"));
        }
        let step = PlanStepId::new("inspect")?;
        let proposal = ToolProposal {
            schema_version: CONTRACT_SCHEMA_VERSION,
            tool_name: "workspace_stage".into(),
            arguments: BTreeMap::from([("path".into(), serde_json::Value::String(id.into()))]),
        };
        if !matches!(
            PolicyEngine::evaluate(
                &self.build_policy_context(Some(&grant)),
                task,
                &step,
                &proposal
            ),
            PolicyDecision::Authorized(_)
        ) {
            return Err(invalid("Policy denied workspace staging."));
        }
        Ok(Some(grant))
    }

    fn current_grant(&self, p: &Project) -> Result<Option<WorkspaceGrant>> {
        let grant = self.project_grant(p.grant.as_deref(), &p.task.id)?;
        if grant
            .as_ref()
            .map(files::grant_identity)
            .transpose()
            .map_err(file_error)?
            != p.grant_digest
        {
            return Err(conflict(
                "The canonical root or grant rules changed. Review the workspace before continuing.",
            ));
        }
        Ok(grant)
    }

    fn vault(&self, id: &str) -> Result<ProjectVault> {
        ProjectVault::open(&self.config.storage.artifact_dir, id).map_err(file_error)
    }

    async fn read_project(&self, id: &str) -> Result<Project> {
        self.storage
            .projects
            .project(id)
            .await
            .map_err(map_storage_err)?
            .ok_or(ApiError::NotFound {
                resource: "project",
            })
    }

    async fn record(
        &self,
        p: &mut Project,
        kind: EvidenceKind,
        note: impl Into<String>,
    ) -> Result<()> {
        self.journal(p, kind, note, None).await
    }

    async fn journal(
        &self,
        p: &mut Project,
        kind: EvidenceKind,
        note: impl Into<String>,
        review: Option<ReviewUpdate>,
    ) -> Result<()> {
        p.revision = p.revision.checked_add(1).ok_or(ApiError::Internal)?;
        p.updated_at = epoch_secs();
        let event = ProjectEvent {
            tree: Some(p.current.tree.clone()),
            request: p.pending.as_ref().map(|r| r.request.clone()),
            review,
            revision: p.revision,
            task_id: p.task.id.clone(),
            state: p.task.state,
            at: p.updated_at,
            kind,
            note: privacy::evidence_text(&note.into(), 4096),
        };
        self.storage
            .projects
            .save_project(p, &event)
            .await
            .map_err(map_storage_err)
    }

    // A form may request an empty chat or name this project's existing
    // temporary profile. URLs and exchange digests are restored only from
    // the durable project, never supplied by an external caller.
    fn browser_destination(
        mut input: Conversation,
        saved: Option<&Conversation>,
    ) -> Result<Conversation> {
        let Some(chat) = &input.signed_out else {
            return Ok(input);
        };
        if !input.account.is_empty() || !input.url.is_empty() || chat.previous.is_some() {
            return Err(invalid(
                "A temporary chat cannot use account details or a supplied conversation.",
            ));
        }
        if input.profile.is_empty() {
            input.profile = new_id("guest")?;
            return Ok(input);
        }
        saved
            .filter(|c| c.same_browser(&input))
            .cloned()
            .ok_or_else(|| {
                invalid("That temporary chat belongs to a different session. Start a fresh chat.")
            })
    }

    async fn create_project(&self, mut new: NewProject) -> Result<String> {
        if new.name.trim().is_empty()
            || new.name.len() > 100
            || new.name.chars().any(char::is_control)
            || privacy::sensitive(&new.name)
        {
            return Err(invalid(
                "Enter a project name of at most 100 bytes without credentials.",
            ));
        }
        let id = new_id("p")?;
        let now = epoch_secs();
        if new.brief.mode == Reasoning::Local {
            new.conversation = Conversation::default();
        } else {
            new.conversation = Self::browser_destination(new.conversation, None)?;
        }
        let task = engine::task(new_task_id()?, new.brief, &new.conversation, now)?;
        let grant = self.project_grant(new.grant.as_deref(), &task.id)?;
        let vault = self.vault(&id)?;
        let root = self.config.storage.artifact_dir.clone();
        let intake = vault.clone();
        let created = blocking(move || {
            let references = intake_references(&vault, new.references, now)?;
            let Some(g) = grant else {
                return Ok((
                    vault
                        .snapshot(&SourceTree::default(), now)
                        .map_err(file_error)?,
                    None,
                    None,
                    None,
                    None,
                    references,
                ));
            };
            let artifacts = root.canonicalize().map_err(|_| ApiError::Internal)?;
            let granted = g.canonical_host_root.as_path();
            if granted.starts_with(&artifacts) || artifacts.starts_with(granted) {
                return Err(invalid(
                    "Choose a project outside the app's private artifact storage.",
                ));
            }
            let (tree, manifest) = SourceTree::from_grant(&g).map_err(file_error)?;
            let git_index = SourceTree::git_index(&g);
            let mut snapshot = vault.snapshot(&tree, now).map_err(file_error)?;
            snapshot.worktree = git_index.as_ref().map(|index| tree.compare_index(index));
            Ok((
                snapshot,
                Some(files::manifest_identity(&manifest)),
                Some(files::grant_identity(&g).map_err(file_error)?),
                SourceTree::git_identity(&g),
                git_index,
                references,
            ))
        })
        .await;
        let (snapshot, host_manifest, grant_digest, git, git_index, references) = match created {
            Ok(v) => v,
            Err(e) => {
                let _ = intake.erase();
                return Err(e);
            }
        };
        let note = format!(
            "Project created. Inspected {} files and {} instructions or manifests. {} private references. Baseline SHA-256 {}",
            snapshot.files.len(),
            snapshot.inspect.len(),
            references.len(),
            snapshot.tree
        );
        let mut p = Project {
            personal: rusted_types::personal::Personal::default(),
            schema_version: CONTRACT_SCHEMA_VERSION,
            id: id.clone(),
            name: new.name.trim().into(),
            revision: 0,
            updated_at: now,
            grant: new.grant,
            grant_digest,
            host_manifest,
            git,
            git_index,
            conversation: new.conversation,
            references,
            host: snapshot.clone(),
            checkpoints: vec![snapshot.clone()],
            current: snapshot,
            history: vec![],
            task,
            changes: vec![],
            reports: vec![],
            turns: vec![],
            advice: vec![],
            private_session: false,
            pending: None,
            in_flight: None,
            uncertain: None,
            paused: false,
        };
        if let Err(error) = self.record(&mut p, EvidenceKind::Observation, note).await {
            if matches!(self.storage.projects.project(&id).await, Ok(None)) {
                let _ = intake.erase();
            }
            return Err(error);
        }
        Ok(id)
    }

    async fn finish_project_cleanup(&self, id: &str, vault: ProjectVault) -> Result<()> {
        blocking(move || vault.erase().map_err(file_error)).await?;
        self.storage
            .projects
            .finish_cleanup(id)
            .await
            .map_err(map_storage_err)
    }

    fn next_task(p: &mut Project, brief: Brief, destination: Conversation) -> Result<()> {
        if p.history.len() >= 128 {
            return Err(invalid(
                "Project objective limit reached. Export this project to retain its history.",
            ));
        }
        // Local work must neither forget a linked conversation nor retarget
        // the next online handoff through an inactive form field.
        // An internal action after a terminal task reuses its exact saved
        // destination, including the last observed guest exchange.
        let destination = if brief.mode == Reasoning::Local || destination == p.conversation {
            p.conversation.clone()
        } else {
            Self::browser_destination(destination, Some(&p.conversation))?
        };
        let next = engine::task(new_task_id()?, brief, &destination, epoch_secs())?;
        if !p.task.state.is_terminal() {
            p.task.state = p.task.state.transition_to(TaskState::Cancelled)?;
            p.task.note = "Superseded by an explicit follow-up.".into();
        }
        p.history.push(std::mem::replace(&mut p.task, next));
        p.conversation = destination;
        p.paused = false;
        Ok(())
    }

    fn request(&self, p: &mut Project, operation: Operation) -> Result<()> {
        if operation.needs_guest() && self.config.vm.network_egress_enabled {
            p.task.state = p.task.state.transition_to(TaskState::Blocked)?;
            p.task.note = EGRESS_PROFILE.into();
            return Ok(());
        }
        let grant = if matches!(operation, Operation::Delete) {
            None
        } else {
            self.current_grant(p)?
        };
        let mut ctx = self.build_policy_context(grant.as_ref());
        if matches!(operation, Operation::Delete) {
            ctx = ctx.grant(Capability::DestructiveAction);
        }
        if let Err(error) = engine::check_budget(p, &operation) {
            p.task.state = p.task.state.transition_to(TaskState::Blocked)?;
            p.task.note = error.to_string();
            return Ok(());
        }
        engine::request(p, &ctx, operation, epoch_secs())?;
        Ok(())
    }

    async fn request_browser(&self, p: &mut Project, action: ProjectAction) -> Result<()> {
        let mut prior = None;
        let mut selection = HandoffSelection::default();
        let (send, manual, retrieve, references) = match action {
            ProjectAction::Send {
                references,
                context,
            } => {
                selection = context;
                (true, false, None, references)
            }
            ProjectAction::Observe => {
                if let Some(claim) = &p.uncertain
                    && let Operation::Browser {
                        prompt: Some(hash),
                        destination,
                        ..
                    } = &claim.operation
                {
                    if !destination.same_browser(&p.conversation) {
                        return Err(conflict(
                            "Restore the original guest profile and account first.",
                        ));
                    }
                    prior = Some((rusted_tools::project::run_id(claim), hash.clone()));
                }
                (false, false, None, vec![])
            }
            ProjectAction::SignIn if p.conversation.signed_out.is_some() => {
                return Err(invalid(
                    "Choose a signed-in account in a new objective to sign in.",
                ));
            }
            ProjectAction::SignIn => (false, true, None, vec![]),
            ProjectAction::Retrieve { response, name } => {
                let seen = p.turns.iter().rev().find(|turn| {
                    turn.conversation == p.conversation.url
                        && turn.signed_out == p.conversation.signed_out.is_some()
                        && turn.account == p.conversation.account
                        && turn.profile == p.conversation.profile
                        && turn.response.as_ref() == Some(&response)
                        && turn.downloads.contains(&name)
                });
                if seen.is_none_or(|turn| turn.base != p.current.tree)
                    || p.turns.iter().any(|turn| {
                        turn.conversation == p.conversation.url
                            && turn.signed_out == p.conversation.signed_out.is_some()
                            && turn.account == p.conversation.account
                            && turn.profile == p.conversation.profile
                            && turn.response.as_ref() == Some(&response)
                            && turn
                                .artifacts
                                .iter()
                                .chain(&turn.rejected)
                                .any(|a| a.name == name)
                    })
                    || p.uncertain.is_some()
                    || !p.conversation.can_retrieve(&response)
                {
                    return Err(conflict(
                        "Inspect the exact conversation and current checkpoint first.",
                    ));
                }
                let vault = self.vault(&p.id)?;
                let destination = p.conversation.clone();
                let probe = (response.clone(), name.clone());
                let origin = blocking(move || {
                    vault
                        .download_origin(&destination, &probe.0, &probe.1)
                        .map_err(file_error)
                })
                .await?;
                if let Some(run) = origin {
                    prior = Some((run, response.clone()));
                } else if let Some(original) = p.turns.iter().find(|turn| {
                    turn.conversation == p.conversation.url
                        && turn.signed_out == p.conversation.signed_out.is_some()
                        && turn.account == p.conversation.account
                        && turn.profile == p.conversation.profile
                        && turn.response.as_ref() == Some(&response)
                        && turn.collecting.as_ref() == Some(&name)
                }) {
                    prior = Some((
                        files::digest(original.approval_id.as_bytes()),
                        response.clone(),
                    ));
                }
                (false, false, Some((response, name)), vec![])
            }
            _ => return Err(invalid("Invalid browser request.")),
        };
        if p.task.brief.mode != Reasoning::ChatGptWeb {
            return Err(invalid(
                "Enable ChatGPT web in a new objective to use the website.",
            ));
        }
        if send && p.uncertain.is_some() {
            return Err(conflict(
                "Inspect the conversation before considering a new submission.",
            ));
        }
        let replaces = selection.replaces.take();
        if let Some(id) = &replaces
            && p.pending.as_ref().is_none_or(|pending| {
                pending.request.approval_id != *id
                    || !matches!(
                        pending.operation,
                        Operation::Browser {
                            prompt: Some(_),
                            ..
                        }
                    )
            })
        {
            return Err(conflict("Refresh the message review before replacing it."));
        }
        let (prompt, refs) = if send {
            let (hash, refs) =
                handoff::prepare(p, self.vault(&p.id)?, references, selection).await?;
            (Some(hash), refs)
        } else {
            (None, vec![])
        };
        let max = p.task.brief.limits;
        let can_download = send || retrieve.is_some();
        let bytes = if can_download {
            p.remaining_download()
        } else {
            0
        };
        let wait_secs = max
            .browser_secs
            .min(max.runtime_secs.saturating_sub(p.task.spent.runtime_secs));
        if can_download && bytes == 0 || wait_secs == 0 {
            p.task.state = p.task.state.transition_to(TaskState::Blocked)?;
            p.task.note =
                "Browser budget exhausted. The checkpoint and handoff are available.".into();
            return Ok(());
        }
        let operation = Operation::Browser {
            destination: p.conversation.clone(),
            manual,
            retrieve,
            prior,
            prompt,
            references: refs,
            wait_secs,
            max_bytes: bytes,
        };
        if let Some(id) = replaces {
            if self.config.vm.network_egress_enabled {
                return Err(conflict(EGRESS_PROFILE));
            }
            let grant = self.current_grant(p)?;
            let ctx = self.build_policy_context(grant.as_ref());
            engine::revise_handoff(p, &ctx, operation, &id, epoch_secs())?;
            return Ok(());
        }
        self.request(p, operation)
    }

    async fn stage_candidate(&self, p: &mut Project, input: Candidate) -> Result<()> {
        if p.changes.len() >= 128 {
            return Err(invalid(
                "Change history limit reached. Export this project before continuing.",
            ));
        }
        let grant = self.current_grant(p)?;
        let vault = self.vault(&p.id)?;
        let state = p.clone();
        let change = blocking(move || match input {
            Candidate::Artifact(input) => vault
                .inspect(&state, input, grant.as_ref())
                .map_err(file_error),
            Candidate::Edit(edit) => vault
                .inspect_edit(&state, edit, grant.as_ref(), epoch_secs())
                .map_err(file_error),
            Candidate::Restore(tree) => vault
                .restore(&state, &tree, grant.as_ref(), epoch_secs())
                .map_err(file_error),
        })
        .await?;
        let git_check = (change.kind == ChangeKind::Patch && self.vm_ready.load(Ordering::Acquire))
            .then_some(p.task.brief.limits);
        let op = Operation::Apply {
            artifact: change.artifact.sha256.clone(),
            result: change.result.tree.clone(),
            git_check,
        };
        self.request(p, op)?;
        if p.pending.is_none() {
            return Ok(());
        }
        p.changes.push(change);
        Ok(())
    }
}

fn intake_references(
    vault: &ProjectVault,
    files: Vec<(String, Vec<u8>)>,
    at: u64,
) -> Result<Vec<ProjectFile>> {
    if files.len() > 8 || files.iter().map(|(_, b)| b.len()).sum::<usize>() > files::MAX_TREE_BYTES
    {
        return Err(invalid(
            "Attach up to eight references totalling at most 2 MiB.",
        ));
    }
    let mut references: Vec<ProjectFile> = vec![];
    for (name, data) in files {
        let file = vault.reference(name, &data, at).map_err(file_error)?;
        if references
            .iter()
            .any(|r| r.name.eq_ignore_ascii_case(&file.name) || r.sha256 == file.sha256)
        {
            return Err(invalid("Select files with unique names and contents."));
        }
        references.push(file);
    }
    Ok(references)
}

impl ProjectService for ComposedTaskService {
    fn vm_internet(
        self: Arc<Self>,
        action: VmInternetAction,
        revision: u64,
    ) -> ApiFuture<'static, Result<()>> {
        Box::pin(async move {
            // A closed tab must not interrupt a firewall transition halfway.
            tokio::spawn(self.change_vm_internet(action, revision))
                .await
                .map_err(|_| ApiError::Internal)?
        })
    }
    fn transcribe(&self, wav: Vec<u8>, language: String) -> ApiFuture<'_, Result<String>> {
        Box::pin(voice::transcribe(&self.config.speech, wav, language))
    }
    fn playback<'a>(&'a self, id: &'a str, revision: u64) -> ApiFuture<'a, Result<Vec<u8>>> {
        Box::pin(async move {
            let p = self.read_project(id).await?;
            if revision != p.revision {
                return Err(conflict("The project changed. Refresh before listening."));
            }
            let text =
                voice::summary(&p).ok_or_else(|| invalid("No verified result available."))?;
            voice::speak(&self.config.speech, text).await
        })
    }
    fn view<'a>(
        &'a self,
        id: Option<&'a str>,
        query: ProjectQuery,
    ) -> ApiFuture<'a, Result<ProjectView>> {
        Box::pin(self.project_view(id, query))
    }
    fn create(self: Arc<Self>, new: NewProject) -> ApiFuture<'static, Result<String>> {
        Box::pin(async move { self.create_project(new).await })
    }
    fn act(
        self: Arc<Self>,
        id: String,
        revision: u64,
        action: ProjectAction,
    ) -> ApiFuture<'static, Result<()>> {
        Box::pin(self.project_action(id, revision, action))
    }
    fn download<'a>(
        &'a self,
        id: &'a str,
        item: &'a str,
    ) -> ApiFuture<'a, Result<ProjectDownload>> {
        Box::pin(self.project_download(id, item))
    }
}
