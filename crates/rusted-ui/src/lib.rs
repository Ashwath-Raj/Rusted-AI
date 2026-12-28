//! Leptos Control Room UI components, typed API client, and supervision console.
//!
//! **Target milestone:** M5 — Workspace broker and Control Room.
//! **Owns:** Leptos components, state view-models, API client, and accessible UX.
//! **Must not own:** Inference/model loading, SQLite, or direct QMP/SSH/host-FS operations.

pub mod assets;
pub mod client;
#[cfg(feature = "leptos-ui")]
pub mod components;
#[cfg(feature = "ssr")]
mod projects;
pub mod state;
pub mod styles;
#[cfg(feature = "ssr")]
pub use projects::{format_project_time, render_project};

pub use assets::{CONTROL_ROOM_JS, RUSTED_AI_MARK_SVG};

pub use client::{
    ApiClientConfig, ApiRequestSpec, ControlRoomApiClient, MIN_UI_TOKEN_LEN, SessionCredentials,
    SubmitApprovalPayload, SubmitTaskPayload, validate_artifact_id,
};
#[cfg(feature = "leptos-ui")]
pub use components::{
    ControlRoomApp, OverviewPanel, RuntimeHealthPanel, SettingsPanel, TaskDetailPanel,
    TaskQueuePanel, TaskSubmitForm,
};
use rusted_types::ScaffoldDescriptor;
pub use state::{
    ApprovalPanelState, EventStreamBuffer, EvidenceStage, MAX_SSE_RECONNECT_MS,
    MAX_UI_EVENT_BUFFER, MIN_SSE_RECONNECT_MS, NavSection, SubsystemHealth, ThemeMode,
    UiArtifactSummary, UiDiffEntry, UiHealthSnapshot, UiTaskDetail, UiTaskSummary,
    classify_audit_event_stage, escape_html, filter_tasks, format_safe_diff_line,
    queue_priority_rank, risk_tier_badge, sort_tasks_by_operator_priority,
};
pub use styles::CONTROL_ROOM_CSS;
use thiserror::Error;

/// M0/M5 metadata for `rusted-ui` (preserved for workspace diagnostics).
pub const SCAFFOLD: ScaffoldDescriptor = ScaffoldDescriptor {
    crate_name: "rusted-ui",
    target_milestone: "M5",
    responsibility: "Leptos Control Room components and user supervision interactions",
};

/// Errors produced by the Control Room UI subsystem.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum UiError {
    /// Input or configuration validation error.
    #[error("control room validation error: {0}")]
    Validation(String),

    /// JSON serialization or deserialization error.
    #[error("control room serialization error: {0}")]
    Serialization(String),

    /// Requested API or UI capability is unavailable.
    #[error("control room capability unavailable: {0}")]
    Unavailable(String),
}

/// Returns the crate descriptor for `rusted-ui`.
#[must_use]
pub const fn scaffold_info() -> ScaffoldDescriptor {
    SCAFFOLD
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusted_types::{
        ApprovalDecision, ApprovalRequest, Capability, PlanStepId, RiskTier, TaskAuditEvent,
        TaskAuditEventKind, TaskId, TaskState,
    };
    use std::collections::{BTreeMap, BTreeSet};

    fn sample_summary(id: &str, state: TaskState, updated: u64) -> Result<UiTaskSummary, UiError> {
        let task_id = TaskId::new(id).map_err(|e| UiError::Validation(e.to_string()))?;
        Ok(UiTaskSummary {
            task_id,
            objective: format!("Objective for {id}"),
            state,
            current_step: None,
            workspace_grant_id: None,
            pending_approval_count: usize::from(state == TaskState::AwaitingApproval),
            created_at_epoch_secs: 100,
            updated_at_epoch_secs: updated,
            terminal_summary: None,
        })
    }

    #[test]
    fn scaffold_identifies_m5_target() {
        let info = scaffold_info();
        assert_eq!(info.crate_name, "rusted-ui");
        assert_eq!(info.target_milestone, "M5");
    }

    #[test]
    fn control_room_refreshes_on_emitted_sse_event_and_renders_audit_summary_fields() {
        assert!(CONTROL_ROOM_JS.contains("addEventListener(\"control_room_event\""));
        assert!(CONTROL_ROOM_JS.contains("refreshHealth()"));
        assert!(CONTROL_ROOM_JS.contains("Events connected"));
        assert!(CONTROL_ROOM_JS.contains("refreshTasks();"));
        assert!(CONTROL_ROOM_JS.contains("Promise.all([refreshHealth(), refreshTelemetry()])"));
        assert!(CONTROL_ROOM_JS.contains("ev.summary"));
        assert!(CONTROL_ROOM_JS.contains("ev.sequence"));
        assert!(CONTROL_ROOM_JS.contains("t.inference.last_latency_ms"));
        assert!(CONTROL_ROOM_JS.contains("esc(JSON.stringify(req.arguments"));
        assert!(CONTROL_ROOM_JS.contains("esc(req.reason)"));
        assert!(!CONTROL_ROOM_JS.contains("req.action_summary"));
        assert!(CONTROL_ROOM_JS.contains("Request rejected."));
        assert!(CONTROL_ROOM_JS.contains("detail.summary.pending_approval_count > 0"));
        assert!(!CONTROL_ROOM_JS.contains("Decode Rate"));
        assert!(CONTROL_ROOM_JS.contains("ev.state"));
        assert!(!CONTROL_ROOM_JS.contains("ev.detail"));
        assert!(CONTROL_ROOM_JS.contains("vm_screenshot_captured"));
        assert!(CONTROL_ROOM_JS.contains("vm_display_status_changed"));
        assert!(CONTROL_ROOM_JS.contains("Pause Live"));
        assert!(CONTROL_ROOM_JS.contains("Resume Live"));
        assert!(CONTROL_ROOM_JS.contains("Next screenshot in "));
        assert!(CONTROL_ROOM_JS.contains(".slice(0, 100)"));
        assert!(CONTROL_ROOM_JS.contains("capture_failed"));
        assert!(CONTROL_ROOM_JS.contains("lastCaptureAtMs"));
        assert!(CONTROL_ROOM_JS.contains("nextCaptureAtMs"));
        assert!(!CONTROL_ROOM_JS.contains("Guest Online (Screenshot Mode)"));
    }

    #[test]
    fn queue_ordering_matches_approved_operator_priority() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut tasks = vec![
            sample_summary("t-done", TaskState::Completed, 999)?,
            sample_summary("t-fail", TaskState::Failed, 999)?,
            sample_summary("t-run", TaskState::Executing, 999)?,
            sample_summary("t-block", TaskState::Blocked, 500)?,
            sample_summary("t-approve-old", TaskState::AwaitingApproval, 100)?,
            sample_summary("t-approve-new", TaskState::AwaitingApproval, 200)?,
        ];
        sort_tasks_by_operator_priority(&mut tasks);
        let ordered: Vec<&str> = tasks.iter().map(|t| t.task_id.as_str()).collect();
        assert_eq!(
            ordered,
            vec![
                "t-approve-new",
                "t-approve-old",
                "t-block",
                "t-run",
                "t-fail",
                "t-done",
            ]
        );
        Ok(())
    }

    #[test]
    fn evidence_stages_never_merge_proposed_authorized_executed_observed_verified()
    -> Result<(), Box<dyn std::error::Error>> {
        let tid = TaskId::new("task-ev-1")?;
        let ev_prop = TaskAuditEvent {
            sequence: 1,
            task_id: tid.clone(),
            state: TaskState::Planning,
            kind: TaskAuditEventKind::StateTransition,
            step_id: None,
            summary: "planned".to_string(),
        };
        let ev_auth = TaskAuditEvent {
            sequence: 2,
            task_id: tid.clone(),
            state: TaskState::Validating,
            kind: TaskAuditEventKind::PolicyEvaluated,
            step_id: None,
            summary: "authorized".to_string(),
        };
        let ev_exec = TaskAuditEvent {
            sequence: 3,
            task_id: tid.clone(),
            state: TaskState::Executing,
            kind: TaskAuditEventKind::ToolExecuted,
            step_id: None,
            summary: "executed".to_string(),
        };
        let ev_obs = TaskAuditEvent {
            sequence: 4,
            task_id: tid.clone(),
            state: TaskState::Observing,
            kind: TaskAuditEventKind::StateTransition,
            step_id: None,
            summary: "observed".to_string(),
        };
        let ev_ver = TaskAuditEvent {
            sequence: 5,
            task_id: tid,
            state: TaskState::Completed,
            kind: TaskAuditEventKind::VerificationRecorded,
            step_id: None,
            summary: "verified".to_string(),
        };
        assert_eq!(
            classify_audit_event_stage(&ev_prop),
            EvidenceStage::Proposed
        );
        assert_eq!(
            classify_audit_event_stage(&ev_auth),
            EvidenceStage::Authorized
        );
        assert_eq!(
            classify_audit_event_stage(&ev_exec),
            EvidenceStage::Executed
        );
        assert_eq!(classify_audit_event_stage(&ev_obs), EvidenceStage::Observed);
        assert_eq!(classify_audit_event_stage(&ev_ver), EvidenceStage::Verified);
        Ok(())
    }

    #[test]
    fn approval_panel_enforces_expiry_diff_inspection_confirmation_and_double_submit()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut caps = BTreeSet::new();
        caps.insert(Capability::WorkspaceCopyBack);
        let req = ApprovalRequest {
            approval_id: "apr-1".to_string(),
            task_id: TaskId::new("task-apr-1")?,
            step_id: PlanStepId::new("step-copy")?,
            tool_name: "workspace_copy_back".to_string(),
            arguments: BTreeMap::new(),
            risk_tier: RiskTier::High,
            capabilities: caps,
            reason: "copy back".to_string(),
            expires_at_epoch_secs: 500,
        };
        let mut st = ApprovalPanelState::default();
        // Missing confirmation.
        assert!(
            st.can_submit(&req, ApprovalDecision::Approved, 100)
                .is_err()
        );
        st.confirmed_approval_id = Some("apr-1".to_string());
        // Missing diff inspection for workspace copy-back.
        assert!(
            st.can_submit(&req, ApprovalDecision::Approved, 100)
                .is_err()
        );
        st.diff_viewed_approval_id = Some("apr-1".to_string());
        // Expired request rejected.
        assert!(
            st.can_submit(&req, ApprovalDecision::Approved, 501)
                .is_err()
        );
        // Valid before expiry.
        st.can_submit(&req, ApprovalDecision::Approved, 400)?;
        // Double submit blocked once in flight.
        st.in_flight_approval_id = Some("apr-1".to_string());
        assert!(
            st.can_submit(&req, ApprovalDecision::Approved, 400)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn diff_rendering_escapes_html_and_sse_buffer_deduplicates_with_bounded_backoff()
    -> Result<(), Box<dyn std::error::Error>> {
        let entry = UiDiffEntry {
            rel_path: "src/<script>alert(1)</script>.rs".to_string(),
            change_kind: "modified".to_string(),
            sha256_hex: Some("abc&123".to_string()),
            preview_text: None,
        };
        let rendered = format_safe_diff_line(&entry);
        assert!(!rendered.contains("<script>"));
        assert!(rendered.contains("&lt;script&gt;"));

        let mut buf = EventStreamBuffer::new();
        let tid = TaskId::new("task-sse-1")?;
        let ev = TaskAuditEvent {
            sequence: 1,
            task_id: tid,
            state: TaskState::Queued,
            kind: TaskAuditEventKind::StateTransition,
            step_id: None,
            summary: "queued".to_string(),
        };
        assert!(buf.push_dedup(ev.clone()));
        assert!(!buf.push_dedup(ev));
        assert_eq!(buf.events().len(), 1);
        assert_eq!(buf.next_reconnect_delay_ms(), 1_000);
        assert_eq!(buf.next_reconnect_delay_ms(), 2_000);
        buf.reset_backoff();
        assert_eq!(buf.next_reconnect_delay_ms(), 1_000);
        Ok(())
    }

    #[test]
    fn api_client_enforces_loopback_and_never_places_tokens_in_urls_or_logs()
    -> Result<(), Box<dyn std::error::Error>> {
        assert!(ApiClientConfig::new("http://192.168.1.10:8787").is_err());
        let cfg = ApiClientConfig::default();
        let client = ControlRoomApiClient::new(cfg);
        let creds =
            SessionCredentials::new("secret-session-token-123456", "secret-csrf-token-123456")?;
        let debug_str = format!("{creds:?}");
        assert!(!debug_str.contains("secret-session-token"));
        assert!(!debug_str.contains("secret-csrf-token"));

        let tid = TaskId::new("task-ui-1")?;
        let sse = client.sse_events_request(&creds, Some(&tid));
        assert!(!sse.url.contains("secret-session-token"));
        assert!(
            sse.headers
                .iter()
                .any(|(k, v)| k == "Authorization" && v.starts_with("Bearer "))
        );

        assert!(client.artifact_request(&creds, &tid, "../secret").is_err());
        let art = client.artifact_request(&creds, &tid, "shot-1")?;
        assert_eq!(
            art.url,
            "http://127.0.0.1:8484/api/v1/tasks/task-ui-1/artifacts/shot-1"
        );
        assert_eq!(ThemeMode::Dark.toggle(), ThemeMode::Light);
        assert!(CONTROL_ROOM_CSS.contains(":focus-visible"));
        assert!(CONTROL_ROOM_CSS.contains("@media (max-width: 959px)"));
        assert!(CONTROL_ROOM_CSS.contains("@media (prefers-reduced-motion: reduce)"));
        Ok(())
    }

    #[test]
    fn phase5_control_room_assets_wire_chat_default_learning_and_developer_details() {
        assert!(CONTROL_ROOM_JS.contains(r#"activeActivityTab: "chat""#));
        assert!(CONTROL_ROOM_JS.contains("telemetryOpen: false"));
        assert!(CONTROL_ROOM_JS.contains("function renderSafeMarkdown(raw)"));
        assert!(CONTROL_ROOM_JS.contains("const safe = esc(raw || \"\");"));
        assert!(CONTROL_ROOM_JS.contains("/ui/api/learning"));
        assert!(CONTROL_ROOM_JS.contains("/promote"));
        assert!(CONTROL_ROOM_JS.contains("/reject"));
        assert!(CONTROL_ROOM_JS.contains("/edit"));
        assert!(CONTROL_ROOM_JS.contains("/delete"));
        assert!(CONTROL_ROOM_JS.contains("/rollback"));
        assert!(CONTROL_ROOM_JS.contains("/instruct"));
        assert!(CONTROL_ROOM_JS.contains("conversation_appended"));
        assert!(CONTROL_ROOM_CSS.contains(".cr-chat-feed"));
        assert!(CONTROL_ROOM_CSS.contains(".cr-dev-details"));
        assert!(CONTROL_ROOM_CSS.contains(".cr-lesson-card"));
        assert!(CONTROL_ROOM_CSS.contains(r#".cr-grid[data-telemetry="closed"]"#));
        assert!(CONTROL_ROOM_CSS.contains("@media (min-width: 1280px)"));
    }
}
