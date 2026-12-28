//! Structured error types for the `rusted-vm` subsystem.

use rusted_types::{DomainError, ErrorCategory};
use std::fmt;
use std::time::Duration;
use thiserror::Error;

/// Lifecycle state of a supervised QEMU/KVM virtual machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VmLifecycleState {
    /// VM process is not running.
    Stopped,
    /// VM process has been spawned and QMP handshake is in progress.
    Starting,
    /// VM process is running and QMP is connected.
    Running,
    /// Graceful or forced shutdown is in progress.
    Stopping,
    /// VM exited unexpectedly or failed during lifecycle transition.
    Failed,
}

impl fmt::Display for VmLifecycleState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::Stopped => "stopped",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Stopping => "stopping",
            Self::Failed => "failed",
        };
        f.write_str(label)
    }
}

/// Structured errors produced by the VM supervisor and QMP client.
#[derive(Debug, Error)]
pub enum VmError {
    /// Legacy M0 scaffolding placeholder error.
    #[error("rusted-vm operation is not implemented")]
    NotImplemented,

    /// Project work needs a compatible, independently verifiable timed lease.
    #[error("host firewall could not confirm timed guest access")]
    ProjectEgressUnavailable,

    /// VM configuration failed validation.
    #[error("invalid VM configuration: {message}")]
    InvalidConfig {
        /// Human-readable validation failure detail.
        message: String,
    },

    /// Configuration or operation violated an isolation policy invariant.
    #[error("VM isolation policy violation: {message}")]
    PolicyViolation {
        /// Human-readable policy violation detail.
        message: String,
    },

    /// VM failed to become ready over QMP within the configured startup timeout.
    #[error("VM startup timed out after {timeout:?}: {detail}")]
    StartupTimeout {
        /// Configured startup timeout.
        timeout: Duration,
        /// Additional context about the last observed state.
        detail: String,
    },

    /// VM did not exit within the configured graceful shutdown timeout.
    #[error("VM shutdown timed out after {timeout:?}: {detail}")]
    ShutdownTimeout {
        /// Configured shutdown timeout.
        timeout: Duration,
        /// Additional context about the shutdown stage.
        detail: String,
    },

    /// A QMP command exceeded its configured deadline.
    #[error("QMP command '{command}' timed out after {timeout:?}")]
    QmpTimeout {
        /// QMP command name.
        command: String,
        /// Configured command timeout.
        timeout: Duration,
    },

    /// The QMP Unix-domain socket disconnected unexpectedly.
    #[error("QMP connection closed: {detail}")]
    QmpDisconnected {
        /// Disconnect context.
        detail: String,
    },

    /// The QMP peer sent malformed, oversized, or protocol-invalid data.
    #[error("QMP protocol error: {detail}")]
    QmpProtocol {
        /// Protocol failure detail.
        detail: String,
    },

    /// QEMU returned a structured QMP error response for a command.
    #[error("QMP command '{command}' failed ({class}): {desc}")]
    QmpCommandFailed {
        /// QMP command name.
        command: String,
        /// QMP error class.
        class: String,
        /// QMP error description.
        desc: String,
    },

    /// Spawning the QEMU child process failed.
    #[error("failed to spawn QEMU process: {detail}")]
    ProcessSpawnFailed {
        /// Spawn failure detail.
        detail: String,
    },

    /// The supervised QEMU child process exited unexpectedly.
    #[error("VM process exited unexpectedly (code={exit_code:?}, signal={signal:?}): {detail}")]
    ProcessExitedUnexpectedly {
        /// Process exit code if available.
        exit_code: Option<i32>,
        /// Terminating signal if available on Unix.
        signal: Option<i32>,
        /// Additional context.
        detail: String,
    },

    /// A lifecycle operation was requested in an incompatible VM state.
    #[error("cannot perform '{action}' while VM is in state '{from}'")]
    InvalidStateTransition {
        /// Current lifecycle state.
        from: VmLifecycleState,
        /// Requested lifecycle action.
        action: &'static str,
    },

    /// Underlying I/O error during VM supervision or runtime directory management.
    #[error("VM I/O failure during {operation}: {source}")]
    Io {
        /// Operation description.
        operation: &'static str,
        /// Underlying OS I/O error.
        #[source]
        source: std::io::Error,
    },

    /// Operation was cancelled before completion.
    #[error("VM operation '{operation}' was cancelled")]
    Cancelled {
        /// Cancelled operation name.
        operation: &'static str,
    },

    /// Authenticated guest management channel failure.
    #[error("guest management channel error: {detail}")]
    GuestChannel {
        /// Failure detail.
        detail: String,
    },

    /// Authenticated guest management operation timed out.
    #[error("guest management operation '{operation}' timed out after {timeout:?}")]
    GuestTimeout {
        /// Timed-out operation name.
        operation: &'static str,
        /// Configured deadline duration.
        timeout: Duration,
    },
}

impl VmError {
    /// Maps this VM error to the workspace [`ErrorCategory`].
    #[must_use]
    pub const fn category(&self) -> ErrorCategory {
        match self {
            Self::InvalidConfig { .. } | Self::InvalidStateTransition { .. } => {
                ErrorCategory::Invalid
            }
            Self::PolicyViolation { .. } | Self::ProjectEgressUnavailable => ErrorCategory::Denied,
            Self::StartupTimeout { .. }
            | Self::ShutdownTimeout { .. }
            | Self::QmpTimeout { .. }
            | Self::GuestTimeout { .. } => ErrorCategory::Timeout,
            Self::QmpDisconnected { .. } | Self::ProcessExitedUnexpectedly { .. } => {
                ErrorCategory::Transient
            }
            Self::NotImplemented
            | Self::QmpProtocol { .. }
            | Self::QmpCommandFailed { .. }
            | Self::ProcessSpawnFailed { .. }
            | Self::GuestChannel { .. }
            | Self::Io { .. } => ErrorCategory::Permanent,
            Self::Cancelled { .. } => ErrorCategory::Cancelled,
        }
    }
}

impl From<VmError> for DomainError {
    fn from(err: VmError) -> Self {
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
