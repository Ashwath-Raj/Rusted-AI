//! Focus-bound website operator. All production navigation is pinned to the
//! ordinary HTTPS website. The loopback test fixture is compiled only in tests.
use super::{resolve_confined_path, sha256_hex};
use rusted_types::{
    project::{BrowserStatus, Conversation, ProjectFile},
    web::{BrowserStep, Interaction, PageState},
};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[path = "website/access.rs"]
mod access;
#[cfg(test)]
#[path = "website/tests.rs"]
mod tests;

const SITE: &str = "https://chatgpt.com/";
const BRAVE_EXECUTABLES: [&str; 2] = ["/opt/brave.com/brave/brave", "/usr/lib/brave-browser/brave"];
fn desktop(program: &str) -> Command {
    let mut c = Command::new(program);
    c.env("DISPLAY", ":0").stdin(Stdio::null());
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none()
        && let Ok(meta) = fs::metadata("/proc/self")
    {
        c.env(
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path=/run/user/{}/bus", meta.uid()),
        );
    }
    c
}
fn private_dir(path: &Path) -> Result<(), String> {
    if !path.exists() {
        fs::DirBuilder::new()
            .mode(0o700)
            .create(path)
            .map_err(|_| "Could not create private browser directory")?;
    }
    let m = fs::symlink_metadata(path).map_err(|_| "Missing browser directory")?;
    if !m.is_dir()
        || m.permissions().mode() & 0o077 != 0
        || fs::canonicalize(path).ok().as_deref() != Some(path)
        || fs::metadata("/proc/self")
            .ok()
            .is_none_or(|owner| m.uid() != owner.uid())
    {
        return Err("Unsafe browser directory".into());
    }
    Ok(())
}
struct Profile {
    data: PathBuf,
    inbox: PathBuf,
}
impl Profile {
    fn new(label: &str) -> Result<Self, String> {
        Self::with_access(label, false)
    }

    fn with_access(label: &str, signed_out: bool) -> Result<Self, String> {
        if label.len() > 48
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        {
            return Err("Invalid profile name".into());
        }
        let home = PathBuf::from(std::env::var_os("HOME").ok_or("No guest home")?);
        if !home.starts_with("/home")
            || !home.to_str().is_some_and(|s| {
                s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_/".contains(&c))
            })
        {
            return Err("Unexpected guest home".into());
        }
        let prefix = if signed_out {
            ".rusted-guest-chat-"
        } else {
            ".rusted-website-"
        };
        let data = home.join(format!(
            "{prefix}{}",
            if label.is_empty() { "default" } else { label }
        ));
        let inbox = data.join("incoming");
        for dir in [&data, &inbox] {
            private_dir(dir)?;
        }
        let config = data.join("user-dirs.dirs");
        let content = format!("XDG_DOWNLOAD_DIR=\"{}\"\n", inbox.display());
        if !config.exists() {
            write_new(&config, content.as_bytes())?;
        }
        if fs::read_to_string(&config).ok() != Some(content) {
            return Err("Download directory configuration changed".into());
        }
        Ok(Self { data, inbox })
    }

    fn launch(&self, url: &str) -> Result<(), String> {
        #[cfg(test)]
        let local = tests::fixture_url(url);
        #[cfg(test)]
        let url = local.as_deref().unwrap_or(url);
        desktop("/usr/bin/brave-browser")
            .env("XDG_CONFIG_HOME", &self.data)
            .arg(format!("--user-data-dir={}", self.data.display()))
            .args([
                "--new-window",
                "--no-first-run",
                "--no-default-browser-check",
                "--force-renderer-accessibility=complete",
                "--disable-background-networking",
                url,
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "Brave browser is unavailable")?;
        Ok(())
    }
}

fn write_new(path: &Path, data: &[u8]) -> Result<(), String> {
    let mut out = fs::OpenOptions::new()
        .create_new(true)
        .mode(0o600)
        .write(true)
        .open(path)
        .map_err(|_| "Browser action already recorded or storage unavailable")?;
    out.write_all(data)
        .and_then(|_| out.sync_all())
        .and_then(|_| fs::File::open(path.parent().unwrap_or(Path::new(".")))?.sync_all())
        .map_err(|_| "Browser record could not be saved".into())
}
#[path = "website/page.rs"]
mod page;
#[path = "website/personal.rs"]
mod personal;
#[path = "website/preview.rs"]
mod preview;
pub(super) use preview::preview;
use rusted_types::web::{conversation_url, plain_name};

fn is_digest(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn digest_file(path: &Path, max: u64) -> Result<(u64, String), String> {
    let meta = fs::symlink_metadata(path).map_err(|_| "Expected file did not appear")?;
    if !meta.is_file() || meta.nlink() != 1 || !(1..=max.min(2 * 1024 * 1024)).contains(&meta.len())
    {
        return Err("Unsafe, empty or oversized file".into());
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    let file = fs::File::open(path).map_err(|_| "Unable to open staged file")?;
    let opened = file
        .metadata()
        .map_err(|_| "Cannot check the staged file")?;
    if opened.dev() != meta.dev() || opened.ino() != meta.ino() || opened.nlink() != 1 {
        return Err("File identity changed during inspection".into());
    }
    file.take(meta.len() + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Unable to read staged file")?;
    if bytes.len() as u64 != meta.len() {
        return Err("File changed during inspection".into());
    }
    Ok((meta.len(), sha256_hex(&bytes)))
}

fn attachment(dir: &Path, file: &ProjectFile) -> Result<PathBuf, String> {
    if !plain_name(&file.name) || !is_digest(&file.sha256) {
        return Err("Invalid upload name or identity".into());
    }
    let path = resolve_confined_path(dir, &format!("uploads/{}", file.name))?;
    if digest_file(&path, file.size)? != (file.size, file.sha256.clone()) {
        return Err("Upload identity mismatch".into());
    }
    Ok(path)
}

fn activation(dir: &Path, action: &str, name: &str) -> PathBuf {
    dir.join(format!("{action}-{}", sha256_hex(name.as_bytes())))
}

// The profile has one inbox shared by its windows. Accept an automatic
// download only from an initially empty inbox and refuse ambiguous leftovers.
// Do not silently skip entries beyond the inspection limit.
fn pending_files(
    dir: &Path,
    profile: &Profile,
    expected: Option<&str>,
    max: u64,
) -> Result<bool, String> {
    let mut partial = false;
    for folder in [&profile.inbox, &dir.join("downloads")] {
        let files = fs::read_dir(folder).map_err(|_| "Cannot inspect browser downloads")?;
        for (index, entry) in files.enumerate() {
            if index >= 128 {
                return Err("Too many files in the download directory".into());
            }
            let entry = entry.map_err(|_| "Invalid download entry")?;
            let meta = entry.metadata().map_err(|_| "Cannot check download size")?;
            if !meta.is_file() || meta.nlink() != 1 {
                return Err("Unexpected link or special file in downloads".into());
            }
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()).is_some_and(|s| {
                ["part", "crdownload", "download"]
                    .iter()
                    .any(|suffix| s.eq_ignore_ascii_case(suffix))
            }) {
                if meta.len() > max {
                    return Err("Download exceeded its quota".into());
                }
                partial = true;
            } else if folder == &profile.inbox
                && entry
                    .file_name()
                    .to_str()
                    .is_none_or(|s| Some(s) != expected)
            {
                return Err(
                    "Unexpected file in the browser inbox. Inspect it before collecting.".into(),
                );
            }
        }
    }
    Ok(partial)
}

fn collect(dir: &Path, profile: &Profile, name: String, max: u64) -> Result<PageState, String> {
    if !plain_name(&name)
        || !activation(dir, "download", &name).is_file()
        || !(1..=2 * 1024 * 1024).contains(&max)
    {
        return Err("Unrecognized download".into());
    }
    let pending = PageState {
        status: Some(BrowserStatus::Incomplete),
        ..PageState::default()
    };
    let destination = resolve_confined_path(dir, &format!("downloads/{name}"))?;
    let incoming = profile.inbox.join(&name);
    // Never rename a partial file or confirm a browser security warning.
    if pending_files(dir, profile, Some(&name), max)? {
        return Ok(pending);
    }
    if incoming.exists() {
        digest_file(&incoming, max)?;
        // Never replace another file, even if one appears between inspection
        // and isolation. A crash between these operations leaves a detectable
        // hard link and blocks acceptance of either copy.
        fs::hard_link(&incoming, &destination)
            .and_then(|()| fs::remove_file(&incoming))
            .map_err(|_| "Cannot isolate download")?;
    }
    if !destination.exists() {
        return Ok(pending);
    }
    let (size, sha256) = digest_file(&destination, max)?;
    thread::sleep(Duration::from_millis(350));
    if pending_files(dir, profile, None, max)?
        || digest_file(&destination, max)? != (size, sha256.clone())
    {
        return Ok(pending);
    }
    let received_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    Ok(PageState {
        file: Some(ProjectFile {
            name,
            sha256,
            size,
            received_at,
        }),
        ..PageState::default()
    })
}

fn uncertain() -> PageState {
    PageState {
        status: Some(BrowserStatus::Ambiguous),
        ..PageState::default()
    }
}

fn ready_to_edit(page: &PageState) -> bool {
    page.matched
        && matches!(
            page.status,
            None | Some(BrowserStatus::Complete | BrowserStatus::Refused)
        )
}

pub(super) fn run(root: &Path, request: BrowserStep) -> Result<PageState, String> {
    super::require_unprivileged_user()?;
    if let Interaction::Private { request: private } = request.step {
        if request.destination != Conversation::default() || !is_digest(&request.run) {
            return Err("Invalid private request".into());
        }
        return personal::run(root, &request.run, *private);
    }
    let dest = &request.destination;
    if !is_digest(&request.run)
        || !dest.valid_access()
        || dest.account.len() > 96
        || dest.account.chars().any(char::is_control)
        || rusted_types::privacy::sensitive(&dest.account)
        || (!dest.url.is_empty() && !conversation_url(&dest.url))
    {
        return Err("Invalid profile, account or conversation".into());
    }
    let profile = Profile::with_access(&dest.profile, dest.signed_out.is_some())?;
    let dir = resolve_confined_path(root, &format!("engineering/{}", request.run))?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(|_| "Cannot prepare private browser action directory")?;
    if let Interaction::Reconcile { run, prompt } = request.step {
        if !is_digest(&run) || !is_digest(&prompt) {
            return Err("Invalid interrupted submission.".into());
        }
        let previous = resolve_confined_path(root, &format!("engineering/{run}"))?;
        // A disposable VM can lose the entire run directory. Its absence
        // cannot prove a failed send. Only inspect the page in this path.
        match fs::read_to_string(previous.join("submitted")) {
            Ok(recorded) if recorded == prompt => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Ok(uncertain()),
        }
        let observed = inspect(&profile, dest, true);
        if observed.matched
            && (!(conversation_url(&observed.url)
                || dest.signed_out.is_some() && observed.url.is_empty())
                || observed.last_user.as_ref() != Some(&prompt))
        {
            return Ok(uncertain());
        }
        return Ok(observed);
    }
    if let Interaction::InspectDownload {
        run,
        response,
        name,
        max_bytes,
    } = request.step
    {
        if !is_digest(&run) || !is_digest(&response) || !plain_name(&name) {
            return Err("Invalid interrupted download.".into());
        }
        let previous = resolve_confined_path(root, &format!("engineering/{run}"))?;
        if fs::read_to_string(activation(&previous, "download", &name))
            .ok()
            .as_ref()
            != Some(&response)
        {
            return Err(
                "No matching download activation. Inspect the original guest window.".into(),
            );
        }
        return collect(&previous, &profile, name, max_bytes);
    }
    if matches!(request.step, Interaction::Open) {
        if dest
            .signed_out
            .as_ref()
            .is_some_and(|s| s.previous.is_some())
        {
            return Err("Inspect the existing temporary conversation instead.".into());
        }
        write_new(&dir.join("opened"), dest.url.as_bytes())?;
        profile.launch(if dest.url.is_empty() { SITE } else { &dest.url })?;
        return Ok(PageState {
            activated: true,
            ..PageState::default()
        });
    }
    if let Interaction::Collect { name, max_bytes } = request.step {
        return collect(&dir, &profile, name, max_bytes);
    }
    let host = "chatgpt.com";
    #[cfg(test)]
    let host = if tests::is_fixture() {
        tests::LOCAL_HOST
    } else {
        host
    };
    operate(&profile, &dir, dest, request.step, host)
}

/// A long exchange can push the editor below the fold. Scrolling is
/// observation-only. Never reuse the controls from before the scroll.
fn inspect(profile: &Profile, dest: &Conversation, after_submit: bool) -> PageState {
    let Some(tree) = access::Tree::conversation(&profile.data) else {
        return uncertain();
    };
    let view = page::View::read(&tree, dest, after_submit);
    if !tree.fresh() {
        return uncertain();
    }
    if view.page.status == Some(BrowserStatus::Generating) {
        return view.page;
    }
    let Some(editor) = view.editor.filter(|i| !tree.items[*i].shown()) else {
        return view.page;
    };
    if !view.page.matched || !tree.reveal_editor(editor) {
        return uncertain();
    }
    thread::sleep(Duration::from_millis(180));
    let Some(fresh) = access::Tree::conversation(&profile.data) else {
        return uncertain();
    };
    let next = page::View::read(&fresh, dest, after_submit);
    if !tree.same_window(&fresh) || !fresh.fresh() {
        return uncertain();
    }
    if next.page.matched
        && (next.page.url != view.page.url
            || next.page.temporary_location != view.page.temporary_location
            || next.page.last_user != view.page.last_user
            || !next.editor.is_some_and(|i| {
                fresh.items[i].usable() && fresh.items[i].path == tree.items[editor].path
            }))
    {
        return uncertain();
    }
    next.page
}

fn operate(
    profile: &Profile,
    dir: &Path,
    dest: &Conversation,
    step: Interaction,
    host: &str,
) -> Result<PageState, String> {
    let submitted = dir.join("submitted");
    let after_submit = submitted.is_file();
    if matches!(step, Interaction::Inspect) {
        return Ok(inspect(profile, dest, after_submit));
    }
    let Some(tree) = access::Tree::conversation(&profile.data) else {
        return Ok(uncertain());
    };
    let view = page::View::read(&tree, dest, after_submit);
    if !tree.fresh() {
        return Ok(uncertain());
    }
    if !ready_to_edit(&view.page) {
        return Ok(view.page);
    }
    let mut current = view.page;
    if !after_submit
        && !dest.matches_visible(current.last_user.as_deref(), current.reply.as_deref())
    {
        return Ok(uncertain());
    }
    if after_submit
        && dest.signed_out.is_some()
        && !current
            .last_user
            .as_ref()
            .is_some_and(|hash| fs::read_to_string(&submitted).ok().as_ref() == Some(hash))
    {
        return Ok(uncertain());
    }
    match step {
        Interaction::Attach { file }
            if !after_submit
                && current.attached.len() < 8
                && !current.attached.contains(&file.name)
                && current.editor == Some(sha256_hex(b"")) =>
        {
            let path = attachment(dir, &file)?;
            write_new(
                &activation(dir, "upload", &file.name),
                file.sha256.as_bytes(),
            )?;
            let clicked = if let Some(idx) = view.upload {
                tree.activate(idx)
            } else if let Some(menu) = view.menu {
                if !tree.activate(menu) {
                    return Ok(uncertain());
                }
                thread::sleep(Duration::from_millis(330));
                let Some(expanded) = access::Tree::conversation(&profile.data) else {
                    return Ok(uncertain());
                };
                let expanded_view = page::View::read(&expanded, dest, false);
                ready_to_edit(&expanded_view.page)
                    && expanded_view.page.url == current.url
                    && expanded_view.page.temporary_location == current.temporary_location
                    && expanded_view.page.last_user == current.last_user
                    && expanded_view.page.reply == current.reply
                    && expanded_view
                        .upload
                        .is_some_and(|idx| expanded.activate(idx))
            } else {
                false
            };
            current.activated = clicked && tree.choose(&profile.data, &path, host, false);
        }
        Interaction::Fill { prompt }
            if !after_submit
                && current.editor == Some(sha256_hex(b""))
                && !prompt.trim().is_empty()
                && prompt.len() <= 60000
                && !prompt.contains('\0')
                && !rusted_types::privacy::sensitive(&prompt) =>
        {
            write_new(
                &dir.join("filled"),
                sha256_hex(prompt.as_bytes()).as_bytes(),
            )?;
            current.activated = view.editor.is_some_and(|i| tree.fill(i, &prompt));
            if current.activated {
                current.editor = Some(sha256_hex(prompt.as_bytes()));
            }
        }
        Interaction::Submit { digest, files }
            if !after_submit
                && files.len() <= 8
                && is_digest(&digest)
                && current.editor.as_deref() == Some(&digest)
                && current.can_send
                && current.last_user.as_ref() != Some(&digest)
                && fs::read_to_string(dir.join("filled")).ok().as_deref() == Some(&digest) =>
        {
            let mut names = vec![];
            for file in &files {
                attachment(dir, file)?;
                if fs::read_to_string(activation(dir, "upload", &file.name))
                    .ok()
                    .as_ref()
                    != Some(&file.sha256)
                {
                    return Ok(uncertain());
                }
                names.push(file.name.clone());
            }
            names.sort();
            if names != current.attached
                || !view
                    .editor
                    .and_then(|i| tree.text(i))
                    .is_some_and(|s| sha256_hex(s.as_bytes()) == digest)
            {
                return Ok(uncertain());
            }
            // This marker must precede the one action that can send. Losing
            // the response to this step can never result in another click.
            write_new(&submitted, digest.as_bytes())?;
            current.activated = view.send.is_some_and(|idx| tree.activate(idx));
            current.status = Some(if current.activated {
                BrowserStatus::Generating
            } else {
                BrowserStatus::Uncertain
            });
        }
        Interaction::Download { response, name }
            if current.status == Some(BrowserStatus::Complete)
                && current.reply.as_ref() == Some(&response)
                && is_digest(&response)
                && plain_name(&name) =>
        {
            let matching: Vec<_> = view.links.iter().filter(|(n, _)| n == &name).collect();
            let [(_, link)] = matching.as_slice() else {
                return Ok(uncertain());
            };
            let download = dir.join("downloads");
            private_dir(&download)?;
            let target = download.join(&name);
            if pending_files(dir, profile, None, 0)? || fs::symlink_metadata(&target).is_ok() {
                return Err("Inspect the previous download before starting another.".into());
            }
            write_new(&activation(dir, "download", &name), response.as_bytes())?;
            if tree.activate(*link) {
                current.activated = tree.choose(&profile.data, &target, host, true)
                    || profile.inbox.join(&name).is_file();
                if !current.activated {
                    current.status = Some(BrowserStatus::Incomplete);
                }
            }
        }
        _ => return Ok(uncertain()),
    }
    Ok(current)
}
