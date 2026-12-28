use super::*;
use forms::{fields, post};

fn command_list(recipes: &[Recipe], limits: &Budgets) -> AnyView {
    if recipes.is_empty() {
        return view! {
            <p>"Compare the acceptance criteria with the saved files on this computer."</p>
            <p class="pr-help">"No commands will run. The guest and network stay unused."</p>
        }
        .into_any();
    }
    let rows=recipes.iter().map(|r|view!{
        <li><code>{r.argv().join(" ")}</code>{r.network().then(||view!{<span class="review">{if *r==Recipe::CargoFetch{" · crates.io · Temporary guest network"}else{" · registry.npmjs.org · Temporary guest network"}}</span>})}</li>
    }).collect_view();
    view!{<div><ol class="pr-lines">{rows}</ol><p class="pr-help">
        {format!("{} seconds per command · {} bytes of output per command",limits.command_secs,limits.output_bytes)}
    </p></div>}.into_any()
}

fn website_context(
    v: &ProjectView,
    destination: &Conversation,
    prior: bool,
    wait_secs: u64,
    max_bytes: u64,
) -> AnyView {
    let address = if !destination.url.is_empty() {
        destination.url.clone()
    } else if prior
        || destination
            .signed_out
            .as_ref()
            .is_some_and(|s| s.previous.is_some())
    {
        "Currently open chat on https://chatgpt.com/".into()
    } else {
        "New chat on https://chatgpt.com/".into()
    };
    let download = match max_bytes {
        0 => "No automated downloads.".into(),
        n if n.is_multiple_of(1_048_576) => format!("Download limit {} MiB.", n / 1_048_576),
        n if n.is_multiple_of(1024) => format!("Download limit {} KiB.", n / 1024),
        n => format!("Download limit {n} bytes."),
    };
    view! {
        <dl class="pr-route">
            <div><dt>"Access"</dt><dd>{if destination.signed_out.is_some(){"Without sign-in".to_owned()}else{destination.account.clone()}}</dd></div>
            <div><dt>"Conversation"</dt><dd>{address}</dd></div>
            <div><dt>"Guest profile"</dt><dd><code>{destination.profile.clone()}</code></dd></div>
        </dl>
        <p class="pr-help">{internet::limit(v,wait_secs)}{format!(" {download} Close unrelated guest windows first.")}</p>
    }.into_any()
}

fn description(
    v: &ProjectView,
    p: &Project,
    op: &Operation,
) -> (&'static str, &'static str, AnyView) {
    match op {
        Operation::Private{purpose,fingerprint,seconds}=>personal::review(v,p,*purpose,fingerprint,*seconds),
        Operation::Consult{request,screenshot,seconds}=>{
            let file=request.path.as_ref().map(|name|view!{<p>"Source file · "<code>{name.clone()}</code></p>});
            let screen=screenshot.as_ref().map(|id|view!{<p>"Preview · "<code class="pr-hash">{id.clone()}</code></p>});
            ("Review local request","Ask Gemma",view!{
                <p><strong>{request.purpose.label()}</strong>" · Gemma 4 E2B"</p>{file}{screen}
                <p>{request.question.clone()}</p>
                <p class="pr-help">{format!("Uses the objective and instructions. Notes, file names and matching evidence may be shortened to fit. A draft needs room for the full source file. Local inference only, up to {seconds} seconds. Any file change has a separate review.")}</p>
            }.into_any())
        }
        Operation::Apply{artifact,result,git_check}=>{
            let dry_run=git_check.map(|limits|view!{
                <p>"Before applying, check this diff against the saved files in the offline guest."</p>
                {command_list(&[Recipe::GitApplyCheck],&limits)}
            });
            let local=(git_check.is_none() && p.changes.last().is_some_and(|c|c.kind==ChangeKind::Patch))
                .then_some("Guest offline. The local Rust parser checked all paths, context and line numbers. Git verification is unavailable.");
            let description=p.changes.last().map(|c|format!("{:?} · {} · {} changed {}",c.kind,c.artifact.name,c.changes.len(),if c.changes.len()==1{"path"}else{"paths"}));
            ("Review checkpoint","Apply changes",view!{<p>{description}</p>
                <p class="pr-help">"Changes stay in this project. The previous checkpoint is preserved."</p>
                {dry_run}{local}
                <code class="pr-hash">{format!("Artifact SHA-256  {artifact}")}</code>
                <code class="pr-hash">{format!("Result SHA-256    {result}")}</code>
                {details::worktree("Before",&p.current)}
                {p.changes.last().and_then(|c| details::worktree("Proposed",&c.result))}
                {p.changes.last().map(|c|view!{<div class="pr-actions">{download(p,&c.diff,"Full diff")}{download(p,&c.result.archive,"Proposed ZIP")}</div>})}
                {comparison::render(&v.diff)}
            }.into_any())
        }
        Operation::Browser{destination,prompt,references,wait_secs,max_bytes,manual,retrieve,prior}=>{
            let rows=references.iter().map(|f|view!{<li><a href=format!("/projects/{}/download/{}",p.id,f.sha256)>{f.name.clone()}</a>
                {format!(" · {} bytes",f.size)}<code class="pr-hash">{f.sha256.clone()}</code></li>}).collect_view();
            let label=if *manual{"Start private session"}else if retrieve.is_some() && prior.is_some(){"Check existing download"}else if retrieve.is_some(){"Approve download"}else if prompt.is_some(){"Approve and send"}else{"Open and inspect"};
            let body=if *manual{
                view!{<p>"Sign in only through the guest display. No automated input, page inspection or screenshots will run. End this step when you finish."</p>}.into_any()
            }else if let Some((run,hash))=prior {
                let instruction=if let Some((_,name))=retrieve{
                    format!("Inspect the previous guest download of {name}. No link will be clicked.")
                }else{"Check the previous submission against the selected conversation. No message will be sent.".into()};
                view!{<p>{instruction}</p><code class="pr-hash">{format!("Run {run} · Expected digest {hash}")}</code>}.into_any()
            }else if let Some((hash,name))=retrieve {
                view!{<p>{format!("Download {name} from the visible response below.")}</p><code class="pr-hash">{hash.clone()}</code>}.into_any()
            }else if prompt.is_some(){
                view!{<p>"Send this text and the selected files to ChatGPT. Collect up to four files from the new response for local inspection."</p>
                    {destination.signed_out.is_some().then(||view!{<p class="pr-help">"If no download is available, the app can assemble up to eight files from a complete text reply (48 KiB). Review the diff before applying."</p>})}
                    <pre tabindex="0" class="pr-pre">{v.handoff.clone()}</pre>
                    <p>{format!("{} bytes of text · {}", v.handoff.len(), count(references.len(),"selected attachment"))}</p><ul class="pr-lines">{rows}</ul>}.into_any()
            }else{view!{<p>"Inspect the visible conversation without submitting a message."</p>}.into_any()};
            ("Review ChatGPT web access",label,view!{
                {website_context(v, destination, prior.is_some(), *wait_secs, *max_bytes)}
                {body}
            }.into_any())
        }
        Operation::Check{recipes,limits,cache}=>{
            let reuse=cache.as_ref().map(|c|view!{
                <p>{format!("Reuse {} cached files ({} bytes) in a fresh guest build. No network fallback.",c.files,c.bytes)}</p>
                <code class="pr-hash">{format!("Original run {} · SHA-256 {}",c.run,c.sha256)}</code>
            });
            let retain=recipes.first().is_some_and(|r|r.network()).then(||view!{
                <p class="pr-help">"The guest can keep up to 64 MiB of registry packages and metadata from this install for offline reuse in this project."</p>
            });
            ("Review verification","Run checks",view!{<div>{reuse}{command_list(recipes,limits)}{retain}</div>}.into_any())
        }
        Operation::CopyBack{grant,paths,..}=>("Review host transfer","Copy approved files",view!{
            <p>{format!("Write {} to the host workspace “{grant}”. Existing files are backed up. No host files will be removed.",count(paths.len(),"file"))}</p>
            {details::worktree("Host before transfer",&p.host)}
            <pre tabindex="0" class="pr-pre">{paths.join("\n")}</pre>
            <div class="pr-actions">{download(p,&format!("transfer-r{}",p.revision),"Host transfer diff")}</div>
            {comparison::render(&v.diff)}
        }.into_any()),
        Operation::Delete=>("Remove this project?","Delete permanently",view!{
            <p>{format!("Remove “{}”, its private files, objectives, approvals and evidence from RUSTED AI. Files copied to your workspace and conversations on the website stay where they are.",p.name)}</p>
        }.into_any()),
    }
}

fn running(op: &Operation) -> (&'static str, &'static str, &'static str) {
    use rusted_types::personal::Purpose;
    match op {
        Operation::Consult { .. } => (
            "chip",
            "Asking Gemma locally",
            "No project files leave this computer.",
        ),
        Operation::Browser {
            prompt: Some(_), ..
        } => (
            "world",
            "ChatGPT web · Sending approved context",
            "The guest browser can send the reviewed prompt and attachments. Waiting for a complete reply.",
        ),
        Operation::Browser { prior: Some(_), .. } => (
            "world",
            "ChatGPT web · Checking previous activity",
            "Inspecting the original conversation or download without repeating the action.",
        ),
        Operation::Browser {
            retrieve: Some(_), ..
        } => (
            "world",
            "ChatGPT web · Downloading",
            "The selected file will be inspected in private staging.",
        ),
        Operation::Browser { .. } => (
            "world",
            "ChatGPT web · Inspecting",
            "Checking the visible conversation without submitting a message.",
        ),
        Operation::Private {
            purpose: Purpose::Submit,
            ..
        } => (
            "world",
            "Private website · Submitting once",
            "Waiting for visible confirmation. Keep the selected page open.",
        ),
        Operation::Private {
            purpose: Purpose::Prepare,
            ..
        } => (
            "world",
            "Private website · Filling approved details",
            "The site can see these fields. Submission requires a separate review.",
        ),
        Operation::Private { .. } => (
            "world",
            "Private website · Checking the page",
            "Reading the visible destination without sending anything.",
        ),
        Operation::Check { recipes, .. } if recipes.iter().any(|r| r.network()) => (
            "world",
            "Guest checks · Registry access approved",
            "Only the first dependency step can use the guest network. Later checks run offline.",
        ),
        Operation::Check { .. } => (
            "checks",
            "Running checks",
            "Comparing results with your acceptance criteria.",
        ),
        Operation::Apply { .. } => (
            "branch",
            "Checking the change",
            "The previous checkpoint will be preserved.",
        ),
        Operation::CopyBack { .. } => (
            "archive",
            "Transferring files",
            "Checking the approved files against the host workspace.",
        ),
        Operation::Delete => (
            "shield",
            "Removing project",
            "Deleting the local project and its private files.",
        ),
    }
}

fn network_limit(v: &ProjectView, operation: &Operation) -> Option<AnyView> {
    let seconds = match operation {
        Operation::Browser { wait_secs, .. } => *wait_secs,
        Operation::Private { seconds, .. } => *seconds,
        Operation::Check {
            recipes, limits, ..
        } if recipes.first().is_some_and(|r| r.network()) => {
            limits.command_secs.min(limits.runtime_secs)
        }
        _ => return None,
    };
    let duration = if seconds.is_multiple_of(60) {
        format!("{} min", seconds / 60)
    } else {
        format!("{seconds} s")
    };
    if v.guest_internet == GuestInternet::Manual {
        return Some(view! {<p class="pr-help pr-network-limit">
            {icon("world")}<span><strong>{format!("Action · up to {duration}")}</strong>
            " VM internet stays on after this step. "<a href="/projects?tab=internet">"Manage access"</a></span>
        </p>}.into_any());
    }
    Some(
        view! {<p class="pr-help pr-network-limit">
            {icon("world")}<span><strong>{format!("Guest internet · up to {duration}")}</strong>
            " Access ends when this step finishes or times out. Your Wi-Fi stays unchanged."</span>
        </p>}
        .into_any(),
    )
}

pub(super) fn panel(v: &ProjectView, p: &Project, csrf: &str) -> AnyView {
    let action = format!("/projects/{}", p.id);
    if let Some(claim) = &p.in_flight {
        let destination = section(
            p,
            if v.tab == "private" {
                "private"
            } else {
                "overview"
            },
        );
        let limit = network_limit(v, &claim.operation);
        let progress = if v.watch {
            view! {<div class="pr-actions"><small>"Checking every 5 seconds"</small>
            <a class="pr-btn" href=destination>"Stop updates"</a></div>}
            .into_any()
        } else {
            view!{<div class="pr-actions"><a class="pr-btn" href=destination.clone()>{icon("refresh")}"Refresh"</a>
                <a class="pr-btn" href=format!("{destination}&watch=true")>"Follow progress"</a></div>}.into_any()
        };
        if matches!(
            claim.operation,
            Operation::Browser { manual: true, .. }
                | Operation::Private {
                    purpose: rusted_types::personal::Purpose::Visit,
                    ..
                }
        ) {
            return view!{<section class="pr-card pr-stack pr-review"><div class="pr-between">
                {title("shield","Private sign-in")}{post(p,csrf,"cancel",if v.guest_internet == GuestInternet::Manual {"End sign-in step"} else {"End network access"},"primary")}
            </div><p role="status">{p.task.note.clone()}</p>{limit}{progress}</section>}.into_any();
        }
        let controls=matches!(claim.operation,Operation::Browser{..}|Operation::Private{..}|Operation::Check{..}|Operation::Apply{..}|Operation::Consult{..}).then(||view!{
            <div class="pr-actions">{post(p,csrf,"pause","Take control","")}{post(p,csrf,"cancel","Cancel","danger")}</div>
        });
        let (symbol, heading, explanation) = running(&claim.operation);
        return view! {<section class="pr-card pr-stack pr-emphasis"><div class="pr-between">
            {title(symbol,heading)}{controls}</div><p role="status">{explanation}</p>{limit}{progress}
        </section>}
        .into_any();
    }
    if p.uncertain.is_some() && p.pending.is_none() {
        if p.uncertain
            .as_ref()
            .is_some_and(|c| matches!(c.operation, Operation::Private { .. }))
        {
            return view!{<section class="pr-card pr-stack pr-review">{title("shield","Check the interrupted private action")}
                <p>{p.task.note.clone()}</p><p>"Leave the original page open. Only a read-only check is available here."</p>
                {post(p,csrf,"private_inspect","Review page check","")}
            </section>}.into_any();
        }
        let observe = match p.uncertain.as_ref().map(|claim| &claim.operation) {
            Some(Operation::Check { .. }) => Some(post(
                p,
                csrf,
                "inspect_check",
                "Recheck command receipts",
                "",
            )),
            Some(Operation::Browser { .. })
                if p.task.brief.mode == Reasoning::ChatGptWeb =>
            {
                Some(view!{
                    <div class="pr-stack">
                        <p class="pr-help">{if p.conversation.signed_out.is_some(){"Keep the same guest window open. Inspection checks the last prompt without sending another message."}else{"If the guest restarted, sign in privately and open the original conversation. Inspection checks the last prompt without sending another message."}}</p>
                        <div class="pr-actions">
                            {post(p, csrf, "observe", "Inspect conversation", "primary")}
                            {p.conversation.signed_out.is_none().then(||post(p, csrf, "sign_in", "Private sign-in", ""))}
                        </div>
                    </div>
                }.into_any())
            }
            _ => None,
        };
        return view!{<section class="pr-card pr-stack pr-review">{title("shield","Check the interrupted action")}
            <p>{p.task.note.clone()}</p>
            <form class="pr-stack" method="post" action=action>{fields(p,csrf)}
                <label class="pr-label">"What did you observe?"<textarea name="observation" rows="2" required maxlength="1000"></textarea></label>
                <div class="pr-actions"><button type="submit" class="pr-btn" name="action" value="reconcile">"Record observation"</button></div>
            </form>{observe}
        </section>}.into_any();
    }
    if p.paused {
        return view!{<section class="pr-card pr-stack pr-review">{title("shield","Operator control")}
            <p>{p.task.note.clone()}</p>
            <div class="pr-actions">{post(p,csrf,"resume","Recheck and resume","primary")}{post(p,csrf,"cancel","Cancel","danger")}</div>
        </section>}.into_any();
    }
    let Some(pending) = &p.pending else {
        return ().into_any();
    };
    let private = matches!(pending.operation, Operation::Private { .. });
    if private && v.tab != "private" {
        return view!{<section class="pr-card pr-between pr-review">{title("shield","Private review needed")}
            <a class="pr-btn" href=section(p,"private")>"View privately"</a></section>}.into_any();
    }
    let (heading, confirm, body) = description(v, p, &pending.operation);
    let style = if matches!(
        pending.operation,
        Operation::Delete
            | Operation::Private {
                purpose: rusted_types::personal::Purpose::Submit,
                ..
            }
    ) {
        "pr-btn danger"
    } else {
        "pr-btn primary"
    };
    let ttl = pending.request.expires_at_epoch_secs;
    let active = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .is_ok_and(|t| t.as_secs() < ttl);
    // This page does not run a clock. A relative countdown would go stale.
    let time = if active {
        format!("Expires {}", details::event_time(ttl))
    } else {
        "Expired".to_owned()
    };
    let revise = (active
        && matches!(
            pending.operation,
            Operation::Browser {
                prompt: Some(_),
                ..
            }
        ))
    .then(|| {
        view! {
            <details class="pr-details"><summary>"Change instructions or attachments"</summary>
                {forms::handoff(p,csrf,Some(&pending.request.approval_id))}
            </details>
        }
    });
    let guest = pending.operation.needs_guest();
    let unavailable = guest && !v.vm_ready;
    let may_take_time = guest || matches!(pending.operation, Operation::Consult { .. });
    let hint = if unavailable && active {
        forms::guest_setup("Guest offline. Start the guest to approve this review. If it expires, request a new one.").into_any()
    } else {
        ().into_any()
    };
    let watch=(active && !unavailable && may_take_time).then(||view!{
        <label class="pr-option"><input type="checkbox" name="watch"/>"Refresh every 5 seconds while this runs"</label>
    });
    let buttons = if !active {
        view!{
        <button type="submit" class="pr-btn" name="action" value="reject">"Dismiss expired review"</button>
    }.into_any()
    } else {
        view! {
            <button type="submit" class="pr-btn" name="action" value="reject">"Reject"</button>
            <button type="submit" class=style name="action" value="approve" disabled=unavailable>{confirm}</button>
        }
        .into_any()
    };
    view!{<section class="pr-card pr-review pr-stack">
        <div class="pr-between">{title("shield",heading)}<span class="pr-overline review">{time}</span></div>
        {hint}{body}{revise}
        <form action=action method="post" class="pr-between">
            {fields(p,csrf)}<input type="hidden" name="approval_id" value=pending.request.approval_id.clone()/>
            {private.then(||view!{<input type="hidden" name="return_tab" value="private"/>})}
            <div><small>{format!("One use · {:?} risk · {}",pending.request.risk_tier,short(&p.current.tree))}</small>{watch}</div>
            <div class="pr-actions">{buttons}</div>
        </form>
    </section>}.into_any()
}
