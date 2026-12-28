use super::*;
use rusted_tools::project as adapter;

fn reject_candidate(p: &mut Project) {
    if let Some(c) = p.changes.last_mut().filter(|c| c.accepted.is_none()) {
        c.accepted = Some(false);
    }
}

fn end(p: &mut Project, state: TaskState, note: &str) -> Result<()> {
    p.task.state = p.task.state.transition_to(state)?;
    p.task.note = note.into();
    reject_candidate(p);
    p.pending = None;
    p.paused = false;
    Ok(())
}

// The preceding action has already produced evidence. Failure to prepare a
// *different* review (e.g. a duplicate repair prompt) must not roll it back.
fn finish_followup(p: &mut Project, prepared: Result<()>, mut receipt: String) -> Result<String> {
    if let Err(error) = prepared {
        let reason = match error {
            ApiError::InvalidRequest { message } | ApiError::Conflict { message } => {
                privacy::evidence_text(&message, 512)
            }
            _ => "Refresh the project and check the current scope.".into(),
        };
        let note = format!("Result saved. Could not prepare the next review. {reason}");
        end(p, TaskState::Blocked, &note)?;
    }
    if p.task.state == TaskState::Blocked {
        receipt.push(' ');
        receipt.push_str(&p.task.note);
    }
    Ok(receipt)
}

impl ComposedTaskService {
    async fn request_checks(&self, p: &mut Project) -> Result<()> {
        let mut cache = None;
        if p.task.brief.checks.iter().any(|r| r.install()) {
            let snapshot = p.current.clone();
            let vault = self.vault(&p.id)?;
            let recipes = p.task.brief.checks.clone();
            let preflight = blocking(move || {
                let tree = vault.source(&snapshot).map_err(file_error)?;
                Ok(adapter::dependencies::preflight(&tree, &recipes))
            })
            .await?;
            match preflight.and_then(|lock| {
                adapter::dependencies::select_cache(&p.reports, &p.task.brief.checks, lock.as_ref())
            }) {
                Ok(matched) => cache = matched,
                Err(message) => {
                    p.task.note = message.to_owned();
                    p.task.state = p.task.state.transition_to(TaskState::Blocked)?;
                    return Ok(());
                }
            }
        }
        self.request(
            p,
            Operation::Check {
                recipes: p.task.brief.checks.clone(),
                limits: p.task.brief.limits,
                cache,
            },
        )
    }

    pub(super) async fn project_action(
        self: Arc<Self>,
        id: String,
        revision: u64,
        action: ProjectAction,
    ) -> Result<()> {
        let _guard = self.project_gate.lock().await;
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(conflict("The application is shutting down."));
        }
        let mut p = self.read_project(&id).await?;
        if revision != p.revision {
            return Err(conflict(
                "This view is out of date. Refresh the project before continuing.",
            ));
        }
        if p.in_flight.is_some() {
            if matches!(action, ProjectAction::Pause | ProjectAction::Cancel) {
                let jobs = self.project_jobs.lock().map_err(|_| ApiError::Internal)?;
                if let Some(job) = jobs.get(&id).filter(|j| !j.handle.is_finished()) {
                    job.takeover
                        .store(matches!(action, ProjectAction::Pause), Ordering::Release);
                    job.cancel.cancel();
                    return Ok(());
                }
            }
            return Err(conflict(
                "An operation is already running. Wait for its receipt before starting another.",
            ));
        }
        if matches!(action, ProjectAction::ReleaseBrowser) {
            if !p.private_session {
                return Err(conflict("This project has no private guest session."));
            }
            p.private_session = false;
            self.record(
                &mut p,
                EvidenceKind::Claim,
                "Operator confirmed private guest windows are closed.",
            )
            .await?;
            self.private_guest.store(false, Ordering::Release);
            return Ok(());
        }
        if let Some(r) = p
            .pending
            .as_ref()
            .filter(|r| r.request.is_expired_at(epoch_secs()))
        {
            let expired = ReviewUpdate::Expired(r.request.approval_id.clone());
            end(
                &mut p,
                TaskState::TimedOut,
                "This review expired. The operation was not dispatched.",
            )?;
            return self
                .journal(
                    &mut p,
                    EvidenceKind::Approval,
                    "Expired review invalidated.",
                    Some(expired),
                )
                .await;
        }
        let restore_browser = matches!(action, ProjectAction::SignIn | ProjectAction::Observe)
            && p.uncertain.as_ref().is_some_and(|prior| {
                matches!(&prior.operation, Operation::Browser { destination, .. }
                    if p.conversation.same_browser(destination)
                        && (destination.url.is_empty() || destination.url == p.conversation.url))
            });
        let inspecting = personal::inspecting(&p, &action)
            || matches!(action, ProjectAction::InspectCheck)
            || restore_browser;
        if p.paused
            && !inspecting
            && !matches!(
                action,
                ProjectAction::Resume
                    | ProjectAction::Cancel
                    | ProjectAction::Reconcile { .. }
                    | ProjectAction::Delete
            )
        {
            return Err(conflict("Resume from operator control before continuing."));
        }
        let replacing =
            matches!(&action,ProjectAction::Send{context,..} if context.replaces.is_some());
        if p.pending.is_some()
            && !replacing
            && !matches!(
                action,
                ProjectAction::Approve { .. }
                    | ProjectAction::Reject { .. }
                    | ProjectAction::Cancel
                    | ProjectAction::Pause
                    | ProjectAction::Resume
            )
        {
            return Err(conflict(
                "Resolve the pending operation before changing its scope.",
            ));
        }
        if p.uncertain.is_some()
            && !inspecting
            && !matches!(
                action,
                ProjectAction::Reconcile { .. }
                    | ProjectAction::Delete
                    | ProjectAction::Cancel
                    | ProjectAction::Reject { .. }
                    | ProjectAction::Approve { .. }
                    | ProjectAction::Resume
            )
        {
            return Err(conflict(
                "Inspect the interrupted action and record the observation first.",
            ));
        }
        if matches!(action, ProjectAction::Observe)
            && p.uncertain
                .as_ref()
                .is_some_and(|item| !matches!(item.operation, Operation::Browser { .. }))
        {
            return Err(conflict(
                "Reconcile the original interrupted operation first.",
            ));
        }
        if p.task.state.is_terminal()
            && !matches!(
                action,
                ProjectAction::Continue { .. }
                    | ProjectAction::Reconcile { .. }
                    | ProjectAction::InspectCheck
                    | ProjectAction::ReleaseModel
                    | ProjectAction::Resume
            )
        {
            if matches!(
                action,
                ProjectAction::Cancel
                    | ProjectAction::Pause
                    | ProjectAction::Approve { .. }
                    | ProjectAction::Reject { .. }
            ) {
                return Err(conflict("This objective has already ended."));
            }
            let brief = p.task.brief.clone();
            let destination = p.conversation.clone();
            // A transfer, retry or inspection needs a new execution ID, not
            // a fresh allowance. Only an explicit objective resets budgets.
            let spent = p.task.spent.clone();
            Self::next_task(&mut p, brief, destination)?;
            p.task.spent = spent;
        }
        let mut kind = EvidenceKind::State;
        let mut update = None;
        let note = match action {
            ProjectAction::Private { request } => self.manage_private(&mut p, request).await?,
            ProjectAction::Consult(request) => {
                self.request_local(&mut p, request)?;
                "Prepared a local Gemma consultation. No guest action or external access."
                    .to_owned()
            }
            ProjectAction::Continue {
                brief,
                conversation,
            } => {
                Self::next_task(&mut p, brief, conversation)?;
                "New objective on the current checkpoint.".to_owned()
            }
            ProjectAction::Reference { name, bytes } => {
                if p.references.len() >= 32
                    || p.references.iter().any(|r| {
                        r.name.eq_ignore_ascii_case(&name) || r.sha256 == files::digest(&bytes)
                    })
                {
                    return Err(invalid(
                        "Use a unique file and name, up to 32 references per project.",
                    ));
                }
                let vault = self.vault(&id)?;
                let file = blocking(move || {
                    vault
                        .reference(name, &bytes, epoch_secs())
                        .map_err(file_error)
                })
                .await?;
                let note = format!(
                    "Local reference {} · {} bytes · SHA-256 {}",
                    file.name, file.size, file.sha256
                );
                p.references.push(file);
                kind = EvidenceKind::Observation;
                note
            }
            ProjectAction::EditText(edit) => {
                self.stage_candidate(&mut p, Candidate::Edit(edit)).await?;
                kind = EvidenceKind::Observation;
                candidate_note(&p)
            }
            ProjectAction::Import {
                name,
                bytes,
                base,
                replace,
                path,
            } => {
                self.stage_candidate(
                    &mut p,
                    Candidate::Artifact(Incoming {
                        name,
                        data: bytes,
                        base,
                        replace,
                        path,
                        source: "Local upload".into(),
                        at: epoch_secs(),
                    }),
                )
                .await?;
                kind = EvidenceKind::Observation;
                candidate_note(&p)
            }
            ProjectAction::Restore { tree } => {
                self.stage_candidate(&mut p, Candidate::Restore(tree))
                    .await?;
                kind = EvidenceKind::Observation;
                candidate_note(&p)
            }
            ProjectAction::Check => {
                self.request_checks(&mut p).await?;
                "Requested verification of the current checkpoint.".to_owned()
            }
            ProjectAction::InspectCheck => {
                let claim = p
                    .uncertain
                    .clone()
                    .ok_or_else(|| conflict("No interrupted command is awaiting inspection."))?;
                let Operation::Check {
                    recipes, limits, ..
                } = &claim.operation
                else {
                    return Err(conflict(
                        "The interrupted operation was not a project check.",
                    ));
                };
                if claim.request.task_id != p.task.id
                    || recipes != &p.task.brief.checks
                    || claim.request.arguments.get("tree").and_then(|v| v.as_str())
                        != Some(p.current.tree.as_str())
                {
                    return Err(conflict("The original check scope changed."));
                }
                let note = self
                    .inspect_commands(&mut p, &claim, recipes, limits.output_bytes)
                    .await;
                update = Some(ReviewUpdate::Inspected(claim.request.approval_id));
                kind = EvidenceKind::Observation;
                p.task.note = note.clone();
                note
            }
            ProjectAction::Send { .. } => {
                let prior = p.pending.as_ref().map(|c| c.request.approval_id.clone());
                self.request_browser(&mut p, action).await?;
                if let Some(old) = prior {
                    kind = EvidenceKind::Approval;
                    update = Some(ReviewUpdate::Superseded(old));
                    "Replaced the previous website message review.".into()
                } else {
                    "Prepared the exact prompt, destination and selected attachments for review."
                        .to_owned()
                }
            }
            ProjectAction::Observe => {
                self.request_browser(&mut p, action).await?;
                "Requested a fresh conversation observation without sending.".to_owned()
            }
            ProjectAction::SignIn => {
                self.request_browser(&mut p, action).await?;
                "Requested a private guest sign-in window with temporary network access.".into()
            }
            ProjectAction::ReleaseModel => {
                if !self.try_release_model(Duration::ZERO).await {
                    return Err(conflict(
                        "Gemma is busy or already unloaded. Refresh Handoff to check its status.",
                    ));
                }
                kind = EvidenceKind::Observation;
                "Released the local Gemma model and projector. The next request will reload them."
                    .into()
            }
            ProjectAction::ReleaseBrowser => return Err(conflict("No active private session.")),
            ProjectAction::Retrieve { .. } => {
                self.request_browser(&mut p, action).await?;
                "Review the exact reply and file before download.".into()
            }
            ProjectAction::StageDownload { artifact } => {
                self.stage_browser_file(&mut p, &artifact).await?;
                kind = EvidenceKind::Observation;
                candidate_note(&p)
            }
            ProjectAction::CopyBack => {
                let grant = self.current_grant(&p)?.ok_or_else(|| {
                    invalid("Select a writable workspace when creating this project.")
                })?;
                let vault = self.vault(&id)?;
                let state = p.clone();
                let op = blocking(move || vault.transfer_scope(&state, &grant).map_err(file_error))
                    .await?;
                self.request(&mut p, op)?;
                "Prepared the cumulative host changes. Removals remain local.".to_owned()
            }
            ProjectAction::Delete => {
                if p.private_session {
                    return Err(conflict(
                        "Close private guest windows and release the browser before deleting this project.",
                    ));
                }
                p.paused = false;
                self.request(&mut p, Operation::Delete)?;
                "Requested deletion of this project's records and private files.".to_owned()
            }
            ProjectAction::Approve { approval_id } => {
                return self.clone().approve_project(p, approval_id, _guard).await;
            }
            ProjectAction::Reject { approval_id } => {
                if p.pending
                    .as_ref()
                    .is_none_or(|d| d.request.approval_id != approval_id)
                {
                    return Err(conflict("Review is no longer pending."));
                }
                end(
                    &mut p,
                    TaskState::Cancelled,
                    "Operator rejected this operation. Checkpoint unchanged.",
                )?;
                kind = EvidenceKind::Approval;
                update = Some(ReviewUpdate::Rejected(approval_id));
                p.task.note.clone()
            }
            ProjectAction::Pause => {
                p.paused = true;
                p.task.note =
                    "Operator control is active. Recheck the current state before continuing."
                        .into();
                "Automation paused.".to_owned()
            }
            ProjectAction::Resume => {
                if !p.paused || p.uncertain.is_some() {
                    return Err(conflict(
                        "Inspect the interrupted operation before resuming.",
                    ));
                }
                self.current_grant(&p)?;
                let vault = self.vault(&p.id)?;
                let snapshot = p.current.clone();
                blocking(move || vault.source(&snapshot).map(drop).map_err(file_error)).await?;
                p.paused = false;
                p.task.note = "Checkpoint rechecked. Any new action needs a fresh review.".into();
                kind = EvidenceKind::Observation;
                p.task.note.clone()
            }
            ProjectAction::Cancel => {
                if let Some(r) = &p.pending {
                    kind = EvidenceKind::Approval;
                    update = Some(ReviewUpdate::Cancelled(r.request.approval_id.clone()));
                }
                end(&mut p, TaskState::Cancelled, "Cancelled before dispatch.")?;
                p.task.note.clone()
            }
            ProjectAction::Reconcile { observation } => {
                if p.uncertain.as_ref().is_some_and(|c| {
                    matches!(
                        c.operation,
                        Operation::Private {
                            purpose: rusted_types::personal::Purpose::Submit,
                            ..
                        }
                    )
                }) {
                    return Err(invalid(
                        "Use Check visible page in Private before recording an operator observation.",
                    ));
                }
                if p.uncertain.is_none()
                    || observation.trim().is_empty()
                    || observation.len() > 1000
                    || privacy::sensitive(&observation)
                {
                    return Err(invalid(
                        "Describe what you observed after the interruption without including credentials.",
                    ));
                }
                p.uncertain = None;
                p.paused = false;
                kind = EvidenceKind::Claim;
                format!(
                    "Operator inspection, unverified. No action was replayed. {}",
                    observation.trim()
                )
            }
        };
        self.journal(&mut p, kind, note, update).await
    }

    async fn approve_project(
        self: Arc<Self>,
        mut p: Project,
        id: String,
        guard: tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<()> {
        let review = p
            .pending
            .as_ref()
            .filter(|r| r.request.approval_id == id)
            .ok_or_else(|| conflict("This approval is stale."))?;
        let op = review.operation.clone();
        let expires_at = review.request.expires_at_epoch_secs;
        let grant = if matches!(op, Operation::Delete) {
            None
        } else {
            self.current_grant(&p)?
        };
        let mut ctx = self.build_policy_context(grant.as_ref());
        if matches!(op, Operation::Delete) {
            ctx = ctx.grant(Capability::DestructiveAction);
        }
        let guest = op.needs_guest();
        if guest && self.config.vm.network_egress_enabled {
            end(&mut p, TaskState::Blocked, EGRESS_PROFILE)?;
            return self
                .journal(
                    &mut p,
                    EvidenceKind::Observation,
                    EGRESS_PROFILE,
                    Some(ReviewUpdate::Blocked(id)),
                )
                .await;
        }
        let local = matches!(op, Operation::Consult { .. });
        let browser = matches!(op, Operation::Browser { .. } | Operation::Private { .. });
        let session = if guest {
            self.manual_internet.owner_for(browser)?
        } else {
            None
        };
        let isolated = matches!(&op, Operation::Apply { .. })
            || matches!(&op,Operation::Check{recipes,..}
            if recipes.iter().all(|r|!r.network() && *r!=Recipe::Preview));
        if guest
            && !isolated
            && self.private_guest.load(Ordering::Acquire)
            && (!browser || !p.private_session)
        {
            return Err(conflict(
                "Private browsing is active. Close the guest browser and release it in the owning project first.",
            ));
        }
        if guest && !self.vm_ready.load(Ordering::Acquire) {
            end(
                &mut p,
                TaskState::Blocked,
                "The guest is offline. Your checkpoint and handoff are available. Start the guest and request a new review.",
            )?;
            return self
                .journal(
                    &mut p,
                    EvidenceKind::Observation,
                    "Guest offline. Nothing was dispatched.",
                    Some(ReviewUpdate::Blocked(id)),
                )
                .await;
        }
        let permit = if guest || local {
            Some(self.try_reserve_all().ok_or_else(|| {
                conflict("Another task is using the guest or model. Wait for it to finish.")
            })?)
        } else {
            None
        };
        let vault = self.vault(&p.id)?;
        let auth = engine::claim(&mut p, &ctx, &id, epoch_secs())?;
        adapter::authorize(&p, &auth).map_err(invalid)?;
        if guest {
            // Check the authenticated helper after policy validation but
            // before any transfer, external reservation, or network grant.
            // A V1 helper cannot acknowledge the project-specific probe.
            let timeout = Duration::from_secs(6);
            let requires_lease = auth
                .classification()
                .capabilities
                .contains(&rusted_types::Capability::GuestNetworkEgress);
            let account = tokio::time::timeout(
                timeout,
                self.guest_client
                    .check_project_account(timeout, requires_lease),
            )
            .await;
            let block = if epoch_secs() >= expires_at {
                Some(
                    "Review expired while checking the guest. No files were staged or sent. Request a new review.",
                )
            } else if matches!(
                account,
                Ok(Err(rusted_vm::VmError::ProjectEgressUnavailable))
            ) {
                Some(
                    "Timed guest access could not be verified. Stop the guest, install the matching host firewall helper and restart before requesting another review. No project data was sent.",
                )
            } else if !matches!(account, Ok(Ok(()))) {
                Some(
                    "Could not verify the offline guest and its account. Check the firewall, SSH connection and current guest helper. Use an account without administrator access. No project data was sent.",
                )
            } else {
                None
            };
            if let Some(reason) = block {
                // Discard the provisional spend and claim. Record one blocked
                // review against the originally persisted, unexecuted task.
                let mut saved = self.read_project(&p.id).await?;
                if saved.revision != p.revision {
                    return Err(conflict("The project changed. Refresh the review."));
                }
                end(&mut saved, TaskState::Blocked, reason)?;
                return self
                    .journal(
                        &mut saved,
                        EvidenceKind::Observation,
                        reason,
                        Some(ReviewUpdate::Blocked(id)),
                    )
                    .await;
            }
        }
        if matches!(op, Operation::Private { .. }) {
            adapter::personal::reserve(&mut p, epoch_secs()).map_err(invalid)?;
        }
        if browser {
            p.private_session = true;
            if matches!(
                op,
                Operation::Browser { manual: true, .. }
                    | Operation::Private {
                        purpose: rusted_types::personal::Purpose::Visit,
                        ..
                    }
            ) {
                p.task.note="Use the guest display to sign in yourself. Screenshots and browser automation are paused. End this step when finished.".into();
            }
        }
        let message = format!("Approved once · {}", rusted_policy::project::tool_name(&op));
        self.journal(
            &mut p,
            EvidenceKind::Approval,
            message,
            Some(ReviewUpdate::Approved(id.clone())),
        )
        .await?;
        if browser {
            self.private_guest.store(true, Ordering::Release);
            // Drain any manual or scheduled capture before opening a page.
            drop(self.qmp_capture_lock.lock().await);
        }
        // The journal is committed before the first side effect. A disconnect
        // on the HTTP side must not drop a half-finished broker operation.
        let project_id = p.id.clone();
        let service = self.clone();
        let cancel = CancellationToken::new();
        let takeover = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let worker_takeover = takeover.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let handle = tokio::spawn(async move {
            let _permit = permit;
            let dispatch_start = Instant::now();
            let key = p.id.clone();
            let result = service
                .run_project(
                    &mut p,
                    vault,
                    auth,
                    &worker_cancel,
                    &worker_takeover,
                    session.as_deref(),
                )
                .await;
            let result = match result {
                Ok(()) => Ok(()),
                Err(error) => {
                    if let Ok(mut saved) = service.read_project(&key).await
                        && let Some(claim) = saved
                            .in_flight
                            .clone()
                            .filter(|c| c.request.approval_id == id)
                    {
                        let mut message=match &error {
                            ApiError::InvalidRequest{message}|ApiError::Conflict{message}=>privacy::evidence_text(message,1200),
                            _=>"Receipt unavailable. Check the project and guest before continuing.".into()
                        };
                        charge_time(&mut saved, dispatch_start);
                        if let Operation::Check {
                            recipes, limits, ..
                        } = &claim.operation
                        {
                            let detail = service
                                .inspect_commands(&mut saved, &claim, recipes, limits.output_bytes)
                                .await;
                            message = format!("{message} {detail}");
                        }
                        if engine::interrupt(&mut saved, &message, worker_cancel.is_cancelled())
                            .is_ok()
                        {
                            saved.paused = worker_takeover.load(Ordering::Acquire);
                            if service
                                .journal(
                                    &mut saved,
                                    EvidenceKind::Observation,
                                    message,
                                    Some(ReviewUpdate::Interrupted(id)),
                                )
                                .await
                                .is_err()
                            {
                                warn!(
                                    "Unable to save project interruption. Startup reconciliation required."
                                );
                            }
                        }
                    }
                    Err(error)
                }
            };
            let _ = tx.send(result);
        });
        {
            let mut jobs = self.project_jobs.lock().map_err(|_| ApiError::Internal)?;
            jobs.retain(|_, job| !job.handle.is_finished());
            jobs.insert(
                project_id,
                Job {
                    cancel,
                    takeover,
                    handle,
                },
            );
        }
        // Once the claim and worker are visible, let other requests (including
        // cancellation) proceed while local callers wait for their receipt.
        drop(guard);
        if guest || local {
            Ok(())
        } else {
            rx.await.map_err(|_| ApiError::Internal)?
        }
    }

    async fn run_project(
        &self,
        p: &mut Project,
        vault: ProjectVault,
        auth: AuthorizedToolCall,
        cancel: &CancellationToken,
        takeover: &AtomicBool,
        session_owner: Option<&str>,
    ) -> Result<()> {
        let claim = adapter::authorize(p, &auth).map_err(invalid)?;
        let update = Some(ReviewUpdate::Recorded(claim.request.approval_id.clone()));
        let op = claim.operation.clone();
        let kind = match op {
            Operation::Consult { .. } => EvidenceKind::Claim,
            Operation::Check { ref recipes, .. } if !recipes.is_empty() => EvidenceKind::Execution,
            _ => EvidenceKind::Observation,
        };
        let start = Instant::now();
        let note = match op {
            Operation::Private { .. } => {
                self.run_private(p, vault, auth, cancel, start, session_owner)
                    .await?
            }
            Operation::Consult {
                request,
                screenshot,
                seconds,
            } => {
                self.run_local(p, vault, request, screenshot, seconds, cancel)
                    .await?
            }
            Operation::Delete => {
                self.storage
                    .projects
                    .delete_project(&p.id, p.revision)
                    .await
                    .map_err(map_storage_err)?;
                return self.finish_project_cleanup(&p.id,vault).await.map_err(|_|conflict(
                    "Records removed. Private file cleanup is pending and will resume on startup."));
            }
            Operation::Apply { git_check, .. } => {
                if git_check.is_some() {
                    let result = adapter::check_patch(
                        self.guest_client.as_ref(),
                        p,
                        vault.clone(),
                        &auth,
                        cancel,
                    )
                    .await;
                    charge_time(p, start);
                    let passed = result
                        .as_ref()
                        .is_ok_and(|c| c.exit_code == Some(0) && !c.timed_out);
                    let note = result
                        .as_ref()
                        .err()
                        .copied()
                        .unwrap_or("Git rejected this patch. The checkpoint was preserved.");
                    if let Some(change) = p.changes.last_mut() {
                        change.git_check = result.ok();
                    }
                    if !passed || cancel.is_cancelled() {
                        reject_candidate(p);
                        let (state, note) = if cancel.is_cancelled() {
                            (TaskState::Cancelled, "Cancelled before applying the patch.")
                        } else {
                            (TaskState::Blocked, note)
                        };
                        engine::observed(p, state, note)?;
                        p.paused = takeover.load(Ordering::Acquire);
                        return self.journal(p, EvidenceKind::Execution, note, update).await;
                    }
                }
                let mut state = p.clone();
                let applied = blocking(move || {
                    vault.accept(&mut state, auth).map_err(file_error)?;
                    Ok(state)
                })
                .await?;
                if cancel.is_cancelled() {
                    reject_candidate(p);
                    let note =
                        "Cancelled before committing the checkpoint. No source file changed.";
                    engine::observed(p, TaskState::Cancelled, note)?;
                    p.paused = takeover.load(Ordering::Acquire);
                    return self
                        .journal(p, EvidenceKind::Observation, note, update)
                        .await;
                }
                *p = applied;
                engine::observed(
                    p,
                    TaskState::Planning,
                    "Checkpoint applied. Review verification next.",
                )?;
                let note = format!(
                    "Verified checkpoint {}. Previous state preserved.",
                    p.current.tree
                );
                let prepared = self.request_checks(p).await;
                finish_followup(p, prepared, note)?
            }
            Operation::CopyBack { .. } => {
                let grant = self
                    .current_grant(p)?
                    .ok_or_else(|| conflict("The workspace is unavailable."))?;
                let mut state = p.clone();
                let broker = self.workspace_broker.clone();
                *p = blocking(move || {
                    vault
                        .copy_back(&mut state, &grant, &broker, auth, epoch_secs())
                        .map_err(file_error)?;
                    Ok(state)
                })
                .await?;
                let (state, note) = if p
                    .matching_report()
                    .is_some_and(|r| engine::outcome(p, r).0 == TaskState::Completed)
                {
                    (
                        TaskState::Completed,
                        "Project checks passed and the approved files were verified on the host.",
                    )
                } else {
                    (
                        TaskState::PartiallyCompleted,
                        "Approved files were verified on the host. Project verification remains incomplete.",
                    )
                };
                engine::observed(p, state, note)?;
                format!("Verified the new host baseline {}.", p.host.tree)
            }
            Operation::Check { .. } => {
                let report = adapter::run_checks(self.guest_client.clone(), p, vault, auth, cancel)
                    .await
                    .map_err(invalid)?;
                let (state, note) = engine::outcome(p, &report);
                let retry = p.task.brief.mode == Reasoning::ChatGptWeb
                    && (state == TaskState::Failed
                        || report.findings.iter().any(|r| r.passed == Some(false)));
                p.reports.push(report);
                charge_time(p, start);
                if retry && !cancel.is_cancelled() {
                    engine::observed(p, TaskState::Planning, note)?;
                    let prepared = self
                        .request_browser(
                            p,
                            ProjectAction::Send {
                                context: Default::default(),
                                references: vec![],
                            },
                        )
                        .await;
                    finish_followup(p, prepared, note.to_owned())?
                } else {
                    engine::observed(p, state, note)?;
                    note.to_owned()
                }
            }
            Operation::Browser { .. } => {
                self.browser_operation(p, vault, auth, cancel, start, session_owner)
                    .await?
            }
        };
        if takeover.load(Ordering::Acquire) && !p.task.state.is_terminal() {
            p.paused = true;
        }
        self.journal(p, kind, note, update).await
    }

    pub(in crate::orchestrator) async fn stop_projects(&self, timeout: Duration) -> Result<()> {
        let _guard = self.project_gate.lock().await;
        let jobs = std::mem::take(&mut *self.project_jobs.lock().map_err(|_| ApiError::Internal)?);
        for job in jobs.values() {
            job.cancel.cancel();
        }
        let deadline = tokio::time::Instant::now() + timeout;
        for (_, mut job) in jobs {
            if tokio::time::timeout_at(deadline, &mut job.handle)
                .await
                .is_err()
            {
                job.handle.abort();
                let _ = job.handle.await;
                warn!("Project close timed out. A durable claim remains for recovery.");
            }
        }
        Ok(())
    }
}

pub(super) fn candidate_note(p: &Project) -> String {
    match p.changes.last().filter(|c| c.accepted.is_none()) {
        Some(c) => format!(
            "Inspected {} · {} bytes · SHA-256 {} · base {} · {} changed paths.",
            c.artifact.name,
            c.artifact.size,
            c.artifact.sha256,
            c.base,
            c.changes.len()
        ),
        None => p.task.note.clone(),
    }
}

pub(super) fn charge_time(p: &mut Project, start: Instant) {
    p.task.spent.runtime_secs = p
        .task
        .spent
        .runtime_secs
        .saturating_add(rounded_seconds(start.elapsed()));
}

fn rounded_seconds(elapsed: Duration) -> u64 {
    elapsed
        .as_secs()
        .saturating_add(u64::from(elapsed.subsec_nanos() != 0))
        .max(1)
}
