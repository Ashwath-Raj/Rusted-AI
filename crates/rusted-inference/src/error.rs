//! Typed error definitions for `rusted-inference`.

use rusted_types::{DomainError, ErrorCategory};
use std::path::PathBuf;
use thiserror::Error;

/// Reasons the local broker refused to load an asset. Only operator-safe
/// numbers and fixed messages may be recorded in the project history.
#[derive(Debug, Error)]
pub enum ModelBlock {
    /// Headroom was unavailable or fell below the floor during verification.
    #[error(
        "The local model needs at least {required} MiB of available RAM. Close other workloads and try again."
    )]
    Ram {
        /// Minimum free system memory in MiB.
        required: u64,
    },
    /// GPU availability cannot be confirmed.
    #[error(
        "CUDA needs at least {required} MiB of verified free GPU memory. Close other GPU workloads or start in CPU mode."
    )]
    Gpu {
        /// Minimum free device memory in MiB.
        required: u64,
    },
    /// A different model still owns the process lease.
    #[error("Another local model is still in use. Wait for it to finish before loading a new one.")]
    Resident,
    /// A different Control Room or benchmark owns this account's GPU slot.
    #[error(
        "Another RUSTED AI process is using the GPU. Close it before loading a model, or use CPU mode."
    )]
    GpuBusy,
    /// The private reservation directory cannot be trusted.
    #[error(
        "Cannot reserve the GPU safely. Check your Linux runtime directory permissions or use CPU mode."
    )]
    GpuLock,
    /// Ambiguous device mapping.
    #[error("Select a single CUDA device before loading the local model.")]
    Selection,
    /// The pinned manifest rejected an asset.
    #[error(
        "Model asset SHA-256 mismatch. Check the weights, projector and metadata against the pinned manifest."
    )]
    Digest,
    /// An invalid file cannot be used, even when it exists.
    #[error(
        "A model file is unreadable, empty, too large or changed during verification. Check the local files and permissions."
    )]
    File,
}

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

    /// A preflight gate failed before any model was loaded.
    #[error("local model blocked: {0}")]
    LoadBlocked(#[from] ModelBlock),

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
    /// Recovery guidance for persisted project events. Never copy an asset
    /// path, user input or free-form SDK diagnostic into a project.
    #[must_use]
    pub fn operator_message(&self) -> String {
        match self {
            Self::LoadBlocked(reason) => return reason.to_string(),
            Self::AssetNotFound { .. } => "Gemma files are missing. Check the configured model, projector and metadata directory.",
            Self::BackendUnavailable { .. } => "The configured model backend is unavailable. Check the build features or start in CPU mode.",
            Self::ModelLoadFailed { message } if message.contains("CUDA_ERROR_UNSUPPORTED_PTX_VERSION") =>
                "The graphics driver cannot load this CUDA build. Start in CPU mode or use a compatible build, then run --check-model.",
            Self::ModelLoadFailed { .. } | Self::ModelNotLoaded =>
                "Gemma could not load. Stop the app and run --check-model with the same configuration for local diagnostics.",
            Self::Timeout { .. } => "The local model exceeded this request’s time limit.",
            Self::Cancelled { .. } => "Local request cancelled. The project is unchanged.",
            _ => "Local inference failed. Check the model configuration and context size.",
        }.to_owned()
    }

    /// Maps this error to the deterministic [`ErrorCategory`].
    #[must_use]
    pub const fn category(&self) -> ErrorCategory {
        match self {
            Self::InvalidConfig { .. }
            | Self::InvalidRequest { .. }
            | Self::MalformedModelOutput { .. } => ErrorCategory::Invalid,
            Self::AssetNotFound { .. }
            | Self::LoadBlocked(_)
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
