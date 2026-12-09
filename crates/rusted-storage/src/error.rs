//! Storage error definitions mapped to RUSTED AI [`ErrorCategory`].

use rusted_types::{DomainError, ErrorCategory};
use thiserror::Error;

/// Errors produced by the `rusted-storage` persistence subsystem.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum StorageError {
    /// Requested entity does not exist.
    #[error("{entity} not found: {id}")]
    NotFound {
        /// Logical entity kind (e.g., `task`, `approval`, `artifact`).
        entity: &'static str,
        /// Identifier that could not be located.
        id: String,
    },

    /// Operation violated uniqueness, sequence ordering, or state preconditions.
    #[error("storage conflict: {message}")]
    Conflict {
        /// Human-readable conflict description.
        message: String,
    },

    /// Child record referenced a missing parent record.
    #[error("foreign key violation: missing {parent} '{id}'")]
    ForeignKeyViolation {
        /// Parent entity kind.
        parent: &'static str,
        /// Missing parent identifier.
        id: String,
    },

    /// Input failed validation, secret hygiene, or lifecycle transition rules.
    #[error("invalid storage data: {message}")]
    InvalidData {
        /// Human-readable validation failure detail.
        message: String,
    },

    /// Serialization or deserialization of persisted contract data failed.
    #[error("storage serialization error: {message}")]
    Serialization {
        /// Human-readable serialization failure detail.
        message: String,
    },

    /// Underlying persistence backend reported an operational failure.
    #[error("storage backend error: {message}")]
    Backend {
        /// Human-readable backend failure detail.
        message: String,
    },

    /// Requested backend or feature is not enabled in this build.
    #[error("storage feature not implemented: {feature}")]
    NotImplemented {
        /// Feature name or boundary description.
        feature: &'static str,
    },
}

impl StorageError {
    /// Returns the deterministic [`ErrorCategory`] for this storage error.
    #[must_use]
    pub const fn category(&self) -> ErrorCategory {
        match self {
            Self::NotFound { .. }
            | Self::Conflict { .. }
            | Self::ForeignKeyViolation { .. }
            | Self::InvalidData { .. } => ErrorCategory::Invalid,
            Self::Serialization { .. } | Self::NotImplemented { .. } => ErrorCategory::Permanent,
            Self::Backend { .. } => ErrorCategory::Transient,
        }
    }
}

impl From<DomainError> for StorageError {
    fn from(err: DomainError) -> Self {
        Self::InvalidData {
            message: err.to_string(),
        }
    }
}
