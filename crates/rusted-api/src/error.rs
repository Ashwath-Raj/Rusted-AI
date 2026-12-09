//! Structured, redacted error types for the Control Room API boundary.

use rusted_storage::redact_secrets;
use rusted_types::{CONTRACT_SCHEMA_VERSION, DomainError, ErrorCategory};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Redacted JSON error payload returned to Control Room API callers.
///
/// Internal diagnostics, host paths, QMP/SSH details, and secrets are never
/// included in serialized responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RedactedErrorResponse {
    /// Contract schema version.
    pub schema_version: u32,
    /// HTTP status code associated with this error.
    pub status_code: u16,
    /// Deterministic RUSTED AI error category.
    pub category: ErrorCategory,
    /// Stable machine-readable error code.
    pub code: String,
    /// Safe, redacted human-readable error message.
    pub message: String,
}

/// Errors produced by the Control Room API boundary and security guards.
#[derive(Debug, Error)]
pub enum ApiError {
    /// Legacy M0 scaffolding variant preserved for compatibility.
    #[error("rusted-api endpoint is not implemented")]
    NotImplemented,

    /// Bind address is not a permitted loopback address (`127.0.0.1` or `::1`).
    #[error("invalid loopback bind address: {reason}")]
    InvalidBindAddress {
        /// Safe reason describing the bind validation failure.
        reason: String,
    },

    /// Request failed bearer session token authentication.
    #[error("unauthorized request: {reason}")]
    Unauthorized {
        /// Static, non-secret reason for authentication failure.
        reason: &'static str,
    },

    /// Request failed Host, Origin, or CSRF validation.
    #[error("forbidden request: {reason}")]
    Forbidden {
        /// Static, non-secret reason for security guard rejection.
        reason: &'static str,
    },

    /// Request body exceeded the configured maximum byte limit.
    #[error("request payload too large ({actual_bytes} bytes > {max_bytes} max bytes)")]
    PayloadTooLarge {
        /// Configured maximum body size in bytes.
        max_bytes: usize,
        /// Observed request body size in bytes.
        actual_bytes: usize,
    },

    /// Request parameters or JSON payload failed validation.
    #[error("invalid request: {message}")]
    InvalidRequest {
        /// Safe validation error detail.
        message: String,
    },

    /// Requested resource or route does not exist.
    #[error("resource not found: {resource}")]
    NotFound {
        /// Static resource name.
        resource: &'static str,
    },

    /// Operation conflicts with current task or approval state.
    #[error("state conflict: {message}")]
    Conflict {
        /// Safe conflict description.
        message: String,
    },

    /// Downstream application service is temporarily unavailable.
    #[error("service unavailable: {message}")]
    ServiceUnavailable {
        /// Safe availability message.
        message: String,
    },

    /// Internal error whose details must be redacted from API callers.
    #[error("internal control room error")]
    Internal,
}

impl ApiError {
    /// Returns the HTTP status code for this error.
    #[must_use]
    pub const fn status_code(&self) -> u16 {
        match self {
            Self::NotImplemented => 501,
            Self::InvalidBindAddress { .. } | Self::InvalidRequest { .. } => 400,
            Self::Unauthorized { .. } => 401,
            Self::Forbidden { .. } => 403,
            Self::NotFound { .. } => 404,
            Self::Conflict { .. } => 409,
            Self::PayloadTooLarge { .. } => 413,
            Self::ServiceUnavailable { .. } => 503,
            Self::Internal => 500,
        }
    }

    /// Returns the deterministic [`ErrorCategory`] for this error.
    #[must_use]
    pub const fn category(&self) -> ErrorCategory {
        match self {
            Self::Unauthorized { .. } | Self::Forbidden { .. } => ErrorCategory::Denied,
            Self::InvalidBindAddress { .. }
            | Self::PayloadTooLarge { .. }
            | Self::InvalidRequest { .. } => ErrorCategory::Invalid,
            Self::NotFound { .. } | Self::Conflict { .. } | Self::NotImplemented => {
                ErrorCategory::Permanent
            }
            Self::ServiceUnavailable { .. } => ErrorCategory::Transient,
            Self::Internal => ErrorCategory::Permanent,
        }
    }

    /// Returns a stable machine-readable error code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::NotImplemented => "not_implemented",
            Self::InvalidBindAddress { .. } => "invalid_bind_address",
            Self::Unauthorized { .. } => "unauthorized",
            Self::Forbidden { .. } => "forbidden",
            Self::PayloadTooLarge { .. } => "payload_too_large",
            Self::InvalidRequest { .. } => "invalid_request",
            Self::NotFound { .. } => "not_found",
            Self::Conflict { .. } => "conflict",
            Self::ServiceUnavailable { .. } => "service_unavailable",
            Self::Internal => "internal_error",
        }
    }

    /// Converts this error into a redacted, client-safe [`RedactedErrorResponse`].
    #[must_use]
    pub fn into_redacted_response(&self) -> RedactedErrorResponse {
        let message = match self {
            Self::Internal => "internal control room error".to_string(),
            Self::InvalidRequest { message }
            | Self::Conflict { message }
            | Self::ServiceUnavailable { message } => redact_message(message),
            Self::InvalidBindAddress { reason } => redact_message(reason),
            other => other.to_string(),
        };

        RedactedErrorResponse {
            schema_version: CONTRACT_SCHEMA_VERSION,
            status_code: self.status_code(),
            category: self.category(),
            code: self.code().to_string(),
            message,
        }
    }
}

impl From<DomainError> for ApiError {
    fn from(err: DomainError) -> Self {
        match err {
            DomainError::Invalid { message } => Self::InvalidRequest {
                message: redact_message(&message),
            },
            DomainError::Denied { .. } => Self::Forbidden {
                reason: "operation denied by policy",
            },
            DomainError::Transient { message } => Self::ServiceUnavailable {
                message: redact_message(&message),
            },
            DomainError::Timeout { .. }
            | DomainError::Permanent { .. }
            | DomainError::Cancelled { .. }
            | DomainError::UnknownOutcome { .. } => Self::Internal,
        }
    }
}

fn redact_message(raw: &str) -> String {
    let redacted = redact_secrets(raw);
    if contains_host_path_hint(&redacted) {
        "request rejected due to policy or validation failure".to_string()
    } else {
        redacted
    }
}

fn contains_host_path_hint(text: &str) -> bool {
    text.contains("/home/")
        || text.contains("/root/")
        || text.contains("/etc/")
        || text.contains(".ssh")
        || text.contains("qmp")
}
