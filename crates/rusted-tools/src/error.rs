//! Structured error types and deterministic category mapping for `rusted-tools`.

use rusted_types::{DomainError, ErrorCategory};
use rusted_vm::VmError;
use std::time::Duration;
use thiserror::Error;

/// Errors produced by the typed guest tool runtime.
#[derive(Debug, Error)]
pub enum ToolError {
    /// Legacy M0 scaffolding placeholder error.
    #[error("rusted-tools operation is not implemented")]
    NotImplemented,

    /// Tool arguments failed JSON schema deserialization or unknown-field rejection.
    #[error("invalid schema for tool '{tool_name}': {reason}")]
    InvalidSchema {
        /// Canonical tool name.
        tool_name: String,
        /// Schema deserialization or unknown-field error detail.
        reason: String,
    },

    /// Validated tool arguments violated bounds, path-safety, or executable rules.
    #[error("validation failed for '{field}': {reason}")]
    Validation {
        /// Field or parameter name that failed validation.
        field: String,
        /// Validation failure detail.
        reason: String,
    },

    /// Authorized call metadata conflicted with the tool adapter contract.
    #[error("policy mismatch: expected '{expected}', got '{actual}'")]
    PolicyMismatch {
        /// Expected tool or capability value.
        expected: String,
        /// Observed tool or capability value.
        actual: String,
    },

    /// Operation was denied by runtime policy state (e.g. guest network egress disabled).
    #[error("denied by runtime policy: {reason}")]
    PolicyDenied {
        /// Denial reason.
        reason: String,
    },

    /// Tool output exceeded the configured maximum byte bound.
    #[error(
        "tool '{tool_name}' output size {actual_bytes} bytes exceeded limit of {max_bytes} bytes"
    )]
    OutputTooLarge {
        /// Tool name.
        tool_name: String,
        /// Actual byte count returned by the backend.
        actual_bytes: usize,
        /// Maximum permitted byte count.
        max_bytes: usize,
    },

    /// Tool execution exceeded its configured deadline.
    #[error("tool '{tool_name}' timed out after {timeout:?}")]
    Timeout {
        /// Tool name.
        tool_name: String,
        /// Deadline duration.
        timeout: Duration,
    },

    /// Tool execution was cancelled prior to completion.
    #[error("tool '{tool_name}' was cancelled")]
    Cancelled {
        /// Tool name.
        tool_name: String,
    },

    /// Underlying VM/guest backend error.
    #[error("guest backend failure: {0}")]
    Backend(#[from] VmError),

    /// Post-action observation failed after a consequential non-idempotent action.
    #[error("post-action observation failed after '{tool_name}': {reason}")]
    ObservationFailed {
        /// Tool name whose side effect may have occurred.
        tool_name: String,
        /// Observation failure detail.
        reason: String,
    },
}

impl ToolError {
    /// Maps this tool error deterministically to [`ErrorCategory`].
    #[must_use]
    pub const fn category(&self) -> ErrorCategory {
        match self {
            Self::InvalidSchema { .. } | Self::Validation { .. } | Self::OutputTooLarge { .. } => {
                ErrorCategory::Invalid
            }
            Self::PolicyMismatch { .. } | Self::PolicyDenied { .. } => ErrorCategory::Denied,
            Self::Timeout { .. } => ErrorCategory::Timeout,
            Self::Cancelled { .. } => ErrorCategory::Cancelled,
            Self::ObservationFailed { .. } => ErrorCategory::UnknownOutcome,
            Self::NotImplemented => ErrorCategory::Permanent,
            Self::Backend(vm_err) => vm_err.category(),
        }
    }
}

impl From<ToolError> for DomainError {
    fn from(err: ToolError) -> Self {
        let message = err.to_string();
        match err.category() {
            ErrorCategory::Denied => Self::Denied { message },
            ErrorCategory::Invalid => Self::Invalid { message },
            ErrorCategory::Timeout => Self::Timeout { message },
            ErrorCategory::Transient => Self::Transient { message },
            ErrorCategory::Permanent => Self::Permanent { message },
            ErrorCategory::Cancelled => Self::Cancelled { message },
            ErrorCategory::UnknownOutcome => Self::UnknownOutcome { message },
        }
    }
}
