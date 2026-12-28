use super::*;
use std::io::{Cursor, Write};
use zip::{ZipWriter, write::SimpleFileOptions};

fn raw(entries: &[(&str, &[u8])]) -> Result<Vec<u8>> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in entries {
        zip.start_file(*name, SimpleFileOptions::default().unix_permissions(0o644))?;
        zip.write_all(bytes)?;
    }
    Ok(zip.finish()?.into_inner())
}

fn base() -> Result<SourceTree> {
    SourceTree::from_zip(&raw(&[
        ("src/lib.rs", b"one\ntwo\nthree\n"),
        ("AGENTS.md", b"Check formatting"),
    ])?)
}

#[test]
fn art_002_003_004_valid_and_interrupted_packages() -> Result<()> {
    let project = base()?;
    assert_eq!(project.inspection_paths(), ["AGENTS.md"]);
    let zip = project.to_zip()?;
    let round = SourceTree::from_zip(&zip)?;
    assert_eq!(round.identity(), project.identity());
    assert_eq!(zip, round.to_zip()?);
    for len in 0..zip.len() {
        assert!(SourceTree::from_zip(&zip[..len]).is_err());
    }
    assert!(SourceTree::from_zip(b"pretend.zip").is_err());
    assert!(check_filename("testing.zip.crdownload").is_err());
    assert!(check_filename("path/test.zip").is_err());
    assert!(
        SourceTree::from_zip(&SourceTree::default().to_zip()?)?
            .files()
            .is_empty()
    );
    Ok(())
}

#[test]
fn art_005_006_007_009_reject_unsafe_entries_before_creating_files() -> Result<()> {
    for path in [
        "../bad",
        "a/../escape",
        "/absolute",
        r"a\b",
        "C:/drive",
        "a//b",
        ".git/HEAD",
        "x/.ssh/config",
        "a/.env",
        "cookies.sqlite",
        "payload.exe",
    ] {
        let bytes = raw(&[(path, b"x")])?;
        assert!(SourceTree::from_zip(&bytes).is_err(), "{path}");
    }
    for content in [
        b"API_KEY = \"private\"".as_slice(),
        b"-----BEGIN PRIVATE KEY-----",
        b"\x7fELFhidden",
        b"PK\x03\x04nested",
    ] {
        assert!(SourceTree::from_zip(&raw(&[("note.txt", content)])?).is_err());
    }
    for mode in [0o120777_u32, 0o020644, 0o060644, 0o0100644, 0o100755] {
        let mut bytes = raw(&[("link", b"x")])?;
        let pos = bytes
            .windows(4)
            .position(|s| s == b"PK\x01\x02")
            .ok_or(Conflict)?;
        bytes[pos + 38..pos + 42].copy_from_slice(&(mode << 16).to_le_bytes());
        assert!(SourceTree::from_zip(&bytes).is_err() || mode == 0o100644);
    }
    let raw_bomb = raw(&[("long", &vec![b'a'; 500_000])])?;
    assert!(SourceTree::from_zip(&raw_bomb).is_err());
    assert!(SourceTree::from_zip(&raw(&[("a", b"first"), ("A", b"next")])?).is_err());
    assert!(SourceTree::from_zip(&raw(&[("file", b"first"), ("file/foo", b"next")])?).is_err());
    assert!(
        SourceTree::validated(
            (0..=MAX_FILES)
                .map(|i| (format!("file{i}"), vec![1]))
                .collect()
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn pat_001_002_003_006_007_exact_unified_diff_leaves_base_intact() -> Result<()> {
    let original = base()?;
    let id = original.identity();
    let patch = "diff --git a/src/lib.rs b/src/lib.rs\nindex 1234..2222 100644\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,3 +1,3 @@\n one\n-two\n+new\n three\n--- /dev/null\n+++ b/files/notes\n@@ -0,0 +1 @@\n+note\n";
    let candidate = original.dry_run(patch.as_bytes(), &id)?;
    assert_eq!(candidate.files()["src/lib.rs"], b"one\nnew\nthree\n");
    assert_eq!(original.changes(&candidate).len(), 2);
    assert_eq!(original.identity(), id);
    assert!(original.dry_run(patch.as_bytes(), "wrong").is_err());
    assert!(
        candidate
            .dry_run(patch.as_bytes(), &candidate.identity())
            .is_err()
    );
    for bad in [
        patch.replace("src/lib.rs", "../escape"),
        patch.replace("src/lib.rs", "/root"),
        patch.replace("-two", "-missing"),
        patch.replace("+1,3", "+1,4"),
        patch.replace("b/files/notes", "b/.git/hooks/commit"),
        patch.replace("diff --git a/src", "diff --git a/other"),
        patch.replace("100644", "100755"),
    ] {
        assert!(original.dry_run(bad.as_bytes(), &id).is_err());
    }
    assert_eq!(original.identity(), id);
    Ok(())
}

#[test]
fn pat_004_005_008_009_zip_sequence_and_diff_roundtrip() -> Result<()> {
    let original = base()?;
    let changed = SourceTree::from_zip(&raw(&[
        ("src/lib.rs", b"one\nreplacement\nthree\n"),
        ("feature.md", b"draft"),
    ])?)?;
    let overlay = original.overlay(changed.clone(), false)?;
    assert!(overlay.files().contains_key("AGENTS.md"));
    let replaced = original.overlay(changed, true)?;
    assert!(!replaced.files().contains_key("AGENTS.md"));
    for candidate in [&overlay, &replaced] {
        let patch = original.diff(candidate);
        assert_eq!(
            original
                .dry_run(patch.as_bytes(), &original.identity())?
                .identity(),
            candidate.identity()
        );
        let undo = candidate.diff(&original);
        assert_eq!(
            candidate
                .dry_run(undo.as_bytes(), &candidate.identity())?
                .identity(),
            original.identity()
        );
    }
    Ok(())
}

#[test]
fn sys_003_art_002_download_reservations_survive_crashes_and_fail_closed() -> Result<()> {
    use rusted_types::project::Conversation;
    let root = std::env::temp_dir().join(format!("rusted-receipts-{}", std::process::id()));
    let project = "p-00000000000000000000000000000000";
    let other = ProjectVault::open(&root, "p-00000000000000000000000000000001")?;
    let chat = Conversation {
        signed_out: None,
        account: "Studio".into(),
        profile: "test".into(),
        url: "https://chatgpt.com/c/test".into(),
    };
    let response = digest(b"visible response");
    let run = digest(b"first");
    let again = digest(b"second");
    let name = "base.zip";
    let vault = ProjectVault::open(&root, project)?;
    assert!(
        vault
            .reserve_download(&chat, &response, "../base.zip", &run)
            .is_err()
    );
    assert!(
        vault
            .reserve_download(&chat, &response, name, "truncated")
            .is_err()
    );
    vault.reserve_download(&chat, &response, name, &run)?;
    drop(vault);
    let vault = ProjectVault::open(&root, project)?;
    assert!(
        vault
            .reserve_download(&chat, &response, name, &again)
            .is_err()
    );
    assert_eq!(vault.download_origin(&chat, &response, name)?, Some(run));
    assert_eq!(other.download_origin(&chat, &response, name)?, None);
    assert_eq!(
        vault.download_origin(&chat, &response, "release.zip")?,
        None
    );
    assert_eq!(
        vault.download_origin(&chat, &digest(b"changed"), name)?,
        None
    );
    for changed in [
        Conversation {
            account: "Other".into(),
            ..chat.clone()
        },
        Conversation {
            profile: "new".into(),
            ..chat.clone()
        },
        Conversation {
            url: "https://chatgpt.com/c/other".into(),
            ..chat.clone()
        },
    ] {
        assert_eq!(vault.download_origin(&changed, &response, name)?, None);
    }
    let dir = root.join("projects-v2").join(project);
    let path = std::fs::read_dir(&dir)?.next().ok_or(Conflict)??.path();
    assert!(
        path.file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("download-"))
    );
    for corrupt in [vec![b'a'; 128], b"partial".to_vec()] {
        std::fs::write(&path, corrupt)?;
        assert!(vault.download_origin(&chat, &response, name).is_err());
        assert!(
            vault
                .reserve_download(&chat, &response, name, &again)
                .is_err()
        );
    }
    vault.erase()?;
    assert!(!dir.exists());
    let mut guest = Conversation {
        signed_out: Some(Default::default()),
        profile: format!("guest-{}", "2".repeat(32)),
        ..Default::default()
    };
    other.reserve_download(&guest, &response, name, &again)?;
    guest.signed_out = Some(rusted_types::project::SignedOutChat {
        previous: Some(Box::new(rusted_types::project::VisibleExchange {
            location: None,
            prompt: digest(b"prompt"),
            response: response.clone(),
        })),
    });
    assert_eq!(
        other.download_origin(&guest, &response, name)?,
        Some(again.clone())
    );
    assert!(
        other
            .reserve_download(&guest, &response, name, &again)
            .is_err()
    );
    guest.profile = format!("guest-{}", "3".repeat(32));
    assert_eq!(other.download_origin(&guest, &response, name)?, None);
    other.erase()?;
    std::fs::remove_dir_all(root)?;
    Ok(())
}

#[test]
fn sys_003_011_012_private_recovery_integrity_and_scoped_erase() -> Result<()> {
    let root = std::env::temp_dir().join(format!("rusted-vault-{}", std::process::id()));
    let first = ProjectVault::open(&root, "p-00000000000000000000000000000000")?;
    let another = ProjectVault::open(&root, "p-00000000000000000000000000000001")?;
    let tree = base()?;
    let checkpoint = first.checkpoint(&tree)?;
    another.checkpoint(&tree)?;
    assert_eq!(first.checkpoint(&tree)?, checkpoint);
    assert!(first.tree(&checkpoint, "wrong").is_err());
    assert!(first.read("../other").is_err());
    assert!(first.put(&vec![0; 12 * 1024 * 1024 + 1]).is_err());
    let stage = first.stage(&tree)?;
    let path = stage.path().to_owned();
    assert_eq!(
        std::fs::read(path.join("src/lib.rs"))?,
        b"one\ntwo\nthree\n"
    );
    drop(stage);
    assert!(!path.exists());
    first.erase()?;
    assert_eq!(
        another.tree(&checkpoint, &tree.identity())?.identity(),
        tree.identity()
    );
    another.erase()?;
    std::fs::remove_dir_all(root)?;
    Ok(())
}

#[test]
#[ignore = "run with scripts/test-project-disk.sh inside an isolated 1 MiB tmpfs"]
fn sys_011_real_enospc_preserves_original_and_removes_partial_writes() -> Result<()> {
    let root = std::path::PathBuf::from(
        std::env::var_os("RUSTED_TEST_FULL_VOLUME")
            .ok_or(Invalid("A dedicated scratch volume is required."))?,
    )
    .join(format!("volume-{}", std::process::id()));
    std::fs::create_dir(&root)?;
    let project = "p-1234567890abcdef1234567890abcdef";
    let vault = ProjectVault::open(&root, project)?;
    let original = base()?;
    let checkpoint = vault.checkpoint(&original)?;
    let bytes = vec![b'x'; 1024 * 1024];
    assert!(
        matches!(vault.put(&bytes),Err(ProjectError::Storage(err)) if err.kind()==std::io::ErrorKind::StorageFull)
    );
    let oversized = SourceTree::validated(BTreeMap::from([("data.txt".to_owned(), bytes)]))?;
    assert!(
        matches!(vault.stage(&oversized),Err(ProjectError::Storage(err)) if err.kind()==std::io::ErrorKind::StorageFull)
    );
    assert_eq!(
        std::fs::read_dir(root.join("projects-v2").join(project))?.count(),
        1
    );
    assert_eq!(
        vault.tree(&checkpoint, &original.identity())?.identity(),
        original.identity()
    );
    let retry = vault.checkpoint(&base()?)?;
    assert_eq!(retry, checkpoint);
    vault.erase()?;
    std::fs::remove_dir_all(root)?;
    Ok(())
}

#[test]
fn pat_002_contextual_review_keeps_distant_edits_small_and_roundtrips() -> Result<()> {
    let source = (0..6000).map(|i| format!("Note {i}\n")).collect::<String>();
    let edit = source
        .replace("Note 19\n", "Updated\nExtra line\n")
        .replace("Note 5500\n", "");
    let before = SourceTree::validated(BTreeMap::from([(
        "notes.txt".to_owned(),
        source.into_bytes(),
    )]))?;
    let after = SourceTree::validated(BTreeMap::from([
        ("notes.txt".to_owned(), edit.into_bytes()),
        ("empty.txt".to_owned(), vec![]),
    ]))?;
    for (from, to) in [(&before, &after), (&after, &before)] {
        let patch = from.diff(to);
        assert_eq!(patch.lines().filter(|s| s.starts_with("@@ ")).count(), 2);
        assert!(
            patch.len() < 550 && patch.contains(" Note 18\n") && patch.contains(" Note 5501\n")
        );
        assert!(!patch.contains("Note 3000"));
        assert!(from.dry_run(patch.as_bytes(), &from.identity())? == *to);
    }
    for bad in [
        "diff --git a/notes.txt b/notes.txt\ndeleted file mode 100644\n",
        "diff --git a/empty.txt b/unrelated.txt\nnew file mode 100644\n",
        "diff --git a/notes.txt b/notes.txt\nnew file mode 100644\n--- a/notes.txt\n+++ b/notes.txt\n@@ -1 +1 @@\n-Note 0\n+bad\n",
    ] {
        assert!(before.dry_run(bad.as_bytes(), &before.identity()).is_err());
    }
    Ok(())
}

#[test]
fn pat_002_repeated_lines_empty_sources_and_missing_terminators_roundtrip() -> Result<()> {
    let mut inputs: Vec<String> = [
        "",
        "alpha",
        "\n",
        "alpha\n",
        "alpha\n\n",
        "beta\nalpha",
        "ß\n🙂\n",
        "beta\r\nalpha\r\n",
        "\nalpha\nalpha\nbeta\n",
    ]
    .map(str::to_string)
    .into();
    for i in 0..22 {
        inputs.push(
            (0..48)
                .map(|j| match (i * 23 + j * 7 + i * j) % 13 {
                    0..=4 => "one\n",
                    5..=8 => "two\n",
                    9 => "three\n",
                    10 => "\n",
                    11 => "tail",
                    _ => "",
                })
                .collect(),
        );
    }
    let trees: Vec<_> = inputs
        .into_iter()
        .map(|s| SourceTree::validated(BTreeMap::from([("text.md".to_owned(), s.into_bytes())])))
        .collect::<Result<_>>()?;
    for from in &trees {
        let id = from.identity();
        for to in &trees {
            if from != to {
                assert!(from.dry_run(from.diff(to).as_bytes(), &id)? == *to);
            }
        }
    }
    let dense = "\n".repeat(40_000);
    let modified = format!("{dense}last\n{dense}");
    let tree = |s: String| {
        SourceTree::validated(BTreeMap::from([("notes.md".to_owned(), s.into_bytes())]))
    };
    let before = tree(format!("{dense}first\n{dense}"))?;
    let after = tree(modified)?;
    let patch = before.diff(&after);
    assert!(patch.len() < 200);
    assert!(before.dry_run(patch.as_bytes(), &before.identity())? == after);
    Ok(())
}

#[test]
#[ignore = "scripts/test-project-git.sh applies the generated review diff in a fresh fixture"]
fn pat_001_002_independent_git_roundtrip() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let scratch =
        std::path::PathBuf::from(std::env::var_os("RUSTED_TEST_DIFF_DIR").ok_or("fixture only")?);
    std::fs::create_dir(&scratch)?;
    let sequence = (0..5700)
        .map(|n| format!("source {n}\n"))
        .collect::<String>();
    let before = SourceTree::validated(BTreeMap::from([
        ("initial.txt".to_owned(), sequence.as_bytes().to_vec()),
        ("empty.txt".to_owned(), Vec::new()),
        ("replace.txt".to_owned(), b"hello\n".to_vec()),
        ("obsolete.txt".to_owned(), b"old".to_vec()),
    ]))?;
    let after = SourceTree::validated(BTreeMap::from([
        (
            "initial.txt".to_owned(),
            sequence
                .replace("source 201\n", "edited\nextra\n")
                .replace("source 5408\n", "")
                .into_bytes(),
        ),
        ("added.txt".to_owned(), Vec::new()),
        ("replace.txt".to_owned(), b"hello".to_vec()),
        ("new.txt".to_owned(), b"new\n".to_vec()),
    ]))?;
    for (dir, tree) in [("before", &before), ("after", &after)] {
        std::fs::create_dir(scratch.join(dir))?;
        for (name, bytes) in tree.files() {
            std::fs::write(scratch.join(dir).join(name), bytes)?;
        }
    }
    std::fs::write(scratch.join("review.diff"), before.diff(&after))?;
    Ok(())
}
