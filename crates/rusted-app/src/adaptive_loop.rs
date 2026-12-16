//! Persistent hierarchical task decomposition, no-progress detection,
//! adaptive replanning, and human-readable Control Room narration.

use rusted_storage::redact_secrets;
use rusted_types::{
    AgentConversationMessage, ConversationRole, NoProgressSignal, PlanRevisionRecord, SubtaskId,
    SubtaskRecord, SubtaskStatus, TaskId,
};
use serde::Deserialize;
use std::collections::BTreeMap;

/// Maximum consecutive adaptation cycles with zero forward progress before marking `Blocked`.
pub const MAX_NO_PROGRESS_ADAPTATIONS: u32 = 4;

/// Tracks repeated actions, unchanged screenshots, and failure loops to force strategy adaptation.
#[derive(Debug, Default)]
pub struct NoProgressDetector {
    last_action_sig: Option<String>,
    last_obs_hash: Option<String>,
    last_url: Option<String>,
    same_action_streak: u32,
    same_url_streak: u32,
    failure_streak: u32,
    total_adaptations: u32,
}

impl NoProgressDetector {
    /// Creates a fresh detector for a task execution run.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Evaluates one completed/failed step and returns a [`NoProgressSignal`] if stuck.
    pub fn observe_step(
        &mut self,
        action_sig: &str,
        url_or_target: Option<&str>,
        obs_hash: Option<&str>,
        succeeded: bool,
        active_subtask: Option<&SubtaskId>,
    ) -> Option<NoProgressSignal> {
        if succeeded {
            self.failure_streak = 0;
        } else {
            self.failure_streak = self.failure_streak.saturating_add(1);
        }

        let same_action = self.last_action_sig.as_deref() == Some(action_sig);
        let same_screen = obs_hash.is_some() && self.last_obs_hash.as_deref() == obs_hash;
        if same_action && (same_screen || !succeeded) {
            self.same_action_streak = self.same_action_streak.saturating_add(1);
        } else {
            self.same_action_streak = 1;
            self.last_action_sig = Some(action_sig.to_string());
        }
        if let Some(h) = obs_hash {
            self.last_obs_hash = Some(h.to_string());
        }

        if let Some(url) = url_or_target {
            if self.last_url.as_deref() == Some(url) && same_screen {
                self.same_url_streak = self.same_url_streak.saturating_add(1);
            } else {
                self.same_url_streak = 1;
                self.last_url = Some(url.to_string());
            }
        }

        if self.failure_streak >= 3 {
            self.total_adaptations = self.total_adaptations.saturating_add(1);
            return Some(NoProgressSignal {
                pattern: format!(
                    "{} consecutive action/tool failures (last: {})",
                    self.failure_streak, action_sig
                ),
                repeated_count: self.failure_streak,
                stagnant_subtask_id: active_subtask.cloned(),
                suggested_adaptation: "Diagnose the visual failure on screen, use `plan_manage` (`replan`) to add a recovery subtask, and try an alternative route instead of repeating the failing call.".to_string(),
            });
        }

        if self.same_action_streak >= 3 {
            self.total_adaptations = self.total_adaptations.saturating_add(1);
            return Some(NoProgressSignal {
                pattern: format!(
                    "repeated action '{}' {} times with unchanged screen state",
                    action_sig, self.same_action_streak
                ),
                repeated_count: self.same_action_streak,
                stagnant_subtask_id: active_subtask.cloned(),
                suggested_adaptation: "The previous interaction did not change the UI. Inspect the latest screenshot carefully, pick a different target coordinate/hotkey, scroll, or revise the plan.".to_string(),
            });
        }

        if self.same_url_streak >= 3 {
            self.total_adaptations = self.total_adaptations.saturating_add(1);
            return Some(NoProgressSignal {
                pattern: format!(
                    "stuck on same URL/state '{}' for {} steps without visual progress",
                    self.last_url.as_deref().unwrap_or("unknown"),
                    self.same_url_streak
                ),
                repeated_count: self.same_url_streak,
                stagnant_subtask_id: active_subtask.cloned(),
                suggested_adaptation: "Navigate back, dismiss overlays/banners, refine the search wording, or open a different result.".to_string(),
            });
        }

        None
    }

    /// Resets the adaptation exhaustion counter when forward progress is verified.
    pub fn record_verified_progress(&mut self) {
        self.failure_streak = 0;
        self.same_action_streak = 0;
        self.total_adaptations = 0;
    }

    /// Returns `true` when meaningful recovery strategies have been exhausted.
    #[must_use]
    pub const fn is_exhausted(&self) -> bool {
        self.total_adaptations >= MAX_NO_PROGRESS_ADAPTATIONS
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSubtaskSpec {
    #[serde(alias = "subtask_id")]
    id: String,
    title: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default = "default_priority")]
    priority: u8,
    #[serde(default)]
    dependencies: Vec<String>,
    #[serde(default = "default_criteria")]
    completion_criteria: String,
    #[serde(default)]
    hypothesis: Option<String>,
}

const fn default_priority() -> u8 {
    2
}

fn default_criteria() -> String {
    "Verified via observed guest state".to_string()
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum PlanManageCommand {
    CreateSubtasks {
        #[serde(default)]
        reason: Option<String>,
        subtasks: Vec<RawSubtaskSpec>,
    },
    UpdateSubtask {
        subtask_id: String,
        status: SubtaskStatus,
        #[serde(default)]
        observation: Option<String>,
        #[serde(default)]
        hypothesis: Option<String>,
        #[serde(default)]
        evidence_ref: Option<String>,
        #[serde(default)]
        failure_reason: Option<String>,
    },
    Replan {
        reason: String,
        adaptation_note: String,
        #[serde(default)]
        skip_subtasks: Vec<String>,
        #[serde(default)]
        add_subtasks: Vec<RawSubtaskSpec>,
    },
    ReorderSubtasks {
        #[serde(default)]
        reason: Option<String>,
        ordered_ids: Vec<String>,
    },
    SplitSubtask {
        subtask_id: String,
        #[serde(default)]
        reason: Option<String>,
        children: Vec<RawSubtaskSpec>,
    },
}

/// Authoritative in-task state for hierarchical subtasks, revisions, and grounded notes.
#[derive(Debug, Default)]
pub struct HierarchicalPlanState {
    /// Current ordered child subtasks.
    pub subtasks: Vec<SubtaskRecord>,
    /// Revision history.
    pub revisions: Vec<PlanRevisionRecord>,
    /// Current revision counter.
    pub revision: u32,
    /// Human-readable observations collected across steps.
    pub observations: Vec<String>,
    /// Human-readable attempts collected across steps.
    pub attempts: Vec<String>,
    /// Active subtask identifier.
    pub active_subtask_id: Option<SubtaskId>,
    /// Explicit parent-task completion criteria.
    pub completion_criteria: String,
}

impl HierarchicalPlanState {
    /// Initializes a parent task with an initial decomposition if none exists yet.
    pub fn ensure_initialized(&mut self, task_id: &TaskId, objective: &str, now: u64) {
        if self.completion_criteria.trim().is_empty() {
            self.completion_criteria = format!(
                "Verify every requirement of: {}",
                redact_secrets(objective).trim()
            );
        }
        if !self.subtasks.is_empty() {
            return;
        }
        self.revision = 1;
        let Ok(s1) = SubtaskId::new("sub-understand") else {
            return;
        };
        let Ok(s2) = SubtaskId::new("sub-execute") else {
            return;
        };
        let Ok(s3) = SubtaskId::new("sub-verify") else {
            return;
        };
        self.subtasks = vec![
            SubtaskRecord {
                subtask_id: s1.clone(),
                parent_task_id: task_id.clone(),
                title: "Understand objective & context".to_string(),
                description: format!("Break down requirements for: {objective}"),
                status: SubtaskStatus::Completed,
                priority: 1,
                dependencies: Vec::new(),
                attempts: 1,
                latest_observation: Some("Objective accepted by orchestrator".to_string()),
                current_hypothesis: None,
                completion_criteria: "Requirements parsed into actionable subtasks".to_string(),
                evidence_refs: Vec::new(),
                created_at_epoch_secs: now,
                started_at_epoch_secs: Some(now),
                completed_at_epoch_secs: Some(now),
                failure_reason: None,
                revision: 1,
            },
            SubtaskRecord {
                subtask_id: s2.clone(),
                parent_task_id: task_id.clone(),
                title: "Observe & execute guest interactions".to_string(),
                description:
                    "Perform visually grounded interactions inside the isolated Ubuntu guest"
                        .to_string(),
                status: SubtaskStatus::Ready,
                priority: 2,
                dependencies: vec![s1],
                attempts: 0,
                latest_observation: None,
                current_hypothesis: None,
                completion_criteria:
                    "Required guest actions completed with screenshot verification".to_string(),
                evidence_refs: Vec::new(),
                created_at_epoch_secs: now,
                started_at_epoch_secs: None,
                completed_at_epoch_secs: None,
                failure_reason: None,
                revision: 1,
            },
            SubtaskRecord {
                subtask_id: s3,
                parent_task_id: task_id.clone(),
                title: "Verify criteria & summarize evidence".to_string(),
                description: "Confirm all objective constraints before completing".to_string(),
                status: SubtaskStatus::Pending,
                priority: 3,
                dependencies: vec![s2.clone()],
                attempts: 0,
                latest_observation: None,
                current_hypothesis: None,
                completion_criteria: self.completion_criteria.clone(),
                evidence_refs: Vec::new(),
                created_at_epoch_secs: now,
                started_at_epoch_secs: None,
                completed_at_epoch_secs: None,
                failure_reason: None,
                revision: 1,
            },
        ];
        self.active_subtask_id = Some(s2);
    }

    /// Processes a model-proposed `plan_manage` tool invocation cleanly in Rust.
    pub fn apply_plan_manage(
        &mut self,
        task_id: &TaskId,
        arguments: &BTreeMap<String, serde_json::Value>,
        now: u64,
    ) -> Result<(String, Option<PlanRevisionRecord>, Vec<SubtaskRecord>), String> {
        let map: serde_json::Map<String, serde_json::Value> = arguments
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let cmd: PlanManageCommand = serde_json::from_value(serde_json::Value::Object(map))
            .map_err(|err| format!("invalid plan_manage arguments: {err}"))?;

        match cmd {
            PlanManageCommand::CreateSubtasks { reason, subtasks } => {
                if subtasks.is_empty() || subtasks.len() > 24 {
                    return Err("create_subtasks requires 1..=24 subtasks".to_string());
                }
                self.revision = self.revision.saturating_add(1);
                let mut added_ids = Vec::new();
                let mut created = Vec::new();
                for spec in subtasks {
                    let sub = build_subtask(task_id, spec, self.revision, now)?;
                    added_ids.push(sub.subtask_id.clone());
                    created.push(sub);
                }
                // Supersede generic placeholder subtasks if replacing initial scaffold.
                for existing in &mut self.subtasks {
                    if matches!(existing.subtask_id.as_str(), "sub-execute" | "sub-verify")
                        && !existing.status.is_terminal()
                    {
                        existing.status = SubtaskStatus::Skipped;
                        existing.completed_at_epoch_secs = Some(now);
                    }
                }
                self.subtasks.extend(created.clone());
                self.refresh_ready_subtasks();
                let mut rev = PlanRevisionRecord::new(
                    task_id.clone(),
                    self.revision,
                    reason.unwrap_or_else(|| "Task decomposition".to_string()),
                    format!("Decomposed task into {} subtasks", added_ids.len()),
                    now,
                );
                rev.added_subtasks = added_ids;
                self.revisions.push(rev.clone());
                Ok((
                    format!("Created {} hierarchical subtasks", created.len()),
                    Some(rev),
                    self.subtasks.clone(),
                ))
            }
            PlanManageCommand::UpdateSubtask {
                subtask_id,
                status,
                observation,
                hypothesis,
                evidence_ref,
                failure_reason,
            } => {
                let target_id = SubtaskId::new(&subtask_id).map_err(|e| e.to_string())?;
                let sub = self
                    .subtasks
                    .iter_mut()
                    .find(|s| s.subtask_id == target_id)
                    .ok_or_else(|| format!("unknown subtask_id '{subtask_id}'"))?;
                sub.status = status;
                sub.revision = self.revision.max(1);
                if sub.started_at_epoch_secs.is_none()
                    && !matches!(status, SubtaskStatus::Pending | SubtaskStatus::Ready)
                {
                    sub.started_at_epoch_secs = Some(now);
                }
                if status.is_terminal() {
                    sub.completed_at_epoch_secs = Some(now);
                }
                if let Some(obs) = observation {
                    let clean = redact_secrets(&obs);
                    sub.latest_observation = Some(clean.clone());
                    self.observations
                        .push(format!("[{}] {}", subtask_id, clean));
                }
                if let Some(hyp) = hypothesis {
                    sub.current_hypothesis = Some(redact_secrets(&hyp));
                }
                if let Some(ev) = evidence_ref
                    && !sub.evidence_refs.contains(&ev)
                {
                    sub.evidence_refs.push(ev);
                }
                if let Some(err) = failure_reason {
                    sub.failure_reason = Some(redact_secrets(&err));
                }
                let updated = sub.clone();
                self.refresh_ready_subtasks();
                Ok((
                    format!(
                        "Updated subtask '{}' -> {:?}",
                        updated.title, updated.status
                    ),
                    None,
                    vec![updated],
                ))
            }
            PlanManageCommand::Replan {
                reason,
                adaptation_note,
                skip_subtasks,
                add_subtasks,
            } => {
                self.revision = self.revision.saturating_add(1);
                let mut skipped_ids = Vec::new();
                for raw_id in skip_subtasks {
                    let sid = SubtaskId::new(&raw_id).map_err(|e| e.to_string())?;
                    if let Some(sub) = self.subtasks.iter_mut().find(|s| s.subtask_id == sid)
                        && !sub.status.is_terminal()
                    {
                        sub.status = SubtaskStatus::Skipped;
                        sub.completed_at_epoch_secs = Some(now);
                        sub.revision = self.revision;
                        skipped_ids.push(sid);
                    }
                }
                let mut added_ids = Vec::new();
                for spec in add_subtasks {
                    let sub = build_subtask(task_id, spec, self.revision, now)?;
                    added_ids.push(sub.subtask_id.clone());
                    self.subtasks.push(sub);
                }
                self.refresh_ready_subtasks();
                let mut rev = PlanRevisionRecord::new(
                    task_id.clone(),
                    self.revision,
                    redact_secrets(&reason),
                    redact_secrets(&adaptation_note),
                    now,
                );
                rev.added_subtasks = added_ids;
                rev.skipped_subtasks = skipped_ids;
                self.revisions.push(rev.clone());
                Ok((
                    format!(
                        "Adapted plan (rev {}): {}",
                        self.revision, rev.adaptation_note
                    ),
                    Some(rev),
                    self.subtasks.clone(),
                ))
            }
            PlanManageCommand::ReorderSubtasks {
                reason,
                ordered_ids,
            } => {
                if ordered_ids.is_empty() {
                    return Err("reorder_subtasks requires at least one subtask ID".to_string());
                }
                self.revision = self.revision.saturating_add(1);
                let mut reordered = Vec::with_capacity(self.subtasks.len());
                let mut remaining = std::mem::take(&mut self.subtasks);
                for raw_id in &ordered_ids {
                    if let Some(pos) = remaining
                        .iter()
                        .position(|s| s.subtask_id.as_str() == raw_id)
                    {
                        let mut sub = remaining.remove(pos);
                        sub.priority = (reordered.len() + 1).min(u8::MAX as usize) as u8;
                        sub.revision = self.revision;
                        reordered.push(sub);
                    }
                }
                for mut sub in remaining {
                    sub.priority = (reordered.len() + 1).min(u8::MAX as usize) as u8;
                    reordered.push(sub);
                }
                self.subtasks = reordered;
                self.refresh_ready_subtasks();
                let rev = PlanRevisionRecord::new(
                    task_id.clone(),
                    self.revision,
                    redact_secrets(reason.as_deref().unwrap_or("Subtask priority reordering")),
                    format!("Reordered {} subtasks", ordered_ids.len()),
                    now,
                );
                self.revisions.push(rev.clone());
                Ok((
                    format!("Reordered subtasks (rev {})", self.revision),
                    Some(rev),
                    self.subtasks.clone(),
                ))
            }
            PlanManageCommand::SplitSubtask {
                subtask_id,
                reason,
                children,
            } => {
                if children.is_empty() || children.len() > 12 {
                    return Err("split_subtask requires 1..=12 child subtasks".to_string());
                }
                let parent_sid = SubtaskId::new(&subtask_id).map_err(|e| e.to_string())?;
                let pos = self
                    .subtasks
                    .iter()
                    .position(|s| s.subtask_id == parent_sid)
                    .ok_or_else(|| format!("subtask '{subtask_id}' not found"))?;
                self.revision = self.revision.saturating_add(1);
                let parent_deps = self.subtasks[pos].dependencies.clone();
                self.subtasks[pos].status = SubtaskStatus::Skipped;
                self.subtasks[pos].completed_at_epoch_secs = Some(now);
                self.subtasks[pos].revision = self.revision;

                let mut added_ids = Vec::with_capacity(children.len());
                let mut child_records = Vec::with_capacity(children.len());
                for (idx, spec) in children.into_iter().enumerate() {
                    let mut sub = build_subtask(task_id, spec, self.revision, now)?;
                    if idx == 0 && sub.dependencies.is_empty() {
                        sub.dependencies = parent_deps.clone();
                    }
                    added_ids.push(sub.subtask_id.clone());
                    child_records.push(sub);
                }
                let insert_at = pos + 1;
                for (offset, sub) in child_records.into_iter().enumerate() {
                    self.subtasks.insert(insert_at + offset, sub);
                }
                self.refresh_ready_subtasks();
                let mut rev = PlanRevisionRecord::new(
                    task_id.clone(),
                    self.revision,
                    redact_secrets(
                        reason
                            .as_deref()
                            .unwrap_or("Split subtask into finer steps"),
                    ),
                    format!(
                        "Split '{subtask_id}' into {} child subtasks",
                        added_ids.len()
                    ),
                    now,
                );
                rev.added_subtasks = added_ids;
                rev.skipped_subtasks = vec![parent_sid];
                self.revisions.push(rev.clone());
                Ok((
                    format!("Split subtask '{subtask_id}' (rev {})", self.revision),
                    Some(rev),
                    self.subtasks.clone(),
                ))
            }
        }
    }

    /// Marks subtasks ready when their dependencies are completed or skipped, and sets `active_subtask_id`.
    pub fn refresh_ready_subtasks(&mut self) {
        let done_ids: Vec<SubtaskId> = self
            .subtasks
            .iter()
            .filter(|s| matches!(s.status, SubtaskStatus::Completed | SubtaskStatus::Skipped))
            .map(|s| s.subtask_id.clone())
            .collect();

        for sub in &mut self.subtasks {
            if sub.status == SubtaskStatus::Pending
                && sub.dependencies.iter().all(|dep| done_ids.contains(dep))
            {
                sub.status = SubtaskStatus::Ready;
            }
        }
        self.active_subtask_id = self
            .subtasks
            .iter()
            .find(|s| {
                matches!(
                    s.status,
                    SubtaskStatus::Executing
                        | SubtaskStatus::Observing
                        | SubtaskStatus::Verifying
                        | SubtaskStatus::Adapting
                        | SubtaskStatus::Retrying
                        | SubtaskStatus::AwaitingApproval
                )
            })
            .or_else(|| {
                self.subtasks
                    .iter()
                    .find(|s| s.status == SubtaskStatus::Ready)
            })
            .or_else(|| self.subtasks.iter().find(|s| !s.status.is_terminal()))
            .map(|s| s.subtask_id.clone());
    }

    /// Updates the currently active subtask when a guest action executes and records an attempt.
    pub fn record_step_outcome(
        &mut self,
        tool_name: &str,
        summary: &str,
        succeeded: bool,
        screenshot_ref: Option<&str>,
        now: u64,
    ) -> Option<SubtaskRecord> {
        let clean_summary = redact_secrets(summary);
        self.attempts.push(format!(
            "{tool_name} ({}) -> {clean_summary}",
            if succeeded { "ok" } else { "failed" }
        ));
        if let Some(shot) = screenshot_ref {
            self.observations.push(format!(
                "Captured screenshot {shot} after {tool_name}: {clean_summary}"
            ));
        }

        let target_id = self.active_subtask_id.clone()?;
        let sub = self
            .subtasks
            .iter_mut()
            .find(|s| s.subtask_id == target_id)?;
        if sub.started_at_epoch_secs.is_none() {
            sub.started_at_epoch_secs = Some(now);
        }
        sub.attempts = sub.attempts.saturating_add(1);
        sub.latest_observation = Some(clean_summary.clone());
        if let Some(shot) = screenshot_ref
            && !sub.evidence_refs.iter().any(|e| e == shot)
        {
            sub.evidence_refs.push(shot.to_string());
        }
        if succeeded {
            sub.status = SubtaskStatus::Observing;
            sub.failure_reason = None;
        } else {
            sub.status = SubtaskStatus::Adapting;
            sub.failure_reason = Some(clean_summary);
        }
        Some(sub.clone())
    }

    /// Finalizes placeholder/ready subtasks when the parent task verifies completion cleanly,
    /// or returns an error if explicit subtasks failed/blocked without recovery.
    pub fn finalize_for_completion(&mut self, now: u64) -> Vec<SubtaskRecord> {
        let mut updated = Vec::new();
        for sub in &mut self.subtasks {
            if !sub.status.is_terminal() && sub.status != SubtaskStatus::Blocked {
                sub.status = SubtaskStatus::Completed;
                if sub.started_at_epoch_secs.is_none() {
                    sub.started_at_epoch_secs = Some(now);
                }
                sub.completed_at_epoch_secs = Some(now);
                updated.push(sub.clone());
            }
        }
        self.active_subtask_id = None;
        updated
    }

    /// Returns whether any explicit subtask failed or remained blocked unrecovered.
    #[must_use]
    pub fn has_unresolved_blocker(&self) -> bool {
        self.subtasks
            .iter()
            .any(|s| matches!(s.status, SubtaskStatus::Blocked | SubtaskStatus::Failed))
    }

    /// Renders a concise summary of current subtasks + revisions (< 600 chars) for the next model turn.
    #[must_use]
    pub fn concise_prompt_summary(&self) -> String {
        if self.subtasks.is_empty() {
            return String::new();
        }
        let mut out = format!("Active Subtasks (rev {}):\n", self.revision.max(1));
        for sub in self.subtasks.iter().take(10) {
            let line = format!(
                "- {} [{}] {:?}: {}\n",
                sub.subtask_id,
                sub_status_icon(sub.status),
                sub.status,
                sub.title
            );
            if out.len() + line.len() > 550 {
                break;
            }
            out.push_str(&line);
        }
        out
    }
}

fn build_subtask(
    task_id: &TaskId,
    spec: RawSubtaskSpec,
    revision: u32,
    now: u64,
) -> Result<SubtaskRecord, String> {
    let subtask_id = SubtaskId::new(spec.id).map_err(|e| e.to_string())?;
    let mut deps = Vec::with_capacity(spec.dependencies.len());
    for d in spec.dependencies {
        deps.push(SubtaskId::new(d).map_err(|e| e.to_string())?);
    }
    let rec = SubtaskRecord {
        subtask_id,
        parent_task_id: task_id.clone(),
        title: redact_secrets(spec.title.trim()),
        description: redact_secrets(spec.description.as_deref().unwrap_or(spec.title.trim())),
        status: if deps.is_empty() {
            SubtaskStatus::Ready
        } else {
            SubtaskStatus::Pending
        },
        priority: spec.priority.max(1),
        dependencies: deps,
        attempts: 0,
        latest_observation: None,
        current_hypothesis: spec.hypothesis.map(|h| redact_secrets(&h)),
        completion_criteria: redact_secrets(spec.completion_criteria.trim()),
        evidence_refs: Vec::new(),
        created_at_epoch_secs: now,
        started_at_epoch_secs: None,
        completed_at_epoch_secs: None,
        failure_reason: None,
        revision,
    };
    rec.validate().map_err(|e| e.to_string())?;
    Ok(rec)
}

fn sub_status_icon(status: SubtaskStatus) -> &'static str {
    match status {
        SubtaskStatus::Completed => "done",
        SubtaskStatus::Failed => "failed",
        SubtaskStatus::Skipped => "skipped",
        SubtaskStatus::Blocked => "blocked",
        SubtaskStatus::AwaitingApproval => "awaiting_approval",
        SubtaskStatus::Executing
        | SubtaskStatus::Observing
        | SubtaskStatus::Verifying
        | SubtaskStatus::Adapting => "active",
        SubtaskStatus::Ready | SubtaskStatus::Pending | SubtaskStatus::Retrying => "pending",
    }
}

/// Converts a tool invocation and its observed result into a readable conversational update.
#[must_use]
pub fn build_conversational_status(
    seq: u64,
    task_id: &TaskId,
    role: ConversationRole,
    markdown: impl Into<String>,
    subtask_id: Option<SubtaskId>,
    screenshot_ids: Vec<String>,
    now: u64,
) -> AgentConversationMessage {
    let text = redact_secrets(&markdown.into());
    let links = extract_https_links(&text);
    AgentConversationMessage {
        seq,
        task_id: task_id.clone(),
        role,
        markdown: text,
        subtask_id,
        screenshot_ids,
        links,
        created_at_epoch_secs: now,
    }
}

/// Extracts unique bounded HTTPS URLs from operator-facing text for clickable evidence chips.
#[must_use]
pub fn extract_https_links(text: &str) -> Vec<String> {
    let mut links = Vec::new();
    for token in text.split_whitespace() {
        let cleaned = token.trim_matches(|c: char| {
            matches!(
                c,
                '(' | ')' | '[' | ']' | '<' | '>' | ',' | '.' | ';' | '"' | '\'' | '`'
            )
        });
        if cleaned.starts_with("https://")
            && cleaned.len() <= 512
            && !links.iter().any(|l| l == cleaned)
        {
            links.push(cleaned.to_string());
            if links.len() >= 12 {
                break;
            }
        }
    }
    links
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn no_progress_detector_triggers_adaptation_and_exhausts() {
        let mut detector = NoProgressDetector::new();
        let sub = SubtaskId::new("sub-search").ok();
        assert!(
            detector
                .observe_step("click(100,200)", None, Some("hash-a"), true, sub.as_ref())
                .is_none()
        );
        assert!(
            detector
                .observe_step("click(100,200)", None, Some("hash-a"), true, sub.as_ref())
                .is_none()
        );
        let sig = detector.observe_step("click(100,200)", None, Some("hash-a"), true, sub.as_ref());
        assert!(sig.is_some());
        assert!(!detector.is_exhausted());

        for _ in 0..3 {
            let _ =
                detector.observe_step("click(100,200)", None, Some("hash-a"), true, sub.as_ref());
        }
        assert!(detector.is_exhausted());

        detector.record_verified_progress();
        assert!(!detector.is_exhausted());
    }

    #[test]
    fn hierarchical_plan_supports_decomposition_update_and_replan()
    -> Result<(), Box<dyn std::error::Error>> {
        let tid = TaskId::new("task-hier-1")?;
        let mut state = HierarchicalPlanState::default();
        state.ensure_initialized(&tid, "Find honeybees on violet flowers", 10);
        assert_eq!(state.subtasks.len(), 3);

        let mut args = BTreeMap::new();
        args.insert("action".to_string(), json!("create_subtasks"));
        args.insert(
            "subtasks".to_string(),
            json!([
                {
                    "id": "open-brave",
                    "title": "Open Brave Browser",
                    "completion_criteria": "Brave visible on desktop"
                },
                {
                    "id": "search-images",
                    "title": "Search DuckDuckGo Images",
                    "dependencies": ["open-brave"],
                    "completion_criteria": "Image search results visible"
                }
            ]),
        );
        let (_, rev, _) = state.apply_plan_manage(&tid, &args, 20)?;
        assert!(rev.is_some());
        assert!(
            state
                .subtasks
                .iter()
                .any(|s| s.subtask_id.as_str() == "open-brave" && s.status == SubtaskStatus::Ready)
        );
        assert!(state.subtasks.iter().any(
            |s| s.subtask_id.as_str() == "search-images" && s.status == SubtaskStatus::Pending
        ));

        let mut replan_args = BTreeMap::new();
        replan_args.insert("action".to_string(), json!("replan"));
        replan_args.insert("reason".to_string(), json!("Initial query gave honeycomb"));
        replan_args.insert(
            "adaptation_note".to_string(),
            json!("Refine wording for violet flowers + red background"),
        );
        replan_args.insert("skip_subtasks".to_string(), json!(["search-images"]));
        replan_args.insert(
            "add_subtasks".to_string(),
            json!([{
                "id": "search-refined",
                "title": "Refined image search",
                "dependencies": ["open-brave"],
                "completion_criteria": "Four candidates verified"
            }]),
        );
        let (_, rev2, _) = state.apply_plan_manage(&tid, &replan_args, 30)?;
        assert_eq!(rev2.map(|r| r.revision), Some(3));
        assert!(state.subtasks.iter().any(
            |s| s.subtask_id.as_str() == "search-images" && s.status == SubtaskStatus::Skipped
        ));
        assert!(
            state
                .subtasks
                .iter()
                .any(|s| s.subtask_id.as_str() == "search-refined")
        );

        let mut split_args = BTreeMap::new();
        split_args.insert("action".to_string(), json!("split_subtask"));
        split_args.insert("subtask_id".to_string(), json!("search-refined"));
        split_args.insert(
            "children".to_string(),
            json!([
                { "id": "search-refined-a", "title": "Inspect top row" },
                { "id": "search-refined-b", "title": "Verify source URLs", "dependencies": ["search-refined-a"] }
            ]),
        );
        let (_, rev3, _) = state.apply_plan_manage(&tid, &split_args, 40)?;
        assert_eq!(rev3.map(|r| r.revision), Some(4));
        assert!(state.subtasks.iter().any(
            |s| s.subtask_id.as_str() == "search-refined" && s.status == SubtaskStatus::Skipped
        ));

        let mut reorder_args = BTreeMap::new();
        reorder_args.insert("action".to_string(), json!("reorder_subtasks"));
        reorder_args.insert(
            "ordered_ids".to_string(),
            json!(["search-refined-b", "search-refined-a"]),
        );
        let (_, rev4, _) = state.apply_plan_manage(&tid, &reorder_args, 50)?;
        assert_eq!(rev4.map(|r| r.revision), Some(5));
        assert_eq!(state.subtasks[0].subtask_id.as_str(), "search-refined-b");
        Ok(())
    }
}
