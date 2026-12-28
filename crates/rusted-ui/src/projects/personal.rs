use super::*;
use forms::{fields, post};
use rusted_types::personal::*;

fn material(draft: &Draft) -> AnyView {
    let body = match &draft.material {
        Material::Message {
            contact,
            number,
            text,
        } => {
            let message = (!text.is_empty())
                .then(|| view! {<pre tabindex="0" class="pr-pre">{text.clone()}</pre>});
            view!{<div class="pr-stack"><p><strong>{contact.clone()}</strong>" · "<bdi>{number.clone()}</bdi></p>{message}</div>}.into_any()
        }
        Material::Application {
            role,
            answers,
            attachment,
        } => {
            let rows=answers.iter().map(|a|view!{
                <div class="pr-divided"><strong>{a.field.clone()}</strong><p>{a.value.clone()}</p>
                    <small>{format!("Source {} · entry {}",short(&a.source),a.line)}</small></div>
            }).collect_view();
            let file=attachment.as_ref().map(|f|view!{
                <p>{format!("{} · {} bytes",f.name,f.size)}</p><code class="pr-hash">{f.sha256.clone()}</code>
            }.into_any()).unwrap_or_else(||view!{<p class="pr-help">"No attachments"</p>}.into_any());
            view!{<div class="pr-stack"><p><strong>{role.title.clone()}</strong>{format!(" · {} · {}",role.employer,role.location)}</p>
                {rows}<div>{file}</div></div>}.into_any()
        }
    };
    view!{<div class="pr-stack"><p class="pr-help">{format!("Guest profile {} · {}",draft.profile,draft.url())}</p>{body}</div>}.into_any()
}

pub(super) fn review(
    v: &ProjectView,
    p: &Project,
    purpose: Purpose,
    fingerprint: &str,
    seconds: u64,
) -> (&'static str, &'static str, AnyView) {
    let content = p.personal.draft.as_ref().map(material);
    let message = p
        .personal
        .draft
        .as_ref()
        .is_some_and(|d| matches!(d.material, Material::Message { .. }));
    let (heading, verb, scope) = match purpose {
        Purpose::Visit => (
            "Private guest access",
            "Open private window",
            "Use the guest display to sign in and select the correct destination. Automation and capture stay paused.",
        ),
        Purpose::Inspect => (
            "Check the selected page",
            "Inspect page",
            "Read the visible destination and its current state. No typing or clicks.",
        ),
        Purpose::Prepare => (
            "Review disclosure",
            "Fill without submitting",
            "The site can see this material as soon as the form is filled. The final click needs a separate approval.",
        ),
        Purpose::Submit if message => (
            "Send this WhatsApp message?",
            "Send once",
            "The exact recipient and message will be checked again before sending.",
        ),
        Purpose::Submit => (
            "Submit this application?",
            "Submit once",
            "The employer, role, answers and attachment will be checked again before submission.",
        ),
    };
    (
        heading,
        verb,
        view! {<p>{scope}</p>{content}
            <p class="pr-help">{internet::limit(v,seconds)}" Close unrelated windows first."</p>
            <code class="pr-hash">{format!("Review SHA-256  {fingerprint}")}</code>
        }
        .into_any(),
    )
}

fn selected(p: &Project, csrf: &str, draft: &Draft) -> AnyView {
    let is_message = matches!(draft.material, Material::Message { .. });
    let to = format!("/projects/{}", p.id);
    let status = p.personal.observed;
    let summary = match status {
        Some(Observation::Identified) => "Destination verified",
        Some(Observation::Confirmed) => "Submission confirmed",
        Some(Observation::Uncertain) => "Unverified submission",
        Some(Observation::Intervention) => "Operator input required",
        Some(Observation::Prepared) => "Ready for final review",
        Some(Observation::Ambiguous) => "Check the visible destination",
        Some(Observation::Opened) => "Check the private window",
        None => "Local draft",
    };
    let locked = p.personal.submissions.iter().any(|s| s.draft == *draft);
    let compose=(is_message && status==Some(Observation::Identified) && !locked).then(||{
        let body=match &draft.material{Material::Message{text,..}=>text.clone(),_=>String::new()};
        view!{<form action=to method="post" class="pr-stack" autocomplete="off">{fields(p,csrf)}
            <label class="pr-label">"Message"<textarea name="message" maxlength="2048" required rows="4">{textarea_text(&body)}</textarea></label>
            <div><button class="pr-btn" name="action" value="private_compose">"Save local draft"</button></div>
        </form>}
    });
    let visit = (!locked && p.personal.prepared.is_none())
        .then(|| post(p, csrf, "private_visit", "Open private window", ""));
    let next = match status {
        Some(Observation::Identified)
            if !locked && draft.valid(Purpose::Prepare) && p.personal.prepared.is_none() =>
        {
            post(p, csrf, "private_prepare", "Review form entry", "primary")
        }
        Some(Observation::Prepared) if !locked && p.personal.prepared.is_some() => post(
            p,
            csrf,
            "private_submit",
            if is_message {
                "Review message"
            } else {
                "Review submission"
            },
            "primary",
        ),
        _ => ().into_any(),
    };
    view!{<section class="pr-card pr-stack pr-emphasis">
        <div class="pr-between">{title(if is_message{"message"}else{"file"},summary)}{post(p,csrf,"private_discard","Clear draft","")}</div>
        {material(draft)}{compose}
        <p>{p.task.note.clone()}</p>
        <div class="pr-actions">{visit}{post(p,csrf,"private_inspect","Check visible page","")}{next}</div>
    </section>}.into_any()
}

fn profile_field() -> AnyView {
    view!{<label class="pr-label">"Guest profile"<input name="profile" maxlength="36" required pattern="[A-Za-z0-9_\\-]+" placeholder="personal"/></label>}.into_any()
}

fn options(p: &Project, docs: bool) -> AnyView {
    p.references
        .iter()
        .filter(|file| {
            file.name.rsplit_once('.').is_some_and(|(_, s)| {
                let ext = s.to_ascii_lowercase();
                if docs {
                    matches!(ext.as_str(), "txt" | "pdf")
                } else {
                    matches!(ext.as_str(), "txt" | "json" | "md")
                }
            })
        })
        .map(|f| view! {<option value=f.sha256.clone()>{f.name.clone()}</option>})
        .collect_view()
        .into_any()
}

fn profile(p: &Project, csrf: &str) -> AnyView {
    let to = format!("/projects/{}", p.id);
    let records=p.personal.facts.iter().enumerate().map(|(i,f)|{
        let value=f.confirmed.as_ref().unwrap_or(&f.original).clone();
        let source=p.references.iter().find(|r|r.sha256==f.source).map(|r|r.name.clone()).unwrap_or_else(||short(&f.source));
        let state=if f.confirmed.is_none(){"Confirm"}else{"Update"};
        let correction=(value!=f.original).then(||view!{<p class="pr-help">{format!("Original · {}",f.original)}</p>});
        view!{<form method="post" action=to.clone() autocomplete="off" class="pr-divided">
            {fields(p,csrf)}<input type="hidden" name="index" value=i/>
            <div class="pr-between"><label for=format!("private-fact-{i}")><strong>{f.field.clone()}</strong></label>
                <small class=if f.confirmed.is_some(){"ok"}else{"muted"}>{format!("{source} · entry {}{}",f.line,if f.confirmed.is_some(){" · Confirmed"}else{""})}</small></div>
            {correction}
            <div class="pr-actions pr-flex-field"><input id=format!("private-fact-{i}") name="value" value=value maxlength="512" required/>
                <button class="pr-btn" name="action" value="private_confirm">{state}</button></div>
        </form>}
    }).collect_view();
    view!{<section class="pr-card pr-stack">
        <div class="pr-between">{title("file","Profile facts")}<a class="pr-btn" href=section(p,"files")>{icon("upload")}"Add reference"</a></div>
        <p class="pr-help">"Add a text CV or flat JSON profile under Files. Confirm or correct each entry before using it in an application."</p>
        <form method="post" action=to class="pr-actions pr-flex-field">{fields(p,csrf)}
            <select name="source" aria-label="Profile reference" required><option value="">"Select a profile file"</option>{options(p,false)}</select>
            <button class="pr-btn" name="action" value="private_profile">"Extract facts"</button>
        </form>{records}
    </section>}.into_any()
}

fn jobs(p: &Project, csrf: &str) -> AnyView {
    let to = format!("/projects/{}", p.id);
    let listings = &p.personal.matches;
    let roles=listings.roles.iter().enumerate().map(|(index,role)|{
        let gaps=role.gaps(&p.personal.facts);
        let list=if gaps.is_empty(){"All listed requirements have a literal match.".to_owned()}else{format!("No confirmed match for {}",gaps.join(", "))};
        let apply=if application_url(&role.url){
            let initial=p.personal.facts.iter().filter_map(|f|f.confirmed.as_ref().map(|value|format!("{}: {value}",f.field)))
                .take(12).collect::<Vec<_>>().join("\n");
            view!{<details class="pr-details"><summary>"Draft application"</summary>
                <form action=to.clone() method="post" class="pr-stack" autocomplete="off">
                    {fields(p,csrf)}<input type="hidden" name="role" value=index/>{profile_field()}
                    <label class="pr-label">"Answers"<textarea name="answers" required rows="4" maxlength="8192">{textarea_text(&initial)}</textarea></label>
                    <p class="pr-help">"Keep only the confirmed fields that match this form. Use one field and value per line."</p>
                    <label class="pr-label">"Resume"<select name="attachment"><option value="">"No attachment"</option>{options(p,true)}</select></label>
                    <div><button name="action" value="private_apply" class="pr-btn">"Save local draft"</button></div>
                </form>
            </details>}.into_any()
        }else{view!{<small>"Local comparison only. A standard Lever application address is required for filling."</small>}.into_any()};
        view!{<article class="pr-divided pr-stack"><div><h3>{role.title.clone()}</h3><p>{format!("{} · {}",role.employer,role.location)}</p></div>
            <p>{role.requirements.join(" · ")}</p><p class="pr-help">{list}</p>{apply}
        </article>}
    }).collect_view();
    let example =
        r#"[{"employer":"Example","title":"Designer","location":"Pune","requirements":["Figma"]}]"#;
    let previous = (!listings.query.is_empty()).then(|| {
        format!(
            "{} · {}",
            count(listings.roles.len(), "result"),
            listings.query
        )
    });
    view!{<section class="pr-card pr-stack">{title("list","Find a role")}
        <p class="pr-help">"Search a local list of job openings. Compare requirements with confirmed facts."</p>
        <form action=to method="post" class="pr-stack">{fields(p,csrf)}
            <label class="pr-label">"Listings file"<select name="source" required><option value="">"Select a JSON directory"</option>{options(p,false)}</select></label>
            <div class="pr-actions pr-flex-field"><input name="query" placeholder="Role, city or skill" aria-label="Role, city or skill" required maxlength="160"/>
            <button name="action" value="private_search" class="pr-btn">"Search roles"</button></div>
        </form>
        <details class="pr-details"><summary>"Listings format"</summary><p class="pr-help">"Add an optional url for each application."</p><pre class="pr-pre" tabindex="0">{example}</pre></details>
        {previous}{roles}
    </section>}.into_any()
}

pub(super) fn panel(p: &Project, csrf: &str) -> AnyView {
    if !idle(p) {
        return ().into_any();
    }
    let history=(!p.personal.submissions.is_empty()).then(||{
        let rows=p.personal.submissions.iter().rev().map(|s|view!{
            <details class="pr-details"><summary>{if s.confirmed.is_some(){"Acknowledged"}else{"Unverified · locked"}}{format!(" · {}",short(&s.identity))}</summary>
                {material(&s.draft)}
            </details>
        }).collect_view();
        view!{<section class="pr-card pr-stack">{title("time","Submission history")}{rows}</section>}
    });
    if let Some(draft) = &p.personal.draft {
        return view! {<div class="pr-stack">{selected(p,csrf,draft)}{history}</div>}.into_any();
    }
    view!{<div class="pr-split">
        <div class="pr-stack">{profile(p,csrf)}{jobs(p,csrf)}</div>
        <div class="pr-stack">
            <form class="pr-card pr-stack" method="post" action=format!("/projects/{}",p.id) autocomplete="off">
                {title("message","WhatsApp Web")}{fields(p,csrf)}
                <p class="pr-help">"Choose one contact. The guest must show their exact name and international number before you can draft a message."</p>
                {profile_field()}
                <label class="pr-label">"Contact name"<input name="contact" required maxlength="96" placeholder="As shown in the chat"/></label>
                <label class="pr-label">"Phone number"<input type="tel" name="number" required maxlength="16" placeholder="+12025550103"/></label>
                <div><button name="action" value="private_contact" class="pr-btn">"Choose contact"</button></div>
            </form>
            <section class="pr-card pr-stack">{title("shield","Kept on this device")}
                <p class="pr-help">"Profile records and drafts stay out of model prompts. Each website action needs your approval. Project exports include private records."</p>
            </section>{history}
        </div>
    </div>}.into_any()
}
