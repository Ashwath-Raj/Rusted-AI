//! Typed guest tool registry and policy-gated adapters for `rusted-tools`.
//!
//! **Target milestone:** M4 — Computer tool runtime.
//! **Owns:** Typed guest tool schemas, bounded argument/output validation, and
//! policy-gated execution adapters for guest shell/filesystem/GUI/network/workspace actions.
//! **Must not own:** Unrestricted host filesystem, host shell, or policy bypass.

pub mod backend;
pub mod browser;
pub mod error;
pub mod executor;
pub mod project;
pub mod schema;
pub mod vm_backend;
pub mod workbook;

pub use backend::{
    BoxFuture, GuestExecRequest, GuestExecResponse, GuestNetworkExecRequest, GuestNetworkResponse,
    GuestRuntimeBackend, GuestWriteReceipt, NetworkEgressState, WorkspaceTransferReceipt,
};
pub use browser::{
    BrowserAccessibilitySnapshot, BrowserCandidateResult, BrowserElementRef, BrowserInteraction,
    BrowserPageMetadata, BrowserRuntime, BrowserRuntimeError, BrowserSearchEvidence,
    BrowserSearchSession, BrowserSessionMode, UntrustedPageText, VmBrowserRuntime,
    classify_page_metadata_error, extract_candidate_results,
};
pub use error::ToolError;
pub use executor::{
    CancellationToken, DEFAULT_OBSERVATION_TIMEOUT_SECS, GuestToolExecutor, ToolExecutionOutcome,
};
use rusted_types::ScaffoldDescriptor;
pub use schema::{
    BoundedString, DEFAULT_MAX_FS_READ_BYTES, DEFAULT_MAX_NETWORK_RESPONSE_BYTES,
    DEFAULT_MAX_SCREENSHOT_BYTES, DEFAULT_TOOL_TIMEOUT_SECS, GuestFileContents, GuestRelativePath,
    GuestToolRequest, GuiAction, HttpMethod, ImageSearchProvider, MAX_FS_READ_BYTES,
    MAX_FS_WRITE_BYTES, MAX_GUI_COORD, MAX_GUI_KEY_LEN, MAX_GUI_TEXT_LEN,
    MAX_NETWORK_RESPONSE_BYTES, MAX_PATH_LEN, MAX_SCREENSHOT_BYTES, MAX_SEARCH_QUERY_LEN,
    MAX_SHELL_ARG_LEN, MAX_SHELL_ARGS, MAX_SHELL_COMMAND_LEN, MAX_SHELL_OUTPUT_BYTES,
    MAX_TOOL_TIMEOUT_SECS, MAX_URL_LEN, MouseButton, ValidatedHttpsUrl, WorkspaceRelativePath,
    build_image_search_url, validate_shell_executable,
};
pub use vm_backend::{
    DEFAULT_GUEST_WORKSPACE_ROOT, GuestManagementChannel, SshGuestManagementChannel,
    VmGuestRuntimeBackend, VmWorkspacePaths,
};

/// M0 scaffolding metadata for `rusted-tools` (preserved for workspace compatibility).
pub const SCAFFOLD: ScaffoldDescriptor = ScaffoldDescriptor {
    crate_name: "rusted-tools",
    target_milestone: "M4",
    responsibility: "Typed guest tool registry and shell/filesystem/GUI/browser adapters",
};

/// Architectural crate dependencies wired for `rusted-tools`.
pub const DEPENDENCY_SCAFFOLDS: &[ScaffoldDescriptor] =
    &[rusted_vm::SCAFFOLD, rusted_workspace::SCAFFOLD];

/// Returns the M0 scaffolding descriptor for `rusted-tools`.
#[must_use]
pub const fn scaffold_info() -> ScaffoldDescriptor {
    SCAFFOLD
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusted_policy::{AuthorizedToolCall, PolicyContext, PolicyDecision, PolicyEngine};
    use rusted_types::{
        ApprovalDecision, CONTRACT_SCHEMA_VERSION, Capability, ErrorCategory, ImageFormat,
        ImageInput, PlanStepId, TaskId, ToolExecutionStatus, ToolProposal,
    };
    use rusted_vm::VmError;
    use serde_json::json;
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    struct MockBackend {
        egress: NetworkEgressState,
        screenshot_result: Mutex<Result<ImageInput, VmError>>,
        screenshot_delay: Duration,
        screenshot_calls: AtomicUsize,
        gui_calls: AtomicUsize,
        shell_calls: AtomicUsize,
        commands: Mutex<Vec<GuestExecRequest>>,
        write_calls: AtomicUsize,
        read_bytes: Mutex<Vec<u8>>,
        shell_response: Mutex<GuestExecResponse>,
        shell_delay: Duration,
        network_response: Mutex<GuestNetworkResponse>,
    }

    impl MockBackend {
        fn new() -> Self {
            Self {
                egress: NetworkEgressState::Disabled,
                screenshot_result: Mutex::new(Ok(ImageInput {
                    format: ImageFormat::Png,
                    bytes: vec![0x89, 0x50, 0x4E, 0x47],
                })),
                screenshot_delay: Duration::ZERO,
                screenshot_calls: AtomicUsize::new(0),
                gui_calls: AtomicUsize::new(0),
                shell_calls: AtomicUsize::new(0),
                commands: Mutex::new(vec![]),
                write_calls: AtomicUsize::new(0),
                read_bytes: Mutex::new(b"hello from guest".to_vec()),
                shell_response: Mutex::new(GuestExecResponse {
                    exit_code: 0,
                    stdout: "ok".to_string(),
                    stderr: String::new(),
                    truncated: false,
                }),
                shell_delay: Duration::ZERO,
                network_response: Mutex::new(GuestNetworkResponse {
                    status_code: 200,
                    body: b"{\"ok\":true}".to_vec(),
                }),
            }
        }
    }

    impl GuestRuntimeBackend for MockBackend {
        fn capture_screenshot(
            &self,
            _max_bytes: usize,
            _timeout: Duration,
        ) -> BoxFuture<'_, Result<ImageInput, VmError>> {
            self.screenshot_calls.fetch_add(1, Ordering::SeqCst);
            let delay = self.screenshot_delay;
            let result = match self.screenshot_result.lock() {
                Ok(guard) => match &*guard {
                    Ok(img) => Ok(img.clone()),
                    Err(err) => Err(VmError::QmpProtocol {
                        detail: err.to_string(),
                    }),
                },
                Err(_) => Err(VmError::QmpProtocol {
                    detail: "mock lock poisoned".to_string(),
                }),
            };
            Box::pin(async move {
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                result
            })
        }

        fn send_gui_action(
            &self,
            _action: &GuiAction,
            _timeout: Duration,
        ) -> BoxFuture<'_, Result<(), VmError>> {
            self.gui_calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        }

        fn exec_guest_command(
            &self,
            req: &GuestExecRequest,
            _timeout: Duration,
        ) -> BoxFuture<'_, Result<GuestExecResponse, VmError>> {
            self.shell_calls.fetch_add(1, Ordering::SeqCst);
            if let Ok(mut calls) = self.commands.lock() {
                calls.push(req.clone());
            }
            let delay = self.shell_delay;
            let resp = match self.shell_response.lock() {
                Ok(guard) => Ok(guard.clone()),
                Err(_) => Err(VmError::QmpProtocol {
                    detail: "mock lock poisoned".to_string(),
                }),
            };
            Box::pin(async move {
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                resp
            })
        }

        fn read_guest_file(
            &self,
            _path: &GuestRelativePath,
            _max_bytes: usize,
            _timeout: Duration,
        ) -> BoxFuture<'_, Result<Vec<u8>, VmError>> {
            let data = match self.read_bytes.lock() {
                Ok(guard) => Ok(guard.clone()),
                Err(_) => Err(VmError::QmpProtocol {
                    detail: "mock lock poisoned".to_string(),
                }),
            };
            Box::pin(async move { data })
        }

        fn write_guest_file(
            &self,
            _path: &GuestRelativePath,
            contents: &[u8],
            create_parents: bool,
            _timeout: Duration,
        ) -> BoxFuture<'_, Result<GuestWriteReceipt, VmError>> {
            self.write_calls.fetch_add(1, Ordering::SeqCst);
            let len = contents.len();
            Box::pin(async move {
                Ok(GuestWriteReceipt {
                    bytes_written: len,
                    created_parents: create_parents,
                })
            })
        }

        fn network_request(
            &self,
            _req: &GuestNetworkExecRequest,
            _timeout: Duration,
        ) -> BoxFuture<'_, Result<GuestNetworkResponse, VmError>> {
            let resp = match self.network_response.lock() {
                Ok(guard) => Ok(guard.clone()),
                Err(_) => Err(VmError::QmpProtocol {
                    detail: "mock lock poisoned".to_string(),
                }),
            };
            Box::pin(async move { resp })
        }

        fn stage_workspace_path(
            &self,
            path: &WorkspaceRelativePath,
            _timeout: Duration,
        ) -> BoxFuture<'_, Result<WorkspaceTransferReceipt, VmError>> {
            let rel_path = path.clone();
            Box::pin(async move {
                Ok(WorkspaceTransferReceipt {
                    rel_path,
                    files_transferred: 1,
                    bytes_transferred: 64,
                    manifest_hash: "sha256:0000".to_string(),
                })
            })
        }

        fn copy_back_workspace_path(
            &self,
            path: &WorkspaceRelativePath,
            _timeout: Duration,
        ) -> BoxFuture<'_, Result<WorkspaceTransferReceipt, VmError>> {
            let rel_path = path.clone();
            Box::pin(async move {
                Ok(WorkspaceTransferReceipt {
                    rel_path,
                    files_transferred: 1,
                    bytes_transferred: 64,
                    manifest_hash: "sha256:1111".to_string(),
                })
            })
        }

        fn egress_state(&self) -> NetworkEgressState {
            self.egress.clone()
        }
    }

    fn make_proposal(tool_name: &str, pairs: Vec<(&str, serde_json::Value)>) -> ToolProposal {
        let mut arguments = BTreeMap::new();
        for (k, v) in pairs {
            arguments.insert(k.to_string(), v);
        }
        ToolProposal {
            schema_version: CONTRACT_SCHEMA_VERSION,
            tool_name: tool_name.to_string(),
            arguments,
        }
    }

    fn authorize_direct(
        context: &PolicyContext,
        proposal: &ToolProposal,
    ) -> Result<AuthorizedToolCall, Box<dyn std::error::Error>> {
        let task_id = TaskId::new("task-m4")?;
        let step_id = PlanStepId::new("step-1")?;
        match PolicyEngine::evaluate(context, &task_id, &step_id, proposal) {
            PolicyDecision::Authorized(call) => Ok(call),
            PolicyDecision::RequiresApproval {
                request,
                classification,
            } => {
                let mut consumed = BTreeSet::new();
                let call = PolicyEngine::apply_approval(
                    &request,
                    &task_id,
                    &step_id,
                    classification,
                    proposal.clone(),
                    ApprovalDecision::Approved,
                    0,
                    &mut consumed,
                )?;
                Ok(call)
            }
            PolicyDecision::Denied { reason, .. } => Err(reason.into()),
        }
    }

    #[test]
    fn scaffold_identifies_m4_target_and_dependencies() {
        let info = scaffold_info();
        assert_eq!(info.crate_name, "rusted-tools");
        assert_eq!(info.target_milestone, "M4");
        assert_eq!(DEPENDENCY_SCAFFOLDS.len(), 2);
    }

    #[test]
    fn registered_apps_preserve_review_and_argument_boundaries()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut ctx = PolicyContext::with_standard_guest_capabilities();
        let task = TaskId::new("roles")?;
        let step = PlanStepId::new("launch")?;
        let search = make_proposal(
            "guest_browser_search_in",
            vec![
                ("query", json!("clear sky")),
                ("desktop_id", json!("snap:orbit")),
            ],
        );
        let visit = make_proposal(
            "guest_browser_open_in",
            vec![
                ("url", json!("https://example.org/sky")),
                ("desktop_id", json!("snap:orbit")),
            ],
        );
        let entry = |id: &str, path: &str| {
            make_proposal(
                "guest_document_open",
                vec![("desktop_id", json!(id)), ("path", json!(path))],
            )
        };
        let draft = make_proposal(
            "guest_document_type",
            vec![
                ("desktop_id", json!("system:folio")),
                ("path", json!("new.txt")),
                ("text", json!("Plain text.")),
            ],
        );
        for p in [&search, &visit] {
            assert!(matches!(
                PolicyEngine::evaluate(&ctx, &task, &step, p),
                PolicyDecision::Denied { .. }
            ));
        }
        ctx.allow_network_egress_via_approval = true;
        for p in [&search, &visit, &draft] {
            assert!(matches!(
                PolicyEngine::evaluate(&ctx, &task, &step, p),
                PolicyDecision::RequiresApproval { .. }
            ));
            assert_eq!(
                GuestToolRequest::from_authorized_call(&authorize_direct(&ctx, p)?)?.tool_name(),
                p.tool_name
            );
        }
        for p in [
            entry("system:../evil", "safe.txt"),
            entry("system:folio.desktop", "safe.txt"),
            entry("user:folio", "safe.txt"),
            entry("system:folio", "../bad.txt"),
            entry("snap:folio", "-flags.txt"),
        ] {
            assert!(GuestToolRequest::from_authorized_call(&authorize_direct(&ctx, &p)?).is_err());
        }
        let approved = authorize_direct(&ctx, &entry("system:folio", "safe.txt"))?;
        assert!(
            matches!(GuestToolRequest::from_authorized_call(&approved)?,GuestToolRequest::GuestDocumentOpen{launcher,..} if launcher=="/usr/share/applications/folio.desktop")
        );
        Ok(())
    }

    #[test]
    fn checked_series_and_controls_require_explicit_review()
    -> Result<(), Box<dyn std::error::Error>> {
        let ctx = PolicyContext::with_standard_guest_capabilities();
        let task = TaskId::new("chart")?;
        let step = PlanStepId::new("create")?;
        let data = json!({"category":"Place","measure":"Volume","source":"https://example.org/data","rows":[["One","10"],["Two","8"],["Three","3"]]});
        let book = |path: &str| {
            make_proposal(
                "guest_sheet_open",
                vec![
                    ("path", json!(path)),
                    ("desktop_id", json!("system:book")),
                    ("series", data.clone()),
                ],
            )
        };
        let input = |handle: &str| {
            make_proposal(
                "guest_control_activate",
                vec![("label", json!("Show graph")), ("handle", json!(handle))],
            )
        };
        let gesture = |input| {
            make_proposal(
                "guest_sheet_input",
                vec![
                    ("path", json!("fresh.gnumeric")),
                    ("desktop_id", json!("system:book")),
                    ("window", json!("0x34")),
                    ("pid", json!(74)),
                    ("input", input),
                ],
            )
        };
        for p in [
            book("fresh.ods"),
            book("fresh.gnumeric"),
            input(&"c".repeat(64)),
            gesture(json!({"action":"paste","series":data})),
            gesture(json!({"action":"drag","bounds":[10,11,150,220]})),
            gesture(json!({"action":"fill","handle":"c".repeat(64)})),
            gesture(json!({"action":"confirm","handle":"a".repeat(64)})),
        ] {
            assert!(matches!(
                PolicyEngine::evaluate(&ctx, &task, &step, &p),
                PolicyDecision::RequiresApproval { .. }
            ));
            assert_eq!(
                GuestToolRequest::from_authorized_call(&authorize_direct(&ctx, &p)?)?.tool_name(),
                p.tool_name
            );
        }
        let mut legacy = book("fresh.ods");
        legacy.tool_name = "guest_sheet_create".into();
        assert!(matches!(
            PolicyEngine::evaluate(&ctx, &task, &step, &legacy),
            PolicyDecision::Denied { .. }
        ));
        for p in [
            book("../escape.ods"),
            book("foo.xlsm"),
            book("../a.gnumeric"),
            input("bad"),
            gesture(json!({"action":"paste","text":"=1"})),
            gesture(json!({"action":"drag","bounds":[-1,0,200,100]})),
            gesture(json!({"action":"fill","handle":"a".repeat(64),"text":"./secret"})),
        ] {
            assert!(GuestToolRequest::from_authorized_call(&authorize_direct(&ctx, &p)?).is_err());
        }
        Ok(())
    }

    #[test]
    fn web_search_and_xedit_stay_scoped() -> Result<(), Box<dyn std::error::Error>> {
        let mut ctx = PolicyContext::with_standard_guest_capabilities();
        let task = TaskId::new("browse")?;
        let step = PlanStepId::new("collect")?;
        let search = |phrase: &str| {
            make_proposal("guest_browser_search_web", vec![("query", json!(phrase))])
        };
        let query = search("soil & clay");
        assert!(matches!(
            PolicyEngine::evaluate(&ctx, &task, &step, &query),
            PolicyDecision::Denied { .. }
        ));
        ctx.allow_network_egress_via_approval = true;
        let draft = make_proposal(
            "guest_xedit_type",
            vec![
                ("path", json!("paper.txt")),
                ("text", json!("A paragraph.")),
            ],
        );
        for p in [&query, &draft] {
            assert!(matches!(
                PolicyEngine::evaluate(&ctx, &task, &step, p),
                PolicyDecision::RequiresApproval { .. }
            ));
        }
        let GuestToolRequest::GuestBrowserSearchWeb { url } =
            GuestToolRequest::from_authorized_call(&authorize_direct(&ctx, &query)?)?
        else {
            return Err("expected web search".into());
        };
        assert_eq!(
            url.as_str(),
            "https://lite.duckduckgo.com/lite/?q=soil+%26+clay"
        );
        assert_eq!(
            GuestToolRequest::from_authorized_call(&authorize_direct(&ctx, &draft)?)?.tool_name(),
            "guest_xedit_type"
        );
        for p in [
            search("a\nb"),
            search(&"x".repeat(129)),
            make_proposal("guest_xedit_open", vec![("path", json!("../bad.txt"))]),
            make_proposal(
                "guest_xedit_type",
                vec![("path", json!("paper.txt")), ("text", json!("title\n"))],
            ),
        ] {
            assert!(GuestToolRequest::from_authorized_call(&authorize_direct(&ctx, &p)?).is_err());
        }
        Ok(())
    }

    #[test]
    fn editor_requires_scoped_approval_and_plain_text() -> Result<(), Box<dyn std::error::Error>> {
        let ctx = PolicyContext::with_standard_guest_capabilities();
        let task = TaskId::new("research")?;
        let step = PlanStepId::new("draft")?;
        let draft = |text: &str| {
            make_proposal(
                "guest_editor_type",
                vec![("path", json!("note.txt")), ("text", json!(text))],
            )
        };
        assert!(matches!(
            PolicyEngine::evaluate(&ctx, &task, &step, &draft("Draft.")),
            PolicyDecision::RequiresApproval { .. }
        ));
        assert!(matches!(
            PolicyEngine::evaluate(&PolicyContext::default(), &task, &step, &draft("Draft.")),
            PolicyDecision::Denied { .. }
        ));
        GuestToolRequest::from_authorized_call(&authorize_direct(&ctx, &draft("Draft."))?)?;
        for text in ["Draft.\n", "a\u{1b}b", "--help", &"w".repeat(641)] {
            assert!(
                GuestToolRequest::from_authorized_call(&authorize_direct(&ctx, &draft(text))?)
                    .is_err()
            );
        }
        for path in [
            "../note.txt",
            "/tmp/note.txt",
            "-o.txt",
            "file.sh",
            "file .txt",
            "a.txt.txt",
        ] {
            let open = make_proposal("guest_editor_open", vec![("path", json!(path))]);
            assert!(
                GuestToolRequest::from_authorized_call(&authorize_direct(&ctx, &open)?).is_err()
            );
        }
        Ok(())
    }

    #[test]
    fn schema_rejects_unknown_fields_and_invalid_bounds() -> Result<(), Box<dyn std::error::Error>>
    {
        let ctx = PolicyContext::with_standard_guest_capabilities();
        let bad_unknown = make_proposal(
            "guest_fs_read",
            vec![("path", json!("notes.txt")), ("extra_field", json!(true))],
        );
        let call = authorize_direct(&ctx, &bad_unknown)?;
        let err = GuestToolRequest::from_authorized_call(&call);
        assert!(matches!(err, Err(ToolError::InvalidSchema { .. })));

        let bad_coords = make_proposal(
            "guest_gui_act",
            vec![
                ("action", json!("move")),
                ("x", json!(-5)),
                ("y", json!(10)),
            ],
        );
        let call = authorize_direct(&ctx, &bad_coords)?;
        let err = GuestToolRequest::from_authorized_call(&call);
        assert!(matches!(
            err,
            Err(ToolError::InvalidSchema { .. } | ToolError::Validation { .. })
        ));

        let bad_url = make_proposal(
            "guest_network_request",
            vec![("url", json!("http://example.com"))],
        );
        let mut net_ctx = PolicyContext {
            network_egress_enabled: true,
            ..PolicyContext::default()
        };
        net_ctx
            .granted_capabilities
            .insert(Capability::GuestNetworkEgress);
        let call = authorize_direct(&net_ctx, &bad_url)?;
        let err = GuestToolRequest::from_authorized_call(&call);
        assert!(matches!(
            err,
            Err(ToolError::InvalidSchema { .. } | ToolError::Validation { .. })
        ));
        Ok(())
    }

    #[test]
    fn path_traversal_and_shell_boundaries_are_enforced() -> Result<(), Box<dyn std::error::Error>>
    {
        let ctx = PolicyContext::with_standard_guest_capabilities();
        for bad_path in [
            "../secret.txt",
            "dir/../../etc/passwd",
            "/etc/passwd",
            "dir\\file.txt",
            "a\0b.txt",
            "   ",
        ] {
            let prop = make_proposal("guest_fs_read", vec![("path", json!(bad_path))]);
            if let Ok(call) = authorize_direct(&ctx, &prop) {
                let res = GuestToolRequest::from_authorized_call(&call);
                assert!(
                    matches!(
                        res,
                        Err(ToolError::Validation { .. } | ToolError::InvalidSchema { .. })
                    ),
                    "expected validation error for path {bad_path:?}"
                );
            }
        }

        for bad_cmd in [
            "sh", "bash", "sudo", "/bin/ls", "ls -la", "echo;id", "cat|grep",
        ] {
            let prop = make_proposal("guest_shell", vec![("command", json!(bad_cmd))]);
            let call = authorize_direct(&ctx, &prop)?;
            let res = GuestToolRequest::from_authorized_call(&call);
            assert!(
                matches!(res, Err(ToolError::Validation { .. })),
                "expected shell boundary rejection for {bad_cmd:?}"
            );
        }

        let good_shell = make_proposal(
            "guest_shell",
            vec![
                ("command", json!("ls")),
                ("args", json!(["-la", "src"])),
                ("working_dir", json!("project/./sub")),
            ],
        );
        let call = authorize_direct(&ctx, &good_shell)?;
        let parsed = GuestToolRequest::from_authorized_call(&call)?;
        assert!(matches!(
            parsed,
            GuestToolRequest::GuestShell {
                working_dir: Some(ref dir),
                ..
            } if dir.as_str() == "project/sub"
        ));
        Ok(())
    }

    #[tokio::test]
    async fn sheet_launch_passes_no_document_and_never_writes_files()
    -> Result<(), Box<dyn std::error::Error>> {
        let backend = Arc::new(MockBackend::new());
        let executor = GuestToolExecutor::new(backend.clone())
            .with_observation_config(Duration::from_millis(200), 4096);
        let ctx = PolicyContext::with_standard_guest_capabilities();
        let request = make_proposal(
            "guest_sheet_open",
            vec![
                ("desktop_id", json!("system:graphical-grid")),
                ("path", json!("readings.gnumeric")),
                (
                    "series",
                    json!({"category":"Sample","measure":"Count","source":"https://example.org/table","rows":[["Red","8"],["Green","3"],["Blue","1"]]}),
                ),
            ],
        );
        let result = executor
            .execute(&PlanStepId::new("open")?, authorize_direct(&ctx, &request)?)
            .await;
        assert_eq!(result.status, ToolExecutionStatus::Succeeded);
        assert_eq!(backend.write_calls.load(Ordering::SeqCst), 0);
        let calls = backend.commands.lock().map_err(|_| "poisoned")?;
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].command, "setsid");
        assert_eq!(
            calls[0].args,
            [
                "-f",
                "gio",
                "launch",
                "/usr/share/applications/graphical-grid.desktop"
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn invalid_utf8_cannot_verify_as_replacement_character()
    -> Result<(), Box<dyn std::error::Error>> {
        let backend = Arc::new(MockBackend::new());
        *backend.read_bytes.lock().map_err(|_| "poisoned")? = vec![0xff];
        let executor = GuestToolExecutor::new(backend);
        let ctx = PolicyContext::with_standard_guest_capabilities();
        let prop = make_proposal("guest_fs_read", vec![("path", json!("proof"))]);
        let result = executor
            .execute(&PlanStepId::new("read")?, authorize_direct(&ctx, &prop)?)
            .await;
        assert_eq!(result.status, ToolExecutionStatus::Failed);
        assert!(result.observed_state.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn oversized_output_rejects_fs_read_and_truncates_shell()
    -> Result<(), Box<dyn std::error::Error>> {
        let backend = Arc::new(MockBackend::new());
        if let Ok(mut guard) = backend.read_bytes.lock() {
            *guard = vec![b'a'; 2048];
        }
        if let Ok(mut guard) = backend.shell_response.lock() {
            guard.stdout = "x".repeat(MAX_SHELL_OUTPUT_BYTES + 512);
        }

        let executor = GuestToolExecutor::new(backend);
        let ctx = PolicyContext::with_standard_guest_capabilities();
        let step_id = PlanStepId::new("step-size")?;

        let read_prop = make_proposal(
            "guest_fs_read",
            vec![("path", json!("big.txt")), ("max_bytes", json!(512))],
        );
        let read_call = authorize_direct(&ctx, &read_prop)?;
        let read_res = executor.execute(&step_id, read_call).await;
        assert_eq!(read_res.status, ToolExecutionStatus::Failed);
        assert_eq!(read_res.error_category, Some(ErrorCategory::Invalid));

        let shell_prop = make_proposal("guest_shell", vec![("command", json!("cat"))]);
        let shell_call = authorize_direct(&ctx, &shell_prop)?;
        let shell_res = executor.execute(&step_id, shell_call).await;
        assert_eq!(shell_res.status, ToolExecutionStatus::Succeeded);
        assert!(shell_res.summary.contains("truncated=true"));
        assert!(shell_res.summary.contains("...[truncated]"));
        Ok(())
    }

    #[tokio::test]
    async fn timeout_and_cancellation_map_deterministically()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut raw_backend = MockBackend::new();
        raw_backend.shell_delay = Duration::from_secs(3);
        let backend = Arc::new(raw_backend);
        let executor = GuestToolExecutor::new(backend);
        let ctx = PolicyContext::with_standard_guest_capabilities();
        let step_id = PlanStepId::new("step-time")?;

        let timeout_prop = make_proposal(
            "guest_shell",
            vec![("command", json!("sleep")), ("timeout_secs", json!(1))],
        );
        let timeout_call = authorize_direct(&ctx, &timeout_prop)?;
        let timeout_res = executor.execute(&step_id, timeout_call).await;
        assert_eq!(timeout_res.status, ToolExecutionStatus::TimedOut);
        assert_eq!(timeout_res.error_category, Some(ErrorCategory::Timeout));

        let cancel_prop = make_proposal("guest_shell", vec![("command", json!("ls"))]);
        let cancel_call = authorize_direct(&ctx, &cancel_prop)?;
        let token = CancellationToken::new();
        token.cancel();
        let cancel_out = executor
            .execute_with_cancel(&step_id, cancel_call, &token)
            .await;
        assert_eq!(cancel_out.result.status, ToolExecutionStatus::Cancelled);
        assert_eq!(
            cancel_out.result.error_category,
            Some(ErrorCategory::Cancelled)
        );
        Ok(())
    }

    #[tokio::test]
    async fn observe_act_observe_captures_post_action_screenshot_and_handles_obs_failure()
    -> Result<(), Box<dyn std::error::Error>> {
        let backend = Arc::new(MockBackend::new());
        let executor = GuestToolExecutor::new(Arc::clone(&backend) as Arc<dyn GuestRuntimeBackend>);
        let ctx = PolicyContext::with_standard_guest_capabilities();
        let step_id = PlanStepId::new("step-obs")?;

        let gui_prop = make_proposal(
            "guest_gui_act",
            vec![
                ("action", json!("click")),
                ("button", json!("left")),
                ("x", json!(120)),
                ("y", json!(240)),
            ],
        );
        let gui_call = authorize_direct(&ctx, &gui_prop)?;
        let token = CancellationToken::new();
        let gui_out = executor
            .execute_with_cancel(&step_id, gui_call, &token)
            .await;
        assert_eq!(gui_out.result.status, ToolExecutionStatus::Succeeded);
        assert!(gui_out.screenshot.is_some());
        assert!(gui_out.result.observed_state.is_some());
        assert_eq!(backend.gui_calls.load(Ordering::SeqCst), 1);
        assert_eq!(backend.screenshot_calls.load(Ordering::SeqCst), 1);

        let write_prop = make_proposal(
            "guest_fs_write",
            vec![
                ("path", json!("out.txt")),
                ("contents", json!("hello")),
                ("create_parents", json!(true)),
            ],
        );
        let write_call = authorize_direct(&ctx, &write_prop)?;
        let write_out = executor
            .execute_with_cancel(&step_id, write_call, &token)
            .await;
        assert_eq!(write_out.result.status, ToolExecutionStatus::Succeeded);
        assert!(write_out.screenshot.is_some());
        assert_eq!(backend.write_calls.load(Ordering::SeqCst), 1);
        assert_eq!(backend.screenshot_calls.load(Ordering::SeqCst), 2);

        if let Ok(mut guard) = backend.screenshot_result.lock() {
            *guard = Err(VmError::QmpDisconnected {
                detail: "qmp closed".to_string(),
            });
        }
        let shell_prop = make_proposal("guest_shell", vec![("command", json!("touch"))]);
        let shell_call = authorize_direct(&ctx, &shell_prop)?;
        let shell_out = executor
            .execute_with_cancel(&step_id, shell_call, &token)
            .await;
        assert_eq!(shell_out.result.status, ToolExecutionStatus::UnknownOutcome);
        assert_eq!(
            shell_out.result.error_category,
            Some(ErrorCategory::UnknownOutcome)
        );
        assert!(shell_out.screenshot.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn policy_gated_network_and_workspace_copy_back() -> Result<(), Box<dyn std::error::Error>>
    {
        let backend = Arc::new(MockBackend::new());
        let executor = GuestToolExecutor::new(backend);
        let step_id = PlanStepId::new("step-policy")?;

        let mut net_ctx = PolicyContext {
            network_egress_enabled: true,
            ..PolicyContext::default()
        };
        net_ctx
            .granted_capabilities
            .insert(Capability::GuestNetworkEgress);
        let net_prop = make_proposal(
            "guest_network_request",
            vec![("url", json!("https://example.com/data.json"))],
        );
        let net_call = authorize_direct(&net_ctx, &net_prop)?;
        let net_res = executor.execute(&step_id, net_call).await;
        assert_eq!(net_res.status, ToolExecutionStatus::Failed);
        assert_eq!(net_res.error_category, Some(ErrorCategory::Denied));

        let mut copy_ctx = PolicyContext::with_standard_guest_capabilities();
        copy_ctx.workspace_copy_back_granted = true;
        copy_ctx
            .granted_capabilities
            .insert(Capability::WorkspaceCopyBack);
        let copy_prop = make_proposal("workspace_copy_back", vec![("path", json!("src/main.rs"))]);
        let copy_call = authorize_direct(&copy_ctx, &copy_prop)?;
        let copy_res = executor.execute(&step_id, copy_call).await;
        assert_eq!(copy_res.status, ToolExecutionStatus::Succeeded);
        assert!(copy_res.summary.contains("copied back 'src/main.rs'"));
        Ok(())
    }

    struct FakeGuestRuntimeClient {
        egress: Mutex<rusted_vm::NetworkEgressState>,
        fail_exec: bool,
        screenshots: AtomicUsize,
        gui_actions: AtomicUsize,
        exec_calls: AtomicUsize,
        staged_paths: Mutex<Vec<(String, String)>>,
        returned_paths: Mutex<Vec<(String, String)>>,
    }

    impl FakeGuestRuntimeClient {
        fn new(egress: rusted_vm::NetworkEgressState) -> Self {
            Self {
                egress: Mutex::new(egress),
                fail_exec: false,
                screenshots: AtomicUsize::new(0),
                gui_actions: AtomicUsize::new(0),
                exec_calls: AtomicUsize::new(0),
                staged_paths: Mutex::new(Vec::new()),
                returned_paths: Mutex::new(Vec::new()),
            }
        }
    }

    impl rusted_vm::GuestRuntimeClient for FakeGuestRuntimeClient {
        fn capture_screenshot(
            &self,
            _max_bytes: usize,
            _timeout: Duration,
        ) -> rusted_vm::VmFuture<'_, Result<ImageInput, VmError>> {
            self.screenshots.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                Ok(ImageInput {
                    format: ImageFormat::Png,
                    bytes: vec![0x89, 0x50, 0x4E, 0x47],
                })
            })
        }

        fn send_gui_action(
            &self,
            _action: &rusted_vm::GuiAction,
            _timeout: Duration,
        ) -> rusted_vm::VmFuture<'_, Result<(), VmError>> {
            self.gui_actions.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        }

        fn exec_guest_command(
            &self,
            req: &rusted_vm::GuestExecRequest,
            _timeout: Duration,
        ) -> rusted_vm::VmFuture<'_, Result<rusted_vm::GuestExecResponse, VmError>> {
            self.exec_calls.fetch_add(1, Ordering::SeqCst);
            let fail = self.fail_exec;
            let program = req.program.clone();
            Box::pin(async move {
                if fail {
                    return Err(VmError::QmpTimeout {
                        command: program,
                        timeout: Duration::from_secs(1),
                    });
                }
                Ok(rusted_vm::GuestExecResponse {
                    exit_code: 0,
                    stdout: format!("executed {program}"),
                    stderr: String::new(),
                    truncated: false,
                })
            })
        }

        fn transfer_to_guest(
            &self,
            staging_dir: &std::path::Path,
            guest_dest: &str,
            _timeout: Duration,
        ) -> rusted_vm::VmFuture<'_, Result<(), VmError>> {
            if let Ok(mut guard) = self.staged_paths.lock() {
                guard.push((staging_dir.display().to_string(), guest_dest.to_string()));
            }
            Box::pin(async { Ok(()) })
        }

        fn transfer_from_guest(
            &self,
            guest_src: &str,
            return_dir: &std::path::Path,
            _timeout: Duration,
        ) -> rusted_vm::VmFuture<'_, Result<(), VmError>> {
            if let Ok(mut guard) = self.returned_paths.lock() {
                guard.push((guest_src.to_string(), return_dir.display().to_string()));
            }
            Box::pin(async { Ok(()) })
        }

        fn egress_state(&self) -> rusted_vm::NetworkEgressState {
            match self.egress.lock() {
                Ok(guard) => guard.clone(),
                Err(_) => rusted_vm::NetworkEgressState::Disabled,
            }
        }
    }

    struct FakeManagementChannel {
        network_calls: AtomicUsize,
        written_files: Mutex<Vec<String>>,
    }

    impl FakeManagementChannel {
        fn new() -> Self {
            Self {
                network_calls: AtomicUsize::new(0),
                written_files: Mutex::new(Vec::new()),
            }
        }
    }

    impl GuestManagementChannel for FakeManagementChannel {
        fn read_guest_file(
            &self,
            guest_path: &str,
            _max_bytes: usize,
            _timeout: Duration,
        ) -> BoxFuture<'_, Result<Vec<u8>, VmError>> {
            let content = format!("contents of {guest_path}").into_bytes();
            Box::pin(async move { Ok(content) })
        }

        fn write_guest_file(
            &self,
            guest_path: &str,
            contents: &[u8],
            create_parents: bool,
            _timeout: Duration,
        ) -> BoxFuture<'_, Result<GuestWriteReceipt, VmError>> {
            if let Ok(mut guard) = self.written_files.lock() {
                guard.push(guest_path.to_string());
            }
            let len = contents.len();
            Box::pin(async move {
                Ok(GuestWriteReceipt {
                    bytes_written: len,
                    created_parents: create_parents,
                })
            })
        }

        fn execute_network_request(
            &self,
            _req: &GuestNetworkExecRequest,
            _timeout: Duration,
        ) -> BoxFuture<'_, Result<GuestNetworkResponse, VmError>> {
            self.network_calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                Ok(GuestNetworkResponse {
                    status_code: 200,
                    body: b"{\"status\":\"ok\"}".to_vec(),
                })
            })
        }
    }

    #[tokio::test]
    async fn vm_backend_maps_all_tools_and_observe_act_observe()
    -> Result<(), Box<dyn std::error::Error>> {
        let client = Arc::new(FakeGuestRuntimeClient::new(
            rusted_vm::NetworkEgressState::Disabled,
        ));
        let channel = Arc::new(FakeManagementChannel::new());
        let paths = VmWorkspacePaths::new(
            std::path::PathBuf::from("/tmp/rusted-stage"),
            std::path::PathBuf::from("/tmp/rusted-return"),
            DEFAULT_GUEST_WORKSPACE_ROOT,
        )?;
        let backend = Arc::new(VmGuestRuntimeBackend::new(
            Arc::clone(&client) as Arc<dyn rusted_vm::GuestRuntimeClient>,
            Arc::clone(&channel) as Arc<dyn GuestManagementChannel>,
            paths,
        ));
        let executor = GuestToolExecutor::new(backend);
        let mut ctx = PolicyContext::with_standard_guest_capabilities();
        ctx.workspace_copy_back_granted = true;
        ctx.granted_capabilities
            .insert(Capability::WorkspaceCopyBack);
        let step_id = PlanStepId::new("step-vm-backend")?;
        let token = CancellationToken::new();

        let shell_call = authorize_direct(
            &ctx,
            &make_proposal("guest_shell", vec![("command", json!("ls"))]),
        )?;
        let shell_out = executor
            .execute_with_cancel(&step_id, shell_call, &token)
            .await;
        assert_eq!(shell_out.result.status, ToolExecutionStatus::Succeeded);
        assert!(shell_out.screenshot.is_some());
        assert_eq!(client.exec_calls.load(Ordering::SeqCst), 1);

        let gui_call = authorize_direct(
            &ctx,
            &make_proposal(
                "guest_gui_act",
                vec![
                    ("action", json!("click")),
                    ("button", json!("left")),
                    ("x", json!(50)),
                    ("y", json!(60)),
                ],
            ),
        )?;
        let gui_out = executor
            .execute_with_cancel(&step_id, gui_call, &token)
            .await;
        assert_eq!(gui_out.result.status, ToolExecutionStatus::Succeeded);
        assert!(gui_out.screenshot.is_some());
        assert_eq!(client.gui_actions.load(Ordering::SeqCst), 1);
        assert_eq!(client.screenshots.load(Ordering::SeqCst), 2);

        let write_call = authorize_direct(
            &ctx,
            &make_proposal(
                "guest_fs_write",
                vec![("path", json!("notes.txt")), ("contents", json!("hi"))],
            ),
        )?;
        let write_out = executor
            .execute_with_cancel(&step_id, write_call, &token)
            .await;
        assert_eq!(write_out.result.status, ToolExecutionStatus::Succeeded);
        assert_eq!(client.screenshots.load(Ordering::SeqCst), 3);

        let stage_call = authorize_direct(
            &ctx,
            &make_proposal("workspace_stage", vec![("path", json!("src/lib.rs"))]),
        )?;
        let stage_res = executor.execute(&step_id, stage_call).await;
        assert_eq!(stage_res.status, ToolExecutionStatus::Succeeded);

        let copy_call = authorize_direct(
            &ctx,
            &make_proposal("workspace_copy_back", vec![("path", json!("src/lib.rs"))]),
        )?;
        let copy_res = executor.execute(&step_id, copy_call).await;
        assert_eq!(copy_res.status, ToolExecutionStatus::Succeeded);
        Ok(())
    }

    #[tokio::test]
    async fn vm_backend_blocks_network_egress_when_disabled_and_allows_when_enabled()
    -> Result<(), Box<dyn std::error::Error>> {
        let client = Arc::new(FakeGuestRuntimeClient::new(
            rusted_vm::NetworkEgressState::Disabled,
        ));
        let channel = Arc::new(FakeManagementChannel::new());
        let paths = VmWorkspacePaths::new(
            std::path::PathBuf::from("/tmp/rusted-stage"),
            std::path::PathBuf::from("/tmp/rusted-return"),
            DEFAULT_GUEST_WORKSPACE_ROOT,
        )?;
        let backend = Arc::new(VmGuestRuntimeBackend::new(
            Arc::clone(&client) as Arc<dyn rusted_vm::GuestRuntimeClient>,
            Arc::clone(&channel) as Arc<dyn GuestManagementChannel>,
            paths,
        ));
        let executor = GuestToolExecutor::new(backend);
        let step_id = PlanStepId::new("step-net")?;

        let mut net_ctx = PolicyContext::with_standard_guest_capabilities();
        net_ctx.network_egress_enabled = true;
        net_ctx
            .granted_capabilities
            .insert(Capability::GuestNetworkEgress);
        let prop = make_proposal(
            "guest_network_request",
            vec![("url", json!("https://example.com/api"))],
        );

        let call_denied = authorize_direct(&net_ctx, &prop)?;
        let res_denied = executor.execute(&step_id, call_denied).await;
        assert_eq!(res_denied.status, ToolExecutionStatus::Failed);
        assert_eq!(res_denied.error_category, Some(ErrorCategory::Denied));
        assert_eq!(channel.network_calls.load(Ordering::SeqCst), 0);

        if let Ok(mut guard) = client.egress.lock() {
            *guard = rusted_vm::NetworkEgressState::Enabled {
                profile_id: "approved-https".to_string(),
            };
        }
        let call_ok = authorize_direct(&net_ctx, &prop)?;
        let res_ok = executor.execute(&step_id, call_ok).await;
        assert_eq!(res_ok.status, ToolExecutionStatus::Succeeded);
        assert_eq!(channel.network_calls.load(Ordering::SeqCst), 1);
        Ok(())
    }

    #[tokio::test]
    async fn vm_backend_propagates_vm_timeout_errors() -> Result<(), Box<dyn std::error::Error>> {
        let mut raw_client = FakeGuestRuntimeClient::new(rusted_vm::NetworkEgressState::Disabled);
        raw_client.fail_exec = true;
        let client = Arc::new(raw_client);
        let channel = Arc::new(FakeManagementChannel::new());
        let paths = VmWorkspacePaths::new(
            std::path::PathBuf::from("/tmp/rusted-stage"),
            std::path::PathBuf::from("/tmp/rusted-return"),
            DEFAULT_GUEST_WORKSPACE_ROOT,
        )?;
        let backend = Arc::new(VmGuestRuntimeBackend::new(client, channel, paths));
        let executor = GuestToolExecutor::new(backend);
        let ctx = PolicyContext::with_standard_guest_capabilities();
        let step_id = PlanStepId::new("step-vm-err")?;

        let shell_call = authorize_direct(
            &ctx,
            &make_proposal("guest_shell", vec![("command", json!("ls"))]),
        )?;
        let res = executor.execute(&step_id, shell_call).await;
        assert_eq!(res.status, ToolExecutionStatus::TimedOut);
        assert_eq!(res.error_category, Some(ErrorCategory::Timeout));
        Ok(())
    }

    #[test]
    fn browser_search_url_builder_encodes_queries_and_validates_bounds()
    -> Result<(), Box<dyn std::error::Error>> {
        let ddg = build_image_search_url(
            ImageSearchProvider::DuckDuckGo,
            "honeybees violet flower red background",
        )?;
        assert_eq!(
            ddg.as_str(),
            "https://duckduckgo.com/?q=honeybees+violet+flower+red+background&iax=images&ia=images"
        );

        let google = build_image_search_url(ImageSearchProvider::Google, "bee & flower + red")?;
        assert_eq!(
            google.as_str(),
            "https://www.google.com/search?tbm=isch&q=bee+%26+flower+%2B+red"
        );

        let mut ctx = PolicyContext::with_standard_guest_capabilities();
        ctx.allow_network_egress_via_approval = true;
        let task_id = TaskId::new("task-search-schema")?;
        let step_id = PlanStepId::new("step-search-schema")?;

        // Valid proposal parses cleanly into GuestBrowserSearchImages.
        let valid_prop = make_proposal(
            "guest_browser_search_images",
            vec![
                ("query", json!("honeybees purple flower")),
                ("provider", json!("duckduckgo")),
            ],
        );
        let PolicyDecision::RequiresApproval {
            request,
            classification,
        } = PolicyEngine::evaluate_at(&ctx, &task_id, &step_id, &valid_prop, 100, "apr-s1")
        else {
            return Err("expected RequiresApproval".into());
        };
        let mut consumed = BTreeSet::new();
        let authorized = PolicyEngine::apply_approval(
            &request,
            &task_id,
            &step_id,
            classification,
            valid_prop,
            ApprovalDecision::Approved,
            105,
            &mut consumed,
        )?;
        let parsed = GuestToolRequest::from_authorized_call(&authorized)?;
        assert!(matches!(
            parsed,
            GuestToolRequest::GuestBrowserSearchImages {
                provider: ImageSearchProvider::DuckDuckGo,
                ..
            }
        ));

        // Empty, control-char, and oversized queries are rejected by URL builder.
        for bad_query in [
            "   ".to_string(),
            "bee\nrm -rf /".to_string(),
            "a".repeat(MAX_SEARCH_QUERY_LEN + 1),
        ] {
            assert!(
                build_image_search_url(ImageSearchProvider::DuckDuckGo, &bad_query).is_err(),
                "expected query validation error for {bad_query:?}"
            );
        }

        Ok(())
    }

    #[tokio::test]
    async fn vm_backend_browser_search_enforces_egress_and_captures_observation()
    -> Result<(), Box<dyn std::error::Error>> {
        let client = Arc::new(FakeGuestRuntimeClient::new(
            rusted_vm::NetworkEgressState::Disabled,
        ));
        let channel = Arc::new(FakeManagementChannel::new());
        let paths = VmWorkspacePaths::new(
            std::path::PathBuf::from("/tmp/rusted-stage"),
            std::path::PathBuf::from("/tmp/rusted-return"),
            DEFAULT_GUEST_WORKSPACE_ROOT,
        )?;
        let backend = Arc::new(VmGuestRuntimeBackend::new(
            Arc::clone(&client) as Arc<dyn rusted_vm::GuestRuntimeClient>,
            Arc::clone(&channel) as Arc<dyn GuestManagementChannel>,
            paths,
        ));
        let executor = GuestToolExecutor::new(backend);
        let task_id = TaskId::new("task-browser-exec")?;
        let step_id = PlanStepId::new("step-browser-exec")?;

        let mut ctx = PolicyContext::with_standard_guest_capabilities();
        ctx.allow_network_egress_via_approval = true;
        let prop = make_proposal(
            "guest_browser_search_images",
            vec![("query", json!("honeybee violet flower red background"))],
        );

        let PolicyDecision::RequiresApproval {
            request,
            classification,
        } = PolicyEngine::evaluate_at(&ctx, &task_id, &step_id, &prop, 100, "apr-b1")
        else {
            return Err("expected RequiresApproval".into());
        };
        let mut consumed = BTreeSet::new();
        let authorized_denied = PolicyEngine::apply_approval(
            &request,
            &task_id,
            &step_id,
            classification.clone(),
            prop.clone(),
            ApprovalDecision::Approved,
            105,
            &mut consumed,
        )?;

        // With VM egress disabled, execution must be denied before launching Firefox.
        let denied_out = executor
            .execute_with_cancel(&step_id, authorized_denied, &CancellationToken::new())
            .await;
        assert_eq!(denied_out.result.status, ToolExecutionStatus::Failed);
        assert_eq!(
            denied_out.result.error_category,
            Some(ErrorCategory::Denied)
        );
        assert_eq!(client.exec_calls.load(Ordering::SeqCst), 0);

        // Enable VM egress and approve a fresh request.
        if let Ok(mut guard) = client.egress.lock() {
            *guard = rusted_vm::NetworkEgressState::Enabled {
                profile_id: "task-scoped-egress".to_string(),
            };
        }
        let PolicyDecision::RequiresApproval {
            request: req2,
            classification: class2,
        } = PolicyEngine::evaluate_at(&ctx, &task_id, &step_id, &prop, 110, "apr-b2")
        else {
            return Err("expected RequiresApproval".into());
        };
        let authorized_ok = PolicyEngine::apply_approval(
            &req2,
            &task_id,
            &step_id,
            class2,
            prop,
            ApprovalDecision::Approved,
            115,
            &mut consumed,
        )?;
        let ok_out = executor
            .execute_with_cancel(&step_id, authorized_ok, &CancellationToken::new())
            .await;
        assert_eq!(ok_out.result.status, ToolExecutionStatus::Succeeded);
        assert_eq!(client.exec_calls.load(Ordering::SeqCst), 1);
        assert_eq!(client.screenshots.load(Ordering::SeqCst), 1);
        assert!(ok_out.screenshot.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn gui_tools_enforce_display_bounds_and_capture_post_action_screenshots()
    -> Result<(), Box<dyn std::error::Error>> {
        let client = Arc::new(FakeGuestRuntimeClient::new(
            rusted_vm::NetworkEgressState::Disabled,
        ));
        let channel = Arc::new(FakeManagementChannel::new());
        let paths = VmWorkspacePaths::new(
            std::path::PathBuf::from("/tmp/rusted-stage"),
            std::path::PathBuf::from("/tmp/rusted-return"),
            DEFAULT_GUEST_WORKSPACE_ROOT,
        )?;
        let backend = Arc::new(VmGuestRuntimeBackend::new(
            Arc::clone(&client) as Arc<dyn rusted_vm::GuestRuntimeClient>,
            Arc::clone(&channel) as Arc<dyn GuestManagementChannel>,
            paths,
        ));
        let executor = GuestToolExecutor::new(backend).with_display_dimensions(1280, 800);
        let task_id = TaskId::new("task-gui-new")?;
        let step_id = PlanStepId::new("step-gui-1")?;
        let ctx = PolicyContext::with_standard_guest_capabilities();

        // Out-of-bounds click (1500, 100) must fail validation without dispatching.
        let oob_prop = make_proposal(
            "guest_gui_click",
            vec![
                ("x", json!(1500)),
                ("y", json!(100)),
                ("basis_screenshot_id", json!("shot-1")),
                ("purpose", json!("click search bar")),
            ],
        );
        let PolicyDecision::Authorized(oob_auth) =
            PolicyEngine::evaluate(&ctx, &task_id, &step_id, &oob_prop)
        else {
            return Err("expected authorized guest_gui_click".into());
        };
        let oob_out = executor
            .execute_with_cancel(&step_id, oob_auth, &CancellationToken::new())
            .await;
        assert_eq!(oob_out.result.status, ToolExecutionStatus::Failed);
        assert_eq!(oob_out.result.error_category, Some(ErrorCategory::Invalid));
        assert_eq!(client.gui_actions.load(Ordering::SeqCst), 0);

        // Valid double-click allows the desktop to repaint before observing it.
        let ok_prop = make_proposal(
            "guest_gui_double_click",
            vec![
                ("x", json!(420)),
                ("y", json!(180)),
                ("basis_screenshot_id", json!("shot-1")),
                ("purpose", json!("open candidate image")),
                ("expected_result", json!("image modal opens")),
            ],
        );
        let PolicyDecision::Authorized(ok_auth) =
            PolicyEngine::evaluate(&ctx, &task_id, &step_id, &ok_prop)
        else {
            return Err("expected authorized guest_gui_double_click".into());
        };
        let dispatched = tokio::time::Instant::now();
        let ok_out = executor
            .execute_with_cancel(&step_id, ok_auth, &CancellationToken::new())
            .await;
        assert!(dispatched.elapsed() >= Duration::from_millis(600));
        assert_eq!(ok_out.result.status, ToolExecutionStatus::Succeeded);
        assert_eq!(client.gui_actions.load(Ordering::SeqCst), 1);
        assert_eq!(client.screenshots.load(Ordering::SeqCst), 1);
        assert!(ok_out.screenshot.is_some());
        Ok(())
    }
}
