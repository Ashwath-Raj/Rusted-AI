//! Static preview with a fresh, disposable profile. Only a bounded allowlist
//! of regular assets can be served. No redirects, directory listings, uploads,
//! service workers, scripts on the server, or listener outside guest loopback.
use super::*;
use rusted_types::{
    privacy::{evidence_text, sensitive},
    project::Preview,
};
use std::{
    net::{TcpListener, TcpStream},
    sync::atomic::{AtomicBool, Ordering},
};

const CSP: &str = "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; worker-src 'none'; frame-src 'none'; object-src 'none'; connect-src 'self'; base-uri 'self'; form-action 'none'; frame-ancestors 'none'; sandbox allow-scripts";
const CAP: usize = 8 * 1024 * 1024;

fn content(root: &Path, request: &str, port: u16) -> Option<(&'static str, Vec<u8>)> {
    let mut lines = request.lines();
    let path = lines
        .next()?
        .strip_prefix("GET /")?
        .strip_suffix(" HTTP/1.1")?;
    if !lines.any(|s| s.eq_ignore_ascii_case(&format!("Host: 127.0.0.1:{port}"))) {
        return None;
    }
    let path = path.split('?').next()?.replace("%20", " ");
    let path = if path.is_empty() { "index.html" } else { &path };
    if path.len() > 300
        || !path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._- /".contains(&b))
        || path
            .split('/')
            .any(|s| s.starts_with('.') || s.trim().is_empty() || s == "node_modules")
    {
        return None;
    }
    let mime = match path.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
        "html" => "text/html; charset=utf-8",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ico" => "image/x-icon",
        "json" => "application/json",
        _ => return None,
    };
    let target = resolve_confined_path(root, path).ok()?;
    let meta = fs::symlink_metadata(&target).ok()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > CAP as u64 {
        return None;
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    fs::File::open(target)
        .ok()?
        .take(CAP as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > CAP || std::str::from_utf8(&bytes).is_ok_and(sensitive) {
        return None;
    }
    Some((mime, bytes))
}

fn serve(mut stream: TcpStream, root: &Path, port: u16, budget: &mut usize) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_millis(200)))?;
    stream.set_write_timeout(Some(Duration::from_secs(1)))?;
    let mut buf = [0; 8192];
    let n = stream.read(&mut buf)?;
    let req = std::str::from_utf8(&buf[..n]).unwrap_or("");
    if let Some((mime, bytes)) = content(root, req, port).filter(|(_, data)| data.len() <= *budget)
    {
        *budget -= bytes.len();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nContent-Security-Policy: {CSP}\r\nAccess-Control-Allow-Origin: null\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
            bytes.len()
        )?;
        stream.write_all(&bytes)
    } else {
        stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
    }
}

pub(in super::super) fn preview(
    source: &Path,
    dir: &Path,
    cancelled: &Path,
    deadline: Instant,
    limit: usize,
) -> Result<Preview, String> {
    let entry = [
        "dist/index.html",
        "build/index.html",
        "out/index.html",
        "index.html",
    ]
    .into_iter()
    .find(|p| resolve_confined_path(source, p).is_ok_and(|p| p.is_file()))
    .ok_or("No built or root index.html found.")?;
    let root = resolve_confined_path(source, entry)?
        .parent()
        .ok_or("Invalid HTML location")?
        .to_owned();
    let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|_| "Cannot bind guest preview")?;
    let port = listener.local_addr().map_err(|_| "No guest port")?.port();
    listener
        .set_nonblocking(true)
        .map_err(|_| "Cannot set guest preview timeout")?;
    let url = format!("http://127.0.0.1:{port}/");
    // Some distro launchers run Brave as a grandchild and exit without
    // stopping it. Own the browser process for this one preview directly.
    let browser = BRAVE_EXECUTABLES
        .into_iter()
        .find(|p| Path::new(p).is_file())
        .ok_or("Guest Brave browser unavailable")?;
    let profile = dir.join("preview-profile");
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&profile)
        .map_err(|_| "A fresh guest preview profile is required.")?;
    let child = desktop(browser)
        .args([
            "--no-first-run",
            "--no-default-browser-check",
            "--force-renderer-accessibility=complete",
            "--disable-background-networking",
            "--window-size=1100,700",
        ])
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg(format!("--app={url}"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| {
            let _ = fs::remove_dir(&profile);
            "Guest Brave browser unavailable"
        })?;
    let done = AtomicBool::new(false);
    let result = thread::scope(|scope| {
        scope.spawn(|| {
            let mut budget = 4 * CAP;
            let mut requests = 0;
            while Instant::now() < deadline
                && !done.load(Ordering::Acquire)
                && !cancelled.exists()
                && budget > 0
                && requests < 256
            {
                if let Ok((stream, _)) = listener.accept() {
                    requests += 1;
                    let _ = serve(stream, &root, port, &mut budget);
                } else {
                    thread::sleep(Duration::from_millis(12));
                }
            }
        });
        let result = (|| {
            let mut previous = None;
            while Instant::now() < deadline && !cancelled.exists() {
                thread::sleep(Duration::from_millis(550));
                let Some(tree) = access::Tree::read(&profile) else {
                    continue;
                };
                let docs = tree.find(|_, n| n.role == "document web");
                let [doc] = docs.as_slice() else {
                    continue;
                };
                if tree.url(*doc).as_deref() != Some(&url) {
                    return Err("Guest preview left the expected page.".into());
                }
                let text = tree
                    .rendered(*doc)
                    .ok_or("Unable to safely extract the visible page.")?;
                if previous.as_ref() != Some(&text) {
                    previous = Some(text);
                    continue;
                }
                let (png, width, height) = tree
                    .capture(*doc, &url)
                    .ok_or("Could not capture the verified guest window.")?;
                if !tree.close_preview(child.id()) {
                    return Err("The guest preview lost focus.".into());
                }
                if cancelled.exists() || Instant::now() >= deadline {
                    break;
                }
                write_new(&dir.join("preview.png"), &png)?;
                return Ok(Preview {
                    port,
                    entry: entry.into(),
                    visible: evidence_text(&text, limit.min(16384)),
                    screenshot: sha256_hex(&png),
                    width,
                    height,
                    ocr: None,
                });
            }
            Err("Preview cancelled or timed out before stable visual evidence.".into())
        })();
        done.store(true, Ordering::Release);
        result
    });
    finish_preview(child, &profile)?;
    result
}

fn finish_preview(mut child: std::process::Child, profile: &Path) -> Result<(), String> {
    // The PID belongs to our direct, unreaped child. Never signal a window
    // owner obtained from X11 or another session using a persistent profile.
    const SHUTDOWN: &str = "Could not verify guest preview shutdown.";
    if child.try_wait().map_err(|_| SHUTDOWN)?.is_none() {
        let _ = Command::new("/usr/bin/kill")
            .env_clear()
            .args(["-s", "TERM"])
            .arg(child.id().to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        for _ in 0..25 {
            thread::sleep(Duration::from_millis(40));
            if child.try_wait().map_err(|_| SHUTDOWN)?.is_some() {
                break;
            }
        }
        if child.try_wait().map_err(|_| SHUTDOWN)?.is_none() {
            let _ = child.kill();
            child.wait().map_err(|_| SHUTDOWN)?;
        }
    }
    // Brave's network service can flush one final cache journal after
    // the browser exits. Only this new, private directory is disposable.
    for _ in 0..8 {
        match fs::remove_dir_all(profile) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::DirectoryNotEmpty => {
                thread::sleep(Duration::from_millis(60));
            }
            Err(_) => break,
        }
    }
    Err("Could not clear the guest preview profile.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a dedicated, disconnected Ubuntu desktop with Brave and AT-SPI"]
    fn dev_009_repeated_previews_release_their_browsers() -> Result<(), Box<dyn std::error::Error>>
    {
        assert_eq!(
            std::env::var("RUSTED_V2_GUEST_FIXTURE")?,
            "isolated-loopback"
        );
        let parent = std::env::temp_dir().join(format!("preview-test-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&parent)?;
        let source = parent.join("source");
        fs::create_dir(&source)?;
        fs::write(source.join("index.html"), "<h1>Delivery verified</h1>")?;
        let marker = parent.join("cancelled");
        for i in 0..5 {
            let run = parent.join(i.to_string());
            fs::create_dir(&run)?;
            let profile = run.join("preview-profile");
            let result = preview(
                &source,
                &run,
                &marker,
                Instant::now() + Duration::from_secs(25),
                2048,
            )?;
            assert!(result.visible.contains("Delivery verified"));
            assert!(run.join("preview.png").is_file());
            assert!(!profile.try_exists()?);
            let arg = format!("--user-data-dir={}", profile.display());
            for entry in fs::read_dir("/proc")? {
                let path = entry?.path();
                if let Ok(exe) = fs::read_link(path.join("exe"))
                    && exe.to_str().is_some_and(|s| BRAVE_EXECUTABLES.contains(&s))
                    && let Ok(args) = fs::read(path.join("cmdline"))
                {
                    assert!(
                        !args.split(|b| *b == 0).any(|a| a == arg.as_bytes()),
                        "orphaned browser after preview {i}"
                    );
                }
            }
        }
        fs::remove_dir_all(parent)?;
        Ok(())
    }

    #[test]
    fn dev_009_preview_cannot_serve_traversal_private_files_or_wrong_hosts() {
        for path in [
            "../index.html",
            ".ssh/key",
            "a/.config/test.js",
            "file.txt",
            "/etc/secrets.json",
            "..%2Findex.html",
        ] {
            assert!(
                content(
                    Path::new("/unavailable"),
                    &format!("GET /{path} HTTP/1.1\r\nHost: 127.0.0.1:3000\r\n\r\n"),
                    3000
                )
                .is_none()
            );
        }
    }
}
