//! Private records stay separate from project briefs, prompt generation and model context.
use super::*;
use rusted_tools::project::{personal as browser, run_id};
use rusted_types::personal::*;
use std::collections::BTreeMap;

pub(super) fn inspecting(p: &Project, action: &ProjectAction) -> bool {
    matches!(
        action,
        ProjectAction::Private {
            request: PrivateCommand::Review {
                purpose: Purpose::Inspect
            }
        }
    ) && p
        .uncertain
        .as_ref()
        .is_some_and(|c| matches!(c.operation, Operation::Private { .. }))
}

fn facts(source: &str, text: &str) -> Result<Vec<Fact>> {
    let mut result = Vec::new();
    let mut insert = |i: usize, key: &str, value: &str| -> Result<()> {
        let field = key.trim();
        let value = value.trim();
        if i > 65535
            || !field_text(field, 80)
            || !field_text(value, 512)
            || field.contains(':')
            || privacy::sensitive(&format!("{field}: {value}"))
            || result.len() >= 128
        {
            return Err(invalid(
                "Use up to 128 short profile fields. Remove secrets, hidden characters and oversized entries.",
            ));
        }
        result.push(Fact {
            source: source.into(),
            line: i as u16,
            field: field.into(),
            original: value.into(),
            confirmed: None,
            at: None,
        });
        Ok(())
    };
    if text.trim_start().starts_with('{') {
        let object: BTreeMap<String, serde_json::Value> =
            serde_json::from_str(text).map_err(|_| {
                invalid("Use a flat JSON object with one string or string array per field.")
            })?;
        for (i, (field, v)) in object.into_iter().enumerate() {
            let value = match v {
                serde_json::Value::String(s) => s,
                serde_json::Value::Array(a) => a
                    .iter()
                    .map(|s| {
                        s.as_str()
                            .ok_or_else(|| invalid("Use text entries in profile lists."))
                    })
                    .collect::<Result<Vec<_>>>()?
                    .join(", "),
                _ => {
                    return Err(invalid(
                        "Use text values for facts, including grades and dates.",
                    ));
                }
            };
            insert(i + 1, &field, &value)?;
        }
    } else {
        for (i, line) in text.lines().enumerate() {
            let line = line.trim_start_matches(['#', '-', '*', ' ']).trim();
            if line.is_empty() {
                continue;
            }
            let (key, value) = line.split_once(':').unwrap_or(("CV entry", line));
            insert(i + 1, key, value)?;
        }
    }
    if result.is_empty() {
        return Err(invalid(
            "No profile facts found. Add a text CV or a flat JSON profile.",
        ));
    }
    Ok(result)
}

fn search(source: String, text: &str, query: String) -> Result<Matches> {
    if !field_text(&query, 160) {
        return Err(invalid("Enter the title, location or skill to search for."));
    }
    let mut roles:Vec<Listing>=serde_json::from_str(text).map_err(|_|invalid("Use a JSON array of roles with employer, title, location, requirements and an optional url."))?;
    if roles.len() > 128 || roles.iter().any(|r| !r.valid()) {
        return Err(invalid(
            "Use up to 128 valid role listings, each with 1–24 requirements.",
        ));
    }
    roles.retain(|role| {
        let terms = format!(
            "{} {} {} {}",
            role.title,
            role.employer,
            role.location,
            role.requirements.join(" ")
        )
        .to_lowercase();
        query
            .split_whitespace()
            .all(|word| terms.contains(&word.to_lowercase()))
    });
    roles.truncate(20);
    Ok(Matches {
        source,
        query,
        roles,
    })
}

fn answers(facts: &[Fact], text: &str) -> Result<Vec<Answer>> {
    if text.len() > 8192 {
        return Err(invalid("Up to twelve short answers are supported."));
    }
    let mut results = vec![];
    for row in text.lines().filter(|line| !line.trim().is_empty()) {
        let (key, value) = row
            .split_once(':')
            .ok_or_else(|| invalid("Use one Field: value per line."))?;
        let Some(f) = facts.iter().find(|f| {
            f.field.eq_ignore_ascii_case(key.trim()) && f.confirmed.as_deref() == Some(value.trim())
        }) else {
            return Err(invalid(
                "Unsupported claim excluded. Every label and answer must match a confirmed profile fact. No application was prepared.",
            ));
        };
        results.push(Answer {
            field: f.field.clone(),
            value: value.trim().into(),
            source: f.source.clone(),
            line: f.line,
        });
    }
    Ok(results)
}

fn new_draft(personal: &mut Personal, draft: Draft) -> Result<()> {
    if personal.draft.is_some() {
        return Err(conflict(
            "Clear the previous draft before selecting a different destination.",
        ));
    }
    if !draft.valid(Purpose::Inspect) {
        return Err(invalid(
            "Use a dedicated profile, a unique international number for a contact or a supported application URL and confirmed answers.",
        ));
    }
    if personal
        .submissions
        .iter()
        .any(|s| s.identity == browser::identity(&draft))
    {
        return Err(conflict(
            "This application already has a submission record. Check the website instead of repeating it.",
        ));
    }
    personal.observed = None;
    personal.prepared = None;
    personal.draft = Some(draft);
    Ok(())
}

impl ComposedTaskService {
    async fn private_source(&self, p: &Project, source: &str) -> Result<String> {
        let file = p
            .references
            .iter()
            .find(|f| f.sha256 == source)
            .ok_or_else(|| invalid("Choose a reference from this project."))?;
        if file.size > 256 * 1024
            || !file.name.rsplit_once('.').is_some_and(|(_, ext)| {
                matches!(ext.to_ascii_lowercase().as_str(), "txt" | "md" | "json")
            })
        {
            return Err(invalid(
                "Use a TXT, Markdown or JSON reference up to 256 KiB. A PDF may be attached separately.",
            ));
        }
        let vault = self.vault(&p.id)?;
        let hash = source.to_owned();
        blocking(move || {
            let raw = vault.read(&hash).map_err(file_error)?;
            String::from_utf8(raw).map_err(|_| invalid("This file must contain UTF-8 text."))
        })
        .await
    }

    pub(super) async fn manage_private(
        &self,
        p: &mut Project,
        request: PrivateCommand,
    ) -> Result<String> {
        let note = match request {
            PrivateCommand::Import { source } => {
                if p.personal.facts.iter().any(|f| f.source == source) {
                    return Err(conflict("This profile was already imported."));
                }
                let entries = facts(&source, &self.private_source(p, &source).await?)?;
                let count = entries.len();
                if count + p.personal.facts.len() > 128 {
                    return Err(invalid("A project supports 128 profile fields."));
                }
                p.personal.facts.extend(entries);
                format!("Extracted {count} unconfirmed profile entries from {source}.")
            }
            PrivateCommand::Confirm { index, value } => {
                if p.personal.draft.is_some() {
                    return Err(conflict(
                        "Clear the draft before changing any supporting facts.",
                    ));
                }
                let fact = p
                    .personal
                    .facts
                    .get_mut(index)
                    .ok_or_else(|| invalid("Unknown profile entry."))?;
                if !field_text(&value, 512)
                    || privacy::sensitive(&format!("{}: {value}", fact.field))
                {
                    return Err(invalid("Use a short personal fact without credentials."));
                }
                fact.confirmed = Some(value);
                fact.at = Some(epoch_secs());
                format!("Operator confirmed entry {} of {}.", fact.line, fact.source)
            }
            PrivateCommand::Search { source, query } => {
                let text = self.private_source(p, &source).await?;
                p.personal.matches = search(source, &text, query)?;
                format!(
                    "Found {} matching roles in the selected local directory. Missing evidence remains a gap.",
                    p.personal.matches.roles.len()
                )
            }
            PrivateCommand::Apply {
                profile,
                role,
                answers: requested,
                attachment,
            } => {
                let role = p
                    .personal
                    .matches
                    .roles
                    .get(role)
                    .cloned()
                    .ok_or_else(|| invalid("Choose a matching job first."))?;
                let answers = answers(&p.personal.facts, &requested)?;
                let attachment = attachment
                    .map(|hash| {
                        p.references
                            .iter()
                            .find(|f| f.sha256 == hash)
                            .cloned()
                            .ok_or_else(|| invalid("Choose a project attachment."))
                    })
                    .transpose()?;
                new_draft(
                    &mut p.personal,
                    Draft {
                        profile,
                        material: Material::Application {
                            role,
                            answers,
                            attachment,
                        },
                    },
                )?;
                "Application drafted locally from confirmed facts. No form has been touched.".into()
            }
            PrivateCommand::Contact {
                profile,
                contact,
                number,
            } => {
                new_draft(
                    &mut p.personal,
                    Draft {
                        profile,
                        material: Material::Message {
                            contact,
                            number,
                            text: String::new(),
                        },
                    },
                )?;
                "Select the individual conversation in the private guest window. Check it before composing.".into()
            }
            PrivateCommand::Compose { text } => {
                let draft = p
                    .personal
                    .draft
                    .as_mut()
                    .ok_or_else(|| invalid("Choose a contact first."))?;
                if p.personal.observed != Some(Observation::Identified)
                    || p.personal.prepared.is_some()
                {
                    return Err(conflict(
                        "Inspect the selected contact in the guest before composing.",
                    ));
                }
                let Material::Message { text: body, .. } = &mut draft.material else {
                    return Err(invalid("Select a single contact."));
                };
                *body = text.replace("\r\n", "\n");
                if !draft.valid(Purpose::Prepare) {
                    return Err(invalid(
                        "Enter a message up to 2048 bytes without secrets or hidden characters.",
                    ));
                }
                if p.personal
                    .submissions
                    .iter()
                    .any(|s| s.identity == browser::identity(draft))
                {
                    return Err(conflict(
                        "This exact message already has a submission record.",
                    ));
                }
                "Message drafted locally for the verified contact. Nothing was sent.".into()
            }
            PrivateCommand::Discard => {
                p.personal.draft = None;
                p.personal.observed = None;
                p.personal.prepared = None;
                "Cleared the local draft. Any text already in the guest remains there. Submission records are preserved.".into()
            }
            PrivateCommand::Review { purpose } => {
                if p.uncertain.is_some()
                    && !inspecting(
                        p,
                        &ProjectAction::Private {
                            request: PrivateCommand::Review { purpose },
                        },
                    )
                {
                    return Err(conflict("Check the original interrupted operation first."));
                }
                let fingerprint = browser::fingerprint(&p.personal, purpose).map_err(invalid)?;
                let limits = p.task.brief.limits;
                let seconds = limits.browser_secs.min(
                    limits
                        .runtime_secs
                        .saturating_sub(p.task.spent.runtime_secs),
                );
                self.request(
                    p,
                    Operation::Private {
                        purpose,
                        fingerprint,
                        seconds,
                    },
                )?;
                format!("Requested review for {}.", purpose.label().to_lowercase())
            }
        };
        if p.pending.is_none() && p.task.state == TaskState::Planning {
            p.task.note = note.clone();
        }
        Ok(note)
    }

    pub(super) async fn run_private(
        &self,
        p: &mut Project,
        vault: ProjectVault,
        auth: AuthorizedToolCall,
        cancel: &CancellationToken,
        start: Instant,
        session_owner: Option<&str>,
    ) -> Result<String> {
        let claim = p.in_flight.as_ref().ok_or(ApiError::Internal)?;
        let Operation::Private { purpose, .. } = claim.operation else {
            return Err(ApiError::Internal);
        };
        let run = run_id(claim);
        let mut observed = browser::run(
            self.guest_client.as_ref(),
            p,
            &vault,
            auth,
            cancel,
            session_owner,
        )
        .await
        .map_err(invalid)?;
        dispatch::charge_time(p, start);
        let prior = p
            .personal
            .submissions
            .iter_mut()
            .find(|s| Some(&s.draft) == p.personal.draft.as_ref());
        if let Some(receipt) = prior {
            if observed == Observation::Confirmed {
                receipt.confirmed = Some(epoch_secs());
            } else {
                observed = Observation::Uncertain;
            }
        } else if observed == Observation::Confirmed {
            return Err(conflict("No matching submission record."));
        }
        if observed == Observation::Prepared && purpose == Purpose::Prepare {
            p.personal.prepared = Some(run);
        }
        if purpose == Purpose::Inspect
            && p.uncertain
                .as_ref()
                .is_some_and(|c| matches!(c.operation, Operation::Private { .. }))
        {
            // An inconclusive observation never unlocks a duplicate send. The
            // reservation stays durable even if the user clears the draft.
            p.uncertain = None;
            p.paused = false;
        }
        p.personal.observed = Some(observed);
        let message = match observed {
            Observation::Opened if session_owner.is_some() => {
                "The private window is open. VM internet is managed separately. Check the selected page before continuing."
            }
            Observation::Opened => {
                "The private window is open. Network access has ended. Check the selected page before continuing."
            }
            Observation::Identified => {
                "The visible destination and empty editor matched. Nothing was sent."
            }
            Observation::Prepared => {
                "The destination and prepared content matched. Final submission requires a separate review."
            }
            Observation::Confirmed => {
                "The website acknowledged the approved submission. This confirms submission only."
            }
            Observation::Intervention => {
                "Sign in or resolve the website prompt manually. No automatic action was attempted."
            }
            Observation::Ambiguous => {
                "The visible contact, job or form could not be matched exactly. Check the private window before continuing."
            }
            Observation::Uncertain => {
                "Submission is unverified. Check the original page. This action is locked against repetition."
            }
        };
        // A receipt is not verification of unrelated engineering criteria.
        engine::observed(p, TaskState::Planning, message)?;
        Ok(message.into())
    }
}
