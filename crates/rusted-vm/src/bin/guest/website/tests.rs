use super::*;
use std::net::TcpListener;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[path = "fixture.rs"]
mod fixture;

pub(super) const LOCAL_HOST: &str = "127.0.0.1:38641";
pub(super) const LOCAL: &str = "http://127.0.0.1:38641/";
pub(super) fn is_fixture() -> bool {
    std::env::var("RUSTED_V2_GUEST_FIXTURE").as_deref() == Ok("isolated-loopback")
}
pub(super) fn fixture_url(url: &str) -> Option<String> {
    if !is_fixture() {
        return None;
    }
    if url == rusted_types::personal::MESSENGER {
        return Some(format!("{LOCAL}contact"));
    }
    if url == JOB {
        return Some(format!("{LOCAL}job"));
    }
    Some(format!(
        "{LOCAL}{}",
        url.strip_prefix(SITE).unwrap_or("unrecognized")
    ))
}
pub(super) const JOB: &str =
    "https://jobs.lever.co/test/01234567-abcd-1234-bcab-123456789012/apply";
pub(super) fn canonical_url(url: String) -> String {
    if !is_fixture() {
        return url;
    }
    if url == format!("{LOCAL}contact") {
        return rusted_types::personal::MESSENGER.into();
    }
    if url == format!("{LOCAL}job") {
        return JOB.into();
    }
    url.strip_prefix(LOCAL)
        .map(|path| format!("{SITE}{path}"))
        .unwrap_or_default()
}

/// Bridge one real SSH envelope to the loopback-only website test binary.
#[test]
#[ignore = "requires the network-isolated QEMU integration fixture"]
fn fixture_envelope() {
    assert!(is_fixture());
    crate::main();
}

fn local_page(scenario: Arc<AtomicUsize>) -> std::io::Result<String> {
    let server = TcpListener::bind(("127.0.0.1", 0))?;
    let url = format!("http://{}/", server.local_addr()?);
    thread::spawn(move || {
        for mut stream in server.incoming().flatten() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut b = [0; 8192];
            let Ok(n) = stream.read(&mut b) else { continue };
            let request = String::from_utf8_lossy(&b[..n]);
            if request.starts_with("GET /fixture.zip ") {
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Disposition: attachment; filename=\"fixture.zip\"\r\nContent-Length: 22\r\nConnection: close\r\n\r\nPK\x05\x06{}",
                    "\0".repeat(18)
                );
                continue;
            }
            let body = r#"<!doctype html><html lang="en"><title>Local website fixture</title><body>
<nav><button>Atlas</button></nav>
<main><article><h5>You said:</h5><p>Previous message</p></article>
<article><h6>ChatGPT said:</h6><p>Generated a ZIP.</p><a href="/fixture.zip" download="fixture.zip">fixture.zip</a>
<button aria-label="Copy response">Copy</button></article>
<form action="/sent" method="get"><input type="file" aria-label="Upload from computer">
<textarea name="message" aria-label="Message ChatGPT"></textarea>
<button aria-label="Send prompt" type="submit">Submit</button></form></main></body></html>"#;
            let body = match scenario.load(Ordering::Acquire) {
                1 => body.replace("<nav>", r#"<button>Log in</button><nav>"#),
                2 => body.replace("<nav>", "<p>Verify you are human</p><nav>"),
                3 => body.replace("<nav>", "<p>Too many requests</p><nav>"),
                4 => body.replace("<nav>", "<p>No internet</p><nav>"),
                5 => body.replace("Generated a ZIP.", "I can't help with that request."),
                6 => body.replace("Generated a ZIP.", "Error generating response."),
                7 => body.replace("Message ChatGPT", "Unrecognized editor"),
                8 => body.replace("Send prompt", "Confirm order"),
                9 => body
                    .replace("<nav><button>Atlas</button></nav>", "")
                    .replace("Previous message", "<button>Atlas</button>"),
                10 => body.replace("<main>", "<main style=\"padding-top:180vh\">"),
                11 => body.replace("<textarea", "<textarea hidden"),
                12 => body.replace("</form>", r#"<div style="margin-top:180vh"><textarea aria-label="Message ChatGPT"></textarea></div></form>"#),
                13 => body.replace("</form>", r#"<p style="margin-top:180vh">Verify you are human</p></form>"#),
                14 => body.replace("Atlas", "Log in").replace("Message ChatGPT", "Ask ChatGPT"),
                15 => body.replace("Atlas", "Log in").replace("<main>", "<main><p>Log in to continue</p>"),
                16 => body.replace("Atlas", "Sign in").replace("<main>", "<main><div role='dialog'>Consent</div>"),
                17 => body.replace("Atlas", "Log in").replace("<main>", "<main><button>Open profile menu, Atlas</button>"),
                18 => body.replace("Atlas", "Log in").replace("Message ChatGPT", "Unknown"),
                19 => body.replace("Atlas", "Log in").replace("You said:", "Unknown:"),
                20 => body.replace("<button>Atlas</button>", "<button hidden>Log in</button>"),
                _ => body.to_owned(),
            };
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    Ok(url)
}

/// This ignored test may run only inside a disposable, network-isolated
/// graphical guest with the normal sandbox and a dedicated fixture user.
#[test]
#[ignore = "requires disposable Ubuntu guest, X11, Brave and AT-SPI"]
fn visible_fixture() -> Result<(), Box<dyn std::error::Error>> {
    let scenario = Arc::new(AtomicUsize::new(0));
    let url = local_page(scenario.clone())?;
    assert!(
        desktop("/usr/bin/gdbus")
            .args([
                "call",
                "--session",
                "--dest",
                "org.a11y.Bus",
                "--object-path",
                "/org/a11y/bus",
                "--method",
                "org.freedesktop.DBus.Properties.Set",
                "org.a11y.Status",
                "IsEnabled",
                "<true>"
            ])
            .status()?
            .success()
    );
    let profile = Profile::new(&format!("test-{}", std::process::id()))?;
    profile.launch(&url)?;
    thread::sleep(Duration::from_secs(5));
    let dir = profile.data.join("fixture-run");
    private_dir(&dir)?;
    private_dir(&dir.join("uploads"))?;
    let host = &url[7..url.len() - 1];
    let dest = Conversation {
        signed_out: None,
        account: "Atlas".into(),
        profile: "fixture".into(),
        url: url.clone(),
    };
    let exec = |step| operate(&profile, &dir, &dest, step, host);
    let wrong = Conversation {
        account: "Previous message".into(),
        ..dest.clone()
    };
    assert!(!operate(&profile, &dir, &wrong, Interaction::Inspect, host)?.matched);
    let first = exec(Interaction::Inspect)?;
    assert!(first.matched && first.can_send);
    assert_eq!(first.status, Some(BrowserStatus::Complete));
    assert_eq!(first.downloads, ["fixture.zip"]);
    assert_eq!(first.last_user, Some(sha256_hex(b"Previous message")));
    let mut temporary = Conversation {
        account: String::new(),
        profile: format!("guest-{}", "1".repeat(32)),
        url: url.clone(),
        signed_out: Some(Default::default()),
    };
    assert!(!operate(&profile, &dir, &temporary, Interaction::Inspect, host)?.matched);
    for (mode, status) in [
        (14, BrowserStatus::Complete),
        (15, BrowserStatus::SignIn),
        (16, BrowserStatus::Challenge),
        (17, BrowserStatus::Ambiguous),
        (18, BrowserStatus::Ambiguous),
        (19, BrowserStatus::Ambiguous),
        (20, BrowserStatus::Ambiguous),
    ] {
        scenario.store(mode, Ordering::Release);
        assert!(
            access::Tree::read(&profile.data).is_some_and(|t| t.fresh()) && access::press("ctrl+r")
        );
        thread::sleep(Duration::from_millis(950));
        let observed = operate(&profile, &dir, &temporary, Interaction::Inspect, host)?;
        assert_eq!(observed.status, Some(status), "signed-out scenario {mode}");
        if mode == 14 {
            assert_eq!(
                exec(Interaction::Inspect)?.status,
                Some(BrowserStatus::SignIn)
            );
            let fill = || Interaction::Fill {
                prompt: "Unexpected".into(),
            };
            assert!(!operate(&profile, &dir, &temporary, fill(), host)?.activated);
            temporary.signed_out = Some(rusted_types::project::SignedOutChat {
                previous: Some(Box::new(rusted_types::project::VisibleExchange {
                    location: None,
                    prompt: observed.last_user.ok_or("missing prompt")?,
                    response: sha256_hex(b"different reply"),
                })),
            });
            assert!(!operate(&profile, &dir, &temporary, fill(), host)?.activated);
            assert!(!dir.join("filled").exists());
        } else {
            assert!(!observed.matched && observed.downloads.is_empty());
        }
    }
    // Change the actual visible controls and look for a new AT-SPI tree on
    // every step. The prior download link stays in the HTML as a decoy.
    use BrowserStatus::{Ambiguous, Challenge, Complete, Incomplete, Offline, Refused, SignIn};
    for (mode, status) in [
        (1, SignIn),
        (2, Challenge),
        (3, Challenge),
        (4, Offline),
        (5, Refused),
        (6, Incomplete),
        (7, Ambiguous),
        (8, Complete),
        (9, Ambiguous),
        (10, Complete),
        (11, Ambiguous),
        (12, Ambiguous),
        (13, Challenge),
        (0, Complete),
    ] {
        scenario.store(mode, Ordering::Release);
        let active = access::Tree::read(&profile.data).ok_or("Lost the test window")?;
        assert!(active.fresh() && access::press("ctrl+r"));
        thread::sleep(Duration::from_millis(900));
        let observed = exec(Interaction::Inspect)?;
        assert_eq!(observed.status, Some(status), "scenario {mode}");
        if status != Complete {
            assert!(observed.downloads.is_empty());
            assert!(
                !exec(Interaction::Download {
                    response: first.reply.clone().ok_or("Missing fixture reply")?,
                    name: "fixture.zip".into(),
                })?
                .activated
            );
        }
        if mode == 8 {
            assert!(!observed.can_send);
        }
        if mode == 10 {
            assert_eq!(observed.last_user, first.last_user);
            assert_eq!(observed.reply, first.reply);
            assert_eq!(observed.downloads, first.downloads);
            assert!(observed.matched && observed.can_send && !observed.activated);
        }
        if mode == 0 {
            assert!(observed.can_send && observed.matched);
        }
    }
    let file = ProjectFile {
        name: "fixture.txt".into(),
        size: 4,
        sha256: sha256_hex(b"test"),
        received_at: 1,
    };
    write_new(&dir.join("uploads/fixture.txt"), b"test")?;
    assert!(exec(Interaction::Attach { file: file.clone() })?.activated);
    let prompt = "First line.\n\nSecond line.\nThird line of the dossier. ".repeat(25);
    let digest = sha256_hex(prompt.as_bytes());
    assert!(exec(Interaction::Fill { prompt })?.activated);
    let state = exec(Interaction::Inspect)?;
    assert_eq!(state.attached, ["fixture.txt"]);
    assert_eq!(state.editor, Some(digest.clone()));
    let response = state.reply.ok_or("Response disappeared")?;
    let download = Interaction::Download {
        response,
        name: "fixture.zip".into(),
    };
    assert!(exec(download.clone())?.activated);
    thread::sleep(Duration::from_secs(2));
    let file_state = collect(&dir, &profile, "fixture.zip".into(), 1024)?;
    let saved = file_state.file.ok_or("Download did not complete")?;
    let mut expected = b"PK\x05\x06".to_vec();
    expected.resize(22, 0);
    assert_eq!(saved.sha256, sha256_hex(&expected));
    assert_eq!(saved.size, 22);
    assert!(exec(download).is_err());
    assert!(
        !exec(Interaction::Submit {
            digest: digest.clone(),
            files: vec![]
        })?
        .activated
    );
    let send = Interaction::Submit {
        digest,
        files: vec![file],
    };
    assert!(exec(send.clone())?.activated);
    thread::sleep(Duration::from_millis(700));
    assert!(!exec(send).is_ok_and(|r| r.activated));
    Ok(())
}

#[test]
fn web_004_010_temporary_chat_paths_are_observation_only() {
    let url = "https://chatgpt.com/uc/01234567-89ab-cdef-0123-456789abcdef";
    assert_eq!(
        page::temporary_location(url),
        Some(sha256_hex(url.as_bytes()))
    );
    assert!(!conversation_url(url));
    for malformed in [
        format!("{url}?q=1"),
        format!("{url}#a"),
        format!("{url}/"),
        url.replace("/uc/", "/c/"),
        url.replace("chatgpt.com", "chatgpt.com.invalid"),
        url.replace("https:", "http:"),
        url.replace("0123-", "01230"),
        url.replace("abcdef", "xxxxxx"),
        url.replace("abcdef", "a%20bc"),
    ] {
        assert!(page::temporary_location(&malformed).is_none());
    }
}

#[test]
fn web_009_011_known_barriers_and_links_fail_closed() {
    assert!(page::refusal("I'm sorry, I can’t help with that request."));
    assert_eq!(page::link_name("Download build.zip"), Some("build.zip"));
    for bad in [
        "run.exe",
        "../build.zip",
        "build.zip.crdownload",
        "file over\nftp.zip",
    ] {
        assert!(page::link_name(bad).is_none());
    }
    assert!(!page::allowed_link(
        "https://chatgpt.com.other.invalid/download",
        "build.zip"
    ));
    assert!(page::allowed_link(
        "sandbox:/mnt/data/build.zip",
        "build.zip"
    ));
}

#[test]
fn art_002_sys_005_only_a_complete_unambiguous_guest_download_is_accepted() -> Result<(), String> {
    use std::os::unix::fs::symlink;
    let dir = std::env::temp_dir().join(format!("rusted-inbox-{}", std::process::id()));
    let profile = Profile {
        data: dir.clone(),
        inbox: dir.join("incoming"),
    };
    let downloads = dir.join("downloads");
    let file = "base.zip";
    let inbox = profile.inbox.join(file);
    let destination = downloads.join(file);
    let partial = profile.inbox.join("Unconfirmed 1.crdownload");
    let other = profile.inbox.join("other.zip");
    let collect = || collect(&dir, &profile, file.into(), 128);
    let remove = |p: &Path| fs::remove_file(p).map_err(|e| e.to_string());
    fs::create_dir(&dir).map_err(|e| e.to_string())?;
    private_dir(&profile.inbox)?;
    private_dir(&downloads)?;
    write_new(&activation(&dir, "download", file), b"activation")?;
    write_new(&inbox, b"test")?;
    write_new(&partial, b"half")?;
    assert_eq!(collect()?.status, Some(BrowserStatus::Incomplete));
    assert!(!destination.exists());
    assert!(pending_files(&dir, &profile, Some(file), 3).is_err());
    remove(&partial)?;
    write_new(&other, b"unrelated")?;
    assert!(collect().is_err());
    remove(&other)?;
    symlink(&inbox, &other).map_err(|e| e.to_string())?;
    assert!(collect().is_err());
    remove(&other)?;
    write_new(&destination, b"occupied")?;
    assert!(collect().is_err());
    assert_eq!(
        fs::read(&destination).map_err(|e| e.to_string())?,
        b"occupied"
    );
    remove(&destination)?;
    assert!(pending_files(&dir, &profile, None, 0).is_err());
    let saved = collect()?.file.ok_or("download not collected")?;
    assert_eq!(saved.sha256, sha256_hex(b"test"));
    assert!(!inbox.exists());
    assert_eq!(
        collect()?.file.ok_or("no original file")?.sha256,
        saved.sha256
    );
    for i in 0..128 {
        fs::write(downloads.join(format!("{i}")), b"x").map_err(|e| e.to_string())?;
    }
    assert!(collect().is_err());
    fs::remove_dir_all(dir).map_err(|e| e.to_string())?;
    Ok(())
}
