//! Pure-Rust Control Room UI view-models, queue prioritization, diff escaping,
//! bounded event buffering, and evidence-stage classification.

use rusted_types::{
    ApprovalDecision, ApprovalRequest, Capability, RiskTier, TaskAuditEvent, TaskAuditEventKind,
    TaskId, TaskPlan, TaskState,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, VecDeque};

/// Maximum number of live events retained in the UI's bounded timeline buffer.
pub const MAX_UI_EVENT_BUFFER: usize = 500;

/// Minimum SSE reconnect backoff delay in milliseconds.
pub const MIN_SSE_RECONNECT_MS: u64 = 1_000;

/// Maximum SSE reconnect backoff delay in milliseconds.
pub const MAX_SSE_RECONNECT_MS: u64 = 30_000;

/// Visual theme mode (Dark mode default per approved UX decisions).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    /// Default dark autonomous-operations console theme.
    #[default]
    Dark,
    /// Optional high-contrast light theme.
    Light,
}

impl ThemeMode {
    /// Toggles between `Dark` and `Light`.
    #[must_use]
    pub const fn toggle(self) -> Self {
        match self {
            Self::Dark => Self::Light,
            Self::Light => Self::Dark,
        }
    }

    /// Returns the `data-theme` attribute value.
    #[must_use]
    pub const fn as_attr(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }
}

/// Primary Control Room navigation sections.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NavSection {
    /// System health, active/pending/blocked/failed counts, and recent activity.
    #[default]
    Overview,
    /// Prioritized task queue, search, filtering, and task submission.
    TaskQueue,
    /// Pending human-in-the-loop approvals and workspace diff reviews.
    Approvals,
    /// Historical tasks and durable audit records.
    History,
    /// Screenshots, logs, manifests, and output artifacts.
    Artifacts,
    /// Subsystem readiness and runtime health diagnostics.
    RuntimeHealth,
    /// Theme and in-memory session credentials configuration.
    Settings,
}

impl NavSection {
    /// Returns all sections in sidebar display order.
    #[must_use]
    pub const fn all() -> &'static [Self] {
        &[
            Self::Overview,
            Self::TaskQueue,
            Self::Approvals,
            Self::History,
            Self::Artifacts,
            Self::RuntimeHealth,
            Self::Settings,
        ]
    }

    /// Human-readable navigation label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::TaskQueue => "Task Queue",
            Self::Approvals => "Approvals",
            Self::History => "History",
            Self::Artifacts => "Artifacts",
            Self::RuntimeHealth => "Runtime Health",
            Self::Settings => "Settings",
        }
    }
}

/// Strict separation of execution evidence stages (never merged into one status).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EvidenceStage {
    /// Model-proposed plan or tool request.
    Proposed,
    /// Policy-authorized or human-approved action.
    Authorized,
    /// Dispatched tool execution (not proof of completion).
    Executed,
    /// Post-action guest/workspace observation.
    Observed,
    /// Deterministic verification outcome.
    Verified,
}

impl EvidenceStage {
    /// Returns the canonical badge label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Proposed => "PROPOSED",
            Self::Authorized => "AUTHORIZED",
            Self::Executed => "EXECUTED",
            Self::Observed => "OBSERVED",
            Self::Verified => "VERIFIED",
        }
    }
}

/// Maps an authoritative [`TaskAuditEvent`] to its distinct [`EvidenceStage`].
#[must_use]
pub const fn classify_audit_event_stage(event: &TaskAuditEvent) -> EvidenceStage {
    match event.kind {
        TaskAuditEventKind::PolicyEvaluated | TaskAuditEventKind::ApprovalRecorded => {
            EvidenceStage::Authorized
        }
        TaskAuditEventKind::ToolExecuted => EvidenceStage::Executed,
        TaskAuditEventKind::VerificationRecorded => EvidenceStage::Verified,
        TaskAuditEventKind::InferenceRequest | TaskAuditEventKind::InferenceResponse => {
            EvidenceStage::Proposed
        }
        TaskAuditEventKind::SubtaskUpdated
        | TaskAuditEventKind::PlanAdapted
        | TaskAuditEventKind::LearningRecorded
        | TaskAuditEventKind::OperatorIntervention
        | TaskAuditEventKind::GuiActionRecorded
        | TaskAuditEventKind::PauseToggled => EvidenceStage::Observed,
        TaskAuditEventKind::StateTransition => match event.state {
            TaskState::Queued | TaskState::Understanding | TaskState::Planning => {
                EvidenceStage::Proposed
            }
            TaskState::Validating | TaskState::AwaitingApproval => EvidenceStage::Authorized,
            TaskState::Executing | TaskState::Recovering => EvidenceStage::Executed,
            TaskState::Observing => EvidenceStage::Observed,
            TaskState::Verifying
            | TaskState::Completed
            | TaskState::PartiallyCompleted
            | TaskState::Blocked
            | TaskState::Failed
            | TaskState::Cancelled
            | TaskState::TimedOut => EvidenceStage::Verified,
        },
    }
}

/// UI summary projection of a task (mirroring `rusted-api::TaskSummary` without creating a circular dep).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiTaskSummary {
    /// Task identifier.
    pub task_id: TaskId,
    /// Task objective text.
    pub objective: String,
    /// Authoritative [`TaskState`].
    pub state: TaskState,
    /// Optional current step identifier.
    pub current_step: Option<String>,
    /// Optional workspace grant ID.
    pub workspace_grant_id: Option<String>,
    /// Number of pending approvals.
    pub pending_approval_count: usize,
    /// Creation timestamp (UTC epoch seconds).
    pub created_at_epoch_secs: u64,
    /// Last update timestamp (UTC epoch seconds).
    pub updated_at_epoch_secs: u64,
    /// Optional redacted terminal summary.
    pub terminal_summary: Option<String>,
}

/// Operator queue priority buckets defined by the approved UX specification:
/// 1. Approval required -> 2. Blocked -> 3. Running -> 4. Failed -> 5. Completed.
#[must_use]
pub const fn queue_priority_rank(state: TaskState) -> u8 {
    match state {
        TaskState::AwaitingApproval => 0,
        TaskState::Blocked => 1,
        TaskState::Queued
        | TaskState::Understanding
        | TaskState::Planning
        | TaskState::Validating
        | TaskState::Executing
        | TaskState::Observing
        | TaskState::Verifying
        | TaskState::Recovering => 2,
        TaskState::Failed | TaskState::TimedOut | TaskState::Cancelled => 3,
        TaskState::Completed | TaskState::PartiallyCompleted => 4,
    }
}

/// Sorts task summaries by operator priority bucket, then chronologically (newest first),
/// then deterministically by `task_id`.
pub fn sort_tasks_by_operator_priority(tasks: &mut [UiTaskSummary]) {
    tasks.sort_by(|a, b| {
        queue_priority_rank(a.state)
            .cmp(&queue_priority_rank(b.state))
            .then_with(|| b.updated_at_epoch_secs.cmp(&a.updated_at_epoch_secs))
            .then_with(|| a.task_id.as_str().cmp(b.task_id.as_str()))
    });
}

/// Filters tasks by optional search query and optional [`TaskState`].
#[must_use]
pub fn filter_tasks(
    tasks: &[UiTaskSummary],
    search_query: &str,
    state_filter: Option<TaskState>,
) -> Vec<UiTaskSummary> {
    let needle = search_query.trim().to_ascii_lowercase();
    let mut filtered: Vec<UiTaskSummary> = tasks
        .iter()
        .filter(|task| {
            let state_ok = state_filter.is_none_or(|wanted| task.state == wanted);
            let search_ok = needle.is_empty()
                || task.task_id.as_str().to_ascii_lowercase().contains(&needle)
                || task.objective.to_ascii_lowercase().contains(&needle);
            state_ok && search_ok
        })
        .cloned()
        .collect();
    sort_tasks_by_operator_priority(&mut filtered);
    filtered
}

/// Safe, HTML-escaped representation of a workspace diff entry for review before approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiDiffEntry {
    /// Relative path inside the workspace grant.
    pub rel_path: String,
    /// Change kind (`added`, `modified`, `deleted`).
    pub change_kind: String,
    /// Expected SHA-256 hex digest, if present.
    pub sha256_hex: Option<String>,
    /// Optional safe preview snippet (escaped on render).
    pub preview_text: Option<String>,
}

/// Escapes untrusted text for safe HTML rendering (`&`, `<`, `>`, `"`, `'`).
#[must_use]
pub fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Renders a workspace diff entry as escaped, structured lines.
#[must_use]
pub fn format_safe_diff_line(entry: &UiDiffEntry) -> String {
    let path = escape_html(&entry.rel_path);
    let kind = escape_html(&entry.change_kind);
    let hash = entry
        .sha256_hex
        .as_deref()
        .map(escape_html)
        .unwrap_or_else(|| "none".to_string());
    format!("[{kind}] {path} (sha256: {hash})")
}

/// Approval UI state enforcing explicit confirmation, diff inspection for workspace
/// changes, expiry checks, and double-submit prevention.
#[derive(Debug, Clone, Default)]
pub struct ApprovalPanelState {
    /// Approval ID currently being submitted (prevents duplicate submission).
    pub in_flight_approval_id: Option<String>,
    /// Approval ID for which the operator has explicitly checked confirmation.
    pub confirmed_approval_id: Option<String>,
    /// Approval ID for which the workspace diff has been inspected.
    pub diff_viewed_approval_id: Option<String>,
}

impl ApprovalPanelState {
    /// Returns `true` if `request` requires workspace diff inspection before approval.
    #[must_use]
    pub fn requires_diff_inspection(request: &ApprovalRequest) -> bool {
        request
            .capabilities
            .contains(&Capability::WorkspaceCopyBack)
            || request.tool_name == "workspace_copy_back"
    }

    /// Returns `Ok(())` only if the approval can be submitted right now.
    pub fn can_submit(
        &self,
        request: &ApprovalRequest,
        decision: ApprovalDecision,
        now_epoch_secs: u64,
    ) -> Result<(), &'static str> {
        if self.in_flight_approval_id.as_deref() == Some(request.approval_id.as_str()) {
            return Err("approval submission already in flight");
        }
        if decision == ApprovalDecision::Approved && request.is_expired_at(now_epoch_secs) {
            return Err("approval request has expired");
        }
        if self.confirmed_approval_id.as_deref() != Some(request.approval_id.as_str()) {
            return Err("explicit operator confirmation required");
        }
        if decision == ApprovalDecision::Approved
            && Self::requires_diff_inspection(request)
            && self.diff_viewed_approval_id.as_deref() != Some(request.approval_id.as_str())
        {
            return Err("workspace diff must be inspected before approving copy-back");
        }
        Ok(())
    }
}

/// Subsystem health indicator sourced strictly from `rusted-api` `HealthReport`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubsystemHealth {
    /// Subsystem reported ready/healthy by the backend.
    Healthy,
    /// Subsystem is partially available or degraded.
    Degraded,
    /// Subsystem reported unavailable by the backend.
    Unavailable,
    /// Backend has not reported status for this subsystem.
    #[default]
    Unknown,
}

impl SubsystemHealth {
    /// Human-readable label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Healthy => "Healthy",
            Self::Degraded => "Degraded",
            Self::Unavailable => "Unavailable",
            Self::Unknown => "Unknown",
        }
    }
}

/// UI projection of `/api/v1/health` without fabricated GPU/RAM metrics.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct UiHealthSnapshot {
    /// Overall API health.
    pub api: SubsystemHealth,
    /// SQLite storage readiness.
    pub sqlite: SubsystemHealth,
    /// Embedded `mistral.rs` inference readiness.
    pub inference: SubsystemHealth,
    /// QEMU/KVM VM supervisor readiness.
    pub vm_supervisor: SubsystemHealth,
    /// Authenticated SSH guest transport readiness.
    pub guest_transport: SubsystemHealth,
    /// Workspace broker readiness.
    pub workspace_broker: SubsystemHealth,
    /// Active task count reported by API.
    pub active_tasks: usize,
    /// Pending approval count reported by API.
    pub pending_approvals: usize,
}

/// Artifact metadata summary displayed in the Control Room.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiArtifactSummary {
    /// Artifact ID.
    pub artifact_id: String,
    /// Owning task ID.
    pub task_id: TaskId,
    /// Optional plan step ID.
    pub step_id: Option<String>,
    /// Artifact kind label.
    pub kind: String,
    /// MIME media type.
    pub media_type: String,
    /// Lowercase SHA-256 hex digest.
    pub sha256_hex: String,
    /// Byte length.
    pub byte_len: u64,
    /// Creation timestamp (UTC epoch seconds).
    pub created_at_epoch_secs: u64,
}

/// Bounded, deduplicating live event buffer for SSE updates and reconnect recovery.
#[derive(Debug, Clone, Default)]
pub struct EventStreamBuffer {
    events: VecDeque<TaskAuditEvent>,
    seen_keys: BTreeSet<(String, u64)>,
    reconnect_attempt: u32,
}

impl EventStreamBuffer {
    /// Creates an empty [`EventStreamBuffer`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts an event if its `(task_id, sequence)` key has not yet been seen,
    /// evicting the oldest entry if `MAX_UI_EVENT_BUFFER` is reached.
    /// Returns `true` if the event was newly inserted.
    pub fn push_dedup(&mut self, event: TaskAuditEvent) -> bool {
        let key = (event.task_id.as_str().to_string(), event.sequence);
        if !self.seen_keys.insert(key) {
            return false;
        }
        if self.events.len() >= MAX_UI_EVENT_BUFFER
            && let Some(evicted) = self.events.pop_front()
        {
            self.seen_keys
                .remove(&(evicted.task_id.as_str().to_string(), evicted.sequence));
        }
        self.events.push_back(event);
        true
    }

    /// Returns the buffered events in chronological arrival order.
    #[must_use]
    pub fn events(&self) -> &VecDeque<TaskAuditEvent> {
        &self.events
    }

    /// Resets reconnect backoff after a healthy SSE connection.
    pub fn reset_backoff(&mut self) {
        self.reconnect_attempt = 0;
    }

    /// Computes the next bounded reconnect delay (`1s ..= 30s`) and increments attempt count.
    pub fn next_reconnect_delay_ms(&mut self) -> u64 {
        let shift = self.reconnect_attempt.min(5);
        self.reconnect_attempt = self.reconnect_attempt.saturating_add(1);
        let delay = MIN_SSE_RECONNECT_MS.saturating_mul(1u64 << shift);
        delay.min(MAX_SSE_RECONNECT_MS)
    }
}

/// Selected task detail state rendered in the right-hand workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiTaskDetail {
    /// Summary metadata.
    pub summary: UiTaskSummary,
    /// Optional validated plan.
    pub plan: Option<TaskPlan>,
    /// Pending or resolved approval requests.
    pub approvals: Vec<ApprovalRequest>,
    /// Ordered audit trail.
    pub audit_events: Vec<TaskAuditEvent>,
    /// Registered artifact summaries.
    pub artifacts: Vec<UiArtifactSummary>,
    /// Workspace diff entries awaiting review, if any.
    pub workspace_diff: Vec<UiDiffEntry>,
}

/// Helper returning a CSS class suffix for [`RiskTier`].
#[must_use]
pub const fn risk_tier_badge(tier: RiskTier) -> &'static str {
    match tier {
        RiskTier::Low => "risk-low",
        RiskTier::Medium => "risk-medium",
        RiskTier::High => "risk-high",
        RiskTier::Critical => "risk-critical",
    }
}
