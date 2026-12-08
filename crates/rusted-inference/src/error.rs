//! Typed error definitions for `rusted-inference`.

use rusted_types::{DomainError, ErrorCategory};
use std::path::PathBuf;
use thiserror::Error;

/// Errors produced by the local Gemma 4 / `mistral.rs` inference subsystem.
#[derive(Debug, Error)]
pub enum InferenceError {
    /// Inference configuration failed validation.
    #[error("invalid inference configuration: {message}")]
    InvalidConfig {
        /// Validation failure detail.
        message: String,
    },

    /// Inference request or image payload failed validation.
    #[error("invalid inference request: {message}")]
    InvalidRequest {
        /// Request validation failure detail.
        message: String,
    },

    /// Required local model or vision projector file does not exist.
    #[error("inference asset not found at '{path}'")]
    AssetNotFound {
        /// Missing file path.
        path: PathBuf,
    },

    /// Requested backend (e.g. CUDA) is not enabled in this build.
    #[error("inference backend unavailable: {message}")]
    BackendUnavailable {
        /// Backend availability detail.
        message: String,
    },

    /// Failed to load the GGUF model or BF16 vision projector.
    #[error("model load failed: {message}")]
    ModelLoadFailed {
        /// Load failure detail.
        message: String,
    },

    /// Inference was requested before the model/projector pair was loaded.
    #[error("model and projector are not loaded")]
    ModelNotLoaded,

    /// Runtime inference execution failed.
    #[error("inference execution failed: {message}")]
    InferenceFailed {
        /// Execution failure detail.
        message: String,
    },

    /// Model output could not be parsed into a valid typed contract.
    #[error("malformed model output: {message}")]
    MalformedModelOutput {
        /// Parse/validation failure detail.
        message: String,
    },

    /// Inference exceeded its configured deadline.
    #[error("inference timed out: {message}")]
    Timeout {
        /// Timeout detail.
        message: String,
    },

    /// Inference was cancelled before completion.
    #[error("inference cancelled: {message}")]
    Cancelled {
        /// Cancellation detail.
        message: String,
    },
}

impl InferenceError {
    /// Maps this error to the deterministic [`ErrorCategory`].
    #[must_use]
    pub const fn category(&self) -> ErrorCategory {
        match self {
            Self::InvalidConfig { .. }
            | Self::InvalidRequest { .. }
            | Self::MalformedModelOutput { .. } => ErrorCategory::Invalid,
            Self::AssetNotFound { .. }
            | Self::BackendUnavailable { .. }
            | Self::ModelLoadFailed { .. }
            | Self::ModelNotLoaded => ErrorCategory::Permanent,
            Self::InferenceFailed { .. } => ErrorCategory::Transient,
            Self::Timeout { .. } => ErrorCategory::Timeout,
            Self::Cancelled { .. } => ErrorCategory::Cancelled,
        }
    }
}

impl From<InferenceError> for DomainError {
    fn from(err: InferenceError) -> Self {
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

impl From<DomainError> for InferenceError {
    fn from(err: DomainError) -> Self {
        match err {
            DomainError::Invalid { message } => Self::InvalidRequest { message },
            DomainError::Timeout { message } => Self::Timeout { message },
            DomainError::Cancelled { message } => Self::Cancelled { message },
            DomainError::Denied { message } => Self::BackendUnavailable { message },
            DomainError::Transient { message } => Self::InferenceFailed { message },
            DomainError::Permanent { message } | DomainError::UnknownOutcome { message } => {
                Self::ModelLoadFailed { message }
            }
        }
    }
}
