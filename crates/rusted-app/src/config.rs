//! Explicit, validated application configuration for RUSTED AI.

use rusted_types::{
    CONTRACT_SCHEMA_VERSION, DEFAULT_GEMMA4_GGUF_FILENAME, DEFAULT_GEMMA4_MMPROJ_FILENAME,
    DEFAULT_MAX_DECODED_IMAGE_BYTES, DEFAULT_MAX_IMAGE_DIMENSION, DEFAULT_STREAM_CHANNEL_CAPACITY,
    DomainError, InferenceBackendKind, MAX_INFERENCE_TIMEOUT_SECS, MAX_PLAN_STEPS, SamplingProfile,
};
use rusted_workspace::{GrantId, WorkspaceAccessMode};
use serde::{Deserialize, Serialize};
use std::fs;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use tracing_subscriber::EnvFilter;

/// Top-level immutable runtime configuration loaded once at startup.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppConfig {
    /// Configuration contract schema version.
    pub schema_version: u32,
    /// Inference runtime and Gemma 4 model paths.
    pub inference: InferenceConfig,
    /// Optional, CPU-only speech conversion, disabled without local assets.
    pub speech: SpeechConfig,
    /// QEMU/KVM guest and QMP Unix socket settings.
    pub vm: VmConfig,
    /// Loopback-only Control Room server settings.
    pub control_room: ControlRoomConfig,
    /// Host workspace broker settings.
    pub workspace: WorkspaceConfig,
    /// Local SQLite and artifact storage settings.
    pub storage: StorageConfig,
    /// Bounded execution and resource limits.
    pub limits: ResourceLimitsConfig,
    /// Structured tracing configuration.
    pub logging: LoggingConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            schema_version: CONTRACT_SCHEMA_VERSION,
            inference: InferenceConfig::default(),
            speech: SpeechConfig::default(),
            vm: VmConfig::default(),
            control_room: ControlRoomConfig::default(),
            workspace: WorkspaceConfig::default(),
            storage: StorageConfig::default(),
            limits: ResourceLimitsConfig::default(),
            logging: LoggingConfig::default(),
        }
    }
}

/// Local candidate speech assets. No runtime download or remote fallback.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SpeechConfig {
    /// Absolute directory matching packaging/speech.sha256. Omit to disable.
    pub directory: Option<PathBuf>,
    /// Select the larger Whisper Small candidate instead of Base.
    pub small: bool,
}

/// Inference asset configuration for the Gemma 4 model and projector.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InferenceConfig {
    /// Local path to the Gemma 4 Q4_K_M GGUF model file.
    pub model_path: PathBuf,
    /// Local path to the matching BF16 vision projector file.
    pub mmproj_path: PathBuf,
    /// Local directory containing `config.json` and `tokenizer.json` for offline loading.
    pub tokenizer_dir: PathBuf,
    /// Execution backend (`cpu` by default; `cuda` requires `cuda` build feature).
    pub backend: InferenceBackendKind,
    /// Release a loaded model after this many idle seconds. Zero leaves it cached.
    pub idle_unload_secs: u64,
    /// Maximum model context window in tokens.
    pub context_length: u32,
    /// Maximum compressed image attachment size in bytes.
    pub max_image_bytes: usize,
    /// Maximum decoded image width or height in pixels.
    pub max_image_dimension: u32,
    /// Maximum decoded image pixel buffer size in bytes.
    pub max_decoded_image_bytes: u64,
    /// Bounded streaming output channel capacity.
    pub stream_channel_capacity: usize,
    /// Optional explicit CUDA layer offload count (`None` uses automatic mapping).
    pub gpu_layers: Option<usize>,
    /// Versioned sampling profile for inference requests.
    pub sampling: SamplingProfile,
}

impl Default for InferenceConfig {
    fn default() -> Self {
        Self {
            model_path: PathBuf::from("models/gemma4-e2b").join(DEFAULT_GEMMA4_GGUF_FILENAME),
            mmproj_path: PathBuf::from("models/gemma4-e2b").join(DEFAULT_GEMMA4_MMPROJ_FILENAME),
            tokenizer_dir: PathBuf::from("models/gemma4-e2b/metadata"),
            backend: InferenceBackendKind::Cpu,
            idle_unload_secs: 0,
            context_length: 8192,
            max_image_bytes: 16 * 1024 * 1024,
            max_image_dimension: DEFAULT_MAX_IMAGE_DIMENSION,
            max_decoded_image_bytes: DEFAULT_MAX_DECODED_IMAGE_BYTES,
            stream_channel_capacity: DEFAULT_STREAM_CHANNEL_CAPACITY,
            gpu_layers: None,
            sampling: SamplingProfile::default(),
        }
    }
}

/// QEMU/KVM guest VM configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VmConfig {
    /// Logical identifier for the supervised guest VM instance.
    pub vm_id: String,
    /// Path or binary name for the QEMU system emulator.
    pub qemu_binary: PathBuf,
    /// Path to the Ubuntu Desktop guest disk image or overlay.
    pub guest_image_path: PathBuf,
    /// Path to the disposable QCOW2 overlay disk image for task execution.
    pub overlay_image_path: PathBuf,
    /// Per-VM runtime directory for sockets and transient state.
    pub runtime_dir: PathBuf,
    /// Path to the local Unix-domain QMP socket (never TCP).
    pub qmp_socket_path: PathBuf,
    /// When true, QEMU runs in ephemeral snapshot mode.
    pub snapshot_mode: bool,
    /// Outbound guest network access is disabled by default (FR-015).
    pub network_egress_enabled: bool,
    /// Require per-call operator approval for guest filesystem writes.
    pub require_guest_write_approval: bool,
    /// Guest RAM allocation in MiB.
    pub memory_mb: u32,
    /// Guest virtual CPU count.
    pub vcpus: u16,
    /// Deadline in seconds for guest startup, QMP connection, and authenticated SSH readiness.
    pub startup_timeout_secs: u64,
    /// Timeout in seconds for graceful VM shutdown.
    pub shutdown_timeout_secs: u64,
}

impl Default for VmConfig {
    fn default() -> Self {
        Self {
            vm_id: "rusted-guest-0".to_string(),
            qemu_binary: PathBuf::from("qemu-system-x86_64"),
            guest_image_path: PathBuf::from("vm/ubuntu-desktop-guest.qcow2"),
            overlay_image_path: PathBuf::from("state/vm-runtime/guest-overlay.qcow2"),
            runtime_dir: PathBuf::from("state/vm-runtime"),
            qmp_socket_path: PathBuf::from("state/qmp.sock"),
            snapshot_mode: true,
            network_egress_enabled: false,
            require_guest_write_approval: false,
            memory_mb: 8192,
            vcpus: 4,
            // The desktop guest may take slightly over two minutes to reach its SSH
            // service while systemd waits for network-online.target on its isolated TAP.
            // Keep enough margin for the authenticated agent readiness probe to finish.
            startup_timeout_secs: 180,
            shutdown_timeout_secs: 15,
        }
    }
}

/// Control Room HTTP/UI binding configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ControlRoomConfig {
    /// Bind address; must be loopback (`127.0.0.1` or `::1`) per ADR-0005 and NFR-005.
    pub bind_addr: IpAddr,
    /// Local TCP port for the Control Room server.
    pub port: u16,
    /// Open Projects first in the native window. The Console remains at the root URL.
    pub start_in_projects: bool,
    /// Maximum accepted HTTP request body size in bytes.
    pub max_body_bytes: usize,
    /// Capacity of the broadcast channel for [`rusted_api::ControlRoomEvent`]s.
    pub event_channel_capacity: usize,
    /// Maximum retained bytes in the rolling VM screenshot ring buffer (default 512 MiB safety ceiling).
    pub max_screenshot_buffer_bytes: usize,
    /// Primary cap on maximum number of entries in the rolling VM screenshot ring buffer (default 100).
    pub max_screenshot_buffer_entries: usize,
    /// Automatic QMP screenshot capture interval in seconds while the VM is running (default 5s).
    #[serde(default = "default_screenshot_interval_secs")]
    pub screenshot_interval_secs: u64,
}

const fn default_screenshot_interval_secs() -> u64 {
    5
}

impl Default for ControlRoomConfig {
    fn default() -> Self {
        Self {
            bind_addr: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: 8484,
            start_in_projects: false,
            // A bounded project archive or WAV plus multipart headers.
            max_body_bytes: 5 * 512 * 1024,
            event_channel_capacity: 128,
            max_screenshot_buffer_bytes: 512 * 1024 * 1024,
            max_screenshot_buffer_entries: 100,
            screenshot_interval_secs: default_screenshot_interval_secs(),
        }
    }
}

/// Declarative host workspace grant entry in [`WorkspaceConfig`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceGrantConfig {
    /// Stable grant identifier referenced by Control Room task requests.
    pub grant_id: String,
    /// Host directory path to validate and canonicalize before staging.
    pub host_path: PathBuf,
    /// Access mode (`read_only` by default; `read_write_staged` allows approved copy-back).
    #[serde(default = "default_workspace_access_mode")]
    pub mode: WorkspaceAccessMode,
    /// Optional include glob patterns.
    #[serde(default)]
    pub include_globs: Vec<String>,
    /// Optional exclude glob patterns.
    #[serde(default)]
    pub exclude_globs: Vec<String>,
}

const fn default_workspace_access_mode() -> WorkspaceAccessMode {
    WorkspaceAccessMode::ReadOnly
}

/// Host workspace broker configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorkspaceConfig {
    /// Directory used for task-scoped staged snapshots.
    pub staging_dir: PathBuf,
    /// Directory used for pre-overwrite backups during approved copy-back.
    pub backup_dir: PathBuf,
    /// Maximum allowed snapshot size in bytes.
    pub max_snapshot_bytes: u64,
    /// Explicitly granted host workspace root paths (empty by default).
    pub granted_paths: Vec<PathBuf>,
    /// Named workspace grant definitions (empty by default).
    pub grants: Vec<WorkspaceGrantConfig>,
}

impl Default for WorkspaceConfig {
    fn default() -> Self {
        Self {
            staging_dir: PathBuf::from("state/workspace-staging"),
            backup_dir: PathBuf::from("state/workspace-backups"),
            max_snapshot_bytes: 256 * 1024 * 1024,
            granted_paths: Vec::new(),
            grants: Vec::new(),
        }
    }
}

/// Local SQLite and artifact storage configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StorageConfig {
    /// Path to the local SQLite database file.
    pub database_path: PathBuf,
    /// Directory for large observation artifacts such as screenshots.
    pub artifact_dir: PathBuf,
    /// Maximum SQLite connection pool size.
    pub max_connections: u32,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            database_path: PathBuf::from("data/rusted-ai.sqlite3"),
            artifact_dir: PathBuf::from("artifacts"),
            max_connections: 4,
        }
    }
}

/// Bounded execution and resource limits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ResourceLimitsConfig {
    /// Maximum number of concurrent tasks.
    pub max_concurrent_tasks: usize,
    /// Default deadline in seconds for tool invocations (NFR-007).
    pub default_tool_timeout_secs: u64,
    /// Overall task deadline in seconds.
    pub task_deadline_secs: u64,
    /// Maximum number of plan steps permitted per task.
    pub max_task_steps: usize,
    /// Maximum screenshot payload size in bytes.
    pub max_screenshot_bytes: usize,
}

impl Default for ResourceLimitsConfig {
    fn default() -> Self {
        Self {
            max_concurrent_tasks: 1,
            default_tool_timeout_secs: 60,
            task_deadline_secs: 0,
            max_task_steps: MAX_PLAN_STEPS,
            max_screenshot_bytes: 16 * 1024 * 1024,
        }
    }
}

/// Output format for structured `tracing` logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogFormat {
    /// Human-readable terminal output.
    Pretty,
    /// Machine-parseable JSON lines.
    Json,
}

/// Structured logging configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LoggingConfig {
    /// `tracing_subscriber::EnvFilter` directive string.
    pub filter: String,
    /// Log formatting mode.
    pub format: LogFormat,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            filter: "info".to_string(),
            format: LogFormat::Pretty,
        }
    }
}

impl AppConfig {
    /// Parses and validates configuration from a TOML string.
    pub fn from_toml_str(raw: &str) -> Result<Self, DomainError> {
        let config: Self = toml::from_str(raw).map_err(|err| DomainError::Invalid {
            message: format!("failed to parse TOML configuration: {err}"),
        })?;
        config.validate()?;
        Ok(config)
    }

    /// Loads, parses, and validates configuration from a TOML file on disk.
    pub fn load_from_file(path: &Path) -> Result<Self, DomainError> {
        let raw = fs::read_to_string(path).map_err(|err| DomainError::Invalid {
            message: format!("failed to read config file {}: {err}", path.display()),
        })?;
        Self::from_toml_str(&raw)
    }

    /// Loads configuration from `path` if provided, or validates and returns [`AppConfig::default`].
    pub fn load_or_default(path: Option<&Path>) -> Result<Self, DomainError> {
        match path {
            Some(file_path) => Self::load_from_file(file_path),
            None => {
                let defaults = Self::default();
                defaults.validate()?;
                Ok(defaults)
            }
        }
    }

    /// Validates all security, boundary, and resource invariants on the configuration.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.schema_version != CONTRACT_SCHEMA_VERSION {
            return Err(DomainError::Invalid {
                message: format!(
                    "unsupported config schema_version {} (expected {CONTRACT_SCHEMA_VERSION})",
                    self.schema_version
                ),
            });
        }

        if !self.control_room.bind_addr.is_loopback() {
            return Err(DomainError::Denied {
                message: format!(
                    "control_room.bind_addr '{}' must be a loopback address (127.0.0.1 or ::1)",
                    self.control_room.bind_addr
                ),
            });
        }

        if self.control_room.port == 0 {
            return Err(DomainError::Invalid {
                message: "control_room.port must be non-zero".to_string(),
            });
        }
        if self.control_room.max_body_bytes < 1024 {
            return Err(DomainError::Invalid {
                message: "control_room.max_body_bytes must be at least 1024 bytes".to_string(),
            });
        }
        if self.control_room.event_channel_capacity == 0 {
            return Err(DomainError::Invalid {
                message: "control_room.event_channel_capacity must be at least 1".to_string(),
            });
        }
        if self.control_room.max_screenshot_buffer_bytes < 1024 * 1024 {
            return Err(DomainError::Invalid {
                message: "control_room.max_screenshot_buffer_bytes must be at least 1 MiB"
                    .to_string(),
            });
        }
        if self.control_room.max_screenshot_buffer_entries == 0 {
            return Err(DomainError::Invalid {
                message: "control_room.max_screenshot_buffer_entries must be at least 1"
                    .to_string(),
            });
        }
        if !(1..=300).contains(&self.control_room.screenshot_interval_secs) {
            return Err(DomainError::Invalid {
                message: "control_room.screenshot_interval_secs must be between 1 and 300"
                    .to_string(),
            });
        }

        validate_non_empty_path(&self.inference.model_path, "inference.model_path")?;
        validate_non_empty_path(&self.inference.mmproj_path, "inference.mmproj_path")?;
        let model_parent = self
            .inference
            .model_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mmproj_parent = self
            .inference
            .mmproj_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        if model_parent != mmproj_parent {
            return Err(DomainError::Invalid {
                message: "inference.model_path and inference.mmproj_path must reside in the same directory".to_string(),
            });
        }
        validate_non_empty_path(&self.inference.tokenizer_dir, "inference.tokenizer_dir")?;
        if self.inference.backend == InferenceBackendKind::Cuda && !cfg!(feature = "cuda") {
            return Err(DomainError::Denied {
                message: "inference.backend = \"cuda\" requested, but binary was built without the `cuda` feature"
                    .to_string(),
            });
        }
        if self.inference.context_length == 0 {
            return Err(DomainError::Invalid {
                message: "inference.context_length must be greater than zero".to_string(),
            });
        }
        if self.inference.max_image_bytes < 1024 {
            return Err(DomainError::Invalid {
                message: "inference.max_image_bytes must be at least 1024 bytes".to_string(),
            });
        }
        if self.inference.max_image_dimension == 0 {
            return Err(DomainError::Invalid {
                message: "inference.max_image_dimension must be greater than zero".to_string(),
            });
        }
        if self.inference.max_decoded_image_bytes < 4096 {
            return Err(DomainError::Invalid {
                message: "inference.max_decoded_image_bytes must be at least 4096 bytes"
                    .to_string(),
            });
        }
        if self.inference.stream_channel_capacity == 0 {
            return Err(DomainError::Invalid {
                message: "inference.stream_channel_capacity must be at least 1".to_string(),
            });
        }
        if self.inference.gpu_layers.is_some_and(|n| n > 256) {
            return Err(DomainError::Invalid {
                message: "inference.gpu_layers must be <= 256".to_string(),
            });
        }
        self.inference.sampling.validate()?;

        if self.vm.vm_id.trim().is_empty() {
            return Err(DomainError::Invalid {
                message: "vm.vm_id must not be empty".to_string(),
            });
        }
        validate_non_empty_path(&self.vm.qemu_binary, "vm.qemu_binary")?;
        validate_non_empty_path(&self.vm.guest_image_path, "vm.guest_image_path")?;
        validate_non_empty_path(&self.vm.overlay_image_path, "vm.overlay_image_path")?;
        validate_non_empty_path(&self.vm.runtime_dir, "vm.runtime_dir")?;
        validate_non_empty_path(&self.vm.qmp_socket_path, "vm.qmp_socket_path")?;

        let qmp_lower = self
            .vm
            .qmp_socket_path
            .to_string_lossy()
            .to_ascii_lowercase();
        if ["tcp:", "http:", "https:", "ws:", "wss:"]
            .iter()
            .any(|prefix| qmp_lower.starts_with(prefix))
        {
            return Err(DomainError::Denied {
                message: "vm.qmp_socket_path must be a local Unix socket path, not a network URI"
                    .to_string(),
            });
        }

        if self.vm.memory_mb < 512 {
            return Err(DomainError::Invalid {
                message: "vm.memory_mb must be at least 512 MiB".to_string(),
            });
        }
        if self.vm.vcpus == 0 {
            return Err(DomainError::Invalid {
                message: "vm.vcpus must be at least 1".to_string(),
            });
        }
        if self.vm.startup_timeout_secs == 0 || self.vm.shutdown_timeout_secs == 0 {
            return Err(DomainError::Invalid {
                message: "vm.startup_timeout_secs and vm.shutdown_timeout_secs must be at least 1"
                    .to_string(),
            });
        }

        validate_non_empty_path(&self.workspace.staging_dir, "workspace.staging_dir")?;
        validate_non_empty_path(&self.workspace.backup_dir, "workspace.backup_dir")?;
        if self.workspace.max_snapshot_bytes == 0 {
            return Err(DomainError::Invalid {
                message: "workspace.max_snapshot_bytes must be greater than zero".to_string(),
            });
        }
        for grant in &self.workspace.grants {
            GrantId::new(&grant.grant_id).map_err(|err| DomainError::Invalid {
                message: format!("invalid workspace grant_id '{}': {err}", grant.grant_id),
            })?;
            validate_non_empty_path(&grant.host_path, "workspace.grants[].host_path")?;
        }

        validate_non_empty_path(&self.storage.database_path, "storage.database_path")?;
        validate_non_empty_path(&self.storage.artifact_dir, "storage.artifact_dir")?;
        if self.storage.max_connections == 0 {
            return Err(DomainError::Invalid {
                message: "storage.max_connections must be at least 1".to_string(),
            });
        }

        if self.limits.max_concurrent_tasks == 0
            || self.limits.max_concurrent_tasks > tokio::sync::Semaphore::MAX_PERMITS
            || u32::try_from(self.limits.max_concurrent_tasks).is_err()
        {
            return Err(DomainError::Invalid {
                message: "limits.max_concurrent_tasks must be a positive supported permit count"
                    .to_string(),
            });
        }
        if self.limits.default_tool_timeout_secs == 0
            || self.limits.default_tool_timeout_secs > MAX_INFERENCE_TIMEOUT_SECS
        {
            return Err(DomainError::Invalid {
                message: format!(
                    "limits.default_tool_timeout_secs {} must be within 1..={MAX_INFERENCE_TIMEOUT_SECS}",
                    self.limits.default_tool_timeout_secs
                ),
            });
        }
        if self.limits.task_deadline_secs > MAX_INFERENCE_TIMEOUT_SECS {
            return Err(DomainError::Invalid {
                message: format!(
                    "limits.task_deadline_secs {} must be within 0..={MAX_INFERENCE_TIMEOUT_SECS}",
                    self.limits.task_deadline_secs
                ),
            });
        }
        if self.limits.max_task_steps == 0 || self.limits.max_task_steps > MAX_PLAN_STEPS {
            return Err(DomainError::Invalid {
                message: format!(
                    "limits.max_task_steps {} must be within 1..={MAX_PLAN_STEPS}",
                    self.limits.max_task_steps
                ),
            });
        }
        if self.limits.max_screenshot_bytes < 1024 {
            return Err(DomainError::Invalid {
                message: "limits.max_screenshot_bytes must be at least 1024 bytes".to_string(),
            });
        }

        EnvFilter::try_new(&self.logging.filter).map_err(|err| DomainError::Invalid {
            message: format!("invalid logging.filter '{}': {err}", self.logging.filter),
        })?;

        Ok(())
    }
}

fn validate_non_empty_path(path: &Path, field_name: &str) -> Result<(), DomainError> {
    if path.as_os_str().is_empty() {
        return Err(DomainError::Invalid {
            message: format!("{field_name} must not be empty"),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_valid_and_secure() -> Result<(), Box<dyn std::error::Error>> {
        let cfg = AppConfig::load_or_default(None)?;
        assert!(cfg.control_room.bind_addr.is_loopback());
        assert!(!cfg.control_room.start_in_projects);
        assert!(!cfg.vm.network_egress_enabled);
        assert_eq!(cfg.vm.startup_timeout_secs, 180);
        assert!(cfg.workspace.granted_paths.is_empty());
        Ok(())
    }

    #[test]
    fn desktop_start_page_is_an_opt_in_local_choice() -> anyhow::Result<()> {
        let cfg = AppConfig::from_toml_str("[control_room]\nstart_in_projects = true")?;
        assert!(cfg.control_room.start_in_projects);
        assert!(
            AppConfig::from_toml_str("[control_room]\nstart_in_projects = 'https://example.com'")
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn rejects_non_loopback_bind_address() {
        let raw = r#"
[control_room]
bind_addr = "0.0.0.0"
"#;
        let err = AppConfig::from_toml_str(raw);
        assert!(matches!(err, Err(DomainError::Denied { .. })));
    }

    #[test]
    fn rejects_tcp_qmp_socket_path() {
        let raw = r#"
[vm]
qmp_socket_path = "tcp:127.0.0.1:4444"
"#;
        let err = AppConfig::from_toml_str(raw);
        assert!(matches!(err, Err(DomainError::Denied { .. })));
    }

    #[test]
    fn rejects_unknown_toml_fields() {
        let raw = r#"
unknown_field = true
"#;
        let err = AppConfig::from_toml_str(raw);
        assert!(matches!(err, Err(DomainError::Invalid { .. })));
    }

    #[test]
    fn rejects_invalid_log_filter() {
        let raw = r#"
[logging]
filter = "invalid[directive"
"#;
        let err = AppConfig::from_toml_str(raw);
        assert!(matches!(err, Err(DomainError::Invalid { .. })));
    }

    #[test]
    fn rejects_out_of_range_numeric_limits() {
        let cases = [
            "[control_room]\nport = 0\n",
            "[vm]\nmemory_mb = 256\n",
            "[vm]\nvcpus = 0\n",
            "[limits]\nmax_concurrent_tasks = 0\n",
            "[limits]\nmax_concurrent_tasks = 4294967296\n",
            "[limits]\ndefault_tool_timeout_secs = 0\n",
            "[limits]\ndefault_tool_timeout_secs = 999999\n",
            "[limits]\nmax_screenshot_bytes = 512\n",
            "[inference]\nmax_image_dimension = 0\n",
            "[inference]\nmax_decoded_image_bytes = 1024\n",
            "[inference]\nstream_channel_capacity = 0\n",
        ];

        for raw in cases {
            let err = AppConfig::from_toml_str(raw);
            assert!(
                matches!(err, Err(DomainError::Invalid { .. })),
                "expected Invalid error for config:\n{raw}"
            );
        }
    }

    #[test]
    fn accepts_json_log_format_and_rejects_missing_file() -> Result<(), Box<dyn std::error::Error>>
    {
        let raw = r#"
[logging]
filter = "debug"
format = "json"
"#;
        let cfg = AppConfig::from_toml_str(raw)?;
        assert_eq!(cfg.logging.format, LogFormat::Json);
        assert_eq!(cfg.logging.filter, "debug");

        let missing = AppConfig::load_from_file(Path::new("/nonexistent/rusted-ai-config.toml"));
        assert!(matches!(missing, Err(DomainError::Invalid { .. })));
        Ok(())
    }

    #[test]
    fn validates_m1_inference_settings() {
        let cuda_raw = r#"
[inference]
backend = "cuda"
"#;
        if !cfg!(feature = "cuda") {
            assert!(matches!(
                AppConfig::from_toml_str(cuda_raw),
                Err(DomainError::Denied { .. })
            ));
        }

        let bad_image_limit = r#"
[inference]
max_image_bytes = 128
"#;
        assert!(matches!(
            AppConfig::from_toml_str(bad_image_limit),
            Err(DomainError::Invalid { .. })
        ));

        let bad_sampling = r#"
[inference.sampling]
temperature = 5.0
"#;
        assert!(matches!(
            AppConfig::from_toml_str(bad_sampling),
            Err(DomainError::Invalid { .. })
        ));

        let bad_gpu_layers = r#"
[inference]
gpu_layers = 999
"#;
        assert!(matches!(
            AppConfig::from_toml_str(bad_gpu_layers),
            Err(DomainError::Invalid { .. })
        ));
    }
}
