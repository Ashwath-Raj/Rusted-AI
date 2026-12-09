//! Typed Rust Control Room API client and in-memory session security layer.
//!
//! Enforces:
//! - Loopback-only API base URLs (`127.0.0.1`, `[::1]`, `localhost`).
//! - In-memory-only [`SessionCredentials`] (never placed in URLs, `localStorage`,
//!   `sessionStorage`, or logs).
//! - Validated artifact URLs constructed strictly from `TaskId` + `ArtifactId`
//!   returned by the API (never from untrusted model output).

use crate::UiError;
use rusted_types::{ApprovalDecision, PlanStepId, TaskId};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Minimum token length matching `rusted-api::MIN_SECURITY_TOKEN_LEN`.
pub const MIN_UI_TOKEN_LEN: usize = 16;

/// In-memory session credentials for Control Room API calls.
///
/// `Debug` is explicitly redacted so tokens are never written to logs.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionCredentials {
    session_token: String,
    csrf_token: String,
}

impl SessionCredentials {
    /// Validates and constructs in-memory [`SessionCredentials`].
    pub fn new(
        session_token: impl Into<String>,
        csrf_token: impl Into<String>,
    ) -> Result<Self, UiError> {
        let session = session_token.into();
        let csrf = csrf_token.into();
        if session.trim().len() < MIN_UI_TOKEN_LEN
            || session.contains(char::is_whitespace)
            || session.contains('\0')
        {
            return Err(UiError::Validation(
                "session_token must be at least 16 non-whitespace characters".to_string(),
            ));
        }
        if csrf.trim().len() < MIN_UI_TOKEN_LEN
            || csrf.contains(char::is_whitespace)
            || csrf.contains('\0')
        {
            return Err(UiError::Validation(
                "csrf_token must be at least 16 non-whitespace characters".to_string(),
            ));
        }
        Ok(Self {
            session_token: session,
            csrf_token: csrf,
        })
    }

    /// Returns the `Authorization` header value (`Bearer <token>`).
    #[must_use]
    pub fn authorization_header(&self) -> String {
        format!("Bearer {}", self.session_token)
    }

    /// Returns the `X-CSRF-Token` header value.
    #[must_use]
    pub fn csrf_header(&self) -> &str {
        &self.csrf_token
    }
}

impl fmt::Debug for SessionCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionCredentials")
            .field("session_token", &"[REDACTED]")
            .field("csrf_token", &"[REDACTED]")
            .finish()
    }
}

/// Validated loopback-only Control Room API client configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiClientConfig {
    base_url: String,
}

impl ApiClientConfig {
    /// Validates that `base_url` targets loopback (`127.0.0.1`, `[::1]`, or `localhost`).
    pub fn new(base_url: impl Into<String>) -> Result<Self, UiError> {
        let raw = base_url.into();
        let trimmed = raw.trim().trim_end_matches('/');
        let rest = trimmed
            .strip_prefix("http://")
            .ok_or_else(|| UiError::Validation("API base_url must use http://".to_string()))?;
        let host_port = rest.split('/').next().unwrap_or("");
        let is_loopback = host_port.starts_with("127.0.0.1")
            || host_port.starts_with("[::1]")
            || host_port.starts_with("localhost");
        if !is_loopback {
            return Err(UiError::Validation(
                "API base_url must target loopback (127.0.0.1, [::1], or localhost)".to_string(),
            ));
        }
        Ok(Self {
            base_url: trimmed.to_string(),
        })
    }

    /// Returns the normalized base URL.
    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base_url
    }
}

impl Default for ApiClientConfig {
    fn default() -> Self {
        Self {
            base_url: "http://127.0.0.1:8787".to_string(),
        }
    }
}

/// HTTP request specification built by [`ControlRoomApiClient`] without putting secrets in URLs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiRequestSpec {
    /// HTTP method (`GET` or `POST`).
    pub method: &'static str,
    /// Full request URL (never contains tokens).
    pub url: String,
    /// Request headers (`Authorization`, `Accept`, optional `Content-Type`, optional `X-CSRF-Token`).
    pub headers: Vec<(String, String)>,
    /// Optional JSON request body.
    pub body: Option<String>,
}

/// Validated task submission payload mirroring `rusted-api::SubmitTaskRequest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmitTaskPayload {
    /// Natural-language task objective.
    pub objective: String,
    /// Optional pre-registered workspace grant ID.
    #[serde(default)]
    pub workspace_grant_id: Option<String>,
    /// Optional workspace access mode (`read_only` or `read_write_staged`).
    #[serde(default)]
    pub workspace_mode: Option<String>,
}

/// Validated approval submission payload mirroring `rusted-api::SubmitApprovalRequest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmitApprovalPayload {
    /// Task identifier.
    pub task_id: TaskId,
    /// Step identifier.
    pub step_id: PlanStepId,
    /// Operator decision.
    pub decision: ApprovalDecision,
    /// Optional concise reviewer note.
    #[serde(default)]
    pub reviewer_note: Option<String>,
}

/// Validates an artifact identifier returned by the API before constructing an artifact URL.
pub fn validate_artifact_id(raw: &str) -> Result<&str, UiError> {
    if raw.is_empty() || raw.len() > 64 {
        return Err(UiError::Validation(
            "artifact_id must be 1..=64 characters".to_string(),
        ));
    }
    if !raw
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(UiError::Validation(
            "artifact_id must contain only ASCII alphanumeric, '-', or '_'".to_string(),
        ));
    }
    Ok(raw)
}

/// Typed Control Room API request builder.
#[derive(Debug, Clone)]
pub struct ControlRoomApiClient {
    config: ApiClientConfig,
}

impl ControlRoomApiClient {
    /// Creates a new [`ControlRoomApiClient`].
    #[must_use]
    pub const fn new(config: ApiClientConfig) -> Self {
        Self { config }
    }

    fn build_get(&self, path: &str, creds: &SessionCredentials) -> ApiRequestSpec {
        ApiRequestSpec {
            method: "GET",
            url: format!("{}{path}", self.config.base_url()),
            headers: vec![
                ("Authorization".to_string(), creds.authorization_header()),
                ("Accept".to_string(), "application/json".to_string()),
            ],
            body: None,
        }
    }

    fn build_post(
        &self,
        path: &str,
        creds: &SessionCredentials,
        body: Option<String>,
    ) -> ApiRequestSpec {
        let mut headers = vec![
            ("Authorization".to_string(), creds.authorization_header()),
            ("X-CSRF-Token".to_string(), creds.csrf_header().to_string()),
            ("Accept".to_string(), "application/json".to_string()),
        ];
        if body.is_some() {
            headers.push(("Content-Type".to_string(), "application/json".to_string()));
        }
        ApiRequestSpec {
            method: "POST",
            url: format!("{}{path}", self.config.base_url()),
            headers,
            body,
        }
    }

    /// Builds `GET /api/v1/health`.
    #[must_use]
    pub fn health_request(&self, creds: &SessionCredentials) -> ApiRequestSpec {
        self.build_get("/api/v1/health", creds)
    }

    /// Builds `POST /api/v1/tasks`.
    pub fn submit_task_request(
        &self,
        creds: &SessionCredentials,
        payload: &SubmitTaskPayload,
    ) -> Result<ApiRequestSpec, UiError> {
        if payload.objective.trim().is_empty() {
            return Err(UiError::Validation(
                "task objective must not be empty".to_string(),
            ));
        }
        let body = serde_json::to_string(payload)
            .map_err(|err| UiError::Serialization(err.to_string()))?;
        Ok(self.build_post("/api/v1/tasks", creds, Some(body)))
    }

    /// Builds `GET /api/v1/tasks`.
    #[must_use]
    pub fn list_tasks_request(&self, creds: &SessionCredentials) -> ApiRequestSpec {
        self.build_get("/api/v1/tasks", creds)
    }

    /// Builds `GET /api/v1/tasks/{id}`.
    #[must_use]
    pub fn task_detail_request(
        &self,
        creds: &SessionCredentials,
        task_id: &TaskId,
    ) -> ApiRequestSpec {
        self.build_get(&format!("/api/v1/tasks/{}", task_id.as_str()), creds)
    }

    /// Builds `GET /api/v1/tasks/{id}/plan`.
    #[must_use]
    pub fn task_plan_request(
        &self,
        creds: &SessionCredentials,
        task_id: &TaskId,
    ) -> ApiRequestSpec {
        self.build_get(&format!("/api/v1/tasks/{}/plan", task_id.as_str()), creds)
    }

    /// Builds `GET /api/v1/tasks/{id}/events`.
    #[must_use]
    pub fn task_events_request(
        &self,
        creds: &SessionCredentials,
        task_id: &TaskId,
    ) -> ApiRequestSpec {
        self.build_get(&format!("/api/v1/tasks/{}/events", task_id.as_str()), creds)
    }

    /// Builds `GET /api/v1/tasks/{id}/observations`.
    #[must_use]
    pub fn task_observations_request(
        &self,
        creds: &SessionCredentials,
        task_id: &TaskId,
    ) -> ApiRequestSpec {
        self.build_get(
            &format!("/api/v1/tasks/{}/observations", task_id.as_str()),
            creds,
        )
    }

    /// Builds `GET /api/v1/tasks/{id}/results`.
    #[must_use]
    pub fn task_results_request(
        &self,
        creds: &SessionCredentials,
        task_id: &TaskId,
    ) -> ApiRequestSpec {
        self.build_get(
            &format!("/api/v1/tasks/{}/results", task_id.as_str()),
            creds,
        )
    }

    /// Builds `GET /api/v1/approvals`.
    #[must_use]
    pub fn list_pending_approvals_request(&self, creds: &SessionCredentials) -> ApiRequestSpec {
        self.build_get("/api/v1/approvals", creds)
    }

    /// Builds `POST /api/v1/tasks/{id}/approvals`.
    pub fn submit_approval_request(
        &self,
        creds: &SessionCredentials,
        payload: &SubmitApprovalPayload,
    ) -> Result<ApiRequestSpec, UiError> {
        let body = serde_json::to_string(payload)
            .map_err(|err| UiError::Serialization(err.to_string()))?;
        Ok(self.build_post(
            &format!("/api/v1/tasks/{}/approvals", payload.task_id.as_str()),
            creds,
            Some(body),
        ))
    }

    /// Builds `POST /api/v1/tasks/{id}/cancel`.
    #[must_use]
    pub fn cancel_task_request(
        &self,
        creds: &SessionCredentials,
        task_id: &TaskId,
    ) -> ApiRequestSpec {
        self.build_post(
            &format!("/api/v1/tasks/{}/cancel", task_id.as_str()),
            creds,
            None,
        )
    }

    /// Builds `GET /api/v1/tasks/{id}/artifacts/{artifact_id}` from validated API IDs only.
    pub fn artifact_request(
        &self,
        creds: &SessionCredentials,
        task_id: &TaskId,
        artifact_id: &str,
    ) -> Result<ApiRequestSpec, UiError> {
        let safe_id = validate_artifact_id(artifact_id)?;
        Ok(self.build_get(
            &format!("/api/v1/tasks/{}/artifacts/{safe_id}", task_id.as_str()),
            creds,
        ))
    }

    /// Builds `GET /api/v1/events` (authenticated via `Authorization` header, never URL tokens).
    #[must_use]
    pub fn sse_events_request(
        &self,
        creds: &SessionCredentials,
        task_id: Option<&TaskId>,
    ) -> ApiRequestSpec {
        let path = match task_id {
            Some(id) => format!("/api/v1/events?task_id={}", id.as_str()),
            None => "/api/v1/events".to_string(),
        };
        ApiRequestSpec {
            method: "GET",
            url: format!("{}{path}", self.config.base_url()),
            headers: vec![
                ("Authorization".to_string(), creds.authorization_header()),
                ("Accept".to_string(), "text/event-stream".to_string()),
            ],
            body: None,
        }
    }
}
