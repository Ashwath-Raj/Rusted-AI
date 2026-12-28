use super::*;

pub(super) fn fields(p: &Project, csrf: &str) -> AnyView {
    view!{<input type="hidden" name="csrf_token" value=csrf.to_owned()/><input type="hidden" name="revision" value=p.revision/>}.into_any()
}
pub(super) fn post(p: &Project, csrf: &str, key: &str, label: &str, tone: &str) -> AnyView {
    view!{<form class="pr-inline" action=format!("/projects/{}",p.id) method="post">
        {fields(p,csrf)}<button class=format!("pr-btn {tone}") name="action" value=key.to_owned() type="submit">{label.to_owned()}</button>
    </form>}.into_any()
}

pub(super) fn handoff(p: &Project, csrf: &str, prior: Option<&str>) -> AnyView {
    let files = p
        .references
        .iter()
        .map(|r| {
            view! {
                <label class="pr-option"><input type="checkbox" name=format!("ref_{}",r.sha256)/>
                    {r.name.clone()}<small>{short(&r.sha256)}</small></label>
            }
        })
        .collect_view();
    let sources=(!p.current.files.is_empty()).then(||{
        let rows=p.current.files.iter().enumerate().map(|(i,path)|view!{
            <label class="pr-option"><input type="checkbox" name=format!("source_{i}")/><code>{path.clone()}</code></label>
        }).collect_view();
        view!{<details class="pr-details"><summary>{format!("Choose source files · {}",p.current.files.len())}</summary>
            <div class="pr-select-files">{rows}</div></details>}
    });
    let diff=p.changes.iter().rev().find(|c|c.accepted==Some(true) && c.result.tree==p.current.tree).map(|c|view!{
        <label class="pr-option"><input type="checkbox" name="share_diff"/>"Last accepted diff"<small>{short(&c.diff)}</small></label>
    });
    let screen=p.matching_report().and_then(|r|r.screenshot.as_ref()).map(|hash|view!{
        <label class="pr-option"><input type="checkbox" name="share_screen"/>"Latest preview image"<small>{short(hash)}</small></label>
    });
    let replacement=prior.map(|id|view!{
        <input type="hidden" name="replaces" value=id.to_owned()/>
        <p class="pr-help">"Choose all files and instructions for the new review. This replaces the previous selection without sending anything."</p>
    });
    let label = if prior.is_some() {
        "Update review"
    } else {
        "Review prompt"
    };
    let has_files =
        !p.references.is_empty() || diff.is_some() || screen.is_some() || sources.is_some();
    let form_id = if prior.is_some() {
        "pr-revise"
    } else {
        "pr-message"
    };
    view!{
        <form class="pr-stack" id=form_id method="post" action=format!("/projects/{}",p.id)>
            {fields(p,csrf)}{replacement}
            <label class="pr-label">"Instructions for this turn"<textarea name="turn_note" rows="2" maxlength="4096" placeholder="Optional follow-up for this message"></textarea></label>
            {if has_files {
                view!{<div><h3>"Share with ChatGPT"</h3><p class="pr-help">"Only checked files will be attached. Up to 8 files and 2 MiB in total."</p>
                    {files}{diff}{screen}{sources}
                </div>}.into_any()
            } else {
                view!{<p class="pr-help">"Text only. Add references in "<a href=section(p,"files")>"Files"</a>" if you need attachments."</p>}.into_any()
            }}
        </form>
        <div class="pr-actions">
            <button class="pr-btn primary" type="submit" form=form_id name="action" value="send">{label}</button>
            {prior.is_none().then(||post(p,csrf,"observe","Inspect conversation",""))}
            {(prior.is_none() && p.conversation.signed_out.is_none()).then(||post(p,csrf,"sign_in","Private sign-in",""))}
        </div>
    }.into_any()
}

pub(super) fn upload(p: &Project, csrf: &str, reference: bool) -> AnyView {
    let prompt = if reference {
        "Add a local reference"
    } else {
        "Import a change"
    };
    let help = if reference {
        "Keep a brief, text file or design image here. Select it separately before sending."
    } else {
        "Choose a source ZIP, unified diff or single file. Review the changes before applying."
    };
    let settings=(!reference).then(||view!{
        <details class="pr-details"><summary>"Import options"</summary>
            <label class="pr-label">"Target for a single file"<input name="path" placeholder="src/main.rs" maxlength="320"/></label>
            <label class="pr-option"><input type="checkbox" name="replace"/>"Treat ZIP as a full replacement"</label>
            <p class="pr-help">"A replacement removes omitted files from the local checkpoint. The host is unchanged."</p>
        </details>
    });
    view!{<form class="pr-card pr-stack" method="post" action=format!("/projects/{}/upload",p.id) enctype="multipart/form-data">
        {fields(p,csrf)}<input type="hidden" name="action" value=if reference{"reference"}else{"import"}/>
        <input type="hidden" name="base" value=p.current.tree.clone()/>
        <div>{title("upload",prompt)}<p class="pr-help">{help}</p></div>
        <input id=if reference{"pr-reference-file"}else{"pr-change-file"} class="pr-upload" type="file" name="file" required aria-label=prompt/>
        {settings}
        <div class="pr-actions"><button class="pr-btn" type="submit">{if reference{"Save reference"}else{"Inspect changes"}}{icon("arrow")}</button></div>
    </form>}.into_any()
}

fn criteria(brief: Option<&Brief>) -> AnyView {
    let examples = [
        ("file README.md", "The file exists in the checked project."),
        (
            "contains index.html | Hello",
            "The file contains this exact text.",
        ),
        (
            "output ready",
            "A successful guest command prints this text.",
        ),
        (
            "visible Sign in",
            "Preview web page finds this label in the guest browser.",
        ),
    ]
    .into_iter()
    .map(|(syntax, help)| {
        view! {
            <div><dt><code>{syntax}</code></dt><dd>{help}</dd></div>
        }
    })
    .collect_view();
    view!{
        <div>
            <div class="pr-between pr-criteria-label">
                <label for="pr-criteria">"Acceptance criteria"</label>
                <button type="button" class="pr-guide-link" popovertarget="pr-criteria-guide">
                    {icon("help")}"Examples"
                </button>
            </div>
            <section id="pr-criteria-guide" class="pr-setup pr-guide" popover="auto" aria-labelledby="pr-guide-title">
                <div class="pr-between">
                    <h2 id="pr-guide-title">"Acceptance criteria"</h2>
                    <button class="pr-close" type="button" popovertarget="pr-criteria-guide" popovertargetaction="hide" aria-label="Close examples">{icon("close")}</button>
                </div>
                <p class="pr-help">"Use up to 32 checks, one per line. Text matching is case-sensitive."</p>
                <dl>{examples}</dl>
                <p class="pr-help">"Select guest commands under Execution for output and preview checks. Other wording stays unverified."</p>
            </section>
            <textarea id="pr-criteria" class="pr-code" rows="3" name="criteria" aria-describedby="pr-criteria-help"
                placeholder="file README.md" required>{brief.map(|b|textarea_text(&b.criteria.join("\n"))).unwrap_or_default()}</textarea>
            <p class="pr-help" id="pr-criteria-help">"One check per line. Use "<code>"file README.md"</code>" to check that a file exists."</p>
        </div>
    }.into_any()
}

pub(super) fn guest_setup(help: &'static str) -> AnyView {
    view! {
        <div class="pr-guest-note">
            <p class="pr-help">{help}</p>
            <button type="button" class="pr-guide-link" popovertarget="pr-system">
                {icon("sliders")}"Guest setup"
            </button>
        </div>
    }
    .into_any()
}

fn guest_recipes(brief: Option<&Brief>) -> AnyView {
    // The API reads the original indices in order. Group adjacent commands
    // without sorting, renumbering or constructing shell commands.
    let rows = Recipe::ALL
        .iter()
        .enumerate()
        .filter_map(|(index, recipe)| {
            let group = match recipe {
                Recipe::CargoFmt | Recipe::CargoClippy | Recipe::CargoBuild | Recipe::CargoTest => {
                    "Rust checks"
                }
                Recipe::NpmLint | Recipe::NpmBuild | Recipe::NpmTest => "npm scripts",
                Recipe::Pytest | Recipe::GoTest | Recipe::MakeTest | Recipe::NodeCheck => {
                    "Other checks"
                }
                Recipe::CargoRun | Recipe::MakeRun | Recipe::Preview => "Run and preview",
                _ => return None,
            };
            Some((group, index, *recipe))
        })
        .collect::<Vec<_>>();
    rows.chunk_by(|a,b| a.0 == b.0).map(|section| {
        let choices = section.iter().map(|(_,i,r)| {
            let label = if *r == Recipe::Preview {
                "Preview web page · Brave".into()
            } else {
                r.argv().join(" ")
            };
            view!{<label class="pr-option">
                <input type="checkbox" name=format!("check_{i}") checked=brief.is_some_and(|b| b.checks.contains(r))/>
                <code>{label}</code>
            </label>}
        }).collect_view();
        view!{<fieldset class="pr-command-set"><legend>{section[0].0}</legend>{choices}</fieldset>}
    }).collect_view().into_any()
}

fn execution(
    b: Option<&Brief>,
    conversation: Option<&Conversation>,
    continuing: bool,
    ready: bool,
) -> AnyView {
    let web = b.is_some_and(|b| b.mode == Reasoning::ChatGptWeb);
    let mut c = conversation.cloned().unwrap_or_default();
    let account_mode = c.signed_out.is_none() && !c.account.is_empty();
    let resume_chat = c.signed_out.is_some().then(|| {
        let session = std::mem::take(&mut c.profile);
        c.url.clear();
        view! {
            <input type="hidden" name="guest_session" value=session/>
            <label class="pr-option"><input type="checkbox" name="fresh_chat"/>
                "Start a fresh chat in a separate window"</label>
        }
    });
    let install = b
        .and_then(|brief| brief.checks.first())
        .copied()
        .filter(|r| r.install());
    let selections = guest_recipes(b);
    let limits = b.map(|brief| brief.limits).unwrap_or_default();
    let counters=[
        ("turns","Web turns",u64::from(limits.turns),1,12),("patches","Changes",u64::from(limits.patches),1,24),
        ("commands","Commands",u64::from(limits.commands),1,64),("runtime_secs","Total seconds",limits.runtime_secs,1,7200),
        ("command_secs","Seconds per command",limits.command_secs,1,300),("browser_secs","Seconds per turn",limits.browser_secs,1,600),
        ("output_bytes","Output bytes",limits.output_bytes as u64,256,65536),("download_bytes","Download bytes",limits.download_bytes,1,33554432)
    ].into_iter().map(|(key,label,n,min,max)|view!{
        <label class="pr-label">{label}<input type="number" name=key value=n min=min max=max required/></label>
    }).collect_view();
    view!{<div class="pr-stack">
        <div class="pr-card pr-stack pr-mode">
            {title("chip","Reasoning")}
            <fieldset class="pr-choice"><legend class="pr-sr">"Reasoning mode"</legend>
                <label><input name="mode" type="radio" value="local" checked=!web/>{icon("console")}"Local"</label>
                <label><input name="mode" type="radio" value="web" checked=web/>{icon("world")}"ChatGPT web"</label>
            </fieldset>
            <p class="pr-help pr-local-info">"Keep the brief and files on this computer. Checkpoints and file checks work offline."</p>
            <div class="pr-remote pr-stack">
                {(!ready).then(||guest_setup("Guest offline. You can save the brief now and connect after setup."))}
                <label class="pr-label">"ChatGPT access"
                    <select name="web_access">
                        <option value="guest" selected=!account_mode>"Without sign-in"</option>
                        <option value="account" selected=account_mode>"Signed-in account"</option>
                    </select>
                </label>
                <div class="pr-guest-chat pr-stack">
                    <p class="pr-help">"Keep the guest window open for follow-ups. If ChatGPT requires sign-in, the task pauses."</p>
                    {resume_chat}
                </div>
                <div class="pr-account-chat pr-stack">
                    <label class="pr-label">"Visible account name"<input type="text" name="account" autocomplete="off" placeholder="Name shown in ChatGPT" value=c.account maxlength="96"/></label>
                    <label class="pr-label">"Guest profile"<input type="text" name="profile" maxlength="48" value=if c.profile.is_empty(){"projects".into()}else{c.profile}/></label>
                    <label class="pr-label">"Conversation URL"<input type="text" inputmode="url" name="url" value=c.url placeholder="Leave blank for a new chat" autocomplete="off"/></label>
                    <p class="pr-help">"Sign in yourself in the guest browser. Never enter a password here."</p>
                </div>
                <p class="pr-help">"You review each prompt and attachment before sending it to ChatGPT."</p>
            </div>
        </div>
        <div class="pr-card pr-stack">
            {title("sliders","Execution")}
            <details class="pr-details pr-commands"><summary>"Guest commands"<span class="pr-selected-mark">"Selected"</span></summary>
                {(!ready).then(||guest_setup("Guest offline. Save commands for later or leave them empty for file checks."))}
                <label class="pr-label">"Dependencies"<select name="install">
                    <option value="" selected=install.is_none()>"Skip installation"</option>
                    <option value="cargo" selected=install==Some(Recipe::CargoFetch)>"Cargo · crates.io (online)"</option>
                    <option value="npm" selected=install==Some(Recipe::NpmCi)>"npm · registry (online)"</option>
                    <option value="cargo_cached" disabled=!continuing selected=install==Some(Recipe::CargoCached)>"Cargo · guest cache (offline)"</option>
                    <option value="npm_cached" disabled=!continuing selected=install==Some(Recipe::NpmCached)>"npm · guest cache (offline)"</option>
                </select></label>
                <p class="pr-help">"Online installs need approval. A later objective can reuse the same guest’s packages if the manifests and lockfile match."</p>
                <p class="pr-help">"Commands run from top to bottom. Choose up to eight steps, including installation."</p>
                <div class="pr-choices">{selections}</div>
                <p class="pr-help">"Preview opens a built or root index.html in the guest and saves a screenshot."</p>
            </details>
            <details class="pr-details"><summary>"File scope"</summary>
                <label class="pr-label">"Allowed paths"<textarea name="scope" rows="4" placeholder="src/&#10;README.md">{b.map(|b|textarea_text(&b.scope.join("\n"))).unwrap_or_default()}</textarea></label>
                <p class="pr-help">"One file or directory per line. Leave blank to allow all eligible project files."</p>
            </details>
            <details class="pr-details"><summary>"Run limits"</summary><div class="pr-pair">{counters}</div></details>
        </div>
    </div>}.into_any()
}

pub(super) fn intake(v: &ProjectView, csrf: &str) -> AnyView {
    let p = v.selected.as_ref();
    let draft = v.draft.as_ref();
    let b = draft.map(|d| &d.brief).or_else(|| p.map(|p| &p.task.brief));
    let action = p.map_or_else(
        || "/projects/intake".into(),
        |p| format!("/projects/{}/intake", p.id),
    );
    let lead=p.is_none().then(||view!{
        <div class="pr-heading">
            <div><div class="pr-breadcrumb"><a href="/projects?tab=all" aria-label="Browse projects">"Projects"</a><span aria-hidden="true">"/"</span>"Create"</div>
            <h1>"New project"</h1><p class="pr-subtitle">"Set the goal, choose a workspace and define what counts as done."</p></div>
        </div>
    });
    let init = if let Some(p) = p {
        view!{<input type="hidden" name="action" value="continue"/><input type="hidden" name="revision" value=p.revision/>
            <p class="pr-alert">"Start from the current checkpoint. The previous objective and evidence stay in History."</p>
        }.into_any()
    } else {
        let grants=v.grants.iter().map(|(name,write)|view!{
            <option value=name.clone() selected=draft.and_then(|d|d.grant.as_ref())==Some(name)>{format!("{} · {}",name,if *write{"Staged writes"}else{"Read only"})}</option>
        }).collect_view();
        view!{<div class="pr-pair">
            <label class="pr-label">"Project name"<input type="text" name="name" value=draft.map(|d|d.name.clone()).unwrap_or_default() placeholder="e.g. Portfolio site" required maxlength="100" autocomplete="off"/></label>
            <label class="pr-label">"Workspace"<select name="grant"><option value="">"New private workspace"</option>{grants}</select></label>
        </div>}.into_any()
    };
    let action_label = if p.is_some() {
        "Start objective"
    } else {
        "Create project"
    };
    let files=p.is_none().then(||view!{
        <label class="pr-label"><span>"Reference files"<small>"Private · optional"</small></span>
            <input type="file" name="references" multiple/>
            <small>"Up to eight files, 2 MiB total. Select files separately for each website message."</small>
        </label>
    });
    let voice=v.speech.as_ref().map(|name|view!{
        <details class="pr-details"><summary>{icon("voice")}{format!("Use a recording · {name}")}</summary>
            <p class="pr-help">"16-bit PCM WAV, up to 28 seconds and 2 MiB. Audio stays in memory. Review every transcript. Hindi accuracy was poor in testing. Other regional languages are experimental."</p>
            <div class="pr-pair">
                <label class="pr-label">"Recording"<input type="file" name="recording" accept=".wav,audio/wav"/></label>
                <label class="pr-label">"Language"<select name="language">
                    <option value="en">"English"</option><option value="auto">"Detect automatically"</option>
                    <option value="hi">"Hindi"</option><option value="kn">"Kannada"</option>
                    <option value="ta">"Tamil"</option><option value="te">"Telugu"</option>
                    <option value="ml">"Malayalam"</option><option value="mr">"Marathi"</option>
                    <option value="bn">"Bengali"</option><option value="gu">"Gujarati"</option><option value="ur">"Urdu"</option>
                </select></label>
            </div><button class="pr-btn" type="submit" formnovalidate name="intent" value="transcribe">"Transcribe and review"</button>
        </details>
    });
    let review=draft.is_some().then(||view!{<p role="status" class="pr-alert">{if v.notice.is_some(){"Your draft is below. Reselect any reference files before submitting."}else{"Review your draft. Reselect any reference files before submitting."}}</p>});
    let cancel = p.map(|p| view! {<a class="pr-btn" href=section(p,"overview")>"Cancel"</a>});
    view!{
        {lead}
        <form method="post" action=action enctype="multipart/form-data" class="pr-intake">
            <input type="hidden" name="csrf_token" value=csrf.to_owned()/>
            <div class="pr-split">
                <section class="pr-card pr-stack">
                    {title("file",if p.is_some(){"Next objective"}else{"Project brief"})}
                    {init}
                    {review}
                    <label class="pr-label">"Objective"<textarea rows="3" name="objective" placeholder="Describe the change you want to build or verify…" required maxlength="4096">{draft.map(|d|textarea_text(&d.brief.objective)).unwrap_or_default()}</textarea></label>
                    {criteria(b)}
                    <details class="pr-details pr-context" open=b.is_some_and(|b| !b.dossier.is_empty())>
                        <summary>{icon("file")}{if p.is_some(){"Project context"}else{"Context and reference files"}}<small>"Optional"</small></summary>
                        <div class="pr-stack">
                            <label class="pr-label">"Context"
                                <textarea rows="4" name="dossier" placeholder="Add requirements, constraints or a project dossier…" maxlength="32768">{b.map(|b|textarea_text(&b.dossier)).unwrap_or_default()}</textarea>
                            </label>
                            {files}
                        </div>
                    </details>
                    {voice}
                </section>
                {execution(b,draft.filter(|d|d.brief.mode==Reasoning::ChatGptWeb).map(|d|&d.conversation).or_else(||p.map(|p|&p.conversation)),p.is_some(),v.vm_ready)}
            </div>
            <div class="pr-intake-footer"><p>{icon("shield")}"Creating a brief won’t run commands or send files."</p>
                <div class="pr-actions">{cancel}<button type="submit" class="pr-btn primary">{action_label}{icon("arrow")}</button></div>
            </div>
        </form>
    }.into_any()
}
