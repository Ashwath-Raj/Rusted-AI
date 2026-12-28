//! Offline cold-install integration test. Only the test executable contains
//! the loopback mirror, the alternate registry configuration and this hook.
use super::*;
use rusted_types::project::PackageCache;
use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    io,
    net::{TcpListener, TcpStream},
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const ITOA: &str = "3bd1574e617a9a6c1f8f8181bd7e841e1f20e4277607ef28945765188d6284d4";
const NUMBER: &str = "7b75c1057198cf97696909a9bee176c9c5e9bcb5b03bf3ecef2f484defadd51e";

thread_local! {
    static MIRROR: RefCell<Option<(String, PathBuf)>> = const { RefCell::new(None) };
}

struct Reset;
impl Drop for Reset {
    fn drop(&mut self) {
        MIRROR.set(None);
    }
}

pub(super) fn use_loopback_mirror(cmd: &mut Command, recipe: Recipe) {
    MIRROR.with_borrow(|test| {
        let Some((url, config)) = test else { return };
        match recipe {
            Recipe::NpmCi | Recipe::NpmCached => {
                cmd.args(["--setenv", "npm_config_registry", url]);
            }
            Recipe::CargoFetch | Recipe::CargoCached | Recipe::CargoTest => {
                cmd.arg("--ro-bind")
                    .arg(config)
                    .arg("/home/build/.cargo/config.toml");
            }
            _ => {}
        }
    });
}

fn serve(mut client: TcpStream, routes: &[(&str, Vec<u8>)]) -> io::Result<usize> {
    client.set_read_timeout(Some(Duration::from_secs(3)))?;
    client.set_write_timeout(Some(Duration::from_secs(3)))?;
    let mut request = [0; 8192];
    let mut used = 0;
    while !request[..used].windows(4).any(|v| v == b"\r\n\r\n") {
        let n = client.read(&mut request[used..])?;
        if n == 0 {
            return Err(io::Error::other("incomplete registry request"));
        }
        used += n;
    }
    let path = std::str::from_utf8(&request[..used])
        .ok()
        .and_then(|v| v.strip_prefix("GET "))
        .and_then(|v| v.split_once(" "))
        .map(|(p, _)| p);
    let index = routes
        .iter()
        .position(|(p, _)| Some(*p) == path)
        .ok_or_else(|| io::Error::other("unexpected registry request"))?;
    let data = &routes[index].1;
    write!(
        client,
        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\nCache-Control: public, max-age=31536000, immutable\r\nETag: \"fixture\"\r\n\r\n",
        data.len()
    )?;
    client.write_all(data)?;
    Ok(index)
}

fn mirror(
    site: TcpListener,
    stopped: &AtomicBool,
    routes: &[(&str, Vec<u8>)],
) -> io::Result<Vec<u32>> {
    site.set_nonblocking(true)?;
    let mut counts = vec![0; routes.len()];
    let start = Instant::now();
    while !stopped.load(Ordering::Acquire) {
        if start.elapsed() > Duration::from_secs(70) || counts.iter().sum::<u32>() > 16 {
            return Err(io::Error::other("fixture timeout or excessive requests"));
        }
        match site.accept() {
            Ok((client, peer)) if peer.ip().is_loopback() => counts[serve(client, routes)?] += 1,
            Ok(_) => return Err(io::Error::other("nonlocal access")),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(5))
            }
            Err(e) => return Err(e),
        }
    }
    Ok(counts)
}

fn check(
    root: &Path,
    id: &str,
    index: u8,
    recipe: Recipe,
    cache: Option<Box<PackageCache>>,
) -> Test<CommandReceipt> {
    let request = GuestProcess {
        run: id.into(),
        index,
        action: ProcessAction::Start {
            recipe,
            seconds: 30,
            output_bytes: 4096,
            cache,
        },
    };
    let ProcessState::Finished { receipt } = run(root, request)? else {
        return Err("missing command receipt".into());
    };
    if receipt.exit_code != Some(0) {
        return Err(format!("command failed: {receipt:?}").into());
    }
    println!("{recipe:?}: {} ms", receipt.duration_ms);
    Ok(receipt)
}

#[test]
#[ignore = "unprivileged disposable guest, no external route, pinned test packages"]
fn dev_018_cold_install_then_remove_registry_and_replay_offline() -> Test {
    let input = std::env::current_dir()?.canonicalize()?;
    assert!(input.starts_with("/home/tester/"));
    let root = input.join(format!("mirror-{}", std::process::id()));
    fs::create_dir(&root)?;
    let site = TcpListener::bind(("127.0.0.1", 0))?;
    let url = format!("http://{}/", site.local_addr()?);
    let config = root.join("config.toml");
    fs::write(
        &config,
        format!(
            "[source.crates-io]\nreplace-with = \"fixed\"\n[source.fixed]\nregistry = \"sparse+{url}\"\n"
        ),
    )?;
    let itoa = fs::read(input.join("itoa-1.0.19.crate"))?;
    let number = fs::read(input.join("is-number-7.0.0.tgz"))?;
    assert_eq!(format!("{:x}", Sha256::digest(&itoa)), ITOA);
    assert_eq!(format!("{:x}", Sha256::digest(&number)), NUMBER);
    let index = serde_json::json!({"name":"itoa","vers":"1.0.19","deps":[],"cksum":ITOA,"features":{},"yanked":false});
    let routes = [
        (
            "/config.json",
            serde_json::to_vec(&serde_json::json!({"dl":format!("{url}packages")}))?,
        ),
        ("/it/oa/itoa", format!("{index}\n").into_bytes()),
        ("/packages/itoa/1.0.19/download", itoa),
        ("/is-number/-/is-number-7.0.0.tgz", number),
    ];
    let _reset = Reset;
    MIRROR.set(Some((url, config)));
    let cases = [
        (
            "cargo",
            Recipe::CargoFetch,
            Recipe::CargoCached,
            Recipe::CargoTest,
            &["Cargo.lock", "Cargo.toml", "src/lib.rs"][..],
        ),
        (
            "npm",
            Recipe::NpmCi,
            Recipe::NpmCached,
            Recipe::NpmTest,
            &["package-lock.json", "package.json"][..],
        ),
    ];
    let stage = |digit: usize, name: &str, files: &[&str]| -> Test<_> {
        let id = digit.to_string().repeat(64);
        let source = root.join("engineering").join(&id).join("source");
        for file in files {
            let path = source.join(file);
            fs::create_dir_all(path.parent().ok_or("missing directory")?)?;
            fs::copy(input.join(name).join(file), path)?;
        }
        let lock = source.join(files[0]);
        let original = fs::read(&lock)?;
        Ok((id, lock, original))
    };
    let mut caches = Vec::new();
    let stopped = AtomicBool::new(false);
    thread::scope(|scope| -> Test {
        let server = scope.spawn(|| mirror(site, &stopped, &routes));
        let result = (|| -> Test {
            for (i, (name, fetch, _, _, files)) in cases.into_iter().enumerate() {
                let (id, lock, original) = stage(i, name, files)?;
                let receipt = check(&root, &id, 0, fetch, None)?;
                if fs::read(lock)? != original {
                    return Err("installation changed lock".into());
                }
                let cache = receipt.cache.ok_or("no downloaded packages captured")?;
                println!(
                    "{name} cold cache: {} files, {} bytes",
                    cache.files, cache.bytes
                );
                caches.push(cache);
            }
            Ok(())
        })();
        stopped.store(true, Ordering::Release);
        let counts = server.join().map_err(|_| "mirror failed")??;
        result?;
        assert_eq!(counts, [1, 1, 1, 1]);
        Ok(())
    })?;
    // The listener has been dropped. The installed trees and build homes
    // are different from these new, empty ones. No networking is shared.
    for (i, ((name, _, offline, test, files), cache)) in cases.into_iter().zip(caches).enumerate() {
        let (id, lock, original) = stage(i + 2, name, files)?;
        assert!(!offline.network() && !test.network());
        let receipt = check(&root, &id, 0, offline, Some(cache.clone()))?;
        assert_eq!(receipt.cache, Some(cache));
        assert_eq!(fs::read(&lock)?, original);
        check(&root, &id, 1, test, None)?;
        assert_eq!(fs::read(lock)?, original);
    }
    fs::remove_dir_all(root)?;
    Ok(())
}
