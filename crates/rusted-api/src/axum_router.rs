//! Axum HTTP router, security middleware, and SSE event stream for the Control Room API.
//!
//! Gated behind `#[cfg(feature = "axum-server")]` until `axum` and `tower` are
//! enabled in workspace dependencies.

use crate::contracts::{
    ControlRoomEvent, LearningNoteEditRequest, QuickActionKind, SkillRollbackRequest,
    SubmitApprovalRequest, SubmitTaskRequest, TaskInstructionRequest, TaskListQuery,
};
use crate::error::{ApiError, RedactedErrorResponse};
use crate::security::{ApiSecurityGuard, HttpMethod, LoopbackBindConfig};
use crate::service::ControlRoomApiHandler;
use axum::body::Body;
#[path = "memory_graph.rs"]
mod memory_graph;
#[path = "project_routes.rs"]
mod project_routes;
use axum::extract::{DefaultBodyLimit, Form, Path, Query, State};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures::stream::{self, Stream};
use rusted_storage::ArtifactId;
use rusted_types::{
    ApprovalDecision, Capability, PlanStepId, TaskId, TaskState, VersionedContract,
};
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
    /// Optional Control Room progressive enhancement JS served at `/assets/control_room.js`.
    pub control_room_js: &'static str,
    /// Optional brand mark SVG served at `/assets/rusted-ai-mark.svg`.
    pub brand_mark_svg: &'static str,
    browser_session_token: Option<String>,
    browser_csrf_token: Option<String>,
    projects: Option<project_routes::Projects>,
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
            control_room_js: "",
            brand_mark_svg: "",
            browser_session_token: None,
            browser_csrf_token: None,
            projects: None,
        }
    }

    /// Overrides the stylesheet served at `/assets/control_room.css`.
    #[must_use]
    pub fn with_control_room_css(mut self, css: &'static str) -> Self {
        self.control_room_css = css;
        self
    }

    /// Overrides the script served at `/assets/control_room.js`.
    #[must_use]
    pub fn with_control_room_js(mut self, js: &'static str) -> Self {
        self.control_room_js = js;
        self
    }

    /// Overrides the SVG mark served at `/assets/rusted-ai-mark.svg`.
    #[must_use]
    pub fn with_brand_mark_svg(mut self, svg: &'static str) -> Self {
        self.brand_mark_svg = svg;
        self
    }

    /// Enables same-origin browser forms using an HttpOnly session cookie and a CSRF form token.
    #[must_use]
    pub fn with_browser_credentials(
        mut self,
        session_token: impl Into<String>,
        csrf_token: impl Into<String>,
    ) -> Self {
        self.browser_session_token = Some(session_token.into());
        self.browser_csrf_token = Some(csrf_token.into());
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
        .merge(project_routes::api())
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
        .route("/api/v1/tasks/{id}/pause", post(pause_task_handler))
        .route("/api/v1/tasks/{id}/resume", post(resume_task_handler))
        .route("/api/v1/tasks/{id}/instruct", post(instruct_task_handler))
        .route("/api/v1/learning", get(learning_snapshot_handler))
        .route(
            "/api/v1/learning/lessons/{id}/promote",
            post(promote_lesson_handler),
        )
        .route(
            "/api/v1/learning/lessons/{id}/reject",
            post(reject_lesson_handler),
        )
        .route(
            "/api/v1/learning/lessons/{id}/edit",
            post(edit_lesson_handler),
        )
        .route(
            "/api/v1/learning/lessons/{id}/delete",
            post(delete_lesson_handler),
        )
        .route(
            "/api/v1/learning/skills/{id}/rollback",
            post(rollback_skill_handler),
        )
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
        .merge(project_routes::pages())
        .route("/", get(control_room_shell_handler))
        .route("/vm-window", get(vm_window_shell_handler))
        .route("/health", get(health_handler))
        .route("/ui/tasks", post(create_task_form_handler))
        .route("/ui/tasks/{id}", get(task_detail_page_handler))
        .route("/ui/tasks/{id}/cancel", post(cancel_task_form_handler))
        .route(
            "/ui/tasks/{id}/approvals",
            post(resolve_approval_form_handler),
        )
        .route(
            "/assets/control_room.css",
            static_asset("text/css; charset=utf-8", state.control_room_css),
        )
        .route(
            "/assets/control_room.js",
            static_asset(
                "application/javascript; charset=utf-8",
                state.control_room_js,
            ),
        )
        .route(
            "/assets/rusted-ai-mark.svg",
            static_asset("image/svg+xml; charset=utf-8", state.brand_mark_svg),
        )
        .route("/favicon.ico", get(|| async { StatusCode::NO_CONTENT }))
        .route("/ui/api/health", get(ui_api_health_handler))
        .route(
            "/ui/api/tasks",
            get(ui_api_list_tasks_handler).post(ui_api_submit_task_handler),
        )
        .route("/ui/api/tasks/{id}", get(ui_api_task_detail_handler))
        .route(
            "/ui/api/tasks/{id}/cancel",
            post(ui_api_cancel_task_handler),
        )
        .route("/ui/api/tasks/{id}/pause", post(ui_api_pause_task_handler))
        .route(
            "/ui/api/tasks/{id}/resume",
            post(ui_api_resume_task_handler),
        )
        .route(
            "/ui/api/tasks/{id}/instruct",
            post(ui_api_instruct_task_handler),
        )
        .route("/ui/api/learning", get(ui_api_learning_snapshot_handler))
        .route("/ui/memory", get(memory_graph_handler))
        .route(
            "/ui/api/learning/lessons/{id}/promote",
            post(ui_api_promote_lesson_handler),
        )
        .route(
            "/ui/api/learning/lessons/{id}/reject",
            post(ui_api_reject_lesson_handler),
        )
        .route(
            "/ui/api/learning/lessons/{id}/edit",
            post(ui_api_edit_lesson_handler),
        )
        .route(
            "/ui/api/learning/lessons/{id}/delete",
            post(ui_api_delete_lesson_handler),
        )
        .route(
            "/ui/api/learning/skills/{id}/rollback",
            post(ui_api_rollback_skill_handler),
        )
        .route(
            "/ui/api/tasks/{id}/approvals",
            post(ui_api_submit_approval_handler),
        )
        .route("/ui/api/telemetry", get(ui_api_telemetry_handler))
        .route("/ui/api/vm/files", get(ui_api_vm_files_handler))
        .route("/ui/api/vm/screenshots", get(ui_api_vm_screenshots_handler))
        .route("/ui/api/vm/screenshot", post(ui_api_vm_capture_handler))
        .route(
            "/ui/api/vm/screenshots/clear",
            post(ui_api_vm_clear_screenshots_handler),
        )
        .route(
            "/ui/api/vm/screenshots/{id}",
            get(ui_api_vm_screenshot_bytes_handler),
        )
        .route("/ui/api/vm/actions", post(ui_api_vm_action_handler))
        .route("/ui/api/logs", get(ui_api_logs_handler))
        .route("/ui/api/events", get(ui_api_events_sse_handler))
        .layer(DefaultBodyLimit::max(max_body_bytes))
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

async fn control_room_shell_handler(State(state): State<AppState>) -> Response {
    let health = state.handler.service().health().await;
    let html = render_control_room_page(&state, health);
    html_response(&state, html)
}

async fn vm_window_shell_handler(State(state): State<AppState>) -> Response {
    let csrf = escape_html(state.browser_csrf_token.as_deref().unwrap_or_default());
    let html = format!(
        r##"<!doctype html>
<html lang="en" data-theme="dark">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <meta name="csrf-token" content="{csrf}">
  <title>RUSTED AI — Detached VM Display</title>
  <link rel="stylesheet" href="/assets/control_room.css">
  <script src="/assets/control_room.js" defer></script>
</head>
<body data-vm-window="true">
  <a class="pr-skip" href="#vm-center-pane">Skip to VM display</a>
  <div class="cr-app cr-app-vm-only">
    <header class="cr-header">
      <div class="cr-brand">
        <img class="cr-brand-mark" src="/assets/rusted-ai-mark.svg" alt="">
        <h1 class="cr-brand-title">
          <strong>RUSTED AI</strong>
          <span>Detached VM Display</span>
        </h1>
      </div>
      <div class="cr-header-chips">
        <span id="vm-env-badge" class="cr-badge cr-badge-muted">Checking…</span>
        <span id="vm-capture-countdown" class="cr-badge cr-badge-muted cr-mono" title="Automatic QMP screenshot schedule countdown">VM offline</span>
        <span id="vm-live-meta" class="cr-mono cr-muted-val">No screenshot loaded</span>
      </div>
      <div class="cr-header-actions">
        <select id="vm-zoom-select" class="cr-select" aria-label="VM zoom level">
          <option value="fit" selected>Auto-fit</option>
          <option value="fill">Fill</option>
          <option value="100">100%</option>
          <option value="125">125%</option>
          <option value="150">150%</option>
        </select>
        <button type="button" id="vm-capture-btn" class="cr-btn" data-requires-vm="true" data-default-title="Capture live guest screenshot">Screenshot</button>
        <button type="button" id="vm-live-toggle-btn" class="cr-btn" title="Pause or resume live display updates">Pause Live</button>
        <button type="button" id="vm-clear-history-btn" class="cr-btn" title="Clear rolling screenshot history">Clear</button>
        <button type="button" id="vm-fullscreen-btn" class="cr-btn">Fullscreen</button>
        <button type="button" id="vm-restore-main-btn" class="cr-btn cr-btn-primary">Restore to Main Console</button>
      </div>
    </header>
    <main id="vm-center-pane" tabindex="-1" class="cr-col cr-vm-col cr-vm-detached-main" aria-label="Detached Live VM Display">
      <div class="cr-vm-stage">
        <img id="vm-live-img" class="zoom-fit" alt="Isolated guest VM display" hidden>
        <div id="vm-live-empty" class="cr-empty">Checking guest VM display…</div>
      </div>
      <div id="vm-history-strip" class="cr-history-strip" aria-label="Screenshot History"></div>
    </main>
  </div>
  <!-- Edit Temporary Learning Note Modal -->
  <div id="lesson-edit-modal" class="cr-modal-backdrop" hidden>
    <div class="cr-modal cr-modal-sm" role="dialog" aria-modal="true" aria-label="Edit Temporary Learning Note">
      <strong>Edit Temporary Brave Lesson</strong>
      <input id="edit-lesson-id" type="hidden">
      <label>Title <input id="edit-lesson-title" type="text" class="cr-input" maxlength="200"></label>
      <label>Observation <textarea id="edit-lesson-observation" class="cr-composer-input" maxlength="4000"></textarea></label>
      <label>Attempt <textarea id="edit-lesson-attempt" class="cr-composer-input" maxlength="4000"></textarea></label>
      <label>Result <textarea id="edit-lesson-result" class="cr-composer-input" maxlength="4000"></textarea></label>
      <label>Reusable Lesson <textarea id="edit-lesson-reusable" class="cr-composer-input" maxlength="4000"></textarea></label>
      <div class="cr-btn-row cr-btn-row-end">
        <button type="button" class="cr-btn" data-close-modal="true">Cancel</button>
        <button type="button" id="edit-lesson-save" class="cr-btn cr-btn-primary">Save Note</button>
      </div>
    </div>
  </div>

  <div id="cr-toast" class="cr-toast" hidden></div>
</body>
</html>"##
    );
    html_response(&state, html)
}

async fn task_detail_page_handler(
    State(state): State<AppState>,
    Path(raw_task_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiRejection> {
    // An external link does not carry the Strict session cookie. Establish the
    // same session as the console shell before reading any task data.
    if state.browser_session_token.is_some() && validate_browser_session(&state, &headers).is_err()
    {
        return Ok(html_response(&state, r#"<!doctype html><html lang="en"><head>
            <meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
            <title>Open task — RUSTED AI</title><link rel="stylesheet" href="/assets/control_room.css">
            </head><body><main class="cr-main"><section class="cr-card">
            <p class="cr-eyebrow">RUSTED AI</p><h1>Local session ready</h1>
            <p>Continue to the task in this browser. Cookies must be enabled for this local site.</p>
            <a class="cr-btn cr-btn-primary" href="">Open task</a>
            </section></main></body></html>"#.to_owned()));
    }
    validate_browser_session(&state, &headers)?;
    let task_id = TaskId::new(raw_task_id).map_err(ApiError::from)?;
    let detail = state.handler.service().get_task_detail(&task_id).await?;
    let html = render_task_detail_page(&state, &detail);
    Ok(html_response(&state, html))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateTaskForm {
    objective: String,
    csrf_token: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CsrfForm {
    csrf_token: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ApprovalForm {
    csrf_token: String,
    approval_id: String,
    step_id: String,
    decision: String,
    confirm_action: Option<String>,
    reviewer_note: Option<String>,
}

async fn create_task_form_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<CreateTaskForm>,
) -> Result<Response, ApiRejection> {
    validate_browser_form(&state, &headers, &form.csrf_token)?;
    let request = SubmitTaskRequest {
        objective: form.objective,
        workspace_grant_id: None,
        workspace_mode: None,
    };
    request.validate()?;
    state.handler.service().submit_task(request).await?;
    Ok(see_other_root())
}

async fn cancel_task_form_handler(
    State(state): State<AppState>,
    Path(raw_task_id): Path<String>,
    headers: HeaderMap,
    Form(form): Form<CsrfForm>,
) -> Result<Response, ApiRejection> {
    validate_browser_form(&state, &headers, &form.csrf_token)?;
    let task_id = TaskId::new(raw_task_id).map_err(ApiError::from)?;
    state.handler.service().cancel_task(&task_id).await?;
    Ok(see_other_root())
}

async fn resolve_approval_form_handler(
    State(state): State<AppState>,
    Path(raw_task_id): Path<String>,
    headers: HeaderMap,
    Form(form): Form<ApprovalForm>,
) -> Result<Response, ApiRejection> {
    validate_browser_form(&state, &headers, &form.csrf_token)?;
    if form.confirm_action.as_deref() != Some("yes") {
        return Err(ApiError::InvalidRequest {
            message: "explicit operator confirmation is required".to_string(),
        }
        .into());
    }

    let task_id = TaskId::new(raw_task_id).map_err(ApiError::from)?;
    let step_id = PlanStepId::new(form.step_id).map_err(ApiError::from)?;
    let detail = state.handler.service().get_task_detail(&task_id).await?;
    let pending = detail
        .approvals
        .iter()
        .find(|approval| {
            approval.decision.is_none()
                && approval.request.approval_id == form.approval_id
                && approval.request.step_id == step_id
        })
        .ok_or(ApiError::InvalidRequest {
            message: "no pending approval exists for this task step".to_string(),
        })?;
    let decision = match form.decision.as_str() {
        "approved" => ApprovalDecision::Approved,
        "rejected" => ApprovalDecision::Rejected,
        _ => {
            return Err(ApiError::InvalidRequest {
                message: "decision must be approved or rejected".to_string(),
            }
            .into());
        }
    };
    if decision == ApprovalDecision::Approved
        && pending
            .request
            .capabilities
            .contains(&Capability::WorkspaceCopyBack)
    {
        return Err(ApiError::InvalidRequest {
            message: "workspace copy-back approval is disabled until the Control Room can display the complete staged diff".to_string(),
        }
        .into());
    }
    let request = SubmitApprovalRequest {
        task_id,
        step_id,
        decision,
        reviewer_note: form.reviewer_note,
    };
    request.validate()?;
    state.handler.service().submit_approval(request).await?;
    Ok(see_other_root())
}

fn validate_browser_session(state: &AppState, headers: &HeaderMap) -> Result<(), ApiRejection> {
    let cookie = header_str(headers, header::COOKIE)
        .and_then(|raw| cookie_value(raw, "rusted_session"))
        .ok_or(ApiError::Unauthorized {
            reason: "missing browser session cookie",
        })?;
    let bearer = format!("Bearer {cookie}");
    state.guard.validate_bearer_token(Some(&bearer))?;
    Ok(())
}

fn validate_browser_form(
    state: &AppState,
    headers: &HeaderMap,
    csrf_token: &str,
) -> Result<(), ApiRejection> {
    state
        .guard
        .validate_origin(HttpMethod::Post, header_str(headers, header::ORIGIN))?;
    validate_browser_session(state, headers)?;
    state.guard.validate_csrf(Some(csrf_token))?;
    Ok(())
}

fn cookie_value<'a>(raw_cookie_header: &'a str, name: &str) -> Option<&'a str> {
    raw_cookie_header.split(';').find_map(|part| {
        let (key, value) = part.trim().split_once('=')?;
        (key.trim() == name).then_some(value.trim())
    })
}

fn see_other_root() -> Response {
    (StatusCode::SEE_OTHER, [(header::LOCATION, "/")]).into_response()
}

const HTML_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; form-action 'self'; base-uri 'none'; object-src 'none'; frame-ancestors 'none'";

fn html_response(state: &AppState, html: String) -> Response {
    let mut response = (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CONTENT_SECURITY_POLICY, HTML_CSP),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "no-store"),
            // Chromium sends Origin: null on native form submissions under
            // no-referrer. Keep the local origin and suppress external referrers.
            (header::REFERRER_POLICY, "same-origin"),
        ],
        html,
    )
        .into_response();

    if let Some(token) = state.browser_session_token.as_deref()
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        && let Ok(cookie) = axum::http::HeaderValue::from_str(&format!(
            "rusted_session={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age=28800"
        ))
    {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    response
}

fn render_control_room_page(
    state: &AppState,
    health_result: Result<crate::HealthReport, ApiError>,
) -> String {
    let csrf = escape_html(state.browser_csrf_token.as_deref().unwrap_or_default());
    let vm_ready = health_result.as_ref().map(|h| h.vm_ready).unwrap_or(false);
    let inf_ready = health_result
        .as_ref()
        .map(|h| h.inference_ready)
        .unwrap_or(false);
    let vm_pill_class = if vm_ready {
        "cr-pill cr-pill-ok"
    } else {
        "cr-pill cr-pill-muted"
    };
    let bind_address = state.bind_config.socket_addr();
    let vm_pill_label = if vm_ready { "VM: Ready" } else { "VM: Offline" };
    let inf_label = if inf_ready { "Ready" } else { "Not loaded" };
    let vm_label = if vm_ready { "Ready" } else { "Offline" };

    format!(
        r##"<!doctype html>
<html lang="en" data-theme="dark">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <meta name="csrf-token" content="{csrf}">
  <title>RUSTED AI — Autonomous Operations Console</title>
  <link rel="stylesheet" href="/assets/control_room.css">
  <script src="/assets/control_room.js" defer></script>
</head>
<body>
  <a class="pr-skip" href="#cr-console-grid">Skip to console</a>
  <div class="cr-app">
    <header class="cr-header">
      <div class="cr-brand">
        <img class="cr-brand-mark" src="/assets/rusted-ai-mark.svg" alt="">
        <h1 class="cr-brand-title">
          <strong>RUSTED AI</strong>
        </h1>
      </div>
      <nav class="cr-switch" aria-label="Main">
        <a href="/" aria-current="page"><svg aria-hidden="true" width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M4 4h16a1 1 0 0 1 1 1v12H3V5a1 1 0 0 1 1-1ZM8 21h8M12 17v4M7 8l2 2-2 2m5 0h4"/></svg> Console</a>
        <a href="/projects" title="Project workspaces, changes and checks"><svg aria-hidden="true" width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 6a2 2 0 0 1 2-2h5l3 3h6a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2zM3 10h18"/></svg> Projects</a>
      </nav>
      <div class="cr-header-chips" aria-label="System Status">
        <span id="hdr-conn-chip" class="cr-pill cr-pill-warn">Connecting</span>
        <span id="hdr-gpu-chip" class="cr-pill cr-pill-muted">GPU: Polling…</span>
        <span id="hdr-ram-chip" class="cr-pill cr-pill-muted">RAM: Polling…</span>
        <span id="hdr-vm-chip" class="{vm_pill_class}">{vm_pill_label}</span>
        <span class="cr-pill cr-mono" title="Control Room process uptime">Uptime <span id="hdr-uptime">00:00:00</span></span>
      </div>
      <div class="cr-header-actions">
        <button type="button" id="hdr-pause-btn" class="cr-btn" disabled title="No active task to pause">Pause Task</button>
        <button type="button" id="hdr-telemetry-btn" class="cr-btn" aria-expanded="false" title="Show or hide System Telemetry drawer"><svg aria-hidden="true" width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 12h5l3-8 4 16 3-8h3"/></svg> Telemetry</button>
        <button type="button" id="hdr-refresh-btn" class="cr-btn" title="Refresh all panels and telemetry" aria-label="Refresh"><svg aria-hidden="true" width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 11a9 9 0 0 1 15-6l2 3M20 3v5h-5M21 13a9 9 0 0 1-15 6l-2-3M4 21v-5h5"/></svg></button>
        <button type="button" id="hdr-settings-btn" class="cr-btn" aria-haspopup="true" title="Runtime settings" aria-label="Settings"><svg aria-hidden="true" width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 7h4m4 0h10M7 5h4v4H7zM3 17h10m4 0h4M13 15h4v4h-4z"/></svg></button>
        <button type="button" id="hdr-profile-btn" class="cr-btn" aria-haspopup="true" title="Operator profile" aria-label="Profile"><svg aria-hidden="true" width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M8 8a4 4 0 1 0 8 0 4 4 0 1 0-8 0M4 21v-1a6 6 0 0 1 6-6h4a6 6 0 0 1 6 6v1"/></svg></button>
        <div id="hdr-settings-pop" class="cr-popover" hidden>
          <div class="cr-tcard-head"><span>Runtime Settings</span></div>
          <div class="cr-kv"><span>Bind Address</span><strong>{bind_address}</strong></div>
          <div class="cr-kv"><span>Auth Mode</span><strong>HttpOnly + CSRF</strong></div>
          <div class="cr-kv"><span>Network Egress</span><strong>Policy-Gated</strong></div>
          <a class="cr-btn" href="/health" target="_blank" rel="noopener">Open Health JSON</a>
        </div>
        <div id="hdr-profile-pop" class="cr-popover" hidden>
          <div class="cr-tcard-head"><span>Operator Session</span></div>
          <div class="cr-kv"><span>Role</span><strong>Local Operator</strong></div>
          <div class="cr-kv"><span>Policy Engine</span><strong>Deterministic Rust</strong></div>
          <div class="cr-kv"><span>Inference</span><strong>Embedded mistral.rs</strong></div>
        </div>
      </div>
    </header>

    <nav class="cr-narrow-rail" aria-label="Workspace Sections">
      <button type="button" class="cr-tab" data-narrow-tab="tasks">Tasks</button>
      <button type="button" class="cr-tab active" data-narrow-tab="vm">VM</button>
      <button type="button" class="cr-tab" data-narrow-tab="activity">Activity</button>
      <button type="button" class="cr-tab" data-narrow-tab="telemetry">Telemetry</button>
      <button type="button" class="cr-tab" data-narrow-tab="logs">Logs</button>
    </nav>

    <main id="cr-console-grid" tabindex="-1" class="cr-grid" data-inspector="activity" data-narrow="vm" data-telemetry="closed">
      <!-- Left Column: Tasks, VM Files, Quick Actions, System Health -->
      <aside class="cr-col cr-left-col" aria-label="Tasks and Guest Files">
        <section class="cr-section">
          <div class="cr-panel-head">
            <span>Tasks</span>
            <button type="button" id="btn-new-task" class="cr-btn cr-btn-primary">+ New Task</button>
          </div>
          <div id="task-list" class="cr-scroll-list">
            <div class="cr-empty">Loading tasks…</div>
          </div>
        </section>

        <section class="cr-section">
          <div class="cr-panel-head">
            <span>VM Files</span>
            <div class="cr-btn-row">
              <button type="button" id="vm-files-up" class="cr-btn" data-requires-vm="true" data-default-title="Parent directory" title="Parent directory">Up</button>
              <button type="button" id="vm-files-refresh" class="cr-btn" data-requires-vm="true" data-default-title="Refresh directory" title="Refresh directory">Refresh</button>
            </div>
          </div>
          <div class="cr-path-bar">
            <span id="vm-files-path" class="cr-mono">/home/rusted</span>
          </div>
          <div id="vm-files-list" class="cr-scroll-list">
            <div class="cr-empty">Checking guest VM…</div>
          </div>
        </section>

        <section class="cr-section">
          <div class="cr-panel-head"><span>Quick Actions</span></div>
          <div class="cr-qa-grid">
            <button type="button" id="qa-terminal" class="cr-btn" data-requires-vm="true" data-default-title="Launch guest terminal">Terminal</button>
            <button type="button" id="qa-browser" class="cr-btn" data-requires-vm="true" data-default-title="Launch guest browser">Browser</button>
            <button type="button" id="qa-screenshot" class="cr-btn" data-requires-vm="true" data-default-title="Capture guest screenshot">Screenshot</button>
            <button type="button" id="qa-files" class="cr-btn" data-requires-vm="true" data-default-title="Launch guest file manager">File Mgr</button>
            <button type="button" class="cr-btn" disabled title="Unavailable: VM supervisor restart is not exposed through ControlRoomService">Restart VM</button>
            <button type="button" id="quick-stop-task" class="cr-btn cr-btn-danger" disabled title="No active task">Stop Task</button>
          </div>
        </section>

        <section class="cr-section">
          <div class="cr-panel-head"><span>System Health</span></div>
          <div id="left-system-health" class="cr-tcard">
            <div class="cr-kv"><span>Inference</span><strong>{inf_label}</strong></div>
            <div class="cr-kv"><span>Guest VM</span><strong>{vm_label}</strong></div>
          </div>
        </section>
      </aside>

      <!-- Center Column: Live Environment & Screenshot History -->
      <section id="vm-center-pane" class="cr-col cr-vm-col" aria-label="Live VM Environment">
        <div class="cr-vm-toolbar">
          <div class="cr-btn-row">
            <span class="cr-panel-head cr-panel-head-inline">Live Environment</span>
            <span id="vm-env-badge" class="cr-badge cr-badge-muted">Checking…</span>
            <span id="vm-capture-countdown" class="cr-badge cr-badge-muted cr-mono" title="Automatic QMP screenshot schedule countdown">VM offline</span>
          </div>
          <div class="cr-btn-row">
            <a href="/projects?tab=internet" class="cr-btn cr-project-link" title="Manage full internet access for this VM session">VM internet</a>
            <select id="vm-zoom-select" class="cr-select" aria-label="VM zoom level">
              <option value="fit" selected>Auto-fit</option>
              <option value="fill">Fill</option>
              <option value="100">100%</option>
              <option value="125">125%</option>
              <option value="150">150%</option>
            </select>
            <button type="button" id="vm-capture-btn" class="cr-btn" data-requires-vm="true" data-default-title="Capture live guest screenshot">Screenshot</button>
            <button type="button" id="vm-live-toggle-btn" class="cr-btn" title="Pause or resume live display updates">Pause Live</button>
            <button type="button" id="vm-clear-history-btn" class="cr-btn" title="Clear rolling screenshot history">Clear</button>
            <button type="button" id="vm-detach-btn" class="cr-btn" title="Detach or dock VM pane">Detach</button>
            <button type="button" id="vm-fullscreen-btn" class="cr-btn" title="Toggle fullscreen (Esc to exit)">Fullscreen</button>
          </div>
        </div>

        <div class="cr-vm-stage">
          <img id="vm-live-img" class="zoom-fit" alt="Isolated guest VM display" hidden>
          <div id="vm-live-empty" class="cr-empty">Checking guest VM display…</div>
          <div class="cr-offline-guide">
            <svg aria-hidden="true" viewBox="0 0 104 78" width="104" height="78" fill="none" stroke-linecap="round" stroke-linejoin="round">
              <path d="M8 11a7 7 0 0 1 7-7h74a7 7 0 0 1 7 7v43H8z" fill="#102131" stroke="#365570" stroke-width="1.6"/>
              <path d="M8 54h88v2a6 6 0 0 1-6 6H14a6 6 0 0 1-6-6zM44 62v8l-9 3h34l-9-3v-8" fill="#223c51" stroke="#365570" stroke-width="1.6"/>
              <path d="M20 19l8 7-8 7m13 1h14" stroke="#70caff" stroke-width="2.5"/>
              <circle cx="86" cy="54" r="13" fill="#132738" stroke="#4d718e" stroke-width="1.6"/>
              <path d="M80 54h12" stroke="#a8c6da" stroke-width="2"/>
            </svg>
            <strong>Guest offline</strong>
            <p>Start the Ubuntu guest to see the live desktop. You can still review files, prepare a brief and check local changes.</p>
            <a class="cr-btn cr-project-link" href="/projects?tab=new">Create a project <span aria-hidden="true">→</span></a>
          </div>
        </div>

        <div class="cr-trace-head">
          <span id="vm-live-meta" class="cr-mono cr-muted-val">No screenshot loaded</span>
          <button type="button" id="vm-history-all-btn" class="cr-btn">View All</button>
        </div>

        <div id="vm-history-strip" class="cr-history-strip" aria-label="Screenshot History">
          <div class="cr-empty">No captured screenshots yet.</div>
        </div>
      </section>

      <!-- Right Column: Conversational Agent Workspace, Hierarchical Plan & Trace, Learning & Memory -->
      <section class="cr-col cr-activity-col" aria-label="AI Activity and Logs">
        <div class="cr-inspector-bar">
          <button type="button" class="cr-tab active" data-inspector-tab="activity">Activity</button>
          <button type="button" class="cr-tab" data-inspector-tab="telemetry">Telemetry</button>
        </div>
        <div class="cr-panel-head">
          <span>AI Activity</span>
          <div class="cr-btn-row">
            <span id="chat-task-state-pill" class="cr-badge cr-badge-muted">No task</span>
            <button type="button" id="chat-pause-btn" class="cr-btn" hidden>Pause</button>
            <button type="button" id="chat-resume-btn" class="cr-btn cr-btn-primary" hidden>Resume</button>
          </div>
        </div>
        <div class="cr-tabs" role="tablist">
          <button type="button" class="cr-tab active" role="tab" aria-selected="true" data-activity-tab="chat">Chat</button>
          <button type="button" class="cr-tab" role="tab" aria-selected="false" data-activity-tab="plan">Plan</button>
          <button type="button" class="cr-tab" role="tab" aria-selected="false" data-activity-tab="trace">Trace</button>
          <button type="button" class="cr-tab" role="tab" aria-selected="false" data-activity-tab="learning">Learning</button>
          <button type="button" class="cr-tab" role="tab" aria-selected="false" data-activity-tab="logs">Logs</button>
        </div>

        <div id="approvals-banner"></div>

        <div class="cr-activity-body">
          <div id="activity-chat-pane" data-activity-pane="chat" class="cr-chat-pane">
            <div id="chat-messages" class="cr-chat-feed">
              <div class="cr-empty">Submit an objective below to collaborate with RUSTED AI.</div>
            </div>
            <form id="chat-steer-form" class="cr-steer-form" hidden>
              <input id="chat-steer-input" type="text" class="cr-input" maxlength="4096" placeholder="Steer active task or ask the agent to reconsider…">
              <div class="cr-btn-row">
                <button type="submit" id="chat-steer-btn" class="cr-btn cr-btn-primary">Guide</button>
                <button type="button" id="chat-reconsider-btn" class="cr-btn" title="Ask the agent to reconsider its current plan">Reconsider</button>
              </div>
            </form>
          </div>
          <div id="activity-plan-pane" data-activity-pane="plan" hidden></div>
          <div id="activity-trace-pane" data-activity-pane="trace" hidden>
            <div id="trace-hierarchical-list" class="cr-section">
              <div class="cr-empty">Select or submit a task to inspect its hierarchical trace.</div>
            </div>
            <details id="developer-details-drawer" class="cr-dev-details">
              <summary>Developer Details (Raw Audit &amp; Inference Envelopes)</summary>
              <div id="trace-raw-events" class="cr-section"></div>
            </details>
          </div>
          <div id="activity-learning-pane" data-activity-pane="learning" hidden>
            <iframe title="Knowledge graph" class="cr-memory-frame" src="/ui/memory" loading="lazy"></iframe>
            <a href="/ui/memory" class="cr-memory-expand" target="_blank" rel="noopener">Expand graph ↗</a>
            <details class="cr-memory-notes"><summary>Learning overview and notes</summary>
            <div id="learning-overview-card" class="cr-tcard">
              <div class="cr-empty">Loading Brave learning memory…</div>
            </div>
            <div class="cr-learning-notice">Policy-immutable: saved learning notes cannot modify deterministic Rust policy rules, approvals, or capabilities.</div>
            <div class="cr-panel-head"><span>Temporary Task Notes</span></div>
            <div id="learning-lessons-list" class="cr-section"></div>
            </details>
            <div class="cr-panel-head"><span>Reusable Brave Skills</span></div>
            <div class="cr-logs-controls">
              <input id="learning-search" type="search" class="cr-input" placeholder="Search skills…" aria-label="Search reusable skills">
              <select id="learning-category-filter" class="cr-select" aria-label="Filter skill category">
                <option value="all">All Categories</option>
                <option value="navigation">Brave Navigation</option>
                <option value="tabs_and_windows">Tabs and Windows</option>
                <option value="search">Search</option>
                <option value="image_search">Image Search</option>
                <option value="scrolling">Scrolling</option>
                <option value="permissions">Browser Permissions</option>
                <option value="error_recovery">Error Recovery</option>
                <option value="download_safety">Download Safety</option>
                <option value="visual_interaction">Visual Interaction</option>
              </select>
            </div>
            <div id="learning-skills-list" class="cr-section"></div>
          </div>
          <div id="activity-logs-pane" data-activity-pane="logs" hidden>
            <div class="cr-logs-controls">
              <input id="logs-search" type="search" class="cr-input" placeholder="Search logs…" aria-label="Search logs">
              <select id="logs-severity" class="cr-select" aria-label="Filter severity">
                <option value="all">All</option>
                <option value="info">Info</option>
                <option value="warn">Warn</option>
                <option value="error">Error</option>
              </select>
              <button type="button" id="logs-pause" class="cr-btn">Pause</button>
              <button type="button" id="logs-copy" class="cr-btn">Copy</button>
              <button type="button" id="logs-clear" class="cr-btn" title="Clears view buffer only">Clear View</button>
            </div>
            <div id="logs-list" class="cr-scroll-list cr-logs-scroll"></div>
          </div>
        </div>
      </section>

      <!-- Far-right Column: System Telemetry -->
      <aside class="cr-col cr-telemetry-col" aria-label="System Telemetry">
        <div class="cr-inspector-bar">
          <button type="button" class="cr-tab" data-inspector-tab="activity">Activity</button>
          <button type="button" class="cr-tab active" data-inspector-tab="telemetry">Telemetry</button>
        </div>
        <div class="cr-panel-head"><span>System Telemetry</span></div>
        <div id="telemetry-body" class="cr-section">
          <div class="cr-empty">Polling local telemetry…</div>
        </div>
      </aside>
    </main>

    <!-- Bottom Task Composer Dock -->
    <footer class="cr-composer-dock">
      <form id="composer-form" class="cr-composer-form">
        <div class="cr-composer-main">
          <textarea id="composer-input" class="cr-composer-input" maxlength="16384" aria-label="Task objective" placeholder="Describe a task for the Ubuntu guest…"></textarea>
          <div class="cr-btn-row">
            <label class="cr-btn cr-attach-names" title="Attach file names only. Use Projects to add the files themselves.">
              <svg aria-hidden="true" width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M20 11 11 20a6 6 0 1 1-8-8L14 2a4 4 0 0 1 6 6L9 18a2 2 0 0 1-3-3l10-9"/></svg> File names
              <input id="composer-attach" type="file" aria-label="Add file names only" multiple class="pr-sr">
            </label>
            <button type="submit" id="composer-run-btn" class="cr-btn cr-btn-primary" title="Run in the guest (Ctrl + Enter)">Run</button>
            <button type="button" id="composer-stop-btn" class="cr-btn cr-btn-danger" disabled>Stop</button>
          </div>
        </div>
        <div class="cr-composer-meta">
          <div id="composer-attachments" class="cr-btn-row"></div>
          <div class="cr-composer-controls" aria-label="Current task settings" role="group">
            <span id="composer-mode" title="Execution mode"><svg aria-hidden="true" width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M4 4h16v13H4zM8 21h8M12 17v4"/></svg> Isolated guest</span>
            <span id="composer-policy" title="Approval policy enforced by Rust"><svg aria-hidden="true" width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3 4 6v6c0 5 5 8 8 9 3-1 8-4 8-9V6zM9 12l2 2 4-5"/></svg> Rust policy</span>
            <span id="composer-model" title="Gemma 4 E2B-it Q4_K_M · Local"><svg aria-hidden="true" width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M6 6h12v12H6zM10 10h4v4h-4zM9 3v3m6-3v3M3 9h3m-3 6h3M18 9h3m-3 6h3M9 18v3m6-3v3"/></svg> Gemma 4 E2B</span>
          </div>
        </div>
      </form>
    </footer>
  </div>

  <!-- Screenshot Gallery Modal -->
  <div id="gallery-modal" class="cr-modal-backdrop" hidden>
    <div class="cr-modal" role="dialog" aria-modal="true" aria-label="Screenshot History Gallery">
      <div class="cr-trace-head">
        <strong>Screenshot History</strong>
        <button type="button" class="cr-btn" data-close-modal="true">Close</button>
      </div>
      <div id="gallery-modal-grid" class="cr-gallery-grid"></div>
    </div>
  </div>

  <!-- Stop Task Confirmation Modal -->
  <div id="confirm-modal" class="cr-modal-backdrop" hidden>
    <div class="cr-modal cr-modal-sm" role="dialog" aria-modal="true" aria-label="Confirm Action">
      <strong>Confirm Task Cancellation</strong>
      <p id="confirm-modal-text" class="cr-trace-detail"></p>
      <div class="cr-btn-row cr-btn-row-end">
        <button type="button" class="cr-btn" data-close-modal="true">Keep Running</button>
        <button type="button" id="confirm-modal-ok" class="cr-btn cr-btn-danger">Cancel Task</button>
      </div>
    </div>
  </div>

  <!-- Edit Temporary Learning Note Modal -->
  <div id="lesson-edit-modal" class="cr-modal-backdrop" hidden>
    <div class="cr-modal cr-modal-sm" role="dialog" aria-modal="true" aria-label="Edit Temporary Learning Note">
      <strong>Edit Temporary Brave Lesson</strong>
      <input id="edit-lesson-id" type="hidden">
      <label>Title <input id="edit-lesson-title" type="text" class="cr-input" maxlength="200"></label>
      <label>Observation <textarea id="edit-lesson-observation" class="cr-composer-input" maxlength="4000"></textarea></label>
      <label>Attempt <textarea id="edit-lesson-attempt" class="cr-composer-input" maxlength="4000"></textarea></label>
      <label>Result <textarea id="edit-lesson-result" class="cr-composer-input" maxlength="4000"></textarea></label>
      <label>Reusable Lesson <textarea id="edit-lesson-reusable" class="cr-composer-input" maxlength="4000"></textarea></label>
      <div class="cr-btn-row cr-btn-row-end">
        <button type="button" class="cr-btn" data-close-modal="true">Cancel</button>
        <button type="button" id="edit-lesson-save" class="cr-btn cr-btn-primary">Save Note</button>
      </div>
    </div>
  </div>

  <div id="cr-toast" class="cr-toast" hidden></div>
</body>
</html>"##
    )
}

fn render_task_detail_page(state: &AppState, detail: &crate::TaskDetailView) -> String {
    let task = &detail.summary;
    let csrf = state.browser_csrf_token.as_deref().unwrap_or_default();
    let plan = detail
        .plan
        .as_ref()
        .map(|plan| {
            let steps = plan.steps.iter().map(|step| format!(
                "<li><strong>{}</strong> · {} · {} (timeout {}s)</li>",
                escape_html(step.id.as_str()),
                escape_html(&step.tool_name),
                escape_html(&step.expected_outcome),
                step.timeout_secs,
            )).collect::<Vec<_>>().join("\n");
            format!("<section class=\"cr-card\"><h2>Execution Plan</h2><ol>{steps}</ol></section>")
        })
        .unwrap_or_else(|| "<section class=\"cr-card\"><h2>Execution Plan</h2><p class=\"cr-muted\">No plan has been attached.</p></section>".to_string());
    let events = if detail.audit_events.is_empty() {
        "<li>No audit events recorded.</li>".to_string()
    } else {
        detail
            .audit_events
            .iter()
            .map(|event| {
                format!(
                    "<li><span class=\"cr-badge\">{}</span> <strong>#{}</strong> {} · {}</li>",
                    escape_html(&format!("{:?}", event.kind)),
                    event.sequence,
                    escape_html(&event.state.to_string()),
                    escape_html(&event.summary),
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let approvals = if detail.approvals.is_empty() {
        "<section class=\"cr-card\"><h2>Human approvals</h2><p class=\"cr-muted\">No approval records.</p></section>".to_string()
    } else {
        let entries = detail.approvals.iter().map(|approval| {
            let request = &approval.request;
            let approval_id = escape_html(&request.approval_id);
            let step_id = escape_html(request.step_id.as_str());
            let tool_name = escape_html(&request.tool_name);
            let reason = escape_html(&request.reason);
            let risk = escape_html(&format!("{:?}", request.risk_tier));
            let arguments = serde_json::to_string_pretty(&request.arguments)
                .map(|value| escape_html(&value))
                .unwrap_or_else(|_| "[arguments unavailable]".to_string());
            let decision = approval.decision.map(|value| format!("Resolved: {:?}", value))
                .map(|value| format!("<p class=\"cr-muted\">{}</p>", escape_html(&value)))
                .unwrap_or_else(|| "<p><span class=\"cr-badge\">PENDING</span></p>".to_string());
            let actions = if approval.decision.is_none()
                && state.browser_session_token.is_some()
                && !csrf.is_empty()
            {
                let approval_controls = if request.capabilities.contains(&Capability::WorkspaceCopyBack) {
                    "<p class=\"cr-error\">Approval is disabled because this interface cannot display the complete staged workspace diff. You may still reject this request.</p><button class=\"cr-btn-danger\" name=\"decision\" value=\"rejected\" type=\"submit\">Reject</button>"
                } else {
                    "<button class=\"cr-btn-primary\" name=\"decision\" value=\"approved\" type=\"submit\">Approve</button><button class=\"cr-btn-danger\" name=\"decision\" value=\"rejected\" type=\"submit\">Reject</button>"
                };
                format!(
                    "<form method=\"post\" action=\"/ui/tasks/{}/approvals\"><input type=\"hidden\" name=\"csrf_token\" value=\"{}\"><input type=\"hidden\" name=\"approval_id\" value=\"{}\"><input type=\"hidden\" name=\"step_id\" value=\"{}\"><label><input type=\"checkbox\" name=\"confirm_action\" value=\"yes\" required> I understand and confirm this decision.</label><label for=\"reviewer-note-{}\">Reviewer note (optional)</label><input id=\"reviewer-note-{}\" name=\"reviewer_note\" maxlength=\"2048\"><div class=\"cr-form-actions\">{}</div></form>",
                    escape_html(task.task_id.as_str()),
                    escape_html(csrf),
                    approval_id,
                    step_id,
                    step_id,
                    step_id,
                    approval_controls,
                )
            } else {
                String::new()
            };
            format!(
                "<article class=\"cr-approval\"><h3>{} · {}</h3><p><span class=\"cr-badge\">{}</span> · expires at epoch {}</p><p>{}</p><details><summary>Inspect exact tool arguments</summary><pre>{}</pre></details>{}{}</article>",
                tool_name,
                step_id,
                risk,
                request.expires_at_epoch_secs,
                reason,
                arguments,
                decision,
                actions,
            )
        }).collect::<Vec<_>>().join("\n");
        format!("<section class=\"cr-card\"><h2>Human approvals</h2>{entries}</section>")
    };
    let cancel = if state.browser_session_token.is_some()
        && !csrf.is_empty()
        && !matches!(
            task.state,
            TaskState::Completed
                | TaskState::PartiallyCompleted
                | TaskState::Failed
                | TaskState::Cancelled
                | TaskState::TimedOut
        ) {
        format!(
            "<form method=\"post\" action=\"/ui/tasks/{}/cancel\"><input type=\"hidden\" name=\"csrf_token\" value=\"{}\"><button class=\"cr-btn-danger\" type=\"submit\">Cancel task</button></form>",
            escape_html(task.task_id.as_str()),
            escape_html(csrf)
        )
    } else {
        String::new()
    };
    format!(
        "<!doctype html><html lang=\"en\" data-theme=\"dark\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>Task {} — RUSTED AI</title><link rel=\"stylesheet\" href=\"/assets/control_room.css\"></head><body><main class=\"cr-main\"><a class=\"cr-nav-btn\" href=\"/\">← Back to Control Room</a><section class=\"cr-card\"><p class=\"cr-eyebrow\">TASK INSPECTOR</p><h1>{}</h1><p><span class=\"cr-badge\">{}</span></p><p>{}</p><p class=\"cr-muted\">Updated at epoch seconds: {} · Pending approvals: {} · Artifacts: {}</p>{}</section>{}{}<section class=\"cr-card\"><h2>Audit Timeline</h2><ol>{}</ol></section>{}</main></body></html>",
        escape_html(task.task_id.as_str()),
        escape_html(task.task_id.as_str()),
        escape_html(&task.state.to_string()),
        escape_html(&task.objective),
        task.updated_at_epoch_secs,
        task.pending_approval_count,
        detail.artifacts.len(),
        task.terminal_summary
            .as_deref()
            .map(escape_html)
            .unwrap_or_default(),
        plan,
        approvals,
        events,
        cancel,
    )
}

fn escape_html(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    for character in input.chars() {
        match character {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '"' => output.push_str("&quot;"),
            '\'' => output.push_str("&#x27;"),
            _ => output.push(character),
        }
    }
    output
}

// Only compile-time assets are eligible. Compute each identity once, when
// the router is built. Revalidate on every reuse, including after an update
// or restart on the same port. Never cache a session or dynamic response.
fn static_asset(
    media_type: &'static str,
    contents: &'static str,
) -> axum::routing::MethodRouter<AppState> {
    let etag: Arc<str> = format!(
        "\"{}\"",
        rusted_workspace::project::digest(contents.as_bytes())
    )
    .into();
    get(move |headers: HeaderMap| {
        let etag = etag.clone();
        async move {
            let matches = headers
                .get_all(header::IF_NONE_MATCH)
                .iter()
                .filter_map(|h| h.to_str().ok())
                .flat_map(|list| list.split(','))
                .map(str::trim)
                .any(|tag| tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == etag.as_ref());
            let metadata = [
                (header::ETAG, etag.as_ref()),
                (header::CACHE_CONTROL, "private, no-cache, must-revalidate"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ];
            if matches {
                (StatusCode::NOT_MODIFIED, metadata).into_response()
            } else {
                (metadata, [(header::CONTENT_TYPE, media_type)], contents).into_response()
            }
        }
    })
}

fn validate_browser_json_post(state: &AppState, headers: &HeaderMap) -> Result<(), ApiRejection> {
    state
        .guard
        .validate_origin(HttpMethod::Post, header_str(headers, header::ORIGIN))?;
    validate_browser_session(state, headers)?;
    state
        .guard
        .validate_csrf(header_str_by_name(headers, "x-csrf-token"))?;
    Ok(())
}

async fn ui_api_health_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiRejection> {
    validate_browser_session(&state, &headers)?;
    let health = state.handler.service().health().await?;
    Ok(Json(health).into_response())
}

async fn ui_api_list_tasks_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiRejection> {
    validate_browser_session(&state, &headers)?;
    let tasks = state
        .handler
        .service()
        .list_tasks(TaskListQuery {
            states: None,
            limit: Some(100),
            offset: Some(0),
        })
        .await?;
    Ok(Json(tasks).into_response())
}

async fn ui_api_submit_task_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<SubmitTaskRequest>,
) -> Result<Response, ApiRejection> {
    validate_browser_json_post(&state, &headers)?;
    req.validate()?;
    let created = state.handler.service().submit_task(req).await?;
    Ok((StatusCode::CREATED, Json(created)).into_response())
}

async fn ui_api_task_detail_handler(
    State(state): State<AppState>,
    Path(raw_task_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiRejection> {
    validate_browser_session(&state, &headers)?;
    let task_id = TaskId::new(raw_task_id).map_err(ApiError::from)?;
    let detail = state.handler.service().get_task_detail(&task_id).await?;
    Ok(Json(detail).into_response())
}

async fn ui_api_cancel_task_handler(
    State(state): State<AppState>,
    Path(raw_task_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiRejection> {
    validate_browser_json_post(&state, &headers)?;
    let task_id = TaskId::new(raw_task_id).map_err(ApiError::from)?;
    let summary = state.handler.service().cancel_task(&task_id).await?;
    Ok(Json(summary).into_response())
}

fn validate_learning_id(raw: &str, label: &str) -> Result<String, ApiRejection> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(ApiRejection(ApiError::InvalidRequest {
            message: format!("invalid {label} identifier"),
        }));
    }
    Ok(trimmed.to_string())
}

async fn ui_api_pause_task_handler(
    State(state): State<AppState>,
    Path(raw_task_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiRejection> {
    validate_browser_json_post(&state, &headers)?;
    let task_id = TaskId::new(raw_task_id).map_err(ApiError::from)?;
    let summary = state.handler.service().pause_task(&task_id).await?;
    Ok(Json(summary).into_response())
}

async fn ui_api_resume_task_handler(
    State(state): State<AppState>,
    Path(raw_task_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiRejection> {
    validate_browser_json_post(&state, &headers)?;
    let task_id = TaskId::new(raw_task_id).map_err(ApiError::from)?;
    let summary = state.handler.service().resume_task(&task_id).await?;
    Ok(Json(summary).into_response())
}

async fn ui_api_instruct_task_handler(
    State(state): State<AppState>,
    Path(raw_task_id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<TaskInstructionRequest>,
) -> Result<Response, ApiRejection> {
    validate_browser_json_post(&state, &headers)?;
    req.validate()?;
    let task_id = TaskId::new(raw_task_id).map_err(ApiError::from)?;
    let summary = state
        .handler
        .service()
        .send_task_instruction(&task_id, req)
        .await?;
    Ok(Json(summary).into_response())
}

async fn memory_graph_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(view): Query<memory_graph::View>,
) -> Result<Response, ApiRejection> {
    validate_browser_session(&state, &headers)?;
    let snapshot = state.handler.service().get_learning_snapshot().await?;
    Ok(([
        (header::CONTENT_TYPE,"text/html; charset=utf-8"),
        (header::CONTENT_SECURITY_POLICY,"default-src 'none'; style-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'self'"),
        (header::CACHE_CONTROL,"no-store"),
        (header::X_CONTENT_TYPE_OPTIONS,"nosniff"),
        (header::REFERRER_POLICY,"no-referrer"),
    ], memory_graph::render(&snapshot,view)).into_response())
}

async fn ui_api_learning_snapshot_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiRejection> {
    validate_browser_session(&state, &headers)?;
    let snap = state.handler.service().get_learning_snapshot().await?;
    Ok(Json(snap).into_response())
}

async fn ui_api_promote_lesson_handler(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiRejection> {
    validate_browser_json_post(&state, &headers)?;
    let lesson_id = validate_learning_id(&raw_id, "lesson_id")?;
    let skill = state
        .handler
        .service()
        .promote_learning_lesson(&lesson_id)
        .await?;
    Ok(Json(skill).into_response())
}

async fn ui_api_reject_lesson_handler(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiRejection> {
    validate_browser_json_post(&state, &headers)?;
    let lesson_id = validate_learning_id(&raw_id, "lesson_id")?;
    let lesson = state
        .handler
        .service()
        .reject_learning_lesson(&lesson_id)
        .await?;
    Ok(Json(lesson).into_response())
}

async fn ui_api_edit_lesson_handler(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<LearningNoteEditRequest>,
) -> Result<Response, ApiRejection> {
    validate_browser_json_post(&state, &headers)?;
    req.validate()?;
    let lesson_id = validate_learning_id(&raw_id, "lesson_id")?;
    let lesson = state
        .handler
        .service()
        .edit_learning_lesson(&lesson_id, req)
        .await?;
    Ok(Json(lesson).into_response())
}

async fn ui_api_delete_lesson_handler(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiRejection> {
    validate_browser_json_post(&state, &headers)?;
    let lesson_id = validate_learning_id(&raw_id, "lesson_id")?;
    state
        .handler
        .service()
        .delete_learning_lesson(&lesson_id)
        .await?;
    Ok(Json(serde_json::json!({ "deleted": lesson_id })).into_response())
}

async fn ui_api_rollback_skill_handler(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<SkillRollbackRequest>,
) -> Result<Response, ApiRejection> {
    validate_browser_json_post(&state, &headers)?;
    let skill_id = validate_learning_id(&raw_id, "skill_id")?;
    let skill = state
        .handler
        .service()
        .rollback_learning_skill(&skill_id, req)
        .await?;
    Ok(Json(skill).into_response())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UiApprovalPayload {
    approval_id: String,
    step_id: String,
    decision: String,
    reviewer_note: Option<String>,
    #[serde(default)]
    confirm_high_or_critical: bool,
}

async fn ui_api_submit_approval_handler(
    State(state): State<AppState>,
    Path(raw_task_id): Path<String>,
    headers: HeaderMap,
    Json(payload): Json<UiApprovalPayload>,
) -> Result<Response, ApiRejection> {
    validate_browser_json_post(&state, &headers)?;
    let task_id = TaskId::new(raw_task_id).map_err(ApiError::from)?;
    let step_id = PlanStepId::new(payload.step_id).map_err(ApiError::from)?;
    let detail = state.handler.service().get_task_detail(&task_id).await?;
    let pending = detail
        .approvals
        .iter()
        .find(|approval| {
            approval.decision.is_none()
                && approval.request.approval_id == payload.approval_id
                && approval.request.step_id == step_id
        })
        .ok_or(ApiError::InvalidRequest {
            message: "no pending approval exists for this task step".to_string(),
        })?;
    let decision = match payload.decision.as_str() {
        "approve" | "approved" => ApprovalDecision::Approved,
        "reject" | "rejected" => ApprovalDecision::Rejected,
        _ => {
            return Err(ApiError::InvalidRequest {
                message: "decision must be approve/approved or reject/rejected".to_string(),
            }
            .into());
        }
    };
    if decision == ApprovalDecision::Approved
        && pending
            .request
            .capabilities
            .contains(&Capability::WorkspaceCopyBack)
    {
        return Err(ApiError::InvalidRequest {
            message: "workspace copy-back approval is disabled until the Control Room can display the complete staged diff".to_string(),
        }
        .into());
    }
    if decision == ApprovalDecision::Approved
        && matches!(
            pending.request.risk_tier,
            rusted_types::RiskTier::High | rusted_types::RiskTier::Critical
        )
        && !payload.confirm_high_or_critical
    {
        return Err(ApiError::InvalidRequest {
            message: "explicit high-risk confirmation is required".to_string(),
        }
        .into());
    }
    let req = SubmitApprovalRequest {
        task_id,
        step_id,
        decision,
        reviewer_note: payload.reviewer_note,
    };
    req.validate()?;
    let summary = state.handler.service().submit_approval(req).await?;
    Ok(Json(summary).into_response())
}

async fn ui_api_telemetry_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiRejection> {
    validate_browser_session(&state, &headers)?;
    let snapshot = state.handler.service().telemetry_snapshot().await?;
    Ok(Json(snapshot).into_response())
}

#[derive(Debug, Deserialize)]
struct VmFilesQuery {
    path: Option<String>,
}

async fn ui_api_vm_files_handler(
    State(state): State<AppState>,
    Query(query): Query<VmFilesQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiRejection> {
    validate_browser_session(&state, &headers)?;
    let listing = state
        .handler
        .service()
        .list_guest_files(query.path.as_deref())
        .await?;
    Ok(Json(listing).into_response())
}

async fn ui_api_vm_screenshots_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiRejection> {
    validate_browser_session(&state, &headers)?;
    let shots = state.handler.service().list_vm_screenshots().await?;
    Ok(Json(shots).into_response())
}

async fn ui_api_vm_capture_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiRejection> {
    validate_browser_json_post(&state, &headers)?;
    let entry = state.handler.service().capture_vm_screenshot().await?;
    Ok(Json(entry).into_response())
}

async fn ui_api_vm_clear_screenshots_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiRejection> {
    validate_browser_json_post(&state, &headers)?;
    state.handler.service().clear_vm_screenshots().await?;
    Ok(Json(serde_json::json!({ "cleared": true })).into_response())
}

async fn ui_api_vm_screenshot_bytes_handler(
    State(state): State<AppState>,
    Path(screenshot_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiRejection> {
    validate_browser_session(&state, &headers)?;
    let payload = state
        .handler
        .service()
        .get_vm_screenshot(&screenshot_id)
        .await?;
    let content_type = match payload.entry.media_type.as_str() {
        "image/jpeg" => "image/jpeg",
        "image/webp" => "image/webp",
        _ => "image/png",
    };
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        payload.bytes,
    )
        .into_response())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct VmActionPayload {
    action: QuickActionKind,
}

async fn ui_api_vm_action_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<VmActionPayload>,
) -> Result<Response, ApiRejection> {
    validate_browser_json_post(&state, &headers)?;
    let res = state
        .handler
        .service()
        .trigger_quick_action(payload.action)
        .await?;
    Ok(Json(res).into_response())
}

#[derive(Debug, Deserialize)]
struct LogsQuery {
    limit: Option<usize>,
}

async fn ui_api_logs_handler(
    State(state): State<AppState>,
    Query(query): Query<LogsQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiRejection> {
    validate_browser_session(&state, &headers)?;
    let logs = state
        .handler
        .service()
        .list_logs(query.limit.unwrap_or(200))
        .await?;
    Ok(Json(logs).into_response())
}

async fn ui_api_events_sse_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiRejection> {
    validate_browser_session(&state, &headers)?;
    let rx = state.handler.service().subscribe_events(None)?;
    Ok(build_sse_response(rx))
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
    serve_on_listener(listener, state).await
}

/// Serves the Control Room Axum router on a pre-bound loopback [`TcpListener`].
pub async fn serve_on_listener(listener: TcpListener, state: AppState) -> Result<(), ApiError> {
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

    let mut response = next.run(req).await;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(response)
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

async fn pause_task_handler(
    State(state): State<AppState>,
    Path(raw_task_id): Path<String>,
) -> Result<Json<VersionedContract<crate::TaskSummary>>, ApiRejection> {
    let task_id = TaskId::new(raw_task_id).map_err(ApiError::from)?;
    let summary = state.handler.service().pause_task(&task_id).await?;
    Ok(Json(VersionedContract::new(summary)))
}

async fn resume_task_handler(
    State(state): State<AppState>,
    Path(raw_task_id): Path<String>,
) -> Result<Json<VersionedContract<crate::TaskSummary>>, ApiRejection> {
    let task_id = TaskId::new(raw_task_id).map_err(ApiError::from)?;
    let summary = state.handler.service().resume_task(&task_id).await?;
    Ok(Json(VersionedContract::new(summary)))
}

async fn instruct_task_handler(
    State(state): State<AppState>,
    Path(raw_task_id): Path<String>,
    Json(req): Json<TaskInstructionRequest>,
) -> Result<Json<VersionedContract<crate::TaskSummary>>, ApiRejection> {
    req.validate()?;
    let task_id = TaskId::new(raw_task_id).map_err(ApiError::from)?;
    let summary = state
        .handler
        .service()
        .send_task_instruction(&task_id, req)
        .await?;
    Ok(Json(VersionedContract::new(summary)))
}

async fn learning_snapshot_handler(
    State(state): State<AppState>,
) -> Result<Json<VersionedContract<rusted_types::LearningMemorySnapshot>>, ApiRejection> {
    let snap = state.handler.service().get_learning_snapshot().await?;
    Ok(Json(VersionedContract::new(snap)))
}

async fn promote_lesson_handler(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
) -> Result<Json<VersionedContract<rusted_types::ReusableSkill>>, ApiRejection> {
    let lesson_id = validate_learning_id(&raw_id, "lesson_id")?;
    let skill = state
        .handler
        .service()
        .promote_learning_lesson(&lesson_id)
        .await?;
    Ok(Json(VersionedContract::new(skill)))
}

async fn reject_lesson_handler(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
) -> Result<Json<VersionedContract<rusted_types::TemporaryLesson>>, ApiRejection> {
    let lesson_id = validate_learning_id(&raw_id, "lesson_id")?;
    let lesson = state
        .handler
        .service()
        .reject_learning_lesson(&lesson_id)
        .await?;
    Ok(Json(VersionedContract::new(lesson)))
}

async fn edit_lesson_handler(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
    Json(req): Json<LearningNoteEditRequest>,
) -> Result<Json<VersionedContract<rusted_types::TemporaryLesson>>, ApiRejection> {
    req.validate()?;
    let lesson_id = validate_learning_id(&raw_id, "lesson_id")?;
    let lesson = state
        .handler
        .service()
        .edit_learning_lesson(&lesson_id, req)
        .await?;
    Ok(Json(VersionedContract::new(lesson)))
}

async fn delete_lesson_handler(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
) -> Result<Json<VersionedContract<bool>>, ApiRejection> {
    let lesson_id = validate_learning_id(&raw_id, "lesson_id")?;
    state
        .handler
        .service()
        .delete_learning_lesson(&lesson_id)
        .await?;
    Ok(Json(VersionedContract::new(true)))
}

async fn rollback_skill_handler(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
    Json(req): Json<SkillRollbackRequest>,
) -> Result<Json<VersionedContract<rusted_types::ReusableSkill>>, ApiRejection> {
    let skill_id = validate_learning_id(&raw_id, "skill_id")?;
    let skill = state
        .handler
        .service()
        .rollback_learning_skill(&skill_id, req)
        .await?;
    Ok(Json(VersionedContract::new(skill)))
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
    Ok(build_sse_response(rx))
}

fn build_sse_response(
    rx: tokio::sync::broadcast::Receiver<ControlRoomEvent>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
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

    Sse::new(event_stream).keep_alive(KeepAlive::default())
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
                summary.terminal_summary = Some("cancelled by operator".to_string());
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
        Ok(build_router(
            AppState::new(handler).with_browser_credentials(TEST_SESSION_TOKEN, TEST_CSRF_TOKEN),
        ))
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

        let detail_req = Request::builder()
            .method(Method::GET)
            .uri("/api/v1/tasks/task-axum-1")
            .header(header::HOST, "127.0.0.1:8484")
            .header(
                header::AUTHORIZATION,
                format!("Bearer {TEST_SESSION_TOKEN}"),
            )
            .body(Body::empty())?;
        let detail_resp = app.clone().oneshot(detail_req).await?;
        assert_eq!(detail_resp.status(), StatusCode::OK);
        let detail_body = to_bytes(detail_resp.into_body(), 1024 * 64).await?;
        let detail: VersionedContract<TaskDetailView> = serde_json::from_slice(&detail_body)?;
        assert_eq!(detail.payload.summary.state, TaskState::Cancelled);
        assert_eq!(
            detail.payload.summary.terminal_summary.as_deref(),
            Some("cancelled by operator")
        );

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
    #[tokio::test]
    async fn fresh_task_link_establishes_session_without_disclosing_task()
    -> Result<(), Box<dyn std::error::Error>> {
        let app = build_test_app(DEFAULT_MAX_BODY_BYTES)?;
        for path in ["/ui/tasks/private-task", "/ui/api/tasks/private-task"] {
            let request = Request::builder()
                .uri(path)
                .header(header::HOST, "127.0.0.1:8484")
                .body(Body::empty())?;
            let response = app.clone().oneshot(request).await?;
            if path.starts_with("/ui/api/") {
                assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
                assert!(!response.headers().contains_key(header::SET_COOKIE));
                continue;
            }
            assert_eq!(response.status(), StatusCode::OK);
            assert!(
                response.headers()[header::SET_COOKIE]
                    .to_str()?
                    .contains("SameSite=Strict")
            );
            let html = String::from_utf8(to_bytes(response.into_body(), 8192).await?.to_vec())?;
            assert!(html.contains("Open task"));
            assert!(!html.contains("private-task"));
        }
        Ok(())
    }

    #[tokio::test]
    async fn browser_control_room_renders_live_server_data_and_sets_http_only_session_cookie()
    -> Result<(), Box<dyn std::error::Error>> {
        let app = build_test_app(DEFAULT_MAX_BODY_BYTES)?;
        let request = Request::builder()
            .method(Method::GET)
            .uri("/")
            .header(header::HOST, "127.0.0.1:8484")
            .body(Body::empty())?;
        let response = app.oneshot(request).await?;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("text/html; charset=utf-8")
        );
        let cookie = response
            .headers()
            .get(header::SET_COOKIE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        assert!(cookie.contains("rusted_session="));
        assert!(cookie.contains("HttpOnly"));
        assert!(cookie.contains("SameSite=Strict"));
        let body = to_bytes(response.into_body(), 128 * 1024).await?;
        let html = String::from_utf8(body.to_vec())?;
        assert!(html.contains("Autonomous Operations Console"));
        assert!(html.contains("Live Environment"));
        assert!(html.contains("System Telemetry"));
        assert!(html.contains("AI Activity"));
        assert!(html.contains("src=\"/assets/control_room.js\""));
        assert!(html.contains("meta name=\"csrf-token\""));
        Ok(())
    }

    #[tokio::test]
    async fn health_route_returns_json_not_the_control_room_html_shell()
    -> Result<(), Box<dyn std::error::Error>> {
        let app = build_test_app(DEFAULT_MAX_BODY_BYTES)?;
        let request = Request::builder()
            .method(Method::GET)
            .uri("/health")
            .header(header::HOST, "127.0.0.1:8484")
            .body(Body::empty())?;
        let response = app.oneshot(request).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        assert!(content_type.starts_with("application/json"));
        let body = to_bytes(response.into_body(), 16 * 1024).await?;
        let json: serde_json::Value = serde_json::from_slice(&body)?;
        assert_eq!(json["payload"]["service_name"], "rusted-control-room");
        Ok(())
    }

    #[tokio::test]
    async fn browser_task_form_requires_same_origin_cookie_and_csrf_token()
    -> Result<(), Box<dyn std::error::Error>> {
        let app = build_test_app(DEFAULT_MAX_BODY_BYTES)?;
        let request = Request::builder()
            .method(Method::POST)
            .uri("/ui/tasks")
            .header(header::HOST, "127.0.0.1:8484")
            .header(header::ORIGIN, "http://127.0.0.1:8484")
            .header(
                header::COOKIE,
                format!("rusted_session={TEST_SESSION_TOKEN}"),
            )
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(format!(
                "objective=Inspect+the+guest&csrf_token={TEST_CSRF_TOKEN}"
            )))?;
        let response = app.clone().oneshot(request).await?;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            response
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("/")
        );

        let bad_csrf = Request::builder()
            .method(Method::POST)
            .uri("/ui/tasks")
            .header(header::HOST, "127.0.0.1:8484")
            .header(header::ORIGIN, "http://127.0.0.1:8484")
            .header(
                header::COOKIE,
                format!("rusted_session={TEST_SESSION_TOKEN}"),
            )
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(
                "objective=Inspect+the+guest&csrf_token=incorrect-token",
            ))?;
        let response = app.oneshot(bad_csrf).await?;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        Ok(())
    }

    #[tokio::test]
    async fn graph_is_read_only_and_requires_a_browser_session()
    -> Result<(), Box<dyn std::error::Error>> {
        let app = build_test_app(DEFAULT_MAX_BODY_BYTES)?;
        for (cookie, status) in [
            ("invalid", StatusCode::UNAUTHORIZED),
            (TEST_SESSION_TOKEN, StatusCode::OK),
        ] {
            let req = Request::builder()
                .method(Method::GET)
                .uri("/ui/memory?q=%3Cscript%3E")
                .header(header::HOST, "127.0.0.1:8484")
                .header(header::COOKIE, format!("rusted_session={cookie}"))
                .body(Body::empty())?;
            let response = app.clone().oneshot(req).await?;
            assert_eq!(response.status(), status);
            if status == StatusCode::OK {
                assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
                assert!(
                    response.headers()[header::CONTENT_SECURITY_POLICY]
                        .to_str()?
                        .contains("frame-ancestors 'self'")
                );
                let html = String::from_utf8(
                    axum::body::to_bytes(response.into_body(), 100_000)
                        .await?
                        .to_vec(),
                )?;
                assert!(!html.contains("<script"));
                assert!(html.contains("&lt;script&gt;"));
                assert!(html.contains("Knowledge graph"));
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn ui_api_routes_enforce_session_cookie_and_serve_assets()
    -> Result<(), Box<dyn std::error::Error>> {
        let app = build_test_app(DEFAULT_MAX_BODY_BYTES)?;

        // Unauthenticated /ui/api/health must be rejected.
        let unauth = Request::builder()
            .method(Method::GET)
            .uri("/ui/api/health")
            .header(header::HOST, "127.0.0.1:8484")
            .body(Body::empty())?;
        let resp = app.clone().oneshot(unauth).await?;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        // Authenticated via HttpOnly cookie succeeds.
        let authed = Request::builder()
            .method(Method::GET)
            .uri("/ui/api/health")
            .header(header::HOST, "127.0.0.1:8484")
            .header(
                header::COOKIE,
                format!("rusted_session={TEST_SESSION_TOKEN}"),
            )
            .body(Body::empty())?;
        let resp = app.clone().oneshot(authed).await?;
        assert_eq!(resp.status(), StatusCode::OK);

        // Static assets return 200.
        for asset in [
            "/assets/control_room.css",
            "/assets/control_room.js",
            "/assets/rusted-ai-mark.svg",
        ] {
            let req = Request::builder()
                .method(Method::GET)
                .uri(asset)
                .header(header::HOST, "127.0.0.1:8484")
                .body(Body::empty())?;
            let r = app.clone().oneshot(req).await?;
            assert_eq!(r.status(), StatusCode::OK);
            assert_eq!(
                r.headers()[header::CACHE_CONTROL],
                "private, no-cache, must-revalidate"
            );
            assert!(!r.headers().contains_key(header::SET_COOKIE));
            let tag = r.headers()[header::ETAG].to_str()?;
            for value in [tag.to_owned(), format!("\"old\", W/{tag}"), "*".to_owned()] {
                let cached = app
                    .clone()
                    .oneshot(
                        Request::get(asset)
                            .header(header::HOST, "127.0.0.1:8484")
                            .header(header::IF_NONE_MATCH, value)
                            .body(Body::empty())?,
                    )
                    .await?;
                assert_eq!(cached.status(), StatusCode::NOT_MODIFIED);
                assert_eq!(cached.headers()[header::ETAG], tag);
                assert!(!cached.headers().contains_key(header::SET_COOKIE));
                assert!(
                    axum::body::to_bytes(cached.into_body(), 0)
                        .await?
                        .is_empty()
                );
            }
            let changed = app
                .clone()
                .oneshot(
                    Request::get(asset)
                        .header(header::HOST, "127.0.0.1:8484")
                        .header(header::IF_NONE_MATCH, "\"old\"")
                        .body(Body::empty())?,
                )
                .await?;
            assert_eq!(changed.status(), StatusCode::OK);
            assert_eq!(changed.headers()[header::ETAG], tag);
        }
        Ok(())
    }

    #[tokio::test]
    async fn vm_live_controls_clear_route_and_sse_events_are_wired()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::{VmDisplayStreamStatus, VmScreenshotEntry};
        use axum::body::to_bytes;

        let app = build_test_app(DEFAULT_MAX_BODY_BYTES)?;

        // Main Control Room HTML and detached VM HTML include live toggle & clear history controls.
        for path in ["/", "/vm-window"] {
            let req = Request::builder()
                .method(Method::GET)
                .uri(path)
                .header(header::HOST, "127.0.0.1:8484")
                .header(
                    header::COOKIE,
                    format!("rusted_session={TEST_SESSION_TOKEN}"),
                )
                .body(Body::empty())?;
            let resp = app.clone().oneshot(req).await?;
            assert_eq!(resp.status(), StatusCode::OK);
            let body = to_bytes(resp.into_body(), 1024 * 1024).await?;
            let html = String::from_utf8(body.to_vec())?;
            assert!(html.contains("vm-live-toggle-btn"));
            assert!(html.contains("vm-clear-history-btn"));
            assert!(html.contains("vm-capture-countdown"));
            assert!(!html.contains("Guest Online (Screenshot Mode)"));
        }

        // Extract CSRF token from GET / to test POST /ui/api/vm/screenshots/clear.
        let clear_no_csrf = Request::builder()
            .method(Method::POST)
            .uri("/ui/api/vm/screenshots/clear")
            .header(header::HOST, "127.0.0.1:8484")
            .header(header::ORIGIN, "http://127.0.0.1:8484")
            .header(
                header::COOKIE,
                format!("rusted_session={TEST_SESSION_TOKEN}"),
            )
            .body(Body::empty())?;
        let resp = app.clone().oneshot(clear_no_csrf).await?;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        let home_req = Request::builder()
            .method(Method::GET)
            .uri("/")
            .header(header::HOST, "127.0.0.1:8484")
            .header(
                header::COOKIE,
                format!("rusted_session={TEST_SESSION_TOKEN}"),
            )
            .body(Body::empty())?;
        let home_resp = app.clone().oneshot(home_req).await?;
        let home_html =
            String::from_utf8(to_bytes(home_resp.into_body(), 1024 * 1024).await?.to_vec())?;
        let marker = "name=\"csrf-token\" content=\"";
        let start = home_html
            .find(marker)
            .ok_or("missing csrf-token meta tag")?
            + marker.len();
        let end = home_html[start..]
            .find('"')
            .ok_or("unterminated csrf-token meta tag")?;
        let csrf_token = &home_html[start..start + end];

        let clear_ok = Request::builder()
            .method(Method::POST)
            .uri("/ui/api/vm/screenshots/clear")
            .header(header::HOST, "127.0.0.1:8484")
            .header(header::ORIGIN, "http://127.0.0.1:8484")
            .header(
                header::COOKIE,
                format!("rusted_session={TEST_SESSION_TOKEN}"),
            )
            .header("x-csrf-token", csrf_token)
            .body(Body::empty())?;
        let resp = app.oneshot(clear_ok).await?;
        assert_eq!(resp.status(), StatusCode::OK);

        // Verify SSE event contract serialization for new VM live events.
        let shot_ev = ControlRoomEvent::VmScreenshotCaptured(VmScreenshotEntry {
            screenshot_id: "shot-9".to_string(),
            captured_at_epoch_secs: 1_700_000_000,
            media_type: "image/png".to_string(),
            width: Some(1280),
            height: Some(800),
            byte_len: 1234,
            source: "observer".to_string(),
        });
        let shot_json = serde_json::to_string(&VersionedContract::new(shot_ev))?;
        assert!(shot_json.contains("\"event\":\"vm_screenshot_captured\""));

        let status_ev = ControlRoomEvent::VmDisplayStatusChanged {
            status: VmDisplayStreamStatus::Live,
            detail: Some("DISPLAY=:0".to_string()),
        };
        let status_json = serde_json::to_string(&VersionedContract::new(status_ev))?;
        assert!(status_json.contains("\"event\":\"vm_display_status_changed\""));
        assert!(status_json.contains("\"live\""));
        Ok(())
    }

    #[tokio::test]
    async fn phase5_control_room_exposes_chat_default_collapsed_telemetry_and_learning_routes()
    -> Result<(), Box<dyn std::error::Error>> {
        let app = build_test_app(DEFAULT_MAX_BODY_BYTES)?;

        // 1. Default HTML shell opens Chat tab, collapses Developer Details and Telemetry drawer.
        let home_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/")
                    .header(header::HOST, "127.0.0.1:8484")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(home_resp.status(), StatusCode::OK);
        let body = axum::body::to_bytes(home_resp.into_body(), 1024 * 1024).await?;
        let html = String::from_utf8(body.to_vec())?;
        assert!(html.contains(r#"data-activity-tab="chat""#));
        assert!(html.contains(r#"data-telemetry="closed""#));
        assert!(html.contains(r#"id="activity-chat-pane""#));
        assert!(html.contains(r#"id="developer-details-drawer" class="cr-dev-details""#));
        assert!(!html.contains(r#"id="developer-details-drawer" class="cr-dev-details" open"#));
        assert!(html.contains(r#"id="activity-learning-pane""#));

        // 2. Learning endpoint requires session auth for UI API and bearer for /api/v1.
        let unauth_learning = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/ui/api/learning")
                    .header(header::HOST, "127.0.0.1:8484")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(unauth_learning.status(), StatusCode::UNAUTHORIZED);

        let auth_learning = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/ui/api/learning")
                    .header(header::HOST, "127.0.0.1:8484")
                    .header(
                        header::COOKIE,
                        format!("rusted_session={TEST_SESSION_TOKEN}"),
                    )
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(auth_learning.status(), StatusCode::OK);

        // 3. Path traversal in learning lesson ID is rejected.
        let marker = r#"<meta name="csrf-token" content=""#;
        let start = html.find(marker).ok_or("missing csrf")? + marker.len();
        let end = html[start..].find('"').ok_or("unterminated csrf")?;
        let csrf = &html[start..start + end];

        let bad_lesson = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/ui/api/learning/lessons/..%2Fetc/promote")
                    .header(header::HOST, "127.0.0.1:8484")
                    .header(header::ORIGIN, "http://127.0.0.1:8484")
                    .header(
                        header::COOKIE,
                        format!("rusted_session={TEST_SESSION_TOKEN}"),
                    )
                    .header("x-csrf-token", csrf)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(bad_lesson.status(), StatusCode::BAD_REQUEST);
        Ok(())
    }
}
