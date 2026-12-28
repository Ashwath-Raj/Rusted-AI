use super::*;
use BrowserStatus as Status;
use rusted_tools::project::browser;

fn status_message(status: Status) -> &'static str {
    match status {
        Status::Ready => "Account and editor verified. No message was sent.",
        Status::SignIn => {
            "Sign in manually in the guest. Request a private session from Handoff, then inspect the conversation."
        }
        Status::Challenge => {
            "The website needs your attention. Resolve the prompt manually before requesting inspection."
        }
        Status::Generating => "The response is still in progress. Inspect again when it finishes.",
        Status::Complete => {
            "A website response is visible. Its claims and files still need independent verification."
        }
        Status::Refused => {
            "The visible response contains a refusal or warning. No change was applied."
        }
        Status::Incomplete => {
            "The response or download is incomplete. Check the guest browser before continuing."
        }
        Status::Ambiguous => {
            "Could not verify the active window, account, website controls or destination. Inspect the guest before continuing."
        }
        Status::Offline => "ChatGPT is unavailable. The local checkpoint and handoff are saved.",
        Status::Uncertain => {
            "The submission may have reached ChatGPT. Inspect the conversation before continuing. Nothing was retried."
        }
    }
}

impl ComposedTaskService {
    pub(super) async fn stage_browser_file(&self, p: &mut Project, id: &str) -> Result<()> {
        let (turn, file) = p
            .turns
            .iter()
            .rev()
            .filter(|t| t.base == p.current.tree && t.status == Status::Complete)
            .find_map(|t| t.artifacts.iter().find(|f| f.sha256 == id).map(|f| (t, f)))
            .ok_or_else(|| {
                invalid("This response has no verified file for the current checkpoint.")
            })?;
        let vault = self.vault(&p.id)?;
        let hash = file.sha256.clone();
        let data = blocking(move || vault.read(&hash).map_err(file_error)).await?;
        let origin = if turn.source_reply.is_some() {
            "Without sign-in · local ZIP from reply text"
        } else if turn.signed_out {
            "Without sign-in · website download"
        } else {
            &turn.conversation
        };
        let source = format!(
            "ChatGPT web · {origin} · response {} · prompt {}",
            turn.response.as_deref().unwrap_or("unknown"),
            turn.observed_prompt.as_deref().unwrap_or("unconfirmed")
        );
        let incoming = Incoming {
            name: file.name.clone(),
            data,
            base: turn.base.clone(),
            replace: false,
            path: None,
            source,
            at: file.received_at,
        };
        self.stage_candidate(p, Candidate::Artifact(incoming)).await
    }

    pub(super) async fn browser_operation(
        &self,
        p: &mut Project,
        vault: ProjectVault,
        auth: AuthorizedToolCall,
        cancel: &CancellationToken,
        start: Instant,
        session_owner: Option<&str>,
    ) -> Result<String> {
        let manual = p
            .in_flight
            .as_ref()
            .is_some_and(|c| matches!(c.operation, Operation::Browser { manual: true, .. }));
        let turn = browser::run(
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
        let status = turn.status;
        let uploaded = turn.submitted;
        if (!turn.conversation.is_empty() && p.conversation.url.is_empty())
            && (uploaded || turn.prompt.is_empty())
        {
            p.conversation.url.clone_from(&turn.conversation);
        }
        let signed_out = p.conversation.signed_out.is_some();
        let mut note = if manual && session_owner.is_some() {
            "Private sign-in step ended. VM internet is managed separately. Inspect the account and conversation before sending.".to_owned()
        } else if manual {
            "Private guest network access ended. Inspect the account and conversation before sending.".to_owned()
        } else if signed_out && status == Status::SignIn {
            "The site requires sign-in. Continue locally or select a signed-in account in a new objective.".to_owned()
        } else if signed_out && status == Status::Ready {
            "Verified a signed-out chat with an empty conversation. No message was sent.".to_owned()
        } else if signed_out && status == Status::Ambiguous {
            "Could not verify this temporary chat. Check the guest window or start a fresh chat in a new objective.".to_owned()
        } else {
            status_message(status).to_owned()
        };
        if let Some(reply) = turn.source_reply {
            note = match reply {
                SourceReply::Rejected => "The text files failed validation. Check the tree hash, paths, file contents and size limit. No change was applied.",
                SourceReply::Packaged { .. } => "Files from the reply were packaged locally. Inspect them in Handoff before applying.",
            }.to_owned();
        }
        let auto = if (turn.source_reply.is_none() || turn.submitted)
            && turn.artifacts.len() == 1
            && status == Status::Complete
            && !cancel.is_cancelled()
        {
            Some(turn.artifacts[0].sha256.clone())
        } else {
            None
        };
        if !turn.rejected.is_empty() {
            note="A download failed file-type, archive or sensitive-content checks. Only its name, size and digest were retained locally.".into();
        }
        let mut log = format!(
            "Website {status:?} · {} · submission attempted {uploaded} · approval prompt {} · response {}. {}",
            turn.conversation,
            turn.prompt,
            turn.response.as_deref().unwrap_or("unconfirmed"),
            if session_owner.is_some() {
                "Web action permission released. VM internet remains under separate operator control."
            } else {
                "Guest network revocation verified."
            }
        );
        if let Some(reply) = turn.source_reply {
            log.push_str(&format!(" Source text in reply · {reply:?}."));
        }
        for file in turn.artifacts.iter().chain(&turn.rejected) {
            p.task.spent.download_bytes = p.task.spent.download_bytes.saturating_add(file.size);
            log.push_str(&format!(
                " {} · {} bytes · SHA-256 {}.",
                file.name, file.size, file.sha256
            ));
        }
        let reconciled = p.uncertain.as_ref().is_some_and(|c| matches!(&c.operation,
            Operation::Browser{prompt:Some(hash),destination,..}
            if turn.observed_prompt.as_ref()==Some(hash) && destination.same_browser(&p.conversation)
            && turn.status==Status::Complete && turn.response.is_some()
            && (signed_out || !turn.conversation.is_empty())));
        if let Some(chat) = &mut p.conversation.signed_out
            && (reconciled
                || uploaded
                    && turn.observed_prompt.as_ref() == Some(&turn.prompt)
                    && (matches!(status, Status::Complete | Status::Refused)
                        || status == Status::Incomplete && turn.collecting.is_some()))
            && let (Some(prompt), Some(response)) = (&turn.observed_prompt, &turn.response)
        {
            chat.previous = Some(Box::new(VisibleExchange {
                location: turn.temporary_location.clone(),
                prompt: prompt.clone(),
                response: response.clone(),
            }));
        }
        p.turns.push(turn);
        if reconciled {
            p.uncertain = None;
        }
        if status == Status::Uncertain
            || uploaded && status == Status::Generating
            || uploaded
                && status == Status::Incomplete
                && p.turns
                    .last()
                    .is_none_or(|turn| turn.observed_prompt.as_ref() != Some(&turn.prompt))
        {
            engine::interrupt(p, &note, cancel.is_cancelled())?;
        } else {
            let state = if cancel.is_cancelled() && !manual {
                note = "Cancelled. No additional browser action was dispatched.".into();
                TaskState::Cancelled
            } else if manual || matches!(status, Status::Complete | Status::Ready) {
                TaskState::Planning
            } else {
                TaskState::Blocked
            };
            engine::observed(p, state, &note)?;
            if let Some(hash) = auto {
                match self.stage_browser_file(p, &hash).await {
                    Ok(()) => log.push_str(&format!(" {}", dispatch::candidate_note(p))),
                    Err(error) => {
                        let reason = match error {
                            ApiError::InvalidRequest { message }
                            | ApiError::Conflict { message } => {
                                privacy::evidence_text(&message, 512)
                            }
                            _ => "Could not validate this file.".to_owned(),
                        };
                        let problem = format!("File quarantined. {reason} No change was applied.");
                        p.task.state = p.task.state.transition_to(TaskState::Blocked)?;
                        p.task.note = problem.clone();
                        log.push_str(&format!(" {problem}"));
                    }
                }
            }
        }
        Ok(log)
    }
}
