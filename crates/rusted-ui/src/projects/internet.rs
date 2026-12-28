//! The only way to create a session grant is the local operator form.
use super::*;

pub(super) fn limit(v: &ProjectView, seconds: u64) -> String {
    if v.guest_internet == GuestInternet::Manual {
        format!(
            "This action can run for up to {seconds} seconds. VM internet stays on until you disconnect or end the session."
        )
    } else {
        format!("Guest internet access for up to {seconds} seconds.")
    }
}

pub(super) fn link(v: &ProjectView) -> AnyView {
    let (label, tone) = match v.guest_internet {
        GuestInternet::Manual => ("Internet on", "ok"),
        GuestInternet::Unconfirmed => ("Check internet", "bad"),
        GuestInternet::Changing | GuestInternet::Requested => ("VM internet", "review"),
        _ => ("VM internet", ""),
    };
    view! {
        <a href="/projects?tab=internet" class=format!("pr-net-link {tone}")
            aria-label=format!("{label} · VM internet settings") title=label>
            {icon("world")}<span>{label}</span>
        </a>
    }
    .into_any()
}

pub(super) fn button(v: &ProjectView, csrf: &str) -> AnyView {
    let end = matches!(
        v.guest_internet,
        GuestInternet::Manual | GuestInternet::Unconfirmed
    );
    let enabled = end || (v.vm_ready && v.guest_internet == GuestInternet::Idle);
    view! {
        <form action="/projects/vm/internet" method="post" class="pr-net-form">
            <input type="hidden" name="csrf_token" value=csrf.to_owned()/>
            <input type="hidden" name="revision" value=v.internet_revision.to_string()/>
            <button type="submit" name="action" value=if end {"disconnect"} else {"connect"}
                class=if end {"pr-btn danger"} else {"pr-btn primary"} disabled=!enabled>
                {icon(if end {"close"}else{"world"})}
                {if end {"Disconnect VM internet"} else {"Give VM full internet access"}}
            </button>
        </form>
    }
    .into_any()
}

pub(super) fn page(v: &ProjectView, csrf: &str) -> AnyView {
    let (label, tone, message) = match (v.vm_ready, v.guest_internet) {
        (_, GuestInternet::Unconfirmed) => (
            "Check firewall",
            "bad",
            "Disconnection could not be verified. Try Disconnect again or stop the VM and check the host firewall.",
        ),
        (_, GuestInternet::Manual) => (
            "Access on",
            "ok",
            "All apps in the Ubuntu VM can use the public internet. Disconnect here to return to approval for each operation.",
        ),
        (_, GuestInternet::Changing) => (
            "Updating",
            "review",
            "A network change is in progress. Refresh to check the result.",
        ),
        (false, _) => (
            "VM offline",
            "muted",
            "Start the Ubuntu guest to enable internet access. If the VM is missing, follow the guest and network setup in setup.md, then restart RUSTED AI.",
        ),
        (_, GuestInternet::SetupRequired) => (
            "Setup needed",
            "review",
            "Install the matching timed firewall helper and start with guest internet off. See the network setup in setup.md.",
        ),
        (_, GuestInternet::Requested) => (
            "Task in progress",
            "review",
            "A task has temporary internet access. Wait for it to finish before connecting the whole session.",
        ),
        (_, GuestInternet::Idle) => (
            "Session off",
            "muted",
            "Give every app in the Ubuntu VM access to public websites and services without a site list or repeated connection prompts.",
        ),
    };
    view! {
        <div class="pr-net-page pr-stack">
            <div>
                <div class="pr-breadcrumb"><a href="/projects">"Projects"</a>" / VM settings"</div>
                <h1>"VM internet"</h1>
            </div>
            <section class="pr-card pr-stack" aria-label="Internet access for this VM session">
                <div class="pr-between">
                    {title("world","Full internet access")}
                    <span role="status" class=format!("pr-status {tone}")>{label}</span>
                </div>
                <p>{message}</p>
                <div class="pr-net-scope">
                    <div>{icon("console")}<div><strong>"This VM session"</strong>
                        <p class="pr-help">"Access stays on until you disconnect, stop the VM or quit RUSTED AI. Closing a browser tab leaves the app running."</p>
                    </div></div>
                    <div>{icon("shield")}<div><strong>"Public internet only"</strong>
                        <p class="pr-help">"Apps can send data and download files. Host files, local networks and inbound connections stay blocked. Your Wi-Fi settings stay the same."</p>
                    </div></div>
                    <div>{icon("checks")}<div><strong>"AI approvals stay on"</strong>
                        <p class="pr-help">"Review each web action in Projects. Disconnect before starting isolated builds or console tasks."</p>
                    </div></div>
                </div>
                <div class="pr-actions">
                    {button(v,csrf)}
                    <a class="pr-btn" href="/projects?tab=internet">{icon("refresh")}"Refresh status"</a>
                </div>
            </section>
            <div class="pr-between">
                <p class="pr-help">"Internet permission is separate from connection quality or website access."</p>
                <a href="/">"Open console →"</a>
            </div>
        </div>
    }.into_any()
}
