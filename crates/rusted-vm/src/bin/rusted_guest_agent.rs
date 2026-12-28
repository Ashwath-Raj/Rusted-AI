//! Deployable guest-side management agent (`rusted-guest-agent`) for Ubuntu Desktop guests.
//!
//! Reads a single newline-delimited [`GuestChannelEnvelope`] from `stdin`, executes
//! the scoped operation inside the unprivileged guest workspace without shell
//! interpolation, and writes a correlated [`GuestChannelResponse`] to `stdout`.

use rusted_vm::{
    GuestChannelEnvelope, GuestChannelResponse, GuestChannelResult, GuestExecResponse,
    GuestManagementOp, GuiAction, MAX_ENVELOPE_BYTES, MAX_SYNC_FILES, MAX_SYNC_TOTAL_BYTES,
    WorkspaceTransferFile, sha256_hex,
};
use std::io::{self, BufRead, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[path = "guest/project.rs"]
mod project;
#[path = "guest/website.rs"]
mod website;

fn require_unprivileged_user() -> Result<(), String> {
    let groups = Command::new("/usr/bin/id")
        .arg("-Gn")
        .env_clear()
        .output()
        .map_err(|_| "Cannot check guest account")?;
    let privileged = String::from_utf8_lossy(&groups.stdout)
        .split_whitespace()
        .any(|name| {
            matches!(
                name,
                "root" | "sudo" | "admin" | "lxd" | "disk" | "docker" | "libvirt" | "incus-admin"
            )
        });
    if !groups.status.success()
        || privileged
        || groups.stdout.is_empty()
        || std::fs::metadata("/proc/self")
            .ok()
            .is_none_or(|m| std::os::unix::fs::MetadataExt::uid(&m) == 0)
        || Command::new("/usr/bin/sudo")
            .args(["-n", "-l"])
            .stdin(Stdio::null())
            .output()
            .is_ok_and(|o| o.status.success())
    {
        return Err("Use a dedicated guest account without administrator privileges.".into());
    }
    Ok(())
}

const DEFAULT_WORKSPACE_ROOT: &str = "/home/rusted/workspace";
const MAX_EXEC_DURATION: Duration = Duration::from_secs(60);
const DISALLOWED_PROGRAMS: &[&str] = &[
    "sh", "bash", "zsh", "dash", "fish", "ksh", "csh", "tcsh", "pwsh", "cmd", "eval", "exec", "su",
    "sudo", "doas", "pkexec", "chroot", "nsenter", "env", "python", "python3", "node", "perl",
    "ruby",
];

fn workspace_root() -> PathBuf {
    std::env::var_os("RUSTED_GUEST_WORKSPACE_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_WORKSPACE_ROOT))
}

fn resolve_confined_path(root: &Path, raw_path: &str) -> Result<PathBuf, String> {
    if raw_path.trim().is_empty() || raw_path.contains('\0') {
        return Err("guest path must be non-empty and free of NUL bytes".to_string());
    }
    let candidate = Path::new(raw_path);
    let rel = if candidate.is_absolute() {
        candidate
            .strip_prefix(root)
            .map_err(|_| "guest path escapes confined workspace root".to_string())?
    } else {
        candidate
    };
    let mut out = root.to_path_buf();
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => {
                out.push(part);
                if let Ok(meta) = std::fs::symlink_metadata(&out)
                    && meta.file_type().is_symlink()
                {
                    return Err("symlink traversal is forbidden inside guest workspace".to_string());
                }
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err("guest path traversal is forbidden".to_string());
            }
        }
    }
    Ok(out)
}

fn validate_exec_program(program: &str) -> Result<(), String> {
    let trimmed = program.trim();
    if trimmed.is_empty()
        || trimmed != program
        || trimmed.contains('\0')
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.chars().any(char::is_whitespace)
    {
        return Err("invalid guest program name".to_string());
    }
    if DISALLOWED_PROGRAMS.contains(&trimmed) {
        return Err(format!("disallowed guest program: {trimmed}"));
    }
    Ok(())
}

fn apply_guest_display_env(cmd: &mut Command) {
    if std::env::var_os("DISPLAY").is_none() {
        cmd.env("DISPLAY", ":0");
    }
    if std::env::var_os("XAUTHORITY").is_none() {
        let default_xauth = Path::new("/home/rusted/.Xauthority");
        if default_xauth.exists() {
            cmd.env("XAUTHORITY", default_xauth);
        }
    }
}

fn mouse_button_num(button: rusted_vm::MouseButton) -> &'static str {
    match button {
        rusted_vm::MouseButton::Left => "1",
        rusted_vm::MouseButton::Middle => "2",
        rusted_vm::MouseButton::Right => "3",
    }
}

fn is_allowed_key_token(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "ctrl"
            | "control_l"
            | "alt"
            | "alt_l"
            | "shift"
            | "shift_l"
            | "super"
            | "super_l"
            | "return"
            | "enter"
            | "tab"
            | "escape"
            | "esc"
            | "backspace"
            | "delete"
            | "space"
            | "up"
            | "down"
            | "left"
            | "right"
            | "home"
            | "end"
            | "page_up"
            | "page_down"
            | "prior"
            | "next"
            | "f1"
            | "f2"
            | "f3"
            | "f4"
            | "f5"
            | "f6"
            | "f7"
            | "f8"
            | "f9"
            | "f10"
            | "f11"
            | "f12"
            | "plus"
            | "minus"
            | "equal"
            | "slash"
            | "period"
            | "comma"
            | "iso_left_tab"
    ) || (token.len() == 1 && token.bytes().all(|b| b.is_ascii_alphanumeric()))
}

fn validate_key_combination(combo: &str) -> Result<String, String> {
    let trimmed = combo.trim();
    if trimmed.is_empty() || trimmed.len() > 64 || trimmed.chars().any(char::is_whitespace) {
        return Err("invalid key combination token".to_string());
    }
    let parts: Vec<&str> = trimmed.split('+').collect();
    if parts.is_empty() || parts.len() > 4 {
        return Err("key combination must contain 1..=4 key parts".to_string());
    }
    for part in parts {
        if !is_allowed_key_token(part) {
            return Err(format!("disallowed X11 key token '{part}'"));
        }
    }
    Ok(trimmed.to_string())
}

fn handle_gui_input(args: &[String]) -> Result<GuestChannelResult, String> {
    let raw = args
        .first()
        .ok_or_else(|| "rusted-gui-input requires serialized GuiAction".to_string())?;
    let action: GuiAction =
        serde_json::from_str(raw).map_err(|err| format!("invalid GuiAction payload: {err}"))?;
    let xdotool_args: Vec<String> = match action {
        GuiAction::Move { x, y } => {
            vec!["mousemove".into(), x.to_string(), y.to_string()]
        }
        GuiAction::Click { x, y, button } => {
            let btn = mouse_button_num(button);
            vec![
                "mousemove".into(),
                x.to_string(),
                y.to_string(),
                "click".into(),
                btn.into(),
            ]
        }
        GuiAction::DoubleClick { x, y, button } => {
            let btn = mouse_button_num(button);
            vec![
                "mousemove".into(),
                x.to_string(),
                y.to_string(),
                "click".into(),
                "--repeat".into(),
                "2".into(),
                "--delay".into(),
                "60".into(),
                btn.into(),
            ]
        }
        GuiAction::Drag {
            button,
            from_x,
            from_y,
            to_x,
            to_y,
        } => {
            let btn = mouse_button_num(button);
            vec![
                "mousemove".into(),
                from_x.to_string(),
                from_y.to_string(),
                "mousedown".into(),
                btn.into(),
                "mousemove".into(),
                "--sync".into(),
                to_x.to_string(),
                to_y.to_string(),
                "mouseup".into(),
                btn.into(),
            ]
        }
        GuiAction::TypeText { text } => vec!["type".into(), "--delay".into(), "12".into(), text],
        GuiAction::KeyPress { key } => {
            let validated = validate_key_combination(&key)?;
            vec!["key".into(), "--clearmodifiers".into(), validated]
        }
        GuiAction::Hotkey { keys } => {
            if keys.is_empty() || keys.len() > 4 {
                return Err("hotkey sequence must contain 1..=4 keys".to_string());
            }
            for key in &keys {
                if !is_allowed_key_token(key) {
                    return Err(format!("disallowed hotkey token '{key}'"));
                }
            }
            vec!["key".into(), "--clearmodifiers".into(), keys.join("+")]
        }
        GuiAction::Scroll { dx: _, dy } => {
            let btn = if dy >= 0 { "5" } else { "4" };
            let count = dy.unsigned_abs().clamp(1, 20);
            vec![
                "click".into(),
                "--repeat".into(),
                count.to_string(),
                btn.into(),
            ]
        }
    };
    let mut cmd = Command::new("xdotool");
    cmd.args(&xdotool_args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    apply_guest_display_env(&mut cmd);
    let output = cmd
        .output()
        .map_err(|err| format!("failed invoking xdotool: {err}"))?;
    let mut stderr = output.stderr;
    let truncated = stderr.len() > 4096;
    if truncated {
        stderr.truncate(4096);
    }
    Ok(GuestChannelResult::Exec(GuestExecResponse {
        exit_code: output.status.code().unwrap_or(-1),
        stdout: String::new(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
        truncated,
    }))
}

fn read_bounded_stream<R: Read>(
    mut reader: R,
    max_bytes: usize,
) -> Result<(Vec<u8>, bool), String> {
    let mut buf = Vec::new();
    reader
        .by_ref()
        .take((max_bytes.saturating_add(1)) as u64)
        .read_to_end(&mut buf)
        .map_err(|err| format!("failed reading guest child output: {err}"))?;
    let truncated = buf.len() > max_bytes;
    if truncated {
        buf.truncate(max_bytes);
    }
    Ok((buf, truncated))
}

fn collect_guest_files(
    sync_root: &Path,
    current: &Path,
    out: &mut Vec<WorkspaceTransferFile>,
    total_bytes: &mut usize,
) -> Result<(), String> {
    let entries = std::fs::read_dir(current)
        .map_err(|err| format!("failed reading guest sync directory: {err}"))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("failed reading guest sync entry: {err}"))?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path)
            .map_err(|err| format!("failed stating guest sync entry: {err}"))?;
        if meta.file_type().is_symlink() {
            return Err("symlinks are forbidden in guest workspace sync".to_string());
        }
        if meta.file_type().is_dir() {
            collect_guest_files(sync_root, &path, out, total_bytes)?;
            continue;
        }
        if !meta.file_type().is_file() {
            return Err("non-regular files are forbidden in guest workspace sync".to_string());
        }
        if out.len() >= MAX_SYNC_FILES {
            return Err(format!(
                "guest workspace sync exceeds {MAX_SYNC_FILES} files"
            ));
        }
        let rel = path
            .strip_prefix(sync_root)
            .map_err(|_| "guest sync path escaped sync root".to_string())?;
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        let contents =
            std::fs::read(&path).map_err(|err| format!("failed reading guest sync file: {err}"))?;
        *total_bytes = total_bytes
            .checked_add(contents.len())
            .filter(|&sum| sum <= MAX_SYNC_TOTAL_BYTES)
            .ok_or_else(|| format!("guest workspace sync exceeds {MAX_SYNC_TOTAL_BYTES} bytes"))?;
        let digest = sha256_hex(&contents);
        out.push(WorkspaceTransferFile {
            relative_path: rel_str,
            contents,
            sha256_hex: digest,
        });
    }
    Ok(())
}

fn handle_operation(root: &Path, op: GuestManagementOp) -> Result<GuestChannelResult, String> {
    match op {
        GuestManagementOp::ProjectAccount => {
            require_unprivileged_user()?;
            Ok(GuestChannelResult::ProjectAccount)
        }
        GuestManagementOp::Website(request) => {
            website::run(root, request).map(GuestChannelResult::Website)
        }
        GuestManagementOp::ProjectProcess(request) => {
            project::run(root, request).map(GuestChannelResult::ProjectProcess)
        }
        GuestManagementOp::Exec(req) => {
            if req.program == "rusted-gui-input" {
                return handle_gui_input(&req.args);
            }
            validate_exec_program(&req.program)?;
            let mut cmd = Command::new(&req.program);
            cmd.args(&req.args).stdin(Stdio::null());
            // `setsid -f` detaches a background GUI session (e.g. Firefox or terminal);
            // piping stdio would cause `read_to_end` to block for the entire child lifetime.
            let detached_setsid = req.program == "setsid" && req.args.iter().any(|arg| arg == "-f");
            if detached_setsid {
                cmd.stdout(Stdio::null()).stderr(Stdio::null());
                apply_guest_display_env(&mut cmd);
            } else {
                cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
            }
            if let Some(dir) = &req.working_dir {
                let confined_dir = resolve_confined_path(root, dir)?;
                cmd.current_dir(confined_dir);
            } else {
                cmd.current_dir(root);
            }
            let mut child = cmd
                .spawn()
                .map_err(|err| format!("failed spawning guest program: {err}"))?;
            let max_bytes = req.max_output_bytes.max(1);
            let deadline = Instant::now() + MAX_EXEC_DURATION;
            let status = loop {
                if let Some(exit_status) = child
                    .try_wait()
                    .map_err(|err| format!("failed polling guest program: {err}"))?
                {
                    break exit_status;
                }
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("guest program exceeded execution timeout".to_string());
                }
                std::thread::sleep(Duration::from_millis(10));
            };
            let (stdout_bytes, out_trunc) = match child.stdout.take() {
                Some(stdout) => read_bounded_stream(stdout, max_bytes)?,
                None => (Vec::new(), false),
            };
            let (stderr_bytes, err_trunc) = match child.stderr.take() {
                Some(stderr) => read_bounded_stream(stderr, max_bytes)?,
                None => (Vec::new(), false),
            };
            Ok(GuestChannelResult::Exec(GuestExecResponse {
                exit_code: status.code().unwrap_or(-1),
                stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
                stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
                truncated: out_trunc || err_trunc,
            }))
        }
        GuestManagementOp::ReadFile {
            guest_path,
            max_bytes,
        } => {
            let path = resolve_confined_path(root, &guest_path)?;
            let meta = std::fs::symlink_metadata(&path)
                .map_err(|err| format!("failed stating guest file: {err}"))?;
            if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                return Err("guest ReadFile only permits regular non-symlink files".to_string());
            }
            let file =
                std::fs::File::open(&path).map_err(|err| format!("failed opening file: {err}"))?;
            let mut buf = Vec::new();
            file.take(max_bytes.saturating_add(1) as u64)
                .read_to_end(&mut buf)
                .map_err(|err| format!("failed reading file: {err}"))?;
            if buf.len() > max_bytes {
                return Err(format!("guest file exceeds {max_bytes} byte limit"));
            }
            Ok(GuestChannelResult::FileBytes { bytes: buf })
        }
        GuestManagementOp::WriteFile {
            guest_path,
            contents,
            create_parents,
        } => {
            let path = resolve_confined_path(root, &guest_path)?;
            if create_parents && let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|err| format!("failed creating parent dirs: {err}"))?;
            }
            if let Ok(meta) = std::fs::symlink_metadata(&path)
                && (meta.file_type().is_symlink() || !meta.file_type().is_file())
            {
                return Err("refusing to overwrite symlink or non-regular file".to_string());
            }
            std::fs::write(&path, &contents)
                .map_err(|err| format!("failed writing guest file: {err}"))?;
            Ok(GuestChannelResult::WriteAck {
                bytes_written: contents.len(),
            })
        }
        GuestManagementOp::ListDir {
            guest_path,
            max_entries,
        } => {
            let path = resolve_confined_path(root, &guest_path)?;
            let mut entries = Vec::new();
            let dir = std::fs::read_dir(&path)
                .map_err(|err| format!("failed reading guest dir: {err}"))?;
            for item in dir.take(max_entries) {
                let entry = item.map_err(|err| format!("failed reading dir entry: {err}"))?;
                entries.push(entry.file_name().to_string_lossy().into_owned());
            }
            Ok(GuestChannelResult::DirEntries { entries })
        }
        GuestManagementOp::NetworkRequest { .. } => {
            // Baseline guest agent denies outbound network requests unless explicitly provisioned.
            Err("guest outbound network requests are disabled in baseline guest agent".to_string())
        }
        GuestManagementOp::SyncWorkspace {
            direction,
            guest_path,
            files,
        } => {
            let sync_root = resolve_confined_path(root, &guest_path)?;
            match direction.as_str() {
                "to_guest" => {
                    if files.len() > MAX_SYNC_FILES {
                        return Err(format!("workspace sync exceeds {MAX_SYNC_FILES} files"));
                    }
                    std::fs::create_dir_all(&sync_root)
                        .map_err(|err| format!("failed preparing guest sync dir: {err}"))?;
                    let mut total_bytes: usize = 0;
                    for file in &files {
                        total_bytes = total_bytes
                            .checked_add(file.contents.len())
                            .filter(|&sum| sum <= MAX_SYNC_TOTAL_BYTES)
                            .ok_or_else(|| {
                                format!("workspace sync exceeds {MAX_SYNC_TOTAL_BYTES} bytes")
                            })?;
                        if sha256_hex(&file.contents) != file.sha256_hex {
                            return Err(format!(
                                "SHA-256 mismatch for incoming workspace file {}",
                                file.relative_path
                            ));
                        }
                        let target = resolve_confined_path(&sync_root, &file.relative_path)?;
                        if let Some(parent) = target.parent() {
                            std::fs::create_dir_all(parent)
                                .map_err(|err| format!("failed creating parent dir: {err}"))?;
                        }
                        if let Ok(meta) = std::fs::symlink_metadata(&target)
                            && (meta.file_type().is_symlink() || !meta.file_type().is_file())
                        {
                            return Err(
                                "refusing to overwrite symlink or non-regular file".to_string()
                            );
                        }
                        std::fs::write(&target, &file.contents)
                            .map_err(|err| format!("failed writing guest sync file: {err}"))?;
                    }
                    Ok(GuestChannelResult::SyncAck {
                        file_count: files.len(),
                        files: Vec::new(),
                    })
                }
                "from_guest" => {
                    if !sync_root.exists() {
                        return Ok(GuestChannelResult::SyncAck {
                            file_count: 0,
                            files: Vec::new(),
                        });
                    }
                    let mut out = Vec::new();
                    let mut total_bytes: usize = 0;
                    collect_guest_files(&sync_root, &sync_root, &mut out, &mut total_bytes)?;
                    out.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
                    Ok(GuestChannelResult::SyncAck {
                        file_count: out.len(),
                        files: out,
                    })
                }
                other => Err(format!("unsupported workspace sync direction: {other}")),
            }
        }
        GuestManagementOp::ClipboardRead { max_bytes } => {
            let limit = max_bytes.clamp(1, 128 * 1024);
            let mut cmd = Command::new("xclip");
            cmd.args(["-o", "-selection", "clipboard"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            apply_guest_display_env(&mut cmd);
            let output = cmd
                .output()
                .map_err(|err| format!("failed invoking xclip -o: {err}"))?;
            let text = if output.status.success() {
                let mut bytes = output.stdout;
                if bytes.len() > limit {
                    bytes.truncate(limit);
                }
                String::from_utf8_lossy(&bytes).into_owned()
            } else {
                String::new()
            };
            Ok(GuestChannelResult::Clipboard { text })
        }
        GuestManagementOp::ClipboardWrite { text } => {
            if text.len() > 64 * 1024 {
                return Err("clipboard payload exceeds 64 KiB limit".to_string());
            }
            let mut cmd = Command::new("xclip");
            cmd.args(["-i", "-selection", "clipboard"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            apply_guest_display_env(&mut cmd);
            let mut child = cmd
                .spawn()
                .map_err(|err| format!("failed spawning xclip -i: {err}"))?;
            if let Some(mut stdin) = child.stdin.take() {
                stdin
                    .write_all(text.as_bytes())
                    .map_err(|err| format!("failed writing clipboard stdin: {err}"))?;
            }
            let status = child
                .wait()
                .map_err(|err| format!("failed waiting on xclip -i: {err}"))?;
            if !status.success() {
                return Err(format!("xclip -i exited with status {status}"));
            }
            Ok(GuestChannelResult::Clipboard {
                text: String::new(),
            })
        }
    }
}

fn main() {
    let stdin = io::stdin();
    let mut line = String::new();
    let read_res = stdin
        .lock()
        .take(MAX_ENVELOPE_BYTES as u64)
        .read_line(&mut line);

    let response = match read_res {
        Ok(0) => GuestChannelResponse {
            protocol_version: 1,
            correlation_id: 0,
            ok: false,
            result: None,
            error: Some("empty request envelope".to_string()),
        },
        Ok(_) => match serde_json::from_str::<GuestChannelEnvelope>(&line) {
            Ok(env) if env.protocol_version == 1 => {
                let root = workspace_root();
                match handle_operation(&root, env.operation) {
                    Ok(res) => GuestChannelResponse {
                        protocol_version: 1,
                        correlation_id: env.correlation_id,
                        ok: true,
                        result: Some(res),
                        error: None,
                    },
                    Err(err) => GuestChannelResponse {
                        protocol_version: 1,
                        correlation_id: env.correlation_id,
                        ok: false,
                        result: None,
                        error: Some(err),
                    },
                }
            }
            Ok(env) => GuestChannelResponse {
                protocol_version: 1,
                correlation_id: env.correlation_id,
                ok: false,
                result: None,
                error: Some(format!(
                    "unsupported protocol_version {}",
                    env.protocol_version
                )),
            },
            Err(err) => GuestChannelResponse {
                protocol_version: 1,
                correlation_id: 0,
                ok: false,
                result: None,
                error: Some(format!("invalid envelope JSON: {err}")),
            },
        },
        Err(err) => GuestChannelResponse {
            protocol_version: 1,
            correlation_id: 0,
            ok: false,
            result: None,
            error: Some(format!("failed reading stdin: {err}")),
        },
    };

    if let Ok(encoded) = serde_json::to_string(&response) {
        let mut stdout = io::stdout().lock();
        let _ = writeln!(stdout, "{encoded}");
        let _ = stdout.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusted_vm::GuestExecRequest;

    #[test]
    fn single_file_roundtrip_preserves_bytes_and_rejects_prefix_reads() -> Result<(), String> {
        let root = std::env::temp_dir().join(format!("rusted-file-{}", std::process::id()));
        std::fs::create_dir(&root).map_err(|e| e.to_string())?;
        let path = "nested/proof.txt";
        let contents = b"proof\0\n".to_vec();
        let write = |create_parents| {
            handle_operation(
                &root,
                GuestManagementOp::WriteFile {
                    guest_path: path.into(),
                    contents: contents.clone(),
                    create_parents,
                },
            )
        };
        assert!(write(false).is_err());
        assert_eq!(
            write(true)?,
            GuestChannelResult::WriteAck {
                bytes_written: contents.len()
            }
        );
        assert!(root.join(path).is_file());
        let read = |max_bytes| {
            handle_operation(
                &root,
                GuestManagementOp::ReadFile {
                    guest_path: path.into(),
                    max_bytes,
                },
            )
        };
        assert!(read(contents.len() - 1).is_err());
        assert_eq!(
            read(contents.len())?,
            GuestChannelResult::FileBytes {
                bytes: contents.clone()
            }
        );
        std::fs::remove_dir_all(root).map_err(|e| e.to_string())
    }

    #[test]
    fn detached_setsid_exec_does_not_block_on_inherited_stdio() -> Result<(), String> {
        let root = std::env::temp_dir();
        let started = Instant::now();
        let res = handle_operation(
            &root,
            GuestManagementOp::Exec(GuestExecRequest {
                program: "setsid".to_string(),
                args: vec!["-f".to_string(), "sleep".to_string(), "5".to_string()],
                working_dir: None,
                max_output_bytes: 1024,
            }),
        )?;
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "detached setsid -f blocked on stdio: {:?}",
            started.elapsed()
        );
        match res {
            GuestChannelResult::Exec(exec) => assert_eq!(exec.exit_code, 0),
            other => return Err(format!("unexpected result: {other:?}")),
        }
        Ok(())
    }

    #[test]
    fn key_allowlist_accepts_navigation_combos_and_rejects_injection() {
        assert!(validate_key_combination("ctrl+l").is_ok());
        assert!(validate_key_combination("Return").is_ok());
        assert!(validate_key_combination("alt+Left").is_ok());
        assert!(validate_key_combination("ctrl+l;rm").is_err());
        assert!(validate_key_combination("$(whoami)").is_err());
    }
}
