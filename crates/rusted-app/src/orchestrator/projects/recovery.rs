use super::*;

// Attempts, turns and command counts were already committed with the claim.
// Bound the missing clock interval by the approved deadline. A browser may
// have received bytes even when its receipt never reached the controller.
fn account_interruption(p: &mut Project, op: &Operation, now: u64) {
    let limits = &p.task.brief.limits;
    let spent = &mut p.task.spent;
    let cap = match op {
        Operation::Browser {
            wait_secs,
            max_bytes,
            prompt,
            retrieve,
            ..
        } => {
            if prompt.is_some() || retrieve.is_some() {
                spent.download_bytes = spent
                    .download_bytes
                    .saturating_add(*max_bytes)
                    .min(limits.download_bytes);
            }
            *wait_secs
        }
        Operation::Private { seconds, .. } | Operation::Consult { seconds, .. } => *seconds,
        Operation::Check { .. }
        | Operation::Apply {
            git_check: Some(_), ..
        } => limits.runtime_secs,
        _ => return,
    };
    let elapsed = now
        .checked_sub(p.updated_at)
        .map_or(cap, |d| d.saturating_add(1).min(cap));
    spent.runtime_secs = spent
        .runtime_secs
        .saturating_add(elapsed)
        .min(limits.runtime_secs);
}

// Recovery observes an interrupted claim. It cannot mint an approval or start
// the next command. A running process without a final receipt stays uncertain.
impl ComposedTaskService {
    pub(in crate::orchestrator) async fn recover_projects(&self) -> Result<()> {
        for id in self
            .storage
            .projects
            .cleanup_queue()
            .await
            .map_err(map_storage_err)?
        {
            let Ok(vault) = self.vault(&id) else {
                warn!("Could not access a deleted project's private files.");
                continue;
            };
            if self.finish_project_cleanup(&id, vault).await.is_err() {
                warn!("Private file cleanup remains pending for a deleted project.");
            }
        }
        let ids = self
            .storage
            .projects
            .recovery_ids()
            .await
            .map_err(map_storage_err)?;
        for id in ids {
            let mut p = self.read_project(&id).await?;
            if p.private_session {
                self.private_guest.store(true, Ordering::Release);
            }
            if p.task.state.is_terminal() {
                continue;
            }
            if let Some(review) = &p.pending {
                let expired = review.request.is_expired_at(epoch_secs());
                let valid = if expired {
                    false
                } else {
                    let mut shadow = p.clone();
                    shadow.paused = false;
                    let ctx = if matches!(review.operation, Operation::Delete) {
                        Some(
                            self.build_policy_context(None)
                                .grant(Capability::DestructiveAction),
                        )
                    } else {
                        self.current_grant(&p)
                            .ok()
                            .map(|g| self.build_policy_context(g.as_ref()))
                    };
                    ctx.is_some_and(|ctx| {
                        engine::claim(&mut shadow, &ctx, &review.request.approval_id, epoch_secs())
                            .is_ok()
                    })
                };
                if valid {
                    continue;
                }
                p.task.state = p.task.state.transition_to(if expired {
                    TaskState::TimedOut
                } else {
                    TaskState::Blocked
                })?;
                let id = review.request.approval_id.clone();
                let decision = if expired {
                    ReviewUpdate::Expired(id)
                } else {
                    ReviewUpdate::Blocked(id)
                };
                p.pending = None;
                if let Some(c) = p.changes.last_mut().filter(|c| c.accepted.is_none()) {
                    c.accepted = Some(false);
                }
                let note = "Review expired or scope is no longer valid. Nothing was dispatched.";
                p.task.note = note.into();
                self.journal(&mut p, EvidenceKind::Approval, note, Some(decision))
                    .await?;
                continue;
            }
            let Some(claim) = p.in_flight.clone() else {
                continue;
            };
            account_interruption(&mut p, &claim.operation, epoch_secs());
            let note=match &claim.operation {
                Operation::Consult{..}=>{
                    p.in_flight=None;
                    "Local inference was interrupted. The project was unchanged.".into()
                }
                Operation::Apply{..}=>{
                    // The checkpoint pointer, accepted flag and receipt share
                    // a single SQLite transaction. Staging never mutates it.
                    if self.vault(&p.id).and_then(|v|v.source(&p.current).map_err(file_error)).is_ok()
                        && p.changes.last().is_some_and(|c|c.accepted.is_none() && c.base==p.current.tree) {
                        if let Some(c)=p.changes.last_mut(){c.accepted=Some(false);}
                        p.in_flight=None;
                        format!("Rechecked original tree {}. Interrupted candidate was never committed.",p.current.tree)
                    } else {"An interrupted checkpoint needs manual inspection.".into()}
                }
                Operation::Check{recipes,limits,..}=>{
                    let status=self.inspect_commands(&mut p,&claim,recipes,limits.output_bytes).await;
                    format!("Interrupted check. {status} No command was repeated.")
                }
                Operation::CopyBack{..}=>{
                    let inspection=self.current_grant(&p).ok().flatten().and_then(|g|SourceTree::from_grant(&g).ok());
                    match inspection {
                        Some((tree,manifest)) if p.host_manifest.as_deref()==Some(&files::manifest_identity(&manifest)) && p.host.tree==tree.identity()=>{
                            p.in_flight=None;
                            "Checked the host. The original manifest is unchanged. Nothing was replayed.".into()
                        }
                        Some((tree,manifest)) if self.vault(&p.id).is_ok_and(|v|v.source(&p.host).and_then(|base|base.overlay(v.source(&p.current)?,false)).is_ok_and(|expected|expected==tree))=>{
                            let v=self.vault(&p.id)?;
                            p.host=v.snapshot(&tree,epoch_secs()).map_err(file_error)?;
                            p.host.worktree=p.git_index.as_ref().map(|index|tree.compare_index(index));
                            p.host_manifest=Some(files::manifest_identity(&manifest));
                            p.in_flight=None;
                            "Verified the reviewed additions and replacements on the host after restart. No operation was repeated.".into()
                        }
                        _=>"Interrupted transfer. Inspect the host files and backup before continuing.".into()
                    }
                }
                Operation::Private{..}=>{
                    self.private_guest.store(true,Ordering::Release);
                    p.personal.observed=Some(rusted_types::personal::Observation::Uncertain);
                    "The private browser operation was interrupted. Inspect the original window. No submission will be replayed.".into()
                }
                Operation::Browser{..}=>{
                    self.private_guest.store(true,Ordering::Release);
                    "The browser may have sent the prompt or downloaded a file. Inspect the visible conversation and downloads before continuing.".into()
                }
                Operation::Delete=>"Removal was interrupted. Review the remaining private data before requesting deletion again.".into()
            };
            engine::interrupt(&mut p, &note, false)?;
            self.journal(
                &mut p,
                EvidenceKind::Observation,
                note,
                Some(ReviewUpdate::Interrupted(claim.request.approval_id)),
            )
            .await?;
        }
        Ok(())
    }

    pub(super) async fn inspect_commands(
        &self,
        p: &mut Project,
        claim: &PendingOperation,
        recipes: &[Recipe],
        limit: usize,
    ) -> String {
        if recipes.is_empty() {
            p.in_flight = None;
            return "Local inspection did not produce a verified report.".into();
        }
        if !self.vm_ready.load(Ordering::Acquire) {
            return "Guest is unavailable for inspection.".into();
        }
        let run = rusted_tools::project::run_id(claim);
        let mut commands = Vec::new();
        let mut known = true;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        for (index, recipe) in recipes.iter().enumerate() {
            let req = GuestProcess {
                run: run.clone(),
                index: index as u8,
                action: ProcessAction::Inspect,
            };
            let read = self
                .guest_client
                .project_process(req, Duration::from_secs(3));
            match tokio::time::timeout_at(deadline, read).await {
                Ok(Ok(ProcessState::Finished { mut receipt }))
                    if receipt.recipe == *recipe
                        && receipt.lock.is_none()
                        && (*recipe == Recipe::Preview && receipt.exit_code == Some(0))
                            == receipt.preview.is_some()
                        && receipt.directory == format!("engineering/{run}/source")
                        && receipt.stderr.len() + receipt.stdout.len() <= limit
                        && receipt.environment.len() <= 128 =>
                {
                    receipt.stderr = privacy::evidence_text(&receipt.stderr, limit);
                    receipt.stdout = privacy::evidence_text(&receipt.stdout, limit);
                    receipt.environment = privacy::evidence_text(&receipt.environment, 128);
                    receipt.lock = None;
                    if let Some(preview) = &mut receipt.preview
                        && (*recipe != Recipe::Preview
                            || rusted_tools::project::validate_preview(preview, limit).is_err())
                    {
                        known = false;
                        break;
                    }
                    commands.push(receipt);
                }
                Ok(Ok(ProcessState::Absent)) => break,
                _ => {
                    known = false;
                    break;
                }
            }
        }
        let count = commands.len();
        if count > 0 {
            let report = CheckReport {
                approval_id: claim.request.approval_id.clone(),
                tree: p.current.tree.clone(),
                task_id: p.task.id.clone(),
                commands,
                findings: vec![],
                screenshot: None,
                observed_at: epoch_secs(),
            };
            if let Some(previous) = p
                .reports
                .iter_mut()
                .find(|r| r.approval_id == report.approval_id)
            {
                if !report.commands.starts_with(&previous.commands) || !previous.findings.is_empty()
                {
                    return "The guest receipts differ from the stored evidence. Inspect the guest.".into();
                }
                *previous = report;
            } else {
                p.reports.push(report);
            }
        }
        if known && count == recipes.len() {
            p.in_flight = None;
            if p.uncertain.as_ref() == Some(claim) {
                p.uncertain = None;
                p.paused = false;
            }
            format!(
                "Recovered {count} command {}. Acceptance was not independently observed.",
                if count == 1 { "receipt" } else { "receipts" }
            )
        } else {
            format!(
                "Found {count} of {} command receipts. The other outcomes are uncertain.",
                recipes.len()
            )
        }
    }
}
