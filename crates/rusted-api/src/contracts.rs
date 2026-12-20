//! Typed, versioned Control Room API request, response, and event contracts.
//!
//! These contracts intentionally omit QMP socket paths, SSH configuration, and
//! raw host filesystem paths (ADR-0005, ADR-0006, `THREAT_MODEL.md`).

use crate::error::ApiError;
use rusted_storage::{
    ArtifactId, ArtifactKind, ArtifactMetadata, PersistedApproval, PersistedTask, Sha256Hex,
    contains_potential_secret, redact_secrets,
};
use rusted_types::{
    AgentConversationMessage, ApprovalDecision, ApprovalRecord, ApprovalRequest,
    CONTRACT_SCHEMA_VERSION, GuiActionAuditRecord, LearningOverview, PlanRevisionRecord,
    PlanStepId, SubtaskRecord, TaskAuditEvent, TaskExecutionControls, TaskId, TaskPlan, TaskState,
    ToolExecutionResult,
};
use rusted_workspace::{GrantId, WorkspaceAccessMode};
use serde::{Deserialize, Serialize};

/// Maximum permitted length of a task objective string.
pub const MAX_OBJECTIVE_LEN: usize = 16_384;

/// Maximum permitted length of a reviewer note on an approval decision.
pub const MAX_REVIEWER_NOTE_LEN: usize = 2_048;

/// Maximum number of tasks returned by a single list query.
pub const MAX_TASK_LIST_LIMIT: usize = 200;

/// Request payload to submit a new task from the Control Room.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmitTaskRequest {
    /// Human-authored task objective.
    pub objective: String,
    /// Optional pre-registered workspace grant ID (never a raw host filesystem path).
    #[serde(default)]
    pub workspace_grant_id: Option<GrantId>,
    /// Optional requested workspace access mode for the referenced grant.
    #[serde(default)]
    pub workspace_mode: Option<WorkspaceAccessMode>,
}

impl SubmitTaskRequest {
    /// Validates request bounds and secret hygiene.
    pub fn validate(&self) -> Result<(), ApiError> {
        let trimmed = self.objective.trim();
        if trimmed.is_empty() {
            return Err(ApiError::InvalidRequest {
                message: "task objective must not be empty".to_string(),
            });
        }
        if trimmed.len() > MAX_OBJECTIVE_LEN {
            return Err(ApiError::InvalidRequest {
                message: format!(
                    "task objective exceeds maximum length of {MAX_OBJECTIVE_LEN} bytes"
                ),
            });
        }
        if contains_potential_secret(trimmed) {
            return Err(ApiError::InvalidRequest {
                message: "task objective must not contain embedded secrets or tokens".to_string(),
            });
        }
        Ok(())
    }
}

/// Query parameters for listing Control Room tasks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskListQuery {
    /// Optional filter by lifecycle states.
    #[serde(default)]
    pub states: Option<Vec<TaskState>>,
    /// Optional maximum number of tasks to return (capped at [`MAX_TASK_LIST_LIMIT`]).
    #[serde(default)]
    pub limit: Option<usize>,
    /// Optional pagination offset.
    #[serde(default)]
    pub offset: Option<usize>,
}

impl TaskListQuery {
    /// Validates query bounds.
    pub fn validate(&self) -> Result<(), ApiError> {
        if let Some(limit) = self.limit
            && (limit == 0 || limit > MAX_TASK_LIST_LIMIT)
        {
            return Err(ApiError::InvalidRequest {
                message: format!("limit must be within 1..={MAX_TASK_LIST_LIMIT}"),
            });
        }
        Ok(())
    }
}

/// Safe summary representation of a task for list views and state updates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskSummary {
    /// Unique task identifier.
    pub task_id: TaskId,
    /// Task objective (redacted if any secret pattern was present).
    pub objective: String,
    /// Current authoritative lifecycle state.
    pub state: TaskState,
    /// Optional workspace grant identifier associated with the task.
    pub workspace_grant_id: Option<String>,
    /// UTC epoch seconds when the task was created.
    pub created_at_epoch_secs: u64,
    /// UTC epoch seconds when the task was last updated.
    pub updated_at_epoch_secs: u64,
    /// Optional concise terminal summary.
    pub terminal_summary: Option<String>,
    /// Number of pending approval requests currently awaiting operator action.
    pub pending_approval_count: usize,
}

impl TaskSummary {
    /// Builds a [`TaskSummary`] from a [`PersistedTask`] and pending approval count.
    #[must_use]
    pub fn from_persisted(task: &PersistedTask, pending_approval_count: usize) -> Self {
        Self {
            task_id: task.task_id.clone(),
            objective: redact_secrets(&task.objective),
            state: task.state,
            workspace_grant_id: task.workspace_grant_id.clone(),
            created_at_epoch_secs: task.created_at_epoch_secs,
            updated_at_epoch_secs: task.updated_at_epoch_secs,
            terminal_summary: task.terminal_summary.as_deref().map(redact_secrets),
            pending_approval_count,
        }
    }
}

/// Safe artifact metadata exposed to the Control Room (omits host/internal storage paths).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactSummary {
    /// Unique artifact identifier.
    pub artifact_id: ArtifactId,
    /// Owning task identifier.
    pub task_id: TaskId,
    /// Optional plan step that produced the artifact.
    pub step_id: Option<PlanStepId>,
    /// Logical artifact kind.
    pub kind: ArtifactKind,
    /// MIME media type (for example `image/png` or `text/plain`).
    pub media_type: String,
    /// Lowercase SHA-256 hex digest of the artifact bytes.
    pub sha256_hex: Sha256Hex,
    /// Exact byte length of the artifact.
    pub byte_len: u64,
    /// UTC epoch seconds when the artifact was registered.
    pub created_at_epoch_secs: u64,
}

impl From<&ArtifactMetadata> for ArtifactSummary {
    fn from(meta: &ArtifactMetadata) -> Self {
        Self {
            artifact_id: meta.artifact_id.clone(),
            task_id: meta.task_id.clone(),
            step_id: meta.step_id.clone(),
            kind: meta.kind,
            media_type: meta.media_type.clone(),
            sha256_hex: meta.sha256_hex.clone(),
            byte_len: meta.byte_len,
            created_at_epoch_secs: meta.created_at_epoch_secs,
        }
    }
}

/// Bounded artifact bytes and summary returned by `get_artifact`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactPayload {
    /// Safe artifact metadata summary.
    pub summary: ArtifactSummary,
    /// Raw artifact bytes.
    pub bytes: Vec<u8>,
}

/// Detailed view of a single task for the Control Room inspector.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskDetailView {
    /// Task summary.
    pub summary: TaskSummary,
    /// Optional validated execution plan attached to the task.
    pub plan: Option<TaskPlan>,
    /// Approval requests and resolutions recorded for the task.
    pub approvals: Vec<PersistedApproval>,
    /// Ordered audit trail events for the task.
    pub audit_events: Vec<TaskAuditEvent>,
    /// Registered artifacts for the task (without raw host paths).
    pub artifacts: Vec<ArtifactSummary>,
    /// Persistent child subtasks decomposed from this parent task.
    #[serde(default)]
    pub subtasks: Vec<SubtaskRecord>,
    /// Recorded plan adaptations and revisions.
    #[serde(default)]
    pub plan_revisions: Vec<PlanRevisionRecord>,
    /// Conversational operator/agent Markdown timeline.
    #[serde(default)]
    pub conversation: Vec<AgentConversationMessage>,
    /// Visually grounded GUI actions linking pre/post screenshots.
    #[serde(default)]
    pub gui_actions: Vec<GuiActionAuditRecord>,
    /// Operator pause/steering controls and browser reconciliation state.
    #[serde(default)]
    pub controls: TaskExecutionControls,
}

/// Request from the operator to inject an instruction or reconsider request into an active task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskInstructionRequest {
    /// Non-secret steering note or clarification for the active task.
    pub instruction: String,
    /// When `true`, explicitly requests the agent to reconsider its current strategy.
    #[serde(default)]
    pub reconsider: bool,
}

impl TaskInstructionRequest {
    /// Validates length and secret hygiene of an operator instruction.
    pub fn validate(&self) -> Result<(), ApiError> {
        let trimmed = self.instruction.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_OBJECTIVE_LEN {
            return Err(ApiError::InvalidRequest {
                message: format!("instruction must be 1..={MAX_OBJECTIVE_LEN} characters"),
            });
        }
        if contains_potential_secret(trimmed) {
            return Err(ApiError::InvalidRequest {
                message: "instruction must not contain secrets or tokens".to_string(),
            });
        }
        Ok(())
    }
}

/// Request payload allowing an operator to edit a temporary learning note before promotion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LearningNoteEditRequest {
    /// Updated title.
    pub title: String,
    /// Updated observation text.
    pub observation: String,
    /// Updated attempt description.
    pub attempt: String,
    /// Updated observed result.
    pub result: String,
    /// Updated reusable lesson text.
    pub reusable_lesson: String,
}

impl LearningNoteEditRequest {
    /// Validates non-empty bounds and secret hygiene on edited lesson fields.
    pub fn validate(&self) -> Result<(), ApiError> {
        for (name, val) in [
            ("title", &self.title),
            ("observation", &self.observation),
            ("attempt", &self.attempt),
            ("result", &self.result),
            ("reusable_lesson", &self.reusable_lesson),
        ] {
            let trimmed = val.trim();
            if trimmed.is_empty() || trimmed.len() > MAX_REVIEWER_NOTE_LEN {
                return Err(ApiError::InvalidRequest {
                    message: format!("{name} must be 1..={MAX_REVIEWER_NOTE_LEN} characters"),
                });
            }
            if contains_potential_secret(trimmed) {
                return Err(ApiError::InvalidRequest {
                    message: format!("{name} must not contain secrets or tokens"),
                });
            }
        }
        Ok(())
    }
}

/// Optional target version when rolling back a promoted reusable skill.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SkillRollbackRequest {
    /// Specific prior version to restore; defaults to immediately preceding version.
    pub target_version: Option<u32>,
}

/// Operator approval decision submitted through the Control Room API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmitApprovalRequest {
    /// Task awaiting approval.
    pub task_id: TaskId,
    /// Plan step identifier requiring approval.
    pub step_id: PlanStepId,
    /// Operator decision (`Approved`, `Rejected`, or `Cancelled`).
    pub decision: ApprovalDecision,
    /// Optional non-secret reviewer note.
    #[serde(default)]
    pub reviewer_note: Option<String>,
}

impl SubmitApprovalRequest {
    /// Validates approval decision bounds and secret hygiene.
    pub fn validate(&self) -> Result<(), ApiError> {
        if let Some(note) = &self.reviewer_note {
            if note.len() > MAX_REVIEWER_NOTE_LEN {
                return Err(ApiError::InvalidRequest {
                    message: format!(
                        "reviewer_note exceeds maximum length of {MAX_REVIEWER_NOTE_LEN} bytes"
                    ),
                });
            }
            if contains_potential_secret(note) {
                return Err(ApiError::InvalidRequest {
                    message: "reviewer_note must not contain secrets or tokens".to_string(),
                });
            }
        }
        Ok(())
    }
}

/// Overall health status of the local Control Room service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    /// All required subsystems are operational.
    Healthy,
    /// Service is reachable but one or more optional/guest subsystems are degraded.
    Degraded,
    /// Service cannot accept new tasks.
    Unavailable,
}

/// Safe health report exposed by `/api/v1/health` (omits QMP, SSH, and host FS details).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HealthReport {
    /// Overall service health status.
    pub status: HealthStatus,
    /// Service identifier.
    pub service_name: String,
    /// Contract schema version.
    pub schema_version: u32,
    /// Count of non-terminal tasks.
    pub active_tasks: usize,
    /// Count of pending approvals awaiting operator action.
    pub pending_approvals: usize,
    /// Whether the isolated guest VM runtime is ready.
    pub vm_ready: bool,
    /// Whether the embedded mistral.rs inference runtime is ready.
    pub inference_ready: bool,
    /// Live connection status of the automatic VM display capture scheduler.
    #[serde(default)]
    pub display_stream_status: VmDisplayStreamStatus,
    /// Configured automatic VM screenshot interval in seconds.
    #[serde(default = "default_capture_interval_secs")]
    pub capture_interval_secs: u64,
    /// Unix epoch timestamp (seconds) of the most recent successful scheduled capture.
    #[serde(default)]
    pub last_capture_epoch_secs: Option<u64>,
    /// Unix epoch timestamp (seconds) of the next expected scheduled capture.
    #[serde(default)]
    pub next_capture_epoch_secs: Option<u64>,
}

const fn default_capture_interval_secs() -> u64 {
    5
}

impl HealthReport {
    /// Constructs a [`HealthReport`] with [`CONTRACT_SCHEMA_VERSION`].
    #[must_use]
    pub fn new(
        status: HealthStatus,
        active_tasks: usize,
        pending_approvals: usize,
        vm_ready: bool,
        inference_ready: bool,
    ) -> Self {
        Self {
            status,
            service_name: "rusted-control-room".to_string(),
            schema_version: CONTRACT_SCHEMA_VERSION,
            active_tasks,
            pending_approvals,
            vm_ready,
            inference_ready,
            display_stream_status: VmDisplayStreamStatus::Disconnected,
            capture_interval_secs: default_capture_interval_secs(),
            last_capture_epoch_secs: None,
            next_capture_epoch_secs: None,
        }
    }
}

/// Live connection state of the automatic VM display capture scheduler.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VmDisplayStreamStatus {
    /// Scheduler is disconnected or guest VM is offline.
    #[default]
    Disconnected,
    /// Starting the VM capture scheduler or awaiting initial frame.
    Connecting,
    /// Periodic QMP display capture scheduler is active.
    Live,
    /// Most recent scheduled or manual screenshot capture failed; retrying on next tick.
    CaptureFailed,
    /// Reconnecting after an unexpected observer/scheduler interruption.
    Reconnecting,
    /// Display capture source is unavailable.
    Unavailable,
}

/// Live events broadcast from the Control Room API to subscribed UI clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", content = "data", rename_all = "snake_case")]
pub enum ControlRoomEvent {
    /// A new task was created and queued.
    TaskCreated(TaskSummary),
    /// A task transitioned between lifecycle states.
    TaskStateChanged {
        /// Task identifier.
        task_id: TaskId,
        /// Previous lifecycle state.
        previous: TaskState,
        /// New lifecycle state.
        current: TaskState,
    },
    /// A validated execution plan was attached to a task.
    PlanAttached {
        /// Task identifier.
        task_id: TaskId,
        /// Attached execution plan.
        plan: TaskPlan,
    },
    /// Policy requires human approval before continuing.
    ApprovalRequested(ApprovalRequest),
    /// An approval request was resolved by operator decision or timeout.
    ApprovalResolved(ApprovalRecord),
    /// An authorized tool step completed execution.
    ToolStepCompleted {
        /// Task identifier.
        task_id: TaskId,
        /// Structured tool execution result.
        result: ToolExecutionResult,
    },
    /// A new artifact is available for inspection.
    ArtifactAvailable {
        /// Task identifier.
        task_id: TaskId,
        /// Safe artifact metadata summary.
        artifact: ArtifactSummary,
    },
    /// A new audit event was appended to the task log.
    AuditEventAppended(TaskAuditEvent),
    /// A child subtask was created or updated.
    SubtaskUpdated {
        /// Owning parent task identifier.
        task_id: TaskId,
        /// Updated subtask record.
        subtask: SubtaskRecord,
    },
    /// A dynamic plan adaptation revision was recorded.
    PlanAdapted {
        /// Owning parent task identifier.
        task_id: TaskId,
        /// Plan revision metadata.
        revision: PlanRevisionRecord,
    },
    /// A human-readable conversational message was appended.
    ConversationAppended(AgentConversationMessage),
    /// A visually grounded GUI action audit record was logged.
    GuiActionLogged(GuiActionAuditRecord),
    /// Learning & Memory state updated.
    LearningUpdated(LearningOverview),
    /// Task pause/resume state changed.
    TaskPauseChanged {
        /// Owning parent task identifier.
        task_id: TaskId,
        /// Whether the task is currently paused.
        paused: bool,
    },
    /// A new VM display screenshot was captured into the rolling buffer.
    VmScreenshotCaptured(VmScreenshotEntry),
    /// Guest display-observer connection status changed.
    VmDisplayStatusChanged {
        /// Current observer connection status.
        status: VmDisplayStreamStatus,
        /// Optional non-secret status detail.
        detail: Option<String>,
    },
    /// Event stream connection/lag status notification.
    ConnectionStatus {
        /// Whether the event stream is connected.
        connected: bool,
        /// Number of lagged/dropped events if the receiver fell behind.
        lagged_count: u64,
    },
}

/// Availability/freshness state of a telemetry source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricState {
    /// Actively measured from a real local source.
    Live,
    /// Previously measured, currently older than freshness window.
    Stale,
    /// Not supported or currently offline/unreachable.
    Unavailable,
    /// Measurement failed with an explicit error.
    Error,
}

/// Host OS telemetry measured from `/proc` and `/sys`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostTelemetry {
    /// Freshness state of host telemetry.
    pub state: MetricState,
    /// Source description (for example `/proc/meminfo + /proc/stat`).
    pub source: String,
    /// Host CPU utilization percentage (`0.0..=100.0`), if available.
    pub cpu_percent: Option<f32>,
    /// Host RAM used in MiB.
    pub ram_used_mib: Option<u64>,
    /// Host RAM total in MiB.
    pub ram_total_mib: Option<u64>,
    /// Host CPU package/thermal-zone temperature in Celsius, if sensor readable.
    pub cpu_temp_c: Option<f32>,
    /// Host CPU thermal sensor label, if readable.
    pub cpu_temp_label: Option<String>,
    /// Control Room process uptime in seconds.
    pub uptime_secs: u64,
    /// Human-readable reason if unavailable or errored.
    pub reason: Option<String>,
}

/// GPU telemetry measured from local `nvidia-smi` when available.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GpuTelemetry {
    /// Freshness state of GPU telemetry.
    pub state: MetricState,
    /// Source description (for example `nvidia-smi`).
    pub source: String,
    /// GPU device name, if detected.
    pub name: Option<String>,
    /// GPU utilization percentage (`0.0..=100.0`).
    pub utilization_percent: Option<f32>,
    /// GPU VRAM used in MiB.
    pub vram_used_mib: Option<u64>,
    /// GPU VRAM total in MiB.
    pub vram_total_mib: Option<u64>,
    /// GPU core temperature in Celsius.
    pub gpu_temp_c: Option<f32>,
    /// GPU VRAM temperature in Celsius (always `None` unless driver exposes it).
    pub vram_temp_c: Option<f32>,
    /// GPU power draw in Watts.
    pub power_draw_w: Option<f32>,
    /// Human-readable reason if unavailable or errored.
    pub reason: Option<String>,
}

/// Inference runtime telemetry recorded from actual `InferenceEngine` runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InferenceTelemetry {
    /// Freshness state (`Live` when loaded/measured, `Unavailable` when not loaded).
    pub state: MetricState,
    /// Source description (`rusted-inference`).
    pub source: String,
    /// Runtime activity (`idle`, `active`, or `not_loaded`).
    pub activity: String,
    /// Configured model identifier.
    pub model_name: String,
    /// Configured backend (`cpu` or `cuda`).
    pub backend: String,
    /// Configured context window tokens.
    pub context_length: u32,
    /// Last recorded time-to-first-token in milliseconds.
    pub last_ttft_ms: Option<u64>,
    /// Last full inference request duration, including prompt processing.
    pub last_latency_ms: Option<u64>,
    /// Completion tokens per second across the full request.
    pub last_tokens_per_sec: Option<f32>,
    /// Last recorded prompt token count.
    pub last_prompt_tokens: Option<u32>,
    /// Last recorded completion token count.
    pub last_completion_tokens: Option<u32>,
    /// Last recorded model load duration in milliseconds.
    pub last_load_ms: Option<u64>,
    /// UTC epoch seconds of the last inference run.
    pub last_run_epoch_secs: Option<u64>,
    /// Human-readable reason if unavailable.
    pub reason: Option<String>,
}

/// Guest VM telemetry measured inside the isolated guest via `GuestRuntimeClient`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestVmTelemetry {
    /// Freshness state (`Live` when guest reachable, `Unavailable` when offline).
    pub state: MetricState,
    /// Source description (`rusted-guest-agent`).
    pub source: String,
    /// Configured VM identifier.
    pub vm_id: String,
    /// Guest load average / CPU utilization percentage if available.
    pub cpu_percent: Option<f32>,
    /// Guest RAM used in MiB.
    pub ram_used_mib: Option<u64>,
    /// Guest RAM total in MiB.
    pub ram_total_mib: Option<u64>,
    /// Guest root disk used in MiB.
    pub disk_used_mib: Option<u64>,
    /// Guest root disk total in MiB.
    pub disk_total_mib: Option<u64>,
    /// Guest network egress state (`disabled` or `enabled`).
    pub network_egress: String,
    /// Human-readable reason if unavailable or errored.
    pub reason: Option<String>,
}

/// Combined source-backed telemetry snapshot for the Control Room.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TelemetrySnapshot {
    /// UTC epoch seconds when this snapshot was collected.
    pub collected_at_epoch_secs: u64,
    /// Host OS metrics.
    pub host: HostTelemetry,
    /// Local GPU metrics.
    pub gpu: GpuTelemetry,
    /// Local inference metrics.
    pub inference: InferenceTelemetry,
    /// Isolated guest VM metrics.
    pub vm: GuestVmTelemetry,
}

/// Kind of entry in a guest directory listing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuestFileKind {
    /// Regular file.
    File,
    /// Directory.
    Directory,
    /// Symbolic link.
    Symlink,
    /// Other special entry.
    Other,
}

/// Single entry returned by the guest file browser.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestFileEntry {
    /// Entry basename.
    pub name: String,
    /// Full guest path.
    pub path: String,
    /// Entry kind.
    pub kind: GuestFileKind,
    /// Size in bytes.
    pub size_bytes: u64,
    /// Last modified timestamp string from guest.
    pub modified: String,
    /// POSIX permissions string.
    pub permissions: String,
}

/// Bounded guest directory listing response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestDirectoryListing {
    /// Canonicalized/requested guest directory path.
    pub path: String,
    /// Entries in the directory.
    pub entries: Vec<GuestFileEntry>,
    /// Whether the listing was truncated at the maximum entry cap.
    pub truncated: bool,
}

/// Metadata for a captured VM screenshot in the Control Room history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VmScreenshotEntry {
    /// Unique screenshot identifier (for example `shot-1`).
    pub screenshot_id: String,
    /// UTC epoch seconds when captured.
    pub captured_at_epoch_secs: u64,
    /// MIME media type (for example `image/png`).
    pub media_type: String,
    /// Image width in pixels, if known.
    pub width: Option<u32>,
    /// Image height in pixels, if known.
    pub height: Option<u32>,
    /// Exact byte length.
    pub byte_len: u64,
    /// Capture source (`manual` or `task`).
    pub source: String,
}

/// Captured VM screenshot bytes and metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VmScreenshotPayload {
    /// Screenshot metadata.
    pub entry: VmScreenshotEntry,
    /// Raw encoded image bytes.
    pub bytes: Vec<u8>,
}

/// Operator quick actions exposed by the Control Room left panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuickActionKind {
    /// Launch a terminal window inside the isolated guest desktop.
    OpenTerminal,
    /// Launch a browser window inside the isolated guest desktop.
    OpenBrowser,
    /// Capture a live screenshot from the isolated guest desktop.
    CaptureScreenshot,
    /// Launch the file manager inside the isolated guest desktop.
    OpenFileManager,
}

/// Result of executing a Control Room quick action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuickActionResult {
    /// Action that was executed.
    pub action: QuickActionKind,
    /// Whether the action succeeded.
    pub ok: bool,
    /// Concise status message for the operator.
    pub message: String,
    /// Optional screenshot metadata when `action == CaptureScreenshot`.
    pub screenshot: Option<VmScreenshotEntry>,
}

/// Log severity level for the Control Room log viewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogSeverity {
    /// Informational event.
    Info,
    /// Warning condition.
    Warn,
    /// Error condition.
    Error,
}

/// Timestamped, source-tagged Control Room log entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlRoomLogEntry {
    /// Monotonic log sequence number.
    pub seq: u64,
    /// UTC epoch seconds.
    pub timestamp_epoch_secs: u64,
    /// Severity level.
    pub severity: LogSeverity,
    /// Subsystem source (`orchestrator`, `vm`, `inference`, `policy`, `api`).
    pub source: String,
    /// Optional associated task ID.
    pub task_id: Option<String>,
    /// Redacted log message.
    pub message: String,
}
