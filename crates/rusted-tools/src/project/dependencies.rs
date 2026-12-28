//! Registry-only preflight for the *first* command on a new stage. No prior
//! project command can replace a lockfile, change configuration or seed a hook.
use super::*;
use serde_json::Value as Json;
use toml::Value as Toml;

const CARGO: &str = "registry+https://github.com/rust-lang/crates.io-index";
const NPM: &str = "https://registry.npmjs.org/";
const INVALID: &str = "Use a locked crates.io or npm registry project without source overrides, Git, links or local package archives.";

fn file<'a>(tree: &'a SourceTree, name: &str) -> Result<&'a str> {
    tree.files()
        .get(name)
        .and_then(|b| std::str::from_utf8(b).ok())
        .filter(|v| !v.trim().is_empty())
        .ok_or("Dependency installation requires a readable manifest and lockfile.")
}

fn cargo_manifest(value: &Toml) -> bool {
    match value {
        Toml::Table(table) => table.iter().all(|(k, v)| {
            !matches!(
                k.as_str(),
                "git" | "registry" | "registry-index" | "patch" | "replace" | "registries"
            ) && (k != "path"
                || v.as_str()
                    .is_some_and(|path| path == "." || check_path(path).is_ok()))
                && cargo_manifest(v)
        }),
        Toml::Array(entries) => entries.iter().all(cargo_manifest),
        _ => true,
    }
}

fn cargo(tree: &SourceTree, lock: &str) -> Result<()> {
    file(tree, "Cargo.toml")?;
    for name in tree
        .files()
        .keys()
        .filter(|k| k.rsplit('/').next() == Some("Cargo.toml"))
    {
        let manifest = file(tree, name)?.parse::<Toml>().map_err(|_| INVALID)?;
        if !cargo_manifest(&manifest) {
            return Err(INVALID);
        }
    }
    let data = lock.parse::<Toml>().map_err(|_| INVALID)?;
    let packages = data
        .get("package")
        .and_then(Toml::as_array)
        .filter(|p| !p.is_empty())
        .ok_or(INVALID)?;
    for p in packages {
        if p.get("name").and_then(Toml::as_str).is_none()
            || p.get("version").and_then(Toml::as_str).is_none()
            || p.get("source").is_some()
                && (p.get("source").and_then(Toml::as_str) != Some(CARGO)
                    || !p
                        .get("checksum")
                        .and_then(Toml::as_str)
                        .is_some_and(rusted_policy::project::is_digest))
        {
            return Err(INVALID);
        }
    }
    Ok(())
}

fn registry_tarball(url: &str) -> bool {
    url.strip_prefix(NPM).is_some_and(|path| {
        path.ends_with(".tgz")
            && path.contains("/-/")
            && path.split('/').all(|s| {
                !matches!(s, "" | "." | "..")
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"@+-._".contains(&b))
            })
    })
}

fn registry_specs(manifest: &Json) -> bool {
    let Some(obj) = manifest.as_object() else {
        return false;
    };
    if obj.contains_key("workspaces") || obj.contains_key("overrides") || obj.contains_key("link") {
        return false;
    }
    [
        "dependencies",
        "devDependencies",
        "optionalDependencies",
        "peerDependencies",
    ]
    .iter()
    .all(|key| {
        obj.get(*key).is_none_or(|v| {
            v.as_object().is_some_and(|specs| {
                specs.values().all(|spec| {
                    spec.as_str().is_some_and(|s| {
                        !s.is_empty()
                            && !s.contains(['/', ':', '\\', '#', '@'])
                            && !s.chars().any(char::is_control)
                    })
                })
            })
        })
    })
}

fn npm(tree: &SourceTree, lock: &str) -> Result<()> {
    let manifest =
        serde_json::from_str::<Json>(file(tree, "package.json")?).map_err(|_| INVALID)?;
    let lock = serde_json::from_str::<Json>(lock).map_err(|_| INVALID)?;
    if !registry_specs(&manifest)
        || !matches!(
            lock.get("lockfileVersion").and_then(Json::as_u64),
            Some(2 | 3)
        )
    {
        return Err(INVALID);
    }
    let packages = lock
        .get("packages")
        .and_then(Json::as_object)
        .filter(|p| p.contains_key(""))
        .ok_or(INVALID)?;
    for (name, p) in packages {
        if !registry_specs(p) {
            return Err(INVALID);
        }
        if name.is_empty() {
            continue;
        }
        let integrity = p
            .get("integrity")
            .and_then(Json::as_str)
            .and_then(|s| s.strip_prefix("sha512-"));
        if !name.starts_with("node_modules/")
            || name.contains('\\')
            || name.split('/').any(|s| matches!(s, "" | "." | ".."))
            || !p
                .get("resolved")
                .and_then(Json::as_str)
                .is_some_and(registry_tarball)
            || !integrity.is_some_and(|s| {
                s.len() == 88
                    && s.ends_with("==")
                    && s[..s.len() - 2]
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/'))
            })
        {
            return Err(INVALID);
        }
    }
    // v2 contains a second, legacy dependency graph. Validate that graph too.
    fn legacy(v: &Json) -> bool {
        match v {
            Json::Array(items) => items.iter().all(legacy),
            Json::Object(map) => map.iter().all(|(k, item)| {
                if k == "resolved" {
                    item.as_str().is_some_and(registry_tarball)
                } else {
                    legacy(item)
                }
            }),
            Json::String(s) => {
                !s.contains("://")
                    && !["file:", "git:", "github:"]
                        .iter()
                        .any(|prefix| s.starts_with(prefix))
            }
            _ => true,
        }
    }
    if lock.get("dependencies").is_some_and(|deps| !legacy(deps)) {
        return Err(INVALID);
    }
    Ok(())
}

/// Bind the approved dependency step to the original lockfile. A separate
/// observation of its digest is required before later recipes may proceed.
pub fn preflight(tree: &SourceTree, recipes: &[Recipe]) -> Result<Option<DependencyLock>> {
    if recipes.iter().skip(1).any(|r| r.install()) {
        return Err("Use one install command at the start of a guest run.");
    }
    let Some(first) = recipes.first().filter(|r| r.install()) else {
        return Ok(None);
    };
    if tree.files().keys().any(|p| {
        p.split('/').any(|name| {
            matches!(
                name,
                ".cargo"
                    | ".npmrc"
                    | "npm-shrinkwrap.json"
                    | "rust-toolchain"
                    | "rust-toolchain.toml"
            )
        })
    }) {
        return Err(INVALID);
    }
    let is_npm = matches!(first, Recipe::NpmCi | Recipe::NpmCached);
    let name = if is_npm {
        "package-lock.json"
    } else {
        "Cargo.lock"
    };
    let text = file(tree, name)?;
    if is_npm {
        npm(tree, text)?;
    } else {
        cargo(tree, text)?;
    }
    let manifest = if is_npm { "package.json" } else { "Cargo.toml" };
    let mut identity = Vec::new();
    for (path, bytes) in tree.files() {
        if path.rsplit('/').next() == Some(manifest) {
            identity.extend_from_slice(&(path.len() as u64).to_le_bytes());
            identity.extend_from_slice(path.as_bytes());
            identity.extend_from_slice(digest(bytes).as_bytes());
        }
    }
    Ok(Some(DependencyLock {
        name: name.into(),
        before: digest(text.as_bytes()),
        manifests: digest(&identity),
        after: None,
    }))
}

/// Resolve only the latest verified first-step installation from this project.
/// The browser, user form and model cannot provide a cache path or run ID.
pub fn select_cache(
    reports: &[CheckReport],
    recipes: &[Recipe],
    lock: Option<&DependencyLock>,
) -> Result<Option<Box<PackageCache>>> {
    let original = match recipes.first() {
        Some(Recipe::CargoCached) => Recipe::CargoFetch,
        Some(Recipe::NpmCached) => Recipe::NpmCi,
        _ => return Ok(None),
    };
    let wanted = lock.ok_or(INVALID)?;
    for report in reports.iter().rev().filter(|r| !r.approval_id.is_empty()) {
        let Some(step) = report.commands.first() else {
            continue;
        };
        if step.recipe == original
            && step.successful()
            && let (Some(cache), Some(checked)) = (&step.cache, &step.lock)
            && checked.before == wanted.before
            && checked.name == wanted.name
            && checked.manifests == wanted.manifests
            && !wanted.manifests.is_empty()
            && cache.valid()
            && cache.run == digest(report.approval_id.as_bytes())
        {
            return Ok(Some(cache.clone()));
        }
    }
    Err(
        "No matching guest cache for these manifests and lockfile. Review an online install first or choose checks without an install.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn loc_001_cached_dependencies_must_match_a_verified_project_install()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let tree = SourceTree::validated(BTreeMap::from([
            (
                "Cargo.toml".into(),
                b"[package]\nname='pkg'\nversion='0.1.0'".to_vec(),
            ),
            (
                "Cargo.lock".into(),
                b"[[package]]\nname='pkg'\nversion='0.1.0'".to_vec(),
            ),
        ]))?;
        let mut checked = preflight(&tree, &[Recipe::CargoFetch])?.ok_or("missing lock")?;
        let offline = [Recipe::CargoCached, Recipe::CargoTest];
        let wanted = preflight(&tree, &offline)?;
        assert_eq!(Some(&checked), wanted.as_ref());
        assert!(preflight(&tree, &[Recipe::CargoTest, Recipe::CargoCached]).is_err());
        assert!(preflight(&tree, &[Recipe::CargoFetch, Recipe::CargoCached]).is_err());
        assert!(select_cache(&[], &offline, wanted.as_ref()).is_err());
        checked.after = Some(checked.before.clone());
        let cache = Box::new(PackageCache {
            run: digest(b"first"),
            sha256: digest(b"cache"),
            files: 1,
            bytes: 20,
        });
        let report = CheckReport {
            task_id: rusted_types::TaskId::new("build")?,
            approval_id: "first".into(),
            tree: tree.identity(),
            observed_at: 1,
            findings: vec![],
            screenshot: None,
            commands: vec![CommandReceipt {
                recipe: Recipe::CargoFetch,
                lock: Some(Box::new(checked.clone())),
                cache: Some(cache.clone()),
                preview: None,
                directory: String::new(),
                environment: String::new(),
                exit_code: Some(0),
                duration_ms: 1,
                stdout: String::new(),
                stderr: String::new(),
                timed_out: false,
                truncated: false,
            }],
        };
        let reuse =
            |r: &CheckReport| select_cache(std::slice::from_ref(r), &offline, wanted.as_ref());
        assert_eq!(reuse(&report)?, Some(cache));
        let mut changed = report.clone();
        changed.approval_id = "other".into();
        assert!(reuse(&changed).is_err());
        let mut changed = report.clone();
        changed.commands[0].timed_out = true;
        assert!(reuse(&changed).is_err());
        let mut changed = report.clone();
        changed.commands[0].recipe = Recipe::NpmCi;
        assert!(reuse(&changed).is_err());
        for mismatch in [
            DependencyLock {
                after: None,
                ..checked.clone()
            },
            DependencyLock {
                manifests: digest(b"other manifest"),
                ..checked.clone()
            },
            DependencyLock {
                before: digest(b"other lock"),
                after: Some(digest(b"other lock")),
                ..checked
            },
        ] {
            let mut changed = report.clone();
            changed.commands[0].lock = Some(Box::new(mismatch));
            assert!(reuse(&changed).is_err());
        }
        Ok(())
    }

    #[test]
    fn dev_018_manifest_and_lock_must_both_use_the_registry()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let locked = format!(
            "[[package]]\nname='example'\nversion='0.1.0'\nsource='{CARGO}'\nchecksum='{}'\n",
            "a".repeat(64)
        );
        let cargo = |toml: &str, lock: &str| {
            let tree = SourceTree::validated(BTreeMap::from([
                ("Cargo.toml".into(), toml.as_bytes().to_vec()),
                ("Cargo.lock".into(), lock.as_bytes().to_vec()),
            ]))?;
            Ok::<_, rusted_workspace::project::ProjectError>(
                preflight(&tree, &[Recipe::CargoFetch, Recipe::CargoTest]).is_ok(),
            )
        };
        let good = "[dependencies]\nexample='0.1.0'";
        assert!(cargo(good, &locked)?);
        assert!(!cargo(
            "[dependencies]\nexample={git='https://elsewhere.invalid/repo'}",
            &locked
        )?);
        assert!(!cargo(
            good,
            &locked.replace(CARGO, &format!("{CARGO}.invalid"))
        )?);
        let integrity = format!("sha512-{}==", "a".repeat(86));
        let lock=serde_json::json!({"lockfileVersion":3,"packages":{"":{},"node_modules/pkg":{"integrity":integrity,"resolved":"https://registry.npmjs.org/pkg/-/pkg-1.tgz"}}}).to_string();
        let npm = |manifest: &str, lock: &str| {
            let tree = SourceTree::validated(BTreeMap::from([
                ("package.json".into(), manifest.as_bytes().to_vec()),
                ("package-lock.json".into(), lock.as_bytes().to_vec()),
            ]))?;
            Ok::<_, rusted_workspace::project::ProjectError>(
                preflight(&tree, &[Recipe::NpmCi]).is_ok(),
            )
        };
        assert!(npm("{}", &lock)?);
        assert!(!npm(
            "{}",
            &lock.replace("registry.npmjs.org", "registry.npmjs.org.other.invalid")
        )?);
        assert!(!npm(
            r#"{"dependencies":{"x":"file:/tmp/archive"}}"#,
            &lock
        )?);
        assert!(!npm("{}", &lock.replace("sha512-", "md5-"))?);
        Ok(())
    }
}
