//! Visible ChatGPT operator. A bounded lease spans one approval. Read-only
//! polling may repeat, but a click, upload or edit is never retried.
mod source;
use super::*;
use rusted_policy::project::is_digest;
use rusted_types::{
    privacy::sensitive,
    web::{BrowserStep, Interaction, PageState, conversation_url, plain_name},
};
use std::collections::BTreeSet;

struct Session<'a> {
    guest: &'a dyn GuestRuntimeClient,
    run: String,
    destination: Conversation,
    vault: &'a ProjectVault,
    max: u64,
    turn: BrowserTurn,
    source_text: Option<String>,
    prior_prompt: Option<(String, String)>,
    prior_download: Option<String>,
}

fn names(files: &[ProjectFile]) -> Vec<String> {
    let mut names = files.iter().map(|f| f.name.clone()).collect::<Vec<_>>();
    names.sort();
    names
}

fn checked(mut page: PageState, dest: &Conversation) -> Result<PageState> {
    if !page.matched {
        return Ok(PageState {
            status: Some(match page.status {
                Some(
                    s @ (BrowserStatus::Offline
                    | BrowserStatus::SignIn
                    | BrowserStatus::Challenge
                    | BrowserStatus::Incomplete),
                ) => s,
                _ => BrowserStatus::Ambiguous,
            }),
            ..Default::default()
        });
    }
    if (!page.url.is_empty() && !conversation_url(&page.url))
        || (!dest.url.is_empty() && dest.url != page.url)
        || dest.signed_out.is_none() && page.temporary_location.is_some()
        || dest.signed_out.is_some() && !page.url.is_empty()
        || dest
            .signed_out
            .as_ref()
            .and_then(|chat| chat.previous.as_ref())
            .is_some_and(|pair| pair.location != page.temporary_location)
        || [
            &page.editor,
            &page.reply,
            &page.last_user,
            &page.temporary_location,
        ]
        .iter()
        .any(|hash| hash.as_deref().is_some_and(|h| !is_digest(h)))
        || !source::matches_page(&page, dest)
        || page.downloads.len() > 16
        || page.attached.len() > 8
        || page
            .downloads
            .iter()
            .chain(page.attached.iter())
            .any(|name| !plain_name(name))
        || page.downloads.iter().collect::<BTreeSet<_>>().len() != page.downloads.len()
    {
        return Err("The observed conversation, controls or links are ambiguous.");
    }
    page.excerpt = page
        .excerpt
        .filter(|_| page.source_text.is_none())
        .map(|s| evidence_text(&s, 4096));
    page.attached.sort();
    Ok(page)
}

fn editable(page: &PageState) -> bool {
    page.matched
        && matches!(
            page.status,
            None | Some(BrowserStatus::Complete | BrowserStatus::Refused)
        )
}

fn completed(page: &PageState, prompt: &str, before: Option<&str>, dest: &Conversation) -> bool {
    page.matched
        && page.last_user.as_deref() == Some(prompt)
        && page.status == Some(BrowserStatus::Complete)
        && page.reply.is_some()
        && page.reply.as_deref() != before
        && (conversation_url(&page.url)
            || dest.signed_out.is_some() && page.url.is_empty() && dest.url.is_empty())
}

impl Session<'_> {
    async fn step(&self, step: Interaction) -> Result<PageState> {
        let request = BrowserStep {
            run: self.run.clone(),
            destination: self.destination.clone(),
            step,
        };
        self.guest
            .website(request, CHANNEL)
            .await
            .map_err(|_| "The visible guest browser could not be verified.")
    }

    async fn inspect(&self) -> Result<PageState> {
        let step = if let Some((run, prompt)) = &self.prior_prompt {
            Interaction::Reconcile {
                run: run.clone(),
                prompt: prompt.clone(),
            }
        } else {
            Interaction::Inspect
        };
        let page = checked(self.step(step).await?, &self.destination)?;
        if let Some((_, hash)) = &self.prior_prompt
            && page.matched
            && page.last_user.as_ref() != Some(hash)
        {
            return Err("The interrupted prompt was not observed.");
        }
        Ok(page)
    }

    fn record(&mut self, p: &PageState) {
        if p.matched {
            if !p.url.is_empty() {
                self.turn.conversation = p.url.clone();
            }
            self.turn.observed_prompt.clone_from(&p.last_user);
            self.turn
                .temporary_location
                .clone_from(&p.temporary_location);
            self.turn.response.clone_from(&p.reply);
            self.turn.downloads.clone_from(&p.downloads);
            self.turn.excerpt.clone_from(&p.excerpt);
        }
        self.turn.status = p.status.unwrap_or(BrowserStatus::Ready);
    }

    async fn open(&self) -> Result<PageState> {
        // Reconciliation must never displace the only window that can
        // establish the identity of a conversation created by the last Send.
        if self.prior_prompt.is_some() && self.destination.url.is_empty()
            || self
                .destination
                .signed_out
                .as_ref()
                .is_some_and(|s| s.previous.is_some())
        {
            return self.inspect().await;
        }
        // Reuse a correctly focused existing window, including the one in
        // which the operator just authenticated. Never duplicate a prompt.
        if let Ok(existing) = self.inspect().await
            && (existing.matched
                || matches!(
                    existing.status,
                    Some(BrowserStatus::SignIn | BrowserStatus::Challenge)
                ))
        {
            return Ok(existing);
        }
        if !self.step(Interaction::Open).await?.activated {
            return Err("Could not open the guest browser.");
        }
        for _ in 0..10 {
            tokio::time::sleep(Duration::from_millis(950)).await;
            let page = self.inspect().await?;
            if page.status != Some(BrowserStatus::Ambiguous) {
                return Ok(page);
            }
        }
        Err("The guest page did not settle or match the selected chat.")
    }

    async fn prepare(&self, hash: &str) -> Result<String> {
        let text = String::from_utf8(
            self.vault
                .read(hash)
                .map_err(|_| "Prompt is unavailable.")?,
        )
        .map_err(|_| "Invalid prompt encoding.")?;
        if digest(text.as_bytes()) != hash
            || text.len() > 60000
            || text.is_empty()
            || sensitive(&text)
        {
            return Err("The exact reviewed prompt is unavailable.");
        }
        let mut total = 0;
        for file in &self.turn.references {
            total += file.size;
            if total > MAX_TREE_BYTES as u64 || !plain_name(&file.name) {
                return Err("Invalid attachment scope.");
            }
            let bytes = self
                .vault
                .read(&file.sha256)
                .map_err(|_| "Attachment missing or changed.")?;
            if bytes.len() as u64 != file.size
                || digest(&bytes) != file.sha256
                || rusted_workspace::project::check_payload(&file.name, &bytes).is_err()
            {
                return Err("Attachment no longer matches the approved material.");
            }
            let path = format!("engineering/{}/uploads/{}", self.run, file.name);
            self.guest
                .write_file(path, bytes, true, CHANNEL)
                .await
                .map_err(|_| "Unable to stage an approved attachment.")?;
        }
        Ok(text)
    }

    async fn send(&mut self, prompt: String, initial: &PageState) -> Result<PageState> {
        let hash = digest(prompt.as_bytes());
        if !editable(initial)
            || !initial.attached.is_empty()
            || initial.editor != Some(digest(b""))
            || initial.last_user.as_ref() == Some(&hash)
        {
            return Err("The editor is occupied, a duplicate is visible or the page is not ready.");
        }
        for (index, file) in self.turn.references.iter().enumerate() {
            let attached = self
                .step(Interaction::Attach { file: file.clone() })
                .await?;
            if !attached.activated {
                return Err("The visible file chooser could not be verified.");
            }
            let page = self.inspect().await?;
            if !editable(&page)
                || page.attached != names(&self.turn.references[..=index])
                || page.url != initial.url
                || page.temporary_location != initial.temporary_location
                || page.last_user != initial.last_user
                || page.reply != initial.reply
            {
                return Err("The visible attachment list changed.");
            }
        }
        if !self.step(Interaction::Fill { prompt }).await?.activated {
            return Err("The full prompt could not be verified.");
        }
        let expected = names(&self.turn.references);
        loop {
            let page = self.inspect().await?;
            if !editable(&page)
                || page.attached != expected
                || page.editor.as_ref() != Some(&hash)
                || page.url != initial.url
                || page.temporary_location != initial.temporary_location
                || page.last_user != initial.last_user
                || page.reply != initial.reply
            {
                return Err("The recipient, attachment list, prompt or conversation changed.");
            }
            if page.can_send {
                break;
            }
            tokio::time::sleep(Duration::from_millis(900)).await;
        }
        self.turn.submitted = true;
        self.turn.status = BrowserStatus::Uncertain;
        let sent = self
            .step(Interaction::Submit {
                digest: hash.clone(),
                files: self.turn.references.clone(),
            })
            .await?;
        if !sent.activated {
            return Err("The Send result is uncertain. Inspect the conversation.");
        }
        let mut previous = None;
        loop {
            tokio::time::sleep(Duration::from_millis(1200)).await;
            let page = self.inspect().await?;
            if matches!(
                page.status,
                Some(
                    BrowserStatus::SignIn
                        | BrowserStatus::Challenge
                        | BrowserStatus::Offline
                        | BrowserStatus::Ambiguous
                )
            ) {
                return Err("The destination could not be confirmed after Send.");
            }
            if page.last_user.as_ref() == Some(&hash) {
                if !page.url.is_empty() {
                    self.destination.url.clone_from(&page.url);
                    self.turn.conversation.clone_from(&page.url);
                }
                if matches!(
                    page.status,
                    Some(BrowserStatus::Refused | BrowserStatus::Incomplete)
                ) {
                    return Ok(page);
                }
                if completed(&page, &hash, initial.reply.as_deref(), &self.destination) {
                    let signature = (
                        page.reply.clone(),
                        page.url.clone(),
                        page.temporary_location.clone(),
                        page.downloads.clone(),
                    );
                    if previous.as_ref() == Some(&signature) {
                        return Ok(page);
                    }
                    previous = Some(signature);
                    continue;
                }
            }
            previous = None;
        }
    }

    async fn download(&mut self, response: &str, name: &str) -> Result<()> {
        if self.max == 0 || !self.turn.downloads.iter().any(|n| n == name) {
            return Err("Download is outside the reviewed scope.");
        }
        self.turn.collecting = Some(name.to_owned());
        let run = self.prior_download.as_ref().unwrap_or(&self.run).clone();
        let step = if self.prior_download.is_some() {
            Interaction::InspectDownload {
                run: run.clone(),
                response: response.to_owned(),
                name: name.to_owned(),
                max_bytes: self.max,
            }
        } else {
            // The host must remember a possible click even if it disappears
            // before the guest acknowledges it or the turn can be committed.
            let vault = self.vault.clone();
            let destination = Conversation {
                url: self.turn.conversation.clone(),
                ..self.destination.clone()
            };
            let pending = (response.to_owned(), name.to_owned(), run.clone());
            tokio::task::spawn_blocking(move || {
                vault.reserve_download(&destination, &pending.0, &pending.1, &pending.2)
            })
            .await
            .map_err(|_| "Download reservation interrupted.")?
            .map_err(
                |_| "Download already reserved or unavailable. Inspect the original attempt.",
            )?;
            let click = self
                .step(Interaction::Download {
                    response: response.to_owned(),
                    name: name.to_owned(),
                })
                .await?;
            if !click.activated {
                return Err("Download was not confirmed.");
            }
            Interaction::Collect {
                name: name.to_owned(),
                max_bytes: self.max,
            }
        };
        let file = loop {
            tokio::time::sleep(Duration::from_millis(850)).await;
            let receipt = self.step(step.clone()).await?;
            if let Some(file) = receipt.file {
                break file;
            }
            if receipt.status != Some(BrowserStatus::Incomplete) {
                return Err("The download is incomplete.");
            }
        };
        if file.name != name || !(1..=self.max).contains(&file.size) || !is_digest(&file.sha256) {
            return Err("Unrecognized download.");
        }
        let path = format!("engineering/{run}/downloads/{name}");
        let bytes = self
            .guest
            .read_file(path, file.size as usize, CHANNEL)
            .await
            .map_err(|_| "Guest download unavailable.")?;
        if bytes.len() as u64 != file.size || digest(&bytes) != file.sha256 {
            return Err("Download identity mismatch.");
        }
        self.max -= file.size;
        // Do not retain even a quarantined copy of a credential-bearing
        // archive. Its identity remains in the audit trail, never its bytes.
        let candidate = name.to_owned();
        let (safe, bytes) = tokio::task::spawn_blocking(move || {
            let safe = if candidate.to_ascii_lowercase().ends_with(".zip") {
                SourceTree::from_zip(&bytes).is_ok_and(|tree| !tree.files().is_empty())
            } else {
                rusted_workspace::project::check_payload(&candidate, &bytes).is_ok()
            };
            (safe, bytes)
        })
        .await
        .map_err(|_| "File inspection interrupted.")?;
        if !safe {
            self.turn.collecting = None;
            self.turn.rejected.push(ProjectFile {
                received_at: now(),
                ..file
            });
            return Err("The downloaded file was rejected by local inspection.");
        }
        let sha256 = self
            .vault
            .put(&bytes)
            .map_err(|_| "Could not quarantine the file.")?;
        self.turn.artifacts.push(ProjectFile {
            name: name.to_owned(),
            sha256,
            size: file.size,
            received_at: now(),
        });
        self.turn.collecting = None;
        Ok(())
    }

    async fn interact(
        &mut self,
        manual: bool,
        prompt: Option<String>,
        retrieve: Option<&(String, String)>,
    ) -> Result<()> {
        if manual {
            // No automated reads, screens, input or website inspection during
            // manual sign-in. The operator explicitly ends the private window.
            self.turn.status = BrowserStatus::SignIn;
            if !self.step(Interaction::Open).await?.activated {
                return Err("Guest browser unavailable.");
            }
            return std::future::pending().await;
        }
        let initial = self.open().await?;
        if initial.temporary_location.is_some()
            && self.prior_prompt.is_none()
            && !self
                .destination
                .signed_out
                .as_ref()
                .is_some_and(|chat| chat.previous.is_some())
        {
            return Err("Expected the homepage for a new chat.");
        }
        if initial.matched
            && self.prior_prompt.is_none()
            && !self
                .destination
                .matches_visible(initial.last_user.as_deref(), initial.reply.as_deref())
        {
            return Err("This temporary conversation cannot be verified.");
        }
        if self.prior_prompt.is_some() && initial.status == Some(BrowserStatus::Complete) {
            // Recovery requires the same stable visible response as a new
            // turn. No fill, send or download can follow this inspection.
            tokio::time::sleep(Duration::from_millis(950)).await;
            let again = self.inspect().await?;
            if again.status != initial.status
                || again.url != initial.url
                || again.temporary_location != initial.temporary_location
                || again.reply.is_none()
                || again.reply != initial.reply
                || again.downloads != initial.downloads
                || again.source_text != initial.source_text
            {
                return Err("The visible reply is still changing.");
            }
            self.source_text.clone_from(&initial.source_text);
        }
        self.record(&initial);
        if !editable(&initial) {
            return Ok(());
        }
        if let Some(text) = prompt {
            self.turn.status = BrowserStatus::Ambiguous;
            // The last prompt seen on entry belongs to an older turn. It
            // cannot stand in for confirmation of this submission.
            self.turn.observed_prompt = None;
            self.turn.response = None;
            self.turn.excerpt = None;
            self.turn.downloads.clear();
            let answer = self.send(text, &initial).await?;
            self.record(&answer);
            if answer.status != Some(BrowserStatus::Complete) {
                return Ok(());
            }
            self.source_text = answer.source_text;
            let response = answer.reply.ok_or("No reply found.")?;
            for name in answer.downloads.iter().take(4) {
                self.turn.status = BrowserStatus::Incomplete;
                self.download(&response, name).await?;
                self.turn.status = BrowserStatus::Complete;
            }
        } else if let Some((response, name)) = retrieve {
            self.turn.status = BrowserStatus::Incomplete;
            if initial.status != Some(BrowserStatus::Complete)
                || initial.reply.as_ref() != Some(response)
            {
                return Err("The reply changed.");
            }
            self.download(response, name).await?;
            self.turn.status = BrowserStatus::Complete;
        }
        Ok(())
    }
}

/// Use only the exact reviewed inputs. On timeout, preserve the last known
/// status. Durable state marks an uncertain submission before another action.
pub async fn run(
    guest: &dyn GuestRuntimeClient,
    p: &Project,
    vault: &ProjectVault,
    auth: AuthorizedToolCall,
    cancel: &CancellationToken,
    session_owner: Option<&str>,
) -> Result<BrowserTurn> {
    let scope = authorize(p, &auth)?;
    let Operation::Browser {
        destination,
        manual,
        retrieve,
        prompt,
        references,
        wait_secs,
        max_bytes,
        prior,
    } = &scope.operation
    else {
        return Err("Wrong approval for website interaction.");
    };
    if destination != &p.conversation
        || p.task.brief.mode != Reasoning::ChatGptWeb
        || !destination.valid_access()
        || *manual && destination.signed_out.is_some()
        || cancel.is_cancelled()
    {
        return Err("Website routing changed or cancelled.");
    }
    let mut session = Session {
        guest,
        run: run_id(scope),
        destination: destination.clone(),
        vault,
        max: *max_bytes,
        prior_prompt: prior.clone().filter(|_| retrieve.is_none()),
        prior_download: prior
            .as_ref()
            .filter(|_| retrieve.is_some())
            .map(|(run, _)| run.clone()),
        source_text: None,
        turn: BrowserTurn {
            approval_id: scope.request.approval_id.clone(),
            account: destination.account.clone(),
            signed_out: destination.signed_out.is_some(),
            temporary_location: None,
            profile: destination.profile.clone(),
            collecting: None,
            rejected: vec![],
            task_id: p.task.id.clone(),
            base: p.current.tree.clone(),
            prompt: prompt.clone().unwrap_or_default(),
            approved_bytes: Some(*max_bytes),
            references: references.clone(),
            status: BrowserStatus::Ambiguous,
            submitted: false,
            observed_prompt: None,
            conversation: destination.url.clone(),
            response: None,
            source_reply: None,
            artifacts: vec![],
            downloads: vec![],
            excerpt: None,
            at: now(),
        },
    };
    let deadline = Instant::now() + Duration::from_secs(*wait_secs);
    let text = if let Some(hash) = prompt {
        Some(tokio::select! {
            ()=cancel.cancelled()=>return Err("Cancelled before website access."),
            result=tokio::time::timeout_at(deadline,session.prepare(hash))=>result.map_err(|_|"Attachment staging timed out.")??,
        })
    } else {
        None
    };
    if cancel.is_cancelled() || Instant::now() >= deadline {
        return Err("Cancelled or timed out before connecting.");
    }
    let remaining = deadline
        .saturating_duration_since(Instant::now())
        .as_secs()
        .max(1);
    let lease = Egress::web(guest, &auth, &session.run, remaining, session_owner)?;
    let result = tokio::select! {
        biased;
        ()=cancel.cancelled()=>Err("Cancelled."),
        response=tokio::time::timeout_at(deadline,session.interact(*manual,text,retrieve.as_ref()))=>response.unwrap_or(Err("Website timeout.")),
    };
    lease.close()?;
    if result.is_ok() && !cancel.is_cancelled() {
        session.retain_sources(p, cancel).await;
    }
    if result.is_err()
        && !matches!(
            session.turn.status,
            BrowserStatus::SignIn | BrowserStatus::Incomplete | BrowserStatus::Uncertain
        )
    {
        session.turn.status = if session.turn.submitted {
            BrowserStatus::Uncertain
        } else {
            BrowserStatus::Ambiguous
        };
    }
    session.turn.at = now();
    Ok(session.turn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_007_010_anonymous_root_requires_two_matching_messages() {
        let mut session = Conversation {
            profile: format!("guest-{}", "a".repeat(32)),
            signed_out: Some(Default::default()),
            ..Default::default()
        };
        let mut page = PageState {
            matched: true,
            ..Default::default()
        };
        assert!(session.matches_visible(None, None));
        let user = digest(b"message");
        let answer = digest(b"reply");
        page.last_user = Some(user.clone());
        page.reply = Some(answer.clone());
        page.status = Some(BrowserStatus::Complete);
        assert!(!session.matches_visible(Some(&user), Some(&answer)));
        assert!(completed(&page, &user, None, &session));
        assert!(!completed(&page, &user, None, &Conversation::default()));
        session.signed_out = Some(SignedOutChat {
            previous: Some(Box::new(VisibleExchange {
                location: None,
                prompt: user.clone(),
                response: answer.clone(),
            })),
        });
        assert!(session.matches_visible(Some(&user), Some(&answer)));
        assert!(!session.matches_visible(None, None));
        assert!(!session.matches_visible(Some(&user), Some(&user)));
        assert!(!session.matches_visible(Some(&answer), Some(&answer)));
        assert!(!session.can_retrieve(&user));
        assert!(session.can_retrieve(&answer));
    }

    #[test]
    fn web_007_008_011_only_a_new_answer_in_the_matching_chat_can_finish() -> Result<()> {
        let dest = Conversation {
            signed_out: None,
            url: "https://chatgpt.com/c/alpha".into(),
            account: "Atlas".into(),
            profile: "tests".into(),
        };
        let old = digest(b"old");
        let prompt = digest(b"prompt");
        let mut page = PageState {
            matched: true,
            url: dest.url.clone(),
            last_user: Some(prompt.clone()),
            reply: Some(old.clone()),
            status: Some(BrowserStatus::Complete),
            ..Default::default()
        };
        assert!(!completed(&page, &prompt, Some(&old), &dest));
        page.reply = Some(digest(b"new"));
        assert!(completed(&page, &prompt, Some(&old), &dest));
        for status in [
            BrowserStatus::Generating,
            BrowserStatus::Refused,
            BrowserStatus::Incomplete,
            BrowserStatus::Ambiguous,
        ] {
            page.status = Some(status);
            assert!(!completed(&page, &prompt, Some(&old), &dest));
        }
        page.excerpt = Some("password=private".into());
        assert_eq!(
            checked(page.clone(), &dest)?.excerpt.as_deref(),
            Some("[redacted]")
        );
        page.url.push_str("?token=private");
        assert!(checked(page, &dest).is_err());
        Ok(())
    }
}
