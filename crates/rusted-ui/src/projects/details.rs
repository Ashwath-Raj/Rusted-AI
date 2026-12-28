use super::*;
use base64::prelude::{BASE64_STANDARD, Engine as _};
use forms::{fields, post, upload};

fn run_summary(v: &ProjectView, p: &Project) -> AnyView {
    let b = &p.task.brief;
    let spent = &p.task.spent;
    let limits = b.limits;
    let limits = [
        ("Turns", u64::from(spent.turns), u64::from(limits.turns)),
        (
            "Changes",
            u64::from(spent.patches),
            u64::from(limits.patches),
        ),
        (
            "Commands",
            u64::from(spent.commands),
            u64::from(limits.commands),
        ),
        ("Seconds", spent.runtime_secs, limits.runtime_secs),
        (
            "Download KB",
            spent.download_bytes.div_ceil(1024),
            limits.download_bytes.div_ceil(1024),
        ),
    ];
    let rows=limits.into_iter().map(|(label,used,max)|view!{
        <div class="pr-meter"><span>{label}</span><progress aria-label=label value=used max=max></progress><code>{format!("{used} / {max}")}</code></div>
    }).collect_view();
    let mode = if local_files_only(v, p) {
        "Local · No model"
    } else if b.mode == Reasoning::Local {
        "Local · Gemma E2B"
    } else {
        "ChatGPT · Guest browser"
    };
    let grant = p
        .grant
        .clone()
        .unwrap_or_else(|| "Private workspace".into());
    view! {<section class="pr-card pr-stack">
        {title("sliders","Run settings")}
        <div class="pr-attributes"><div><span>"Reasoning"</span><strong>{mode}</strong></div>
        <div><span>"Source"</span><strong>{grant}</strong></div>
        <div><span>"Checkpoint"</span><code>{short(&p.current.tree)}</code></div></div>
        <div class="pr-meters">{rows}</div>
    </section>}
    .into_any()
}

fn acceptance(p: &Project) -> AnyView {
    let report = p.matching_report();
    let earlier = report
        .filter(|r| r.task_id != p.task.id)
        .map(|_| view! {<p class="pr-help">"From a previous run on this exact checkpoint."</p>});
    let rows=p.task.brief.criteria.iter().map(|c|{
        let matched=report.and_then(|r|r.findings.iter().find(|f|f.condition==*c));
        let (label,tone)=match matched.and_then(|item|item.passed){
            Some(true)=>("Passed","ok"),Some(false)=>("Failed","bad"),None if matched.is_some()=>("Unverified","review"),None=>("Pending","muted")
        };
        view!{<div class="pr-between pr-divided"><span>{c.clone()}</span><span class=format!("pr-status {tone}")>{label}</span></div>}
    }).collect_view();
    view!{<section class="pr-card"><div class="pr-between">{title("checks","Acceptance criteria")}<a href=section(p,"checks")>"Evidence"</a></div>{earlier}{rows}</section>}.into_any()
}

fn verified_result(p: &Project, report: &CheckReport) -> AnyView {
    let passed = report
        .findings
        .iter()
        .filter(|f| f.passed == Some(true))
        .count();
    let proof = report.screenshot.as_ref().map(|digest| {
        view! {
            <a href=section(p,"checks")><img class="pr-proof" loading="lazy"
                src=format!("/projects/{}/screen/{digest}",p.id)
                alt="Guest preview. Open the evidence from this run."/></a>
        }
    });
    let commands = match report.commands.len() {
        0 => "File checks only".to_owned(),
        n => count(n, "guest command"),
    };
    view!{<section class="pr-card pr-result pr-stack">
        {title("checks","Verification summary")}
        <div class="pr-result-count"><strong>{format!("{} / {}",passed,p.task.brief.criteria.len())}</strong>" criteria passed"</div>
        {proof}
        <div class="pr-attributes">
            <div><span>"Evidence"</span><strong>{commands}</strong></div>
            <div><span>"Source"</span><a href=section(p,"files")>{count(p.current.files.len(),"file")}</a></div>
        </div>
        {download(p,"summary","Save summary")}
    </section>}.into_any()
}

fn local_files_only(v: &ProjectView, p: &Project) -> bool {
    p.task.brief.mode == Reasoning::Local
        && !v.inference_ready
        && v.local.as_ref().is_some_and(|r| !r.files_present)
}

pub(super) fn overview(v: &ProjectView, p: &Project, csrf: &str) -> AnyView {
    let b = &p.task.brief;
    let verified = p
        .matching_report()
        .filter(|_| p.task.state == TaskState::Completed);
    let file_only = local_files_only(v, p);
    let buttons=idle(p).then(||{
        let host=p.grant.is_some() && p.current.tree!=p.host.tree;
        let action = if verified.is_some() {
            view!{<a class="pr-btn primary" href=section(p,"export")>{icon("archive")}"Review delivery"</a>}.into_any()
        } else if file_only {
            if p.current.files.is_empty() {
                view!{<a class="pr-btn primary" href="#pr-change-file">{icon("upload")}"Add first files"</a>}.into_any()
            } else {
                view!{<a class="pr-btn" href=section(p,"files")>{icon("file")}"Inspect source"</a>}.into_any()
            }
        } else {
            let helper=if b.mode==Reasoning::ChatGptWeb{"Prepare prompt"}else{"Local assistant"};
            view!{<a class="pr-btn primary" href=section(p,"handoff")>{icon("message")}{helper}</a>}.into_any()
        };
        let deliver=(host && verified.is_none()).then(||view!{<a class="pr-btn" href=section(p,"export")>{icon("archive")}"Delivery"</a>});
        let checks=if verified.is_some() {
            view!{<a class="pr-btn" href=section(p,"checks")>"View evidence"</a>}.into_any()
        } else {
            let primary = !p.current.files.is_empty() && file_only;
            post(p,csrf,"check","Review checks",if primary{"primary"}else{""})
        };
        let pause=(!p.task.state.is_terminal()).then(||post(p,csrf,"pause","Pause",""));
        let stop=(!p.task.state.is_terminal()).then(||post(p,csrf,"cancel","Cancel","quiet-danger"));
        view!{<div class="pr-actions">{action}{checks}{deliver}{pause}{stop}</div>}
    });
    let dossier=(!b.dossier.is_empty()).then(||view!{<details class="pr-details"><summary>"Project context"</summary><pre tabindex="0" class="pr-pre">{b.dossier.clone()}</pre></details>});
    let latest = p
        .advice
        .last()
        .filter(|a| a.task_id == p.task.id && a.tree == p.current.tree)
        .map(|answer| {
            view! {
                <section class="pr-card pr-stack">{title("message","Gemma · Suggestion")}
                    <pre tabindex="0" class="pr-pre">{answer.answer.clone()}</pre>
                    <a href=section(p,"handoff")>"View local history"</a>
                </section>
            }
        });
    let result = verified.map(|report| verified_result(p, report));
    let lead=(idle(p) && verified.is_none()).then(||view!{
        <div class="pr-stack">{upload(p,csrf,false)}
            {p.current.files.is_empty().then(||new_text_file(p))}
            <a class="pr-btn" href=section(p,"files")>{icon("file")}"View files & add references"</a>
        </div>
    });
    let evidence = v.events.iter().rev().take(3).map(event).collect_view();
    let steps = p
        .task
        .plan
        .steps
        .iter()
        .map(|s| view! {<li>{s.description.clone()}</li>})
        .collect_view();
    view!{<div class="pr-split">
        <div class="pr-stack">
            <section class="pr-card pr-stack">
                {title("list","Current objective")}
                <p class="pr-objective">{b.objective.clone()}</p>
                <p class="pr-help">{p.task.note.clone()}</p>
                {buttons}{dossier}
                <details class="pr-details"><summary>"Execution plan"</summary><ol class="pr-lines">{steps}</ol></details>
            </section>
            {latest}{acceptance(p)}
            <section class="pr-card"><div class="pr-between">{title("time","Latest activity")}<a href=section(p,"history")>"Full history"</a></div>{evidence}</section>
        </div>
        <div class="pr-stack">{result}{lead}{run_summary(v, p)}</div>
    </div>}.into_any()
}

fn as_url(text: &str) -> String {
    use std::fmt::Write;
    let mut encoded = String::new();
    for byte in text.as_bytes() {
        if byte.is_ascii_alphanumeric() || b"-_./".contains(byte) {
            encoded.push(*byte as char);
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

pub(super) fn worktree(label: &str, snapshot: &Snapshot) -> Option<AnyView> {
    let status = snapshot.worktree.as_ref()?;
    let groups = [
        ("Modified", &status.modified),
        ("Outside index", &status.untracked),
        ("Missing", &status.missing),
    ];
    let counts = format!(
        "{label} · {} modified, {} outside index, {} missing",
        status.modified.len(),
        status.untracked.len(),
        status.missing.len()
    );
    let rows = groups.into_iter().filter(|(_,paths)|!paths.is_empty()).map(|(name,paths)|view!{
        <div class="pr-divided"><strong>{name}</strong>
            <ul class="pr-lines">{paths.iter().map(|path|view!{<li><code>{path.clone()}</code></li>}).collect_view()}</ul>
        </div>
    }).collect_view();
    Some(view!{
        <details class="pr-details">
            <summary>{counts}</summary>
            <p class="pr-help">"Raw file contents compared with the Git index at intake. Files outside the index may be untracked or ignored. Staged changes and file permissions are not assessed."</p>
            {rows}
        </details>
    }.into_any())
}

fn new_text_file(p: &Project) -> AnyView {
    view! {
        <a class="pr-btn" href=format!("{}&edit=true#pr-editor",section(p,"files"))>
            {icon("plus")}"New text file"
        </a>
    }
    .into_any()
}

fn source_link(v: &ProjectView, p: &Project) -> String {
    let mut link = section(p, "files");
    if !v.file_search.is_empty() {
        link.push_str(&format!("&search={}", as_url(&v.file_search)));
    }
    if let Some((name, _)) = &v.file {
        link.push_str(&format!("&file={}", as_url(name)));
    }
    link
}

fn editor(v: &ProjectView, p: &Project, csrf: &str, state: &TextEditor) -> AnyView {
    let draft = state.retry.as_ref();
    let text = draft
        .map(|d| d.text.as_str())
        .or_else(|| v.file.as_ref().map(|(_, s)| s.as_str()))
        .unwrap_or_default();
    let (heading, path) = if let Some((name, _)) = &v.file {
        (
            name.as_str(),
            view! {
                <input type="hidden" name="path" value=name.clone()/>
            }
            .into_any(),
        )
    } else {
        ("New text file",view!{
            <label class="pr-label">"File path"
                <input name="path" required maxlength="320" autocomplete="off" spellcheck="false"
                    placeholder="e.g. src/main.rs" value=draft.map(|d|d.path.clone()).unwrap_or_default()/>
            </label>
        }.into_any())
    };
    let ending = match state.ending {
        LineEnding::Lf => "LF",
        LineEnding::CrLf => "CRLF",
    };
    let cancel = if v.file.is_some() {
        format!("{}#pr-source", source_link(v, p))
    } else {
        source_link(v, p)
    };
    view!{
        <section class="pr-card pr-stack pr-editor" id="pr-editor" tabindex="-1">
            <div class="pr-between">
                {title("file",heading)}
                <span class="pr-help">{format!("UTF-8 · {ending} · 64 KiB max")}</span>
            </div>
            <form class="pr-stack" method="post" action=format!("/projects/{}",p.id) autocomplete="off">
                {fields(p,csrf)}
                <input type="hidden" name="action" value="edit_text"/>
                <input type="hidden" name="base" value=p.current.tree.clone()/>
                <input type="hidden" name="original" value=state.original.clone().unwrap_or_default()/>
                {path}
                <label class="pr-label">"File contents"
                    <textarea class="pr-code" name="text" required rows="16" wrap="off"
                        spellcheck="false" autocapitalize="off"
                        aria-describedby="pr-edit-note">{textarea_text(text)}</textarea>
                </label>
                <div class="pr-between">
                    <p class="pr-help" id="pr-edit-note">"Leaving this page discards unreviewed edits."</p>
                    <div class="pr-actions">
                        <a class="pr-btn" href=cancel>"Cancel"</a>
                        <button class="pr-btn primary" type="submit">"Review changes"{icon("arrow")}</button>
                    </div>
                </div>
            </form>
        </section>
    }.into_any()
}

fn source_files(v: &ProjectView, p: &Project) -> AnyView {
    let query = v.file_search.to_lowercase();
    let matched = p
        .current
        .files
        .iter()
        .filter(|path| query.is_empty() || path.to_lowercase().contains(&query))
        .collect::<Vec<_>>();
    let return_url = if query.is_empty() {
        section(p, "files")
    } else {
        format!("{}&search={}", section(p, "files"), as_url(&v.file_search))
    };
    let filter = (p.current.files.len()>8 || !query.is_empty()).then(||{
        let reset = (!query.is_empty()).then(||view!{
            <a class="pr-reset" href=section(p,"files")>"Clear"</a>
        });
        view!{
            <form role="search" method="get" action=format!("/projects/{}",p.id) class="pr-directory-search pr-path-search" aria-label="Source files">
                <input type="hidden" name="tab" value="files"/>
                <label>{icon("search")}<span class="pr-sr">"Search file paths"</span>
                    <input name="search" type="search" maxlength="100" placeholder="Find a file or folder" value=v.file_search.clone() autocomplete="off"/>
                </label>
                <button type="submit" class="pr-btn">"Find"</button>{reset}
            </form>
        }
    });
    let rows=matched.iter().copied().map(|name|{
        let hint=p.current.inspect.contains(name).then(||view!{<small>"Inspect"</small>});
        let current=v.file.as_ref().is_some_and(|(selected,_)|selected==name);
        view!{
            <a class="pr-file" href=format!("{}&file={}#pr-source",return_url,as_url(name)) aria-current=current.then_some("page")>
                {icon("file")}<span>{name.clone()}</span>{hint}
            </a>
        }
    }).collect_view();
    let empty = if p.current.files.is_empty() {
        Some("Create a text file or import a file or ZIP to start.")
    } else if matched.is_empty() {
        Some("No file paths match this search.")
    } else {
        None
    };
    let empty = empty.map(|text| view! {<p class="pr-quiet">{text}</p>});
    let identity=p.git.as_ref().map(|(branch,commit)|view!{<code class="pr-hash">{format!("Git base · {branch} · {commit}")}</code>});
    let heading = if query.is_empty() {
        format!("Source files · {}", p.current.files.len())
    } else {
        format!(
            "Source files · {} of {}",
            matched.len(),
            p.current.files.len()
        )
    };
    view!{
        <section class="pr-card pr-stack" id="pr-source-list">
            <div class="pr-between">{title("projects",&heading)}{idle(p).then(||new_text_file(p))}</div>
            {identity}
            {(p.git.is_some() && p.git_index.is_none()).then_some("Git index unavailable. File changes are compared with the initial checkpoint.")}
            {p.checkpoints.first().filter(|base|base.tree != p.current.tree).and_then(|base|worktree("At intake", base))}
            {worktree("Current checkpoint",&p.current)}
            {filter}
            <div class="pr-files">{rows}{empty}</div>
        </section>
    }.into_any()
}

pub(super) fn files(v: &ProjectView, p: &Project, csrf: &str) -> AnyView {
    if idle(p)
        && let Some(state) = v.editor.as_ref().filter(|s| s.open)
    {
        return editor(v, p, csrf, state);
    }
    let list = source_files(v, p);
    let refs=p.references.iter().map(|f|view!{
        <div class="pr-divided"><div class="pr-between"><strong>{f.name.clone()}</strong>{download(p,&f.sha256,"Save")}</div>
        <code class="pr-hash">{format!("{} bytes · {}",f.size,f.sha256)}</code></div>
    }).collect_view();
    let references = view! {
        <section class="pr-card">{title("file",&format!("References · {}",p.references.len()))}
            <p class="pr-help">"Stored separately from source files. Only selected references are shared."</p>{refs}
        </section>
    };
    let controls = idle(p).then(|| view! { {upload(p,csrf,true)}{upload(p,csrf,false)} });
    if let Some((name, text)) = &v.file {
        let edit = (idle(p) && v.editor.is_some()).then(||view!{
            <a class="pr-btn" href=format!("{}&edit=true#pr-editor",source_link(v,p))>"Edit text"</a>
        });
        return view!{
            <div class="pr-split">
                <div class="pr-stack">
                    <section class="pr-card pr-stack" id="pr-source" tabindex="-1">
                        <div class="pr-between">{title("file",name)}
                            <div class="pr-actions">{edit}<a href="#pr-source-list">"Browse files"</a></div>
                        </div>
                        <pre tabindex="0" class="pr-pre pr-source-code">{text.clone()}</pre>
                        {(idle(p) && v.editor.is_none()).then(||view!{<p class="pr-help">"Editing requires plain UTF-8 text up to 64 KiB with consistent line endings."</p>})}
                    </section>
                    {references}
                </div>
                <div class="pr-stack">{list}{controls}</div>
            </div>
        }.into_any();
    }
    view!{<div class="pr-split"><div class="pr-stack">{list}{references}</div><div class="pr-stack">{controls}</div></div>}.into_any()
}

pub(super) fn changes(v: &ProjectView, p: &Project, csrf: &str) -> AnyView {
    let choice = v.change.or_else(|| p.changes.len().checked_sub(1));
    let selected = choice.filter(|_| p.pending.is_none() && !v.diff.is_empty());
    let entries=p.changes.iter().enumerate().rev().map(|(i,c)|{
        let (status,class)=match c.accepted{
            Some(true)=>("Applied","ok"),
            Some(false)=>("Not applied","muted"),
            None=>("In review","review"),
        };
        let label=format!("#{} · {}",i+1,c.artifact.name);
        let current=selected==Some(i);
        let name = if p.pending.is_none() {
            view!{<a href=format!("{}&change={i}#pr-comparison",section(p,"changes")) aria-current=current.then_some("page")>{label}</a>}.into_any()
        } else {
            view!{<strong>{label}</strong>}.into_any()
        };
        view!{<div class="pr-divided pr-history-change">
            <div class="pr-between">{name}
            <span class=format!("pr-status {class}")>{status}</span></div>
            <small>{format!("{:?} · {} · {} → {}",c.kind,count(c.changes.len(),"file"),short(&c.base),short(&c.result.tree))}</small>
            <p class="pr-help">{c.source.clone()}</p>
            <details class="pr-details"><summary>"File identity"</summary>
                <p class="pr-help">{event_time(c.artifact.received_at)}</p>
                <code class="pr-hash">{format!("SHA-256  {}", c.artifact.sha256)}</code>
            </details>
            {c.git_check.as_ref().map(command)}
            <div class="pr-actions">{download(p,&c.diff,"Diff")}{download(p,&c.artifact.sha256,"Original")}</div>
        </div>}
    }).collect_view();
    let body = if let Some(i) = selected {
        let file=p.changes.get(i).map(|c|view!{
            <p class="pr-help">{format!("#{} · {} · {}",i+1,c.artifact.name,event_time(c.artifact.received_at))}</p>
        });
        view! {<div>{title("branch","Diff")}{file}</div>{comparison::render(&v.diff)}}.into_any()
    } else {
        let note = if p.changes.is_empty() {
            "Inspected changes will appear here."
        } else if p.pending.is_some() {
            "Resolve the pending review to inspect earlier changes."
        } else {
            "The selected checkpoints have the same content."
        };
        view! {<div>{title("branch","Diff")}<p class="pr-help">{note}</p></div>}.into_any()
    };
    let import = idle(p).then(|| upload(p, csrf, false));
    let history = (!p.changes.is_empty()).then(|| {
        view! {
            <section class="pr-card">{title("archive","Change history")}{entries}</section>
        }
    });
    view! {<div class="pr-split">
        <section class="pr-card pr-stack" tabindex="-1" id="pr-comparison">{body}</section>
        <div class="pr-stack">{history}{import}</div>
    </div>}
    .into_any()
}

fn command(c: &CommandReceipt) -> AnyView {
    let state = if c.timed_out {
        "Timed out".to_owned()
    } else {
        c.exit_code
            .map_or_else(|| "Interrupted".into(), |n| format!("Exit {n}"))
    };
    let color = if c.successful() { "ok" } else { "bad" };
    let lock=c.lock.as_ref().map(|file|view!{
        <p>{format!("{} · {}",file.name,if file.after.as_ref()==Some(&file.before){"Unchanged"}else{"Changed or not verified"})}</p>
        <code class="pr-hash">{file.before.clone()}</code>
    });
    let packages=c.cache.as_ref().filter(|_| c.successful()).map(|cache|view!{
        <p>{format!("Guest cache {} · {} · {} bytes",if c.recipe.cached(){"reused offline"}else{"saved"},count(cache.files as usize,"file"),cache.bytes)}</p>
        <code class="pr-hash">{cache.sha256.clone()}</code>
    });
    let unavailable = (c.recipe.network() && c.successful() && c.cache.is_none()).then(|| {
        view! {
            <p class="pr-help">"No reusable registry cache was saved."</p>
        }
    });
    let truncated = c.truncated.then_some(" · Output truncated");
    view!{<details class="pr-details" open=color=="bad">
        <summary><code>{c.recipe.argv().join(" ")}</code><span class=color>{state}</span></summary>
        <p class="pr-help">{format!("{} · {} · {} ms",c.directory,c.environment,c.duration_ms)}{truncated}</p>
        {lock}{packages}{unavailable}
        <h3>"Standard output"</h3><pre tabindex="0" class="pr-pre">{c.stdout.clone()}</pre>
        <h3>"Standard error"</h3><pre tabindex="0" class="pr-pre">{c.stderr.clone()}</pre>
    </details>}.into_any()
}

fn run_navigation(p: &Project, number: usize) -> AnyView {
    let total = p.reports.len();
    let link = |n: usize| format!("{}&run={n}", section(p, "checks"));
    let older = (number > 1).then(|| view! {<a class="pr-btn" href=link(number-1)>"Older"</a>});
    let newer = (number < total).then(|| view! {<a class="pr-btn" href=link(number+1)>"Newer"</a>});
    view!{
        <nav class="pr-between pr-run-nav" aria-label="Verification history">
            <form class="pr-actions" method="get" action=format!("/projects/{}",p.id)>
                <input type="hidden" name="tab" value="checks"/>
                <label class="pr-actions">"Run"
                    <input name="run" type="number" required min="1" max=total value=number inputmode="numeric"/>
                    {format!(" of {total}")}
                </label>
                <button class="pr-btn" type="submit">"Show"</button>
            </form>
            <div class="pr-actions">{older}{newer}</div>
        </nav>
    }.into_any()
}

pub(super) fn checks(v: &ProjectView, p: &Project, csrf: &str) -> AnyView {
    let total = p.reports.len();
    let current = p
        .matching_report()
        .and_then(|m| p.reports.iter().rposition(|r| std::ptr::eq(m, r)))
        .map(|i| i + 1);
    let requested = v.run.filter(|n| (1..=total).contains(n));
    let number = requested.or(current).unwrap_or(total);
    let selected = number.checked_sub(1).and_then(|index| p.reports.get(index));
    let active = current == Some(number);
    let pagination = (total > 1).then(|| run_navigation(p, number));
    let invalid = (v.run.is_some() && requested.is_none()).then(|| {
        view! {
            <p role="alert" class="pr-alert">"That verification run is unavailable."</p>
        }
    });
    let historical = (selected.is_some() && !active).then(||view!{
        <p class="pr-alert">"Earlier evidence. These results do not verify the current objective. "
            {current.map(|_|view!{<a href=section(p,"checks")>"Return to current checks"</a>})}
        </p>
    });
    let reused = (active && selected.is_some_and(|r| r.task_id != p.task.id)).then(|| view!{
        <p class="pr-alert">{format!("Run {number} used the same files and instructions in an earlier task. The current task has no new check results.")}</p>
    });
    let pending = current.is_none().then(|| acceptance(p));
    let voice=v.spoken_summary.as_ref().filter(|_|active && (v.run.is_none() || requested.is_some())).map(|text| {
        let control = match &v.playback {
            Some(bytes) => view! {
                <audio controls preload="metadata" aria-label="Spoken check results"
                    src=format!("data:audio/wav;base64,{}", BASE64_STANDARD.encode(bytes))>
                    "Use the written summary above if your browser cannot play WAV files."
                </audio>
                <a href=section(p,"checks")>"Close player"</a>
            }.into_any(),
            None => view! {
                <form method="post" action=format!("/projects/{}/play#spoken-summary",p.id)>
                    {fields(p,csrf)}<input type="hidden" name="display" value="inline"/>
                    <button type="submit" class="pr-btn">"Listen · Kokoro"</button>
                </form>
            }.into_any(),
        };
        view!{
            <section class="pr-card pr-stack" id="spoken-summary">
                {title("message",&format!("Run {number} summary"))}<p>{text.clone()}</p>{control}
            </section>
        }
    });
    // Each report may include eight long command logs. Avoid constructing
    // hidden markup and duplicating output from unrelated earlier runs.
    let report=selected.map(|r|{
        let commands=r.commands.iter().map(command).collect_view();
        let findings=r.findings.iter().map(|f|{
            let (label,color)=match f.passed{Some(true)=>("Passed","ok"),Some(false)=>("Failed","bad"),None=>("Unverified","review")};
            view!{<div class="pr-divided"><div class="pr-between"><strong>{f.condition.clone()}</strong><span class=color>{label}</span></div><p class="pr-help">{f.evidence.clone()}</p></div>}
        }).collect_view();
        let proof=r.screenshot.as_ref().map(|id|{
            let address=format!("/projects/{}/screen/{id}",p.id);
            let text=r.commands.iter().find_map(|c|c.preview.as_deref()).map(|screen|view!{
                <p class="pr-help">{format!("{} · 127.0.0.1:{} · {} × {} · Server stopped",screen.entry,screen.port,screen.width,screen.height)}</p>
                <details><summary>"Captured page labels"</summary><pre tabindex="0" class="pr-pre">{screen.visible.clone()}</pre></details>
                {screen.ocr.as_ref().map(|text|view!{<details><summary>"Read text from screenshot"</summary>
                    <p class="pr-help">"Tesseract · English · May contain errors. Only visible page labels count toward verification."</p>
                    <pre tabindex="0" class="pr-pre">{text.clone()}</pre></details>})}
            });
            view!{<div class="pr-stack">
                <button type="button" class="pr-enlarge" popovertarget="pr-capture" aria-label="View full-size guest screenshot">
                    <img class="pr-proof" loading="lazy" src=address.clone() alt="Captured guest page"/>
                </button>
                <section id="pr-capture" popover="auto" class="pr-capture" aria-label="Guest screenshot">
                    <div class="pr-between">
                        <strong>{format!("Guest screenshot · Run {number}")}</strong>
                        <button class="pr-close" type="button" popovertarget="pr-capture"
                            popovertargetaction="hide" aria-label="Close guest screenshot">{icon("close")}</button>
                    </div>
                    <div class="pr-full-image" tabindex="0" role="region" aria-label="Full-size guest screenshot">
                        <img loading="lazy" src=address alt="Captured guest page at original scale"/>
                    </div>
                </section>
                {text}<div>{download(p,id,"Screenshot")}</div>
            </div>}
        });
        view!{<section class="pr-card"><h2 class="pr-section-title">{format!("Run {number} · {}",short(&r.tree))}</h2>
            <p class="pr-help">{event_time(r.observed_at)}</p>
            {(!r.approval_id.is_empty()).then(||view!{<code class="pr-hash">{r.approval_id.clone()}</code>})}
            {r.findings.is_empty().then_some("Only command receipts were recovered. Acceptance is unverified.")}
            {findings}{commands}{proof}</section>}
    });
    let verify = idle(p).then(|| post(p, csrf, "check", "Review checks", "primary"));
    let plan = p
        .task
        .brief
        .checks
        .iter()
        .map(|r| view! {<li><code>{r.argv().join(" ")}</code></li>})
        .collect_view();
    let empty = p
        .task
        .brief
        .checks
        .is_empty()
        .then_some("Only local file checks are selected.");
    view!{<div class="pr-split"><div class="pr-stack">{invalid}{pending}{reused}{voice}{pagination}{historical}{report}</div>
        <div class="pr-stack"><section class="pr-card pr-stack">{title("console","Current checks")}<ol class="pr-lines">{plan}</ol><p class="pr-help">{empty}</p>
        <div class="pr-actions">{verify}</div></section>{run_summary(v, p)}</div>
    </div>}.into_any()
}

/// UTC time for evidence in the workspace and in exported summaries.
pub fn event_time(seconds: u64) -> String {
    i64::try_from(seconds)
        .ok()
        .and_then(|s| chrono::DateTime::from_timestamp(s, 0))
        .map_or_else(
            || format!("Unix time {seconds}"),
            |t| t.format("%d %b %Y · %H:%M:%S UTC").to_string(),
        )
}

fn event(e: &ProjectEvent) -> AnyView {
    let (label, tone) = status(e.state);
    let reviewed = e.review.as_ref().map(|action| {
        use ReviewUpdate::*;
        let (caption, id) = match action {
            Approved(id) => ("Approved once", id),
            Rejected(id) => ("Rejected", id),
            Cancelled(id) => ("Cancelled before dispatch", id),
            Superseded(id) => ("Replaced previous review", id),
            Expired(id) => ("Review expired", id),
            Blocked(id) => ("Dispatch blocked", id),
            Recorded(id) => ("Recorded outcome", id),
            Interrupted(id) => ("Interrupted", id),
            Inspected(id) => ("Rechecked command receipts", id),
        };
        view! {<p>{caption}<code class="pr-hash">{id.clone()}</code></p>}
    });
    let scope = e.request.as_ref().map(|request| {
        let text = serde_json::to_string_pretty(request)
            .unwrap_or_else(|_| "Scope unavailable".to_owned());
        view! {<p>"Requested approval · "<strong>{request.tool_name.clone()}</strong></p>
        <pre class="pr-pre" tabindex="0">{text}</pre>}
    });
    let tree = e
        .tree
        .as_ref()
        .map(|hash| view! {<p>"Checkpoint"<code class="pr-hash">{hash.clone()}</code></p>});
    let name = match e.kind {
        EvidenceKind::Claim => "Unverified statement",
        EvidenceKind::Execution => "Execution report",
        EvidenceKind::Observation => "Observation",
        EvidenceKind::Approval => "Decision",
        EvidenceKind::State => "Activity",
    };
    view!{<div class="pr-event"><code>{format!("r{}",e.revision)}</code><div>
        <div class="pr-row"><strong>{name}</strong><small class=tone>{label}</small></div><p>{e.note.clone()}</p>
        <details class="pr-event-meta"><summary>{event_time(e.at)}<span class="pr-sr">" · Review details"</span></summary>
            <p>"Objective"<code class="pr-hash">{e.task_id.to_string()}</code></p>
            {tree}{reviewed}{scope}
        </details>
    </div></div>}.into_any()
}

pub(super) fn history(v: &ProjectView, p: &Project, csrf: &str) -> AnyView {
    let events = v.events.iter().rev().map(event).collect_view();
    let page = |revision| format!("{}&through={revision}", section(p, "history"));
    let older = v.events.first().filter(|e| e.revision > 1).map(|e| {
        view! {
            <a class="pr-btn" href=page(e.revision-1)>"Older events"</a>
        }
    });
    let newer = v
        .events
        .last()
        .filter(|e| e.revision < p.revision)
        .map(|e| {
            view! {
                <a href=page((e.revision+HISTORY_PAGE).min(p.revision))>"Newer events"</a>
                <a href=section(p,"history")>"Latest"</a>
            }
        });
    let objectives=p.history.iter().rev().map(|task|view!{<details class="pr-details">
        <summary>{task.brief.objective.clone()}</summary>{state_mark(task)}<p>{task.note.clone()}</p><pre tabindex="0" class="pr-pre">{task.brief.dossier.clone()}</pre>
    </details>}).collect_view();
    let snapshots=p.checkpoints.iter().rev().map(|s|{
        let restore=(s.tree!=p.current.tree && idle(p)).then(||view!{<form method="post" action=format!("/projects/{}",p.id)>
            {fields(p,csrf)}<input type="hidden" name="tree" value=s.tree.clone()/><button type="submit" class="pr-btn" name="action" value="restore">"Review restore"</button>
        </form>});
        view!{<div class="pr-divided"><code>{format!("{} · {}",short(&s.tree),count(s.files.len(),"file"))}</code>
            <div class="pr-actions">{download(p,&s.archive,"ZIP")}{restore}</div>
        </div>}
    }).collect_view();
    view!{<div class="pr-split"><section class="pr-card">
        <div class="pr-between">{title("time","Event log")}<div class="pr-actions">{newer}</div></div>
        {events}{older.map(|button|view!{<div class="pr-divided">{button}</div>})}
    </section><div class="pr-stack">
        <section class="pr-card">{title("archive","Checkpoints")}{snapshots}</section>
        <section class="pr-card">{title("list",&format!("Past objectives · {}",p.history.len()))}{objectives}</section>
    </div></div>}.into_any()
}

pub(super) fn deliver(p: &Project, csrf: &str) -> AnyView {
    let copy = (idle(p) && p.grant.is_some() && p.current.tree != p.host.tree)
        .then(|| post(p, csrf, "copy_back", "Review host changes", "primary"));
    let remove = idle(p).then(|| post(p, csrf, "delete", "Review deletion", "danger"));
    let recipes = p
        .task
        .brief
        .checks
        .iter()
        .map(|r| view! {<li><code>{r.argv().join(" ")}</code></li>})
        .collect_view();
    view!{<div class="pr-split"><div class="pr-stack">
        <section class="pr-card pr-stack">{title("archive","Project delivery")}
            <p>{p.task.note.clone()}</p>
            <code class="pr-hash">{p.current.tree.clone()}</code>
            {p.current.files.is_empty().then(||view!{<p class="pr-help">"This checkpoint is empty. Apply files to create a source ZIP."</p>})}
            <div class="pr-actions">{(!p.current.files.is_empty()).then(||download(p,"source","Source ZIP"))}{p.checkpoints.first().filter(|base|base.tree!=p.current.tree).map(|_|download(p,&format!("changes-r{}",p.revision),"Project diff"))}
                {download(p,"summary","Verification summary")}{download(p,"report","Report JSON")}</div>
            <p class="pr-help">"The diff compares this checkpoint with the original project. Binary changes show file hashes. Review reports for private information before sharing."</p>
            <ol class="pr-lines">{recipes}</ol>
        </section>{acceptance(p)}
    </div><div class="pr-stack">
        <section class="pr-card pr-stack">{title("projects","Host workspace")}
            <p>{p.grant.clone().unwrap_or_else(||"Private only. No host workspace was granted.".into())}</p>
            <p class="pr-help">"Copying back requires a writable grant, a matching host baseline and a separate approval."</p>{copy}
        </section>
        <section class="pr-card pr-stack">{title("shield","Local data")}
            <p class="pr-help">"The full export includes private drafts, profile records, references, source checkpoints and evidence. Keep it private."</p>
            <div class="pr-actions">{download(p,"export","Full export")}</div>
            <p class="pr-help">"Deletion also removes this project’s history and duplicate submission protection."</p>{remove}</section>
    </div></div>}.into_any()
}
