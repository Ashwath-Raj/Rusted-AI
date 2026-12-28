//! Per-run snapshots of package-manager downloads, never a reusable HOME.
//! Keep a private copy outside the mounts exposed to later build scripts.
//! An offline install gets new files after matching the original receipt.
use super::*;
use rusted_types::project::{PackageCache, limits};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io,
    os::unix::fs::{DirBuilderExt, MetadataExt},
};

const UNAVAILABLE: &str = "The approved guest package cache is missing, changed or exceeds its limits. Review a new registry install.";
const MAX_ENTRIES: usize = 8192;

pub(super) struct Window<'a> {
    pub deadline: Instant,
    pub cancelled: &'a Path,
}

impl Window<'_> {
    fn check(&self) -> io::Result<()> {
        if self.cancelled.try_exists()? || Instant::now() >= self.deadline {
            return Err(io::Error::other("Package operation stopped"));
        }
        Ok(())
    }
}

/// Only registry downloads. Exclude unpacked sources, configuration, logs,
/// toolchains, generated artifacts, credentials and guest/browser state.
fn paths(recipe: Recipe) -> io::Result<[&'static str; 2]> {
    match recipe {
        Recipe::CargoFetch | Recipe::CargoCached => {
            Ok([".cargo/registry/index", ".cargo/registry/cache"])
        }
        Recipe::NpmCi | Recipe::NpmCached => {
            Ok([".npm/_cacache/index-v5", ".npm/_cacache/content-v2"])
        }
        _ => Err(io::Error::other("Not a dependency step")),
    }
}

fn manifest(
    source: &Path,
    recipe: Recipe,
    window: &Window<'_>,
) -> io::Result<BTreeMap<String, u64>> {
    let mut pending = Vec::new();
    for key in paths(recipe)? {
        let path = resolve_confined_path(source, key).map_err(io::Error::other)?;
        if path.try_exists()? {
            pending.push(path);
        }
    }
    let mut files = BTreeMap::new();
    let mut count = 0;
    let mut bytes = 0_u64;
    while let Some(dir) = pending.pop() {
        window.check()?;
        for entry in fs::read_dir(&dir)? {
            count += 1;
            let entry = entry?;
            let path = entry.path();
            let rel = path.strip_prefix(source).map_err(io::Error::other)?;
            if count > MAX_ENTRIES
                || rel.components().count() > limits::MAX_DEPTH
                || rel.as_os_str().len() > 512
            {
                return Err(io::Error::other("Package traversal limit"));
            }
            let meta = entry.metadata()?;
            if meta.is_dir() {
                pending.push(path);
                continue;
            }
            bytes = bytes.saturating_add(meta.len());
            if !meta.is_file()
                || meta.nlink() != 1
                || bytes > limits::CACHE_BYTES
                || files.len() >= limits::CACHE_FILES as usize
            {
                return Err(io::Error::other("Not a bounded regular package file"));
            }
            let name = rel
                .to_str()
                .ok_or_else(|| io::Error::other("Invalid name"))?;
            files.insert(name.to_owned(), meta.len());
        }
    }
    Ok(files)
}

fn copy_contents(
    source: &Path,
    target: &Path,
    run: &str,
    recipe: Recipe,
    window: &Window<'_>,
) -> io::Result<PackageCache> {
    let files = manifest(source, recipe, window)?;
    let mut sha = Sha256::new();
    let mut bytes = 0;
    let mut buffer = vec![0; 64 * 1024];
    for (name, len) in &files {
        window.check()?;
        let path = resolve_confined_path(source, name).map_err(io::Error::other)?;
        let mut input = fs::File::open(path)?;
        let meta = input.metadata()?;
        if !meta.is_file() || meta.len() != *len || meta.nlink() != 1 {
            return Err(io::Error::other("Package changed"));
        }
        let out = target.join(name);
        fs::DirBuilder::new().recursive(true).mode(0o700).create(
            out.parent()
                .ok_or_else(|| io::Error::other("Missing parent"))?,
        )?;
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(out)?;
        sha.update((name.len() as u64).to_le_bytes());
        sha.update(name.as_bytes());
        sha.update(len.to_le_bytes());
        let mut remaining = *len;
        while remaining > 0 {
            window.check()?;
            let amount = remaining.min(buffer.len() as u64) as usize;
            input.read_exact(&mut buffer[..amount])?;
            sha.update(&buffer[..amount]);
            output.write_all(&buffer[..amount])?;
            remaining -= amount as u64;
        }
        if input.read(&mut [0])? != 0 {
            return Err(io::Error::other("Package length changed"));
        }
        bytes += len;
    }
    Ok(PackageCache {
        run: run.to_owned(),
        sha256: format!("{:x}", sha.finalize()),
        bytes,
        files: files.len() as u32,
    })
}

fn snapshot(
    source: &Path,
    target: &Path,
    run: &str,
    recipe: Recipe,
    expected: Option<&PackageCache>,
    window: &Window<'_>,
) -> Result<Box<PackageCache>, &'static str> {
    // Only remove a directory created exclusively by this call.
    fs::DirBuilder::new()
        .mode(0o700)
        .create(target)
        .map_err(|_| UNAVAILABLE)?;
    if let Ok(actual) = copy_contents(source, target, run, recipe, window)
        && actual.valid()
        && expected.is_none_or(|e| e == &actual)
        && target
            .parent()
            .is_some_and(|p| within_quota(p).unwrap_or(false))
        && window.check().is_ok()
    {
        return Ok(Box::new(actual));
    }
    let _ = fs::remove_dir_all(target);
    Err(UNAVAILABLE)
}

pub(super) fn capture(
    container: &Path,
    home: &Path,
    run: &str,
    recipe: Recipe,
    window: &Window<'_>,
) -> Option<Box<PackageCache>> {
    if !recipe.network() {
        return None;
    }
    snapshot(home, &container.join("packages"), run, recipe, None, window).ok()
}

pub(super) fn restore(
    root: &Path,
    home: &Path,
    expected: &PackageCache,
    recipe: Recipe,
    window: &Window<'_>,
) -> Result<Box<PackageCache>, &'static str> {
    if !recipe.cached() || !expected.valid() {
        return Err(UNAVAILABLE);
    }
    let source = resolve_confined_path(root, &format!("engineering/{}/packages", expected.run))
        .map_err(|_| UNAVAILABLE)?;
    snapshot(&source, home, &expected.run, recipe, Some(expected), window)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    type Test = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn loc_001_dev_018_cache_rechecks_every_byte_and_excludes_home() -> Test {
        let root = std::env::temp_dir().join(format!("rusted-registry-{}", std::process::id()));
        let cancelled = root.join("stop");
        let window = Window {
            deadline: Instant::now() + Duration::from_secs(15),
            cancelled: &cancelled,
        };
        fs::create_dir(&root)?;
        for (i, (online, offline, wrong, file)) in [
            (
                Recipe::CargoFetch,
                Recipe::CargoCached,
                Recipe::NpmCached,
                ".cargo/registry/cache/index/dep.crate",
            ),
            (
                Recipe::NpmCi,
                Recipe::NpmCached,
                Recipe::CargoCached,
                ".npm/_cacache/content-v2/sha512/ab/cd",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let run = i.to_string().repeat(64);
            let container = root.join("engineering").join(&run);
            let source = container.join("build-home");
            let input = source.join(file);
            let target = root.join("fresh");
            let snapshot = container.join("packages").join(file);
            fs::create_dir_all(input.parent().ok_or("no parent")?)?;
            fs::write(&input, b"cache")?;
            fs::write(source.join(".npmrc"), b"excluded")?;
            fs::create_dir_all(source.join(".cargo/registry/src"))?;
            fs::write(source.join(".cargo/registry/src/main.rs"), b"untrusted")?;
            let receipt =
                capture(&container, &source, &run, online, &window).ok_or("missing snapshot")?;
            assert_eq!((receipt.bytes, receipt.files), (5, 1));
            assert!(capture(&container, &source, &run, online, &window).is_none());
            fs::write(&input, b"build scripts can modify the original")?;
            assert!(restore(&root, &target, &receipt, wrong, &window).is_err());
            let restored = restore(&root, &target, &receipt, offline, &window)?;
            assert_eq!(receipt, restored);
            assert_eq!(fs::read(target.join(file))?, b"cache");
            assert!(!target.join(".npmrc").exists());
            assert!(!target.join(".cargo/registry/src").exists());
            assert!(restore(&root, &target, &receipt, offline, &window).is_err());
            assert!(target.join(file).is_file());
            fs::remove_dir_all(&target)?;
            let mut forged = receipt.clone();
            forged.run = "../other".into();
            assert!(restore(&root, &target, &forged, offline, &window).is_err());
            fs::write(&cancelled, b"stop")?;
            assert!(restore(&root, &target, &receipt, offline, &window).is_err());
            fs::remove_file(&cancelled)?;
            fs::write(&snapshot, b"other")?;
            assert!(restore(&root, &target, &receipt, offline, &window).is_err());
            assert!(!target.exists());
            fs::File::create(&snapshot)?.set_len(limits::CACHE_BYTES + 1)?;
            assert!(restore(&root, &target, &receipt, offline, &window).is_err());
            fs::remove_file(&snapshot)?;
            symlink(&input, &snapshot)?;
            assert!(restore(&root, &target, &receipt, offline, &window).is_err());
            fs::remove_file(&snapshot)?;
            fs::hard_link(&input, &snapshot)?;
            assert!(restore(&root, &target, &receipt, offline, &window).is_err());
            assert!(!target.exists());
        }
        fs::remove_dir_all(root)?;
        Ok(())
    }
    #[test]
    #[ignore = "requires isolated guest, package fixtures and stock Cargo and npm installations"]
    fn loc_001_guest_cached_registries() -> Test {
        let input = std::env::current_dir()?;
        assert!(input.starts_with("/home/tester/"));
        let root = input.join(format!("exercise-{}", std::process::id()));
        fs::create_dir(&root)?;
        let cancelled = root.join("stop");
        let window = Window {
            deadline: Instant::now() + Duration::from_secs(90),
            cancelled: &cancelled,
        };
        for (i, (label, online, offline, later, fixture)) in [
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
        ]
        .into_iter()
        .enumerate()
        {
            let origin = i.to_string().repeat(64);
            let container = root.join("engineering").join(&origin);
            fs::create_dir_all(&container)?;
            let cache = capture(
                &container,
                &input.join("fixture-home"),
                &origin,
                online,
                &window,
            )
            .ok_or("no cacheable test files")?;
            let id = (i + 2).to_string().repeat(64);
            let source = root.join("engineering").join(&id).join("source");
            for name in fixture {
                let path = source.join(name);
                fs::create_dir_all(path.parent().ok_or("missing path")?)?;
                fs::copy(input.join(label).join(name), path)?;
            }
            let lock = source.join(fixture[0]);
            let before = fs::read(&lock)?;
            for (index, recipe) in [offline, later].into_iter().enumerate() {
                assert!(!recipe.network());
                let req = GuestProcess {
                    run: id.clone(),
                    index: index as u8,
                    action: ProcessAction::Start {
                        recipe,
                        seconds: 30,
                        output_bytes: 4096,
                        cache: (index == 0).then(|| cache.clone()),
                    },
                };
                let ProcessState::Finished { receipt } = run(&root, req)? else {
                    return Err("missing command result".into());
                };
                eprintln!(
                    "{label} {recipe:?} · {:?} · {} ms · {} files · {} bytes · {}",
                    receipt.exit_code, receipt.duration_ms, cache.files, cache.bytes, cache.sha256
                );
                assert_eq!(receipt.exit_code, Some(0), "{receipt:?}");
                assert_eq!(receipt.cache.as_ref(), (index == 0).then_some(&cache));
                assert_eq!(fs::read(&lock)?, before);
            }
        }
        fs::remove_dir_all(root)?;
        Ok(())
    }
}
