//! M5 Control Room API boundary, security guards, and service contracts for `rusted-api`.
//!
//! **Target milestone:** M5 — Workspace broker and Control Room.
//! **Owns:** Loopback-only bind validation, Host/Origin/CSRF/session-token guards,
//! bounded request validation, redacted API errors, and `ControlRoomService` routing.
//! **Must not own:** Direct privileged OS, QMP, SSH, SQLite, or raw host FS operations.

#[cfg(feature = "axum-server")]
pub mod axum_router;
pub mod contracts;
pub mod error;
pub mod projects;
pub mod security;
pub mod service;
pub use projects::ProjectService;

#[cfg(feature = "axum-server")]
pub use axum_router::{
    ApiRejection, AppState, bind_loopback_listener, build_router, serve_control_room,
    serve_on_listener,
};
pub use contracts::{
    ArtifactPayload, ArtifactSummary, ControlRoomEvent, ControlRoomLogEntry, GpuTelemetry,
    GuestDirectoryListing, GuestFileEntry, GuestFileKind, GuestVmTelemetry, HealthReport,
    HealthStatus, HostTelemetry, InferenceTelemetry, LearningNoteEditRequest, LogSeverity,
    MAX_OBJECTIVE_LEN, MAX_REVIEWER_NOTE_LEN, MAX_TASK_LIST_LIMIT, MetricState, QuickActionKind,
    QuickActionResult, SkillRollbackRequest, SubmitApprovalRequest, SubmitTaskRequest,
    TaskDetailView, TaskInstructionRequest, TaskListQuery, TaskSummary, TelemetrySnapshot,
    VmDisplayStreamStatus, VmScreenshotEntry, VmScreenshotPayload,
};
pub use error::{ApiError, RedactedErrorResponse};
pub use rusted_types::ScaffoldDescriptor;
pub use security::{
    ApiRequest, ApiSecurityGuard, CsrfToken, DEFAULT_CONTROL_ROOM_PORT, DEFAULT_MAX_BODY_BYTES,
    HttpMethod, LoopbackBindConfig, MIN_SECURITY_TOKEN_LEN, SessionToken, constant_time_eq,
};
pub use service::{ApiFuture, ApiResponse, ControlRoomApiHandler, ControlRoomService};

/// M0 scaffolding metadata for `rusted-api` (preserved for workspace diagnostics).
pub const SCAFFOLD: ScaffoldDescriptor = ScaffoldDescriptor {
    crate_name: "rusted-api",
    target_milestone: "M5",
    responsibility: "Loopback-only Axum control API and request validation",
};

/// Architectural crate dependencies wired for `rusted-api`.
pub const DEPENDENCY_SCAFFOLDS: &[ScaffoldDescriptor] = &[rusted_agent::SCAFFOLD];

/// Returns the M0 scaffolding descriptor for `rusted-api`.
#[must_use]
pub const fn scaffold_info() -> ScaffoldDescriptor {
    SCAFFOLD
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusted_storage::{ArtifactId, ArtifactKind, Sha256Hex};
    use rusted_types::{
        ApprovalDecision, ApprovalRecord, ApprovalRequest, Capability, ErrorCategory, PlanStepId,
        RiskTier, TaskId, TaskState, VersionedContract,
    };
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::{Arc, Mutex};
    use tokio::sync::broadcast;

    const TEST_SESSION_TOKEN: &str = "session-token-0123456789abcdef";
    const TEST_CSRF_TOKEN: &str = "csrf-token-0123456789abcdef01";

    struct MockControlRoomService {
        tasks: Mutex<BTreeMap<String, TaskSummary>>,
        events_tx: broadcast::Sender<ControlRoomEvent>,
    }

    impl MockControlRoomService {
        fn new() -> Self {
            let (events_tx, _) = broadcast::channel(32);
            Self {
                tasks: Mutex::new(BTreeMap::new()),
                events_tx,
            }
        }
    }

    impl ControlRoomService for MockControlRoomService {
        fn submit_task<'a>(
            &'a self,
            req: SubmitTaskRequest,
        ) -> ApiFuture<'a, Result<TaskSummary, ApiError>> {
            Box::pin(async move {
                let task_id = TaskId::new("task-001")?;
                let summary = TaskSummary {
                    task_id: task_id.clone(),
                    objective: req.objective,
                    state: TaskState::Queued,
                    workspace_grant_id: req.workspace_grant_id.map(|g| g.to_string()),
                    created_at_epoch_secs: 1_700_000_000,
                    updated_at_epoch_secs: 1_700_000_000,
                    terminal_summary: None,
                    pending_approval_count: 0,
                };
                {
                    let mut guard = self.tasks.lock().map_err(|_| ApiError::Internal)?;
                    guard.insert(task_id.as_str().to_string(), summary.clone());
                }
                let _ = self
                    .events_tx
                    .send(ControlRoomEvent::TaskCreated(summary.clone()));
                Ok(summary)
            })
        }

        fn list_tasks<'a>(
            &'a self,
            _query: TaskListQuery,
        ) -> ApiFuture<'a, Result<Vec<TaskSummary>, ApiError>> {
            Box::pin(async move {
                let guard = self.tasks.lock().map_err(|_| ApiError::Internal)?;
                Ok(guard.values().cloned().collect())
            })
        }

        fn get_task_detail<'a>(
            &'a self,
            task_id: &'a TaskId,
        ) -> ApiFuture<'a, Result<TaskDetailView, ApiError>> {
            Box::pin(async move {
                let guard = self.tasks.lock().map_err(|_| ApiError::Internal)?;
                let summary = guard
                    .get(task_id.as_str())
                    .cloned()
                    .ok_or(ApiError::NotFound { resource: "task" })?;
                Ok(TaskDetailView {
                    summary,
                    plan: None,
                    approvals: Vec::new(),
                    audit_events: Vec::new(),
                    artifacts: Vec::new(),
                    subtasks: Vec::new(),
                    plan_revisions: Vec::new(),
                    conversation: Vec::new(),
                    gui_actions: Vec::new(),
                    controls: rusted_types::TaskExecutionControls::default(),
                })
            })
        }

        fn submit_approval<'a>(
            &'a self,
            req: SubmitApprovalRequest,
        ) -> ApiFuture<'a, Result<TaskSummary, ApiError>> {
            Box::pin(async move {
                let mut guard = self.tasks.lock().map_err(|_| ApiError::Internal)?;
                let summary = guard
                    .get_mut(req.task_id.as_str())
                    .ok_or(ApiError::NotFound { resource: "task" })?;
                summary.state = match req.decision {
                    ApprovalDecision::Approved => TaskState::Executing,
                    ApprovalDecision::Rejected | ApprovalDecision::Cancelled => {
                        TaskState::Cancelled
                    }
                    ApprovalDecision::TimedOut => TaskState::TimedOut,
                };
                summary.updated_at_epoch_secs = 1_700_000_010;
                let updated = summary.clone();

                let approval_req = ApprovalRequest {
                    approval_id: "appr-1".to_string(),
                    task_id: req.task_id.clone(),
                    step_id: req.step_id,
                    tool_name: "guest_shell".to_string(),
                    arguments: BTreeMap::new(),
                    risk_tier: RiskTier::High,
                    capabilities: BTreeSet::from([Capability::GuestShell]),
                    reason: "operator approval required".to_string(),
                    expires_at_epoch_secs: 1_700_000_300,
                };
                let _ = self
                    .events_tx
                    .send(ControlRoomEvent::ApprovalResolved(ApprovalRecord {
                        request: approval_req,
                        decision: req.decision,
                        reviewer_note: req.reviewer_note,
                    }));
                Ok(updated)
            })
        }

        fn cancel_task<'a>(
            &'a self,
            task_id: &'a TaskId,
        ) -> ApiFuture<'a, Result<TaskSummary, ApiError>> {
            Box::pin(async move {
                let mut guard = self.tasks.lock().map_err(|_| ApiError::Internal)?;
                let summary = guard
                    .get_mut(task_id.as_str())
                    .ok_or(ApiError::NotFound { resource: "task" })?;
                let previous = summary.state;
                summary.state = TaskState::Cancelled;
                summary.updated_at_epoch_secs = 1_700_000_020;
                let updated = summary.clone();
                let _ = self.events_tx.send(ControlRoomEvent::TaskStateChanged {
                    task_id: task_id.clone(),
                    previous,
                    current: TaskState::Cancelled,
                });
                Ok(updated)
            })
        }

        fn get_artifact<'a>(
            &'a self,
            task_id: &'a TaskId,
            artifact_id: &'a ArtifactId,
        ) -> ApiFuture<'a, Result<ArtifactPayload, ApiError>> {
            Box::pin(async move {
                let sha = Sha256Hex::new("a".repeat(64)).map_err(|_| ApiError::Internal)?;
                Ok(ArtifactPayload {
                    summary: ArtifactSummary {
                        artifact_id: artifact_id.clone(),
                        task_id: task_id.clone(),
                        step_id: None,
                        kind: ArtifactKind::Screenshot,
                        media_type: "image/png".to_string(),
                        sha256_hex: sha,
                        byte_len: 4,
                        created_at_epoch_secs: 1_700_000_005,
                    },
                    bytes: vec![1, 2, 3, 4],
                })
            })
        }

        fn health<'a>(&'a self) -> ApiFuture<'a, Result<HealthReport, ApiError>> {
            Box::pin(async move { Ok(HealthReport::new(HealthStatus::Healthy, 1, 0, true, true)) })
        }

        fn subscribe_events(
            &self,
            _task_id: Option<TaskId>,
        ) -> Result<broadcast::Receiver<ControlRoomEvent>, ApiError> {
            Ok(self.events_tx.subscribe())
        }
    }

    fn make_guard(
        max_body_bytes: usize,
    ) -> Result<(LoopbackBindConfig, ApiSecurityGuard), ApiError> {
        let bind = LoopbackBindConfig::default_local();
        let session = SessionToken::new(TEST_SESSION_TOKEN)?;
        let csrf = CsrfToken::new(TEST_CSRF_TOKEN)?;
        let guard = ApiSecurityGuard::new(&bind, session, csrf, max_body_bytes)?;
        Ok((bind, guard))
    }

    fn valid_get(path: &str) -> ApiRequest {
        ApiRequest {
            method: HttpMethod::Get,
            path: path.to_string(),
            host: Some("127.0.0.1:8484".to_string()),
            origin: Some("http://127.0.0.1:8484".to_string()),
            csrf_token: None,
            authorization: Some(format!("Bearer {TEST_SESSION_TOKEN}")),
            body: Vec::new(),
        }
    }

    fn valid_post(path: &str, body: Vec<u8>) -> ApiRequest {
        ApiRequest {
            method: HttpMethod::Post,
            path: path.to_string(),
            host: Some("127.0.0.1:8484".to_string()),
            origin: Some("http://127.0.0.1:8484".to_string()),
            csrf_token: Some(TEST_CSRF_TOKEN.to_string()),
            authorization: Some(format!("Bearer {TEST_SESSION_TOKEN}")),
            body,
        }
    }

    #[test]
    fn scaffold_identifies_m5_target_and_dependencies() {
        let info = scaffold_info();
        assert_eq!(info.crate_name, "rusted-api");
        assert_eq!(info.target_milestone, "M5");
        assert_eq!(DEPENDENCY_SCAFFOLDS.len(), 1);
    }

    #[test]
    fn loopback_bind_config_accepts_localhost_and_rejects_non_loopback() {
        assert!(LoopbackBindConfig::parse("127.0.0.1:8787").is_ok());
        assert!(LoopbackBindConfig::parse("[::1]:8787").is_ok());

        for bad in [
            "0.0.0.0:8787",
            "[::]:8787",
            "192.168.1.50:8787",
            "10.0.0.5:8787",
            "8.8.8.8:8787",
        ] {
            let res = LoopbackBindConfig::parse(bad);
            assert!(
                matches!(res, Err(ApiError::InvalidBindAddress { .. })),
                "expected InvalidBindAddress for {bad}"
            );
        }
    }

    #[test]
    fn security_guard_rejects_foreign_host_origin_csrf_bearer_and_oversized_body()
    -> Result<(), Box<dyn std::error::Error>> {
        let (_, guard) = make_guard(64)?;

        let mut foreign_host = valid_get("/api/v1/health");
        foreign_host.host = Some("evil.example:8787".to_string());
        assert!(matches!(
            guard.validate_request(&foreign_host),
            Err(ApiError::Forbidden { .. })
        ));

        let mut wildcard_origin = valid_get("/api/v1/health");
        wildcard_origin.origin = Some("*".to_string());
        assert!(matches!(
            guard.validate_request(&wildcard_origin),
            Err(ApiError::Forbidden { .. })
        ));

        let mut foreign_origin = valid_post("/api/v1/tasks", b"{}".to_vec());
        foreign_origin.origin = Some("https://attacker.example".to_string());
        assert!(matches!(
            guard.validate_request(&foreign_origin),
            Err(ApiError::Forbidden { .. })
        ));

        let mut missing_origin_post = valid_post("/api/v1/tasks", b"{}".to_vec());
        missing_origin_post.origin = None;
        assert!(matches!(
            guard.validate_request(&missing_origin_post),
            Err(ApiError::Forbidden { .. })
        ));

        let mut missing_csrf = valid_post("/api/v1/tasks", b"{}".to_vec());
        missing_csrf.csrf_token = None;
        assert!(matches!(
            guard.validate_request(&missing_csrf),
            Err(ApiError::Forbidden { .. })
        ));

        let mut bad_bearer = valid_get("/api/v1/health");
        bad_bearer.authorization = Some("Bearer wrong-token-0123456789".to_string());
        assert!(matches!(
            guard.validate_request(&bad_bearer),
            Err(ApiError::Unauthorized { .. })
        ));

        let oversized = valid_post("/api/v1/tasks", vec![b'a'; 65]);
        assert!(matches!(
            guard.validate_request(&oversized),
            Err(ApiError::PayloadTooLarge {
                max_bytes: 64,
                actual_bytes: 65
            })
        ));

        Ok(())
    }

    #[test]
    fn redacted_error_responses_never_leak_internal_details_or_secrets() {
        let internal = ApiError::Internal.into_redacted_response();
        assert_eq!(internal.status_code, 500);
        assert_eq!(internal.category, ErrorCategory::Permanent);
        assert_eq!(internal.message, "internal control room error");

        let host_path_err = ApiError::InvalidRequest {
            message: "failed reading /home/user/.ssh/id_rsa".to_string(),
        }
        .into_redacted_response();
        assert!(!host_path_err.message.contains("/home/"));
        assert!(!host_path_err.message.contains(".ssh"));
    }

    #[tokio::test]
    async fn control_room_handler_routes_lifecycle_and_delivers_broadcast_events()
    -> Result<(), Box<dyn std::error::Error>> {
        let (bind, guard) = make_guard(DEFAULT_MAX_BODY_BYTES)?;
        let service = Arc::new(MockControlRoomService::new());
        let handler = ControlRoomApiHandler::new(bind, guard, service);
        let mut rx = handler.subscribe_events(None)?;

        // 1. Health
        let health_resp = handler.handle_request(valid_get("/api/v1/health")).await;
        assert_eq!(health_resp.status_code, 200);
        let health: VersionedContract<HealthReport> = serde_json::from_slice(&health_resp.body)?;
        assert_eq!(health.payload.status, HealthStatus::Healthy);

        // 2. Submit task
        let submit_body = serde_json::to_vec(&SubmitTaskRequest {
            objective: "Inspect staged repo".to_string(),
            workspace_grant_id: None,
            workspace_mode: None,
        })?;
        let submit_resp = handler
            .handle_request(valid_post("/api/v1/tasks", submit_body))
            .await;
        assert_eq!(submit_resp.status_code, 201);
        let created: VersionedContract<TaskSummary> = serde_json::from_slice(&submit_resp.body)?;
        assert_eq!(created.payload.state, TaskState::Queued);

        let ev1 = rx.recv().await?;
        assert!(matches!(ev1, ControlRoomEvent::TaskCreated(_)));

        // 3. List & detail
        let list_resp = handler.handle_request(valid_get("/api/v1/tasks")).await;
        assert_eq!(list_resp.status_code, 200);
        let detail_resp = handler
            .handle_request(valid_get("/api/v1/tasks/task-001"))
            .await;
        assert_eq!(detail_resp.status_code, 200);

        // 4. Submit approval
        let approval_body = serde_json::to_vec(&SubmitApprovalRequest {
            task_id: TaskId::new("task-001")?,
            step_id: PlanStepId::new("step-1")?,
            decision: ApprovalDecision::Approved,
            reviewer_note: Some("verified".to_string()),
        })?;
        let approval_resp = handler
            .handle_request(valid_post(
                "/api/v1/tasks/task-001/approvals",
                approval_body,
            ))
            .await;
        assert_eq!(approval_resp.status_code, 200);
        let approved: VersionedContract<TaskSummary> = serde_json::from_slice(&approval_resp.body)?;
        assert_eq!(approved.payload.state, TaskState::Executing);

        let ev2 = rx.recv().await?;
        assert!(matches!(ev2, ControlRoomEvent::ApprovalResolved(_)));

        // 5. Cancel task
        let cancel_resp = handler
            .handle_request(valid_post("/api/v1/tasks/task-001/cancel", Vec::new()))
            .await;
        assert_eq!(cancel_resp.status_code, 200);
        let cancelled: VersionedContract<TaskSummary> = serde_json::from_slice(&cancel_resp.body)?;
        assert_eq!(cancelled.payload.state, TaskState::Cancelled);

        let ev3 = rx.recv().await?;
        assert!(matches!(
            ev3,
            ControlRoomEvent::TaskStateChanged {
                current: TaskState::Cancelled,
                ..
            }
        ));

        // 6. Get artifact
        let artifact_resp = handler
            .handle_request(valid_get("/api/v1/tasks/task-001/artifacts/art-1"))
            .await;
        assert_eq!(artifact_resp.status_code, 200);
        let artifact: VersionedContract<ArtifactPayload> =
            serde_json::from_slice(&artifact_resp.body)?;
        assert_eq!(artifact.payload.bytes, vec![1, 2, 3, 4]);

        Ok(())
    }
}
