//! Domain errors for the `rusted-workspace` broker.

use rusted_types::DomainError;
use std::path::PathBuf;
use thiserror::Error;

/// Errors produced by the workspace broker subsystem.
#[derive(Debug, Error)]
pub enum WorkspaceError {
    /// Host workspace grant validation failed (e.g., root `/`, `$HOME`, `~/.ssh`, or non-directory).
    #[error("invalid workspace grant for '{}': {reason}", path.display())]
    InvalidGrant {
        /// Path that failed grant validation.
        path: PathBuf,
        /// Specific reason the grant was rejected.
        reason: String,
    },

    /// Identifier or configuration value failed validation.
    #[error("invalid workspace configuration: {reason}")]
    InvalidConfig {
        /// Validation failure reason.
        reason: String,
    },

    /// Relative path failed normalization or confinement checks.
    #[error("rejected workspace relative path '{path}': {reason}")]
    InvalidRelativePath {
        /// Offending path string.
        path: String,
        /// Specific validation failure reason.
        reason: String,
    },

    /// A symlink or path-traversal escape outside the granted root was detected.
    #[error("symlink or path escape rejected at '{}': {reason}", path.display())]
    SymlinkEscape {
        /// Path where the symlink or escape was detected.
        path: PathBuf,
        /// Specific reason for rejection.
        reason: String,
    },

    /// A non-regular file (FIFO, socket, device, etc.) was encountered.
    #[error("non-regular file rejected at '{}'", path.display())]
    NonRegularFile {
        /// Path of the non-regular file.
        path: PathBuf,
    },

    /// A hard-linked file (`nlink > 1`) was rejected to prevent aliasing outside the workspace.
    #[error("hard-linked file (nlink={nlink}) rejected at '{}'", path.display())]
    HardLinkRejected {
        /// Path of the hard-linked file.
        path: PathBuf,
        /// Hard-link count observed on the file.
        nlink: u64,
    },

    /// A workspace manifest failed internal integrity verification.
    #[error("workspace manifest integrity check failed: {reason}")]
    ManifestIntegrity {
        /// Specific integrity failure reason.
        reason: String,
    },

    /// A file extension is blocked by [`crate::StagingLimits`].
    #[error("blocked file extension '.{extension}' at '{path}'")]
    BlockedExtension {
        /// Relative path of the blocked file.
        path: String,
        /// Blocked lowercase extension.
        extension: String,
    },

    /// Staging or copy-back exceeded configured file-count or byte-size limits.
    #[error("staging limit exceeded ({limit}): {detail}")]
    LimitExceeded {
        /// Name of the exceeded limit.
        limit: &'static str,
        /// Quantitative detail of the limit violation.
        detail: String,
    },

    /// Copy-back was attempted under a read-only workspace grant.
    #[error("copy-back denied: workspace grant '{grant_id}' is read-only")]
    ReadOnlyGrant {
        /// Grant identifier.
        grant_id: String,
    },

    /// Copy-back was attempted without a valid human-approved [`rusted_policy::AuthorizedToolCall`].
    #[error("copy-back denied: {reason}")]
    UnapprovedCopyBack {
        /// Reason authorization was rejected.
        reason: String,
    },

    /// Live host workspace diverged from the base manifest recorded at staging time (TOCTOU drift).
    #[error("TOCTOU drift detected: live host manifest {actual} differs from base {expected}")]
    ToctouDrift {
        /// Base manifest hash captured during staging.
        expected: String,
        /// Current live host manifest hash.
        actual: String,
    },

    /// Returned directory contents did not match the approved copy-back plan.
    #[error("returned manifest mismatch: plan expected {expected}, found {actual}")]
    ReturnedManifestMismatch {
        /// Manifest hash recorded in the copy-back plan.
        expected: String,
        /// Manifest hash computed from the returned directory.
        actual: String,
    },

    /// Underlying filesystem I/O failure.
    #[error("workspace I/O error during {operation} on '{}': {source}", path.display())]
    Io {
        /// Short description of the I/O operation.
        operation: &'static str,
        /// Path involved in the I/O operation.
        path: PathBuf,
        /// Underlying OS error.
        #[source]
        source: std::io::Error,
    },
}

impl From<WorkspaceError> for DomainError {
    fn from(value: WorkspaceError) -> Self {
        match value {
            WorkspaceError::InvalidGrant { .. }
            | WorkspaceError::SymlinkEscape { .. }
            | WorkspaceError::HardLinkRejected { .. }
            | WorkspaceError::ReadOnlyGrant { .. }
            | WorkspaceError::UnapprovedCopyBack { .. }
            | WorkspaceError::ToctouDrift { .. } => Self::permission_denied(value.to_string()),
            WorkspaceError::InvalidConfig { .. }
            | WorkspaceError::InvalidRelativePath { .. }
            | WorkspaceError::NonRegularFile { .. }
            | WorkspaceError::BlockedExtension { .. }
            | WorkspaceError::LimitExceeded { .. }
            | WorkspaceError::ManifestIntegrity { .. }
            | WorkspaceError::ReturnedManifestMismatch { .. } => {
                Self::validation(value.to_string())
            }
            WorkspaceError::Io { .. } => Self::Permanent {
                message: value.to_string(),
            },
        }
    }
}
