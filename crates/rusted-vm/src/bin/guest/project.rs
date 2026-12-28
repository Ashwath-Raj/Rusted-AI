//! Guest-only project runner. The browser profile, SSH setup and normal guest
//! home are outside the process namespace. Refuse to run without isolation.

use super::resolve_confined_path;
use rusted_types::{
    privacy::evidence_text,
    project::{CommandReceipt, GuestProcess, ProcessAction, ProcessState, Recipe},
};
use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const RUN_LIMIT: u64 = 512 * 1024 * 1024;

#[path = "ocr.rs"]
mod ocr;
#[path = "packages.rs"]
mod packages;
#[cfg(test)]
#[path = "registry_trial.rs"]
mod registry_trial;

fn write_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut out = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .map_err(|_| "Project record exists or cannot be created")?;
    out.write_all(bytes)
        .and_then(|_| out.sync_all())
        .map_err(|_| "Unable to persist project record".into())
}

fn drain(mut reader: impl Read, max: usize) -> std::io::Result<(Vec<u8>, bool)> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    let mut truncated = false;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        let take = n.min(max.saturating_sub(out.len()));
        out.extend_from_slice(&buf[..take]);
        truncated |= take < n;
    }
    Ok((out, truncated))
}

fn within_quota(path: &Path) -> std::io::Result<bool> {
    let mut queue = vec![path.to_owned()];
    let mut bytes = 0u64;
    let mut count = 0usize;
    while let Some(dir) = queue.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let meta = match fs::symlink_metadata(entry.path()) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                other => other?,
            };
            count += 1;
            bytes = bytes.saturating_add(meta.len());
            if bytes > RUN_LIMIT || count > 60_000 {
                return Ok(false);
            }
            if meta.is_dir() {
                queue.push(entry.path());
            }
        }
    }
    Ok(true)
}

fn sandbox(seconds: u64) -> Command {
    let mut cmd = Command::new("/usr/bin/prlimit");
    cmd.env_clear()
        .args([
            "--core=0",
            "--nofile=1024",
            "--fsize=134217728",
            "--nproc=512",
            "--as=3221225472",
        ])
        .arg(format!("--cpu={seconds}"))
        .arg("--");
    if Path::new("/etc/apparmor.d/rusted-project-bwrap").is_file() {
        cmd.args(["/usr/bin/aa-exec", "-p", "rusted-project-bwrap", "--"]);
    }
    cmd.args([
        "/usr/bin/bwrap",
        "--unshare-all",
        "--new-session",
        "--die-with-parent",
        "--clearenv",
        "--ro-bind",
        "/usr",
        "/usr",
        "--symlink",
        "usr/bin",
        "/bin",
        "--symlink",
        "usr/lib",
        "/lib",
        "--symlink",
        "usr/lib64",
        "/lib64",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--size",
        "134217728",
        "--tmpfs",
        "/tmp",
        "--dir",
        "/etc",
        "--ro-bind-try",
        "/etc/ld.so.cache",
        "/etc/ld.so.cache",
    ]);
    cmd
}

fn command(source: &Path, home: &Path, recipe: Recipe, seconds: u64) -> Command {
    let mut cmd = sandbox(seconds);
    cmd.args([
        // Ubuntu's /usr/bin/cc points outside /usr. Recreate only the
        // compiler links, without exposing the guest's alternatives tree.
        "--dir",
        "/etc/alternatives",
        "--symlink",
        "/usr/bin/gcc",
        "/etc/alternatives/cc",
        "--symlink",
        "/usr/bin/g++",
        "/etc/alternatives/c++",
        "--dir",
        "/home",
        "--bind",
    ])
    .arg(source)
    .arg("/work")
    .arg("--bind")
    .arg(home)
    .arg("/home/build")
    .args([
        "--chdir",
        "/work",
        "--setenv",
        "HOME",
        "/home/build",
        "--setenv",
        "PATH",
        "/usr/bin:/bin",
        "--setenv",
        "LANG",
        "C.UTF-8",
        "--setenv",
        "CI",
        "true",
        "--setenv",
        "CARGO_BUILD_JOBS",
        "2",
        "--setenv",
        "GIT_TERMINAL_PROMPT",
        "0",
        "--setenv",
        "GIT_CONFIG_NOSYSTEM",
        "1",
        "--setenv",
        "npm_config_update_notifier",
        "false",
    ]);
    if recipe == Recipe::GitApplyCheck {
        cmd.arg("--ro-bind")
            .arg(home.join("candidate.patch"))
            .arg("/candidate.patch");
    }
    if recipe.network() {
        cmd.args([
            "--share-net",
            "--ro-bind",
            "/etc/resolv.conf",
            "/etc/resolv.conf",
            "--ro-bind",
            "/etc/ssl/certs",
            "/etc/ssl/certs",
            "--setenv",
            "npm_config_registry",
            "https://registry.npmjs.org/",
        ]);
    } else {
        cmd.args([
            "--setenv",
            "CARGO_NET_OFFLINE",
            "true",
            "--setenv",
            "npm_config_offline",
            "true",
            "--setenv",
            "GOPROXY",
            "off",
        ]);
    }
    #[cfg(test)]
    registry_trial::use_loopback_mirror(&mut cmd, recipe);
    cmd.arg("--")
        .args(recipe.argv())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

pub(super) fn run(root: &Path, request: GuestProcess) -> Result<ProcessState, String> {
    super::require_unprivileged_user()?;
    if request.index >= 8
        || request.run.len() != 64
        || !request
            .run
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        return Err("Invalid project command identity".into());
    }
    let dir = format!("engineering/{}", request.run);
    let container = resolve_confined_path(root, &dir)?;
    let slot = |name: &str| resolve_confined_path(&container, &format!("{}-{name}", request.index));
    let started = slot("started")?;
    let cancelled = slot("cancel")?;
    let finished = slot("receipt")?;
    if finished.exists() {
        if matches!(request.action, ProcessAction::Start { .. }) {
            return Err("Already executed this command".into());
        }
        let mut json = Vec::new();
        fs::File::open(&finished)
            .map_err(|_| "Unreadable command record")?
            .take(512 * 1024)
            .read_to_end(&mut json)
            .map_err(|_| "Invalid command record")?;
        return serde_json::from_slice(&json).map_err(|_| "Invalid command receipt".into());
    }
    let (recipe, seconds, limit, prior) = match request.action {
        ProcessAction::Inspect => {
            return Ok(if started.exists() {
                ProcessState::Uncertain
            } else {
                ProcessState::Absent
            });
        }
        ProcessAction::Cancel => {
            if !container.is_dir() {
                return Ok(ProcessState::Absent);
            }
            if !cancelled.exists() {
                write_new(&cancelled, b"cancel")?;
            }
            return Ok(ProcessState::CancelRequested);
        }
        ProcessAction::Start {
            recipe,
            seconds,
            output_bytes,
            cache,
        } if (1..=300).contains(&seconds)
            && (256..=65536).contains(&output_bytes)
            && (!recipe.install() || request.index == 0)
            && recipe.cached() == cache.is_some()
            && cache
                .as_ref()
                .is_none_or(|c| c.valid() && c.run != request.run) =>
        {
            (recipe, seconds, output_bytes, cache)
        }
        _ => return Err("Invalid command budget".into()),
    };
    let source = resolve_confined_path(&container, "source")?;
    let home = resolve_confined_path(&container, "build-home")?;
    if !source.is_dir() || cancelled.exists() || !within_quota(&container).unwrap_or(false) {
        return Err("Missing workspace, cancelled command or exceeded project quota".into());
    }
    if recipe.install() && home.exists() {
        return Err("Dependency steps require a fresh build home".into());
    }
    if !home.exists() && !recipe.cached() {
        fs::create_dir(&home).map_err(|_| "Cannot create isolated build home")?;
    }
    write_new(&started, recipe.argv().join(" ").as_bytes())?;
    let start = Instant::now();
    let window = packages::Window {
        deadline: start + Duration::from_secs(seconds),
        cancelled: &cancelled,
    };
    let mut cache = None;
    if let Some(expected) = prior {
        match packages::restore(root, &home, &expected, recipe, &window) {
            Ok(verified) => cache = Some(verified),
            Err(issue) => {
                let state = ProcessState::Finished {
                    receipt: CommandReceipt {
                        recipe,
                        cache: None,
                        lock: None,
                        preview: None,
                        directory: format!("{dir}/source"),
                        environment: "Ubuntu guest / offline preflight".into(),
                        exit_code: None,
                        duration_ms: start.elapsed().as_millis() as u64,
                        truncated: false,
                        timed_out: Instant::now() >= window.deadline,
                        stdout: String::new(),
                        stderr: issue.into(),
                    },
                };
                write_new(
                    &finished,
                    &serde_json::to_vec(&state).map_err(|_| "Cannot encode cache receipt")?,
                )?;
                return Ok(state);
            }
        }
    }
    if recipe == Recipe::Preview {
        let deadline = start + Duration::from_secs(seconds);
        let result = super::website::preview(&source, &container, &cancelled, deadline, limit);
        let (preview, stdout, stderr, exit_code) = match result {
            Ok(mut preview) => {
                preview.ocr = ocr::transcribe(&container, &preview, &cancelled, deadline, limit);
                let stdout = format!(
                    "Opened {} at http://127.0.0.1:{}/ · {} × {}. Captured the browser and stopped the preview.",
                    preview.entry, preview.port, preview.width, preview.height
                );
                (Some(Box::new(preview)), stdout, String::new(), Some(0))
            }
            Err(issue) => (None, String::new(), evidence_text(&issue, limit), Some(1)),
        };
        let state = ProcessState::Finished {
            receipt: CommandReceipt {
                recipe,
                lock: None,
                cache: None,
                preview,
                stdout,
                stderr,
                exit_code,
                directory: format!("{dir}/source"),
                environment: "Ubuntu guest / isolated Brave profile".into(),
                duration_ms: start.elapsed().as_millis() as u64,
                truncated: false,
                timed_out: start.elapsed() >= Duration::from_secs(seconds),
            },
        };
        write_new(
            &finished,
            &serde_json::to_vec(&state).map_err(|_| "Cannot encode preview receipt")?,
        )?;
        return Ok(state);
    }
    if cancelled.exists() || Instant::now() >= window.deadline {
        return Err("Cancelled or expired before command launch".into());
    }
    let mut child = command(&source, &home, recipe, seconds)
        .spawn()
        .map_err(|_| "Install guest prlimit and bubblewrap before running checks")?;
    let stdout = child.stdout.take().ok_or("Missing process stdout")?;
    let stderr = child.stderr.take().ok_or("Missing process stderr")?;
    let out = thread::spawn(move || drain(stdout, limit));
    let err = thread::spawn(move || drain(stderr, limit));
    let mut timed_out = false;
    let mut issue = None;
    let mut sampled = Instant::now();
    let mut code = loop {
        if let Ok(Some(status)) = child.try_wait() {
            break status.code();
        }
        if cancelled.exists() {
            issue = Some("Cancelled by the operator.");
        }
        if start.elapsed() >= Duration::from_secs(seconds) {
            timed_out = true;
            issue = Some("Command deadline exceeded.");
        }
        if sampled.elapsed() >= Duration::from_millis(500) {
            sampled = Instant::now();
            if !within_quota(&container).unwrap_or(false) {
                issue = Some("Guest project disk budget exceeded.");
            }
        }
        if issue.is_some() {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        thread::sleep(Duration::from_millis(25));
    };
    let (out, truncated_out) = out
        .join()
        .map_err(|_| "Output reader failed")?
        .map_err(|_| "Missing stdout")?;
    let (err, truncated_err) = err
        .join()
        .map_err(|_| "Output reader failed")?
        .map_err(|_| "Missing stderr")?;
    if code == Some(0) && recipe.network() && !cancelled.exists() {
        cache = packages::capture(&container, &home, &request.run, recipe, &window);
    }
    if code == Some(0) && !within_quota(&container).unwrap_or(false) {
        code = None;
        issue = Some("Guest project disk budget exceeded.");
    }
    if Instant::now() >= window.deadline {
        timed_out = true;
        issue = Some("Command deadline exceeded.");
    }
    let diagnostic = issue
        .map(str::to_owned)
        .unwrap_or_else(|| String::from_utf8_lossy(&err).into_owned());
    let stderr = evidence_text(&diagnostic, limit);
    let stdout = evidence_text(
        &String::from_utf8_lossy(&out),
        limit.saturating_sub(stderr.len()),
    );
    let state = ProcessState::Finished {
        receipt: CommandReceipt {
            recipe,
            lock: None,
            cache,
            preview: None,
            directory: format!("{dir}/source"),
            environment: "Ubuntu guest / bubblewrap v1".into(),
            exit_code: code,
            duration_ms: start.elapsed().as_millis() as u64,
            truncated: truncated_out || truncated_err || out.len() + diagnostic.len() > limit,
            stdout,
            stderr,
            timed_out,
        },
    };
    let serialized = serde_json::to_vec(&state).map_err(|_| "Unable to encode receipt")?;
    write_new(&finished, &serialized)?;
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dev_012_offline_argv_and_bounded_streams() -> Result<(), Box<dyn std::error::Error>> {
        let cmd = command(
            Path::new("/source"),
            Path::new("/build"),
            Recipe::CargoTest,
            40,
        );
        let args: Vec<_> = cmd.get_args().filter_map(|s| s.to_str()).collect();
        assert!(!args.contains(&"--share-net"));
        assert!(args.ends_with(Recipe::CargoTest.argv()));
        assert!(args.contains(&"--die-with-parent"));
        assert!(
            args.windows(3)
                .any(|s| s == ["--symlink", "/usr/bin/gcc", "/etc/alternatives/cc"])
        );
        assert_eq!(drain(&b"0123456789"[..], 5)?, (b"01234".to_vec(), true));
        let invalid = GuestProcess {
            run: "../personal".into(),
            index: 0,
            action: ProcessAction::Inspect,
        };
        assert!(run(Path::new("/unavailable"), invalid).is_err());
        Ok(())
    }
}
