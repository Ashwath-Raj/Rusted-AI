//! Two private visible surfaces. Limit matching to the active conversation
//! header or the named application. Neither selectors nor coordinates arrive
//! from the caller. No website text, contacts or session data leave the guest.
use super::*;
use access::{Node, Tree};
use rusted_types::personal::{Draft, Material, Observation as Seen, PrivateStep, Purpose};

type Check<T> = Result<T, Seen>;

fn one(ids: &[usize]) -> Check<usize> {
    match ids {
        [id] => Ok(*id),
        _ => Err(Seen::Ambiguous),
    }
}

fn button(n: &Node) -> bool {
    n.usable() && matches!(n.role.as_str(), "push button" | "button" | "toggle button")
}

fn same_number(visible: &str, number: &str) -> bool {
    visible
        .chars()
        .filter(|c| !matches!(c, ' ' | '-' | '(' | ')' | '\u{00a0}'))
        .eq(number.chars())
}

fn labelled(tree: &Tree, root: usize, text: &str) -> bool {
    !tree
        .find(|i, n| {
            tree.under(i, root)
                && matches!(
                    n.role.as_str(),
                    "static" | "heading" | "link" | "label" | "status bar"
                )
                && n.name.trim() == text
        })
        .is_empty()
}

struct Form {
    inputs: Vec<(usize, String)>,
    send: Option<usize>,
    upload: Option<usize>,
    attached: bool,
}

enum Visible {
    Form(Form),
    Confirmed,
}

fn message(tree: &Tree, doc: usize, contact: &str, number: &str, text: &str) -> Check<Visible> {
    let main = one(&tree.find(|i, n| tree.under(i, doc) && (n.tag == "main" || n.role == "main")))?;
    let header = one(&tree.find(|i, n| tree.under(i, main) && n.tag == "header"))?;
    let labels = tree.find(|i, n| tree.under(i, header) && n.role == "static");
    let found = labels
        .iter()
        .filter(|i| same_number(&tree.items[**i].name, number))
        .count();
    if found != 1
        || !(contact == number || labelled(tree, header, contact))
        || labels.iter().any(|i| {
            let s = tree.items[*i].name.to_lowercase();
            s.contains("group")
                || s.contains("participants")
                || s.contains("members")
                || s.starts_with('+') && !same_number(&s, number)
        })
    {
        return Err(Seen::Ambiguous);
    }
    // Require a single outgoing bubble, its own author label and delivery
    // indicator. A quoted, incoming or drafted message is not confirmation.
    let bubbles = tree.find(|i, n| {
        tree.under(i, main)
            && matches!(n.role.as_str(), "article" | "list item" | "row")
            && matches!(
                n.name.as_str(),
                "You" | "Outgoing message" | "Message from you"
            )
    });
    if !text.is_empty()
        && let Some(last) = bubbles.last().copied()
        && labelled(tree, last, text)
    {
        if !tree
            .find(|i, n| {
                tree.under(i, last)
                    && matches!(n.name.as_str(), "Delivered" | "Read" | "Sent")
                    && matches!(
                        n.role.as_str(),
                        "image" | "statusbar" | "status bar" | "icon"
                    )
            })
            .is_empty()
        {
            return Ok(Visible::Confirmed);
        }
        return Err(Seen::Uncertain);
    }
    if !text.is_empty() && bubbles.iter().any(|id| labelled(tree, *id, text)) {
        return Err(Seen::Ambiguous);
    }
    let input = one(&tree.find(|i, n| {
        tree.under(i, main)
            && !tree.under(i, header)
            && n.usable()
            && n.flag(7)
            && matches!(n.name.as_str(), "Type a message" | "Message")
    }))?;
    let buttons = tree.find(|i, n| {
        tree.under(i, main) && button(n) && matches!(n.name.as_str(), "Send" | "Send message")
    });
    if buttons.len() > 1
        || !tree
            .find(|i, n| {
                tree.under(i, main)
                    && button(n)
                    && matches!(
                        n.name.as_str(),
                        "Remove attachment"
                            | "Cancel reply"
                            | "Cancel editing"
                            | "Send to multiple contacts"
                    )
            })
            .is_empty()
    {
        return Err(Seen::Ambiguous);
    }
    Ok(Visible::Form(Form {
        inputs: vec![(input, text.into())],
        send: buttons.first().copied(),
        upload: None,
        attached: false,
    }))
}

fn application(tree: &Tree, doc: usize, draft: &Draft, success_path: bool) -> Check<Visible> {
    let Material::Application {
        role,
        answers,
        attachment,
    } = &draft.material
    else {
        return Err(Seen::Ambiguous);
    };
    if !labelled(tree, doc, &role.employer) || !labelled(tree, doc, &role.title) {
        return Err(Seen::Ambiguous);
    }
    if labelled(tree, doc, "Application submitted")
        || labelled(tree, doc, "Thank you for applying!")
    {
        return Ok(Visible::Confirmed);
    }
    if success_path || !labelled(tree, doc, &role.location) {
        return Err(Seen::Ambiguous);
    }
    let form = one(&tree.find(|i, n| tree.under(i, doc) && n.tag == "form"))?;
    let fields = tree.find(|i, n| tree.under(i, form) && n.flag(7));
    if fields.len() != answers.len()
        || !tree
            .find(|i, n| {
                tree.under(i, form)
                    && matches!(
                        n.role.as_str(),
                        "radio button"
                            | "check box"
                            | "combo box"
                            | "list box"
                            | "spin button"
                            | "slider"
                            | "switch"
                    )
            })
            .is_empty()
    {
        return Err(Seen::Ambiguous);
    }
    let mut inputs = Vec::new();
    for answer in answers {
        let ids: Vec<_> = fields
            .iter()
            .copied()
            .filter(|i| {
                let n = &tree.items[*i];
                n.usable()
                    && n.name
                        .trim_end_matches(['*', ' '])
                        .eq_ignore_ascii_case(&answer.field)
            })
            .collect();
        let id = one(&ids)?;
        if inputs.iter().any(|(prior, _)| *prior == id) {
            return Err(Seen::Ambiguous);
        }
        inputs.push((id, answer.value.clone()));
    }
    let uploads = tree.find(|i, n| {
        tree.under(i, form)
            && button(n)
            && (matches!(
                n.name.as_str(),
                "Resume" | "Resume/CV" | "Attach resume" | "Upload resume"
            ) || n.name.starts_with("Resume: "))
    });
    let submitted_file = tree.find(|i, n| {
        tree.under(i, form)
            && matches!(n.role.as_str(), "static" | "push button" | "label")
            && (n.name.ends_with(".txt") || n.name.ends_with(".pdf"))
    });
    let attached = match (attachment, submitted_file.as_slice()) {
        (_, []) => false,
        (Some(f), [index])
            if tree.items[*index].name == f.name
                || tree.items[*index].name == format!("Resume: {}", f.name) =>
        {
            true
        }
        _ => return Err(Seen::Ambiguous),
    };
    if uploads.len() > 1 || (attachment.is_some() && !attached && uploads.is_empty()) {
        return Err(Seen::Ambiguous);
    }
    let send = one(&tree.find(|i, n| {
        tree.under(i, form)
            && button(n)
            && matches!(n.name.as_str(), "Submit application" | "Submit Application")
    }))?;
    Ok(Visible::Form(Form {
        inputs,
        send: Some(send),
        upload: uploads.first().copied(),
        attached,
    }))
}

fn observe(profile: &Profile, draft: &Draft) -> Check<(Tree, Visible)> {
    let tree = Tree::read(&profile.data).ok_or(Seen::Ambiguous)?;
    let doc = one(&tree.find(|_, n| n.role == "document web"))?;
    let url = tree.url(doc).ok_or(Seen::Ambiguous)?;
    #[cfg(test)]
    let url = tests::canonical_url(url);
    let success_path = draft
        .url()
        .strip_suffix("/apply")
        .is_some_and(|base| url == format!("{base}/thanks"));
    if url != draft.url() && !success_path {
        return Err(Seen::Ambiguous);
    }
    if !tree
        .find(|i, n| {
            tree.under(i, doc)
                && (matches!(
                    n.role.as_str(),
                    "password"
                        | "password text"
                        | "protected"
                        | "alert"
                        | "dialog"
                        | "alert dialog"
                ) || matches!(
                    n.name.as_str(),
                    "Log in" | "Sign in" | "Scan the QR code" | "Link with phone number"
                ) || page::barrier(&n.name).is_some())
        })
        .is_empty()
    {
        return Err(Seen::Intervention);
    }
    let page = match &draft.material {
        Material::Message {
            contact,
            number,
            text,
        } => message(&tree, doc, contact, number, text)?,
        Material::Application { .. } => application(&tree, doc, draft, success_path)?,
    };
    if !tree.fresh() {
        return Err(Seen::Ambiguous);
    }
    Ok((tree, page))
}

fn filled(tree: &Tree, form: &Form, attachment: bool) -> bool {
    attachment == form.attached
        && form.send.is_some()
        && form
            .inputs
            .iter()
            .all(|(id, v)| !v.is_empty() && tree.text(*id).as_ref() == Some(v))
        && tree.fresh()
}

fn empty(tree: &Tree, form: &Form) -> bool {
    !form.attached
        && form
            .inputs
            .iter()
            .all(|(id, _)| tree.text(*id).as_deref() == Some(""))
        && tree.fresh()
}

fn edit(profile: &Profile, draft: &Draft, form: &Form, dir: &Path) -> Check<()> {
    // Never edit the same field twice. Reacquire controls and recheck all
    // earlier values after every change, including layout or focus changes.
    for (idx, (_, expected)) in form.inputs.iter().enumerate() {
        let (tree, Visible::Form(current)) = observe(profile, draft)? else {
            return Err(Seen::Ambiguous);
        };
        if current.attached
            || current.inputs.len() != form.inputs.len()
            || current.inputs.iter().enumerate().any(|(i, (key, value))| {
                let before = if i < idx { value.as_str() } else { "" };
                tree.text(*key).as_deref() != Some(before)
            })
            || !tree.fill(current.inputs[idx].0, expected)
        {
            return Err(Seen::Ambiguous);
        }
    }
    if let Material::Application {
        attachment: Some(file),
        ..
    } = &draft.material
    {
        let (tree, Visible::Form(current)) = observe(profile, draft)? else {
            return Err(Seen::Ambiguous);
        };
        if !filled(&tree, &current, false) {
            return Err(Seen::Ambiguous);
        }
        let path = attachment(dir, file).map_err(|_| Seen::Ambiguous)?;
        let host = "jobs.lever.co";
        #[cfg(test)]
        let host = if tests::is_fixture() {
            tests::LOCAL_HOST
        } else {
            host
        };
        if !current.upload.is_some_and(|idx| tree.activate(idx))
            || !tree.choose(&profile.data, &path, host, false)
        {
            return Err(Seen::Ambiguous);
        }
        thread::sleep(Duration::from_millis(450));
    }
    Ok(())
}

fn marker(root: &Path, run: Option<&str>, key: &str, hash: &str) -> Option<PathBuf> {
    let run = run.filter(|s| is_digest(s))?;
    let dir = resolve_confined_path(root, &format!("engineering/{run}")).ok()?;
    let path = dir.join(key);
    (fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && m.nlink() == 1 && m.len() == 64)
        && fs::read_to_string(path).ok().as_deref() == Some(hash))
    .then_some(dir)
}

fn perform(
    root: &Path,
    dir: &Path,
    profile: &Profile,
    request: &PrivateStep,
    hash: &str,
) -> Check<Seen> {
    let draft = &request.draft;
    if request.purpose == Purpose::Visit {
        write_new(&dir.join("visited"), hash.as_bytes()).map_err(|_| Seen::Ambiguous)?;
        profile.launch(draft.url()).map_err(|_| Seen::Ambiguous)?;
        return Ok(Seen::Opened);
    }
    let proof = marker(root, request.prepared.as_deref(), "prepared", hash);
    let receipt = marker(root, request.submitted.as_deref(), "submitted", hash);
    let with_file = matches!(
        draft.material,
        Material::Application {
            attachment: Some(_),
            ..
        }
    );
    let (tree, visible) = observe(profile, draft)?;
    let Visible::Form(form) = visible else {
        return if request.purpose == Purpose::Inspect && receipt.is_some() {
            Ok(Seen::Confirmed)
        } else {
            Err(Seen::Ambiguous)
        };
    };
    if request.submitted.is_some() {
        return Err(Seen::Uncertain);
    }
    match request.purpose {
        Purpose::Inspect if empty(&tree, &form) => Ok(Seen::Identified),
        Purpose::Inspect if proof.is_some() && filled(&tree, &form, with_file) => {
            Ok(Seen::Prepared)
        }
        Purpose::Prepare if request.prepared.is_none() && empty(&tree, &form) => {
            write_new(&dir.join("editing"), hash.as_bytes()).map_err(|_| Seen::Ambiguous)?;
            edit(profile, draft, &form, dir)?;
            let (tree, Visible::Form(current)) = observe(profile, draft)? else {
                return Err(Seen::Ambiguous);
            };
            if !filled(&tree, &current, with_file) {
                return Err(Seen::Ambiguous);
            }
            write_new(&dir.join("prepared"), hash.as_bytes()).map_err(|_| Seen::Ambiguous)?;
            Ok(Seen::Prepared)
        }
        Purpose::Submit if filled(&tree, &form, with_file) => {
            let proof = proof.ok_or(Seen::Ambiguous)?;
            if let Material::Application {
                attachment: Some(file),
                ..
            } = &draft.material
            {
                attachment(&proof, file).map_err(|_| Seen::Ambiguous)?;
            }
            // The previous proof can be consumed once, even across distinct
            // invocations and sessions. Both markers precede the actual click.
            write_new(&proof.join("used"), hash.as_bytes()).map_err(|_| Seen::Uncertain)?;
            write_new(&dir.join("submitted"), hash.as_bytes()).map_err(|_| Seen::Uncertain)?;
            if !form.send.is_some_and(|id| tree.activate(id)) {
                return Err(Seen::Uncertain);
            }
            for _ in 0..4 {
                thread::sleep(Duration::from_millis(650));
                if matches!(observe(profile, draft), Ok((_, Visible::Confirmed))) {
                    thread::sleep(Duration::from_millis(250));
                    if matches!(observe(profile, draft), Ok((_, Visible::Confirmed))) {
                        return Ok(Seen::Confirmed);
                    }
                }
            }
            Err(Seen::Uncertain)
        }
        _ => Err(Seen::Ambiguous),
    }
}

pub(super) fn run(root: &Path, run: &str, request: PrivateStep) -> Result<PageState, String> {
    if !request.draft.valid(request.purpose)
        || request.prepared.as_deref().is_some_and(|s| !is_digest(s))
        || request
            .submitted
            .as_deref()
            .is_some_and(|s| !is_digest(s) || request.purpose != Purpose::Inspect)
    {
        return Err("Invalid personal browser request".into());
    }
    let dir = resolve_confined_path(root, &format!("engineering/{run}"))?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(|_| "Private run unavailable")?;
    let hash = sha256_hex(&serde_json::to_vec(&request.draft).map_err(|_| "Invalid material")?);
    let profile = Profile::new(&format!("private-{}", request.draft.profile))?;
    let private =
        perform(root, &dir, &profile, &request, &hash).unwrap_or_else(|observation| observation);
    Ok(PageState {
        private: Some(private),
        ..PageState::default()
    })
}

#[cfg(test)]
mod tests_numbers {
    use super::*;
    #[test]
    fn ext_005_match_the_entire_international_number() {
        assert!(same_number("+1 (202) 555-0103", "+12025550103"));
        assert!(!same_number("2025550103", "+12025550103"));
        assert!(!same_number("+1 (202) 555-0103, Sam", "+12025550103"));
        assert!(!same_number("+1 (202) 555-0104", "+12025550103"));
    }
}
