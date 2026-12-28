//! A plain text handover can be read without opening the full private export.
use super::*;
use rusted_ui::format_project_time;
use std::fmt::Write;

fn worktree(result: &mut String, label: &str, snapshot: &Snapshot) {
    if let Some(status) = &snapshot.worktree {
        let _ = writeln!(result, "{label} relative to the intake Git index");
        for (kind, files) in [
            ("Modified", &status.modified),
            ("Outside index", &status.untracked),
            ("Missing", &status.missing),
        ] {
            let _ = writeln!(result, "  {kind}   {}", files.len());
            for file in files {
                let _ = writeln!(result, "    {file}");
            }
        }
    }
}

// Include status and immutable identities in the portable summary. Raw
// stdout, stderr and earlier prompts stay in the private evidence view.
fn receipt(result: &mut String, c: &CommandReceipt) {
    let code = c
        .exit_code
        .map_or_else(|| "unavailable".into(), |n| n.to_string());
    let _ = writeln!(
        result,
        "    Exit {code}   {} ms   {}   {}",
        c.duration_ms, c.directory, c.environment
    );
    if c.timed_out {
        result.push_str("    Timed out\n");
    }
    if c.truncated {
        result.push_str("    Output truncated\n");
    }
    if let Some(l) = &c.lock {
        let _ = writeln!(
            result,
            "    {}   before {}   after {}",
            l.name,
            l.before,
            l.after.as_deref().unwrap_or("unverified")
        );
        if !l.manifests.is_empty() {
            let _ = writeln!(result, "    Package manifests   SHA-256 {}", l.manifests);
        }
    }
    if let Some(cache) = &c.cache {
        let _ = writeln!(
            result,
            "    Guest cache {}   {} files   {} bytes   SHA-256 {}   origin {}",
            if c.recipe.cached() {
                "restored"
            } else {
                "captured"
            },
            cache.files,
            cache.bytes,
            cache.sha256,
            cache.run
        );
    }
    if let Some(v) = &c.preview {
        let _ = writeln!(
            result,
            "    Guest preview   {} at http://127.0.0.1:{}/ (temporary server stopped)",
            v.entry, v.port
        );
        let _ = writeln!(
            result,
            "    Screenshot {} × {}   SHA-256 {}",
            v.width, v.height, v.screenshot
        );
    }
}

fn prior_checks(result: &mut String, p: &Project, current: Option<&CheckReport>) {
    let mut heading = false;
    for (index, report) in p.reports.iter().enumerate() {
        if current.is_some_and(|r| std::ptr::eq(r, report)) || !p.report_matches_brief(report) {
            continue;
        }
        if !heading {
            result.push_str("\nOther runs for this brief\nEach result applies only to the checkpoint listed beside it.\n");
            heading = true;
        }
        let mut passed = 0;
        let mut failed = 0;
        for finding in &report.findings {
            match finding.passed {
                Some(true) => passed += 1,
                Some(false) => failed += 1,
                None => {}
            }
        }
        let unverified = p.task.brief.criteria.len().saturating_sub(passed + failed);
        let _ = writeln!(
            result,
            "  Run {}   {}   {}\n  Checkpoint   {}\n  Criteria   {passed} passed   {failed} failed   {unverified} unverified",
            index + 1,
            report.task_id,
            format_project_time(report.observed_at),
            report.tree
        );
        for c in &report.commands {
            let _ = writeln!(result, "  {}", c.recipe.argv().join(" "));
            receipt(result, c);
        }
        let missing = p
            .task
            .brief
            .checks
            .len()
            .saturating_sub(report.commands.len());
        if missing > 0 {
            let _ = writeln!(result, "  Commands without receipts   {missing}");
        }
    }
}

pub(super) fn summary(p: &Project, vault: &ProjectVault) -> Result<String> {
    let current = vault.source(&p.current).map_err(file_error)?;
    let base = p.checkpoints.first().ok_or(ApiError::Internal)?;
    let baseline = vault.source(base).map_err(file_error)?;
    let changes = baseline.changes(&current);
    let mut result = format!(
        "RUSTED AI   ·   {}\nRevision {}   ·   {}\n\nObjective\n{}\n\n",
        p.name, p.revision, p.task.id, p.task.brief.objective
    );
    let report = p.matching_report();
    if let Some(r) = report {
        let (state, details) = engine::outcome(p, r);
        let _ = writeln!(
            result,
            "Checkpoint verification   {state:?}\n{details}\nEvidence from {}   {}",
            r.task_id,
            format_project_time(r.observed_at)
        );
    } else {
        result.push_str("Checkpoint verification   Unverified\nNo check run matches these files and instructions.\n");
    }
    let _ = writeln!(
        result,
        "Current operation   {:?}\n{}\n\nAcceptance",
        p.task.state, p.task.note
    );
    for condition in &p.task.brief.criteria {
        let found = report.and_then(|r| r.findings.iter().find(|f| &f.condition == condition));
        let verdict = match found.and_then(|f| f.passed) {
            Some(true) => "PASS",
            Some(false) => "FAIL",
            None => "UNVERIFIED",
        };
        let _ = writeln!(result, "[{verdict}] {condition}");
        if let Some(f) = found {
            let _ = writeln!(result, "  {}", f.evidence);
        }
    }
    result.push_str("\nExecution in the guest\n");
    if p.task.brief.checks.is_empty() {
        result.push_str("No guest commands selected.\n");
    }
    for (i, recipe) in p.task.brief.checks.iter().enumerate() {
        let _ = writeln!(result, "  {}", recipe.argv().join(" "));
        let Some(c) = report
            .and_then(|r| r.commands.get(i))
            .filter(|c| &c.recipe == recipe)
        else {
            result.push_str("    Not run on this checkpoint\n");
            continue;
        };
        receipt(&mut result, c);
    }
    prior_checks(&mut result, p, report);
    let _ = writeln!(
        result,
        "\nFiles\nBaseline   {}\nCurrent    {}\nZIP        {}",
        base.tree, p.current.tree, p.current.archive
    );
    if let Some((branch, commit)) = &p.git {
        let _ = writeln!(result, "Git at intake   {branch}   {commit}");
    } else {
        result.push_str(
            "No confirmed Git identity. File changes are measured against the intake checkpoint.\n",
        );
    }
    let _ = writeln!(
        result,
        "{} changes since intake   ·   {} files now",
        changes.len(),
        p.current.files.len()
    );
    for change in changes {
        let status = match (change.before, change.after) {
            (None, _) => "added",
            (_, None) => "removed",
            _ => "modified",
        };
        let _ = writeln!(result, "  {status}   {}", change.path);
    }
    let _ = writeln!(
        result,
        "Project in the local Control Room   /projects/{}",
        p.id
    );
    if let Some(grant) = &p.grant {
        let _ = writeln!(result, "Workspace grant   {grant}");
        if p.git_index.is_some() {
            result.push_str("Raw file comparison only. Outside-index files may be ignored or untracked. Filters, file permissions and staged differences from HEAD were not assessed.\n");
            worktree(&mut result, "At intake", base);
            if p.current.tree != base.tree {
                worktree(&mut result, "Current checkpoint", &p.current);
            }
        } else {
            result
                .push_str("Git index unavailable. The baseline comparison uses source contents.\n");
        }
        let _ = writeln!(
            result,
            "Last recorded host snapshot   {}. Recheck the host before transfer.",
            p.host.tree
        );
    } else {
        result.push_str("Private checkpoint. No host workspace linked.\n");
    }
    result.push_str("\nArtifacts\n");
    for turn in &p.turns {
        let _ = writeln!(
            result,
            "  Website observation   {:?}   {}   {}",
            turn.status,
            format_project_time(turn.at),
            turn.conversation
        );
        for file in turn.artifacts.iter().chain(turn.rejected.iter()) {
            let label = if turn.rejected.contains(file) {
                "rejected"
            } else if turn.source_reply.is_some() {
                "local ZIP from reply text"
            } else {
                "downloaded"
            };
            let _ = writeln!(
                result,
                "    {label}   {}   {} bytes   {}",
                file.name, file.size, file.sha256
            );
        }
    }
    for change in &p.changes {
        let status = match change.accepted {
            None => "pending",
            Some(true) => "applied",
            Some(false) => "declined",
        };
        let _ = writeln!(
            result,
            "  {status}   {}   {}\n    Diff   {}",
            change.artifact.name, change.artifact.sha256, change.diff
        );
        if let Some(check) = &change.git_check {
            let _ = writeln!(
                result,
                "    Guest dry run   {}",
                check.recipe.argv().join(" ")
            );
            receipt(&mut result, check);
        } else if change.kind == ChangeKind::Patch {
            result.push_str("    No guest Git dry run recorded.\n");
        }
    }
    if p.turns.is_empty() && p.changes.is_empty() {
        result.push_str("  None recorded\n");
    }
    result.push_str("\nReproduce the checks\n");
    if p.task.brief.checks.is_empty() {
        result.push_str("Select this checkpoint in Projects and choose Review checks. These conditions only inspect the source files. No guest commands were requested.\n");
    } else {
        result.push_str("Use this checkpoint in Projects. Inspect the source instructions and scripts, then choose Review checks. Run the listed steps in order in the isolated guest. Registry steps need separate network access.\n");
        if p.task.brief.checks.contains(&Recipe::Preview) {
            result.push_str("Choose Preview web page to serve the built HTML on a new guest loopback port. The earlier address is for the record only.\n");
        }
    }
    result.push_str("\nNext steps\n");
    if p.uncertain.is_some() {
        result.push_str(
            "Inspect the interrupted action before continuing. Do not repeat the action.\n",
        );
    }
    if p.in_flight.is_some() {
        result.push_str("Wait for the current operation to finish and export a fresh report.\n");
    }
    if p.pending.is_some() {
        result.push_str("Resolve the open approval in the Control Room.\n");
    }
    if p.task.brief.mode == Reasoning::ChatGptWeb {
        result.push_str("Further website assistance requires guest internet approval and a user-authenticated ChatGPT session.\n");
    }
    if report.is_none_or(|r| engine::outcome(p, r).0 != TaskState::Completed) {
        result.push_str(
            "Review any failed or unverified conditions and run checks on the final checkpoint.\n",
        );
    }
    result.push_str("Review the diff before transfer. This report grants no permission to publish, deploy or send data.\n");
    Ok(result)
}
