//! Axum HTTP router, security middleware, and SSE event stream for the Control Room API.
//!
//! Gated behind `#[cfg(feature = "axum-server")]` until `axum` and `tower` are
//! enabled in workspace dependencies.

use crate::contracts::{ControlRoomEvent, SubmitApprovalRequest, SubmitTaskRequest, TaskListQuery};
use crate::error::{ApiError, RedactedErrorResponse};
use crate::security::{ApiSecurityGuard, HttpMethod, LoopbackBindConfig};
use crate::service::ControlRoomApiHandler;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures::stream::{self, Stream};
use rusted_storage::ArtifactId;
use rusted_types::{TaskId, VersionedContract};
use serde::Deserialize;
use std::convert::Infallible;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::broadcast::error::RecvError;

/// Shared Axum application state for the local Control Room server.
#[derive(Clone)]
pub struct AppState {
    /// Control Room API handler delegating to [`crate::ControlRoomService`].
    pub handler: Arc<ControlRoomApiHandler>,
    /// Request security guard enforcing Host, Origin, CSRF, bearer token, and body bounds.
    pub guard: Arc<ApiSecurityGuard>,
    /// Validated loopback-only bind configuration (`127.0.0.1` or `::1`).
    pub bind_config: LoopbackBindConfig,
    /// Optional Control Room CSS stylesheet served at `/assets/control_room.css`.
    pub control_room_css: &'static str,
}

impl AppState {
    /// Constructs [`AppState`] from a [`ControlRoomApiHandler`].
    #[must_use]
    pub fn new(handler: Arc<ControlRoomApiHandler>) -> Self {
        let guard = Arc::new(handler.guard().clone());
        let bind_config = handler.bind_config().clone();
        Self {
            handler,
            guard,
            bind_config,
            control_room_css: "body{margin:0;background:#0e1116;color:#e6edf3;font-family:system-ui,sans-serif;}",
        }
    }

    /// Overrides the stylesheet served at `/assets/control_room.css`.
    #[must_use]
    pub fn with_control_room_css(mut self, css: &'static str) -> Self {
        self.control_room_css = css;
        self
    }
}

/// Wrapper converting [`ApiError`] into a redacted JSON Axum response.
#[derive(Debug)]
pub struct ApiRejection(pub ApiError);

impl From<ApiError> for ApiRejection {
    fn from(err: ApiError) -> Self {
        Self(err)
    }
}

impl IntoResponse for ApiRejection {
    fn into_response(self) -> Response {
        let redacted: RedactedErrorResponse = self.0.into_redacted_response();
        let status =
            StatusCode::from_u16(redacted.status_code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        (status, Json(redacted)).into_response()
    }
}

/// Builds the Axum [`Router`] with security middleware, body limits, UI shell routes,
/// and all Control Room API + SSE routes.
pub fn build_router(state: AppState) -> Router {
    let max_body_bytes = state.guard.max_body_bytes();
    let api_routes = Router::new()
        .route("/api/v1/health", get(health_handler))
        .route(
            "/api/v1/tasks",
            post(submit_task_handler).get(list_tasks_handler),
        )
        .route("/api/v1/tasks/{id}", get(get_task_detail_handler))
        .route("/api/v1/tasks/{id}/plan", get(get_task_plan_handler))
        .route("/api/v1/tasks/{id}/events", get(get_task_events_handler))
        .route(
            "/api/v1/tasks/{id}/observations",
            get(get_task_observations_handler),
        )
        .route("/api/v1/tasks/{id}/results", get(get_task_results_handler))
        .route(
            "/api/v1/tasks/{id}/artifacts",
            get(list_task_artifacts_handler),
        )
        .route("/api/v1/approvals", get(list_pending_approvals_handler))
        .route(
            "/api/v1/tasks/{id}/approvals",
            get(list_task_approvals_handler).post(submit_approval_handler),
        )
        .route("/api/v1/tasks/{id}/cancel", post(cancel_task_handler))
        .route(
            "/api/v1/tasks/{id}/artifacts/{artifact_id}",
            get(get_artifact_handler),
        )
        .route("/api/v1/events", get(events_sse_handler))
        .layer(DefaultBodyLimit::max(max_body_bytes))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            security_middleware,
        ));

    let ui_routes = Router::new()
        .route("/", get(control_room_shell_handler))
        .route("/health", get(control_room_shell_handler))
        .route("/assets/control_room.css", get(control_room_css_handler))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            host_only_middleware,
        ));

    Router::new()
        .merge(ui_routes)
        .merge(api_routes)
        .with_state(state)
}

async fn host_only_middleware(
    State(state): State<AppState>,
    req: Request<Body>,
    next: Next,
) -> Result<Response, ApiRejection> {
    let headers = req.headers();
    state
        .guard
        .validate_host(header_str(headers, header::HOST))?;
    Ok(next.run(req).await)
}

async fn control_room_shell_handler() -> Response {
    let html = r#"<!DOCTYPE html>
<html lang="en" data-theme="dark">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>RUSTED AI — Control Room</title>
  <link rel="stylesheet" href="/assets/control_room.css" />
</head>
<body>
  <div id="rusted-control-room" role="application" aria-label="RUSTED AI Control Room"></div>
</body>
</html>"#;
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; connect-src 'self'; object-src 'none'; frame-ancestors 'none'",
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        html,
    )
        .into_response()
}

async fn control_room_css_handler(State(state): State<AppState>) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        state.control_room_css,
    )
        .into_response()
}

/// Validates loopback-only bind configuration at server startup and binds a [`TcpListener`].
pub async fn bind_loopback_listener(
    bind_config: &LoopbackBindConfig,
) -> Result<TcpListener, ApiError> {
    let validated = LoopbackBindConfig::new(bind_config.socket_addr())?;
    TcpListener::bind(validated.socket_addr())
        .await
        .map_err(|_| ApiError::ServiceUnavailable {
            message: "failed to bind local control room loopback listener".to_string(),
        })
}

/// Starts the loopback-only Control Room Axum HTTP server.
pub async fn serve_control_room(state: AppState) -> Result<(), ApiError> {
    let listener = bind_loopback_listener(&state.bind_config).await?;
    let router = build_router(state);
    axum::serve(listener, router)
        .await
        .map_err(|_| ApiError::Internal)
}

async fn security_middleware(
    State(state): State<AppState>,
    req: Request<Body>,
    next: Next,
) -> Result<Response, ApiRejection> {
    let method = map_http_method(req.method())?;
    let headers = req.headers();

    if let Some(content_length) = header_str(headers, header::CONTENT_LENGTH) {
        let parsed_len = content_length
            .parse::<usize>()
            .map_err(|_| ApiError::InvalidRequest {
                message: "invalid Content-Length header".to_string(),
            })?;
        if parsed_len > state.guard.max_body_bytes() {
            return Err(ApiRejection(ApiError::PayloadTooLarge {
                max_bytes: state.guard.max_body_bytes(),
                actual_bytes: parsed_len,
            }));
        }
    }

    state
        .guard
        .validate_host(header_str(headers, header::HOST))?;
    state
        .guard
        .validate_origin(method, header_str(headers, header::ORIGIN))?;
    state
        .guard
        .validate_bearer_token(header_str(headers, header::AUTHORIZATION))?;
    if method.is_state_changing() {
        state
            .guard
            .validate_csrf(header_str_by_name(headers, "x-csrf-token"))?;
    }

    Ok(next.run(req).await)
}

fn map_http_method(method: &Method) -> Result<HttpMethod, ApiError> {
    match *method {
        Method::GET => Ok(HttpMethod::Get),
        Method::POST => Ok(HttpMethod::Post),
        Method::PUT => Ok(HttpMethod::Put),
        Method::PATCH => Ok(HttpMethod::Patch),
        Method::DELETE => Ok(HttpMethod::Delete),
        Method::HEAD => Ok(HttpMethod::Head),
        Method::OPTIONS => Ok(HttpMethod::Options),
        _ => Err(ApiError::Forbidden {
            reason: "unsupported HTTP method",
        }),
    }
}

fn header_str(headers: &HeaderMap, name: header::HeaderName) -> Option<&str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

fn header_str_by_name<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

async fn health_handler(
    State(state): State<AppState>,
) -> Result<Json<VersionedContract<crate::HealthReport>>, ApiRejection> {
    let report = state.handler.service().health().await?;
    Ok(Json(VersionedContract::new(report)))
}

async fn submit_task_handler(
    State(state): State<AppState>,
    Json(payload): Json<SubmitTaskRequest>,
) -> Result<(StatusCode, Json<VersionedContract<crate::TaskSummary>>), ApiRejection> {
    payload.validate()?;
    let summary = state.handler.service().submit_task(payload).await?;
    Ok((StatusCode::CREATED, Json(VersionedContract::new(summary))))
}

async fn list_tasks_handler(
    State(state): State<AppState>,
    Query(query): Query<TaskListQuery>,
) -> Result<Json<VersionedContract<Vec<crate::TaskSummary>>>, ApiRejection> {
    query.validate()?;
    let tasks = state.handler.service().list_tasks(query).await?;
    Ok(Json(VersionedContract::new(tasks)))
}

async fn get_task_detail_handler(
    State(state): State<AppState>,
    Path(raw_task_id): Path<String>,
) -> Result<Json<VersionedContract<crate::TaskDetailView>>, ApiRejection> {
    let task_id = TaskId::new(raw_task_id).map_err(ApiError::from)?;
    let detail = state.handler.service().get_task_detail(&task_id).await?;
    Ok(Json(VersionedContract::new(detail)))
}

async fn get_task_plan_handler(
    State(state): State<AppState>,
    Path(raw_task_id): Path<String>,
) -> Result<Json<VersionedContract<Option<rusted_types::TaskPlan>>>, ApiRejection> {
    let task_id = TaskId::new(raw_task_id).map_err(ApiError::from)?;
    let detail = state.handler.service().get_task_detail(&task_id).await?;
    Ok(Json(VersionedContract::new(detail.plan)))
}

async fn get_task_events_handler(
    State(state): State<AppState>,
    Path(raw_task_id): Path<String>,
) -> Result<Json<VersionedContract<Vec<rusted_types::TaskAuditEvent>>>, ApiRejection> {
    let task_id = TaskId::new(raw_task_id).map_err(ApiError::from)?;
    let detail = state.handler.service().get_task_detail(&task_id).await?;
    Ok(Json(VersionedContract::new(detail.audit_events)))
}

async fn get_task_observations_handler(
    State(state): State<AppState>,
    Path(raw_task_id): Path<String>,
) -> Result<Json<VersionedContract<Vec<rusted_types::TaskAuditEvent>>>, ApiRejection> {
    let task_id = TaskId::new(raw_task_id).map_err(ApiError::from)?;
    let detail = state.handler.service().get_task_detail(&task_id).await?;
    let observations = detail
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
    Ok(Json(VersionedContract::new(observations)))
}

async fn get_task_results_handler(
    State(state): State<AppState>,
    Path(raw_task_id): Path<String>,
) -> Result<Json<VersionedContract<crate::TaskSummary>>, ApiRejection> {
    let task_id = TaskId::new(raw_task_id).map_err(ApiError::from)?;
    let detail = state.handler.service().get_task_detail(&task_id).await?;
    Ok(Json(VersionedContract::new(detail.summary)))
}

async fn list_task_artifacts_handler(
    State(state): State<AppState>,
    Path(raw_task_id): Path<String>,
) -> Result<Json<VersionedContract<Vec<crate::ArtifactSummary>>>, ApiRejection> {
    let task_id = TaskId::new(raw_task_id).map_err(ApiError::from)?;
    let detail = state.handler.service().get_task_detail(&task_id).await?;
    Ok(Json(VersionedContract::new(detail.artifacts)))
}

async fn list_task_approvals_handler(
    State(state): State<AppState>,
    Path(raw_task_id): Path<String>,
) -> Result<Json<VersionedContract<Vec<rusted_storage::PersistedApproval>>>, ApiRejection> {
    let task_id = TaskId::new(raw_task_id).map_err(ApiError::from)?;
    let detail = state.handler.service().get_task_detail(&task_id).await?;
    Ok(Json(VersionedContract::new(detail.approvals)))
}

async fn list_pending_approvals_handler(
    State(state): State<AppState>,
) -> Result<Json<VersionedContract<Vec<rusted_storage::PersistedApproval>>>, ApiRejection> {
    let pending_tasks = state
        .handler
        .service()
        .list_tasks(TaskListQuery {
            states: Some(vec![rusted_types::TaskState::AwaitingApproval]),
            limit: Some(200),
            offset: None,
        })
        .await?;
    let mut pending = Vec::new();
    for task in pending_tasks {
        let detail = state
            .handler
            .service()
            .get_task_detail(&task.task_id)
            .await?;
        for approval in detail.approvals {
            if approval.decision.is_none() {
                pending.push(approval);
            }
        }
    }
    Ok(Json(VersionedContract::new(pending)))
}

async fn submit_approval_handler(
    State(state): State<AppState>,
    Path(raw_task_id): Path<String>,
    Json(payload): Json<SubmitApprovalRequest>,
) -> Result<Json<VersionedContract<crate::TaskSummary>>, ApiRejection> {
    let path_task_id = TaskId::new(raw_task_id).map_err(ApiError::from)?;
    payload.validate()?;
    if payload.task_id != path_task_id {
        return Err(ApiRejection(ApiError::InvalidRequest {
            message: "approval task_id does not match URL path task_id".to_string(),
        }));
    }
    let summary = state.handler.service().submit_approval(payload).await?;
    Ok(Json(VersionedContract::new(summary)))
}

async fn cancel_task_handler(
    State(state): State<AppState>,
    Path(raw_task_id): Path<String>,
) -> Result<Json<VersionedContract<crate::TaskSummary>>, ApiRejection> {
    let task_id = TaskId::new(raw_task_id).map_err(ApiError::from)?;
    let summary = state.handler.service().cancel_task(&task_id).await?;
    Ok(Json(VersionedContract::new(summary)))
}

async fn get_artifact_handler(
    State(state): State<AppState>,
    Path((raw_task_id, raw_artifact_id)): Path<(String, String)>,
) -> Result<Json<VersionedContract<crate::ArtifactPayload>>, ApiRejection> {
    let task_id = TaskId::new(raw_task_id).map_err(ApiError::from)?;
    let artifact_id = ArtifactId::new(raw_artifact_id).map_err(|_| ApiError::InvalidRequest {
        message: "invalid artifact_id in URL path".to_string(),
    })?;
    let artifact = state
        .handler
        .service()
        .get_artifact(&task_id, &artifact_id)
        .await?;
    Ok(Json(VersionedContract::new(artifact)))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EventsQuery {
    #[serde(default)]
    task_id: Option<String>,
}

async fn events_sse_handler(
    State(state): State<AppState>,
    Query(query): Query<EventsQuery>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiRejection> {
    let task_id = match query.task_id {
        Some(raw) => Some(TaskId::new(raw).map_err(ApiError::from)?),
        None => None,
    };
    let rx = state.handler.subscribe_events(task_id)?;

    let event_stream = stream::unfold(rx, |mut receiver| async move {
        loop {
            match receiver.recv().await {
                Ok(event) => {
                    if let Ok(json) = serde_json::to_string(&VersionedContract::new(event)) {
                        return Some((
                            Ok(Event::default().event("control_room_event").data(json)),
                            receiver,
                        ));
                    }
                }
                Err(RecvError::Lagged(lagged_count)) => {
                    let status_event = ControlRoomEvent::ConnectionStatus {
                        connected: true,
                        lagged_count,
                    };
                    if let Ok(json) = serde_json::to_string(&VersionedContract::new(status_event)) {
                        return Some((
                            Ok(Event::default().event("connection_status").data(json)),
                            receiver,
                        ));
                    }
                }
                Err(RecvError::Closed) => return None,
            }
        }
    });

    Ok(Sse::new(event_stream).keep_alive(KeepAlive::default()))
}

#[cfg(all(test, feature = "axum-server"))]
mod tests {
    use super::*;
    use crate::contracts::{
        ArtifactPayload, ArtifactSummary, HealthReport, HealthStatus, TaskDetailView, TaskSummary,
    };
    use crate::security::{CsrfToken, DEFAULT_MAX_BODY_BYTES, SessionToken};
    use crate::service::{ApiFuture, ControlRoomService};
    use axum::body::{Body, to_bytes};
    use rusted_storage::{ArtifactKind, Sha256Hex};
    use rusted_types::{
        ApprovalDecision, ApprovalRecord, ApprovalRequest, Capability, PlanStepId, RiskTier,
        TaskState,
    };
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Mutex;
    use tokio::sync::broadcast;
    use tower::ServiceExt;

    const TEST_SESSION_TOKEN: &str = "session-token-0123456789abcdef";
    const TEST_CSRF_TOKEN: &str = "csrf-token-0123456789abcdef01";

    struct RouterMockService {
        tasks: Mutex<BTreeMap<String, TaskSummary>>,
        events_tx: broadcast::Sender<ControlRoomEvent>,
    }

    impl RouterMockService {
        fn new() -> Self {
            let (events_tx, _) = broadcast::channel(16);
            Self {
                tasks: Mutex::new(BTreeMap::new()),
                events_tx,
            }
        }
    }

    impl ControlRoomService for RouterMockService {
        fn submit_task<'a>(
            &'a self,
            req: SubmitTaskRequest,
        ) -> ApiFuture<'a, Result<TaskSummary, ApiError>> {
            Box::pin(async move {
                let task_id = TaskId::new("task-axum-1")?;
                let summary = TaskSummary {
                    task_id: task_id.clone(),
                    objective: req.objective,
                    state: TaskState::Queued,
                    workspace_grant_id: None,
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
                summary.state = TaskState::Executing;
                let updated = summary.clone();
                let approval_req = ApprovalRequest {
                    approval_id: "appr-axum-1".to_string(),
                    task_id: req.task_id,
                    step_id: req.step_id,
                    tool_name: "guest_shell".to_string(),
                    arguments: BTreeMap::new(),
                    risk_tier: RiskTier::High,
                    capabilities: BTreeSet::from([Capability::GuestShell]),
                    reason: "requires approval".to_string(),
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
                let sha = Sha256Hex::new("b".repeat(64)).map_err(|_| ApiError::Internal)?;
                Ok(ArtifactPayload {
                    summary: ArtifactSummary {
                        artifact_id: artifact_id.clone(),
                        task_id: task_id.clone(),
                        step_id: None,
                        kind: ArtifactKind::Screenshot,
                        media_type: "image/png".to_string(),
                        sha256_hex: sha,
                        byte_len: 3,
                        created_at_epoch_secs: 1_700_000_010,
                    },
                    bytes: vec![9, 8, 7],
                })
            })
        }

        fn health<'a>(&'a self) -> ApiFuture<'a, Result<HealthReport, ApiError>> {
            Box::pin(async move { Ok(HealthReport::new(HealthStatus::Healthy, 0, 0, true, true)) })
        }

        fn subscribe_events(
            &self,
            _task_id: Option<TaskId>,
        ) -> Result<broadcast::Receiver<ControlRoomEvent>, ApiError> {
            Ok(self.events_tx.subscribe())
        }
    }

    fn build_test_app(max_body_bytes: usize) -> Result<Router, Box<dyn std::error::Error>> {
        let bind = LoopbackBindConfig::default_local();
        let session = SessionToken::new(TEST_SESSION_TOKEN)?;
        let csrf = CsrfToken::new(TEST_CSRF_TOKEN)?;
        let guard = ApiSecurityGuard::new(&bind, session, csrf, max_body_bytes)?;
        let service = Arc::new(RouterMockService::new());
        let handler = Arc::new(ControlRoomApiHandler::new(bind, guard, service));
        Ok(build_router(AppState::new(handler)))
    }

    #[tokio::test]
    async fn non_loopback_bind_rejected_at_startup() {
        let bad_parse = LoopbackBindConfig::parse("0.0.0.0:8787");
        assert!(matches!(
            bad_parse,
            Err(ApiError::InvalidBindAddress { .. })
        ));

        let lan_parse = LoopbackBindConfig::parse("192.168.1.25:8787");
        assert!(matches!(
            lan_parse,
            Err(ApiError::InvalidBindAddress { .. })
        ));
    }

    #[tokio::test]
    async fn router_enforces_host_origin_csrf_bearer_and_body_limits()
    -> Result<(), Box<dyn std::error::Error>> {
        let app = build_test_app(64)?;

        let foreign_host = Request::builder()
            .method(Method::GET)
            .uri("/api/v1/health")
            .header(header::HOST, "evil.example:8787")
            .header(
                header::AUTHORIZATION,
                format!("Bearer {TEST_SESSION_TOKEN}"),
            )
            .body(Body::empty())?;
        let resp = app.clone().oneshot(foreign_host).await?;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        let wildcard_origin = Request::builder()
            .method(Method::GET)
            .uri("/api/v1/health")
            .header(header::HOST, "127.0.0.1:8484")
            .header(header::ORIGIN, "*")
            .header(
                header::AUTHORIZATION,
                format!("Bearer {TEST_SESSION_TOKEN}"),
            )
            .body(Body::empty())?;
        let resp = app.clone().oneshot(wildcard_origin).await?;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        let missing_csrf = Request::builder()
            .method(Method::POST)
            .uri("/api/v1/tasks")
            .header(header::HOST, "127.0.0.1:8484")
            .header(header::ORIGIN, "http://127.0.0.1:8484")
            .header(
                header::AUTHORIZATION,
                format!("Bearer {TEST_SESSION_TOKEN}"),
            )
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"objective":"test"}"#))?;
        let resp = app.clone().oneshot(missing_csrf).await?;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        let bad_bearer = Request::builder()
            .method(Method::GET)
            .uri("/api/v1/health")
            .header(header::HOST, "127.0.0.1:8484")
            .header(header::AUTHORIZATION, "Bearer wrong-token-0123456789")
            .body(Body::empty())?;
        let resp = app.clone().oneshot(bad_bearer).await?;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        let oversized = Request::builder()
            .method(Method::POST)
            .uri("/api/v1/tasks")
            .header(header::HOST, "127.0.0.1:8484")
            .header(header::ORIGIN, "http://127.0.0.1:8484")
            .header("x-csrf-token", TEST_CSRF_TOKEN)
            .header(
                header::AUTHORIZATION,
                format!("Bearer {TEST_SESSION_TOKEN}"),
            )
            .header(header::CONTENT_LENGTH, "128")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(vec![b'a'; 128]))?;
        let resp = app.oneshot(oversized).await?;
        assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);

        Ok(())
    }

    #[tokio::test]
    async fn router_dispatches_tasks_approvals_cancel_artifacts_and_sse()
    -> Result<(), Box<dyn std::error::Error>> {
        let app = build_test_app(DEFAULT_MAX_BODY_BYTES)?;

        let submit_req = Request::builder()
            .method(Method::POST)
            .uri("/api/v1/tasks")
            .header(header::HOST, "127.0.0.1:8484")
            .header(header::ORIGIN, "http://127.0.0.1:8484")
            .header("x-csrf-token", TEST_CSRF_TOKEN)
            .header(
                header::AUTHORIZATION,
                format!("Bearer {TEST_SESSION_TOKEN}"),
            )
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"objective":"run guest check"}"#))?;
        let submit_resp = app.clone().oneshot(submit_req).await?;
        assert_eq!(submit_resp.status(), StatusCode::CREATED);

        let approve_body = serde_json::to_vec(&SubmitApprovalRequest {
            task_id: TaskId::new("task-axum-1")?,
            step_id: PlanStepId::new("step-1")?,
            decision: ApprovalDecision::Approved,
            reviewer_note: None,
        })?;
        let approve_req = Request::builder()
            .method(Method::POST)
            .uri("/api/v1/tasks/task-axum-1/approvals")
            .header(header::HOST, "127.0.0.1:8484")
            .header(header::ORIGIN, "http://127.0.0.1:8484")
            .header("x-csrf-token", TEST_CSRF_TOKEN)
            .header(
                header::AUTHORIZATION,
                format!("Bearer {TEST_SESSION_TOKEN}"),
            )
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(approve_body))?;
        let approve_resp = app.clone().oneshot(approve_req).await?;
        assert_eq!(approve_resp.status(), StatusCode::OK);

        let cancel_req = Request::builder()
            .method(Method::POST)
            .uri("/api/v1/tasks/task-axum-1/cancel")
            .header(header::HOST, "127.0.0.1:8484")
            .header(header::ORIGIN, "http://127.0.0.1:8484")
            .header("x-csrf-token", TEST_CSRF_TOKEN)
            .header(
                header::AUTHORIZATION,
                format!("Bearer {TEST_SESSION_TOKEN}"),
            )
            .body(Body::empty())?;
        let cancel_resp = app.clone().oneshot(cancel_req).await?;
        assert_eq!(cancel_resp.status(), StatusCode::OK);

        let artifact_req = Request::builder()
            .method(Method::GET)
            .uri("/api/v1/tasks/task-axum-1/artifacts/art-1")
            .header(header::HOST, "127.0.0.1:8484")
            .header(
                header::AUTHORIZATION,
                format!("Bearer {TEST_SESSION_TOKEN}"),
            )
            .body(Body::empty())?;
        let artifact_resp = app.clone().oneshot(artifact_req).await?;
        assert_eq!(artifact_resp.status(), StatusCode::OK);
        let bytes = to_bytes(artifact_resp.into_body(), 1024 * 64).await?;
        let artifact: VersionedContract<ArtifactPayload> = serde_json::from_slice(&bytes)?;
        assert_eq!(artifact.payload.bytes, vec![9, 8, 7]);

        let sse_req = Request::builder()
            .method(Method::GET)
            .uri("/api/v1/events")
            .header(header::HOST, "127.0.0.1:8484")
            .header(
                header::AUTHORIZATION,
                format!("Bearer {TEST_SESSION_TOKEN}"),
            )
            .body(Body::empty())?;
        let sse_resp = app.oneshot(sse_req).await?;
        assert_eq!(sse_resp.status(), StatusCode::OK);
        let content_type = sse_resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        assert!(content_type.starts_with("text/event-stream"));

        Ok(())
    }
}
