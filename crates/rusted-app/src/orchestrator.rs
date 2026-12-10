//! Application composition root wiring `rusted-api`, `rusted-agent`,
//! `rusted-policy`, `rusted-inference`, `rusted-tools`, `rusted-vm`,
//! `rusted-workspace`, and `rusted-storage`.

use crate::config::AppConfig;
use rusted_agent::{AgentError, StepDispatchOutcome, TaskRecord, ToolDispatcher};
use rusted_api::{
    ApiError, ApiFuture, ArtifactPayload, ArtifactSummary, ControlRoomEvent, ControlRoomService,
    HealthReport, HealthStatus, SubmitApprovalRequest, SubmitTaskRequest, TaskDetailView,
    TaskListQuery, TaskSummary,
};
use rusted_inference::InferenceEngine;
use rusted_policy::{AuthorizedToolCall, PolicyContext};
use rusted_storage::{
    ApprovalRepository, ArtifactId, ArtifactKind, ArtifactMetadata, ArtifactRepository,
    AuditRepository, InMemoryTaskStore, PersistedTask, RecoveryRecord, RuntimeFingerprint,
    Sha256Hex, StorageError, TaskListFilter, TaskRepository, ToolInvocationRecord, redact_secrets,
};
use rusted_tools::{
    BoxFuture, CancellationToken, GuestExecRequest as ToolsGuestExecRequest,
    GuestExecResponse as ToolsGuestExecResponse, GuestNetworkExecRequest, GuestNetworkResponse,
    GuestRelativePath, GuestRuntimeBackend, GuestToolExecutor, GuestToolRequest, GuestWriteReceipt,
    GuiAction as ToolsGuiAction, MouseButton as ToolsMouseButton,
    NetworkEgressState as ToolsNetworkEgressState, WorkspaceRelativePath as ToolsWorkspacePath,
    WorkspaceTransferReceipt,
};
use rusted_types::{
    ApprovalRecord, CONTRACT_SCHEMA_VERSION, Capability, ErrorCategory, ImageFormat, ImageInput,
    InferenceMessage, InferenceRequest, InferenceRole, PlanStep, PlanStepId, TaskAuditEvent,
    TaskAuditEventKind, TaskId, TaskPlan, TaskState, ToolChoiceMode, ToolDefinition,
    ToolExecutionResult, ToolExecutionStatus, ToolProposal,
};
use rusted_vm::{
    GuestExecRequest as VmGuestExecRequest, GuestRuntimeClient, GuiAction as VmGuiAction,
    MouseButton as VmMouseButton, NetworkEgressState as VmNetworkEgressState, VmError, VmFuture,
};
use rusted_workspace::{
    CanonicalHostDir, ContentHash, GrantId, StagedWorkspace, StagingLimits, WorkspaceAccessMode,
    WorkspaceBroker, WorkspaceGrant,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{Notify, Semaphore, broadcast, watch};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

/// Bundled persistence repositories consumed by [`ComposedTaskService`].
#[derive(Clone)]
pub struct StorageBundle {
    /// Task lifecycle, plan, recovery, and tool invocation repository.
    pub tasks: Arc<dyn TaskRepository>,
    /// Human-in-the-loop approval repository.
    pub approvals: Arc<dyn ApprovalRepository>,
    /// Append-only per-task audit trail repository.
    pub audits: Arc<dyn AuditRepository>,
    /// External artifact metadata repository.
    pub artifacts: Arc<dyn ArtifactRepository>,
}

impl StorageBundle {
    /// Creates a [`StorageBundle`] backed by a single [`InMemoryTaskStore`].
    #[must_use]
    pub fn in_memory() -> Self {
        let store = Arc::new(InMemoryTaskStore::new());
        Self::from_store(store)
    }

    /// Creates a [`StorageBundle`] from any store implementing all four repository traits.
    #[must_use]
    pub fn from_store<S>(store: Arc<S>) -> Self
    where
        S: TaskRepository + ApprovalRepository + AuditRepository + ArtifactRepository + 'static,
    {
        Self {
            tasks: Arc::clone(&store) as Arc<dyn TaskRepository>,
            approvals: Arc::clone(&store) as Arc<dyn ApprovalRepository>,
            audits: Arc::clone(&store) as Arc<dyn AuditRepository>,
            artifacts: store as Arc<dyn ArtifactRepository>,
        }
    }
}

/// Pre-registered host workspace grant template (bound to a specific [`TaskId`] on task submit).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceGrantTemplate {
    /// Validated grant identifier.
    pub grant_id: GrantId,
    /// Canonicalized, security-checked host root directory.
    pub canonical_host_root: CanonicalHostDir,
    /// Maximum permitted access mode for this grant.
    pub mode: WorkspaceAccessMode,
    /// Optional include glob patterns.
    pub include_globs: Vec<String>,
    /// Optional exclude glob patterns.
    pub exclude_globs: Vec<String>,
    /// Bounded staging limits.
    pub limits: StagingLimits,
}

impl WorkspaceGrantTemplate {
    /// Instantiates a task-scoped [`WorkspaceGrant`] for `task_id`.
    #[must_use]
    pub fn bind_to_task(
        &self,
        task_id: TaskId,
        requested_mode: Option<WorkspaceAccessMode>,
    ) -> WorkspaceGrant {
        let mode = match (self.mode, requested_mode) {
            (WorkspaceAccessMode::ReadOnly, _) | (_, Some(WorkspaceAccessMode::ReadOnly)) => {
                WorkspaceAccessMode::ReadOnly
            }
            (WorkspaceAccessMode::ReadWriteStaged, _) => WorkspaceAccessMode::ReadWriteStaged,
        };
        WorkspaceGrant {
            grant_id: self.grant_id.clone(),
            task_id,
            canonical_host_root: self.canonical_host_root.clone(),
            mode,
            include_globs: self.include_globs.clone(),
            exclude_globs: self.exclude_globs.clone(),
            limits: self.limits.clone(),
        }
    }
}

/// Fallback [`GuestRuntimeClient`] used when QEMU/KVM guest transport is not yet attached.
#[derive(Debug, Default)]
pub struct UnavailableGuestRuntimeClient {
    egress: VmNetworkEgressState,
}

impl UnavailableGuestRuntimeClient {
    /// Creates an [`UnavailableGuestRuntimeClient`] with network egress disabled.
    #[must_use]
    pub fn new(network_egress_enabled: bool) -> Self {
        let egress = if network_egress_enabled {
            VmNetworkEgressState::Enabled {
                profile_id: "configured".to_string(),
            }
        } else {
            VmNetworkEgressState::Disabled
        };
        Self { egress }
    }
}

impl GuestRuntimeClient for UnavailableGuestRuntimeClient {
    fn capture_screenshot(
        &self,
        _max_bytes: usize,
        _timeout: Duration,
    ) -> VmFuture<'_, Result<ImageInput, VmError>> {
        Box::pin(async {
            Err(VmError::QmpDisconnected {
                detail: "guest VM runtime is not started".to_string(),
            })
        })
    }

    fn send_gui_action(
        &self,
        _action: &VmGuiAction,
        _timeout: Duration,
    ) -> VmFuture<'_, Result<(), VmError>> {
        Box::pin(async {
            Err(VmError::QmpDisconnected {
                detail: "guest VM runtime is not started".to_string(),
            })
        })
    }

    fn exec_guest_command(
        &self,
        _req: &VmGuestExecRequest,
        _timeout: Duration,
    ) -> VmFuture<'_, Result<rusted_vm::GuestExecResponse, VmError>> {
        Box::pin(async {
            Err(VmError::QmpDisconnected {
                detail: "guest VM runtime is not started".to_string(),
            })
        })
    }

    fn transfer_to_guest(
        &self,
        _staging_dir: &Path,
        _guest_dest: &str,
        _timeout: Duration,
    ) -> VmFuture<'_, Result<(), VmError>> {
        Box::pin(async {
            Err(VmError::QmpDisconnected {
                detail: "guest VM runtime is not started".to_string(),
            })
        })
    }

    fn transfer_from_guest(
        &self,
        _guest_src: &str,
        _return_dir: &Path,
        _timeout: Duration,
    ) -> VmFuture<'_, Result<(), VmError>> {
        Box::pin(async {
            Err(VmError::QmpDisconnected {
                detail: "guest VM runtime is not started".to_string(),
            })
        })
    }

    fn egress_state(&self) -> VmNetworkEgressState {
        self.egress.clone()
    }
}

/// Adapter bridging [`rusted_vm::GuestRuntimeClient`] and [`WorkspaceBroker`]
/// to [`rusted_tools::GuestRuntimeBackend`].
pub struct VmGuestRuntimeBackend {
    guest_client: Arc<dyn GuestRuntimeClient>,
    workspace_broker: Arc<WorkspaceBroker>,
    task_grant: Option<WorkspaceGrant>,
    staging_temp_dir: PathBuf,
    staged_workspace: Mutex<Option<StagedWorkspace>>,
}

impl VmGuestRuntimeBackend {
    /// Creates a task-scoped [`VmGuestRuntimeBackend`].
    #[must_use]
    pub fn new(
        guest_client: Arc<dyn GuestRuntimeClient>,
        workspace_broker: Arc<WorkspaceBroker>,
        task_grant: Option<WorkspaceGrant>,
        staging_temp_dir: PathBuf,
    ) -> Self {
        Self {
            guest_client,
            workspace_broker,
            task_grant,
            staging_temp_dir,
            staged_workspace: Mutex::new(None),
        }
    }

    /// Returns the attached [`WorkspaceGrant`], if any.
    #[must_use]
    pub const fn task_grant(&self) -> Option<&WorkspaceGrant> {
        self.task_grant.as_ref()
    }

    /// Returns a snapshot of the currently staged workspace metadata, if staged.
    pub fn staged_workspace(&self) -> Option<StagedWorkspace> {
        self.staged_workspace
            .lock()
            .ok()
            .and_then(|guard| guard.clone())
    }

    /// Returns a reference to the [`WorkspaceBroker`].
    #[must_use]
    pub fn workspace_broker(&self) -> &WorkspaceBroker {
        &self.workspace_broker
    }

    /// Transfers guest-modified workspace files back to the staging directory before
    /// [`WorkspaceBroker::apply_copy_back`] commits approved changes to the host.
    pub async fn transfer_from_guest_for_copy_back(
        &self,
        guest_src: &str,
        return_dir: &Path,
        timeout: Duration,
    ) -> Result<(), VmError> {
        self.guest_client
            .transfer_from_guest(guest_src, return_dir, timeout)
            .await
    }
}

impl GuestRuntimeBackend for VmGuestRuntimeBackend {
    fn capture_screenshot(
        &self,
        max_bytes: usize,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<ImageInput, VmError>> {
        self.guest_client.capture_screenshot(max_bytes, timeout)
    }

    fn send_gui_action(
        &self,
        action: &ToolsGuiAction,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<(), VmError>> {
        let vm_action = map_gui_action(action);
        Box::pin(async move { self.guest_client.send_gui_action(&vm_action, timeout).await })
    }

    fn exec_guest_command(
        &self,
        req: &ToolsGuestExecRequest,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<ToolsGuestExecResponse, VmError>> {
        let vm_req = VmGuestExecRequest {
            program: req.command.clone(),
            args: req.args.clone(),
            working_dir: req.working_dir.as_ref().map(|d| d.as_str().to_string()),
            max_output_bytes: req.max_output_bytes,
        };
        Box::pin(async move {
            let resp = self
                .guest_client
                .exec_guest_command(&vm_req, timeout)
                .await?;
            Ok(ToolsGuestExecResponse {
                exit_code: resp.exit_code,
                stdout: resp.stdout,
                stderr: resp.stderr,
                truncated: resp.truncated,
            })
        })
    }

    fn read_guest_file(
        &self,
        path: &GuestRelativePath,
        max_bytes: usize,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<Vec<u8>, VmError>> {
        let vm_req = VmGuestExecRequest {
            program: "cat".to_string(),
            args: vec![path.as_str().to_string()],
            working_dir: None,
            max_output_bytes: max_bytes,
        };
        Box::pin(async move {
            let resp = self
                .guest_client
                .exec_guest_command(&vm_req, timeout)
                .await?;
            if resp.exit_code != 0 {
                return Err(VmError::QmpProtocol {
                    detail: format!(
                        "guest_fs_read failed with exit code {}: {}",
                        resp.exit_code, resp.stderr
                    ),
                });
            }
            Ok(resp.stdout.into_bytes())
        })
    }

    fn write_guest_file(
        &self,
        path: &GuestRelativePath,
        contents: &[u8],
        create_parents: bool,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<GuestWriteReceipt, VmError>> {
        let rel = path.as_str().to_string();
        let bytes = contents.to_vec();
        let temp_root = self.staging_temp_dir.clone();
        Box::pin(async move {
            let file_dir = temp_root.join("guest-write");
            std::fs::create_dir_all(&file_dir).map_err(|err| VmError::QmpProtocol {
                detail: format!("failed creating temp write dir: {err}"),
            })?;
            let temp_file = file_dir.join("payload.bin");
            let created_parents = create_parents;
            std::fs::write(&temp_file, &bytes).map_err(|err| VmError::QmpProtocol {
                detail: format!("failed writing temp payload: {err}"),
            })?;
            self.guest_client
                .transfer_to_guest(&file_dir, &rel, timeout)
                .await?;
            let _ = std::fs::remove_file(&temp_file);
            Ok(GuestWriteReceipt {
                bytes_written: bytes.len(),
                created_parents,
            })
        })
    }

    fn network_request(
        &self,
        req: &GuestNetworkExecRequest,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<GuestNetworkResponse, VmError>> {
        let egress = self.guest_client.egress_state();
        let url = req.url.as_str().to_string();
        let method = format!("{:?}", req.method).to_ascii_uppercase();
        let max_bytes = req.max_response_bytes;
        Box::pin(async move {
            if matches!(egress, VmNetworkEgressState::Disabled) {
                return Err(VmError::PolicyViolation {
                    message: "guest network egress is disabled by policy".to_string(),
                });
            }
            let vm_req = VmGuestExecRequest {
                program: "curl".to_string(),
                args: vec!["-sS".to_string(), "-X".to_string(), method, url],
                working_dir: None,
                max_output_bytes: max_bytes,
            };
            let resp = self
                .guest_client
                .exec_guest_command(&vm_req, timeout)
                .await?;
            if resp.exit_code != 0 {
                return Err(VmError::QmpProtocol {
                    detail: format!(
                        "guest_network_request failed with exit code {}",
                        resp.exit_code
                    ),
                });
            }
            Ok(GuestNetworkResponse {
                status_code: 200,
                body: resp.stdout.into_bytes(),
            })
        })
    }

    fn stage_workspace_path(
        &self,
        path: &ToolsWorkspacePath,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<WorkspaceTransferReceipt, VmError>> {
        let rel_path = path.clone();
        Box::pin(async move {
            let Some(grant) = &self.task_grant else {
                return Err(VmError::PolicyViolation {
                    message: "no workspace grant attached to this task".to_string(),
                });
            };
            let staged = self
                .workspace_broker
                .create_staging_snapshot(grant)
                .map_err(|err| VmError::QmpProtocol {
                    detail: format!("workspace staging failed: {err}"),
                })?;
            self.guest_client
                .transfer_to_guest(&staged.staging_root, "workspace", timeout)
                .await?;

            let files_transferred = staged.base_manifest.entries.len();
            let bytes_transferred = staged.base_manifest.total_bytes;
            let manifest_hash = staged.base_manifest.manifest_hash.to_string();

            if let Ok(mut guard) = self.staged_workspace.lock() {
                *guard = Some(staged);
            } else {
                return Err(VmError::QmpProtocol {
                    detail: "staged workspace state lock poisoned".to_string(),
                });
            }

            Ok(WorkspaceTransferReceipt {
                rel_path,
                files_transferred,
                bytes_transferred,
                manifest_hash,
            })
        })
    }

    fn copy_back_workspace_path(
        &self,
        _path: &ToolsWorkspacePath,
        _timeout: Duration,
    ) -> BoxFuture<'_, Result<WorkspaceTransferReceipt, VmError>> {
        Box::pin(async {
            Err(VmError::PolicyViolation {
                message: "workspace_copy_back requires human-approved AuthorizedToolCall via ComposedToolDispatcher"
                    .to_string(),
            })
        })
    }

    fn egress_state(&self) -> ToolsNetworkEgressState {
        match self.guest_client.egress_state() {
            VmNetworkEgressState::Disabled => ToolsNetworkEgressState::Disabled,
            VmNetworkEgressState::Enabled { profile_id } => {
                ToolsNetworkEgressState::Enabled { profile_id }
            }
        }
    }
}

fn map_gui_action(action: &ToolsGuiAction) -> VmGuiAction {
    match action {
        ToolsGuiAction::Move { x, y } => VmGuiAction::Move { x: *x, y: *y },
        ToolsGuiAction::Click { button, x, y } => VmGuiAction::Click {
            button: match button {
                ToolsMouseButton::Left => VmMouseButton::Left,
                ToolsMouseButton::Right => VmMouseButton::Right,
                ToolsMouseButton::Middle => VmMouseButton::Middle,
            },
            x: *x,
            y: *y,
        },
        ToolsGuiAction::TypeText { text } => VmGuiAction::TypeText {
            text: text.as_str().to_string(),
        },
        ToolsGuiAction::KeyPress { key } => VmGuiAction::KeyPress {
            key: key.as_str().to_string(),
        },
        ToolsGuiAction::Scroll { dx, dy } => VmGuiAction::Scroll { dx: *dx, dy: *dy },
    }
}

/// Synchronous [`ToolDispatcher`] bridge connecting [`TaskRecord`] to [`GuestToolExecutor`]
/// and [`WorkspaceBroker`].
struct ComposedToolDispatcher {
    rt: tokio::runtime::Handle,
    executor: GuestToolExecutor,
    backend: Arc<VmGuestRuntimeBackend>,
    cancel: CancellationToken,
    last_screenshot: Option<ImageInput>,
}

impl ComposedToolDispatcher {
    fn new(
        rt: tokio::runtime::Handle,
        backend: Arc<VmGuestRuntimeBackend>,
        cancel: CancellationToken,
        observation_timeout: Duration,
        max_screenshot_bytes: usize,
    ) -> Self {
        let executor = GuestToolExecutor::new(Arc::clone(&backend) as Arc<dyn GuestRuntimeBackend>)
            .with_observation_config(observation_timeout, max_screenshot_bytes);
        Self {
            rt,
            executor,
            backend,
            cancel,
            last_screenshot: None,
        }
    }

    fn take_screenshot(&mut self) -> Option<ImageInput> {
        self.last_screenshot.take()
    }

    fn dispatch_copy_back(
        &self,
        step_id: &PlanStepId,
        call: AuthorizedToolCall,
    ) -> Result<ToolExecutionResult, AgentError> {
        let request = match GuestToolRequest::from_authorized_call(&call) {
            Ok(req) => req,
            Err(err) => {
                return Ok(ToolExecutionResult {
                    step_id: step_id.clone(),
                    tool_name: "workspace_copy_back".to_string(),
                    status: ToolExecutionStatus::Failed,
                    error_category: Some(err.category()),
                    summary: err.to_string(),
                    observed_state: None,
                });
            }
        };
        let deadline = request.deadline();
        let GuestToolRequest::WorkspaceCopyBack { path } = request else {
            return Err(AgentError::Dispatch {
                step_id: step_id.clone(),
                reason: "expected workspace_copy_back request".to_string(),
            });
        };

        if !call.approved_by_human() {
            return Ok(ToolExecutionResult {
                step_id: step_id.clone(),
                tool_name: "workspace_copy_back".to_string(),
                status: ToolExecutionStatus::Failed,
                error_category: Some(ErrorCategory::Denied),
                summary: "workspace_copy_back requires explicit human approval".to_string(),
                observed_state: None,
            });
        }

        let Some(grant) = self.backend.task_grant().cloned() else {
            return Ok(ToolExecutionResult {
                step_id: step_id.clone(),
                tool_name: "workspace_copy_back".to_string(),
                status: ToolExecutionStatus::Failed,
                error_category: Some(ErrorCategory::Denied),
                summary: "no workspace grant attached to task".to_string(),
                observed_state: None,
            });
        };

        let Some(staged) = self.backend.staged_workspace() else {
            return Ok(ToolExecutionResult {
                step_id: step_id.clone(),
                tool_name: "workspace_copy_back".to_string(),
                status: ToolExecutionStatus::Failed,
                error_category: Some(ErrorCategory::Invalid),
                summary: "workspace must be staged before copy-back".to_string(),
                observed_state: None,
            });
        };

        let transfer_res = self.rt.block_on(async {
            tokio::time::timeout(
                deadline,
                self.backend.transfer_from_guest_for_copy_back(
                    "workspace",
                    &staged.staging_root,
                    deadline,
                ),
            )
            .await
        });

        match transfer_res {
            Err(_) => {
                return Ok(ToolExecutionResult {
                    step_id: step_id.clone(),
                    tool_name: "workspace_copy_back".to_string(),
                    status: ToolExecutionStatus::TimedOut,
                    error_category: Some(ErrorCategory::Timeout),
                    summary: "workspace transfer from guest timed out".to_string(),
                    observed_state: None,
                });
            }
            Ok(Err(err)) => {
                return Ok(ToolExecutionResult {
                    step_id: step_id.clone(),
                    tool_name: "workspace_copy_back".to_string(),
                    status: ToolExecutionStatus::Failed,
                    error_category: Some(err.category()),
                    summary: err.to_string(),
                    observed_state: None,
                });
            }
            Ok(Ok(())) => {}
        }

        let proposal = match self.backend.workspace_broker().prepare_copy_back(
            &grant,
            &staged.base_manifest,
            &staged.staging_root,
        ) {
            Ok(p) => p,
            Err(err) => {
                return Ok(ToolExecutionResult {
                    step_id: step_id.clone(),
                    tool_name: "workspace_copy_back".to_string(),
                    status: ToolExecutionStatus::Failed,
                    error_category: Some(ErrorCategory::Invalid),
                    summary: format!("copy-back diff preparation failed: {err}"),
                    observed_state: None,
                });
            }
        };

        match self.backend.workspace_broker().apply_copy_back(
            &grant,
            &proposal.suggested_plan,
            &staged.staging_root,
            &call,
        ) {
            Ok(receipt) => {
                let summary = format!(
                    "copied back '{}' ({} files applied, host manifest {})",
                    path,
                    receipt.applied_files.len(),
                    receipt.new_host_manifest_hash
                );
                Ok(ToolExecutionResult {
                    step_id: step_id.clone(),
                    tool_name: "workspace_copy_back".to_string(),
                    status: ToolExecutionStatus::Succeeded,
                    error_category: None,
                    summary: summary.clone(),
                    observed_state: Some(summary),
                })
            }
            Err(err) => Ok(ToolExecutionResult {
                step_id: step_id.clone(),
                tool_name: "workspace_copy_back".to_string(),
                status: ToolExecutionStatus::Failed,
                error_category: Some(ErrorCategory::Denied),
                summary: format!("approved copy-back failed: {err}"),
                observed_state: None,
            }),
        }
    }
}

impl ToolDispatcher for ComposedToolDispatcher {
    fn dispatch(
        &mut self,
        step_id: &PlanStepId,
        call: AuthorizedToolCall,
    ) -> Result<ToolExecutionResult, AgentError> {
        if self.cancel.is_cancelled() {
            return Ok(ToolExecutionResult {
                step_id: step_id.clone(),
                tool_name: call.proposal().tool_name.clone(),
                status: ToolExecutionStatus::Cancelled,
                error_category: Some(ErrorCategory::Cancelled),
                summary: "cancelled before tool dispatch".to_string(),
                observed_state: None,
            });
        }

        if call.proposal().tool_name == "workspace_copy_back" {
            return self.dispatch_copy_back(step_id, call);
        }

        let outcome = self.rt.block_on(self.executor.execute_with_cancel(
            step_id,
            call,
            &self.cancel,
        ));
        self.last_screenshot = outcome.screenshot;
        Ok(outcome.result)
    }
}

struct ActiveTaskEntry {
    record: TaskRecord,
    policy_context: PolicyContext,
    backend: Arc<VmGuestRuntimeBackend>,
    cancel: CancellationToken,
    inference_cancel_tx: watch::Sender<bool>,
    approval_notify: Arc<Notify>,
    join_handle: Option<JoinHandle<()>>,
    persisted_audit_count: usize,
}

/// Composed Control Room application service implementing [`rusted_api::ControlRoomService`].
pub struct ComposedTaskService {
    config: AppConfig,
    inference: Arc<dyn InferenceEngine>,
    guest_client: Arc<dyn GuestRuntimeClient>,
    workspace_broker: Arc<WorkspaceBroker>,
    storage: StorageBundle,
    grants: Mutex<BTreeMap<String, WorkspaceGrantTemplate>>,
    concurrency_limiter: Arc<Semaphore>,
    events_tx: broadcast::Sender<ControlRoomEvent>,
    active_tasks: Arc<Mutex<BTreeMap<String, ActiveTaskEntry>>>,
    vm_ready: Arc<AtomicBool>,
    shutting_down: Arc<AtomicBool>,
    task_seq: AtomicU64,
    artifact_seq: AtomicU64,
    invocation_seq: AtomicU64,
    recovery_seq: AtomicU64,
}

impl ComposedTaskService {
    /// Creates a new [`ComposedTaskService`] from validated configuration and subsystem adapters.
    pub fn new(
        config: AppConfig,
        inference: Arc<dyn InferenceEngine>,
        guest_client: Arc<dyn GuestRuntimeClient>,
        storage: StorageBundle,
        vm_ready: bool,
    ) -> Result<Self, ApiError> {
        let workspace_broker = Arc::new(WorkspaceBroker::new(
            &config.workspace.staging_dir,
            &config.workspace.backup_dir,
        ));
        let mut grant_map = BTreeMap::new();
        for grant_cfg in &config.workspace.grants {
            let grant_id =
                GrantId::new(&grant_cfg.grant_id).map_err(|err| ApiError::InvalidRequest {
                    message: format!("invalid workspace grant_id: {err}"),
                })?;
            let canonical_host_root =
                CanonicalHostDir::new(&grant_cfg.host_path).map_err(|err| {
                    ApiError::InvalidRequest {
                        message: format!("invalid workspace host_path: {err}"),
                    }
                })?;
            grant_map.insert(
                grant_id.as_str().to_string(),
                WorkspaceGrantTemplate {
                    grant_id,
                    canonical_host_root,
                    mode: grant_cfg.mode,
                    include_globs: grant_cfg.include_globs.clone(),
                    exclude_globs: grant_cfg.exclude_globs.clone(),
                    limits: StagingLimits {
                        max_total_bytes: config.workspace.max_snapshot_bytes,
                        ..StagingLimits::default()
                    },
                },
            );
        }

        let (events_tx, _) = broadcast::channel(config.control_room.event_channel_capacity);
        let concurrency_limiter = Arc::new(Semaphore::new(config.limits.max_concurrent_tasks));

        Ok(Self {
            config,
            inference,
            guest_client,
            workspace_broker,
            storage,
            grants: Mutex::new(grant_map),
            concurrency_limiter,
            events_tx,
            active_tasks: Arc::new(Mutex::new(BTreeMap::new())),
            vm_ready: Arc::new(AtomicBool::new(vm_ready)),
            shutting_down: Arc::new(AtomicBool::new(false)),
            task_seq: AtomicU64::new(1),
            artifact_seq: AtomicU64::new(1),
            invocation_seq: AtomicU64::new(1),
            recovery_seq: AtomicU64::new(1),
        })
    }

    /// Registers a validated [`WorkspaceGrantTemplate`] at runtime or in tests.
    pub fn register_grant(&self, template: WorkspaceGrantTemplate) -> Result<(), ApiError> {
        let mut guard = self.grants.lock().map_err(|_| ApiError::Internal)?;
        guard.insert(template.grant_id.as_str().to_string(), template);
        Ok(())
    }

    /// Updates the reported VM readiness flag used by `/api/v1/health`.
    pub fn set_vm_ready(&self, ready: bool) {
        self.vm_ready.store(ready, Ordering::Release);
    }

    /// Returns a reference to the underlying [`StorageBundle`].
    #[must_use]
    pub const fn storage(&self) -> &StorageBundle {
        &self.storage
    }

    /// Reconciles any non-terminal tasks found in persistent storage on startup.
    pub async fn recover_non_terminal_tasks(&self) -> Result<usize, ApiError> {
        let recoverable = self
            .storage
            .tasks
            .list_recoverable_tasks()
            .await
            .map_err(map_storage_err)?;

        let mut recovered_count = 0usize;
        for task in recoverable {
            let existing_events = self
                .storage
                .audits
                .list_events(&task.task_id, None)
                .await
                .map_err(map_storage_err)?;

            let next_seq = existing_events.last().map_or(1, |ev| ev.sequence + 1);
            let recovered_state = match task.state {
                TaskState::Queued => TaskState::Cancelled,
                TaskState::AwaitingApproval => TaskState::TimedOut,
                _ => TaskState::Failed,
            };
            let reason = format!(
                "startup recovery transitioned interrupted task from {} to {}",
                task.state, recovered_state
            );
            let recovery_id = format!(
                "rec-{}-{}",
                epoch_secs(),
                self.recovery_seq.fetch_add(1, Ordering::Relaxed)
            );
            let rec = RecoveryRecord {
                recovery_id,
                task_id: task.task_id.clone(),
                step_id: None,
                prior_state: task.state,
                recovered_state,
                reason: reason.clone(),
                reconciled: true,
                recorded_at_epoch_secs: epoch_secs(),
            };
            self.storage
                .tasks
                .record_recovery(&rec)
                .await
                .map_err(map_storage_err)?;

            let audit_event = TaskAuditEvent {
                sequence: next_seq,
                task_id: task.task_id.clone(),
                state: recovered_state,
                kind: TaskAuditEventKind::StateTransition,
                step_id: None,
                summary: reason,
            };
            self.storage
                .tasks
                .update_task_state_and_audit(
                    &task.task_id,
                    recovered_state,
                    task.plan.as_ref(),
                    std::slice::from_ref(&audit_event),
                )
                .await
                .map_err(map_storage_err)?;

            let _ = self.events_tx.send(ControlRoomEvent::TaskStateChanged {
                task_id: task.task_id,
                previous: task.state,
                current: recovered_state,
            });
            let _ = self
                .events_tx
                .send(ControlRoomEvent::AuditEventAppended(audit_event));
            recovered_count += 1;
        }

        if recovered_count > 0 {
            info!(
                recovered_count,
                "startup recovery reconciled non-terminal tasks"
            );
        }
        Ok(recovered_count)
    }

    /// Cancels all active tasks and awaits bounded task completion for graceful shutdown.
    pub async fn shutdown(&self, timeout: Duration) -> Result<(), ApiError> {
        self.shutting_down.store(true, Ordering::Release);
        let handles: Vec<JoinHandle<()>> = {
            let mut guard = self.active_tasks.lock().map_err(|_| ApiError::Internal)?;
            let mut extracted = Vec::new();
            for entry in guard.values_mut() {
                entry.cancel.cancel();
                let _ = entry.inference_cancel_tx.send(true);
                entry.approval_notify.notify_waiters();
                if let Some(handle) = entry.join_handle.take() {
                    extracted.push(handle);
                }
            }
            extracted
        };

        let _ = tokio::time::timeout(timeout, async {
            for handle in handles {
                let _ = handle.await;
            }
        })
        .await;

        info!("composed task service shutdown complete");
        Ok(())
    }

    fn runtime_fingerprint(&self) -> RuntimeFingerprint {
        RuntimeFingerprint {
            model_id: self
                .config
                .inference
                .model_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("gemma4")
                .to_string(),
            sampling_profile_id: self.config.inference.sampling.profile_id.clone(),
            vm_profile_id: self.config.vm.vm_id.clone(),
        }
    }

    fn build_policy_context(&self, grant: Option<&WorkspaceGrant>) -> PolicyContext {
        let mut ctx = PolicyContext::with_standard_guest_capabilities();
        if self.config.vm.network_egress_enabled {
            ctx.network_egress_enabled = true;
            ctx.granted_capabilities
                .insert(Capability::GuestNetworkEgress);
        }
        if let Some(g) = grant
            && g.mode == WorkspaceAccessMode::ReadWriteStaged
        {
            ctx.workspace_copy_back_granted = true;
            ctx.granted_capabilities
                .insert(Capability::WorkspaceCopyBack);
        }
        ctx
    }

    fn allowed_tool_definitions(&self) -> Vec<ToolDefinition> {
        let mut tools = vec![
            ToolDefinition::new(
                "guest_screenshot",
                "Captures a screenshot of the Ubuntu guest desktop display.",
                serde_json::json!({"type": "object", "properties": {}}),
            ),
            ToolDefinition::new(
                "guest_fs_read",
                "Reads a bounded relative file inside the guest workspace.",
                serde_json::json!({
                    "type": "object",
                    "properties": { "path": { "type": "string" } },
                    "required": ["path"]
                }),
            ),
            ToolDefinition::new(
                "guest_fs_write",
                "Writes a bounded relative file inside the guest workspace.",
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "contents": { "type": "string" }
                    },
                    "required": ["path", "contents"]
                }),
            ),
            ToolDefinition::new(
                "guest_shell",
                "Runs an allowlisted executable inside the isolated guest.",
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "command": { "type": "string" },
                        "args": { "type": "array", "items": { "type": "string" } }
                    },
                    "required": ["command"]
                }),
            ),
            ToolDefinition::new(
                "guest_gui_act",
                "Sends a bounded GUI input action to the guest display.",
                serde_json::json!({
                    "type": "object",
                    "properties": { "action": { "type": "string" } },
                    "required": ["action"]
                }),
            ),
            ToolDefinition::new(
                "workspace_stage",
                "Stages a granted host workspace relative path into the guest.",
                serde_json::json!({
                    "type": "object",
                    "properties": { "path": { "type": "string" } },
                    "required": ["path"]
                }),
            ),
            ToolDefinition::new(
                "workspace_copy_back",
                "Copies back approved guest-modified workspace files to the host.",
                serde_json::json!({
                    "type": "object",
                    "properties": { "path": { "type": "string" } },
                    "required": ["path"]
                }),
            ),
        ];
        if self.config.vm.network_egress_enabled {
            tools.push(ToolDefinition::new(
                "guest_network_request",
                "Performs an outbound HTTPS request from inside the guest.",
                serde_json::json!({
                    "type": "object",
                    "properties": { "url": { "type": "string" } },
                    "required": ["url"]
                }),
            ));
        }
        tools
    }
}

impl ControlRoomService for ComposedTaskService {
    fn submit_task<'a>(
        &'a self,
        req: SubmitTaskRequest,
    ) -> ApiFuture<'a, Result<TaskSummary, ApiError>> {
        Box::pin(async move {
            if self.shutting_down.load(Ordering::Acquire) {
                return Err(ApiError::ServiceUnavailable {
                    message: "control room service is shutting down".to_string(),
                });
            }
            req.validate()?;

            let now = epoch_secs();
            static GLOBAL_TASK_SEQ: AtomicU64 = AtomicU64::new(1);
            let seq = GLOBAL_TASK_SEQ.fetch_add(1, Ordering::Relaxed);
            let _ = self.task_seq.fetch_add(1, Ordering::Relaxed);
            let task_id = TaskId::new(format!("task-{now}-{seq}"))?;

            let grant = match &req.workspace_grant_id {
                Some(grant_id) => {
                    let template = {
                        let guard = self.grants.lock().map_err(|_| ApiError::Internal)?;
                        guard.get(grant_id.as_str()).cloned()
                    };
                    let Some(tpl) = template else {
                        return Err(ApiError::InvalidRequest {
                            message: format!("unknown workspace_grant_id '{}'", grant_id),
                        });
                    };
                    if req.workspace_mode == Some(WorkspaceAccessMode::ReadWriteStaged)
                        && tpl.mode == WorkspaceAccessMode::ReadOnly
                    {
                        return Err(ApiError::Forbidden {
                            reason: "cannot escalate a read_only workspace grant to read_write_staged",
                        });
                    }
                    Some(tpl.bind_to_task(task_id.clone(), req.workspace_mode))
                }
                None => None,
            };

            let deadline = now.saturating_add(self.config.limits.task_deadline_secs);
            let record = TaskRecord::with_deadline(task_id.clone(), Some(deadline));
            let initial_events = record.audit_log().to_vec();
            let persisted = PersistedTask {
                task_id: task_id.clone(),
                objective: req.objective.clone(),
                state: TaskState::Queued,
                plan: None,
                workspace_grant_id: req.workspace_grant_id.map(|g| g.to_string()),
                created_at_epoch_secs: now,
                updated_at_epoch_secs: now,
                terminal_summary: None,
                runtime_fingerprint: self.runtime_fingerprint(),
            };

            self.storage
                .tasks
                .create_task(&persisted)
                .await
                .map_err(map_storage_err)?;

            self.storage
                .audits
                .append_events(&task_id, &initial_events)
                .await
                .map_err(map_storage_err)?;

            let policy_context = self.build_policy_context(grant.as_ref());
            let backend = Arc::new(VmGuestRuntimeBackend::new(
                Arc::clone(&self.guest_client),
                Arc::clone(&self.workspace_broker),
                grant,
                self.config.workspace.staging_dir.join(task_id.as_str()),
            ));
            let cancel = CancellationToken::new();
            let (inference_cancel_tx, inference_cancel_rx) = watch::channel(false);
            let approval_notify = Arc::new(Notify::new());

            let ctx = TaskRunnerContext {
                config: self.config.clone(),
                inference: Arc::clone(&self.inference),
                storage: self.storage.clone(),
                concurrency_limiter: Arc::clone(&self.concurrency_limiter),
                events_tx: self.events_tx.clone(),
                active_tasks: Arc::clone(&self.active_tasks),
                artifact_seq: Arc::new(AtomicU64::new(
                    self.artifact_seq.fetch_add(1000, Ordering::Relaxed),
                )),
                invocation_seq: Arc::new(AtomicU64::new(
                    self.invocation_seq.fetch_add(1000, Ordering::Relaxed),
                )),
                allowed_tools: self.allowed_tool_definitions(),
            };

            {
                let mut guard = self.active_tasks.lock().map_err(|_| ApiError::Internal)?;
                guard.insert(
                    task_id.as_str().to_string(),
                    ActiveTaskEntry {
                        record,
                        policy_context,
                        backend,
                        cancel,
                        inference_cancel_tx,
                        approval_notify,
                        join_handle: None,
                        persisted_audit_count: initial_events.len(),
                    },
                );
            }

            let task_id_for_spawn = task_id.clone();
            let objective_for_spawn = req.objective.clone();
            let handle = tokio::spawn(async move {
                run_task_loop(
                    ctx,
                    task_id_for_spawn,
                    objective_for_spawn,
                    inference_cancel_rx,
                )
                .await;
            });

            if let Ok(mut guard) = self.active_tasks.lock()
                && let Some(entry) = guard.get_mut(task_id.as_str())
            {
                entry.join_handle = Some(handle);
            }

            let summary = TaskSummary::from_persisted(&persisted, 0);
            let _ = self
                .events_tx
                .send(ControlRoomEvent::TaskCreated(summary.clone()));
            for ev in initial_events {
                let _ = self
                    .events_tx
                    .send(ControlRoomEvent::AuditEventAppended(ev));
            }
            info!(task_id = %task_id, "submitted task to composed runtime");
            Ok(summary)
        })
    }

    fn list_tasks<'a>(
        &'a self,
        query: TaskListQuery,
    ) -> ApiFuture<'a, Result<Vec<TaskSummary>, ApiError>> {
        Box::pin(async move {
            query.validate()?;
            let tasks = self
                .storage
                .tasks
                .list_tasks(TaskListFilter {
                    states: query.states,
                    limit: query.limit,
                    offset: query.offset,
                })
                .await
                .map_err(map_storage_err)?;

            let pending = self
                .storage
                .approvals
                .list_pending_approvals(None)
                .await
                .map_err(map_storage_err)?;

            let mut pending_counts: BTreeMap<String, usize> = BTreeMap::new();
            for appr in pending {
                *pending_counts
                    .entry(appr.request.task_id.as_str().to_string())
                    .or_insert(0) += 1;
            }

            Ok(tasks
                .iter()
                .map(|t| {
                    let count = pending_counts.get(t.task_id.as_str()).copied().unwrap_or(0);
                    TaskSummary::from_persisted(t, count)
                })
                .collect())
        })
    }

    fn get_task_detail<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> ApiFuture<'a, Result<TaskDetailView, ApiError>> {
        Box::pin(async move {
            let task = self
                .storage
                .tasks
                .get_task(task_id)
                .await
                .map_err(map_storage_err)?
                .ok_or(ApiError::NotFound { resource: "task" })?;
            let approvals = self
                .storage
                .approvals
                .list_approvals(task_id)
                .await
                .map_err(map_storage_err)?;

            let audit_events = self
                .storage
                .audits
                .list_events(task_id, None)
                .await
                .map_err(map_storage_err)?;

            let artifacts_meta = self
                .storage
                .artifacts
                .list_artifacts(task_id)
                .await
                .map_err(map_storage_err)?;

            let pending_count = approvals.iter().filter(|a| a.decision.is_none()).count();
            Ok(TaskDetailView {
                summary: TaskSummary::from_persisted(&task, pending_count),
                plan: task.plan,
                approvals,
                audit_events,
                artifacts: artifacts_meta.iter().map(ArtifactSummary::from).collect(),
            })
        })
    }

    fn submit_approval<'a>(
        &'a self,
        req: SubmitApprovalRequest,
    ) -> ApiFuture<'a, Result<TaskSummary, ApiError>> {
        Box::pin(async move {
            req.validate()?;
            let existing = self
                .storage
                .tasks
                .get_task(&req.task_id)
                .await
                .map_err(map_storage_err)?
                .ok_or(ApiError::NotFound { resource: "task" })?;
            if existing.state != TaskState::AwaitingApproval {
                return Err(ApiError::Conflict {
                    message: format!(
                        "task '{}' is in state '{}', not awaiting_approval",
                        req.task_id, existing.state
                    ),
                });
            }

            let pending_list = self
                .storage
                .approvals
                .list_pending_approvals(Some(&req.task_id))
                .await
                .map_err(map_storage_err)?;

            let pending_entry = pending_list
                .into_iter()
                .find(|a| a.request.step_id == req.step_id)
                .ok_or(ApiError::NotFound {
                    resource: "pending approval",
                })?;

            let (mut record, policy_context, backend, cancel, approval_notify, prev_audit_len) = {
                let guard = self.active_tasks.lock().map_err(|_| ApiError::Internal)?;
                let Some(entry) = guard.get(req.task_id.as_str()) else {
                    return Err(ApiError::Conflict {
                        message: "task is no longer active in memory".to_string(),
                    });
                };
                (
                    entry.record.clone(),
                    entry.policy_context.clone(),
                    Arc::clone(&entry.backend),
                    entry.cancel.clone(),
                    Arc::clone(&entry.approval_notify),
                    entry.persisted_audit_count,
                )
            };

            let rt = tokio::runtime::Handle::current();
            let obs_timeout = Duration::from_secs(self.config.limits.default_tool_timeout_secs);
            let max_shot = self.config.limits.max_screenshot_bytes;
            let decision = req.decision;
            let note = req.reviewer_note.clone();
            let now = epoch_secs();

            let (updated_record, dispatch_outcome, captured_shot) =
                tokio::task::spawn_blocking(move || {
                    let mut dispatcher =
                        ComposedToolDispatcher::new(rt, backend, cancel, obs_timeout, max_shot);
                    let outcome = record.resolve_approval_and_dispatch_at(
                        &policy_context,
                        decision,
                        note,
                        now,
                        &mut dispatcher,
                    );
                    let shot = dispatcher.take_screenshot();
                    (record, outcome, shot)
                })
                .await
                .map_err(|_| ApiError::Internal)?;

            let outcome = dispatch_outcome.map_err(|err| ApiError::Conflict {
                message: err.to_string(),
            })?;

            let (all_events_len, new_events) = {
                let all_events = updated_record.audit_log();
                let delta = if prev_audit_len <= all_events.len() {
                    all_events[prev_audit_len..].to_vec()
                } else {
                    Vec::new()
                };
                (all_events.len(), delta)
            };
            let new_state = updated_record.state();

            let approval_record = ApprovalRecord {
                request: pending_entry.request.clone(),
                decision: req.decision,
                reviewer_note: req.reviewer_note.clone(),
            };
            let approval_audit = new_events
                .iter()
                .find(|e| e.kind == TaskAuditEventKind::ApprovalRecorded)
                .cloned()
                .unwrap_or_else(|| TaskAuditEvent {
                    sequence: (all_events_len as u64) + 1,
                    task_id: req.task_id.clone(),
                    state: new_state,
                    kind: TaskAuditEventKind::ApprovalRecorded,
                    step_id: Some(req.step_id.clone()),
                    summary: format!("approval resolved: {:?}", req.decision),
                });

            let resolve_target_state = if new_events.iter().any(|e| {
                e.kind == TaskAuditEventKind::StateTransition && e.state == TaskState::Executing
            }) {
                TaskState::Executing
            } else {
                new_state
            };

            self.storage
                .approvals
                .resolve_approval(&approval_record, resolve_target_state, &approval_audit)
                .await
                .map_err(map_storage_err)?;

            let trailing_events: Vec<TaskAuditEvent> = new_events
                .iter()
                .filter(|e| e.sequence > approval_audit.sequence)
                .cloned()
                .collect();
            if !trailing_events.is_empty() {
                persist_delta_transitions(
                    &self.storage,
                    &req.task_id,
                    updated_record.plan(),
                    &trailing_events,
                )
                .await
                .map_err(map_storage_err)?;
            }

            if let StepDispatchOutcome::Observing(ref result)
            | StepDispatchOutcome::Failed(ref result) = outcome
            {
                let inv_id = format!(
                    "inv-{}-{}",
                    epoch_secs(),
                    self.invocation_seq.fetch_add(1, Ordering::Relaxed)
                );
                let inv = ToolInvocationRecord {
                    invocation_id: inv_id,
                    task_id: req.task_id.clone(),
                    result: result.clone(),
                    recorded_at_epoch_secs: epoch_secs(),
                };
                self.storage
                    .tasks
                    .record_tool_invocation(&inv)
                    .await
                    .map_err(map_storage_err)?;
                let _ = self.events_tx.send(ControlRoomEvent::ToolStepCompleted {
                    task_id: req.task_id.clone(),
                    result: result.clone(),
                });
            }

            if let Some(img) = captured_shot {
                let art_seq = self.artifact_seq.fetch_add(1, Ordering::Relaxed);
                let _ = persist_screenshot_artifact(
                    &self.config.storage.artifact_dir,
                    &self.storage,
                    &self.events_tx,
                    &req.task_id,
                    Some(&req.step_id),
                    &img,
                    art_seq,
                )
                .await;
            }

            {
                let mut guard = self.active_tasks.lock().map_err(|_| ApiError::Internal)?;
                if let Some(entry) = guard.get_mut(req.task_id.as_str()) {
                    entry.record = updated_record;
                    entry.persisted_audit_count = all_events_len;
                }
            }

            let _ = self
                .events_tx
                .send(ControlRoomEvent::ApprovalResolved(approval_record));
            let _ = self.events_tx.send(ControlRoomEvent::TaskStateChanged {
                task_id: req.task_id.clone(),
                previous: existing.state,
                current: new_state,
            });
            for ev in new_events {
                let _ = self
                    .events_tx
                    .send(ControlRoomEvent::AuditEventAppended(ev));
            }
            approval_notify.notify_waiters();

            let updated_persisted = self
                .storage
                .tasks
                .get_task(&req.task_id)
                .await
                .map_err(map_storage_err)?
                .ok_or(ApiError::NotFound { resource: "task" })?;
            Ok(TaskSummary::from_persisted(&updated_persisted, 0))
        })
    }

    fn cancel_task<'a>(
        &'a self,
        task_id: &'a TaskId,
    ) -> ApiFuture<'a, Result<TaskSummary, ApiError>> {
        Box::pin(async move {
            let existing = self
                .storage
                .tasks
                .get_task(task_id)
                .await
                .map_err(map_storage_err)?
                .ok_or(ApiError::NotFound { resource: "task" })?;
            if existing.state.is_terminal() {
                return Err(ApiError::Conflict {
                    message: format!(
                        "task '{}' is already in terminal state '{}'",
                        task_id, existing.state
                    ),
                });
            }

            let maybe_delta = {
                let mut guard = self.active_tasks.lock().map_err(|_| ApiError::Internal)?;
                if let Some(entry) = guard.get_mut(task_id.as_str()) {
                    entry.cancel.cancel();
                    let _ = entry.inference_cancel_tx.send(true);
                    entry.approval_notify.notify_waiters();
                    let prev_len = entry.persisted_audit_count;
                    if !entry.record.state().is_terminal() {
                        let _ = entry.record.cancel("cancelled by operator");
                    }
                    let all = entry.record.audit_log();
                    let delta = if prev_len <= all.len() {
                        all[prev_len..].to_vec()
                    } else {
                        Vec::new()
                    };
                    Some((delta, all.len()))
                } else {
                    None
                }
            };
            let (new_events, active_audit_len) = match maybe_delta {
                Some((delta, len)) => (delta, Some(len)),
                None => {
                    let existing_events = self
                        .storage
                        .audits
                        .list_events(task_id, None)
                        .await
                        .map_err(map_storage_err)?;
                    let next_seq = existing_events.last().map_or(1, |e| e.sequence + 1);
                    (
                        vec![TaskAuditEvent {
                            sequence: next_seq,
                            task_id: task_id.clone(),
                            state: TaskState::Cancelled,
                            kind: TaskAuditEventKind::StateTransition,
                            step_id: None,
                            summary: "cancelled by operator".to_string(),
                        }],
                        None,
                    )
                }
            };

            self.storage
                .tasks
                .update_task_state_and_audit(
                    task_id,
                    TaskState::Cancelled,
                    existing.plan.as_ref(),
                    &new_events,
                )
                .await
                .map_err(map_storage_err)?;

            if let Some(len) = active_audit_len
                && let Ok(mut guard) = self.active_tasks.lock()
                && let Some(entry) = guard.get_mut(task_id.as_str())
            {
                entry.persisted_audit_count = len;
            }

            let _ = self.events_tx.send(ControlRoomEvent::TaskStateChanged {
                task_id: task_id.clone(),
                previous: existing.state,
                current: TaskState::Cancelled,
            });
            for ev in new_events {
                let _ = self
                    .events_tx
                    .send(ControlRoomEvent::AuditEventAppended(ev));
            }

            let updated = self
                .storage
                .tasks
                .get_task(task_id)
                .await
                .map_err(map_storage_err)?
                .ok_or(ApiError::NotFound { resource: "task" })?;
            Ok(TaskSummary::from_persisted(&updated, 0))
        })
    }

    fn get_artifact<'a>(
        &'a self,
        task_id: &'a TaskId,
        artifact_id: &'a ArtifactId,
    ) -> ApiFuture<'a, Result<ArtifactPayload, ApiError>> {
        Box::pin(async move {
            let meta = self
                .storage
                .artifacts
                .get_artifact(task_id, artifact_id)
                .await
                .map_err(map_storage_err)?
                .ok_or(ApiError::NotFound {
                    resource: "artifact",
                })?;

            let artifact_path = self.config.storage.artifact_dir.join(&meta.relative_path);
            let bytes = std::fs::read(&artifact_path).map_err(|_| ApiError::NotFound {
                resource: "artifact payload",
            })?;
            Ok(ArtifactPayload {
                summary: ArtifactSummary::from(&meta),
                bytes,
            })
        })
    }

    fn health<'a>(&'a self) -> ApiFuture<'a, Result<HealthReport, ApiError>> {
        Box::pin(async move {
            let active = self
                .storage
                .tasks
                .list_recoverable_tasks()
                .await
                .map_err(map_storage_err)?;

            let pending = self
                .storage
                .approvals
                .list_pending_approvals(None)
                .await
                .map_err(map_storage_err)?;

            let vm_ready = self.vm_ready.load(Ordering::Acquire);
            let inference_ready = self.inference.status().loaded;
            let status = if self.shutting_down.load(Ordering::Acquire) {
                HealthStatus::Unavailable
            } else if vm_ready && inference_ready {
                HealthStatus::Healthy
            } else {
                HealthStatus::Degraded
            };
            Ok(HealthReport::new(
                status,
                active.len(),
                pending.len(),
                vm_ready,
                inference_ready,
            ))
        })
    }

    fn subscribe_events(
        &self,
        _task_id: Option<TaskId>,
    ) -> Result<broadcast::Receiver<ControlRoomEvent>, ApiError> {
        Ok(self.events_tx.subscribe())
    }
}

#[derive(Clone)]
struct TaskRunnerContext {
    config: AppConfig,
    inference: Arc<dyn InferenceEngine>,
    storage: StorageBundle,
    concurrency_limiter: Arc<Semaphore>,
    events_tx: broadcast::Sender<ControlRoomEvent>,
    active_tasks: Arc<Mutex<BTreeMap<String, ActiveTaskEntry>>>,
    artifact_seq: Arc<AtomicU64>,
    invocation_seq: Arc<AtomicU64>,
    allowed_tools: Vec<ToolDefinition>,
}

async fn run_task_loop(
    ctx: TaskRunnerContext,
    task_id: TaskId,
    objective: String,
    inference_cancel_rx: watch::Receiver<bool>,
) {
    let Ok(_permit) = ctx.concurrency_limiter.clone().acquire_owned().await else {
        return;
    };

    if is_task_cancelled(&ctx.active_tasks, &task_id) {
        return;
    }

    // 1. Queued -> Understanding -> Planning
    if !transition_and_persist(
        &ctx,
        &task_id,
        TaskState::Understanding,
        None,
        "understanding task objective",
    )
    .await
    {
        return;
    }
    if !transition_and_persist(
        &ctx,
        &task_id,
        TaskState::Planning,
        None,
        "planning task execution",
    )
    .await
    {
        return;
    }

    // 2. Ensure local inference engine is loaded
    if !ctx.inference.status().loaded
        && let Err(err) = ctx.inference.load().await
    {
        let _ = transition_and_persist(
            &ctx,
            &task_id,
            TaskState::Failed,
            None,
            &redact_secrets(&format!("inference load failed: {err}")),
        )
        .await;
        return;
    }

    // 3. Iterative observe -> act -> reason loop (bounded by max_task_steps)
    const MAX_REASONING_ITERATIONS: usize = 4;
    let mut messages = vec![
        InferenceMessage::text(
            InferenceRole::System,
            "You are RUSTED AI. Propose bounded guest tool calls to complete the user objective. When all required actions are verified, reply without tool calls.",
        ),
        InferenceMessage::text(InferenceRole::User, objective.clone()),
    ];
    let mut executed_any_tool = false;
    let mut prev_proposals: Option<Vec<ToolProposal>> = None;
    let mut global_step_counter: usize = 0;

    for iteration in 0..MAX_REASONING_ITERATIONS {
        if is_task_cancelled(&ctx.active_tasks, &task_id) {
            return;
        }

        let inf_req = InferenceRequest::new(
            Some(task_id.clone()),
            messages.clone(),
            ctx.config.inference.sampling.clone(),
        )
        .with_timeout_secs(ctx.config.limits.default_tool_timeout_secs)
        .with_tools(ctx.allowed_tools.clone())
        .with_tool_choice(ToolChoiceMode::Auto);

        let inf_resp = match ctx
            .inference
            .infer_cancellable(inf_req, inference_cancel_rx.clone())
            .await
        {
            Ok(resp) => resp,
            Err(err) => {
                let target = if is_task_cancelled(&ctx.active_tasks, &task_id) {
                    TaskState::Cancelled
                } else {
                    TaskState::Failed
                };
                let _ = transition_and_persist(
                    &ctx,
                    &task_id,
                    target,
                    None,
                    &redact_secrets(&format!("inference failed: {err}")),
                )
                .await;
                return;
            }
        };

        if inf_resp.tool_proposals.is_empty() {
            if !executed_any_tool {
                let _ = transition_and_persist(
                    &ctx,
                    &task_id,
                    TaskState::Failed,
                    None,
                    "model produced no executable tool proposals; computer operation unverified",
                )
                .await;
                return;
            }
            let summary = if inf_resp.content.trim().is_empty() {
                format!("completed with finish_reason {:?}", inf_resp.finish_reason)
            } else {
                redact_secrets(&inf_resp.content)
            };
            let _ =
                transition_and_persist(&ctx, &task_id, TaskState::Completed, None, &summary).await;
            return;
        }

        let remaining_budget = ctx
            .config
            .limits
            .max_task_steps
            .saturating_sub(global_step_counter);
        let proposals: Vec<ToolProposal> = inf_resp
            .tool_proposals
            .into_iter()
            .take(remaining_budget)
            .collect();

        if proposals.is_empty()
            || prev_proposals
                .as_ref()
                .is_some_and(|prev| prev == &proposals)
        {
            if executed_any_tool {
                let _ = transition_and_persist(
                    &ctx,
                    &task_id,
                    TaskState::Completed,
                    None,
                    "verified tool execution complete",
                )
                .await;
            } else {
                let _ = transition_and_persist(
                    &ctx,
                    &task_id,
                    TaskState::Failed,
                    None,
                    "step budget exhausted before executing any tool",
                )
                .await;
            }
            return;
        }
        prev_proposals = Some(proposals.clone());

        let mut steps = Vec::with_capacity(proposals.len());
        for (idx, prop) in proposals.iter().enumerate() {
            global_step_counter += 1;
            let Ok(step_id) = PlanStepId::new(format!("step-{global_step_counter}")) else {
                continue;
            };
            let depends_on = if idx == 0 {
                Vec::new()
            } else if let Ok(prev_id) = PlanStepId::new(format!("step-{}", global_step_counter - 1))
            {
                vec![prev_id]
            } else {
                Vec::new()
            };
            steps.push(PlanStep {
                id: step_id,
                description: format!("Execute {}", prop.tool_name),
                tool_name: prop.tool_name.clone(),
                depends_on,
                expected_outcome: format!("Verified outcome for {}", prop.tool_name),
                timeout_secs: ctx.config.limits.default_tool_timeout_secs,
            });
        }

        let plan = TaskPlan {
            schema_version: CONTRACT_SCHEMA_VERSION,
            task_id: task_id.clone(),
            goal: objective.clone(),
            steps,
        };

        if iteration == 0 && !attach_plan_and_persist(&ctx, &task_id, &plan).await {
            return;
        }

        // 4. Execute each planned step through PolicyEngine -> GuestToolExecutor
        let total_steps = plan.steps.len();
        let can_continue_reasoning = iteration + 1 < MAX_REASONING_ITERATIONS
            && global_step_counter < ctx.config.limits.max_task_steps;
        let mut observation_notes = Vec::with_capacity(total_steps);

        for (idx, (step, proposal)) in plan.steps.iter().zip(proposals.iter()).enumerate() {
            let has_more_steps = (idx + 1 < total_steps) || can_continue_reasoning;
            let step_result = loop {
                if is_task_cancelled(&ctx.active_tasks, &task_id) {
                    return;
                }
                if !transition_and_persist(
                    &ctx,
                    &task_id,
                    TaskState::Validating,
                    Some(step.id.clone()),
                    &format!("validating step {}", step.id),
                )
                .await
                {
                    return;
                }

                let Some((mut record, policy_ctx, backend, cancel, approval_notify, prev_len)) =
                    snapshot_active_task(&ctx.active_tasks, &task_id)
                else {
                    return;
                };

                let rt = tokio::runtime::Handle::current();
                let obs_timeout = Duration::from_secs(ctx.config.limits.default_tool_timeout_secs);
                let max_shot = ctx.config.limits.max_screenshot_bytes;
                let step_id = step.id.clone();
                let prop_clone = proposal.clone();
                let now = epoch_secs();

                let Ok((updated_record, outcome_res, shot)) =
                    tokio::task::spawn_blocking(move || {
                        let mut dispatcher =
                            ComposedToolDispatcher::new(rt, backend, cancel, obs_timeout, max_shot);
                        let res = record.evaluate_and_dispatch_step_at(
                            &policy_ctx,
                            &step_id,
                            &prop_clone,
                            now,
                            &mut dispatcher,
                        );
                        let shot = dispatcher.take_screenshot();
                        (record, res, shot)
                    })
                    .await
                else {
                    return;
                };

                let Ok(outcome) = outcome_res else {
                    let _ = transition_and_persist(
                        &ctx,
                        &task_id,
                        TaskState::Failed,
                        Some(step.id.clone()),
                        "step dispatch error",
                    )
                    .await;
                    return;
                };

                sync_record_to_storage(&ctx, &task_id, updated_record, prev_len).await;

                if let Some(img) = shot {
                    let art_seq = ctx.artifact_seq.fetch_add(1, Ordering::Relaxed);
                    let _ = persist_screenshot_artifact(
                        &ctx.config.storage.artifact_dir,
                        &ctx.storage,
                        &ctx.events_tx,
                        &task_id,
                        Some(&step.id),
                        &img,
                        art_seq,
                    )
                    .await;
                }

                match outcome {
                    StepDispatchOutcome::Observing(result) => {
                        record_tool_invocation_and_broadcast(&ctx, &task_id, &result).await;
                        if !verify_and_advance(&ctx, &task_id, &step.id, &result, has_more_steps)
                            .await
                        {
                            return;
                        }
                        break result;
                    }
                    StepDispatchOutcome::AwaitingApproval(approval_req) => {
                        let _ = ctx
                            .storage
                            .approvals
                            .record_pending_approval(&approval_req)
                            .await;
                        let _ = ctx
                            .events_tx
                            .send(ControlRoomEvent::ApprovalRequested(approval_req));

                        // Park without holding any locks until submit_approval or cancel wakes us.
                        approval_notify.notified().await;
                        if is_task_cancelled(&ctx.active_tasks, &task_id) {
                            return;
                        }

                        // Check post-approval state recorded by submit_approval.
                        let Some((rec_after, _, _, _, _, _)) =
                            snapshot_active_task(&ctx.active_tasks, &task_id)
                        else {
                            return;
                        };
                        if rec_after.state() == TaskState::Observing {
                            let recorded_inv = ctx
                                .storage
                                .tasks
                                .list_tool_invocations(&task_id)
                                .await
                                .ok()
                                .and_then(|list| {
                                    list.into_iter().rfind(|inv| inv.result.step_id == step.id)
                                });
                            let Some(real_inv) = recorded_inv else {
                                let _ = transition_and_persist(
                                    &ctx,
                                    &task_id,
                                    TaskState::Failed,
                                    Some(step.id.clone()),
                                    "missing persisted tool invocation record after approval",
                                )
                                .await;
                                return;
                            };
                            if !verify_and_advance(
                                &ctx,
                                &task_id,
                                &step.id,
                                &real_inv.result,
                                has_more_steps,
                            )
                            .await
                            {
                                return;
                            }
                            break real_inv.result;
                        } else if rec_after.state().is_terminal() {
                            return;
                        }
                    }
                    StepDispatchOutcome::RetryScheduled { result, .. } => {
                        record_tool_invocation_and_broadcast(&ctx, &task_id, &result).await;
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                    StepDispatchOutcome::Failed(result) => {
                        record_tool_invocation_and_broadcast(&ctx, &task_id, &result).await;
                        return;
                    }
                    StepDispatchOutcome::Blocked { .. }
                    | StepDispatchOutcome::Cancelled
                    | StepDispatchOutcome::TimedOut => {
                        return;
                    }
                }
            };
            executed_any_tool = true;
            observation_notes.push(format!(
                "Step {} ({}) -> {:?}: {}",
                step.id,
                step_result.tool_name,
                step_result.status,
                redact_secrets(&step_result.summary)
            ));
        }

        if !can_continue_reasoning {
            return;
        }
        messages.push(InferenceMessage::text(
            InferenceRole::User,
            format!(
                "Observed guest execution results:\n{}\nPropose the next bounded tool call or reply without tool calls if the objective is complete.",
                observation_notes.join("\n")
            ),
        ));
    }
}

fn is_task_cancelled(
    active_tasks: &Arc<Mutex<BTreeMap<String, ActiveTaskEntry>>>,
    task_id: &TaskId,
) -> bool {
    active_tasks
        .lock()
        .ok()
        .and_then(|g| g.get(task_id.as_str()).map(|e| e.cancel.is_cancelled()))
        .unwrap_or(true)
}

type TaskSnapshot = (
    TaskRecord,
    PolicyContext,
    Arc<VmGuestRuntimeBackend>,
    CancellationToken,
    Arc<Notify>,
    usize,
);

fn snapshot_active_task(
    active_tasks: &Arc<Mutex<BTreeMap<String, ActiveTaskEntry>>>,
    task_id: &TaskId,
) -> Option<TaskSnapshot> {
    let guard = active_tasks.lock().ok()?;
    let entry = guard.get(task_id.as_str())?;
    Some((
        entry.record.clone(),
        entry.policy_context.clone(),
        Arc::clone(&entry.backend),
        entry.cancel.clone(),
        Arc::clone(&entry.approval_notify),
        entry.persisted_audit_count,
    ))
}

async fn transition_and_persist(
    ctx: &TaskRunnerContext,
    task_id: &TaskId,
    next: TaskState,
    step_id: Option<PlanStepId>,
    reason: &str,
) -> bool {
    let (prev, new_state, plan, new_events, new_audit_len) = {
        let Ok(mut guard) = ctx.active_tasks.lock() else {
            return false;
        };
        let Some(entry) = guard.get_mut(task_id.as_str()) else {
            return false;
        };
        let prev = entry.record.state();
        if entry.record.transition(next, step_id, reason).is_err() {
            return false;
        }
        let prev_len = entry.persisted_audit_count;
        let all = entry.record.audit_log();
        let delta = if prev_len <= all.len() {
            all[prev_len..].to_vec()
        } else {
            Vec::new()
        };
        (
            prev,
            entry.record.state(),
            entry.record.plan().cloned(),
            delta,
            all.len(),
        )
    };

    if ctx
        .storage
        .tasks
        .update_task_state_and_audit(task_id, new_state, plan.as_ref(), &new_events)
        .await
        .is_err()
    {
        return false;
    }

    if let Ok(mut guard) = ctx.active_tasks.lock()
        && let Some(entry) = guard.get_mut(task_id.as_str())
    {
        entry.persisted_audit_count = new_audit_len;
    }

    let _ = ctx.events_tx.send(ControlRoomEvent::TaskStateChanged {
        task_id: task_id.clone(),
        previous: prev,
        current: new_state,
    });
    for ev in new_events {
        let _ = ctx.events_tx.send(ControlRoomEvent::AuditEventAppended(ev));
    }
    true
}

async fn attach_plan_and_persist(
    ctx: &TaskRunnerContext,
    task_id: &TaskId,
    plan: &TaskPlan,
) -> bool {
    {
        let Ok(mut guard) = ctx.active_tasks.lock() else {
            return false;
        };
        let Some(entry) = guard.get_mut(task_id.as_str()) else {
            return false;
        };
        if entry.record.attach_plan(plan.clone()).is_err() {
            return false;
        }
    }

    if ctx
        .storage
        .tasks
        .update_task_state_and_audit(task_id, TaskState::Planning, Some(plan), &[])
        .await
        .is_err()
    {
        return false;
    }

    let _ = ctx.events_tx.send(ControlRoomEvent::PlanAttached {
        task_id: task_id.clone(),
        plan: plan.clone(),
    });
    true
}

async fn persist_delta_transitions(
    storage: &StorageBundle,
    task_id: &TaskId,
    plan: Option<&TaskPlan>,
    delta: &[TaskAuditEvent],
) -> Result<(), StorageError> {
    let mut start = 0usize;
    let mut attached_plan = plan;
    for (idx, ev) in delta.iter().enumerate() {
        if ev.kind == TaskAuditEventKind::StateTransition {
            let chunk = &delta[start..=idx];
            storage
                .tasks
                .update_task_state_and_audit(task_id, ev.state, attached_plan, chunk)
                .await?;
            attached_plan = None;
            start = idx + 1;
        }
    }
    if start < delta.len() {
        storage
            .audits
            .append_events(task_id, &delta[start..])
            .await?;
    }
    Ok(())
}

async fn sync_record_to_storage(
    ctx: &TaskRunnerContext,
    task_id: &TaskId,
    updated: TaskRecord,
    prev_len: usize,
) {
    let (prev_state, new_state, plan, delta, new_audit_len) = {
        let Ok(mut guard) = ctx.active_tasks.lock() else {
            return;
        };
        let Some(entry) = guard.get_mut(task_id.as_str()) else {
            return;
        };
        let prev = entry.record.state();
        let (all_len, delta) = {
            let all = updated.audit_log();
            let d = if prev_len <= all.len() {
                all[prev_len..].to_vec()
            } else {
                Vec::new()
            };
            (all.len(), d)
        };
        let new_state = updated.state();
        let plan = updated.plan().cloned();
        entry.record = updated;
        (prev, new_state, plan, delta, all_len)
    };

    if persist_delta_transitions(&ctx.storage, task_id, plan.as_ref(), &delta)
        .await
        .is_ok()
        && let Ok(mut guard) = ctx.active_tasks.lock()
        && let Some(entry) = guard.get_mut(task_id.as_str())
    {
        entry.persisted_audit_count = new_audit_len;
    }
    if prev_state != new_state {
        let _ = ctx.events_tx.send(ControlRoomEvent::TaskStateChanged {
            task_id: task_id.clone(),
            previous: prev_state,
            current: new_state,
        });
    }
    for ev in delta {
        let _ = ctx.events_tx.send(ControlRoomEvent::AuditEventAppended(ev));
    }
}

async fn verify_and_advance(
    ctx: &TaskRunnerContext,
    task_id: &TaskId,
    step_id: &PlanStepId,
    result: &ToolExecutionResult,
    has_more_steps: bool,
) -> bool {
    let observed_ok = result.status == ToolExecutionStatus::Succeeded;
    let summary = redact_secrets(&result.summary);
    let (prev, new_state, plan, delta, new_audit_len) = {
        let Ok(mut guard) = ctx.active_tasks.lock() else {
            return false;
        };
        let Some(entry) = guard.get_mut(task_id.as_str()) else {
            return false;
        };
        let prev = entry.record.state();
        if entry
            .record
            .record_observation_and_verify(step_id, observed_ok, summary, has_more_steps)
            .is_err()
        {
            return false;
        }
        let prev_len = entry.persisted_audit_count;
        let all = entry.record.audit_log();
        let delta = if prev_len <= all.len() {
            all[prev_len..].to_vec()
        } else {
            Vec::new()
        };
        (
            prev,
            entry.record.state(),
            entry.record.plan().cloned(),
            delta,
            all.len(),
        )
    };

    if persist_delta_transitions(&ctx.storage, task_id, plan.as_ref(), &delta)
        .await
        .is_err()
    {
        return false;
    }
    if let Ok(mut guard) = ctx.active_tasks.lock()
        && let Some(entry) = guard.get_mut(task_id.as_str())
    {
        entry.persisted_audit_count = new_audit_len;
    }
    let _ = ctx.events_tx.send(ControlRoomEvent::TaskStateChanged {
        task_id: task_id.clone(),
        previous: prev,
        current: new_state,
    });
    for ev in delta {
        let _ = ctx.events_tx.send(ControlRoomEvent::AuditEventAppended(ev));
    }
    observed_ok
}

async fn record_tool_invocation_and_broadcast(
    ctx: &TaskRunnerContext,
    task_id: &TaskId,
    result: &ToolExecutionResult,
) {
    let inv_id = format!(
        "inv-{}-{}",
        epoch_secs(),
        ctx.invocation_seq.fetch_add(1, Ordering::Relaxed)
    );
    let inv = ToolInvocationRecord {
        invocation_id: inv_id,
        task_id: task_id.clone(),
        result: result.clone(),
        recorded_at_epoch_secs: epoch_secs(),
    };
    if let Err(err) = ctx.storage.tasks.record_tool_invocation(&inv).await {
        warn!(task_id = %task_id, error = %err, "failed to persist tool invocation record");
    }
    let _ = ctx.events_tx.send(ControlRoomEvent::ToolStepCompleted {
        task_id: task_id.clone(),
        result: result.clone(),
    });
}

async fn persist_screenshot_artifact(
    artifact_dir: &Path,
    storage: &StorageBundle,
    events_tx: &broadcast::Sender<ControlRoomEvent>,
    task_id: &TaskId,
    step_id: Option<&PlanStepId>,
    img: &ImageInput,
    seq: u64,
) -> Result<(), ApiError> {
    let ext = match img.format {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg => "jpg",
        ImageFormat::Webp => "webp",
    };
    let media_type = match img.format {
        ImageFormat::Png => "image/png",
        ImageFormat::Jpeg => "image/jpeg",
        ImageFormat::Webp => "image/webp",
    };
    let artifact_id = ArtifactId::new(format!("art-{seq}")).map_err(map_storage_err)?;
    let relative_path = format!("{}/{}.{ext}", task_id.as_str(), artifact_id.as_str());
    let full_path = artifact_dir.join(&relative_path);
    if let Some(parent) = full_path.parent() {
        std::fs::create_dir_all(parent).map_err(|_| ApiError::Internal)?;
    }
    std::fs::write(&full_path, &img.bytes).map_err(|_| ApiError::Internal)?;

    let hash = ContentHash::from_bytes(&img.bytes);
    let hex_only = hash.as_str().trim_start_matches("sha256:");
    let sha256_hex = Sha256Hex::new(hex_only).map_err(map_storage_err)?;
    let meta = ArtifactMetadata {
        artifact_id,
        task_id: task_id.clone(),
        step_id: step_id.cloned(),
        kind: ArtifactKind::Screenshot,
        relative_path,
        media_type: media_type.to_string(),
        sha256_hex,
        byte_len: u64::try_from(img.bytes.len()).unwrap_or(u64::MAX),
        created_at_epoch_secs: epoch_secs(),
    };
    storage
        .artifacts
        .register_artifact(&meta)
        .await
        .map_err(map_storage_err)?;
    let _ = events_tx.send(ControlRoomEvent::ArtifactAvailable {
        task_id: task_id.clone(),
        artifact: ArtifactSummary::from(&meta),
    });
    debug!(task_id = %task_id, artifact_id = %meta.artifact_id, "persisted screenshot artifact");
    Ok(())
}

fn map_storage_err(err: StorageError) -> ApiError {
    match err {
        StorageError::NotFound { entity, .. } => ApiError::NotFound { resource: entity },
        StorageError::Conflict { message } => ApiError::Conflict { message },
        StorageError::InvalidData { message } => ApiError::InvalidRequest { message },
        StorageError::NotImplemented { feature } => ApiError::ServiceUnavailable {
            message: format!("storage backend unavailable: {feature}"),
        },
        StorageError::ForeignKeyViolation { .. }
        | StorageError::Serialization { .. }
        | StorageError::Backend { .. } => ApiError::Internal,
    }
}

fn epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ApplicationRuntime;
    use rusted_inference::{InferenceEngineConfig, MockInferenceEngine};
    use rusted_types::{
        DEFAULT_MAX_DECODED_IMAGE_BYTES, DEFAULT_MAX_IMAGE_DIMENSION,
        DEFAULT_STREAM_CHANNEL_CAPACITY, InferenceBackendKind, RawToolCallProposal,
        SamplingProfile,
    };
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(label: &str) -> Result<Self, Box<dyn std::error::Error>> {
            static SEQ: AtomicU64 = AtomicU64::new(1);
            let seq = SEQ.fetch_add(1, AtomicOrdering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "rusted-app-orch-test-{}-{}-{seq}",
                std::process::id(),
                label
            ));
            std::fs::create_dir_all(&dir)?;
            Ok(Self { path: dir })
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    struct FakeGuestClient {
        egress: VmNetworkEgressState,
        mutate_workspace_on_transfer: bool,
        active_calls: AtomicUsize,
        max_observed_calls: AtomicUsize,
        delay: Duration,
    }

    impl FakeGuestClient {
        fn new() -> Self {
            Self {
                egress: VmNetworkEgressState::Disabled,
                mutate_workspace_on_transfer: false,
                active_calls: AtomicUsize::new(0),
                max_observed_calls: AtomicUsize::new(0),
                delay: Duration::ZERO,
            }
        }

        fn record_concurrency_enter(&self) {
            let cur = self.active_calls.fetch_add(1, AtomicOrdering::SeqCst) + 1;
            let _ = self
                .max_observed_calls
                .fetch_max(cur, AtomicOrdering::SeqCst);
        }

        fn record_concurrency_exit(&self) {
            self.active_calls.fetch_sub(1, AtomicOrdering::SeqCst);
        }
    }

    impl GuestRuntimeClient for FakeGuestClient {
        fn capture_screenshot(
            &self,
            _max_bytes: usize,
            _timeout: Duration,
        ) -> VmFuture<'_, Result<ImageInput, VmError>> {
            self.record_concurrency_enter();
            let delay = self.delay;
            Box::pin(async move {
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                self.record_concurrency_exit();
                Ok(ImageInput {
                    format: ImageFormat::Png,
                    bytes: vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A],
                })
            })
        }

        fn send_gui_action(
            &self,
            _action: &VmGuiAction,
            _timeout: Duration,
        ) -> VmFuture<'_, Result<(), VmError>> {
            Box::pin(async { Ok(()) })
        }

        fn exec_guest_command(
            &self,
            _req: &VmGuestExecRequest,
            _timeout: Duration,
        ) -> VmFuture<'_, Result<rusted_vm::GuestExecResponse, VmError>> {
            Box::pin(async {
                Ok(rusted_vm::GuestExecResponse {
                    exit_code: 0,
                    stdout: "ok".to_string(),
                    stderr: String::new(),
                    truncated: false,
                })
            })
        }

        fn transfer_to_guest(
            &self,
            _staging_dir: &Path,
            _guest_dest: &str,
            _timeout: Duration,
        ) -> VmFuture<'_, Result<(), VmError>> {
            Box::pin(async { Ok(()) })
        }

        fn transfer_from_guest(
            &self,
            _guest_src: &str,
            return_dir: &Path,
            _timeout: Duration,
        ) -> VmFuture<'_, Result<(), VmError>> {
            let mutate = self.mutate_workspace_on_transfer;
            let target = return_dir.to_path_buf();
            Box::pin(async move {
                if mutate {
                    std::fs::write(target.join("notes.txt"), b"updated-in-guest").map_err(
                        |err| VmError::QmpProtocol {
                            detail: format!("fake transfer_from_guest write failed: {err}"),
                        },
                    )?;
                }
                Ok(())
            })
        }

        fn egress_state(&self) -> VmNetworkEgressState {
            self.egress.clone()
        }
    }

    fn test_config(root: &Path) -> AppConfig {
        let mut cfg = AppConfig::default();
        cfg.workspace.staging_dir = root.join("staging");
        cfg.workspace.backup_dir = root.join("backups");
        cfg.storage.database_path = root.join("db.sqlite3");
        cfg.storage.artifact_dir = root.join("artifacts");
        cfg.vm.runtime_dir = root.join("vm-runtime");
        cfg.vm.overlay_image_path = root.join("vm-runtime/overlay.qcow2");
        cfg.vm.qmp_socket_path = root.join("vm-runtime/qmp.sock");
        cfg.limits.max_concurrent_tasks = 1;
        cfg
    }

    fn test_inference_config() -> InferenceEngineConfig {
        InferenceEngineConfig {
            model_path: PathBuf::from("models/test.gguf"),
            mmproj_path: PathBuf::from("models/mmproj.gguf"),
            tokenizer_dir: PathBuf::from("models/metadata"),
            backend: InferenceBackendKind::Cpu,
            context_length: 8192,
            max_image_bytes: 1024 * 1024,
            max_image_dimension: DEFAULT_MAX_IMAGE_DIMENSION,
            max_decoded_image_bytes: DEFAULT_MAX_DECODED_IMAGE_BYTES,
            stream_channel_capacity: DEFAULT_STREAM_CHANNEL_CAPACITY,
            default_timeout_secs: 60,
            default_sampling: SamplingProfile::default(),
            max_num_seqs: 1,
            gpu_layers: None,
        }
    }

    #[tokio::test]
    async fn end_to_end_task_preserves_task_id_and_transactional_audit_consistency()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = TempDirGuard::new("e2e-audit")?;
        let cfg = test_config(dir.path());
        let engine = Arc::new(
            MockInferenceEngine::new(test_inference_config(), "")
                .with_canned_tool_calls(vec![RawToolCallProposal::new("guest_screenshot", "{}")]),
        );
        let guest = Arc::new(FakeGuestClient::new());
        let storage = StorageBundle::in_memory();
        let runtime =
            ApplicationRuntime::start_with_deps(cfg, engine, guest, storage.clone(), true).await?;

        let mut events_rx = runtime.service().subscribe_events(None)?;
        let created = runtime
            .service()
            .submit_task(SubmitTaskRequest {
                objective: "Capture guest desktop screenshot".to_string(),
                workspace_grant_id: None,
                workspace_mode: None,
            })
            .await?;

        // Wait for terminal Completed state.
        let mut saw_completed = false;
        for _ in 0..32 {
            let ev = tokio::time::timeout(Duration::from_secs(2), events_rx.recv()).await??;
            if let ControlRoomEvent::TaskStateChanged {
                task_id,
                current: TaskState::Completed,
                ..
            } = ev
                && task_id == created.task_id
            {
                saw_completed = true;
                break;
            }
        }
        assert!(saw_completed, "task did not reach Completed state");

        let detail = runtime.service().get_task_detail(&created.task_id).await?;
        assert_eq!(detail.summary.task_id, created.task_id);
        assert_eq!(detail.summary.state, TaskState::Completed);
        assert!(!detail.audit_events.is_empty());
        assert_eq!(detail.artifacts.len(), 1);
        assert_eq!(detail.artifacts[0].task_id, created.task_id);

        // Verify monotonic audit sequence and matching task_id across every event.
        for (idx, ev) in detail.audit_events.iter().enumerate() {
            assert_eq!(ev.task_id, created.task_id);
            assert_eq!(ev.sequence, (idx + 1) as u64);
        }

        let artifact = runtime
            .service()
            .get_artifact(&created.task_id, &detail.artifacts[0].artifact_id)
            .await?;
        assert_eq!(artifact.summary.task_id, created.task_id);
        assert!(!artifact.bytes.is_empty());

        runtime.shutdown().await?;
        Ok(())
    }

    #[tokio::test]
    async fn approval_gated_workspace_copy_back_requires_human_approval()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = TempDirGuard::new("copyback")?;
        let host_ws = dir.path().join("host-ws");
        std::fs::create_dir_all(&host_ws)?;
        std::fs::write(host_ws.join("notes.txt"), b"initial-host")?;

        let cfg = test_config(dir.path());
        let engine = Arc::new(
            MockInferenceEngine::new(test_inference_config(), "").with_canned_tool_calls(vec![
                RawToolCallProposal::new("workspace_stage", r#"{"path":"notes.txt"}"#),
                RawToolCallProposal::new("workspace_copy_back", r#"{"path":"notes.txt"}"#),
            ]),
        );
        let mut fake_guest = FakeGuestClient::new();
        fake_guest.mutate_workspace_on_transfer = true;
        let guest = Arc::new(fake_guest);
        let storage = StorageBundle::in_memory();
        let runtime =
            ApplicationRuntime::start_with_deps(cfg, engine, guest, storage, true).await?;

        let grant_id = GrantId::new("ws-1")?;
        runtime.service().register_grant(WorkspaceGrantTemplate {
            grant_id: grant_id.clone(),
            canonical_host_root: CanonicalHostDir::new(&host_ws)?,
            mode: WorkspaceAccessMode::ReadWriteStaged,
            include_globs: Vec::new(),
            exclude_globs: Vec::new(),
            limits: StagingLimits::default(),
        })?;

        let mut events_rx = runtime.service().subscribe_events(None)?;
        let created = runtime
            .service()
            .submit_task(SubmitTaskRequest {
                objective: "Stage and copy back notes.txt".to_string(),
                workspace_grant_id: Some(grant_id),
                workspace_mode: Some(WorkspaceAccessMode::ReadWriteStaged),
            })
            .await?;

        let mut approval_step_id = None;
        for _ in 0..32 {
            let ev = tokio::time::timeout(Duration::from_secs(2), events_rx.recv()).await??;
            if let ControlRoomEvent::ApprovalRequested(req) = ev
                && req.task_id == created.task_id
            {
                approval_step_id = Some(req.step_id);
                break;
            }
        }
        let step_id = approval_step_id.ok_or("expected ApprovalRequested event")?;

        // Host file must still be untouched before human approval.
        assert_eq!(
            std::fs::read_to_string(host_ws.join("notes.txt"))?,
            "initial-host"
        );

        let _ = runtime
            .service()
            .submit_approval(SubmitApprovalRequest {
                task_id: created.task_id.clone(),
                step_id,
                decision: rusted_types::ApprovalDecision::Approved,
                reviewer_note: Some("approved copy-back".to_string()),
            })
            .await?;

        let mut completed = false;
        for _ in 0..32 {
            let ev = tokio::time::timeout(Duration::from_secs(2), events_rx.recv()).await??;
            if let ControlRoomEvent::TaskStateChanged {
                task_id,
                current: TaskState::Completed,
                ..
            } = ev
                && task_id == created.task_id
            {
                completed = true;
                break;
            }
        }
        assert!(completed, "expected task to complete after approval");
        assert_eq!(
            std::fs::read_to_string(host_ws.join("notes.txt"))?,
            "updated-in-guest"
        );

        runtime.shutdown().await?;
        Ok(())
    }

    #[tokio::test]
    async fn bounded_concurrency_limits_in_flight_tasks() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir = TempDirGuard::new("concurrency")?;
        let mut cfg = test_config(dir.path());
        cfg.limits.max_concurrent_tasks = 1;

        let engine = Arc::new(
            MockInferenceEngine::new(test_inference_config(), "")
                .with_canned_tool_calls(vec![RawToolCallProposal::new("guest_screenshot", "{}")]),
        );
        let mut fake_guest = FakeGuestClient::new();
        fake_guest.delay = Duration::from_millis(60);
        let guest = Arc::new(fake_guest);
        let guest_ref = Arc::clone(&guest);

        let runtime = ApplicationRuntime::start_with_deps(
            cfg,
            engine,
            guest,
            StorageBundle::in_memory(),
            true,
        )
        .await?;

        let mut rx = runtime.service().subscribe_events(None)?;
        let t1 = runtime
            .service()
            .submit_task(SubmitTaskRequest {
                objective: "Task 1".to_string(),
                workspace_grant_id: None,
                workspace_mode: None,
            })
            .await?;
        let t2 = runtime
            .service()
            .submit_task(SubmitTaskRequest {
                objective: "Task 2".to_string(),
                workspace_grant_id: None,
                workspace_mode: None,
            })
            .await?;

        let mut completed_count = 0usize;
        for _ in 0..64 {
            let ev = tokio::time::timeout(Duration::from_secs(3), rx.recv()).await??;
            if let ControlRoomEvent::TaskStateChanged {
                task_id,
                current: TaskState::Completed,
                ..
            } = ev
                && (task_id == t1.task_id || task_id == t2.task_id)
            {
                completed_count += 1;
                if completed_count == 2 {
                    break;
                }
            }
        }
        assert_eq!(completed_count, 2);
        assert!(
            guest_ref.max_observed_calls.load(AtomicOrdering::SeqCst) <= 1,
            "concurrency exceeded max_concurrent_tasks = 1"
        );

        runtime.shutdown().await?;
        Ok(())
    }

    #[tokio::test]
    async fn cancel_task_cancels_pending_approval_and_persists_state()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = TempDirGuard::new("cancel")?;
        let cfg = test_config(dir.path());
        let engine = Arc::new(
            MockInferenceEngine::new(test_inference_config(), "").with_canned_tool_calls(vec![
                RawToolCallProposal::new("guest_shell", r#"{"command":"ls"}"#),
            ]),
        );
        let guest = Arc::new(FakeGuestClient::new());
        let runtime = ApplicationRuntime::start_with_deps(
            cfg,
            engine,
            guest,
            StorageBundle::in_memory(),
            true,
        )
        .await?;

        let mut rx = runtime.service().subscribe_events(None)?;
        let created = runtime
            .service()
            .submit_task(SubmitTaskRequest {
                objective: "Run ls and cancel".to_string(),
                workspace_grant_id: None,
                workspace_mode: None,
            })
            .await?;

        for _ in 0..32 {
            let ev = tokio::time::timeout(Duration::from_secs(2), rx.recv()).await??;
            if matches!(ev, ControlRoomEvent::ApprovalRequested(_)) {
                break;
            }
        }

        let cancelled = runtime.service().cancel_task(&created.task_id).await?;
        assert_eq!(cancelled.state, TaskState::Cancelled);

        let detail = runtime.service().get_task_detail(&created.task_id).await?;
        assert_eq!(detail.summary.state, TaskState::Cancelled);
        runtime.shutdown().await?;
        Ok(())
    }

    #[tokio::test]
    async fn startup_recovery_reconciles_interrupted_non_terminal_tasks()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = TempDirGuard::new("recovery")?;
        let cfg = test_config(dir.path());
        let store = Arc::new(InMemoryTaskStore::new());
        let storage = StorageBundle::from_store(Arc::clone(&store));

        let fp = RuntimeFingerprint {
            model_id: "gemma4".to_string(),
            sampling_profile_id: "gemma4-balanced-v1".to_string(),
            vm_profile_id: "rusted-guest-0".to_string(),
        };

        for (id, state) in [
            ("rec-queued", TaskState::Queued),
            ("rec-exec", TaskState::Executing),
            ("rec-appr", TaskState::AwaitingApproval),
        ] {
            let tid = TaskId::new(id)?;
            storage
                .tasks
                .create_task(&PersistedTask {
                    task_id: tid,
                    objective: format!("Interrupted {id}"),
                    state,
                    plan: None,
                    workspace_grant_id: None,
                    created_at_epoch_secs: 1_700_000_000,
                    updated_at_epoch_secs: 1_700_000_000,
                    terminal_summary: None,
                    runtime_fingerprint: fp.clone(),
                })
                .await?;
        }

        let engine = Arc::new(MockInferenceEngine::new(test_inference_config(), "ok"));
        let guest = Arc::new(FakeGuestClient::new());
        let runtime =
            ApplicationRuntime::start_with_deps(cfg, engine, guest, storage.clone(), true).await?;

        let q = storage
            .tasks
            .get_task(&TaskId::new("rec-queued")?)
            .await?
            .ok_or("missing rec-queued")?;
        let e = storage
            .tasks
            .get_task(&TaskId::new("rec-exec")?)
            .await?
            .ok_or("missing rec-exec")?;
        let a = storage
            .tasks
            .get_task(&TaskId::new("rec-appr")?)
            .await?
            .ok_or("missing rec-appr")?;

        assert_eq!(q.state, TaskState::Cancelled);
        assert_eq!(e.state, TaskState::Failed);
        assert_eq!(a.state, TaskState::TimedOut);

        let recs = storage
            .tasks
            .list_recovery_records(&TaskId::new("rec-exec")?)
            .await?;
        assert_eq!(recs.len(), 1);
        assert!(recs[0].reconciled);

        runtime.shutdown().await?;
        Ok(())
    }
}
