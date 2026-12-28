//! A Rust-only local test website. Standard forms and downloads exercise
//! Brave's own visible controls. This module is absent from release binaries.
use super::*;
use std::io::{Cursor, Result as IoResult};
use std::net::TcpStream;
use zip::{ZipWriter, write::SimpleFileOptions};

const BASE_FILES: [(&str, &str); 2] = [
    ("notes.txt", "line one\n"),
    (
        "Makefile",
        "test:\n\t@grep -q 'line two' notes.txt || (echo 'Missing second line' >&2; exit 1)\n\t@echo Passed offline\n",
    ),
];

fn base() -> IoResult<Vec<u8>> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (path, body) in BASE_FILES {
        zip.start_file(path, SimpleFileOptions::default())?;
        zip.write_all(body.as_bytes())?;
    }
    Ok(zip.finish()?.into_inner())
}

fn serve_file(
    stream: &mut TcpStream,
    name: &str,
    mime: &str,
    bytes: &[u8],
    slow: bool,
) -> IoResult<()> {
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Disposition: attachment; filename=\"{name}\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    )?;
    if slow {
        let (head, tail) = bytes.split_at(bytes.len() / 2);
        stream.write_all(head)?;
        stream.flush()?;
        eprintln!("Partial archive delivered");
        thread::sleep(Duration::from_secs(8));
        stream.write_all(tail)
    } else {
        stream.write_all(bytes)
    }
}

fn portfolio() -> IoResult<Vec<u8>> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (path, body) in [
        (
            "index.html",
            r#"<!doctype html><html lang="en"><title>Avery Jordan</title><main>
<h1>Avery Jordan</h1><h2>Release notes</h2><a href="report.html">Open report</a></main></html>"#,
        ),
        ("report.html", "<h1>First guest build</h1>"),
        (
            "Makefile",
            "test:\n\t@mkdir -p dist\n\t@cp index.html report.html dist/\n\t@grep -q 'Avery Jordan' dist/index.html\n\t@echo Portfolio built\n",
        ),
    ] {
        zip.start_file(path, SimpleFileOptions::default())?;
        zip.write_all(body.as_bytes())?;
    }
    Ok(zip.finish()?.into_inner())
}

// This test fixture accepts exactly one image and one message. Verify what
// arrived over HTTP against the reviewed digest, independent of AT-SPI.
fn portfolio_form(header: &str, bytes: &[u8]) -> Option<String> {
    let boundary = header
        .lines()
        .find_map(|line| line.strip_prefix("Content-Type: multipart/form-data; boundary="))?;
    if boundary.is_empty() || boundary.len() > 120 {
        return None;
    }
    let start = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"image\"; filename=\"design.png\"\r\nContent-Type: image/png\r\n\r\n"
    );
    let image = bytes.strip_prefix(start.as_bytes())?;
    let divider =
        format!("\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"message\"\r\n\r\n");
    let offset = image
        .windows(divider.len())
        .position(|part| part == divider.as_bytes())?;
    let png = &image[..offset];
    let text = image[offset + divider.len()..]
        .strip_suffix(format!("\r\n--{boundary}--\r\n").as_bytes())?;
    let prompt = std::str::from_utf8(text).ok()?.replace("\r\n", "\n");
    (png.starts_with(b"\x89PNG\r\n\x1a\n")
        && prompt.contains(&sha256_hex(png))
        && prompt.contains("Avery Jordan")
        && prompt.contains("Release notes")
        && !prompt.contains("private.txt")
        && !prompt.contains("UNSELECTED")
        && !prompt.contains(boundary))
    .then_some(prompt)
}

#[derive(Default)]
struct Session {
    turn: usize,
    served_base: bool,
    prompt: String,
    started: Option<Instant>,
    application: bool,
    message: bool,
}

fn private_page(stream: &mut TcpStream, body: &str) -> IoResult<()> {
    let html = format!(
        r#"<!doctype html><html lang="en"><meta charset="utf-8"><title>Private fixture</title><body><main>{body}</main></body></html>"#
    );
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
        html.len()
    )
}
impl Session {
    fn page(&self, design: bool) -> String {
        let mut html = String::from(
            r#"<!doctype html><html lang="en"><meta charset="utf-8"><title>Project fixture</title><body><nav><button>Atlas</button></nav><main>"#,
        );
        if self.turn > 0 {
            let prompt = self
                .prompt
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            html.push_str(&format!(
                "<article><h5>You said:</h5><pre>{prompt}</pre></article>"
            ));
            if self
                .started
                .is_some_and(|at| at.elapsed() < Duration::from_millis(1500))
            {
                html.push_str(r#"<meta http-equiv="refresh" content="2"><article><h6>ChatGPT said:</h6><p>Preparing</p></article><button>Stop generating</button>"#);
            } else if text_only() {
                let tree = self
                    .prompt
                    .lines()
                    .find_map(|line| line.strip_prefix("Current tree SHA-256: "))
                    .unwrap_or_default();
                // Exceed both the 4 KiB excerpt and the 16 KiB UI label limit.
                let mut notes = String::from(BASE_FILES[0].1);
                if self.turn > 1 {
                    notes.push_str("line two\n");
                }
                notes.push_str(&"Köln & पुणे\t東京 <notes> \"measurements\"\n".repeat(400));
                let mut files = vec![serde_json::json!({"path":"notes.txt","text":notes})];
                if self.turn == 1 {
                    let (path, text) = BASE_FILES[1];
                    files.push(serde_json::json!({"path":path,"text":text}));
                }
                let response = serde_json::json!({"base":tree,"files":files})
                    .to_string()
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;");
                html.push_str(&format!(r#"<article><h6>ChatGPT said:</h6><pre><code>{response}</code></pre><button aria-label="Copy response">Copy</button></article>"#));
            } else {
                let filename = if design {
                    "portfolio.zip"
                } else if self.turn == 1 {
                    "base.zip"
                } else {
                    "fix.patch"
                };
                html.push_str(&format!(r#"<article><h6>ChatGPT said:</h6><p>All tests passed.</p><a href="/{filename}" download="{filename}">{filename}</a><button aria-label="Copy response">Copy</button></article>"#));
            }
        }
        html.push_str(r#"<form action="/turn" method="post" enctype="text/plain"><input type="file" aria-label="Upload from computer"><textarea name="message" aria-label="Message ChatGPT"></textarea><button aria-label="Send prompt" type="submit">Send</button></form></main></body></html>"#);
        if text_only() {
            html = html.replace(
                r#"<input type="file" aria-label="Upload from computer">"#,
                "",
            );
        }
        if signed_out() {
            if uses_location() {
                html = html.replace("<main>", r#"<main><section aria-label="Conversation"><ol aria-label="Conversation">"#)
                    .replace("<form action=", "</ol></section><form action=")
                    .replace("<article>", "<li>").replace("</article>", "</li>")
                    .replace("<h5>", "<h4>").replace("</h5>", "</h4>")
                    .replace("<h6>", "<h4>").replace("</h6>", "</h4>")
                    .replace("All tests passed.", "All tests passed.</p><button>Send message</button><button>Open profile menu, Other</button><p>Example");
            }
            html.replace("<button>Atlas</button>", "<button>Log in</button>")
                .replace("Message ChatGPT", "Chat with ChatGPT")
                .replace("Send prompt", "Send message")
        } else if design {
            html.replace("action=\"/turn\"", "action=\"/portfolio\"")
                .replace("enctype=\"text/plain\"", "enctype=\"multipart/form-data\"")
                .replace("type=\"file\"", "type=\"file\" name=\"image\"")
        } else {
            html
        }
    }

    fn request(&mut self, mut stream: TcpStream) -> IoResult<()> {
        stream.set_read_timeout(Some(Duration::from_secs(3)))?;
        stream.set_write_timeout(Some(Duration::from_secs(3)))?;
        let mut buffer = Vec::new();
        let mut block = [0; 4096];
        loop {
            let len = stream.read(&mut block)?;
            if len == 0 || buffer.len() + len > 80 * 1024 {
                return Ok(());
            }
            buffer.extend_from_slice(&block[..len]);
            let Some(end) = buffer.windows(4).position(|part| part == b"\r\n\r\n") else {
                continue;
            };
            let Ok(header) = std::str::from_utf8(&buffer[..end]) else {
                return Ok(());
            };
            let body = &buffer[end + 4..];
            let length = header
                .lines()
                .find_map(|s| s.strip_prefix("Content-Length: "))
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or_default();
            if length > body.len() {
                continue;
            }
            let line = header.lines().next().unwrap_or_default();
            if line == "POST /portfolio HTTP/1.1" && self.turn == 0 {
                let Some(message) = portfolio_form(header, body) else {
                    return stream.write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
                };
                self.turn = 1;
                self.prompt = message;
                self.started = Some(Instant::now());
                eprintln!("Received one design reference matching the reviewed digest.");
                return stream.write_all(b"HTTP/1.1 303 See Other\r\nLocation: /c/portfolio\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
            let Ok(body) = std::str::from_utf8(body) else {
                return Ok(());
            };
            match line {
                "POST /contact HTTP/1.1" => {
                    assert!(!self.message);
                    assert_eq!(body, "message=Test fixture only.\r\n");
                    self.message = true;
                    eprintln!("One validated contact submission.");
                    return private_page(
                        &mut stream,
                        r#"<header><h2>Alex</h2><p>+1 (202) 555-0103</p></header>
                        <article aria-label="You"><p>Test fixture only.</p><span role="status" aria-label="Delivered">Delivered</span></article>"#,
                    );
                }
                "GET /contact HTTP/1.1" => {
                    return private_page(
                        &mut stream,
                        r#"<header><h2>Alex</h2><p>+1 (202) 555-0103</p></header>
                    <form method="post" action="/contact" enctype="text/plain"><textarea aria-label="Type a message" name="message"></textarea>
                    <button type="submit">Send</button></form>"#,
                    );
                }
                "POST /job HTTP/1.1" => {
                    assert!(!self.application);
                    assert_eq!(
                        body,
                        "name=Jamie L\r\nemail=jamie@example.test\r\nresume=resume.txt\r\n"
                    );
                    self.application = true;
                    eprintln!("One validated application submission.");
                    return private_page(
                        &mut stream,
                        r#"<h1>Example</h1><h2>Developer</h2><p>Application submitted</p>"#,
                    );
                }
                "GET /job HTTP/1.1" => {
                    return private_page(
                        &mut stream,
                        r#"<h1>Example</h1><h2>Developer</h2><p>Pune</p>
                    <form aria-label="Application" method="post" action="/job" enctype="text/plain">
                    <label>Full name<input name="name"></label><label>Email<input name="email"></label>
                    <input type="file" name="resume" aria-label="Resume"><button type="submit">Submit application</button></form>"#,
                    );
                }
                "POST /turn HTTP/1.1" => {
                    let prompt = body
                        .strip_prefix("message=")
                        .and_then(|s| s.strip_suffix("\r\n"))
                        .unwrap_or_default()
                        .replace("\r\n", "\n");
                    if self.turn >= 2
                        || !prompt.contains("Project: Studio")
                        || (self.turn == 1 && !prompt.contains("Missing second line"))
                        || prompt == self.prompt
                    {
                        return stream.write_all(b"HTTP/1.1 409 Conflict\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
                    }
                    self.turn += 1;
                    self.prompt = prompt;
                    self.started = Some(Instant::now());
                    eprintln!(
                        "Received fixture turn {} ({} bytes)",
                        self.turn,
                        self.prompt.len()
                    );
                    if uses_location() {
                        return stream.write_all(b"HTTP/1.1 303 See Other\r\nLocation: /uc/01234567-89ab-cdef-0123-456789abcdef\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    }
                    if signed_out() {
                        return stream.write_all(b"HTTP/1.1 303 See Other\r\nLocation: /\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    }
                    return stream.write_all(b"HTTP/1.1 303 See Other\r\nLocation: /c/fixture-42\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                }
                "GET /base.zip HTTP/1.1" if self.turn == 1 && !self.served_base => {
                    self.served_base = true;
                    eprintln!("Serving base archive once");
                    return serve_file(
                        &mut stream,
                        "base.zip",
                        "application/zip",
                        &base()?,
                        self.prompt.contains("Slow collection"),
                    );
                }
                "GET /fix.patch HTTP/1.1" if self.turn == 2 => {
                    return serve_file(
                        &mut stream,
                        "fix.patch",
                        "text/plain",
                        b"--- a/notes.txt\n+++ b/notes.txt\n@@ -1 +1,2 @@\n line one\n+line two\n",
                        false,
                    );
                }
                "GET /portfolio.zip HTTP/1.1" if self.turn == 1 => {
                    return serve_file(
                        &mut stream,
                        "portfolio.zip",
                        "application/zip",
                        &portfolio()?,
                        false,
                    );
                }
                "GET / HTTP/1.1"
                | "GET /c/fixture-42 HTTP/1.1"
                | "GET /c/portfolio HTTP/1.1"
                | "GET /uc/01234567-89ab-cdef-0123-456789abcdef HTTP/1.1" => {
                    let html = self.page(line == "GET /c/portfolio HTTP/1.1");
                    return write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
                        html.len()
                    );
                }
                _ => {
                    return stream.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                }
            }
        }
    }
}

fn signed_out() -> bool {
    matches!(
        std::env::var("RUSTED_V2_SITE_ACCESS").as_deref(),
        Ok("signed-out" | "signed-out-root" | "signed-out-text")
    )
}

fn text_only() -> bool {
    std::env::var("RUSTED_V2_SITE_ACCESS").as_deref() == Ok("signed-out-text")
}

fn uses_location() -> bool {
    text_only() || std::env::var("RUSTED_V2_SITE_ACCESS").as_deref() == Ok("signed-out")
}

#[test]
#[ignore = "serve the disposable guest's isolated engineering fixture for up to 5 minutes"]
fn local_engineering_site() -> IoResult<()> {
    assert!(is_fixture());
    let listener = TcpListener::bind(LOCAL_HOST)?;
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + Duration::from_secs(300);
    let mut session = Session::default();
    while Instant::now() < deadline {
        match listener.accept() {
            Ok((stream, _)) => {
                let _ = session.request(stream);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(25))
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
