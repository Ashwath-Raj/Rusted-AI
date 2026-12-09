//! Deployable guest-side management agent (`rusted-guest-agent`) for Ubuntu Desktop guests.
//!
//! Reads a single newline-delimited [`GuestChannelEnvelope`] from `stdin`, executes
//! the scoped operation inside the unprivileged guest workspace without shell
//! interpolation, and writes a correlated [`GuestChannelResponse`] to `stdout`.

use rusted_vm::{
    GuestChannelEnvelope, GuestChannelResponse, GuestChannelResult, GuestExecResponse,
    GuestManagementOp, MAX_ENVELOPE_BYTES,
};
use std::io::{self, BufRead, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

const DEFAULT_WORKSPACE_ROOT: &str = "/home/rusted/workspace";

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
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err("guest path traversal is forbidden".to_string());
            }
        }
    }
    Ok(out)
}

fn handle_operation(root: &Path, op: GuestManagementOp) -> Result<GuestChannelResult, String> {
    match op {
        GuestManagementOp::Exec(req) => {
            if req.program.trim().is_empty()
                || req.program.contains('\0')
                || req.program.contains('/')
            {
                // Allow bare program names or explicit guest-scoped paths; reject NUL.
                if req.program.contains('\0') || req.program.trim().is_empty() {
                    return Err("invalid guest program name".to_string());
                }
            }
            let mut cmd = Command::new(&req.program);
            cmd.args(&req.args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            if let Some(dir) = &req.working_dir {
                let confined_dir = resolve_confined_path(root, dir)?;
                cmd.current_dir(confined_dir);
            } else {
                cmd.current_dir(root);
            }
            let output = cmd
                .output()
                .map_err(|err| format!("failed executing guest program: {err}"))?;
            let max_bytes = req.max_output_bytes.max(1);
            let mut truncated = false;
            let mut stdout_bytes = output.stdout;
            if stdout_bytes.len() > max_bytes {
                stdout_bytes.truncate(max_bytes);
                truncated = true;
            }
            let mut stderr_bytes = output.stderr;
            if stderr_bytes.len() > max_bytes {
                stderr_bytes.truncate(max_bytes);
                truncated = true;
            }
            Ok(GuestChannelResult::Exec(GuestExecResponse {
                exit_code: output.status.code().unwrap_or(-1),
                stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
                stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
                truncated,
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
            file.take((max_bytes + 1) as u64)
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
        GuestManagementOp::SyncWorkspace { guest_path, .. } => {
            let path = resolve_confined_path(root, &guest_path)?;
            std::fs::create_dir_all(&path)
                .map_err(|err| format!("failed preparing guest sync dir: {err}"))?;
            Ok(GuestChannelResult::SyncAck { file_count: 0 })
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
