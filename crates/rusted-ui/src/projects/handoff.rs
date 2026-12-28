//! Local and visible-browser reasoning, kept separate from approval actions.
use super::*;
use details::event_time;
use forms::{fields, post};

const PAGE_SIZE: usize = 5;

fn window(total: usize, through: Option<usize>) -> std::ops::Range<usize> {
    let end = through.filter(|n| (1..=total).contains(n)).unwrap_or(total);
    end.saturating_sub(PAGE_SIZE)..end
}

fn activity_navigation(v: &ProjectView, p: &Project, browser: bool) -> Option<AnyView> {
    let (total, through, label, anchor) = if browser {
        (
            p.turns.len(),
            v.turns_through,
            "Browser activity",
            "pr-turns",
        )
    } else {
        (
            p.advice.len(),
            v.advice_through,
            "Local suggestions",
            "pr-suggestions",
        )
    };
    if total <= PAGE_SIZE {
        return None;
    }
    let items = window(total, through);
    let link = |index: usize| {
        let (local, web) = if browser {
            (v.advice_through, Some(index))
        } else {
            (Some(index), v.turns_through)
        };
        let mut url = section(p, "handoff");
        if let Some(n) = local {
            url.push_str(&format!("&advice_through={n}"));
        }
        if let Some(n) = web {
            url.push_str(&format!("&turns_through={n}"));
        }
        format!("{url}#{anchor}")
    };
    let earlier =
        (items.start > 0).then(|| view! {<a class="pr-btn" href=link(items.start)>"Older"</a>});
    let later = (items.end < total).then(
        || view! {<a class="pr-btn" href=link((items.end + PAGE_SIZE).min(total))>"Newer"</a>},
    );
    Some(
        view! {
            <nav class="pr-between pr-run-nav" aria-label=label>
                <small>{format!("{}–{} of {total}",items.start+1,items.end)}</small>
                <div class="pr-actions">{earlier}{later}</div>
            </nav>
        }
        .into_any(),
    )
}

pub(super) fn busy_gpu(info: &LocalReadiness) -> Option<(u64, u64)> {
    info.available_gpu_mib
        .zip(info.gpu_mib)
        .filter(|(free, required)| free < required)
}

pub(super) fn local_settings(v: &ProjectView) -> Option<AnyView> {
    let info = v.local.as_ref()?;
    let backend = match info.backend {
        rusted_types::InferenceBackendKind::Cpu => "CPU",
        rusted_types::InferenceBackendKind::Cuda => "CUDA",
    };
    let available = info
        .available_mib
        .map_or_else(|| "Unknown".into(), |n| format!("{n} MiB"));
    let unload = match info.idle_unload_secs {
        0 => "Manual".to_owned(),
        60 => "After 1 minute".to_owned(),
        secs if secs.is_multiple_of(60) => format!("After {} minutes", secs / 60),
        secs => format!("After {secs} s"),
    };
    let explanation = if v.inference_ready {
        "Gemma is loaded. Local suggestions still require review.".to_owned()
    } else if !info.files_present {
        "Gemma files are missing. Configure the model, projector and tokenizer in your local profile. File checks and imports still work.".to_owned()
    } else if let Some((free, needed)) = busy_gpu(info) {
        format!(
            "The GPU has {free} MiB free. Gemma needs {needed} MiB to load. Close other GPU applications or restart RUSTED AI to clear its cache, then refresh Handoff. File checks are still available."
        )
    } else if info.available_mib.is_none_or(|n| n < info.required_mib) {
        format!(
            "Gemma needs {} MiB of free memory to load. Close unused applications and refresh before requesting local help.",
            info.required_mib
        )
    } else {
        "Gemma is available on demand. The first request checks each model file and available memory before loading.".to_owned()
    };
    let gpu = info.gpu_mib.map(|n| {
        let layers = info
            .gpu_layers
            .map_or_else(|| "Automatic".to_owned(), |n| n.to_string());
        let free = info
            .available_gpu_mib
            .map_or_else(|| "No sample".to_owned(), |m| format!("{m} MiB"));
        view! {
            <div><span>"Free VRAM"</span><strong>{free}</strong></div>
            <div><span>"GPU layers"</span><strong>{layers}</strong></div>
            <div><span>"VRAM before load"</span><strong>{format!("{n} MiB")}</strong></div>
        }
    });
    Some(view!{
        <p class="pr-help">{explanation}</p>
        <details class="pr-details">
            <summary>"Model settings"</summary>
            <div class="pr-attributes">
                <div><span>"Engine"</span><strong>{format!("mistral.rs · {backend}")}</strong></div>
                <div><span>"Context"</span><strong>{format!("{} tokens",info.context_length)}</strong></div>
                <div><span>"Available RAM"</span><strong>{available}</strong></div>
                <div><span>"RAM before load"</span><strong>{format!("{} MiB",info.required_mib)}</strong></div>
                {gpu}
                <div><span>"Release when idle"</span><strong>{unload}</strong></div>
                <div><span>"Transcription"</span><strong>{v.speech.clone().unwrap_or_else(|| "Off".into())}</strong></div>
                <div><span>"Playback"</span><strong>{if info.playback{"Kokoro"}else{"Off"}}</strong></div>
            </div>
            <p class="pr-help">"Gemma 4 E2B handles text and images. The Qwen planner and DeepSeek specialist are still in testing."</p>
        </details>
    }.into_any())
}

fn runtime_details(trace: &LocalModelTrace) -> AnyView {
    let backend = match trace.backend {
        rusted_types::InferenceBackendKind::Cpu => "CPU",
        rusted_types::InferenceBackendKind::Cuda => "CUDA",
    };
    let samples = trace.metrics.as_ref().map(|sample| {
        let wait = if sample.resident_at_start {
            "Reuse model"
        } else {
            "Load model"
        };
        let ram = sample.rss_before_kib.zip(sample.rss_after_kib).map(|(before, after)|view!{
            <div><span>"App RAM"</span><strong>{format!("{} → {} MiB",before.div_ceil(1024),after.div_ceil(1024))}</strong></div>
        });
        let gpu = sample.free_vram_mib.map(|n|view!{
            <div><span>"Free VRAM after"</span><strong>{format!("{n} MiB")}</strong></div>
        });
        view!{
            <div><span>{wait}</span><strong>{format!("{} ms",sample.load_wait_ms)}</strong></div>
            <div><span>"Inference"</span><strong>{format!("{} ms",sample.inference_ms)}</strong></div>
            {ram}{gpu}
            {sample.text_input_tokens.map(|n| view! {<div><span>"Text input"</span><strong>{format!("{n} tokens")}</strong></div>})}
        }
    });
    let tokens = trace.usage.as_ref().map(|counts|view!{
        <div><span>"Tokens"</span><strong>{format!("{} in · {} out",counts.prompt_tokens,counts.completion_tokens)}</strong></div>
    });
    let raw = serde_json::to_string_pretty(trace).ok().map(|json| {
        view! {
            <details class="pr-details"><summary>"Files, hashes and settings"</summary>
                <pre tabindex="0" class="pr-pre">{json}</pre>
            </details>
        }
    });
    view! {
        <div class="pr-attributes">
            <div><span>"Engine"</span><strong>{format!("mistral.rs · {backend}")}</strong></div>
            {samples}{tokens}
        </div>
        {trace.metrics.as_ref().is_some_and(|sample|sample.condensed_context).then(||view!{
            <p class="pr-help">"Some supporting material was shortened. The objective and your instructions were kept."</p>
        })}
        {raw}
    }
    .into_any()
}

fn local_suggestions(v: &ProjectView, p: &Project) -> Option<AnyView> {
    if p.advice.is_empty() {
        return None;
    }
    let range = window(p.advice.len(), v.advice_through);
    let nav = activity_navigation(v, p, false);
    let history=p.advice[range].iter().rev().enumerate().map(|(i,a)|view!{
        <details class="pr-details" open=i==0>
            <summary>{a.request.purpose.label()}" · "{short(&a.tree)}</summary>
            <p class="pr-help">{format!("{} · {} ms · {}",
                if a.task_id != p.task.id { "Earlier objective" } else if a.tree != p.current.tree { "Earlier checkpoint" } else { "Local suggestion" },
                a.duration_ms, event_time(a.at))}</p>
            {a.request.path.clone().map(|path|view!{<code class="pr-hash">{path}</code>})}
            {(!a.request.question.is_empty()).then(||view!{<p>{a.request.question.clone()}</p>})}
            <pre tabindex="0" class="pr-pre">{a.answer.clone()}</pre>
            <details><summary>"Model and runtime"</summary>
                <code class="pr-hash">{a.model.clone()}</code>
                {a.runtime.as_ref().map(runtime_details)}
            </details>
        </details>
    }).collect_view();
    Some(
        view! {
            <section id="pr-suggestions" class="pr-card pr-stack">
                <div class="pr-between">{title("message","Local suggestions")}
                    <small>{format!("{} saved",p.advice.len())}</small>
                </div>
                {nav}{history}
            </section>
        }
        .into_any(),
    )
}

fn local_assistant(v: &ProjectView, p: &Project, csrf: &str) -> AnyView {
    let current = p.matching_report();
    let enabled = v.inference_ready || v.local.as_ref().is_none_or(|r| r.files_present);
    let form=(idle(p) && enabled).then(||view!{
        <form method="post" action=format!("/projects/{}",p.id) class="pr-stack">
            {fields(p,csrf)}
            <div class="pr-assist-fields">
                <label class="pr-label">"Task"<select name="purpose">
                <option value="plan">"Plan the work"</option>
                <option value="diagnose" disabled=current.is_none()>"Explain check results"</option>
                <option value="vision" disabled=current.is_none_or(|r|r.screenshot.is_none())>"Inspect the latest preview"</option>
                <option value="draft">"Draft a file"</option>
            </select></label>
            <label class="pr-label">"Project file"<input name="local_file" placeholder="e.g. src/main.rs" maxlength="320"/></label>
            </div>
            <p class="pr-help">"Choose a text file up to 8 KiB. Drafts need a path. The original file must fit in full alongside your instructions."</p>
            <label class="pr-label">"Instructions · optional"<textarea name="question" rows="3" maxlength="2048" placeholder="What should Gemma focus on?"></textarea></label>
            <div class="pr-actions">
                <button type="submit" name="action" value="consult"
                    class=if p.task.brief.mode==Reasoning::Local{"pr-btn primary"}else{"pr-btn"}>
                    "Review local request"{icon("arrow")}
                </button>
            </div>
        </form>
    });
    view! {<section class="pr-card pr-stack">
        {title("chip","Gemma · Local assistant")}
        {local_settings(v)}
        {form}
        {(v.inference_ready && idle(p)).then(||view! {
            <div class="pr-actions">
                {post(p,csrf,"release_model","Release model memory","")}
                <span class="pr-help">"The next local request reloads Gemma."</span>
            </div>
        })}
    </section>}
    .into_any()
}

fn browser_status(status: BrowserStatus) -> (&'static str, &'static str) {
    match status {
        BrowserStatus::Ready => ("Ready", "ready"),
        BrowserStatus::SignIn => ("Sign-in required", "review"),
        BrowserStatus::Challenge => ("Manual check required", "review"),
        BrowserStatus::Generating => ("Generating", "ready"),
        BrowserStatus::Complete => ("Reply received", "ok"),
        BrowserStatus::Refused => ("Request declined", "review"),
        BrowserStatus::Incomplete => ("Incomplete reply", "review"),
        BrowserStatus::Ambiguous => ("Page not recognized", "review"),
        BrowserStatus::Offline => ("Website offline", "bad"),
        BrowserStatus::Uncertain => ("Delivery uncertain", "review"),
    }
}

pub(super) fn render(v: &ProjectView, p: &Project, csrf: &str) -> AnyView {
    let web = p.task.brief.mode == Reasoning::ChatGptWeb;
    let range = window(p.turns.len(), v.turns_through);
    let nav = activity_navigation(v, p, true);
    let turns=p.turns[range].iter().rev().map(|turn|{
        let artifact=turn.artifacts.iter().map(|file|{
            let stage=(turn.status==BrowserStatus::Complete && turn.base==p.current.tree && idle(p)).then(||view!{
                <form method="post" action=format!("/projects/{}",p.id)>{fields(p,csrf)}
                    <input type="hidden" name="artifact" value=file.sha256.clone()/>
                    <button class="pr-btn" type="submit" name="action" value="stage_download">"Inspect changes"</button></form>});
            view!{<div class="pr-actions">{download(p,&file.sha256,&file.name)}{stage}</div>}
        }).collect_view();
        let rejected=turn.rejected.iter().map(|f|view!{
            <p class="bad">{format!("Rejected {} · {} bytes. Content withheld.",f.name,f.size)}</p>
            <code class="pr-hash">{f.sha256.clone()}</code>
        }).collect_view();
        let retrieve=turn.downloads.iter().filter(|name|web && idle(p) && turn.conversation==p.conversation.url
            && turn.base==p.current.tree && turn.response.as_deref().is_some_and(|response|p.conversation.can_retrieve(response))
            && turn.signed_out==p.conversation.signed_out.is_some()
            && turn.profile==p.conversation.profile && turn.account==p.conversation.account
            && !p.turns.iter().any(|t|t.response==turn.response && t.conversation==turn.conversation
                && t.profile==turn.profile && t.account==turn.account && t.signed_out==turn.signed_out
                && t.artifacts.iter().chain(&t.rejected).any(|a|&a.name==*name))).map(|name|view!{
                <form method="post" action=format!("/projects/{}",p.id)>{fields(p,csrf)}
                    <input type="hidden" name="name" value=name.clone()/>
                    <input type="hidden" name="response" value=turn.response.clone().unwrap_or_default()/>
                    <button class="pr-btn" type="submit" name="action" value="retrieve">{format!("Review download · {name}")}</button>
                </form>}).collect_view();
        let source=turn.source_reply.map(|r|match r {
            SourceReply::Packaged {files}=>view!{<p class="pr-help">{format!("{} from the reply · ZIP assembled locally", count(usize::from(files), "text file"))}</p>}.into_any(),
            SourceReply::Rejected=>view!{<p class="bad">"Text files failed validation. Check the checkpoint, paths, contents and size limits."</p>}.into_any(),
        });
        let excerpt=turn.excerpt.as_ref().map(|text|view!{<details><summary>"Website response · unverified"</summary><pre tabindex="0" class="pr-pre">{text.clone()}</pre></details>});
        let prompt=(!turn.prompt.is_empty()).then(||download(p,&turn.prompt,"Reviewed prompt"));
        let (label,tone) = browser_status(turn.status);
        let earlier = if turn.task_id!=p.task.id {
            "Earlier objective"
        } else if turn.base!=p.current.tree {
            "Earlier checkpoint"
        } else {
            "Current checkpoint"
        };
        view!{<div class="pr-divided pr-stack">
            <div class="pr-between">
                <span class=format!("pr-status {tone}")>{label}</span>
                <small>{event_time(turn.at)}</small>
            </div>
            <p class="pr-help">{earlier}" · "{short(&turn.base)}</p>
            {excerpt}{source}{artifact}{rejected}{retrieve}
            <details class="pr-details">
                <summary>"Conversation details"</summary>
                <div class="pr-attributes">
                    <div><span>"Access"</span><strong>{if turn.signed_out {"Without sign-in".to_owned()}else{turn.account.clone()}}</strong></div>
                    <div><span>"Guest profile"</span><strong>{turn.profile.clone()}</strong></div>
                    <div><span>"Attachments"</span><strong>{turn.references.len()}</strong></div>
                </div>
                {(!turn.conversation.is_empty()).then(||view!{<p class="pr-help">{turn.conversation.clone()}</p>})}
                {turn.response.as_ref().map(|hash|view!{<code class="pr-hash">"Reply SHA-256 · "{hash.clone()}</code>})}
                {prompt}
            </details>
        </div>}
    }).collect_view();
    let action = if web && idle(p) {
        view!{<div class="pr-card pr-stack">
            <div class="pr-between">
                {title("world","ChatGPT web")}
                <small>{if p.conversation.signed_out.is_some(){"Without sign-in".to_owned()}else{format!("{} · {}",p.conversation.account,p.conversation.profile)}}</small>
            </div>
            {(!v.vm_ready).then(||forms::guest_setup("Guest offline. You can prepare the handoff now and send it after setup."))}
            <p class="pr-help">{if let Some(session)=&p.conversation.signed_out {
                if session.previous.is_some(){"Use the same guest window. The previous messages must match.".to_owned()}
                else{"New chat in a separate guest profile. Keep the window open for follow-ups.".to_owned()}
            } else if p.conversation.url.is_empty(){"New conversation".to_owned()}else{p.conversation.url.clone()}}</p>
            {p.conversation.signed_out.is_some().then(||view!{<p class="pr-help">"If ChatGPT can’t offer a download, it can return up to eight text files for review."</p>})}
            {forms::handoff(p,csrf,None)}
        </div>}.into_any()
    } else {
        ().into_any()
    };
    // A draft under review is already shown verbatim next to the decision.
    // The saved brief remains available through all other steps.
    let reviewing_message = matches!(
        p.pending.as_ref().map(|item| &item.operation),
        Some(Operation::Browser {
            prompt: Some(_),
            ..
        })
    );
    let brief = (!reviewing_message).then(|| view! {
        <section class="pr-card pr-stack">
            <div class="pr-between">{title("message","Project handoff")}<small>{format!("{} bytes",v.handoff.len())}</small></div>
            <p class="pr-help">"The brief includes the current tree, changed paths and recent findings. Review it before sharing."</p>
            <div class="pr-attributes">
                <div><span>"Checkpoint"</span><strong>{short(&p.current.tree)}</strong></div>
                <div><span>"Project files"</span><strong>{p.current.files.len()}</strong></div>
                <div><span>"Acceptance criteria"</span><strong>{p.task.brief.criteria.len()}</strong></div>
            </div>
            <details class="pr-details">
                <summary>"Preview full handoff"</summary>
                <pre tabindex="0" class="pr-pre">{v.handoff.clone()}</pre>
            </details>
            <div class="pr-actions">{download(p,"handoff","Save handoff")}</div>
        </section>
    });
    let browser_history = (reviewing_message || !p.turns.is_empty()).then(|| view! {
        <section class="pr-card pr-stack" id="pr-turns">
            <div class="pr-between">{title("time","Browser activity")}
                {reviewing_message.then(||download(p,"summary","Save summary"))}
            </div>
            {p.turns.is_empty().then(||view!{<p class="pr-help">"No website activity recorded yet. Review the message above before sending."</p>})}
            {nav}{turns}
        </section>
    });
    let assistant = local_assistant(v, p, csrf);
    let suggestions = local_suggestions(v, p);
    // Keep the active form first on narrow windows. Older responses stay
    // reachable when a project switches between local and browser work.
    let (primary, aside) = if web && (idle(p) || browser_history.is_some()) {
        (
            (action, browser_history, suggestions).into_any(),
            (brief, assistant).into_any(),
        )
    } else {
        (
            (assistant, suggestions, browser_history).into_any(),
            brief.into_any(),
        )
    };
    view! {
        <div class="pr-split">
            <div class="pr-stack">{primary}</div>
            <div class="pr-stack">{aside}</div>
        </div>
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handoff_limits_history_without_repeating_or_losing_older_entries() {
        for total in 0..=32 {
            let mut seen = Vec::new();
            let mut items = window(total, None);
            assert_eq!(items, window(total, Some(usize::MAX)));
            assert_eq!(items, window(total, Some(0)));
            loop {
                assert!(items.len() <= PAGE_SIZE);
                seen.extend(items.clone().rev());
                if items.start == 0 {
                    break;
                }
                let older = window(total, Some(items.start));
                assert_eq!(items, window(total, Some(older.end + PAGE_SIZE)));
                items = older;
            }
            assert_eq!(seen, (0..total).rev().collect::<Vec<_>>());
        }
    }
}
