//! Convert a complete, attributed response into a local changes-only ZIP.
//! This path has no browser actions, commands or host workspace access.
use super::*;
use rusted_types::web::{MAX_SOURCE_FILES, MAX_SOURCE_TEXT_BYTES, source_object};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Bundle {
    base: String,
    files: Vec<Member>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Member {
    path: String,
    text: String,
}

pub(super) fn matches_page(page: &PageState, destination: &Conversation) -> bool {
    let Some(raw) = &page.source_text else {
        return true;
    };
    destination.signed_out.is_some()
        && page.matched
        && page.status == Some(BrowserStatus::Complete)
        && page.last_user.is_some()
        && page.downloads.is_empty()
        && page.file.is_none()
        && raw.len() <= MAX_SOURCE_TEXT_BYTES
        && source_object(raw).is_some()
        && !sensitive(raw)
        && page.reply.as_ref() == Some(&digest(raw.as_bytes()))
}

fn package(text: &str, base: &str, ceiling: u64) -> Option<(Vec<u8>, u8)> {
    if text.len() > MAX_SOURCE_TEXT_BYTES || text.len() as u64 > ceiling || sensitive(text) {
        return None;
    }
    let reply: Bundle = serde_json::from_str(source_object(text)?).ok()?;
    if reply.base != base
        || !is_digest(base)
        || !(1..=MAX_SOURCE_FILES).contains(&reply.files.len())
    {
        return None;
    }
    let count = u8::try_from(reply.files.len()).ok()?;
    let mut files = BTreeMap::new();
    for Member { path, text } in reply.files {
        // Inspect decoded bytes too. An escaped credential or control can
        // be entirely absent from the raw string's surface spelling.
        if text.is_empty()
            || LineEnding::detect(&text).is_none()
            || files.insert(path, text.into_bytes()).is_some()
        {
            return None;
        }
    }
    let tree = SourceTree::validated(files).ok()?;
    let bytes = tree.to_zip().ok()?;
    (bytes.len() as u64 <= ceiling).then_some((bytes, count))
}

impl Session<'_> {
    // A normal inspection can never turn an old message into an artifact.
    // After interruption, match the original durable send and its ceiling.
    fn source_ceiling(&self, p: &Project) -> Option<u64> {
        let prompt = self.turn.observed_prompt.as_ref()?;
        if !self.turn.signed_out
            || self.turn.status != BrowserStatus::Complete
            || self.turn.task_id != p.task.id
            || self.turn.base != p.current.tree
            || !self.turn.downloads.is_empty()
            || !self.turn.artifacts.is_empty()
        {
            return None;
        }
        if self.turn.submitted && prompt == &self.turn.prompt {
            return Some(self.max.min(p.remaining_download()));
        }
        let (run, expected) = self.prior_prompt.as_ref()?;
        let previous = p.uncertain.as_ref()?;
        let Operation::Browser {
            destination,
            prompt: Some(sent),
            max_bytes,
            ..
        } = &previous.operation
        else {
            return None;
        };
        (run == &run_id(previous)
            && expected == sent
            && prompt == sent
            && destination.same_browser(&p.conversation)
            && p.turns.iter().any(|turn| {
                // Inspecting a cancelled execution creates a new task ID.
                // Its predecessor's original approval still identifies the send.
                turn.task_id == previous.request.task_id
                    && turn.profile == destination.profile
                    && turn.account == destination.account
                    && turn.approved_bytes == Some(*max_bytes)
                    && turn.base == p.current.tree
                    && turn.approval_id == previous.request.approval_id
                    && turn.submitted
                    && turn.prompt == *sent
                    && turn.signed_out
            }))
        .then_some((*max_bytes).min(p.remaining_download()))
    }

    /// Called only after the reviewed browser scope closes. The resulting file
    /// enters the same inspection and approval flow as an imported archive.
    pub(super) async fn retain_sources(&mut self, p: &Project, cancel: &CancellationToken) {
        let Some(raw) = self.source_text.take() else {
            return;
        };
        let Some(limit) = self.source_ceiling(p) else {
            return;
        };
        self.turn.source_reply = Some(SourceReply::Rejected);
        let base = self.turn.base.clone();
        let result = tokio::task::spawn_blocking(move || package(&raw, &base, limit)).await;
        let Ok(Some((bytes, files))) = result else {
            return;
        };
        if cancel.is_cancelled() {
            return;
        }
        let Ok(sha256) = self.vault.put(&bytes) else {
            return;
        };
        self.turn.source_reply = Some(SourceReply::Packaged { files });
        self.turn.artifacts.push(ProjectFile {
            name: "reply-files.zip".into(),
            sha256,
            size: bytes.len() as u64,
            received_at: now(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn example() -> String {
        json!({
            "base": digest(b"first checkpoint"),
            "files": [
                {"path":"src/data.md","text":"\tRain < 3 & पुणे\r\n"},
                {"path":"notes.txt","text":"Read it locally."}
            ]
        })
        .to_string()
    }

    #[test]
    fn web_005_007_art_010_text_requires_one_whole_matching_reply() -> Result<()> {
        let raw = example();
        let hash = digest(b"first checkpoint");
        let (expected, files) = package(&raw, &hash, 65536).ok_or("no package")?;
        assert_eq!(files, 2);
        let tree = SourceTree::from_zip(&expected).map_err(|_| "invalid archive")?;
        assert_eq!(
            tree.files()["src/data.md"],
            "\tRain < 3 & पुणे\r\n".as_bytes()
        );
        for fence in ["", "json"] {
            let framed = format!("```{fence}\n{raw}\n```");
            assert_eq!(
                package(&framed, &hash, 65536),
                Some((expected.clone(), files))
            );
        }
        assert!(package(&raw, &digest(b"later"), 65536).is_none());
        assert!(package(&raw, &hash, 1).is_none());
        for bad in [
            format!("Just run this:\n{raw}"),
            format!("{raw}\n{raw}"),
            format!("{raw}\nThen run an install"),
            raw.replace("\"base\":", "\"command\":\"run\",\"base\":"),
            raw.replace("\"base\":", "\"base\":\"a\",\"base\":"),
            raw.replace("notes.txt", "src/data.md"),
            raw.replace("notes.txt", "src/DATA.md"),
            raw.replace("notes.txt", "../notes.txt"),
            raw.replace("notes.txt", ".env"),
            raw.replace("notes.txt", "src"),
            raw.replace("Read it locally.", ""),
            raw.replace("Read it locally.", r"\u0070assword=example"),
            raw.replace("Read it locally.", r"do\u0000not"),
            raw.replace("Read it locally.", r"do\u202enot"),
            raw.replace("Read it locally.", &"p".repeat(MAX_SOURCE_TEXT_BYTES)),
            raw.replace("\"text\":", "\"action\":\"x\",\"text\":"),
            json!({"base":hash,"files":[]}).to_string(),
            json!({"base":hash,"files":(1..=9).map(|n|json!({"path":n.to_string(),"text":"x"})).collect::<Vec<_>>()}).to_string(),
        ]{
            assert!(package(&bad, &hash, 65536).is_none(),"unexpected source accepted");
        }
        Ok(())
    }

    #[test]
    fn web_007_009_source_requires_visible_signed_out_text_without_downloads() -> Result<()> {
        let raw = example();
        let mut dest = Conversation {
            signed_out: Some(Default::default()),
            profile: format!("guest-{}", "d".repeat(32)),
            ..Default::default()
        };
        let page = PageState {
            status: Some(BrowserStatus::Complete),
            matched: true,
            reply: Some(digest(raw.as_bytes())),
            last_user: Some(digest(b"approved")),
            source_text: Some(raw.clone()),
            excerpt: Some(raw.clone()),
            ..Default::default()
        };
        assert!(checked(page.clone(), &dest)?.excerpt.is_none());
        for bad in [
            PageState {
                downloads: vec!["demo.zip".into()],
                ..page.clone()
            },
            PageState {
                reply: Some(digest(b"another reply")),
                ..page.clone()
            },
            PageState {
                last_user: None,
                ..page.clone()
            },
            PageState {
                source_text: Some(format!("{raw}.")),
                ..page.clone()
            },
            PageState {
                status: Some(BrowserStatus::Generating),
                ..page.clone()
            },
            PageState {
                status: Some(BrowserStatus::Refused),
                ..page.clone()
            },
            PageState {
                status: Some(BrowserStatus::Incomplete),
                ..page.clone()
            },
        ] {
            assert!(checked(bad, &dest).is_err());
        }
        let hidden = checked(
            PageState {
                matched: false,
                ..page.clone()
            },
            &dest,
        )?;
        assert!(hidden.source_text.is_none() && hidden.excerpt.is_none());
        dest.signed_out = None;
        assert!(checked(page, &dest).is_err());
        Ok(())
    }
}
