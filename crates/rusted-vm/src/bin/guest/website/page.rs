//! Derive facts from one fresh, visible, top-level browser document. Missing
//! controls never fall back to keystrokes, coordinates or cached observations.
use super::*;
use access::{Node, Tree};
use rusted_types::{
    privacy::{evidence_text, sensitive},
    web::{MAX_SOURCE_TEXT_BYTES, conversation_url, plain_name, source_object},
};

pub(super) struct View {
    pub page: PageState,
    pub editor: Option<usize>,
    pub send: Option<usize>,
    pub upload: Option<usize>,
    pub menu: Option<usize>,
    pub links: Vec<(String, usize)>,
}

fn single(items: &[usize]) -> Option<usize> {
    match items {
        [one] => Some(*one),
        _ => None,
    }
}
fn button(n: &Node) -> bool {
    matches!(
        n.role.as_str(),
        "push button" | "toggle button" | "button" | "menu item"
    )
}
fn ancestor(tree: &Tree, id: usize, tag: &str) -> bool {
    let mut index = Some(id);
    while let Some(node) = index.and_then(|i| tree.items.get(i)) {
        if node.tag == tag {
            return true;
        }
        index = node.parent;
    }
    false
}

pub(super) fn barrier(label: &str) -> Option<BrowserStatus> {
    let s = label.to_ascii_lowercase();
    if [
        "verify you are human",
        "checking your browser",
        "human verification",
        "captcha",
        "just a moment…",
        "security check",
        "too many requests",
        "usage limit",
        "rate limit",
        "confirm your identity",
        "you've reached your limit",
        "you’ve reached your limit",
    ]
    .iter()
    .any(|q| s.contains(q))
    {
        Some(BrowserStatus::Challenge)
    } else if [
        "you're offline",
        "you’re offline",
        "no internet",
        "this site can’t be reached",
        "this site can't be reached",
        "err_internet_disconnected",
        "err_name_not_resolved",
    ]
    .iter()
    .any(|q| s.contains(q))
    {
        Some(BrowserStatus::Offline)
    } else if [
        "something went wrong",
        "error generating",
        "response was interrupted",
        "network error",
        "failed to upload",
        "stopped thinking",
        "stopped generating",
        "error in message stream",
    ]
    .iter()
    .any(|q| s.contains(q))
    {
        Some(BrowserStatus::Incomplete)
    } else {
        None
    }
}

pub(super) fn refusal(s: &str) -> bool {
    let s = s.to_lowercase().replace('’', "'");
    [
        "i can't assist",
        "i cannot assist",
        "i'm unable to",
        "i can't help",
        "i cannot help",
        "i can't provide",
        "i cannot provide",
        "i must decline",
        "i can't comply",
        "i cannot comply",
        "i won't provide",
        "cannot fulfill this",
        "violates our usage policies",
        "may violate our",
        "content has been flagged",
        "unable to comply",
    ]
    .iter()
    .any(|p| s.contains(p))
}

pub(super) fn link_name(label: &str) -> Option<&str> {
    let name = label
        .trim()
        .strip_prefix("Download ")
        .unwrap_or(label.trim());
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    (plain_name(name)
        && matches!(
            ext.as_str(),
            "zip"
                | "patch"
                | "diff"
                | "txt"
                | "md"
                | "json"
                | "rs"
                | "html"
                | "css"
                | "toml"
                | "ts"
                | "js"
                | "jsx"
                | "tsx"
                | "py"
                | "go"
                | "svg"
                | "png"
                | "jpg"
                | "webp"
        ))
    .then_some(name)
}

pub(super) fn allowed_link(uri: &str, name: &str) -> bool {
    if uri.len() > 4096 || uri.contains(['\\', '\n', '\r']) {
        return false;
    }
    uri == format!("sandbox:/mnt/data/{name}")
        || uri.starts_with("https://files.oaiusercontent.com/")
        || uri.starts_with("https://chatgpt.com/")
        || uri.starts_with("blob:https://chatgpt.com/")
}

// An ordered list can render its item number as a static sibling before
// the speaker heading. It belongs to the list, outside the message.
fn numbered_item(tree: &Tree, i: usize) -> bool {
    tree.items[i].role == "list item"
        && tree.items.get(i + 1).is_some_and(|marker| {
            marker.parent == Some(i)
                && marker.role == "static"
                && marker.name.trim().strip_suffix('.').is_some_and(|digits| {
                    (1..=4).contains(&digits.len()) && digits.bytes().all(|c| c.is_ascii_digit())
                })
        })
}

fn article_text(tree: &Tree, article: usize) -> Option<String> {
    let mut parts = vec![];
    let mut len = 0;
    for (i, n) in tree
        .items
        .iter()
        .enumerate()
        .skip(article + 1 + usize::from(numbered_item(tree, article)))
    {
        if !tree.under(i, article) {
            break;
        }
        if n.visible()
            && n.role == "static"
            && !ancestor(tree, i, "button")
            && !matches!(
                n.name.trim(),
                "You said:" | "ChatGPT said:" | "You said" | "ChatGPT said"
            )
        {
            // Chromium exposes <pre><code> as an unnamed static wrapper
            // followed by its actual text. Never ignore an empty leaf or
            // substitute an accessible label for the source bytes.
            if n.name.is_empty()
                && n.tag == "code"
                && n.parent.is_some_and(|p| tree.items[p].tag == "pre")
                && tree.items.get(i + 1).is_some_and(|c| {
                    c.parent == Some(i) && c.visible() && c.role == "static" && !c.name.is_empty()
                })
            {
                continue;
            }
            len += n.name.len() + 1;
            if len > 65536 || n.name.is_empty() {
                return None;
            }
            parts.push(n.name.clone());
        }
    }
    (!parts.is_empty()).then(|| parts.join("\n"))
}
fn said(tree: &Tree, i: usize, who: &str) -> bool {
    let n = &tree.items[i];
    let label = |s: &str| s.trim().trim_end_matches(':') == who;
    if matches!(
        n.name.trim().trim_end_matches(':'),
        "You said" | "ChatGPT said"
    ) {
        return label(&n.name);
    }
    tree.items
        .iter()
        .enumerate()
        .skip(i + 1)
        .take(12)
        .take_while(|(j, _)| tree.under(*j, i))
        .find(|(_, h)| h.visible() && h.role == "heading")
        .is_some_and(|(_, h)| label(&h.name))
}

// The signed-out site can assign an opaque address on the first send.
// It is observable only in this window. Never store, display or navigate
// to that address. The authenticated /c/ URL allowlist is unchanged.
pub(super) fn temporary_location(url: &str) -> Option<String> {
    let token = url.strip_prefix("https://chatgpt.com/uc/")?;
    (token.len() == 36
        && token.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
            }
        }))
    .then(|| sha256_hex(url.as_bytes()))
}

// Some website layouts expose a list of turns in the main landmark.
// Only a direct, labelled speaker heading identifies such an item. Exclude
// the entire turn from account, composer and action discovery, including
// any nested lists in an untrusted response.
fn message_regions(tree: &Tree, doc: usize) -> (Vec<usize>, Vec<bool>) {
    let mut turns = Vec::new();
    let mut inside = vec![false; tree.items.len()];
    for (i, n) in tree
        .items
        .iter()
        .enumerate()
        .skip(doc + 1)
        .take_while(|(j, _)| tree.under(*j, doc))
    {
        if n.parent.is_some_and(|p| inside[p]) {
            inside[i] = true;
            continue;
        }
        if !n.visible() {
            continue;
        }
        let list_turn = n.role == "list item"
            && n.parent.is_some_and(|p| tree.items[p].role == "list")
            && ancestor(tree, i, "main")
            && !ancestor(tree, i, "nav")
            && tree
                .items
                .get(i + 1 + usize::from(numbered_item(tree, i)))
                .is_some_and(|h| {
                    h.parent == Some(i)
                        && h.visible()
                        && h.role == "heading"
                        && matches!(
                            h.name.trim().trim_end_matches(':'),
                            "You said" | "ChatGPT said"
                        )
                });
        if n.tag == "article" || list_turn {
            turns.push(i);
            inside[i] = true;
        }
    }
    (turns, inside)
}

impl View {
    fn blocked(state: BrowserStatus) -> Self {
        Self {
            page: PageState {
                status: Some(state),
                ..PageState::default()
            },
            editor: None,
            send: None,
            upload: None,
            menu: None,
            links: vec![],
        }
    }

    pub fn read(tree: &Tree, destination: &Conversation, after_submit: bool) -> Self {
        let Some(doc) = single(&tree.find(|_, n| n.role == "document web")) else {
            return Self::blocked(BrowserStatus::Ambiguous);
        };
        let Some(url) = tree.url(doc) else {
            return Self::blocked(BrowserStatus::Ambiguous);
        };
        #[cfg(test)]
        let url = tests::canonical_url(url);
        if url.starts_with("https://auth.openai.com/")
            || url.starts_with("https://chatgpt.com/auth/")
        {
            return Self::blocked(BrowserStatus::SignIn);
        }
        if url.starts_with("chrome-error:") || url.starts_with("brave-error:") {
            return Self::blocked(BrowserStatus::Offline);
        }
        let temporary_location = temporary_location(&url);
        let expected = if let Some(chat) = &destination.signed_out {
            destination.url.is_empty()
                && (url == SITE || temporary_location.is_some())
                && match &chat.previous {
                    None => after_submit || url == SITE,
                    Some(exchange) => exchange.location == temporary_location,
                }
        } else if destination.url.is_empty() {
            url == SITE || (after_submit && conversation_url(&url))
        } else {
            url == destination.url && conversation_url(&url)
        };
        #[cfg(test)]
        let expected = expected || url.starts_with("http://127.0.0.1:") && destination.url == url;
        if !expected {
            return Self::blocked(BrowserStatus::Ambiguous);
        }
        let in_doc = |i| tree.under(i, doc);
        let (articles, in_turn) = message_regions(tree, doc);
        let signed_out = destination.signed_out.is_some();
        let mut login_offer = false;
        for (i, n) in tree
            .items
            .iter()
            .enumerate()
            .filter(|(i, n)| in_doc(*i) && n.visible())
        {
            if matches!(n.role.as_str(), "password" | "password text" | "protected") {
                return Self::blocked(BrowserStatus::SignIn);
            }
            if !in_turn[i] {
                if (button(n) || n.role == "link")
                    && matches!(
                        n.name.to_ascii_lowercase().trim(),
                        "log in" | "sign in" | "login"
                    )
                {
                    if !signed_out {
                        return Self::blocked(BrowserStatus::SignIn);
                    }
                    // This header can scroll out of the viewport when we
                    // reveal the editor. Require a rendered, enabled offer
                    // on this document, just like the account control.
                    // Never activate it.
                    login_offer |= n.flag(8) && !ancestor(tree, i, "form");
                }
                if signed_out && button(n) && n.name.starts_with("Open profile menu") {
                    return Self::blocked(BrowserStatus::Ambiguous);
                }
                if signed_out
                    && [
                        "log in to continue",
                        "sign in to continue",
                        "login required",
                        "sign in required",
                        "log in to keep chatting",
                        "log in to send",
                    ]
                    .iter()
                    .any(|phrase| n.name.to_ascii_lowercase().contains(phrase))
                {
                    return Self::blocked(BrowserStatus::SignIn);
                }
            }
            if !in_turn[i]
                && let Some(s) = barrier(&n.name)
            {
                return Self::blocked(s);
            }
            if matches!(n.role.as_str(), "dialog" | "alert" | "alert dialog") {
                return Self::blocked(BrowserStatus::Challenge);
            }
        }
        // Only a navigation/profile control can establish account identity.
        // Text inside a conversation or editor is never account evidence.
        let account = tree.find_visible(|i, n| {
            in_doc(i)
                && button(n)
                && !in_turn[i]
                && !ancestor(tree, i, "form")
                && (n.name == destination.account && ancestor(tree, i, "nav")
                    || n.name == format!("Open profile menu, {}", destination.account)
                    || n.name == format!("Open profile menu {}", destination.account)
                    || n.name == "Open profile menu"
                        && tree
                            .items
                            .iter()
                            .enumerate()
                            .skip(i + 1)
                            .take_while(|(j, _)| tree.under(*j, i))
                            .any(|(_, c)| c.visible() && c.name == destination.account))
        });
        if signed_out {
            if !login_offer || !destination.account.is_empty() {
                return Self::blocked(BrowserStatus::Ambiguous);
            }
        } else if destination.account.trim().is_empty() || single(&account).is_none() {
            return Self::blocked(BrowserStatus::Ambiguous);
        }
        let controls =
            |i, n: &Node| in_doc(i) && !in_turn[i] && !ancestor(tree, i, "nav") && n.flag(8);
        let editor = single(&tree.find_visible(|i, n| {
            controls(i, n)
                && n.flag(7)
                && matches!(n.role.as_str(), "entry" | "text" | "section" | "paragraph")
                && matches!(
                    n.name.as_str(),
                    "Message ChatGPT"
                        | "Chat with ChatGPT"
                        | "Ask ChatGPT"
                        | "Ask anything"
                        | "Send a message"
                        | "Prompt"
                        | "Type a message"
                )
        }));
        let buttons = |labels: &[&str]| {
            tree.find(|i, n| controls(i, n) && button(n) && labels.contains(&n.name.as_str()))
        };
        let send = single(&buttons(&["Send", "Send prompt", "Send message"]));
        let generating = !tree
            .find_visible(|i, n| {
                controls(i, n)
                    && button(n)
                    && matches!(
                        n.name.as_str(),
                        "Stop" | "Stop generating" | "Stop streaming" | "Stop response"
                    )
            })
            .is_empty();
        if signed_out && editor.is_none() && !generating {
            return Self::blocked(BrowserStatus::Ambiguous);
        }
        let mut view = Self {
            page: PageState {
                url: if url == SITE || signed_out {
                    String::new()
                } else {
                    url
                },
                temporary_location,
                matched: true,
                can_send: send.is_some(),
                editor: editor
                    .and_then(|i| tree.text(i))
                    .map(|s| sha256_hex(s.as_bytes())),
                ..PageState::default()
            },
            editor,
            send,
            upload: single(&tree.find(|i, n| {
                controls(i, n)
                    && button(n)
                    && (matches!(
                        n.name.as_str(),
                        "Upload from computer"
                            | "Add photos & files"
                            | "Upload files"
                            | "Add files"
                    ) || n.name.starts_with("Upload from computer: "))
            })),
            menu: single(&buttons(&[
                "Add files and more",
                "Add photos and files",
                "Attach files",
            ])),
            links: vec![],
        };
        for (i, n) in tree
            .items
            .iter()
            .enumerate()
            .filter(|(i, n)| in_doc(*i) && n.visible() && button(n))
        {
            if in_turn[i] || ancestor(tree, i, "nav") {
                continue;
            }
            let name = n
                .name
                .strip_prefix("Upload from computer: ")
                .filter(|s| *s != "No file chosen")
                .or_else(|| n.name.strip_prefix("Remove attachment "))
                .or_else(|| n.name.strip_prefix("Remove file "));
            if let Some(name) = name {
                if !plain_name(name) {
                    return Self::blocked(BrowserStatus::Ambiguous);
                }
                view.page.attached.push(name.to_owned());
            } else if matches!(n.name.as_str(), "Remove attachment" | "Remove file") {
                let files = tree.find_visible(|j, m| {
                    n.parent.is_some_and(|p| tree.under(j, p))
                        && m.role == "static"
                        && plain_name(&m.name)
                        && m.name.contains('.')
                });
                let Some(file) = single(&files) else {
                    return Self::blocked(BrowserStatus::Ambiguous);
                };
                view.page.attached.push(tree.items[file].name.clone());
            }
        }
        view.page.attached.sort();
        if generating {
            view.page.status = Some(BrowserStatus::Generating);
        } else if editor.is_none() || view.page.editor.is_none() {
            view.page.status = Some(BrowserStatus::Ambiguous);
        }
        let Some(user) = articles
            .iter()
            .rev()
            .find(|i| said(tree, **i, "You said"))
            .copied()
        else {
            if signed_out
                && (!articles.is_empty()
                    || view.page.temporary_location.is_some()
                    || tree.items.iter().enumerate().any(|(i, n)| {
                        in_doc(i)
                            && n.visible()
                            && n.role == "heading"
                            && matches!(
                                n.name.trim().trim_end_matches(':'),
                                "You said" | "ChatGPT said"
                            )
                    }))
                && !generating
            {
                return Self::blocked(BrowserStatus::Ambiguous);
            }
            return view;
        };
        if let Some(text) = article_text(tree, user).filter(|s| !sensitive(s)) {
            view.page.last_user = Some(sha256_hex(text.as_bytes()));
        }
        if signed_out && view.page.last_user.is_none() && !generating {
            return Self::blocked(BrowserStatus::Ambiguous);
        }
        if view.page.status.is_some() {
            return view;
        }
        let Some(reply) = articles
            .last()
            .copied()
            .filter(|i| *i > user && said(tree, *i, "ChatGPT said"))
        else {
            view.page.status = Some(BrowserStatus::Generating);
            return view;
        };
        let Some(text) = article_text(tree, reply) else {
            view.page.status = Some(BrowserStatus::Incomplete);
            return view;
        };
        view.page.reply = Some(sha256_hex(text.as_bytes()));
        view.page.excerpt = Some(evidence_text(&text, 4096));
        let finished = !tree
            .find(|i, n| {
                tree.under(i, reply)
                    && button(n)
                    && matches!(
                        n.name.as_str(),
                        "Copy response"
                            | "Copy"
                            | "Good response"
                            | "Bad response"
                            | "Read aloud"
                            | "Regenerate"
                    )
            })
            .is_empty();
        view.page.status = Some(if refusal(&text) {
            BrowserStatus::Refused
        } else if let Some(status) = barrier(&text) {
            status
        } else if !finished || sensitive(&text) {
            BrowserStatus::Incomplete
        } else {
            BrowserStatus::Complete
        });
        if view.page.status == Some(BrowserStatus::Complete) {
            for i in tree.find(|i, n| tree.under(i, reply) && n.role == "link" && n.usable()) {
                if let Some(name) = link_name(&tree.items[i].name)
                    && tree.link_target(i).is_some_and(|uri| {
                        allowed_link(&uri, name) || fixture_link(&uri, &view.page.url)
                    })
                {
                    view.links.push((name.to_owned(), i));
                    view.page.downloads.push(name.to_owned());
                }
            }
            if signed_out && view.page.downloads.is_empty() && source_object(&text).is_some() {
                // Never put raw JSON with potentially escaped sensitive
                // values in the persistent response excerpt.
                view.page.excerpt = None;
                if text.len() <= MAX_SOURCE_TEXT_BYTES {
                    view.page.source_text = Some(text);
                } else {
                    view.page.excerpt = Some("Text files exceeded the 48 KiB reply limit.".into());
                }
            }
        }
        view
    }
}

fn fixture_link(_target: &str, _url: &str) -> bool {
    #[cfg(test)]
    if tests::is_fixture() {
        return _target.starts_with(tests::LOCAL);
    }
    #[cfg(test)]
    if _url.starts_with("http://127.0.0.1:") && _target.starts_with(_url) {
        return true;
    }
    false
}
