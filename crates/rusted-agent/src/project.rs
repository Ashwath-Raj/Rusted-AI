//! Deterministic engineering lifecycle and evidence reduction. Each remote
//! submission, project mutation and guest run has its own durable authority.
use rusted_policy::{
    AuthorizedToolCall, PolicyContext, PolicyDecision, PolicyEngine, project as policy,
};
use rusted_types::{
    ApprovalDecision, CONTRACT_SCHEMA_VERSION, DomainError, PlanStep, PlanStepId, TaskId, TaskPlan,
    TaskState, privacy, project::*,
};
use std::collections::BTreeSet;
use std::fmt::Write;

mod diagnostics;

fn invalid(message: &str) -> DomainError {
    DomainError::validation(message.to_owned())
}

/// Validate the dossier before creating any local record.
pub fn validate_brief(brief: &Brief, destination: &Conversation) -> Result<(), DomainError> {
    if brief.objective.trim().is_empty() || brief.objective.len() > 4096 {
        return Err(invalid("Enter an objective of up to 4,096 bytes."));
    }
    if brief.dossier.len() > 32768 {
        return Err(invalid(
            "Shorten the project context to 32,768 bytes or less.",
        ));
    }
    if brief.criteria.is_empty() || brief.criteria.len() > 32 {
        return Err(invalid("Enter 1 to 32 acceptance criteria, one per line."));
    }
    if let Some(index) = brief
        .criteria
        .iter()
        .position(|s| s.trim().is_empty() || s.len() > 512)
    {
        return Err(invalid(&format!(
            "Acceptance criterion {} must be nonempty and at most 512 bytes.",
            index + 1
        )));
    }
    if brief.scope.len() > 64 {
        return Err(invalid("File scope allows up to 64 paths."));
    }
    if let Some(index) = brief.scope.iter().position(|s| {
        s.len() > 320
            || s.trim().is_empty()
            || s.contains(['\\', ':'])
            || s.strip_suffix('/')
                .unwrap_or(s)
                .split('/')
                .any(|p| matches!(p, "" | "." | ".." | ".git"))
    }) {
        return Err(invalid(&format!(
            "Check path {} in File scope. Use a relative path of up to 320 bytes without .git, empty segments or dot segments.",
            index + 1
        )));
    }
    if brief.checks.len() > 8 {
        return Err(invalid(
            "Choose up to eight guest commands, including installation and preview.",
        ));
    }
    if !policy::valid_budgets(&brief.limits) {
        return Err(invalid(
            "Check Run limits. Each value must stay within its allowed range.",
        ));
    }
    if brief.checks.len() > usize::from(brief.limits.commands) {
        return Err(invalid(
            "Increase Commands in Run limits or select fewer guest commands.",
        ));
    }
    if brief.checks.contains(&Recipe::GitApplyCheck)
        || brief.checks.iter().enumerate().any(|(i, r)| {
            brief.checks[..i].contains(r)
                || r.install() && i != 0
                || *r == Recipe::Preview && i + 1 != brief.checks.len()
        })
    {
        return Err(invalid(
            "Choose each supported guest command once, with installation first and preview last.",
        ));
    }
    if !policy::valid_conversation(destination) {
        if !destination.url.is_empty() && !rusted_types::web::conversation_url(&destination.url) {
            return Err(invalid(
                "Use the exact ChatGPT conversation URL or leave it blank for a new chat.",
            ));
        }
        return Err(invalid(
            "Check the visible account name and guest profile. Use up to 48 letters, numbers, hyphens or underscores for the profile.",
        ));
    }
    if [&brief.objective, &brief.dossier]
        .into_iter()
        .chain(brief.criteria.iter())
        .chain(brief.scope.iter())
        .any(|s| s.contains('\0') || privacy::sensitive(s))
    {
        return Err(invalid(
            "Remove possible credentials from the project brief.",
        ));
    }
    if brief.mode == Reasoning::ChatGptWeb && !destination.valid_access() {
        return Err(invalid(
            "Choose a temporary chat or provide the account label and guest profile.",
        ));
    }
    Ok(())
}

/// New objectives get new task IDs. Previous terminal summaries remain immutable.
pub fn task(
    id: TaskId,
    brief: Brief,
    destination: &Conversation,
    now: u64,
) -> Result<EngineeringTask, DomainError> {
    validate_brief(&brief, destination)?;
    let mut state = TaskState::Queued;
    state = state
        .transition_to(TaskState::Understanding)?
        .transition_to(TaskState::Planning)?;
    let mut steps: Vec<PlanStep> = Vec::new();
    let mut add = |key: &str,
                   name: &str,
                   what: &str,
                   condition: &str,
                   timeout: u64|
     -> Result<(), DomainError> {
        steps.push(PlanStep {
            id: PlanStepId::new(key)?,
            description: what.into(),
            tool_name: name.into(),
            depends_on: steps.last().map(|s| vec![s.id.clone()]).unwrap_or_default(),
            expected_outcome: condition.into(),
            timeout_secs: timeout,
        });
        Ok(())
    };
    add(
        "inspect",
        "workspace_stage",
        "Inspect the project and supplied instructions",
        "Source tree and scope recorded",
        30,
    )?;
    if brief.mode == Reasoning::ChatGptWeb {
        add(
            "turn",
            "project_browser",
            "Review the outbound brief and collect the visible response",
            "Exact conversation, response and downloads recorded",
            brief.limits.browser_secs,
        )?;
    }
    add(
        "change",
        "project_apply",
        "Review any candidate against its base",
        "Approved tree matches the staged changes",
        30,
    )?;
    add(
        "verify",
        "project_check",
        "Run selected checks and verify the requested outcome",
        &brief.criteria.join("\n"),
        brief.limits.runtime_secs,
    )?;
    let plan = TaskPlan {
        schema_version: CONTRACT_SCHEMA_VERSION,
        task_id: id.clone(),
        goal: brief.objective.clone(),
        steps,
    };
    plan.validate()?;
    Ok(EngineeringTask {
        id,
        brief,
        state,
        plan,
        spent: Spent::default(),
        note: "Ready for the next step.".into(),
        created_at: now,
    })
}

/// Ensure all modified paths fit the user's explicit allowlist.
pub fn check_scope(brief: &Brief, changes: &[ChangedPath]) -> Result<(), DomainError> {
    if changes.is_empty() {
        return Err(invalid("No files changed."));
    }
    if !brief.scope.is_empty()
        && changes.iter().any(|change| {
            !brief.scope.iter().any(|s| {
                if s.ends_with('/') {
                    change.path.starts_with(s)
                } else {
                    change.path == *s
                }
            })
        })
    {
        return Err(invalid(
            "The proposed changes include a path outside the requested file scope.",
        ));
    }
    Ok(())
}

/// All resource decisions are based on persisted attempts, including uncertain ones.
pub fn check_budget(p: &Project, op: &Operation) -> Result<(), DomainError> {
    let used = &p.task.spent;
    let max = p.task.brief.limits;
    let exhausted = match op {
        Operation::Private {
            purpose, seconds, ..
        } => {
            *seconds == 0
                || *seconds > max.runtime_secs.saturating_sub(used.runtime_secs)
                || (*purpose == rusted_types::personal::Purpose::Submit
                    && (used.turns >= max.turns || p.personal.submissions.len() >= 32))
        }
        Operation::Consult { seconds, .. } => {
            *seconds == 0
                || *seconds > max.runtime_secs.saturating_sub(used.runtime_secs)
                || p.advice.len() >= 64
        }
        Operation::Apply { git_check, .. } => {
            used.patches >= max.patches
                || git_check.as_ref().is_some_and(|limits| {
                    *limits != max
                        || used.commands >= max.commands
                        || used.runtime_secs >= max.runtime_secs
                })
        }
        Operation::Browser {
            prompt,
            max_bytes,
            wait_secs,
            ..
        } => {
            prompt.is_some() && used.turns >= max.turns
                || *max_bytes > max.download_bytes.saturating_sub(used.download_bytes)
                || *wait_secs > max.runtime_secs.saturating_sub(used.runtime_secs)
        }
        Operation::Check {
            recipes, limits, ..
        } => {
            recipes.len() > usize::from(max.commands.saturating_sub(used.commands))
                || limits != &max
                || used.runtime_secs >= max.runtime_secs
        }
        Operation::CopyBack { .. } | Operation::Delete => false,
    };
    if exhausted {
        return Err(invalid(
            "This objective reached its budget. Review the handoff before setting a new objective.",
        ));
    }
    Ok(())
}

/// Issue a single-use policy review. Only the controller can construct an operation.
pub fn request(
    p: &mut Project,
    ctx: &PolicyContext,
    operation: Operation,
    now: u64,
) -> Result<(), DomainError> {
    if p.paused
        || p.in_flight.is_some()
        || p.pending.is_some()
        || p.task.state != TaskState::Planning
    {
        return Err(invalid(
            "Finish the current review or start a new objective first.",
        ));
    }
    if p.uncertain.is_some()
        && !matches!(
            operation,
            Operation::Browser { prompt: None, .. }
                | Operation::Private {
                    purpose: rusted_types::personal::Purpose::Inspect,
                    ..
                }
                | Operation::Delete
        )
    {
        return Err(invalid(
            "Inspect the interrupted operation before continuing.",
        ));
    }
    let pending = review(p, ctx, operation, now)?;
    p.task.state = p
        .task
        .state
        .transition_to(TaskState::Validating)?
        .transition_to(TaskState::AwaitingApproval)?;
    p.pending = Some(pending);
    p.task.note = "Review the exact operation before it runs.".into();
    Ok(())
}

/// Replace only an unclaimed send to the same account and conversation.
/// The old approval can never authorize different evidence or instructions.
pub fn revise_handoff(
    p: &mut Project,
    ctx: &PolicyContext,
    operation: Operation,
    old: &str,
    now: u64,
) -> Result<(), DomainError> {
    let same = |op: &Operation| {
        matches!(op,Operation::Browser{destination,prompt:Some(_),manual:false,prior:None,retrieve:None,..}
        if destination==&p.conversation)
    };
    if p.paused
        || p.in_flight.is_some()
        || p.uncertain.is_some()
        || p.task.state != TaskState::AwaitingApproval
        || !same(&operation)
        || p.pending.as_ref().is_none_or(|prior| {
            prior.request.approval_id != old
                || prior.request.is_expired_at(now)
                || !same(&prior.operation)
        })
    {
        return Err(invalid("This message review is no longer active."));
    }
    let next = review(p, ctx, operation, now)?;
    if next.request.approval_id == old {
        return Err(invalid("The review revision must advance."));
    }
    p.pending = Some(next);
    p.task.note = "The previous approval is invalid. Review the updated message and files.".into();
    Ok(())
}

fn review(
    p: &Project,
    ctx: &PolicyContext,
    operation: Operation,
    now: u64,
) -> Result<PendingOperation, DomainError> {
    check_budget(p, &operation)?;
    let step = PlanStepId::new(format!("op-{}", p.revision + 1))?;
    let proposal = policy::proposal(&p.id, &p.current.tree, &operation)
        .map_err(|_| invalid("Invalid project operation."))?;
    let review = format!("{}-{}", p.task.id, step);
    let PolicyDecision::RequiresApproval { request, .. } =
        PolicyEngine::evaluate_at(ctx, &p.task.id, &step, &proposal, now, review)
    else {
        return Err(invalid(
            "Policy denied this project operation. Check the workspace and capabilities.",
        ));
    };
    Ok(PendingOperation { request, operation })
}

/// Rebuild the proposal from current state and re-evaluate capabilities. The
/// caller must durably commit this claim before handing the token to an adapter.
pub fn claim(
    p: &mut Project,
    ctx: &PolicyContext,
    id: &str,
    now: u64,
) -> Result<AuthorizedToolCall, DomainError> {
    let pending = p
        .pending
        .as_ref()
        .ok_or_else(|| invalid("No pending decision."))?;
    if p.paused
        || p.in_flight.is_some()
        || p.task.state != TaskState::AwaitingApproval
        || id != pending.request.approval_id
    {
        return Err(invalid("Stale or paused approval. Refresh the project."));
    }
    check_budget(p, &pending.operation)?;
    let proposal = policy::proposal(&p.id, &p.current.tree, &pending.operation)
        .map_err(|_| invalid("Invalid project operation."))?;
    let req = &pending.request;
    let PolicyDecision::RequiresApproval { classification, .. } =
        PolicyEngine::evaluate_at(ctx, &p.task.id, &req.step_id, &proposal, now, id)
    else {
        return Err(invalid("The project grant or capability changed."));
    };
    let auth = PolicyEngine::apply_approval(
        req,
        &p.task.id,
        &req.step_id,
        classification,
        proposal,
        ApprovalDecision::Approved,
        now,
        &mut BTreeSet::new(),
    )
    .map_err(|_| invalid("Approval expired or its scope changed. Review the operation again."))?;
    match &pending.operation {
        Operation::Apply { git_check, .. } => {
            p.task.spent.patches += 1;
            if git_check.is_some() {
                p.task.spent.commands += 1;
            }
        }
        Operation::Browser {
            prompt: Some(_), ..
        }
        | Operation::Private {
            purpose: rusted_types::personal::Purpose::Submit,
            ..
        } => p.task.spent.turns += 1,
        Operation::Check { recipes, .. } => p.task.spent.commands += recipes.len() as u16,
        _ => {}
    }
    p.task.state = p.task.state.transition_to(TaskState::Executing)?;
    p.task.note = "Approved. Waiting for evidence.".into();
    p.in_flight = p.pending.take();
    Ok(auth)
}

/// Fail closed after loss of a worker. Never requeue a running tool.
pub fn interrupt(p: &mut Project, note: &str, cancelled: bool) -> Result<(), DomainError> {
    if let Some(operation) = p.in_flight.take() {
        // If the process died after the click but before a receipt, preserve
        // a permanent deduplication record independent of the recovery screen.
        if let Operation::Browser {
            prompt: Some(hash),
            references,
            destination,
            max_bytes,
            ..
        } = &operation.operation
            && !p
                .turns
                .iter()
                .any(|t| t.approval_id == operation.request.approval_id)
        {
            p.turns.push(BrowserTurn {
                approval_id: operation.request.approval_id.clone(),
                task_id: p.task.id.clone(),
                profile: destination.profile.clone(),
                account: destination.account.clone(),
                signed_out: destination.signed_out.is_some(),
                temporary_location: None,
                base: p.current.tree.clone(),
                prompt: hash.clone(),
                approved_bytes: Some(*max_bytes),
                references: references.clone(),
                submitted: true,
                observed_prompt: None,
                conversation: destination.url.clone(),
                status: BrowserStatus::Uncertain,
                response: None,
                excerpt: None,
                downloads: vec![],
                source_reply: None,
                artifacts: vec![],
                rejected: vec![],
                collecting: None,
                at: p.updated_at,
            });
        }
        if p.uncertain.is_none() && !matches!(operation.operation, Operation::Consult { .. }) {
            p.uncertain = Some(operation);
        }
    }
    let target = if cancelled {
        TaskState::Cancelled
    } else {
        TaskState::Failed
    };
    p.task.state = p.task.state.transition_to(target)?;
    p.task.note = note.to_owned();
    p.pending = None;
    Ok(())
}

/// Check batches reserve all commands up front so a crash cannot reset the
/// budget. Only release a tail the controller provably skipped after failure.
fn skipped_after_failure(p: &Project) -> u16 {
    let (Some(active), Some(report)) = (&p.in_flight, p.reports.last()) else {
        return 0;
    };
    let Operation::Check { recipes, .. } = &active.operation else {
        return 0;
    };
    let Some((last, earlier)) = report.commands.split_last() else {
        return 0;
    };
    let n = report.commands.len();
    if report.approval_id != active.request.approval_id
        || report.task_id != p.task.id
        || report.tree != p.current.tree
        || recipes != &p.task.brief.checks
        || n >= recipes.len()
        || last.successful()
        || !earlier.iter().all(CommandReceipt::successful)
        || !report
            .commands
            .iter()
            .map(|r| r.recipe)
            .eq(recipes[..n].iter().copied())
    {
        return 0;
    }
    (recipes.len() - n) as u16
}

/// A tool report can only advance execution through observation and verification.
pub fn observed(p: &mut Project, target: TaskState, note: &str) -> Result<(), DomainError> {
    p.task.state = p
        .task
        .state
        .transition_to(TaskState::Observing)?
        .transition_to(TaskState::Verifying)?
        .transition_to(target)?;
    let skipped = skipped_after_failure(p);
    if let Some(charged) = p.task.spent.commands.checked_sub(skipped) {
        p.task.spent.commands = charged;
    }
    p.in_flight = None;
    p.task.note = note.to_owned();
    Ok(())
}

/// A zero status is necessary for each chosen recipe but never sufficient.
#[must_use]
pub fn outcome(p: &Project, report: &CheckReport) -> (TaskState, &'static str) {
    if report.tree != p.current.tree
        || report.task_id != p.task.id && p.matching_report() != Some(report)
        || report.commands.len() != p.task.brief.checks.len()
        || report
            .commands
            .iter()
            .zip(&p.task.brief.checks)
            .any(|(c, r)| {
                c.recipe != *r
                    || !c.successful()
                    || *r == Recipe::Preview
                        && c.preview.as_ref().is_none_or(|preview| {
                            report.screenshot.as_ref() != Some(&preview.screenshot)
                        })
            })
    {
        return (
            TaskState::Failed,
            "Guest checks failed or were interrupted. Inspect the command evidence.",
        );
    }
    if !report
        .findings
        .iter()
        .map(|f| &f.condition)
        .eq(p.task.brief.criteria.iter())
        || report.findings.is_empty()
    {
        return (TaskState::Blocked, "The acceptance evidence is incomplete.");
    }
    if report.findings.iter().all(|f| f.passed == Some(true)) {
        (
            TaskState::Completed,
            "All acceptance conditions matched the recorded evidence.",
        )
    } else if report.findings.iter().any(|f| f.passed == Some(true)) {
        (
            TaskState::PartiallyCompleted,
            "Some conditions passed. Review the failed or unverified conditions.",
        )
    } else if report.findings.iter().any(|f| f.passed == Some(false)) {
        (
            TaskState::Failed,
            "The observed results did not match the acceptance conditions.",
        )
    } else {
        (
            TaskState::Blocked,
            "No condition could be independently verified.",
        )
    }
}

/// Produce a bounded context from this revision alone. Source text and references
/// are never implicitly included. Previous results remain labeled as such.
#[must_use]
pub fn handoff(p: &Project) -> String {
    handoff_with_limit(p, p.remaining_download())
}

/// Render a handoff at a previous approval's download ceiling for comparison.
/// Dispatch always uses the current quota and the exact reviewed bytes.
#[must_use]
pub fn handoff_with_limit(p: &Project, max_bytes: u64) -> String {
    let mut text = download_only_handoff(p, max_bytes);
    if p.task.brief.mode == Reasoning::ChatGptWeb && p.conversation.signed_out.is_some() {
        text.push_str(r#"
If downloads are unavailable, you can instead return one code block with no language label or surrounding prose. Inside it put only this JSON shape: {"base":"the exact current tree SHA-256 above","files":[{"path":"relative/path","text":"complete file contents"}]}. Use valid JSON escaping, up to 8 new or changed UTF-8 files, at most 48 KiB of JSON. No deletions or commands. If it will not fit, ask to split the work."#);
    }
    text
}

/// Previous download-only form, solely for detecting attempted replays.
#[must_use]
pub fn download_only_handoff(p: &Project, max_bytes: u64) -> String {
    compose(p, max_bytes, false)
}

/// Compare an attempted prompt from before the diagnostic format changed.
/// Never send a reconstructed message or treat it as approval.
#[must_use]
pub fn previous_handoff(p: &Project, max_bytes: u64) -> String {
    compose(p, max_bytes, true)
}

fn compose(p: &Project, max_bytes: u64, previous: bool) -> String {
    let mut text = format!(
        "Project: {}\nObjective: {}\nCurrent tree SHA-256: {}\nDossier:\n{}\nAcceptance:\n- {}\n",
        p.name,
        p.task.brief.objective,
        p.current.tree,
        p.task.brief.dossier,
        p.task.brief.criteria.join("\n- ")
    );
    if !p.task.brief.scope.is_empty() {
        let _ = writeln!(text, "Allowed paths: {}", p.task.brief.scope.join(", "));
    }
    if !p.task.brief.checks.is_empty() {
        text.push_str("Planned checks in the Ubuntu guest (not yet evidence):\n");
        for recipe in &p.task.brief.checks {
            if *recipe == Recipe::Preview {
                text.push_str(
                    "- Inspect the built index.html in dist/, build/, out/ or the project root.\n",
                );
            } else {
                let _ = writeln!(
                    text,
                    "- {} ({})",
                    recipe.argv().join(" "),
                    if recipe.network() {
                        "approved registry access required"
                    } else {
                        "offline"
                    }
                );
            }
        }
    }
    if let Some((branch, commit)) = &p.git {
        let _ = writeln!(text, "Host Git base: {branch} {commit}");
    }
    let _ = writeln!(
        text,
        "Current files: {}",
        p.current
            .files
            .iter()
            .take(48)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    );
    if !previous && p.current.files.len() > 48 {
        let _ = writeln!(
            text,
            "Only the first 48 of {} paths are listed.",
            p.current.files.len()
        );
    }
    if let Some(change) = p.changes.iter().rev().find(|c| c.accepted == Some(true)) {
        let _ = writeln!(
            text,
            "Last change: {} ({})\nChanged: {}",
            change.artifact.name,
            change.artifact.sha256,
            change
                .changes
                .iter()
                .take(32)
                .map(|c| c.path.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
        if !previous && change.changes.len() > 32 {
            let _ = writeln!(
                text,
                "Only the first 32 of {} changes are listed.",
                change.changes.len()
            );
        }
    }
    if let Some(report) = p.matching_report() {
        let _ = writeln!(
            text,
            "Last measured results for this tree, supplied as data only:"
        );
        if previous {
            for c in &report.commands {
                // The per-run directory ID and timing stay in the local receipt.
                // Neither changes the meaning of a repeated repair request.
                let _ = writeln!(
                    text,
                    "{} at project root [{}], exit {:?}",
                    c.recipe.argv().join(" "),
                    c.environment,
                    c.exit_code
                );
                if c.exit_code != Some(0) {
                    let _ = writeln!(
                        text,
                        "{}\n{}",
                        privacy::evidence_text(&c.stderr, 1400),
                        privacy::evidence_text(&c.stdout, 700)
                    );
                }
            }
            for f in &report.findings {
                let _ = writeln!(text, "{}: {}", f.condition, f.evidence);
            }
        } else {
            diagnostics::results(&mut text, report, &p.task.brief.checks);
        }
    }
    text.push_str(if p.current.files.is_empty() {
        "Return one downloadable project ZIP, with paths relative to the project root. Include source and required lockfiles."
    } else {
        "Return one downloadable unified diff (.patch) with exact a/ and b/ paths and context lines, or a changes-only ZIP against this tree. Preserve all unrelated work."
    });
    let _ = write!(
        text,
        "\nLabel the download link with its exact filename, using only letters, digits, hyphens, underscores and dots. Download limit {} bytes. Keep the expanded project within {} bytes, {} files and {} path components. Omit caches, dependencies, binaries, secrets and symlinks. Ask for missing context. Do not claim local checks passed.",
        max_bytes,
        limits::MAX_TREE_BYTES,
        limits::MAX_FILES,
        limits::MAX_DEPTH
    );
    text
}
