//! One reviewed action at a time. Reconciliation is a read-only operation and
//! must match the prior guest marker. No contact directory is requested.
use super::*;
use rusted_types::{
    personal::*,
    web::{BrowserStep, Interaction},
};

/// Stable across retries, project names, display-name changes and profiles.
/// Rewording answers must never permit a second application to the same role.
#[must_use]
pub fn identity(draft: &Draft) -> String {
    match &draft.material {
        Material::Message { number, text, .. } => {
            digest(format!("message\0{number}\0{text}").as_bytes())
        }
        Material::Application { role, .. } => {
            digest(format!("application\0{}", role.url.to_ascii_lowercase()).as_bytes())
        }
    }
}

/// Authorization binds even observations to the exact preceding state.
pub fn fingerprint(personal: &Personal, purpose: Purpose) -> Result<String> {
    let draft = personal.draft.as_ref().ok_or("Choose one target first.")?;
    if !draft.valid(purpose) {
        return Err("The selected profile, target or answers are invalid.");
    }
    let prior = personal
        .submissions
        .iter()
        .find(|s| s.identity == identity(draft));
    if purpose != Purpose::Inspect && prior.is_some() {
        return Err("This action was already reserved. Check the target page instead.");
    }
    if purpose == Purpose::Prepare
        && (personal.observed != Some(Observation::Identified) || personal.prepared.is_some())
    {
        return Err("Inspect the exact contact or job and verify an empty form before filling it.");
    }
    if purpose == Purpose::Submit
        && (personal.observed != Some(Observation::Prepared) || personal.prepared.is_none())
    {
        return Err("A verified preparation is required before the final review.");
    }
    if let Material::Application {
        answers,
        attachment,
        ..
    } = &draft.material
    {
        if answers.iter().any(|a| {
            !personal.facts.iter().any(|f| {
                f.source == a.source
                    && f.line == a.line
                    && f.field == a.field
                    && f.confirmed.as_ref() == Some(&a.value)
            })
        }) {
            return Err("An application answer is no longer supported by the confirmed dossier.");
        }
        if let Some(file) = attachment
            && !rusted_types::web::plain_name(&file.name)
        {
            return Err("Unexpected application attachment.");
        }
    }
    let step = PrivateStep {
        draft: draft.clone(),
        purpose,
        prepared: personal.prepared.clone(),
        submitted: prior.map(|s| s.run.clone()),
    };
    Ok(digest(
        &serde_json::to_vec(&step).map_err(|_| "Unable to validate the exact approval.")?,
    ))
}

/// A final approval is consumed in storage before the website is touched.
pub fn reserve(p: &mut Project, at: u64) -> Result<()> {
    let claim = p.in_flight.as_ref().ok_or("No dispatch claim.")?;
    let Operation::Private {
        purpose,
        fingerprint: approved,
        ..
    } = &claim.operation
    else {
        return Err("Not a private operation.");
    };
    if fingerprint(&p.personal, *purpose)? != *approved {
        return Err("The private action changed after review.");
    }
    if *purpose == Purpose::Submit {
        let draft = p.personal.draft.clone().ok_or("No draft.")?;
        p.personal.submissions.push(Submission {
            identity: identity(&draft),
            draft,
            at,
            run: run_id(claim),
            confirmed: None,
        });
    }
    Ok(())
}

/// Execute through the same guest, egress and cancellation boundary as assisted work.
pub async fn run(
    guest: &dyn GuestRuntimeClient,
    p: &Project,
    vault: &ProjectVault,
    auth: AuthorizedToolCall,
    cancel: &CancellationToken,
    session_owner: Option<&str>,
) -> Result<Observation> {
    let scope = authorize(p, &auth)?;
    let Operation::Private {
        purpose,
        fingerprint: approved,
        seconds,
    } = &scope.operation
    else {
        return Err("Not a private review.");
    };
    let run = run_id(scope);
    let mut original = p.personal.clone();
    if *purpose == Purpose::Submit
        && original.submissions.pop().is_none_or(|s| {
            s.run != run
                || s.confirmed.is_some()
                || original.draft.as_ref() != Some(&s.draft)
                || s.identity != identity(&s.draft)
        })
    {
        return Err("Missing durable submission reservation.");
    }
    if fingerprint(&original, *purpose)? != *approved {
        return Err("The private action changed after approval.");
    }
    let draft = original.draft.ok_or("Missing approved draft.")?;
    let submitted = original
        .submissions
        .iter()
        .find(|s| s.draft == draft)
        .map(|s| s.run.clone());
    let deadline = Instant::now() + Duration::from_secs(*seconds);
    // Hash and stage any approved file with egress still disabled.
    if *purpose == Purpose::Prepare
        && let Material::Application {
            attachment: Some(file),
            ..
        } = &draft.material
    {
        if !p.references.contains(file) {
            return Err("The selected attachment does not belong to this project.");
        }
        let bytes = vault
            .read(&file.sha256)
            .map_err(|_| "Attachment is missing.")?;
        if bytes.len() as u64 != file.size
            || digest(&bytes) != file.sha256
            || rusted_workspace::project::check_payload(&file.name, &bytes).is_err()
        {
            return Err("The selected attachment changed.");
        }
        let path = format!("engineering/{run}/uploads/{}", file.name);
        tokio::select! {
            ()=cancel.cancelled()=>return Err("Cancelled before attachment staging."),
            result=tokio::time::timeout_at(deadline,guest.write_file(path,bytes,true,CHANNEL))=>
                result.map_err(|_|"Attachment staging timed out.")?.map_err(|_|"Attachment could not be staged.")?,
        };
    }
    if cancel.is_cancelled() || Instant::now() >= deadline {
        return Err("Cancelled before connecting.");
    }
    let request = BrowserStep {
        run: run.clone(),
        destination: Conversation::default(),
        step: Interaction::Private {
            request: Box::new(PrivateStep {
                draft,
                purpose: *purpose,
                prepared: original.prepared,
                submitted,
            }),
        },
    };
    let remaining = deadline
        .saturating_duration_since(Instant::now())
        .as_secs()
        .max(1);
    let lease = Egress::web(guest, &auth, &run, remaining, session_owner)?;
    let result = tokio::select! {
        biased;
        ()=cancel.cancelled()=>Err("Cancelled. Check the guest window before continuing."),
        response=tokio::time::timeout_at(deadline,guest.website(request,CHANNEL))=>{
            response.ok().and_then(std::result::Result::ok).and_then(|p|p.private).ok_or("No trustworthy observation from the guest.")
        }
    };
    if *purpose == Purpose::Visit && matches!(result, Ok(Observation::Opened)) {
        tokio::select! { ()=cancel.cancelled()=>(), ()=tokio::time::sleep_until(deadline)=>() }
    }
    lease.close()?;
    let observed = result?;
    match (purpose, observed) {
        (Purpose::Visit, Observation::Opened)
        | (Purpose::Inspect, Observation::Identified | Observation::Prepared)
        | (Purpose::Prepare, Observation::Prepared)
        | (Purpose::Inspect | Purpose::Submit, Observation::Confirmed)
        | (_, Observation::Ambiguous | Observation::Intervention | Observation::Uncertain) => {
            Ok(observed)
        }
        _ => Err("Unexpected private browser result."),
    }
}
