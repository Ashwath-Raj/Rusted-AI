//! Server-rendered engineering workspace. Interactive controls use the same
//! origin-checked forms on desktop, mobile and script-free local browsers.
use leptos::prelude::*;
use rusted_types::{TaskState, project::*};

mod comparison;
mod details;
mod directory;
mod forms;
mod handoff;
mod internet;
mod personal;
mod review;

pub use details::event_time as format_project_time;

// This SSR version of Tachys emits textarea children verbatim. Escape each
// value once, including entity-like text. HTML strips the first line break
// after the opening tag, so preserve a deliberate initial blank line.
fn textarea_text(value: &str) -> String {
    let mut escaped = crate::escape_html(value);
    if escaped.starts_with(['\n', '\r']) {
        escaped.insert(0, '\n');
    }
    escaped
}

fn icon(name: &str) -> AnyView {
    let path = match name {
        "projects" => {
            "M3 6a2 2 0 0 1 2-2h5l3 3h6a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2zM3 10h18"
        }
        "console" => "M4 4h16a1 1 0 0 1 1 1v12H3V5a1 1 0 0 1 1-1ZM8 21h8M12 17v4M7 8l2 2-2 2m5 0h4",
        "plus" => "M12 5v14M5 12h14",
        "voice" => "M9 6a3 3 0 1 1 6 0v6a3 3 0 1 1-6 0zM5 11v1a7 7 0 0 0 14 0v-1M12 19v3",
        "help" => {
            "M21.5 12a9.5 9.5 0 1 1-19 0 9.5 9.5 0 0 1 19 0M9 9a3 3 0 1 1 5 2.3c-1.2 1-2 1.4-2 2.7M12 17h.01"
        }
        "search" => "M17 10.5a6.5 6.5 0 1 1-13 0 6.5 6.5 0 1 1 13 0Zm-2 4.5 5 5",
        "close" => "M6 6l12 12M18 6 6 18",
        "file" => "M5 3h9l5 5v13H5zM14 3v6h5M9 13h6m-6 4h4",
        "branch" => {
            "M6 8v8m0-8a2.5 2.5 0 1 1 .01 0M6 21a2.5 2.5 0 1 1 .01 0M18 8a2.5 2.5 0 1 1 .01 0M18 9c0 7-8 3-10 8"
        }
        "check" => "M5 12l4 4L19 6",
        "checks" => "M20 12a8.5 8.5 0 1 1-3-6.5M9 11l3 3 9-10",
        "time" => "M4 11a8 8 0 1 1 2 7M4 5v6h6m2-4v5l3 2",
        "download" => "M12 3v12m-5-5 5 5 5-5M4 16v4h16v-4",
        "shield" => "M12 3 4 6v6c0 5 5 8 8 9 3-1 8-4 8-9V6zM9 12l2 2 4-5",
        "world" => {
            "M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0M3 12h18M12 3c-6 4-6 14 0 18 6-4 6-14 0-18Z"
        }
        "sliders" => "M3 7h4m4 0h10M7 5h4v4H7zM3 17h10m4 0h4M13 15h4v4h-4z",
        "chip" => "M6 6h12v12H6zM10 10h4v4h-4zM9 3v3m6-3v3m6 3h-3m3 6h-3M9 18v3m6-3v3M3 9h3m-3 6h3",
        "message" => "M4 4h16v12H9l-5 4zM8 8h8m-8 4h5",
        "archive" => "M4 8h16v12H4zM3 4h18v4H3zM10 12h4",
        "grid" => "M3 4h7v7H3zM14 4h7v7h-7zM3 15h7v6H3zM14 15h7v6h-7z",
        "upload" => "M12 16V4m-5 5 5-5 5 5M4 16v4h16v-4",
        "list" => "M4 5h2v2H4zM10 6h10M4 11h2v2H4zM10 12h10M4 17h2v2H4zM10 18h10",
        "refresh" => "M4 11a8 8 0 0 1 14-4l2 3m0-6v6h-6M20 14a8 8 0 0 1-14 3l-2-3m0 6v-6h6",
        _ => "M4 12h15m-6-6 6 6-6 6",
    };
    view!{<svg class="pr-icon" aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d=path/></svg>}.into_any()
}

fn short(hash: &str) -> String {
    hash.chars().take(12).collect()
}
fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

fn status(state: TaskState) -> (&'static str, &'static str) {
    use TaskState::*;
    match state {
        Planning => ("Ready", "ready"),
        AwaitingApproval => ("Review needed", "review"),
        Completed => ("Verified", "ok"),
        PartiallyCompleted => ("Partial", "review"),
        Blocked => ("Blocked", "review"),
        Failed => ("Failed", "bad"),
        Cancelled => ("Cancelled", "muted"),
        TimedOut => ("Expired", "bad"),
        Queued => ("Queued", "muted"),
        Understanding => ("Reading", "ready"),
        Validating => ("Validating", "ready"),
        Executing => ("Running", "ready"),
        Observing => ("Observing", "ready"),
        Verifying => ("Verifying", "ready"),
        Recovering => ("Recovering", "review"),
    }
}

fn state_mark(task: &EngineeringTask) -> AnyView {
    let (label, class) = status(task.state);
    view! {<span class=format!("pr-status {class}")>{label}</span>}.into_any()
}

fn title(art: &str, text: &str) -> AnyView {
    view! {<h2 class="pr-section-title">{icon(art)}{text.to_owned()}</h2>}.into_any()
}

fn section(p: &Project, tab: &str) -> String {
    format!("/projects/{}?tab={tab}", p.id)
}
fn download(p: &Project, item: &str, label: &str) -> AnyView {
    // A link can outlive a review or a whole objective in an older tab.
    // Bind mutable downloads to what the operator actually saw.
    let item = match item {
        "source" | "summary" | "handoff" | "report" | "export" => format!("{item}-r{}", p.revision),
        _ => item.to_owned(),
    };
    view!{<a class="pr-btn" href=format!("/projects/{}/download/{item}",p.id)>{icon("download")}{label.to_owned()}</a>}.into_any()
}

fn setup(v: &ProjectView, csrf: &str) -> AnyView {
    let guest = if v.vm_ready {
        "Guest ready"
    } else {
        "Guest offline"
    };
    let (model, tone) = if v.inference_ready {
        ("Gemma loaded", "ok")
    } else if v.local.as_ref().is_some_and(|r| !r.files_present) {
        ("Gemma not set up", "muted")
    } else if v.local.as_ref().is_some_and(|r| {
        r.available_mib.is_none_or(|n| n < r.required_mib) || handoff::busy_gpu(r).is_some()
    }) {
        ("Check memory", "review")
    } else {
        ("Gemma idle", "muted")
    };
    let local = if v.grants.is_empty() {
        "Private projects only. To use an existing folder, add a workspace grant to your profile and restart.".to_owned()
    } else {
        format!(
            "{} available. Copying files to a writable folder always requires review.",
            count(v.grants.len(), "workspace grant")
        )
    };
    let screen = if v.vm_ready {
        "Commands and browser sessions run in the Ubuntu guest with your approval."
    } else {
        "Set up the Ubuntu guest and SSH key using setup.md. Restart the app with the guest attached to use commands and websites."
    };
    let (network, tone_network, guidance) = match (v.vm_ready, v.guest_internet) {
        (_, GuestInternet::Manual) => (
            "Full access",
            "ok",
            "Every VM app can use the public internet until you disconnect or end the session. AI actions still need approval.",
        ),
        (_, GuestInternet::Unconfirmed) => (
            "Check firewall",
            "bad",
            "Disconnection could not be verified. Retry or stop the VM.",
        ),
        (_, GuestInternet::Changing) => (
            "Updating",
            "review",
            "Refresh to see the latest permission.",
        ),
        (false, _) => (
            "Unavailable",
            "muted",
            "Start the guest to use ChatGPT web. You can prepare a handoff offline.",
        ),
        (true, GuestInternet::SetupRequired) => (
            "Check setup",
            "review",
            "Keep guest internet off by default and install the matching host firewall helper. Restart the app after setup.",
        ),
        (true, GuestInternet::Idle) => (
            "Approval required",
            "muted",
            "To check ChatGPT without sending a message, open Handoff in a web project and approve Inspect conversation.",
        ),
        (true, GuestInternet::Requested) => (
            "Access requested",
            "review",
            "The app requested temporary guest access. Check the active task for its time limit and the website for connection errors.",
        ),
    };
    view! {
        <button class="pr-health" type="button" popovertarget="pr-system"
            title="System status and setup">
            <span class="pr-sr">"System status and setup"</span>" "
            <span class=if v.vm_ready{"ok"}else{"muted"}>{guest}</span>" "
            <span class=tone>{model}</span>{icon("sliders")}
        </button>
        <section id="pr-system" popover="auto" class="pr-setup" aria-labelledby="pr-system-title">
            <div class="pr-stack">
                <div class="pr-between">
                    <h2 id="pr-system-title">"System status"</h2>
                    <button class="pr-close" type="button" popovertarget="pr-system" popovertargetaction="hide" aria-label="Close system status">{icon("close")}</button>
                </div>
                <div>{title("projects","Local workspace")}
                    <p>"Import files, review changes and run file checks offline."</p>
                    <p class="pr-help">{local}</p>
                </div>
                <div>{title("console",guest)}<p class="pr-help">{screen}</p></div>
                <div>
                    <div class="pr-between">{title("world","Guest internet")}<span class=format!("pr-status {tone_network}")>{network}</span></div>
                    <p>{guidance}</p>
                    <p class="pr-help">"Guest permissions are separate from this computer’s Wi-Fi."</p>
                    <a class="pr-net-details" href="/projects?tab=internet">"Manage VM internet →"</a>
                    {matches!(v.guest_internet, GuestInternet::Manual | GuestInternet::Unconfirmed)
                        .then(||internet::button(v,csrf))}
                </div>
                <div>{title("chip",model)}{handoff::local_settings(v)}</div>
                <div class="pr-actions"><a class="pr-btn" href="/">{icon("console")}"Open console"</a></div>
            </div>
        </section>
    }.into_any()
}

fn rail(v: &ProjectView) -> AnyView {
    let links=v.projects.iter().map(|item|{
        let active=v.selected.as_ref().is_some_and(|p|p.id==item.id);
        let (label,tone)=status(item.state);
        view!{<a href=format!("/projects/{}",item.id) aria-current=active.then_some("page") class="pr-project-row">
            {icon("projects")}<span><strong>{item.name.clone()}</strong><small class=tone>{label}</small></span>
        </a>}
    }).collect_view();
    let empty = v
        .projects
        .is_empty()
        .then(|| view! {<p class="pr-quiet">"Your projects will appear here."</p>});
    view!{
        <aside class="pr-rail" aria-label="Project navigation">
            <a class="pr-btn pr-new" href="/projects?tab=new">{icon("plus")}"New project"</a>
            <a class="pr-find" href="/projects?tab=all" aria-label="All projects"
                aria-current=v.directory.is_some().then_some("page") title="Search projects">
                {icon("search")}<span>"All projects"</span>{icon("arrow")}
            </a>
            <h2 class="pr-overline">"Recent"</h2>
            <div class="pr-projects">{links}{empty}</div>
            <div class="pr-rail-base">
                <a href="/">{icon("console")}"Live console"</a>
                <a href="/ui/memory">{icon("branch")}"Learning & memory"</a>
                <div class="pr-local">{icon("shield")}<span>"Local storage"<small>"Approval required for transfers"</small></span></div>
            </div>
        </aside>
    }.into_any()
}

fn workspace(v: &ProjectView, p: &Project, csrf: &str) -> AnyView {
    let tab = match v.tab.as_str() {
        "files" | "changes" | "checks" | "history" | "handoff" | "objective" | "export"
        | "private" => v.tab.as_str(),
        _ => "overview",
    };
    let tabs = [
        ("overview", "Overview", "grid"),
        ("files", "Files", "projects"),
        ("changes", "Changes", "branch"),
        ("checks", "Checks", "checks"),
        ("handoff", "Handoff", "message"),
        ("history", "History", "time"),
        ("export", "Delivery", "archive"),
        ("private", "Private", "shield"),
    ];
    let navigation=tabs.into_iter().map(|(key,label,art)|view!{
        <a href=section(p,key) aria-current=(key==tab).then_some("page")>{icon(art)}{label}</a>
    }).collect_view();
    let actions =
        if p.pending.is_some() || p.in_flight.is_some() || p.uncertain.is_some() || p.paused {
            review::panel(v, p, csrf)
        } else {
            ().into_any()
        };
    let content = match tab {
        "files" => details::files(v, p, csrf),
        "changes" => details::changes(v, p, csrf),
        "checks" => details::checks(v, p, csrf),
        "history" => details::history(v, p, csrf),
        "handoff" => handoff::render(v, p, csrf),
        "export" => details::deliver(p, csrf),
        "private" => personal::panel(p, csrf),
        "objective" if idle(p) => forms::intake(v, csrf),
        _ => details::overview(v, p, csrf),
    };
    let next = idle(p).then(
        || view! {<a class="pr-btn" href=section(p,"objective")>{icon("plus")}"New objective"</a>},
    );
    let private=(p.private_session && p.in_flight.is_none()).then(||view!{
        <div class="pr-card pr-between">
            <div><strong>"Private guest session"</strong><p class="pr-help">"Screenshots and other desktop tasks are paused. Close private windows in the guest before releasing it."</p></div>
            {forms::post(p,csrf,"release_browser","I closed the windows","")}
        </div>
    });
    view! {
        <div class="pr-heading">
            <div><div class="pr-breadcrumb">
                <a href="/projects?tab=all" aria-label="Browse projects">"Projects"</a>
                <span aria-hidden="true">"/"</span>
                <code title=p.id.clone()>{short(&p.id)}</code>
            </div>
                <div class="pr-row"><h1>{p.name.clone()}</h1>{state_mark(&p.task)}</div>
            </div>
            <div class="pr-actions">{next}{(tab!="export" && !p.current.files.is_empty()).then(||download(p,"source","Source ZIP"))}</div>
        </div>
        <nav class="pr-tabs" aria-label="Project sections">{navigation}</nav>
        {private}{actions}{content}
    }
    .into_any()
}

fn idle(p: &Project) -> bool {
    !p.paused && p.pending.is_none() && p.in_flight.is_none() && p.uncertain.is_none()
}

/// Render the project UI as inert, escaped HTML, with no client runtime required.
#[must_use]
pub fn render_project(v: ProjectView, csrf: &str) -> String {
    let network_page = v.selected.is_none() && v.tab == "internet";
    let display_title = v.selected.as_ref().map_or(
        if network_page {
            "VM internet"
        } else if v.directory.is_some() {
            "All projects"
        } else {
            "New project"
        },
        |p| p.name.as_str(),
    );
    let notice = v
        .notice
        .as_ref()
        .map(|message| view! {<div class="pr-alert bad" role="alert">{message.clone()}</div>});
    let running = v.selected.as_ref().is_some_and(|p| p.in_flight.is_some());
    let refresh = (running && v.watch).then(|| view! {<meta http-equiv="refresh" content="5"/>});
    let body = if network_page {
        internet::page(&v, csrf)
    } else if let Some(p) = &v.selected {
        workspace(&v, p, csrf)
    } else if let Some(directory) = &v.directory {
        directory::render(directory)
    } else {
        forms::intake(&v, csrf)
    };
    let view = view! {
        <html lang="en" data-theme="dark">
            <head>
                <meta charset="utf-8"/><meta name="viewport" content="width=device-width,initial-scale=1"/>
                <title>{format!("{display_title} · RUSTED AI")}</title>
                <link rel="stylesheet" href="/assets/control_room.css"/>
                <link rel="icon" href="/assets/rusted-ai-mark.svg" type="image/svg+xml"/>{refresh}
            </head>
            <body class="pr-body">
                <a href="#main" class="pr-skip">"Skip to workspace"</a>
                <header class="pr-top">
                    <a href="/" class="pr-brand"><img width="32" height="32" src="/assets/rusted-ai-mark.svg" alt=""/>"RUSTED AI"</a>
                    <nav aria-label="Workspaces"><a href="/">{icon("console")}"Console"</a><a href="/projects" aria-current="page">{icon("projects")}"Projects"</a></nav>
                    {internet::link(&v)}
                    {setup(&v, csrf)}
                </header>
                <div class="pr-shell">
                    {rail(&v)}
                    <main id="main" tabindex="-1" class="pr-main"><div class="pr-canvas">{notice}{body}</div></main>
                </div>
            </body>
        </html>
    };
    format!("<!doctype html>{}", view.to_html())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context_expanded(html: &str) -> Result<bool, &'static str> {
        let tag = html
            .split('<')
            .find(|part| part.starts_with("details ") && part.contains("pr-details pr-context"))
            .and_then(|part| part.split('>').next())
            .ok_or("missing context")?;
        Ok(tag
            .split_ascii_whitespace()
            .any(|attr| attr == "open" || attr.starts_with("open=")))
    }

    #[test]
    fn brief_explains_check_syntax_and_keeps_required_fields_outside_optional_sections()
    -> Result<(), &'static str> {
        let html = render_project(ProjectView::default(), "test-csrf");
        let (before, context) = html
            .split_once("pr-details pr-context")
            .ok_or("missing context")?;
        for name in ["name", "objective", "criteria"] {
            assert!(before.contains(&format!(r#"name="{name}""#)));
        }
        assert!(before.contains(r#"aria-describedby="pr-criteria-help""#));
        assert!(before.contains(r#"popovertarget="pr-criteria-guide""#));
        for example in [
            "file README.md",
            "contains index.html | Hello",
            "output ready",
            "visible Sign in",
        ] {
            assert!(before.contains(example));
        }
        assert!(context.contains(r#"name="references""#));
        assert!(!context_expanded(&html)?);
        Ok(())
    }

    #[test]
    fn guest_internet_status_separates_permissions_from_connectivity() {
        for (ready, state, expected) in [
            (
                false,
                GuestInternet::Idle,
                "Start the guest to use ChatGPT web",
            ),
            (true, GuestInternet::Idle, "approve Inspect conversation"),
            (
                true,
                GuestInternet::SetupRequired,
                "install the matching host firewall helper",
            ),
            (true, GuestInternet::Requested, "Access requested"),
        ] {
            let html = render_project(
                ProjectView {
                    vm_ready: ready,
                    guest_internet: state,
                    ..Default::default()
                },
                "test",
            );
            assert!(html.contains("Guest internet") && html.contains(expected));
            assert!(html.contains("separate from this computer’s Wi-Fi"));
            assert!(!html.contains("Connected to the internet"));
        }
    }

    #[test]
    fn offline_setup_preserves_recipe_order_and_indices() {
        let offline = render_project(ProjectView::default(), "test-csrf");
        assert!(offline.contains("Guest offline. Save commands for later"));
        assert!(offline.contains("Guest offline. You can save the brief"));
        assert!(offline.contains(r#"popovertarget="pr-system""#));
        let online = render_project(
            ProjectView {
                vm_ready: true,
                ..Default::default()
            },
            "test-csrf",
        );
        assert!(!online.contains("Guest offline."));
        for html in [offline, online] {
            let actual: Vec<_> = html
                .split("name=\"check_")
                .skip(1)
                .filter_map(|s| s.split_once('"')?.0.parse::<usize>().ok())
                .collect();
            let expected: Vec<_> = Recipe::ALL
                .iter()
                .enumerate()
                .filter_map(|(i, r)| (!r.install()).then_some(i))
                .collect();
            assert_eq!(actual, expected);
            assert_eq!(html.matches("class=\"pr-command-set\"").count(), 4);
        }
    }

    #[test]
    fn returning_to_a_draft_reveals_escaped_context_without_sending_it() -> Result<(), &'static str>
    {
        let view = ProjectView {
            draft: Some(NewProject {
                name: "Example".into(),
                grant: None,
                brief: Brief {
                    objective: "Write &lt;notes&gt;".into(),
                    dossier: "\nDraft </textarea><script>example()</script>".into(),
                    criteria: vec!["contains notes.txt | <draft>".into()],
                    checks: vec![],
                    mode: Reasoning::Local,
                    limits: Budgets::default(),
                    scope: vec!["a&b.txt".into()],
                },
                conversation: Conversation::default(),
                references: vec![],
            }),
            ..ProjectView::default()
        };
        let html = render_project(view, "test-csrf");
        assert!(context_expanded(&html)?);
        assert!(html.contains("Draft &lt;/textarea&gt;") && !html.contains("<script>"));
        assert!(html.contains("Write &amp;lt;notes&amp;gt;"));
        assert!(html.contains("contains notes.txt | &lt;draft&gt;"));
        assert!(html.contains("a&amp;b.txt"));
        assert!(html.contains("\n\nDraft &lt;"));
        Ok(())
    }
}
