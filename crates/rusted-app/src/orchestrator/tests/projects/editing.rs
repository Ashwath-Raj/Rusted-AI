use super::*;
use rusted_workspace::project::digest;

fn edit(p: &Project, path: &str, original: Option<&str>, text: &str) -> ProjectAction {
    ProjectAction::EditText(EditedFile {
        path: path.into(),
        original: original.map(|src| digest(src.as_bytes())),
        base: p.current.tree.clone(),
        text: text.into(),
    })
}

#[tokio::test]
async fn dev_001_015_sys_001_local_edits_are_reviewed_and_immutable() -> Test {
    let dir = TempDirGuard::new("edit-text")?;
    let cfg = test_config(dir.path());
    let app = runtime(&cfg).await?;
    let s = app.service();
    let mut new = sample();
    new.brief.scope = vec!["notes.txt".into(), "src/".into()];
    let id = s.clone().create(new).await?;
    let p = get(&s, &id).await?;
    for command in [
        edit(&p, "../notes.txt", None, "unsafe"),
        edit(&p, "elsewhere.txt", None, "out of scope"),
        edit(&p, "notes.txt", Some("replaced"), "unknown"),
        edit(&p, "notes.txt", None, ""),
        edit(&p, "notes.txt", None, "api_key=hidden"),
        edit(&p, "notes.txt", None, "hello\u{0}"),
        edit(&p, "notes.txt", None, "a\rb"),
        edit(&p, "notes.txt", None, "a\u{202e}b"),
        edit(
            &p,
            "notes.txt",
            None,
            &"é".repeat(limits::MAX_EDIT_BYTES / 2 + 1),
        ),
    ] {
        assert!(act(&s, &p, command).await.is_err());
    }
    assert_eq!(get(&s, &id).await?, p);
    let first = act(&s, &p, edit(&p, "notes.txt", None, "line two\r\n")).await?;
    assert_eq!(first.current, p.current);
    let change = first.changes.last().ok_or("missing candidate")?;
    assert_eq!(change.artifact.sha256, digest(b"line two\n"));
    assert_eq!(change.accepted, None);
    assert_eq!(change.changes.len(), 1);
    assert!(matches!(
        first.pending.as_ref().map(|p| &p.operation),
        Some(Operation::Apply {
            git_check: None,
            ..
        })
    ));
    let denied = act(
        &s,
        &first,
        ProjectAction::Reject {
            approval_id: first
                .pending
                .as_ref()
                .ok_or("no review")?
                .request
                .approval_id
                .clone(),
        },
    )
    .await?;
    assert_eq!(denied.current, p.current);
    let review = act(&s, &denied, edit(&denied, "notes.txt", None, "line two\n")).await?;
    assert!(act(&s, &review, decision(&first)?).await.is_err());
    let accepted = act(&s, &review, decision(&review)?).await?;
    let verified = act(&s, &accepted, decision(&accepted)?).await?;
    assert_eq!(verified.task.state, TaskState::Completed);
    assert!(
        act(&s, &p, edit(&p, "notes.txt", None, "older form"))
            .await
            .is_err()
    );
    assert!(
        act(&s, &verified, edit(&p, "new.txt", None, "old base"))
            .await
            .is_err()
    );
    assert!(
        act(
            &s,
            &verified,
            edit(&verified, "notes.txt", None, "overwrite")
        )
        .await
        .is_err()
    );
    assert!(
        act(
            &s,
            &verified,
            edit(&verified, "notes.txt", Some("wrong"), "overwrite")
        )
        .await
        .is_err()
    );
    assert!(
        act(
            &s,
            &verified,
            edit(&verified, "notes.txt", Some("line two\n"), "line two\n")
        )
        .await
        .is_err()
    );
    // A distinct new path may contain the same bytes.
    let second = act(
        &s,
        &verified,
        edit(&verified, "src/other.txt", None, "line two\n"),
    )
    .await?;
    let checked = act(&s, &second, decision(&second)?).await?;
    let done = act(&s, &checked, decision(&checked)?).await?;
    assert_eq!(done.checkpoints.len(), 3);
    assert_eq!(done.current.files, ["notes.txt", "src/other.txt"]);
    assert!(done.turns.is_empty() && done.advice.is_empty());
    app.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn pat_001_005_dev_015_editor_preserves_source_bytes_and_refuses_lossy_conversion() -> Test {
    let dir = TempDirGuard::new("edit-crlf")?;
    let app = runtime(&test_config(dir.path())).await?;
    let s = app.service();
    let id = s.clone().create(sample()).await?;
    let blank = get(&s, &id).await?;
    let source = "\r\n\tline two & </textarea><script>example</script>\r\n";
    let zip = SourceTree::validated(BTreeMap::from([
        ("notes.txt".into(), source.as_bytes().to_vec()),
        ("binary.png".into(), b"\x89PNG\r\n\x1a\n\0".to_vec()),
        ("mixed.txt".into(), b"1\n2\r\n".to_vec()),
        ("large.txt".into(), vec![b'x'; limits::MAX_EDIT_BYTES + 1]),
    ]))?
    .to_zip()?;
    let imported = act(&s, &blank, upload(&blank, "base.zip", zip)).await?;
    let pending = act(&s, &imported, decision(&imported)?).await?;
    let p = act(&s, &pending, decision(&pending)?).await?;
    let inspect = |path: &str| ProjectQuery {
        page_only: true,
        tab: Some("files".into()),
        file: Some(path.into()),
        edit: true,
        ..Default::default()
    };
    let view = s.view(Some(&id), inspect("notes.txt")).await?;
    assert_eq!(
        view.editor.as_ref().map(|v| v.ending),
        Some(LineEnding::CrLf)
    );
    let html = rusted_ui::render_project(view, "csrf");
    assert!(html.contains("Review changes"));
    assert!(html.contains("&lt;/textarea&gt;&lt;script&gt;example"));
    assert!(!html.contains("<script>example"));
    let raw = SourceTree::from_zip(&s.download(&id, "source").await?.bytes)?;
    for name in ["binary.png", "mixed.txt", "large.txt"] {
        let view = s.view(Some(&id), inspect(name)).await?;
        assert!(view.editor.is_none());
        let content = raw.files().get(name).ok_or("missing fixture")?;
        let body = EditedFile {
            path: name.into(),
            original: Some(digest(content)),
            base: p.current.tree.clone(),
            text: "overwrite".into(),
        };
        assert!(act(&s, &p, ProjectAction::EditText(body)).await.is_err());
    }
    let excessive = "a\n".repeat(24_000);
    assert!(
        act(&s, &p, edit(&p, "notes.txt", Some(source), &excessive))
            .await
            .is_err()
    );
    let next = act(
        &s,
        &p,
        edit(&p, "notes.txt", Some(source), "\n\tline two\nλ"),
    )
    .await?;
    assert_eq!(p.current, next.current);
    let updated = act(&s, &next, decision(&next)?).await?;
    let extracted = SourceTree::from_zip(&s.download(&id, "source").await?.bytes)?;
    assert_eq!(
        extracted.files()["notes.txt"],
        "\r\n\tline two\r\nλ".as_bytes()
    );
    assert_eq!(updated.checkpoints.len(), 3);
    assert_eq!(extracted.files()["binary.png"], raw.files()["binary.png"]);
    app.shutdown().await?;
    Ok(())
}
