//! Control Room application service trait and framework-agnostic HTTP router/handler.

use crate::contracts::{
    ArtifactPayload, ControlRoomEvent, ControlRoomLogEntry, GuestDirectoryListing, HealthReport,
    LearningNoteEditRequest, QuickActionKind, QuickActionResult, SkillRollbackRequest,
    SubmitApprovalRequest, SubmitTaskRequest, TaskDetailView, TaskInstructionRequest,
    TaskListQuery, TaskSummary, TelemetrySnapshot, VmScreenshotEntry, VmScreenshotPayload,
};
use crate::error::ApiError;
use crate::security::{ApiRequest, ApiSecurityGuard, HttpMethod, LoopbackBindConfig};
use rusted_storage::ArtifactId;
use rusted_types::{
    LearningMemorySnapshot, ReusableSkill, TaskId, TemporaryLesson, VersionedContract,
};
use serde::Serialize;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tokio::sync::broadcast;

/// Dyn-compatible boxed future returned by [`ControlRoomService`] methods.
pub type ApiFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Application-layer boundary consumed by the Control Room HTTP/Axum transport.
///
/// Implemented by `rusted-app` / `rusted-agent`; `rusted-api` never invokes QMP,
/// SSH, SQLite, or host filesystem operations directly.
pub trait ControlRoomService: Send + Sync {
    /// Validates and submits a new task for execution.
    fn submit_task<'a>(
        &'a self,
        req: SubmitTaskRequest,
    ) -> ApiFuture<'a, Result<TaskSummary, ApiError>>;

    /// Lists tasks matching `query`.
    fn list_tasks<'a>(
        &'a self,
        query: TaskListQuery,
    ) -> ApiFuture<'a, Result<Vec<TaskSummary>, ApiError>>;

    /// Fetches full task details, approvals, audit events, and artifact summaries.
    fn get_task_detail<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> ApiFuture<'a, Result<TaskDetailView, ApiError>>;

    /// Submits a human operator approval decision for a pending step.
    fn submit_approval<'a>(
        &'a self,
        req: SubmitApprovalRequest,
    ) -> ApiFuture<'a, Result<TaskSummary, ApiError>>;

    /// Requests cancellation of an active task.
    fn cancel_task<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> ApiFuture<'a, Result<TaskSummary, ApiError>>;

    /// Fetches bounded artifact bytes and metadata for a task artifact.
    fn get_artifact<'a>(
        &'a self,
        task_id: &'a TaskId,
        artifact_id: &'a ArtifactId,
    ) -> ApiFuture<'a, Result<ArtifactPayload, ApiError>>;

    /// Returns a safe Control Room health report.
    fn health<'a>(&'a self) -> ApiFuture<'a, Result<HealthReport, ApiError>>;

    /// Subscribes to live [`ControlRoomEvent`] updates, optionally scoped to `task_id`.
    fn subscribe_events(
        &self,
        task_id: Option<TaskId>,
    ) -> Result<broadcast::Receiver<ControlRoomEvent>, ApiError>;

    /// Collects a source-backed telemetry snapshot for host, GPU, inference, and guest VM.
    fn telemetry_snapshot(&self) -> ApiFuture<'_, Result<TelemetrySnapshot, ApiError>> {
        Box::pin(async {
            Err(ApiError::ServiceUnavailable {
                message: "telemetry provider not wired".to_string(),
            })
        })
    }

    /// Lists entries inside the isolated guest filesystem at `path` (defaults to guest home).
    fn list_guest_files<'a>(
        &'a self,
        _path: Option<&'a str>,
    ) -> ApiFuture<'a, Result<GuestDirectoryListing, ApiError>> {
        Box::pin(async {
            Err(ApiError::ServiceUnavailable {
                message: "guest file browser unavailable".to_string(),
            })
        })
    }

    /// Captures a live screenshot from the guest VM and appends it to screenshot history.
    fn capture_vm_screenshot(&self) -> ApiFuture<'_, Result<VmScreenshotEntry, ApiError>> {
        Box::pin(async {
            Err(ApiError::ServiceUnavailable {
                message: "guest screenshot capture unavailable".to_string(),
            })
        })
    }

    /// Lists captured VM screenshots in reverse chronological order.
    fn list_vm_screenshots(&self) -> ApiFuture<'_, Result<Vec<VmScreenshotEntry>, ApiError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    /// Fetches bytes and metadata for a captured VM screenshot by `screenshot_id`.
    fn get_vm_screenshot<'a>(
        &'a self,
        _screenshot_id: &'a str,
    ) -> ApiFuture<'a, Result<VmScreenshotPayload, ApiError>> {
        Box::pin(async {
            Err(ApiError::NotFound {
                resource: "vm_screenshot",
            })
        })
    }

    /// Clears the rolling VM screenshot history buffer.
    fn clear_vm_screenshots(&self) -> ApiFuture<'_, Result<(), ApiError>> {
        Box::pin(async { Ok(()) })
    }

    /// Triggers a bounded operator quick action inside the guest VM.
    fn trigger_quick_action(
        &self,
        _action: QuickActionKind,
    ) -> ApiFuture<'_, Result<QuickActionResult, ApiError>> {
        Box::pin(async {
            Err(ApiError::ServiceUnavailable {
                message: "guest quick actions unavailable".to_string(),
            })
        })
    }

    /// Lists recent timestamped Control Room log entries.
    fn list_logs(
        &self,
        _limit: usize,
    ) -> ApiFuture<'_, Result<Vec<ControlRoomLogEntry>, ApiError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    /// Pauses an active task between steps without cancelling it.
    fn pause_task<'a>(
        &'a self,
        _task_id: &'a TaskId,
    ) -> ApiFuture<'a, Result<TaskSummary, ApiError>> {
        Box::pin(async {
            Err(ApiError::ServiceUnavailable {
                message: "task pause is not supported by this service".to_string(),
            })
        })
    }

    /// Resumes a paused task after re-observing guest desktop state.
    fn resume_task<'a>(
        &'a self,
        _task_id: &'a TaskId,
    ) -> ApiFuture<'a, Result<TaskSummary, ApiError>> {
        Box::pin(async {
            Err(ApiError::ServiceUnavailable {
                message: "task resume is not supported by this service".to_string(),
            })
        })
    }

    /// Delivers a steering instruction or reconsideration prompt to an active task.
    fn send_task_instruction<'a>(
        &'a self,
        _task_id: &'a TaskId,
        _req: TaskInstructionRequest,
    ) -> ApiFuture<'a, Result<TaskSummary, ApiError>> {
        Box::pin(async {
            Err(ApiError::ServiceUnavailable {
                message: "task instruction delivery is not supported by this service".to_string(),
            })
        })
    }

    /// Fetches the current Learning & Memory overview, temporary notes, and reusable skills.
    fn get_learning_snapshot(&self) -> ApiFuture<'_, Result<LearningMemorySnapshot, ApiError>> {
        Box::pin(async { Ok(LearningMemorySnapshot::default()) })
    }

    /// Validates and promotes a temporary Brave lesson into persistent reusable skills.
    fn promote_learning_lesson<'a>(
        &'a self,
        _lesson_id: &'a str,
    ) -> ApiFuture<'a, Result<ReusableSkill, ApiError>> {
        Box::pin(async {
            Err(ApiError::ServiceUnavailable {
                message: "learning promotion is not wired".to_string(),
            })
        })
    }

    /// Rejects a temporary Brave lesson so it cannot influence future tasks.
    fn reject_learning_lesson<'a>(
        &'a self,
        _lesson_id: &'a str,
    ) -> ApiFuture<'a, Result<TemporaryLesson, ApiError>> {
        Box::pin(async {
            Err(ApiError::ServiceUnavailable {
                message: "learning rejection is not wired".to_string(),
            })
        })
    }

    /// Updates a temporary Brave lesson's Markdown content and metadata.
    fn edit_learning_lesson<'a>(
        &'a self,
        _lesson_id: &'a str,
        _req: LearningNoteEditRequest,
    ) -> ApiFuture<'a, Result<TemporaryLesson, ApiError>> {
        Box::pin(async {
            Err(ApiError::ServiceUnavailable {
                message: "learning note editing is not wired".to_string(),
            })
        })
    }

    /// Deletes a temporary Brave lesson from scratch notes.
    fn delete_learning_lesson<'a>(
        &'a self,
        _lesson_id: &'a str,
    ) -> ApiFuture<'a, Result<(), ApiError>> {
        Box::pin(async {
            Err(ApiError::ServiceUnavailable {
                message: "learning note deletion is not wired".to_string(),
            })
        })
    }

    /// Rolls back a promoted Brave skill to an earlier recorded version.
    fn rollback_learning_skill<'a>(
        &'a self,
        _skill_id: &'a str,
        _req: SkillRollbackRequest,
    ) -> ApiFuture<'a, Result<ReusableSkill, ApiError>> {
        Box::pin(async {
            Err(ApiError::ServiceUnavailable {
                message: "learning skill rollback is not wired".to_string(),
            })
        })
    }
}

/// Framework-agnostic HTTP response produced by [`ControlRoomApiHandler`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiResponse {
    /// HTTP status code.
    pub status_code: u16,
    /// Response `Content-Type` header value.
    pub content_type: &'static str,
    /// Serialized response body bytes.
    pub body: Vec<u8>,
}

impl ApiResponse {
    fn json_ok<T: Serialize>(status_code: u16, payload: &T) -> Self {
        match serde_json::to_vec(payload) {
            Ok(body) => Self {
                status_code,
                content_type: "application/json",
                body,
            },
            Err(_) => Self::from_error(&ApiError::Internal),
        }
    }

    fn from_error(err: &ApiError) -> Self {
        let redacted = err.into_redacted_response();
        let body = serde_json::to_vec(&redacted).unwrap_or_else(|_| {
            br#"{"schema_version":1,"status_code":500,"category":"permanent","code":"internal_error","message":"internal control room error"}"#.to_vec()
        });
        Self {
            status_code: redacted.status_code,
            content_type: "application/json",
            body,
        }
    }
}

/// Security-enforcing Control Room API handler ready to be wired into an Axum router.
pub struct ControlRoomApiHandler {
    bind_config: LoopbackBindConfig,
    guard: ApiSecurityGuard,
    service: Arc<dyn ControlRoomService>,
}

impl ControlRoomApiHandler {
    /// Creates a new [`ControlRoomApiHandler`] with validated loopback bind and security guard.
    #[must_use]
    pub fn new(
        bind_config: LoopbackBindConfig,
        guard: ApiSecurityGuard,
        service: Arc<dyn ControlRoomService>,
    ) -> Self {
        Self {
            bind_config,
            guard,
            service,
        }
    }

    /// Returns the validated [`LoopbackBindConfig`].
    #[must_use]
    pub const fn bind_config(&self) -> &LoopbackBindConfig {
        &self.bind_config
    }

    /// Returns the [`ApiSecurityGuard`] protecting this handler.
    #[must_use]
    pub const fn guard(&self) -> &ApiSecurityGuard {
        &self.guard
    }

    /// Returns the underlying [`ControlRoomService`].
    #[must_use]
    pub fn service(&self) -> &Arc<dyn ControlRoomService> {
        &self.service
    }

    /// Subscribes to live [`ControlRoomEvent`] updates via the underlying [`ControlRoomService`].
    pub fn subscribe_events(
        &self,
        task_id: Option<TaskId>,
    ) -> Result<broadcast::Receiver<ControlRoomEvent>, ApiError> {
        self.service.subscribe_events(task_id)
    }

    /// Validates security invariants and dispatches an [`ApiRequest`] to [`ControlRoomService`].
    pub async fn handle_request(&self, req: ApiRequest) -> ApiResponse {
        if let Err(err) = self.guard.validate_request(&req) {
            tracing::warn!(
                method = ?req.method,
                path = %req.path,
                code = err.code(),
                "control room API request rejected by security guard"
            );
            return ApiResponse::from_error(&err);
        }

        match self.route_request(req).await {
            Ok(response) => response,
            Err(err) => {
                tracing::warn!(code = err.code(), "control room API request failed");
                ApiResponse::from_error(&err)
            }
        }
    }

    async fn route_request(&self, req: ApiRequest) -> Result<ApiResponse, ApiError> {
        let path_only = req.path.split('?').next().unwrap_or(req.path.as_str());
        let segments: Vec<&str> = path_only
            .trim_matches('/')
            .split('/')
            .filter(|s| !s.is_empty())
            .collect();

        match (req.method, segments.as_slice()) {
            (HttpMethod::Get, ["api", "v1", "health"]) => {
                let report = self.service.health().await?;
                Ok(ApiResponse::json_ok(200, &VersionedContract::new(report)))
            }
            (HttpMethod::Post, ["api", "v1", "tasks"]) => {
                let payload: SubmitTaskRequest =
                    serde_json::from_slice(&req.body).map_err(|_| ApiError::InvalidRequest {
                        message: "invalid JSON body for task submission".to_string(),
                    })?;
                payload.validate()?;
                let summary = self.service.submit_task(payload).await?;
                Ok(ApiResponse::json_ok(201, &VersionedContract::new(summary)))
            }
            (HttpMethod::Get, ["api", "v1", "tasks"]) => {
                let query = if req.body.is_empty() {
                    TaskListQuery::default()
                } else {
                    serde_json::from_slice(&req.body).map_err(|_| ApiError::InvalidRequest {
                        message: "invalid JSON body for task list query".to_string(),
                    })?
                };
                query.validate()?;
                let tasks = self.service.list_tasks(query).await?;
                Ok(ApiResponse::json_ok(200, &VersionedContract::new(tasks)))
            }
            (HttpMethod::Get, ["api", "v1", "tasks", raw_task_id]) => {
                let task_id = TaskId::new(*raw_task_id)?;
                let detail = self.service.get_task_detail(&task_id).await?;
                Ok(ApiResponse::json_ok(200, &VersionedContract::new(detail)))
            }
            (HttpMethod::Get, ["api", "v1", "tasks", raw_task_id, "plan"]) => {
                let task_id = TaskId::new(*raw_task_id)?;
                let detail = self.service.get_task_detail(&task_id).await?;
                Ok(ApiResponse::json_ok(
                    200,
                    &VersionedContract::new(detail.plan),
                ))
            }
            (HttpMethod::Get, ["api", "v1", "tasks", raw_task_id, "events"]) => {
                let task_id = TaskId::new(*raw_task_id)?;
                let detail = self.service.get_task_detail(&task_id).await?;
                Ok(ApiResponse::json_ok(
                    200,
                    &VersionedContract::new(detail.audit_events),
                ))
            }
            (HttpMethod::Get, ["api", "v1", "tasks", raw_task_id, "approvals"]) => {
                let task_id = TaskId::new(*raw_task_id)?;
                let detail = self.service.get_task_detail(&task_id).await?;
                Ok(ApiResponse::json_ok(
                    200,
                    &VersionedContract::new(detail.approvals),
                ))
            }
            (HttpMethod::Get, ["api", "v1", "tasks", raw_task_id, "observations"]) => {
                let task_id = TaskId::new(*raw_task_id)?;
                let detail = self.service.get_task_detail(&task_id).await?;
                let observations: Vec<_> = detail
                    .audit_events
                    .into_iter()
                    .filter(|e| {
                        matches!(
                            e.kind,
                            rusted_types::TaskAuditEventKind::ToolExecuted
                                | rusted_types::TaskAuditEventKind::VerificationRecorded
                        )
                    })
                    .collect();
                Ok(ApiResponse::json_ok(
                    200,
                    &VersionedContract::new(observations),
                ))
            }
            (HttpMethod::Get, ["api", "v1", "tasks", raw_task_id, "results"]) => {
                let task_id = TaskId::new(*raw_task_id)?;
                let detail = self.service.get_task_detail(&task_id).await?;
                Ok(ApiResponse::json_ok(
                    200,
                    &VersionedContract::new(detail.summary),
                ))
            }
            (HttpMethod::Get, ["api", "v1", "tasks", raw_task_id, "artifacts"]) => {
                let task_id = TaskId::new(*raw_task_id)?;
                let detail = self.service.get_task_detail(&task_id).await?;
                Ok(ApiResponse::json_ok(
                    200,
                    &VersionedContract::new(detail.artifacts),
                ))
            }
            (HttpMethod::Get, ["api", "v1", "approvals"]) => {
                let pending_tasks = self
                    .service
                    .list_tasks(TaskListQuery {
                        states: Some(vec![rusted_types::TaskState::AwaitingApproval]),
                        limit: Some(200),
                        offset: None,
                    })
                    .await?;
                let mut pending = Vec::new();
                for task in pending_tasks {
                    let detail = self.service.get_task_detail(&task.task_id).await?;
                    for approval in detail.approvals {
                        if approval.decision.is_none() {
                            pending.push(approval);
                        }
                    }
                }
                Ok(ApiResponse::json_ok(200, &VersionedContract::new(pending)))
            }
            (HttpMethod::Post, ["api", "v1", "tasks", raw_task_id, "approvals"]) => {
                let path_task_id = TaskId::new(*raw_task_id)?;
                let payload: SubmitApprovalRequest =
                    serde_json::from_slice(&req.body).map_err(|_| ApiError::InvalidRequest {
                        message: "invalid JSON body for approval submission".to_string(),
                    })?;
                payload.validate()?;
                if payload.task_id != path_task_id {
                    return Err(ApiError::InvalidRequest {
                        message: "approval task_id does not match URL path task_id".to_string(),
                    });
                }
                let summary = self.service.submit_approval(payload).await?;
                Ok(ApiResponse::json_ok(200, &VersionedContract::new(summary)))
            }
            (HttpMethod::Post, ["api", "v1", "tasks", raw_task_id, "cancel"]) => {
                let task_id = TaskId::new(*raw_task_id)?;
                let summary = self.service.cancel_task(&task_id).await?;
                Ok(ApiResponse::json_ok(200, &VersionedContract::new(summary)))
            }
            (
                HttpMethod::Get,
                [
                    "api",
                    "v1",
                    "tasks",
                    raw_task_id,
                    "artifacts",
                    raw_artifact_id,
                ],
            ) => {
                let task_id = TaskId::new(*raw_task_id)?;
                let artifact_id =
                    ArtifactId::new(*raw_artifact_id).map_err(|_| ApiError::InvalidRequest {
                        message: "invalid artifact_id in URL path".to_string(),
                    })?;
                let artifact = self.service.get_artifact(&task_id, &artifact_id).await?;
                Ok(ApiResponse::json_ok(200, &VersionedContract::new(artifact)))
            }
            _ => Err(ApiError::NotFound {
                resource: "control room endpoint",
            }),
        }
    }
}
