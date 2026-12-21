//! Policy-gated guest tool executor with bounded outputs, deadlines, cancellation,
//! and observe -> act -> observe post-action verification.

use crate::backend::{
    GuestExecRequest, GuestNetworkExecRequest, GuestRuntimeBackend, NetworkEgressState,
};
use crate::browser::{
    BrowserRuntime, BrowserRuntimeError, BrowserSearchEvidence, BrowserSessionMode,
    VmBrowserRuntime, classify_page_metadata_error, extract_candidate_results,
};
use crate::error::ToolError;
use crate::schema::{
    DEFAULT_MAX_SCREENSHOT_BYTES, GuestToolRequest, ImageSearchProvider, MAX_SHELL_OUTPUT_BYTES,
    ValidatedHttpsUrl,
};
use rusted_policy::AuthorizedToolCall;
use rusted_types::{
    ErrorCategory, ImageInput, PlanStepId, ToolExecutionResult, ToolExecutionStatus,
};
use rusted_vm::VmError;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

// X11 window properties may include a second, zero-valued ID.
fn active_window_matches(property: &str, expected: &str) -> bool {
    property
        .split_once("0x")
        .and_then(|(_, s)| s.split(|c: char| !c.is_ascii_hexdigit()).next())
        .is_some_and(|hex| expected.strip_prefix("0x") == Some(hex) && !hex.is_empty())
}
#[test]
fn foreground_matches_only_the_first_complete_id() {
    let root = "_NET_ACTIVE_WINDOW(WINDOW): window id # 0x2500023, 0x0\n";
    assert!(active_window_matches(root, "0x2500023"));
    assert!(!active_window_matches(root, "0x25000"));
    assert!(!active_window_matches(root, "0x0"));
    assert!(!active_window_matches("not found", "0x2500023"));
}

/// Default deadline for post-action observation screenshots.
pub const DEFAULT_OBSERVATION_TIMEOUT_SECS: u64 = 10;

/// Cooperative cancellation token backed by a Tokio watch channel.
#[derive(Debug, Clone)]
pub struct CancellationToken {
    tx: Arc<watch::Sender<bool>>,
    rx: watch::Receiver<bool>,
}

impl Default for CancellationToken {
    fn default() -> Self {
        Self::new()
    }
}

impl CancellationToken {
    /// Creates an uncancelled [`CancellationToken`].
    #[must_use]
    pub fn new() -> Self {
        let (tx, rx) = watch::channel(false);
        Self {
            tx: Arc::new(tx),
            rx,
        }
    }

    /// Signals cancellation to all clones of this token.
    pub fn cancel(&self) {
        let _ = self.tx.send(true);
    }

    /// Returns `true` if cancellation has been requested.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        *self.rx.borrow()
    }

    /// Waits until cancellation is requested.
    pub async fn cancelled(&self) {
        let mut rx = self.rx.clone();
        if *rx.borrow_and_update() {
            return;
        }
        while rx.changed().await.is_ok() {
            if *rx.borrow() {
                return;
            }
        }
    }
}

/// Combined structured tool result and optional captured screenshot observation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolExecutionOutcome {
    /// Structured result contract returned to `rusted-agent`.
    pub result: ToolExecutionResult,
    /// Optional screenshot captured by `guest_screenshot` or post-action observation.
    pub screenshot: Option<ImageInput>,
}

/// Policy-gated executor for typed [`GuestToolRequest`]s.
///
/// Accepts only [`AuthorizedToolCall`] tokens minted by `rusted-policy` and
/// delegates guest operations to a narrow [`GuestRuntimeBackend`].
pub struct GuestToolExecutor {
    backend: Arc<dyn GuestRuntimeBackend>,
    browser_runtime: Arc<dyn BrowserRuntime>,
    observation_timeout: Duration,
    observation_max_bytes: usize,
    browser_settle_delay: Duration,
    display_dimensions: (i32, i32),
}

struct GuiDispatchMeta<'a> {
    tool_name: &'a str,
    basis_screenshot_id: Option<&'a str>,
    purpose: Option<&'a str>,
}

impl GuestToolExecutor {
    /// Creates a new [`GuestToolExecutor`] backed by `backend`.
    #[must_use]
    pub fn new(backend: Arc<dyn GuestRuntimeBackend>) -> Self {
        let browser_runtime = Arc::new(VmBrowserRuntime::new(Arc::clone(&backend)));
        Self {
            backend,
            browser_runtime,
            observation_timeout: Duration::from_secs(DEFAULT_OBSERVATION_TIMEOUT_SECS),
            observation_max_bytes: DEFAULT_MAX_SCREENSHOT_BYTES,
            browser_settle_delay: Duration::from_millis(750),
            display_dimensions: (1280, 800),
        }
    }

    /// Overrides expected guest display width/height used for GUI coordinate validation.
    #[must_use]
    pub fn with_display_dimensions(mut self, width: i32, height: i32) -> Self {
        self.display_dimensions = (width.max(1), height.max(1));
        self
    }

    /// Overrides the [`BrowserRuntime`] used by `guest_browser_search_images`.
    #[must_use]
    pub fn with_browser_runtime(mut self, browser_runtime: Arc<dyn BrowserRuntime>) -> Self {
        self.browser_runtime = browser_runtime;
        self
    }

    /// Overrides the timeout and byte ceiling used for post-action observation screenshots.
    #[must_use]
    pub fn with_observation_config(mut self, timeout: Duration, max_bytes: usize) -> Self {
        self.observation_timeout = timeout;
        self.observation_max_bytes = max_bytes;
        self
    }

    /// Overrides how long `guest_browser_search_images` waits after browser launch before
    /// capturing the post-action observation screenshot.
    #[must_use]
    pub fn with_browser_settle_delay(mut self, delay: Duration) -> Self {
        self.browser_settle_delay = delay;
        self
    }

    /// Executes a single-use [`AuthorizedToolCall`] without external cancellation.
    pub async fn execute(
        &self,
        step_id: &PlanStepId,
        call: AuthorizedToolCall,
    ) -> ToolExecutionResult {
        let cancel = CancellationToken::new();
        self.execute_with_cancel(step_id, call, &cancel)
            .await
            .result
    }

    /// Executes a single-use [`AuthorizedToolCall`] with cooperative cancellation and returns
    /// both the [`ToolExecutionResult`] and any captured [`ImageInput`] observation.
    pub async fn execute_with_cancel(
        &self,
        step_id: &PlanStepId,
        call: AuthorizedToolCall,
        cancel: &CancellationToken,
    ) -> ToolExecutionOutcome {
        let tool_name = call.proposal().tool_name.clone();

        if cancel.is_cancelled() {
            return cancelled_outcome(step_id, &tool_name, "cancelled before tool dispatch");
        }

        let request = match GuestToolRequest::from_authorized_call(&call) {
            Ok(req) => req,
            Err(err) => {
                tracing::warn!(
                    step_id = %step_id,
                    tool_name = %tool_name,
                    error = %err,
                    "authorized tool call failed typed schema validation"
                );
                return failed_outcome(step_id, &tool_name, err.category(), err.to_string(), None);
            }
        };

        let deadline = request.deadline();
        tracing::debug!(
            step_id = %step_id,
            tool_name = request.tool_name(),
            deadline_secs = deadline.as_secs(),
            "dispatching authorized guest tool"
        );

        match request {
            GuestToolRequest::GuestControlActivate { handle } => {
                let req = GuestExecRequest {
                    command: "rusted-controls".into(),
                    args: vec!["activate".into(), handle],
                    working_dir: None,
                    max_output_bytes: 256,
                };
                self.run_shell(step_id, &tool_name, &req, deadline, cancel)
                    .await
            }
            GuestToolRequest::GuestSheetInput {
                path,
                window,
                input,
            } => {
                use crate::{
                    schema::{BoundedString, GuiAction, MouseButton},
                    workbook::Input,
                };
                let operation = async {
                    let action = match &input {
                        Input::Fill { handle } | Input::Confirm { handle } => {
                            let method = if matches!(input, Input::Fill { .. }) {
                                "fill"
                            } else {
                                "confirm"
                            };
                            let req = GuestExecRequest {
                                command: "rusted-controls".into(),
                                args: vec![method.into(), handle.clone(), path.to_string()],
                                working_dir: None,
                                max_output_bytes: 256,
                            };
                            return Ok(self
                                .run_shell(step_id, &tool_name, &req, deadline, cancel)
                                .await);
                        }
                        Input::Paste { series } => {
                            let text = series.selection()?;
                            self.backend
                                .write_clipboard(&text, deadline)
                                .await
                                .map_err(|e| e.to_string())?;
                            if self
                                .backend
                                .read_clipboard(text.len() + 1, deadline)
                                .await
                                .map_err(|e| e.to_string())?
                                != text
                            {
                                return Err("Clipboard contents changed".into());
                            }
                            GuiAction::Hotkey {
                                keys: ["ctrl", "v"]
                                    .into_iter()
                                    .map(BoundedString::new)
                                    .collect::<Result<_, _>>()
                                    .map_err(|e| e.to_string())?,
                            }
                        }
                        Input::Drag {
                            bounds: [from_x, from_y, to_x, to_y],
                        } => GuiAction::Drag {
                            from_x: *from_x,
                            from_y: *from_y,
                            to_x: *to_x,
                            to_y: *to_y,
                            button: MouseButton::Left,
                        },
                    };
                    let req = GuestExecRequest {
                        command: "xprop".into(),
                        args: ["-display", ":0", "-root", "_NET_ACTIVE_WINDOW"]
                            .map(String::from)
                            .into(),
                        working_dir: None,
                        max_output_bytes: 256,
                    };
                    let current = self
                        .backend
                        .exec_guest_command(&req, deadline)
                        .await
                        .map_err(|e| e.to_string())?;
                    if current.exit_code != 0 || !active_window_matches(&current.stdout, &window) {
                        return Err("Grid lost focus".into());
                    }
                    Ok(self
                        .run_gui_action(
                            step_id,
                            GuiDispatchMeta {
                                tool_name: &tool_name,
                                basis_screenshot_id: None,
                                purpose: Some("reviewed workbook GUI input"),
                            },
                            &action,
                            deadline,
                            cancel,
                        )
                        .await)
                };
                match run_with_deadline_and_cancel(deadline, cancel, operation).await {
                    RunControl::Completed(Ok(out)) => out,
                    RunControl::Completed(Err(e)) => {
                        failed_outcome(step_id, &tool_name, ErrorCategory::Invalid, e, None)
                    }
                    RunControl::Cancelled => {
                        cancelled_outcome(step_id, &tool_name, "input cancelled")
                    }
                    RunControl::TimedOut => timed_out_outcome(step_id, &tool_name, deadline),
                }
            }
            GuestToolRequest::GuestSheet {
                path,
                series,
                launcher,
            } => {
                let operation = async {
                    if let Some(launcher) = launcher {
                        return Ok(self
                            .launch_registered(
                                step_id,
                                &tool_name,
                                launcher,
                                String::new(),
                                deadline,
                                cancel,
                            )
                            .await);
                    }
                    let bytes = self
                        .backend
                        .read_guest_file(&path, crate::workbook::LIMIT, deadline)
                        .await
                        .map_err(|e| e.to_string())?;
                    let evidence = series.verify(&bytes)?;
                    let summary = format!(
                        "{path} ({} bytes, SHA-256 {}): {evidence}",
                        bytes.len(),
                        rusted_vm::sha256_hex(&bytes)
                    );
                    Ok::<_, String>(ToolExecutionOutcome {
                        result: ToolExecutionResult {
                            step_id: step_id.clone(),
                            tool_name: tool_name.clone(),
                            status: ToolExecutionStatus::Succeeded,
                            error_category: None,
                            summary: summary.clone(),
                            observed_state: Some(summary),
                        },
                        screenshot: None,
                    })
                };
                match run_with_deadline_and_cancel(deadline, cancel, operation).await {
                    RunControl::Completed(Ok(v)) => v,
                    RunControl::Completed(Err(e)) => {
                        failed_outcome(step_id, &tool_name, ErrorCategory::Invalid, e, None)
                    }
                    RunControl::Cancelled => {
                        cancelled_outcome(step_id, &tool_name, "sheet operation cancelled")
                    }
                    RunControl::TimedOut => timed_out_outcome(step_id, &tool_name, deadline),
                }
            }
            GuestToolRequest::GuestScreenshot { max_bytes } => {
                self.run_screenshot(step_id, max_bytes, deadline, cancel)
                    .await
            }
            GuestToolRequest::GuestFsRead { path, max_bytes } => {
                self.run_fs_read(step_id, &path, max_bytes, deadline, cancel)
                    .await
            }
            GuestToolRequest::GuestFsWrite {
                path,
                contents,
                create_parents,
            } => {
                self.run_fs_write(
                    step_id,
                    &path,
                    contents.as_bytes(),
                    create_parents,
                    deadline,
                    cancel,
                )
                .await
            }
            GuestToolRequest::GuestShell {
                command,
                args,
                working_dir,
                ..
            } => {
                let req = GuestExecRequest {
                    command: command.as_str().to_string(),
                    args: args.into_iter().map(String::from).collect(),
                    working_dir,
                    max_output_bytes: MAX_SHELL_OUTPUT_BYTES,
                };
                self.run_shell(step_id, "guest_shell", &req, deadline, cancel)
                    .await
            }
            GuestToolRequest::GuestDocumentOpen { launcher, path } => {
                self.launch_registered(step_id, &tool_name, launcher, path, deadline, cancel)
                    .await
            }
            GuestToolRequest::GuestBrowserIn { launcher, url, .. } => {
                if matches!(self.backend.egress_state(), NetworkEgressState::Disabled) {
                    return failed_outcome(
                        step_id,
                        &tool_name,
                        ErrorCategory::Denied,
                        "guest network egress is disabled".into(),
                        None,
                    );
                }
                self.launch_registered(
                    step_id,
                    &tool_name,
                    launcher,
                    url.as_str().to_owned(),
                    deadline,
                    cancel,
                )
                .await
            }
            GuestToolRequest::GuestXeditOpen { path } => {
                let req = GuestExecRequest {
                    command: "setsid".into(),
                    args: vec![
                        "-f".into(),
                        "xedit".into(),
                        "-xrm".into(),
                        "*editWindow.wrap: word".into(),
                        path,
                    ],
                    working_dir: None,
                    max_output_bytes: 4096,
                };
                self.run_shell(step_id, "guest_xedit_open", &req, deadline, cancel)
                    .await
            }
            GuestToolRequest::GuestEditorOpen { path } => {
                // The guest agent sets cwd to the confined workspace. No shell is
                // involved and the terminal exits with its sole child.
                let req = GuestExecRequest {
                    command: "setsid".into(),
                    args: vec![
                        "-f".into(),
                        "xfce4-terminal".into(),
                        "--disable-server".into(),
                        "--execute".into(),
                        "nano".into(),
                        "-IRSL".into(),
                        path,
                    ],
                    working_dir: None,
                    max_output_bytes: 4096,
                };
                self.run_shell(step_id, "guest_editor_open", &req, deadline, cancel)
                    .await
            }
            GuestToolRequest::GuestAppOpen { desktop_id } => {
                let req = GuestExecRequest {
                    command: "setsid".into(),
                    args: vec![
                        "-f".into(),
                        "gio".into(),
                        "launch".into(),
                        crate::schema::launcher_path(&desktop_id).unwrap_or_else(|| {
                            format!("/usr/share/applications/{desktop_id}.desktop")
                        }),
                    ],
                    working_dir: None,
                    max_output_bytes: 4096,
                };
                self.run_shell(step_id, "guest_app_open", &req, deadline, cancel)
                    .await
            }
            GuestToolRequest::GuestGuiAct { action } => {
                self.run_gui_action(
                    step_id,
                    GuiDispatchMeta {
                        tool_name: "guest_gui_act",
                        basis_screenshot_id: None,
                        purpose: None,
                    },
                    &action,
                    deadline,
                    cancel,
                )
                .await
            }
            GuestToolRequest::GuestGuiClick {
                action,
                tool_name,
                basis_screenshot_id,
                purpose,
                ..
            } => {
                self.run_gui_action(
                    step_id,
                    GuiDispatchMeta {
                        tool_name: &tool_name,
                        basis_screenshot_id: basis_screenshot_id.as_deref(),
                        purpose: purpose.as_deref(),
                    },
                    &action,
                    deadline,
                    cancel,
                )
                .await
            }
            GuestToolRequest::GuestGuiWait {
                wait_ms,
                basis_screenshot_id,
                purpose,
                ..
            } => {
                self.run_gui_wait(
                    step_id,
                    wait_ms,
                    basis_screenshot_id.as_deref(),
                    purpose.as_deref(),
                    deadline,
                    cancel,
                )
                .await
            }
            GuestToolRequest::GuestClipboardRead {
                max_bytes, purpose, ..
            } => {
                self.run_clipboard_read(step_id, max_bytes, purpose.as_deref(), deadline, cancel)
                    .await
            }
            GuestToolRequest::GuestClipboardWrite { text, purpose, .. } => {
                self.run_clipboard_write(
                    step_id,
                    text.as_str(),
                    purpose.as_deref(),
                    deadline,
                    cancel,
                )
                .await
            }
            GuestToolRequest::GuestBrowserSearchWeb { url } => {
                self.run_browser_open(
                    step_id,
                    "guest_browser_search_web",
                    Some(&url),
                    Some("public web search"),
                    deadline,
                    cancel,
                )
                .await
            }
            GuestToolRequest::GuestBrowserOpen { url, purpose, .. } => {
                self.run_browser_open(
                    step_id,
                    "guest_browser_open",
                    url.as_ref(),
                    purpose.as_deref(),
                    deadline,
                    cancel,
                )
                .await
            }
            GuestToolRequest::GuestNetworkRequest {
                method,
                url,
                max_response_bytes,
                ..
            } => {
                let req = GuestNetworkExecRequest {
                    method,
                    url,
                    max_response_bytes,
                };
                self.run_network_request(step_id, &req, deadline, cancel)
                    .await
            }
            GuestToolRequest::GuestBrowserSearchImages {
                query,
                provider,
                url,
            } => {
                self.run_browser_search_images(
                    step_id,
                    query.as_str(),
                    provider,
                    &url,
                    deadline,
                    cancel,
                )
                .await
            }
            GuestToolRequest::WorkspaceStage { path } => {
                self.run_workspace_stage(step_id, &path, deadline, cancel)
                    .await
            }
            GuestToolRequest::WorkspaceCopyBack { path } => {
                self.run_workspace_copy_back(step_id, &path, deadline, cancel)
                    .await
            }
        }
    }

    async fn run_screenshot(
        &self,
        step_id: &PlanStepId,
        max_bytes: usize,
        deadline: Duration,
        cancel: &CancellationToken,
    ) -> ToolExecutionOutcome {
        let tool_name = "guest_screenshot";
        let res = run_with_deadline_and_cancel(
            deadline,
            cancel,
            self.backend.capture_screenshot(max_bytes, deadline),
        )
        .await;

        match res {
            RunControl::Cancelled => cancelled_outcome(step_id, tool_name, "cancelled"),
            RunControl::TimedOut => timed_out_outcome(step_id, tool_name, deadline),
            RunControl::Completed(Err(err)) => vm_error_outcome(step_id, tool_name, err),
            RunControl::Completed(Ok(img)) => {
                if img.bytes.len() > max_bytes {
                    let err = ToolError::OutputTooLarge {
                        tool_name: tool_name.to_string(),
                        actual_bytes: img.bytes.len(),
                        max_bytes,
                    };
                    return failed_outcome(
                        step_id,
                        tool_name,
                        err.category(),
                        err.to_string(),
                        None,
                    );
                }
                let observed = format!(
                    "captured {:?} screenshot ({} bytes)",
                    img.format,
                    img.bytes.len()
                );
                ToolExecutionOutcome {
                    result: ToolExecutionResult {
                        step_id: step_id.clone(),
                        tool_name: tool_name.to_string(),
                        status: ToolExecutionStatus::Succeeded,
                        error_category: None,
                        summary: observed.clone(),
                        observed_state: Some(observed),
                    },
                    screenshot: Some(img),
                }
            }
        }
    }

    async fn run_fs_read(
        &self,
        step_id: &PlanStepId,
        path: &crate::schema::GuestRelativePath,
        max_bytes: usize,
        deadline: Duration,
        cancel: &CancellationToken,
    ) -> ToolExecutionOutcome {
        let tool_name = "guest_fs_read";
        let res = run_with_deadline_and_cancel(
            deadline,
            cancel,
            self.backend.read_guest_file(path, max_bytes, deadline),
        )
        .await;

        match res {
            RunControl::Cancelled => cancelled_outcome(step_id, tool_name, "cancelled"),
            RunControl::TimedOut => timed_out_outcome(step_id, tool_name, deadline),
            RunControl::Completed(Err(err)) => vm_error_outcome(step_id, tool_name, err),
            RunControl::Completed(Ok(bytes)) => {
                if bytes.len() > max_bytes {
                    let err = ToolError::OutputTooLarge {
                        tool_name: tool_name.to_string(),
                        actual_bytes: bytes.len(),
                        max_bytes,
                    };
                    return failed_outcome(
                        step_id,
                        tool_name,
                        err.category(),
                        err.to_string(),
                        None,
                    );
                }
                let Ok(text) = String::from_utf8(bytes) else {
                    return failed_outcome(
                        step_id,
                        tool_name,
                        ErrorCategory::Invalid,
                        "guest file is not valid UTF-8 text".into(),
                        None,
                    );
                };
                let summary = format!("read {} bytes from '{}'", text.len(), path);
                ToolExecutionOutcome {
                    result: ToolExecutionResult {
                        step_id: step_id.clone(),
                        tool_name: tool_name.to_string(),
                        status: ToolExecutionStatus::Succeeded,
                        error_category: None,
                        summary,
                        observed_state: Some(text),
                    },
                    screenshot: None,
                }
            }
        }
    }

    async fn run_fs_write(
        &self,
        step_id: &PlanStepId,
        path: &crate::schema::GuestRelativePath,
        contents: &[u8],
        create_parents: bool,
        deadline: Duration,
        cancel: &CancellationToken,
    ) -> ToolExecutionOutcome {
        let tool_name = "guest_fs_write";
        let res = run_with_deadline_and_cancel(
            deadline,
            cancel,
            self.backend
                .write_guest_file(path, contents, create_parents, deadline),
        )
        .await;

        match res {
            RunControl::Cancelled => cancelled_outcome(step_id, tool_name, "cancelled"),
            RunControl::TimedOut => timed_out_outcome(step_id, tool_name, deadline),
            RunControl::Completed(Err(err)) => vm_error_outcome(step_id, tool_name, err),
            RunControl::Completed(Ok(receipt)) => {
                let summary = format!(
                    "wrote {} bytes to '{}' (created_parents={})",
                    receipt.bytes_written, path, receipt.created_parents
                );
                self.observe_after_consequential_action(
                    step_id,
                    tool_name,
                    ToolExecutionStatus::Succeeded,
                    None,
                    summary,
                    cancel,
                )
                .await
            }
        }
    }

    async fn launch_registered(
        &self,
        step_id: &PlanStepId,
        tool_name: &str,
        launcher: String,
        target: String,
        deadline: Duration,
        cancel: &CancellationToken,
    ) -> ToolExecutionOutcome {
        let req = GuestExecRequest {
            command: "setsid".into(),
            args: ["-f".into(), "gio".into(), "launch".into(), launcher]
                .into_iter()
                .chain((!target.is_empty()).then_some(target))
                .collect(),
            working_dir: None,
            max_output_bytes: 4096,
        };
        self.run_shell(step_id, tool_name, &req, deadline, cancel)
            .await
    }

    async fn run_shell(
        &self,
        step_id: &PlanStepId,
        tool_name: &str,
        req: &GuestExecRequest,
        deadline: Duration,
        cancel: &CancellationToken,
    ) -> ToolExecutionOutcome {
        let res = run_with_deadline_and_cancel(
            deadline,
            cancel,
            self.backend.exec_guest_command(req, deadline),
        )
        .await;

        match res {
            RunControl::Cancelled => cancelled_outcome(step_id, tool_name, "cancelled"),
            RunControl::TimedOut => timed_out_outcome(step_id, tool_name, deadline),
            RunControl::Completed(Err(err)) => vm_error_outcome(step_id, tool_name, err),
            RunControl::Completed(Ok(resp)) => {
                let (stdout, stdout_trunc) = truncate_utf8(&resp.stdout, MAX_SHELL_OUTPUT_BYTES);
                let (stderr, stderr_trunc) = truncate_utf8(&resp.stderr, MAX_SHELL_OUTPUT_BYTES);
                let truncated = resp.truncated || stdout_trunc || stderr_trunc;

                let (status, error_category) = if resp.exit_code == 0 {
                    (ToolExecutionStatus::Succeeded, None)
                } else {
                    (ToolExecutionStatus::Failed, Some(ErrorCategory::Permanent))
                };

                let summary = format!(
                    "command '{}' exited with code {} (truncated={}): stdout={:?}, stderr={:?}",
                    req.command, resp.exit_code, truncated, stdout, stderr
                );

                self.observe_after_consequential_action(
                    step_id,
                    tool_name,
                    status,
                    error_category,
                    summary,
                    cancel,
                )
                .await
            }
        }
    }

    async fn run_gui_action(
        &self,
        step_id: &PlanStepId,
        meta: GuiDispatchMeta<'_>,
        action: &crate::schema::GuiAction,
        deadline: Duration,
        cancel: &CancellationToken,
    ) -> ToolExecutionOutcome {
        let tool_name = meta.tool_name;
        let (w, h) = self.display_dimensions;
        if let Err(err) = action.validate_within_display(w, h) {
            return failed_outcome(step_id, tool_name, err.category(), err.to_string(), None);
        }
        let res = run_with_deadline_and_cancel(
            deadline,
            cancel,
            self.backend.send_gui_action(action, deadline),
        )
        .await;

        match res {
            RunControl::Cancelled => cancelled_outcome(step_id, tool_name, "cancelled"),
            RunControl::TimedOut => timed_out_outcome(step_id, tool_name, deadline),
            RunControl::Completed(Err(err)) => vm_error_outcome(step_id, tool_name, err),
            RunControl::Completed(Ok(())) => {
                let basis = meta.basis_screenshot_id.unwrap_or("untagged");
                let why = meta.purpose.unwrap_or("visual interaction");
                let summary = format!("dispatched {tool_name} ({why}, basis={basis}): {action:?}");
                self.observe_after_consequential_action(
                    step_id,
                    tool_name,
                    ToolExecutionStatus::Succeeded,
                    None,
                    summary,
                    cancel,
                )
                .await
            }
        }
    }

    async fn run_gui_wait(
        &self,
        step_id: &PlanStepId,
        wait_ms: u64,
        basis_screenshot_id: Option<&str>,
        purpose: Option<&str>,
        deadline: Duration,
        cancel: &CancellationToken,
    ) -> ToolExecutionOutcome {
        let tool_name = "guest_gui_wait";
        let res = run_with_deadline_and_cancel(deadline, cancel, async {
            tokio::time::sleep(Duration::from_millis(wait_ms)).await;
            Ok::<(), VmError>(())
        })
        .await;
        match res {
            RunControl::Cancelled => cancelled_outcome(step_id, tool_name, "cancelled"),
            RunControl::TimedOut => timed_out_outcome(step_id, tool_name, deadline),
            RunControl::Completed(Err(err)) => vm_error_outcome(step_id, tool_name, err),
            RunControl::Completed(Ok(())) => {
                let basis = basis_screenshot_id.unwrap_or("untagged");
                let why = purpose.unwrap_or("wait for UI transition");
                let summary = format!("waited {wait_ms}ms ({why}, basis={basis})");
                self.observe_after_consequential_action(
                    step_id,
                    tool_name,
                    ToolExecutionStatus::Succeeded,
                    None,
                    summary,
                    cancel,
                )
                .await
            }
        }
    }

    async fn run_clipboard_read(
        &self,
        step_id: &PlanStepId,
        max_bytes: usize,
        purpose: Option<&str>,
        deadline: Duration,
        cancel: &CancellationToken,
    ) -> ToolExecutionOutcome {
        let tool_name = "guest_clipboard_read";
        let res = run_with_deadline_and_cancel(
            deadline,
            cancel,
            self.backend.read_clipboard(max_bytes, deadline),
        )
        .await;
        match res {
            RunControl::Cancelled => cancelled_outcome(step_id, tool_name, "cancelled"),
            RunControl::TimedOut => timed_out_outcome(step_id, tool_name, deadline),
            RunControl::Completed(Err(err)) => vm_error_outcome(step_id, tool_name, err),
            RunControl::Completed(Ok(text)) => {
                let why = purpose.unwrap_or("read clipboard");
                let summary = format!("read {} bytes from clipboard ({why})", text.len());
                ToolExecutionOutcome {
                    result: ToolExecutionResult {
                        step_id: step_id.clone(),
                        tool_name: tool_name.to_string(),
                        status: ToolExecutionStatus::Succeeded,
                        error_category: None,
                        summary,
                        observed_state: Some(text),
                    },
                    screenshot: None,
                }
            }
        }
    }

    async fn run_clipboard_write(
        &self,
        step_id: &PlanStepId,
        text: &str,
        purpose: Option<&str>,
        deadline: Duration,
        cancel: &CancellationToken,
    ) -> ToolExecutionOutcome {
        let tool_name = "guest_clipboard_write";
        let res = run_with_deadline_and_cancel(
            deadline,
            cancel,
            self.backend.write_clipboard(text, deadline),
        )
        .await;
        match res {
            RunControl::Cancelled => cancelled_outcome(step_id, tool_name, "cancelled"),
            RunControl::TimedOut => timed_out_outcome(step_id, tool_name, deadline),
            RunControl::Completed(Err(err)) => vm_error_outcome(step_id, tool_name, err),
            RunControl::Completed(Ok(())) => {
                let why = purpose.unwrap_or("write clipboard");
                let summary = format!("wrote {} bytes to clipboard ({why})", text.len());
                ToolExecutionOutcome {
                    result: ToolExecutionResult {
                        step_id: step_id.clone(),
                        tool_name: tool_name.to_string(),
                        status: ToolExecutionStatus::Succeeded,
                        error_category: None,
                        summary: summary.clone(),
                        observed_state: Some(summary),
                    },
                    screenshot: None,
                }
            }
        }
    }

    async fn run_browser_open(
        &self,
        step_id: &PlanStepId,
        tool_name: &str,
        url: Option<&ValidatedHttpsUrl>,
        purpose: Option<&str>,
        deadline: Duration,
        cancel: &CancellationToken,
    ) -> ToolExecutionOutcome {
        if url.is_some() && matches!(self.backend.egress_state(), NetworkEgressState::Disabled) {
            let err = ToolError::PolicyDenied {
                reason: "guest network egress is disabled by default policy".to_string(),
            };
            return failed_outcome(step_id, tool_name, err.category(), err.to_string(), None);
        }
        let res = run_with_deadline_and_cancel(
            deadline,
            cancel,
            self.backend.launch_brave_browser(url, deadline),
        )
        .await;
        match res {
            RunControl::Cancelled => cancelled_outcome(step_id, tool_name, "cancelled"),
            RunControl::TimedOut => timed_out_outcome(step_id, tool_name, deadline),
            RunControl::Completed(Err(err)) => vm_error_outcome(step_id, tool_name, err),
            RunControl::Completed(Ok(())) => {
                if !self.browser_settle_delay.is_zero() {
                    let _ = run_with_deadline_and_cancel(deadline, cancel, async {
                        tokio::time::sleep(self.browser_settle_delay).await;
                        Ok::<(), VmError>(())
                    })
                    .await;
                }
                let target = url.map_or("new-window", |u| u.as_str());
                let why = purpose.unwrap_or("open Brave Browser");
                let summary = format!("launched Brave Browser ({target}; {why})");
                self.observe_after_consequential_action(
                    step_id,
                    tool_name,
                    ToolExecutionStatus::Succeeded,
                    None,
                    summary,
                    cancel,
                )
                .await
            }
        }
    }

    async fn run_network_request(
        &self,
        step_id: &PlanStepId,
        req: &GuestNetworkExecRequest,
        deadline: Duration,
        cancel: &CancellationToken,
    ) -> ToolExecutionOutcome {
        let tool_name = "guest_network_request";
        if matches!(self.backend.egress_state(), NetworkEgressState::Disabled) {
            let err = ToolError::PolicyDenied {
                reason: "guest network egress is disabled in VM runtime".to_string(),
            };
            return failed_outcome(step_id, tool_name, err.category(), err.to_string(), None);
        }

        let res = run_with_deadline_and_cancel(
            deadline,
            cancel,
            self.backend.network_request(req, deadline),
        )
        .await;

        match res {
            RunControl::Cancelled => cancelled_outcome(step_id, tool_name, "cancelled"),
            RunControl::TimedOut => timed_out_outcome(step_id, tool_name, deadline),
            RunControl::Completed(Err(err)) => vm_error_outcome(step_id, tool_name, err),
            RunControl::Completed(Ok(resp)) => {
                if resp.body.len() > req.max_response_bytes {
                    let err = ToolError::OutputTooLarge {
                        tool_name: tool_name.to_string(),
                        actual_bytes: resp.body.len(),
                        max_bytes: req.max_response_bytes,
                    };
                    return failed_outcome(
                        step_id,
                        tool_name,
                        err.category(),
                        err.to_string(),
                        None,
                    );
                }
                let summary = format!(
                    "{:?} {} -> HTTP {} ({} bytes)",
                    req.method,
                    req.url,
                    resp.status_code,
                    resp.body.len()
                );
                let body_preview = String::from_utf8_lossy(&resp.body).into_owned();
                ToolExecutionOutcome {
                    result: ToolExecutionResult {
                        step_id: step_id.clone(),
                        tool_name: tool_name.to_string(),
                        status: ToolExecutionStatus::Succeeded,
                        error_category: None,
                        summary,
                        observed_state: Some(body_preview),
                    },
                    screenshot: None,
                }
            }
        }
    }

    async fn run_browser_search_images(
        &self,
        step_id: &PlanStepId,
        query: &str,
        provider: ImageSearchProvider,
        url: &ValidatedHttpsUrl,
        deadline: Duration,
        cancel: &CancellationToken,
    ) -> ToolExecutionOutcome {
        let tool_name = "guest_browser_search_images";
        if matches!(self.backend.egress_state(), NetworkEgressState::Disabled) {
            let err = ToolError::PolicyDenied {
                reason: "guest network egress is disabled by default policy".to_string(),
            };
            return failed_outcome(step_id, tool_name, err.category(), err.to_string(), None);
        }

        let open_res = run_with_deadline_and_cancel(
            deadline,
            cancel,
            self.browser_runtime.open_and_search(url, deadline),
        )
        .await;
        let session = match open_res {
            RunControl::Cancelled => return cancelled_outcome(step_id, tool_name, "cancelled"),
            RunControl::TimedOut => return timed_out_outcome(step_id, tool_name, deadline),
            RunControl::Completed(Err(err)) => {
                return failed_outcome(step_id, tool_name, err.category(), err.to_string(), None);
            }
            RunControl::Completed(Ok(session)) => session,
        };

        let wait_res = run_with_deadline_and_cancel(
            deadline,
            cancel,
            self.browser_runtime.wait_for_ready(&session, deadline),
        )
        .await;
        match wait_res {
            RunControl::Cancelled => {
                let _ = self
                    .browser_runtime
                    .close_session(session, Duration::from_secs(2))
                    .await;
                return cancelled_outcome(step_id, tool_name, "cancelled");
            }
            RunControl::TimedOut => {
                let _ = self
                    .browser_runtime
                    .close_session(session, Duration::from_secs(2))
                    .await;
                return timed_out_outcome(step_id, tool_name, deadline);
            }
            RunControl::Completed(Err(err)) => {
                let _ = self
                    .browser_runtime
                    .close_session(session, Duration::from_secs(2))
                    .await;
                return browser_error_outcome(step_id, tool_name, err, deadline);
            }
            RunControl::Completed(Ok(())) => {}
        }

        if session.mode == BrowserSessionMode::VisualGuiFallback
            && !self.browser_settle_delay.is_zero()
        {
            match run_with_deadline_and_cancel(deadline, cancel, async {
                tokio::time::sleep(self.browser_settle_delay).await;
                Ok::<(), BrowserRuntimeError>(())
            })
            .await
            {
                RunControl::Cancelled => {
                    let _ = self
                        .browser_runtime
                        .close_session(session, Duration::from_secs(2))
                        .await;
                    return cancelled_outcome(step_id, tool_name, "cancelled");
                }
                RunControl::TimedOut => {
                    let _ = self
                        .browser_runtime
                        .close_session(session, Duration::from_secs(2))
                        .await;
                    return timed_out_outcome(step_id, tool_name, deadline);
                }
                RunControl::Completed(_) => {}
            }
        }

        let meta_res = run_with_deadline_and_cancel(
            deadline,
            cancel,
            self.browser_runtime.read_url_and_title(&session, deadline),
        )
        .await;
        let meta = match meta_res {
            RunControl::Cancelled => {
                let _ = self
                    .browser_runtime
                    .close_session(session, Duration::from_secs(2))
                    .await;
                return cancelled_outcome(step_id, tool_name, "cancelled");
            }
            RunControl::TimedOut => {
                let _ = self
                    .browser_runtime
                    .close_session(session, Duration::from_secs(2))
                    .await;
                return timed_out_outcome(step_id, tool_name, deadline);
            }
            RunControl::Completed(Err(err)) => {
                let _ = self
                    .browser_runtime
                    .close_session(session, Duration::from_secs(2))
                    .await;
                return browser_error_outcome(step_id, tool_name, err, deadline);
            }
            RunControl::Completed(Ok(meta)) => meta,
        };

        if let Some(err) = classify_page_metadata_error(&meta) {
            let _ = self
                .browser_runtime
                .close_session(session, Duration::from_secs(2))
                .await;
            return browser_error_outcome(step_id, tool_name, err, deadline);
        }

        let snap_res = run_with_deadline_and_cancel(
            deadline,
            cancel,
            self.browser_runtime
                .accessibility_snapshot(&session, deadline),
        )
        .await;
        let snapshot = match snap_res {
            RunControl::Cancelled => {
                let _ = self
                    .browser_runtime
                    .close_session(session, Duration::from_secs(2))
                    .await;
                return cancelled_outcome(step_id, tool_name, "cancelled");
            }
            RunControl::TimedOut => {
                let _ = self
                    .browser_runtime
                    .close_session(session, Duration::from_secs(2))
                    .await;
                return timed_out_outcome(step_id, tool_name, deadline);
            }
            RunControl::Completed(Err(err)) => {
                let _ = self
                    .browser_runtime
                    .close_session(session, Duration::from_secs(2))
                    .await;
                return browser_error_outcome(step_id, tool_name, err, deadline);
            }
            RunControl::Completed(Ok(snap)) => snap,
        };

        let candidate_results = extract_candidate_results(&snapshot, 12);
        if session.mode == BrowserSessionMode::StructuredAutomation && candidate_results.is_empty()
        {
            let _ = self
                .browser_runtime
                .close_session(session, Duration::from_secs(2))
                .await;
            return browser_error_outcome(
                step_id,
                tool_name,
                BrowserRuntimeError::NoCandidateResults,
                deadline,
            );
        }

        let screenshot = if session.mode == BrowserSessionMode::VisualGuiFallback {
            match run_with_deadline_and_cancel(
                self.observation_timeout,
                cancel,
                self.browser_runtime.capture_screenshot(
                    &session,
                    self.observation_max_bytes,
                    self.observation_timeout,
                ),
            )
            .await
            {
                RunControl::Completed(Ok(img))
                    if !img.bytes.is_empty() && img.bytes.len() <= self.observation_max_bytes =>
                {
                    Some(img)
                }
                failure => {
                    let _ = self
                        .browser_runtime
                        .close_session(session, Duration::from_secs(2))
                        .await;
                    let reason = match failure {
                        RunControl::Cancelled => {
                            return cancelled_outcome(step_id, tool_name, "cancelled");
                        }
                        RunControl::TimedOut => "screenshot timed out".to_string(),
                        RunControl::Completed(Err(err)) => err.to_string(),
                        RunControl::Completed(Ok(_)) => "empty or oversized screenshot".to_string(),
                    };
                    return unknown_outcome(
                        step_id,
                        tool_name,
                        "guest browser search dispatched without visual evidence".to_string(),
                        reason,
                    );
                }
            }
        } else {
            None
        };

        let evidence = BrowserSearchEvidence {
            mode: session.mode,
            page_url: meta.url,
            page_title: meta.title,
            candidate_results,
            screenshot_captured: screenshot.is_some(),
        };
        let observed_state = serde_json::to_string(&evidence).ok();
        let results = match evidence.mode {
            BrowserSessionMode::VisualGuiFallback => {
                "inspect the screenshot for matches".to_string()
            }
            BrowserSessionMode::StructuredAutomation => {
                format!("{} candidates", evidence.candidate_results.len())
            }
        };
        let summary = format!(
            "guest browser image search ({}) for '{}' ({}; {results})",
            provider.as_str(),
            query,
            evidence.page_url,
        );
        let _ = self
            .browser_runtime
            .close_session(session, Duration::from_secs(2))
            .await;

        ToolExecutionOutcome {
            result: ToolExecutionResult {
                step_id: step_id.clone(),
                tool_name: tool_name.to_string(),
                status: ToolExecutionStatus::Succeeded,
                error_category: None,
                summary,
                observed_state,
            },
            screenshot,
        }
    }

    async fn run_workspace_stage(
        &self,
        step_id: &PlanStepId,
        path: &crate::schema::WorkspaceRelativePath,
        deadline: Duration,
        cancel: &CancellationToken,
    ) -> ToolExecutionOutcome {
        let tool_name = "workspace_stage";
        let res = run_with_deadline_and_cancel(
            deadline,
            cancel,
            self.backend.stage_workspace_path(path, deadline),
        )
        .await;

        match res {
            RunControl::Cancelled => cancelled_outcome(step_id, tool_name, "cancelled"),
            RunControl::TimedOut => timed_out_outcome(step_id, tool_name, deadline),
            RunControl::Completed(Err(err)) => vm_error_outcome(step_id, tool_name, err),
            RunControl::Completed(Ok(receipt)) => {
                let summary = format!(
                    "staged '{}' ({} files, {} bytes, {})",
                    receipt.rel_path,
                    receipt.files_transferred,
                    receipt.bytes_transferred,
                    receipt.manifest_hash
                );
                ToolExecutionOutcome {
                    result: ToolExecutionResult {
                        step_id: step_id.clone(),
                        tool_name: tool_name.to_string(),
                        status: ToolExecutionStatus::Succeeded,
                        error_category: None,
                        summary: summary.clone(),
                        observed_state: Some(summary),
                    },
                    screenshot: None,
                }
            }
        }
    }

    async fn run_workspace_copy_back(
        &self,
        step_id: &PlanStepId,
        path: &crate::schema::WorkspaceRelativePath,
        deadline: Duration,
        cancel: &CancellationToken,
    ) -> ToolExecutionOutcome {
        let tool_name = "workspace_copy_back";
        let res = run_with_deadline_and_cancel(
            deadline,
            cancel,
            self.backend.copy_back_workspace_path(path, deadline),
        )
        .await;

        match res {
            RunControl::Cancelled => cancelled_outcome(step_id, tool_name, "cancelled"),
            RunControl::TimedOut => timed_out_outcome(step_id, tool_name, deadline),
            RunControl::Completed(Err(err)) => vm_error_outcome(step_id, tool_name, err),
            RunControl::Completed(Ok(receipt)) => {
                let summary = format!(
                    "copied back '{}' ({} files, {} bytes, {})",
                    receipt.rel_path,
                    receipt.files_transferred,
                    receipt.bytes_transferred,
                    receipt.manifest_hash
                );
                ToolExecutionOutcome {
                    result: ToolExecutionResult {
                        step_id: step_id.clone(),
                        tool_name: tool_name.to_string(),
                        status: ToolExecutionStatus::Succeeded,
                        error_category: None,
                        summary: summary.clone(),
                        observed_state: Some(summary),
                    },
                    screenshot: None,
                }
            }
        }
    }

    /// Implements the observe -> act -> observe post-action verification step for
    /// consequential GUI, shell, and filesystem write actions.
    async fn observe_after_consequential_action(
        &self,
        step_id: &PlanStepId,
        tool_name: &str,
        action_status: ToolExecutionStatus,
        action_error_category: Option<ErrorCategory>,
        action_summary: String,
        cancel: &CancellationToken,
    ) -> ToolExecutionOutcome {
        // A dispatched input can return before the compositor paints the new frame.
        // Keep the redraw allowance inside the cancellable observation deadline.
        let redraw = if matches!(
            tool_name,
            "guest_app_open"
                | "guest_editor_open"
                | "guest_xedit_open"
                | "guest_document_open"
                | "guest_control_activate"
                | "guest_sheet_input"
                | "guest_sheet_open"
                | "guest_browser_search_in"
                | "guest_browser_open_in"
        ) {
            Duration::from_millis(1600).min(self.observation_timeout / 2)
        } else if matches!(
            tool_name,
            "guest_editor_type" | "guest_xedit_type" | "guest_document_type"
        ) || (tool_name.starts_with("guest_gui_") && tool_name != "guest_gui_wait")
        {
            Duration::from_millis(600).min(self.observation_timeout / 3)
        } else {
            Duration::ZERO
        };
        let obs_res = run_with_deadline_and_cancel(self.observation_timeout, cancel, async {
            if !redraw.is_zero() {
                tokio::time::sleep(redraw).await;
            }
            self.backend
                .capture_screenshot(
                    self.observation_max_bytes,
                    self.observation_timeout - redraw,
                )
                .await
        })
        .await;

        match obs_res {
            RunControl::Completed(Ok(img)) if img.bytes.len() <= self.observation_max_bytes => {
                let observed = format!(
                    "post-action {:?} screenshot captured ({} bytes)",
                    img.format,
                    img.bytes.len()
                );
                ToolExecutionOutcome {
                    result: ToolExecutionResult {
                        step_id: step_id.clone(),
                        tool_name: tool_name.to_string(),
                        status: action_status,
                        error_category: action_error_category,
                        summary: action_summary,
                        observed_state: Some(observed),
                    },
                    screenshot: Some(img),
                }
            }
            RunControl::Completed(Ok(img)) => {
                let err = ToolError::ObservationFailed {
                    tool_name: tool_name.to_string(),
                    reason: format!(
                        "post-action screenshot {} bytes exceeds observation limit {}",
                        img.bytes.len(),
                        self.observation_max_bytes
                    ),
                };
                unknown_outcome(step_id, tool_name, action_summary, err.to_string())
            }
            RunControl::Completed(Err(vm_err)) => {
                let err = ToolError::ObservationFailed {
                    tool_name: tool_name.to_string(),
                    reason: vm_err.to_string(),
                };
                unknown_outcome(step_id, tool_name, action_summary, err.to_string())
            }
            RunControl::TimedOut => {
                let err = ToolError::ObservationFailed {
                    tool_name: tool_name.to_string(),
                    reason: format!(
                        "post-action observation timed out after {:?}",
                        self.observation_timeout
                    ),
                };
                unknown_outcome(step_id, tool_name, action_summary, err.to_string())
            }
            RunControl::Cancelled => {
                let err = ToolError::ObservationFailed {
                    tool_name: tool_name.to_string(),
                    reason: "post-action observation cancelled".to_string(),
                };
                unknown_outcome(step_id, tool_name, action_summary, err.to_string())
            }
        }
    }
}

enum RunControl<T> {
    Completed(T),
    TimedOut,
    Cancelled,
}

async fn run_with_deadline_and_cancel<F, T>(
    deadline: Duration,
    cancel: &CancellationToken,
    fut: F,
) -> RunControl<T>
where
    F: std::future::Future<Output = T>,
{
    tokio::select! {
        biased;
        () = cancel.cancelled() => RunControl::Cancelled,
        res = tokio::time::timeout(deadline, fut) => match res {
            Ok(val) => RunControl::Completed(val),
            Err(_) => RunControl::TimedOut,
        },
    }
}

fn truncate_utf8(input: &str, max_bytes: usize) -> (String, bool) {
    if input.len() <= max_bytes {
        return (input.to_string(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = input[..end].to_string();
    out.push_str("\n...[truncated]");
    (out, true)
}

fn cancelled_outcome(step_id: &PlanStepId, tool_name: &str, reason: &str) -> ToolExecutionOutcome {
    ToolExecutionOutcome {
        result: ToolExecutionResult {
            step_id: step_id.clone(),
            tool_name: tool_name.to_string(),
            status: ToolExecutionStatus::Cancelled,
            error_category: Some(ErrorCategory::Cancelled),
            summary: format!("tool '{tool_name}' {reason}"),
            observed_state: None,
        },
        screenshot: None,
    }
}

fn timed_out_outcome(
    step_id: &PlanStepId,
    tool_name: &str,
    deadline: Duration,
) -> ToolExecutionOutcome {
    ToolExecutionOutcome {
        result: ToolExecutionResult {
            step_id: step_id.clone(),
            tool_name: tool_name.to_string(),
            status: ToolExecutionStatus::TimedOut,
            error_category: Some(ErrorCategory::Timeout),
            summary: format!("tool '{tool_name}' timed out after {deadline:?}"),
            observed_state: None,
        },
        screenshot: None,
    }
}

fn vm_error_outcome(step_id: &PlanStepId, tool_name: &str, err: VmError) -> ToolExecutionOutcome {
    let category = err.category();
    let status = match category {
        ErrorCategory::Timeout => ToolExecutionStatus::TimedOut,
        ErrorCategory::Cancelled => ToolExecutionStatus::Cancelled,
        ErrorCategory::UnknownOutcome => ToolExecutionStatus::UnknownOutcome,
        ErrorCategory::Denied
        | ErrorCategory::Invalid
        | ErrorCategory::Transient
        | ErrorCategory::Permanent => ToolExecutionStatus::Failed,
    };
    ToolExecutionOutcome {
        result: ToolExecutionResult {
            step_id: step_id.clone(),
            tool_name: tool_name.to_string(),
            status,
            error_category: Some(category),
            summary: err.to_string(),
            observed_state: None,
        },
        screenshot: None,
    }
}

fn failed_outcome(
    step_id: &PlanStepId,
    tool_name: &str,
    category: ErrorCategory,
    summary: String,
    observed_state: Option<String>,
) -> ToolExecutionOutcome {
    ToolExecutionOutcome {
        result: ToolExecutionResult {
            step_id: step_id.clone(),
            tool_name: tool_name.to_string(),
            status: ToolExecutionStatus::Failed,
            error_category: Some(category),
            summary,
            observed_state,
        },
        screenshot: None,
    }
}

fn unknown_outcome(
    step_id: &PlanStepId,
    tool_name: &str,
    action_summary: String,
    observation_error: String,
) -> ToolExecutionOutcome {
    ToolExecutionOutcome {
        result: ToolExecutionResult {
            step_id: step_id.clone(),
            tool_name: tool_name.to_string(),
            status: ToolExecutionStatus::UnknownOutcome,
            error_category: Some(ErrorCategory::UnknownOutcome),
            summary: action_summary,
            observed_state: Some(observation_error),
        },
        screenshot: None,
    }
}

fn browser_error_outcome(
    step_id: &PlanStepId,
    tool_name: &str,
    err: BrowserRuntimeError,
    deadline: Duration,
) -> ToolExecutionOutcome {
    if matches!(err, BrowserRuntimeError::TimedOut { .. }) {
        return timed_out_outcome(step_id, tool_name, deadline);
    }
    failed_outcome(step_id, tool_name, err.category(), err.to_string(), None)
}
