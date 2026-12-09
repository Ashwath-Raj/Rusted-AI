//! Leptos 0.7 Control Room UI components (`#[cfg(feature = "leptos-ui")]`).
//!
//! Pure Rust/Leptos presentation and supervision state; zero JavaScript application
//! logic, zero direct QMP/SSH/SQLite/host-FS access, and strict separation of
//! `PROPOSED`, `AUTHORIZED`, `EXECUTED`, `OBSERVED`, and `VERIFIED` states.

use crate::client::{ApiClientConfig, ControlRoomApiClient, SessionCredentials};
use crate::state::{
    ApprovalPanelState, EvidenceStage, NavSection, ThemeMode, UiHealthSnapshot, UiTaskDetail,
    UiTaskSummary, classify_audit_event_stage, filter_tasks, format_safe_diff_line,
    risk_tier_badge,
};
use crate::styles::CONTROL_ROOM_CSS;
use leptos::prelude::*;
use rusted_types::{ApprovalDecision, TaskState};

fn stage_css_class(stage: EvidenceStage) -> &'static str {
    match stage {
        EvidenceStage::Proposed => "cr-badge stage-proposed",
        EvidenceStage::Authorized => "cr-badge stage-authorized",
        EvidenceStage::Executed => "cr-badge stage-executed",
        EvidenceStage::Observed => "cr-badge stage-observed",
        EvidenceStage::Verified => "cr-badge stage-verified",
    }
}

/// Root Leptos Control Room application shell.
#[component]
pub fn ControlRoomApp(
    /// Initial task list (populated via API client in CSR or SSR hydration).
    #[prop(default = Vec::new())]
    initial_tasks: Vec<UiTaskSummary>,
    /// Initial selected task detail, if any.
    #[prop(default = None)]
    initial_detail: Option<UiTaskDetail>,
    /// Initial runtime health snapshot.
    #[prop(default = UiHealthSnapshot::default())]
    initial_health: UiHealthSnapshot,
) -> impl IntoView {
    let theme = RwSignal::new(ThemeMode::Dark);
    let active_nav = RwSignal::new(NavSection::Overview);
    let sidebar_collapsed = RwSignal::new(false);
    let tasks = RwSignal::new(initial_tasks);
    let selected_detail = RwSignal::new(initial_detail);
    let health = RwSignal::new(initial_health);
    let search_query = RwSignal::new(String::new());
    let state_filter = RwSignal::new(Option::<TaskState>::None);
    let session_creds = RwSignal::new(Option::<SessionCredentials>::None);
    let api_error = RwSignal::new(Option::<String>::None);
    let approval_state = RwSignal::new(ApprovalPanelState::default());

    let client = StoredValue::new(ControlRoomApiClient::new(ApiClientConfig::default()));

    view! {
        <div class="cr-root" data-theme=move || theme.get().as_attr()>
            <style>{CONTROL_ROOM_CSS}</style>
            <div class="cr-shell">
                <nav
                    class=move || {
                        if sidebar_collapsed.get() {
                            "cr-sidebar collapsed"
                        } else {
                            "cr-sidebar"
                        }
                    }
                    aria-label="Control Room Navigation"
                >
                    <div class="cr-brand">
                        <strong>"RUSTED AI"</strong>
                        <span class="cr-subtitle">"Control Room"</span>
                    </div>
                    {NavSection::all()
                        .iter()
                        .copied()
                        .map(|section| {
                            let is_current = move || {
                                if active_nav.get() == section {
                                    Some("page")
                                } else {
                                    None
                                }
                            };
                            view! {
                                <button
                                    type="button"
                                    class="cr-nav-btn"
                                    aria-current=is_current
                                    on:click=move |_| active_nav.set(section)
                                >
                                    {section.label()}
                                </button>
                            }
                        })
                        .collect_view()}
                    <button
                        type="button"
                        class="cr-nav-btn"
                        aria-label="Toggle color theme"
                        on:click=move |_| theme.update(|t| *t = t.toggle())
                    >
                        {move || match theme.get() {
                            ThemeMode::Dark => "Theme: Dark",
                            ThemeMode::Light => "Theme: Light",
                        }}
                    </button>
                </nav>

                <main class="cr-main" role="main">
                    <header class="cr-topbar">
                        <button
                            type="button"
                            class="cr-nav-btn"
                            aria-expanded=move || (!sidebar_collapsed.get()).to_string()
                            aria-label="Toggle navigation sidebar"
                            on:click=move |_| sidebar_collapsed.update(|c| *c = !*c)
                        >
                            {move || if sidebar_collapsed.get() { "Show Menu" } else { "Hide Menu" }}
                        </button>
                        <span>
                            {move || match session_creds.get() {
                                Some(_) => "Session: Authenticated (in-memory)",
                                None => "Session: Unauthenticated (unlock in Settings)",
                            }}
                        </span>
                    </header>

                    {move || {
                        api_error.get().map(|err| {
                            view! {
                                <div class="cr-card" role="alert" aria-live="assertive">
                                    <strong>"API Notice: "</strong>
                                    <span>{err}</span>
                                </div>
                            }
                        })
                    }}

                    {move || match active_nav.get() {
                        NavSection::Overview => view! {
                            <OverviewPanel health=health tasks=tasks />
                        }.into_any(),
                        NavSection::TaskQueue | NavSection::History => view! {
                            <TaskQueuePanel
                                tasks=tasks
                                search_query=search_query
                                state_filter=state_filter
                                selected_detail=selected_detail
                            />
                            <TaskSubmitForm api_error=api_error session_creds=session_creds />
                            {move || selected_detail.get().map(|detail| view! {
                                <TaskDetailPanel
                                    detail=detail
                                    approval_state=approval_state
                                    client=client.get_value()
                                    session_creds=session_creds
                                />
                            })}
                        }.into_any(),
                        NavSection::Approvals => view! {
                            <section class="cr-card" aria-label="Pending Approvals">
                                <h2>"Pending Approvals"</h2>
                                {move || match selected_detail.get() {
                                    Some(detail) => view! {
                                        <TaskDetailPanel
                                            detail=detail
                                            approval_state=approval_state
                                            client=client.get_value()
                                            session_creds=session_creds
                                        />
                                    }.into_any(),
                                    None => view! {
                                        <p>"Select an awaiting_approval task from Task Queue to review and decide."</p>
                                    }.into_any(),
                                }}
                            </section>
                        }.into_any(),
                        NavSection::Artifacts => view! {
                            <section class="cr-card" aria-label="Task Artifacts">
                                <h2>"Artifacts & Screenshots"</h2>
                                {move || match selected_detail.get() {
                                    Some(detail) if !detail.artifacts.is_empty() => detail
                                        .artifacts
                                        .iter()
                                        .map(|art| {
                                            let url = session_creds
                                                .get()
                                                .and_then(|c| {
                                                    client
                                                        .get_value()
                                                        .artifact_request(&c, &art.task_id, &art.artifact_id)
                                                        .ok()
                                                })
                                                .map(|spec| spec.url)
                                                .unwrap_or_default();
                                            view! {
                                                <div class="cr-card">
                                                    <div>{format!("{} ({}) — {} bytes", art.artifact_id, art.media_type, art.byte_len)}</div>
                                                    <div>{format!("SHA-256: {}", art.sha256_hex)}</div>
                                                    {if art.media_type.starts_with("image/") && !url.is_empty() {
                                                        view! {
                                                            <img class="cr-screenshot" src=url alt=format!("Artifact {}", art.artifact_id) />
                                                        }.into_any()
                                                    } else {
                                                        view! { <span>"Artifact preview unavailable without authenticated fetch."</span> }.into_any()
                                                    }}
                                                </div>
                                            }
                                        })
                                        .collect_view()
                                        .into_any(),
                                    _ => view! { <p>"No artifacts loaded for the selected task."</p> }.into_any(),
                                }}
                            </section>
                        }.into_any(),
                        NavSection::RuntimeHealth => view! {
                            <RuntimeHealthPanel health=health />
                        }.into_any(),
                        NavSection::Settings => view! {
                            <SettingsPanel theme=theme session_creds=session_creds api_error=api_error />
                        }.into_any(),
                    }}
                </main>
            </div>
        </div>
    }
}

/// Overview dashboard displaying real health counts and recent activity (no fabricated metrics).
#[component]
pub fn OverviewPanel(
    /// Reactive runtime health snapshot.
    health: RwSignal<UiHealthSnapshot>,
    /// Reactive task list.
    tasks: RwSignal<Vec<UiTaskSummary>>,
) -> impl IntoView {
    view! {
        <section class="cr-card" aria-label="Operations Overview">
            <h2>"Operations Overview"</h2>
            {move || {
                let h = health.get();
                let list = tasks.get();
                let blocked_count = list.iter().filter(|t| t.state == TaskState::Blocked).count();
                let failed_count = list.iter().filter(|t| t.state == TaskState::Failed).count();
                view! {
                    <div>
                        <p>{format!("API: {} | Model: {} | VM: {}", h.api.label(), h.inference.label(), h.vm_supervisor.label())}</p>
                        <p>{format!("Active: {} | Pending Approvals: {} | Blocked: {} | Failed: {}", h.active_tasks, h.pending_approvals, blocked_count, failed_count)}</p>
                    </div>
                }
            }}
        </section>
    }
}

/// Prioritized task queue with search, status filtering, and empty/error states.
#[component]
pub fn TaskQueuePanel(
    /// Reactive task summaries.
    tasks: RwSignal<Vec<UiTaskSummary>>,
    /// Search input signal.
    search_query: RwSignal<String>,
    /// Optional state filter signal.
    state_filter: RwSignal<Option<TaskState>>,
    /// Currently selected task detail.
    selected_detail: RwSignal<Option<UiTaskDetail>>,
) -> impl IntoView {
    view! {
        <section class="cr-card" aria-label="Task Queue">
            <h2>"Task Queue"</h2>
            <div>
                <label for="cr-task-search">"Search tasks: "</label>
                <input
                    id="cr-task-search"
                    type="search"
                    placeholder="Filter by ID or objective..."
                    on:input=move |ev| search_query.set(event_target_value(&ev))
                />
                <button
                    type="button"
                    class="cr-nav-btn"
                    on:click=move |_| state_filter.set(None)
                >
                    "All States"
                </button>
                <button
                    type="button"
                    class="cr-nav-btn"
                    on:click=move |_| state_filter.set(Some(TaskState::AwaitingApproval))
                >
                    "Approval Required"
                </button>
            </div>
            {move || {
                let filtered = filter_tasks(&tasks.get(), &search_query.get(), state_filter.get());
                if filtered.is_empty() {
                    view! { <p>"No tasks match the current filter."</p> }.into_any()
                } else {
                    filtered
                        .into_iter()
                        .map(|task| {
                            let summary_clone = task.clone();
                            view! {
                                <div class="cr-card">
                                    <button
                                        type="button"
                                        class="cr-nav-btn"
                                        on:click=move |_| {
                                            selected_detail.set(Some(UiTaskDetail {
                                                summary: summary_clone.clone(),
                                                plan: None,
                                                approvals: Vec::new(),
                                                audit_events: Vec::new(),
                                                artifacts: Vec::new(),
                                                workspace_diff: Vec::new(),
                                            }));
                                        }
                                    >
                                        {format!("[{}] {} — {}", task.state, task.task_id.as_str(), task.objective)}
                                    </button>
                                </div>
                            }
                        })
                        .collect_view()
                        .into_any()
                }
            }}
        </section>
    }
}

/// Task submission form matching `SubmitTaskRequest` schema strictly.
#[component]
pub fn TaskSubmitForm(
    /// API error banner signal.
    api_error: RwSignal<Option<String>>,
    /// In-memory session credentials signal.
    session_creds: RwSignal<Option<SessionCredentials>>,
) -> impl IntoView {
    let objective = RwSignal::new(String::new());
    let grant_id = RwSignal::new(String::new());
    let submitting = RwSignal::new(false);
    let validation_msg = RwSignal::new(Option::<String>::None);

    view! {
        <section class="cr-card" aria-label="Submit New Task">
            <h3>"Submit Task"</h3>
            <label for="cr-objective">"Objective"</label>
            <textarea
                id="cr-objective"
                prop:value=move || objective.get()
                on:input=move |ev| objective.set(event_target_value(&ev))
            />
            <label for="cr-grant-id">"Optional Workspace Grant ID"</label>
            <input
                id="cr-grant-id"
                type="text"
                prop:value=move || grant_id.get()
                on:input=move |ev| grant_id.set(event_target_value(&ev))
            />
            <div>
                <button
                    type="button"
                    class="cr-btn-primary"
                    disabled=move || submitting.get()
                    on:click=move |_| {
                        if objective.get().trim().is_empty() {
                            validation_msg.set(Some("Objective must not be empty.".to_string()));
                            return;
                        }
                        if session_creds.get().is_none() {
                            api_error.set(Some("Unlock session credentials in Settings before submitting.".to_string()));
                            return;
                        }
                        submitting.set(true);
                        validation_msg.set(Some("Validated submission payload ready for API dispatch.".to_string()));
                        submitting.set(false);
                    }
                >
                    "Submit Task"
                </button>
                <button
                    type="button"
                    class="cr-nav-btn"
                    on:click=move |_| {
                        objective.set(String::new());
                        grant_id.set(String::new());
                        validation_msg.set(None);
                    }
                >
                    "Cancel / Clear"
                </button>
            </div>
            {move || validation_msg.get().map(|m| view! { <p role="status">{m}</p> })}
        </section>
    }
}

/// Selected task workspace showing plan, timeline stages, workspace diff, and approvals.
#[component]
pub fn TaskDetailPanel(
    /// Selected task detail snapshot.
    detail: UiTaskDetail,
    /// Approval guard state.
    approval_state: RwSignal<ApprovalPanelState>,
    /// API client builder.
    client: ControlRoomApiClient,
    /// In-memory session credentials.
    session_creds: RwSignal<Option<SessionCredentials>>,
) -> impl IntoView {
    let _ = (&client, &session_creds);
    let zoomed = RwSignal::new(false);

    view! {
        <section class="cr-card" aria-label="Selected Task Workspace">
            <h3>{format!("Task {} — {}", detail.summary.task_id.as_str(), detail.summary.state)}</h3>
            <p>{detail.summary.objective.clone()}</p>

            {detail.summary.terminal_summary.clone().map(|s| view! {
                <p><strong>"Outcome Summary: "</strong>{s}</p>
            })}

            {detail.plan.as_ref().map(|plan| view! {
                <div class="cr-card">
                    <h4>"Execution Plan"</h4>
                    <ul>
                        {plan.steps.iter().map(|step| view! {
                            <li>{format!("{} [{}] -> {} (timeout {}s)", step.id.as_str(), step.tool_name, step.expected_outcome, step.timeout_secs)}</li>
                        }).collect_view()}
                    </ul>
                </div>
            })}

            <div class="cr-card">
                <h4>"Live Execution Timeline"</h4>
                <ul>
                    {detail.audit_events.iter().map(|ev| {
                        let stage = classify_audit_event_stage(ev);
                        view! {
                            <li>
                                <span class=stage_css_class(stage)>{stage.label()}</span>
                                {format!(" #{} [{}] {}", ev.sequence, ev.state, ev.summary)}
                            </li>
                        }
                    }).collect_view()}
                </ul>
            </div>

            {(!detail.workspace_diff.is_empty()).then(|| view! {
                <div class="cr-card" aria-label="Workspace Diff Review">
                    <h4>"Workspace Diff"</h4>
                    <pre>
                        {detail.workspace_diff.iter().map(format_safe_diff_line).collect::<Vec<_>>().join("\n")}
                    </pre>
                </div>
            })}

            {detail.approvals.iter().map(|req| {
                let req_id_confirm = req.approval_id.clone();
                let req_id_diff = req.approval_id.clone();
                let req_for_approve = req.clone();
                let req_for_reject = req.clone();
                let needs_diff = ApprovalPanelState::requires_diff_inspection(req);
                view! {
                    <div class="cr-card" aria-label="Approval Request">
                        <span class=format!("cr-badge {}", risk_tier_badge(req.risk_tier))>
                            {format!("{:?}", req.risk_tier)}
                        </span>
                        <p>{format!("Tool: {} | Step: {} | Expires: {}", req.tool_name, req.step_id.as_str(), req.expires_at_epoch_secs)}</p>
                        <p>{req.reason.clone()}</p>
                        {needs_diff.then(|| view! {
                            <button
                                type="button"
                                class="cr-nav-btn"
                                on:click=move |_| {
                                    approval_state.update(|st| st.diff_viewed_approval_id = Some(req_id_diff.clone()));
                                }
                            >
                                "Mark Workspace Diff Inspected"
                            </button>
                        })}
                        <label>
                            <input
                                type="checkbox"
                                on:change=move |_| {
                                    approval_state.update(|st| st.confirmed_approval_id = Some(req_id_confirm.clone()));
                                }
                            />
                            " I confirm this action"
                        </label>
                        <div>
                            <button
                                type="button"
                                class="cr-btn-primary"
                                on:click=move |_| {
                                    let st = approval_state.get();
                                    if st.can_submit(&req_for_approve, ApprovalDecision::Approved, 0).is_ok() {
                                        approval_state.update(|s| s.in_flight_approval_id = Some(req_for_approve.approval_id.clone()));
                                    }
                                }
                            >
                                "Approve"
                            </button>
                            <button
                                type="button"
                                class="cr-nav-btn"
                                on:click=move |_| {
                                    let st = approval_state.get();
                                    if st.can_submit(&req_for_reject, ApprovalDecision::Rejected, 0).is_ok() {
                                        approval_state.update(|s| s.in_flight_approval_id = Some(req_for_reject.approval_id.clone()));
                                    }
                                }
                            >
                                "Reject"
                            </button>
                        </div>
                    </div>
                }
            }).collect_view()}

            <button
                type="button"
                class="cr-nav-btn"
                on:click=move |_| zoomed.update(|z| *z = !*z)
            >
                {move || if zoomed.get() { "Reset Screenshot Zoom" } else { "Toggle Screenshot Zoom" }}
            </button>
        </section>
    }
}

/// Runtime health diagnostic view displaying real subsystem statuses only.
#[component]
pub fn RuntimeHealthPanel(
    /// Reactive health snapshot.
    health: RwSignal<UiHealthSnapshot>,
) -> impl IntoView {
    view! {
        <section class="cr-card" aria-label="Runtime Health">
            <h2>"Runtime Health"</h2>
            {move || {
                let h = health.get();
                view! {
                    <ul>
                        <li>{format!("Axum API: {}", h.api.label())}</li>
                        <li>{format!("SQLite Storage: {}", h.sqlite.label())}</li>
                        <li>{format!("Inference Engine (mistral.rs): {}", h.inference.label())}</li>
                        <li>{format!("VM Supervisor (QEMU/QMP): {}", h.vm_supervisor.label())}</li>
                        <li>{format!("Guest Transport (SSH): {}", h.guest_transport.label())}</li>
                        <li>{format!("Workspace Broker: {}", h.workspace_broker.label())}</li>
                    </ul>
                }
            }}
        </section>
    }
}

/// Settings view for theme switching and in-memory-only session authentication.
#[component]
pub fn SettingsPanel(
    /// Theme signal.
    theme: RwSignal<ThemeMode>,
    /// In-memory session credentials signal.
    session_creds: RwSignal<Option<SessionCredentials>>,
    /// Error banner signal.
    api_error: RwSignal<Option<String>>,
) -> impl IntoView {
    let session_input = RwSignal::new(String::new());
    let csrf_input = RwSignal::new(String::new());

    view! {
        <section class="cr-card" aria-label="Control Room Settings">
            <h2>"Settings & Session Authentication"</h2>
            <p>"Session credentials are held strictly in memory and never stored in localStorage, sessionStorage, or URLs."</p>
            <div>
                <button
                    type="button"
                    class="cr-nav-btn"
                    on:click=move |_| theme.update(|t| *t = t.toggle())
                >
                    {move || format!("Switch Theme (Current: {})", theme.get().as_attr())}
                </button>
            </div>
            <div>
                <label for="cr-session-tok">"Session Bearer Token"</label>
                <input
                    id="cr-session-tok"
                    type="password"
                    autocomplete="off"
                    on:input=move |ev| session_input.set(event_target_value(&ev))
                />
                <label for="cr-csrf-tok">"CSRF Token"</label>
                <input
                    id="cr-csrf-tok"
                    type="password"
                    autocomplete="off"
                    on:input=move |ev| csrf_input.set(event_target_value(&ev))
                />
                <button
                    type="button"
                    class="cr-btn-primary"
                    on:click=move |_| {
                        match SessionCredentials::new(session_input.get(), csrf_input.get()) {
                            Ok(creds) => {
                                session_creds.set(Some(creds));
                                api_error.set(None);
                            }
                            Err(err) => {
                                api_error.set(Some(err.to_string()));
                            }
                        }
                    }
                >
                    "Activate In-Memory Session"
                </button>
            </div>
        </section>
    }
}
