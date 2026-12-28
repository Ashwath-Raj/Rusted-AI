use super::*;
use rusted_api::ProjectService;
use rusted_storage::{SqliteStorageConfig, SqliteTaskStore};
use rusted_types::project::*;
use rusted_workspace::project::SourceTree;

mod editing;

#[cfg(feature = "axum-server")]
mod http;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn runtime(cfg: &AppConfig) -> Test<ApplicationRuntime> {
    let store = SqliteTaskStore::connect(SqliteStorageConfig::new(
        &cfg.storage.database_path,
        &cfg.storage.artifact_dir,
    ))
    .await?;
    Ok(ApplicationRuntime::start_with_deps(
        cfg.clone(),
        Arc::new(MockInferenceEngine::new(
            test_inference_config(),
            "untrusted",
        )),
        Arc::new(FakeGuestClient::new()),
        StorageBundle::from_store(Arc::new(store)),
        false,
    )
    .await?)
}

fn sample() -> NewProject {
    NewProject {
        references: vec![],
        name: "Studio".into(),
        grant: None,
        conversation: Conversation::default(),
        brief: Brief {
            objective: "Prepare a sample".into(),
            dossier: "Only use this fixture.".into(),
            criteria: vec!["contains notes.txt | line two".into()],
            checks: vec![],
            mode: Reasoning::Local,
            limits: Budgets::default(),
            scope: vec![],
        },
    }
}

async fn get(s: &ComposedTaskService, id: &str) -> Test<Project> {
    Ok(s.view(Some(id), ProjectQuery::default())
        .await?
        .selected
        .ok_or("missing project")?)
}

async fn act(s: &Arc<ComposedTaskService>, p: &Project, command: ProjectAction) -> Test<Project> {
    s.clone().act(p.id.clone(), p.revision, command).await?;
    get(s, &p.id).await
}

fn decision(p: &Project) -> Test<ProjectAction> {
    Ok(ProjectAction::Approve {
        approval_id: p
            .pending
            .as_ref()
            .ok_or("missing review")?
            .request
            .approval_id
            .clone(),
    })
}

fn upload(p: &Project, name: &str, data: Vec<u8>) -> ProjectAction {
    ProjectAction::Import {
        base: p.current.tree.clone(),
        name: name.into(),
        bytes: data,
        replace: false,
        path: None,
    }
}

#[tokio::test]
async fn sys_001_002_007_012_pat_008_009_010_and_dev_010_restart_review_rollback_export() -> Test {
    let dir = TempDirGuard::new("eng")?;
    let cfg = test_config(dir.path());
    let first = runtime(&cfg).await?;
    let s = first.service();
    let id = s.clone().create(sample()).await?;
    let initial = get(&s, &id).await?;
    let empty = s.view(Some(&id), ProjectQuery::default()).await?;
    assert!(!rusted_ui::render_project(empty, "test").contains("Source ZIP"));
    let zip = SourceTree::validated(BTreeMap::from([(
        "notes.txt".to_owned(),
        b"line one\n".to_vec(),
    )]))?
    .to_zip()?;
    let candidate = act(&s, &initial, upload(&initial, "base.zip", zip.clone())).await?;
    assert!(candidate.current.files.is_empty());
    assert_eq!(candidate.changes[0].kind, ChangeKind::Base);
    first.shutdown().await?;
    drop(first);
    drop(s);
    let second = runtime(&cfg).await?;
    let s = second.service();
    let pending = get(&s, &id).await?;
    assert_eq!(candidate, pending);
    let updated = act(&s, &pending, decision(&pending)?).await?;
    assert!(act(&s, &pending, decision(&pending)?).await.is_err());
    let failed = act(&s, &updated, decision(&updated)?).await?;
    assert_eq!(failed.task.state, TaskState::Failed);
    assert_eq!(failed.reports[0].findings[0].passed, Some(false));
    assert!(
        act(&s, &failed, upload(&failed, "base.zip", zip))
            .await
            .is_err()
    );
    let patch = b"--- a/notes.txt\n+++ b/notes.txt\n@@ -1 +1,2 @@\n line one\n+line two\n".to_vec();
    let change = act(&s, &failed, upload(&failed, "feature.patch", patch)).await?;
    let step = act(&s, &change, decision(&change)?).await?;
    let verified = act(&s, &step, decision(&step)?).await?;
    assert_eq!(verified.task.state, TaskState::Completed);
    assert_eq!(verified.history.len(), 1);
    assert_eq!(verified.history[0], failed.task);
    assert_eq!(verified.checkpoints.len(), 3);
    let query = |run| ProjectQuery {
        page_only: true,
        tab: Some("checks".into()),
        run,
        ..ProjectQuery::default()
    };
    let checks = s.view(Some(&id), query(None)).await?;
    let latest = rusted_ui::render_project(checks.clone(), "test");
    assert!(latest.contains("Run 2 ·") && !latest.contains("Run 1 ·"));
    assert!(latest.contains(&format!("/download/source-r{}", verified.revision)));
    let revision = verified.revision;
    let summary = String::from_utf8(
        s.download(&id, &format!("summary-r{revision}"))
            .await?
            .bytes,
    )?;
    let (current, prior) = summary
        .split_once("Other runs for this brief")
        .ok_or("missing failed run")?;
    assert!(current.contains("[PASS] contains notes.txt"));
    assert!(prior.contains("Run 1 ") && prior.contains("0 passed   1 failed"));
    assert!(!prior.contains("Run 2 ") && prior.contains("No guest Git dry run recorded."));
    let mut different = verified.clone();
    different.task.brief.objective = "Unrelated objective".into();
    assert!(!different.report_matches_brief(&different.reports[0]));
    let mut with_voice = checks.clone();
    with_voice.spoken_summary = Some("Spoken verification".into());
    let ready = rusted_ui::render_project(with_voice.clone(), "test");
    assert!(ready.contains("Run 2 summary") && ready.contains("/play#spoken-summary"));
    assert!(!ready.contains("<audio"));
    with_voice.playback = Some(b"RIFF....WAVE......".to_vec());
    with_voice
        .selected
        .as_mut()
        .ok_or("missing project")?
        .reports[1]
        .screenshot = Some("a".repeat(64));
    let playing = rusted_ui::render_project(with_voice.clone(), "test");
    assert!(playing.contains("<audio") && playing.contains("Spoken verification"));
    assert!(playing.contains("data:audio/wav;base64,UklGRi4uLi5XQVZFLi4uLi4u"));
    assert!(playing.contains("Close player") && !playing.contains("Listen · Kokoro"));
    assert!(playing.contains("pr-capture") && playing.contains("Close guest screenshot"));
    assert!(!playing.contains(r#"target="_blank""#));
    assert!(serde_json::to_value(&with_voice)?.get("playback").is_none());
    for run in [0, 1, 3] {
        with_voice.run = Some(run);
        let html = rusted_ui::render_project(with_voice.clone(), "test");
        assert!(!html.contains("Spoken verification") && !html.contains("<audio"));
        if run == 1 {
            assert!(!html.contains("pr-capture"));
        }
    }
    let mut long_history = checks;
    let prior = &mut long_history
        .selected
        .as_mut()
        .ok_or("missing project")?
        .reports[0];
    prior.findings[0].evidence = "old evidence <&> ".repeat(4096);
    assert_eq!(rusted_ui::render_project(long_history, "test"), latest);
    let old = s.view(Some(&id), query(Some(1))).await?;
    assert_eq!(old.selected.as_ref().map(|p| p.reports.len()), Some(2));
    let first_check = rusted_ui::render_project(old, "test");
    assert!(first_check.contains("Run 1 ·") && !first_check.contains("Run 2 ·"));
    assert!(
        first_check.contains("Earlier evidence")
            && first_check.contains("Return to current checks")
    );
    let wrong = s.view(Some(&id), query(Some(0))).await?;
    assert!(rusted_ui::render_project(wrong, "test").contains("run is unavailable"));
    let archive = s.download(&id, "source").await?;
    assert_eq!(
        SourceTree::from_zip(&archive.bytes)?.files()["notes.txt"],
        b"line one\nline two\n"
    );
    let restore = act(
        &s,
        &verified,
        ProjectAction::Restore {
            tree: failed.current.tree.clone(),
        },
    )
    .await?;
    let restored = act(&s, &restore, decision(&restore)?).await?;
    assert_eq!(restored.current.tree, failed.current.tree);
    for what in ["source", "handoff", "summary", "report", "export"] {
        let stale = s.download(&id, &format!("{what}-r{revision}")).await;
        assert!(
            matches!(stale, Err(ApiError::Conflict { .. })),
            "{what} must match the displayed revision"
        );
    }
    let cancelled = act(&s, &restored, ProjectAction::Cancel).await?;
    let log = s.storage.projects.project_events(&id).await?;
    assert_eq!(log.len() as u64, cancelled.revision);
    let scope = &pending.pending.as_ref().ok_or("missing review")?.request;
    let review_id = &scope.approval_id;
    assert_eq!(log[1].request.as_ref(), Some(scope));
    assert_eq!(
        log[2].review,
        Some(ReviewUpdate::Approved(review_id.clone()))
    );
    assert_eq!(log[2].tree.as_ref(), Some(&initial.current.tree));
    assert_eq!(
        log[3].review,
        Some(ReviewUpdate::Recorded(review_id.clone()))
    );
    assert_eq!(log[3].tree.as_ref(), Some(&updated.current.tree));
    assert_eq!(
        log[3].request.as_ref(),
        updated.pending.as_ref().map(|r| &r.request)
    );
    let last = restored.pending.as_ref().ok_or("missing last review")?;
    assert_eq!(
        log.last().and_then(|e| e.review.clone()),
        Some(ReviewUpdate::Cancelled(last.request.approval_id.clone()))
    );
    let report: serde_json::Value =
        serde_json::from_slice(&s.download(&id, "report").await?.bytes)?;
    assert_eq!(
        report["events"][1]["request"]["arguments"],
        serde_json::to_value(&scope.arguments)?
    );
    assert_eq!(report["events"][2]["review"]["approval_id"], *review_id);
    assert_eq!(report["events"][2]["review"]["status"], "approved");
    assert_eq!(report["events"][3]["review"]["status"], "recorded");
    // Existing event rows are readable without inventing pre-upgrade approvals.
    let mut legacy = report["events"][2].clone();
    let legacy_fields = legacy.as_object_mut().ok_or("missing event")?;
    for name in ["request", "tree", "review"] {
        legacy_fields.remove(name);
    }
    let legacy_event = serde_json::from_value::<ProjectEvent>(legacy)?;
    assert_eq!(legacy_event.review, None);
    assert_eq!(legacy_event.tree, None);
    assert!(
        log.iter()
            .enumerate()
            .all(|(i, e)| e.revision == i as u64 + 1)
    );
    let tail = s.storage.projects.event_window(&id, 6, 3).await?;
    assert_eq!(tail, log[3..6]);
    let query = |tab: &str| ProjectQuery {
        tab: Some(tab.into()),
        page_only: true,
        ..ProjectQuery::default()
    };
    let overview = s.view(Some(&id), query("overview")).await?;
    assert_eq!(overview.events, log[log.len() - 3..]);
    assert!(overview.handoff.is_empty());
    assert_eq!(s.view(Some(&id), query("history")).await?.events, log);
    let mut cursor = query("history");
    cursor.through = Some(4);
    assert_eq!(s.view(Some(&id), cursor.clone()).await?.events, log[..4]);
    cursor.page_only = false;
    assert_eq!(s.view(Some(&id), cursor).await?.events, log);
    let handoff = s.view(Some(&id), query("handoff")).await?;
    assert!(!handoff.handoff.is_empty());
    assert!(handoff.events.is_empty());
    let handoff_text = s
        .download(&id, &format!("handoff-r{}", cancelled.revision))
        .await?;
    assert_eq!(handoff_text.bytes, handoff.handoff.as_bytes());
    assert!(handoff_text.filename.ends_with("-handoff.txt"));
    let handoff_page = rusted_ui::render_project(handoff, "test");
    assert!(handoff_page.contains("Save handoff") && !handoff_page.contains("/download/report"));
    assert!(s.download(&id, "export").await?.bytes.starts_with(b"PK"));
    let other = s.clone().create(sample()).await?;
    assert!(s.download(&other, &verified.current.archive).await.is_err());
    let delete = act(&s, &cancelled, ProjectAction::Delete).await?;
    s.clone()
        .act(id.clone(), delete.revision, decision(&delete)?)
        .await?;
    assert!(s.storage.projects.project(&id).await?.is_none());
    assert!(
        !cfg.storage
            .artifact_dir
            .join("projects-v2")
            .join(&id)
            .exists()
    );
    assert!(s.storage.projects.project(&other).await?.is_some());
    second.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn dev_002_015_020_copyback_rechecks_host_preserves_edits() -> Test {
    let dir = TempDirGuard::new("host")?;
    let mut cfg = test_config(dir.path());
    let host = dir.path().join("fixture");
    std::fs::create_dir_all(host.join(".git"))?;
    std::fs::write(host.join("README.md"), "Instructions")?;
    std::fs::write(host.join("notes.txt"), "old")?;
    std::fs::write(host.join("personal.txt"), "untracked")?;
    cfg.workspace
        .grants
        .push(crate::config::WorkspaceGrantConfig {
            grant_id: "fixture".into(),
            host_path: host.clone(),
            mode: WorkspaceAccessMode::ReadWriteStaged,
            include_globs: vec![],
            exclude_globs: vec![],
        });
    let runtime = runtime(&cfg).await?;
    let s = runtime.service();
    let id = s
        .clone()
        .create(NewProject {
            grant: Some("fixture".into()),
            ..sample()
        })
        .await?;
    let p = get(&s, &id).await?;
    assert!(p.current.inspect.contains(&"README.md".into()));
    let review = act(&s, &p, upload(&p, "notes.txt", b"line two".to_vec())).await?;
    let preview_zip = &review
        .changes
        .last()
        .ok_or("missing candidate")?
        .result
        .archive;
    let candidate = s.download(&id, preview_zip).await?;
    assert!(candidate.filename.ends_with(".zip") && candidate.bytes.starts_with(b"PK"));
    let check = act(&s, &review, decision(&review)?).await?;
    let verified = act(&s, &check, decision(&check)?).await?;
    assert_eq!(std::fs::read(host.join("notes.txt"))?, b"old");
    let history = format!("changes-r{}", verified.revision);
    let from_intake = s.download(&id, &history).await?.bytes;
    assert!(String::from_utf8_lossy(&from_intake).contains("-old"));
    let transfer = act(&s, &verified, ProjectAction::CopyBack).await?;
    assert!(s.download(&id, &history).await.is_err());
    let approved = format!("transfer-r{}", transfer.revision);
    assert_eq!(s.download(&id, &approved).await?.bytes, from_intake);
    let copied = act(&s, &transfer, decision(&transfer)?).await?;
    assert!(s.download(&id, &approved).await.is_err());
    assert_eq!(std::fs::read(host.join("notes.txt"))?, b"line two");
    let review = act(
        &s,
        &copied,
        upload(&copied, "notes.txt", b"line two plus".to_vec()),
    )
    .await?;
    let check = act(&s, &review, decision(&review)?).await?;
    let ok = act(&s, &check, decision(&check)?).await?;
    let transfer = act(&s, &ok, ProjectAction::CopyBack).await?;
    let extra = s
        .download(&id, &format!("transfer-r{}", transfer.revision))
        .await?;
    let full = s
        .download(&id, &format!("changes-r{}", transfer.revision))
        .await?;
    assert!(String::from_utf8_lossy(&extra.bytes).contains("-line two"));
    assert!(String::from_utf8_lossy(&full.bytes).contains("-old"));
    std::fs::write(host.join("notes.txt"), "My local edit")?;
    assert!(act(&s, &transfer, decision(&transfer)?).await.is_err());
    assert_eq!(std::fs::read(host.join("notes.txt"))?, b"My local edit");
    assert_eq!(std::fs::read(host.join("personal.txt"))?, b"untracked");
    runtime.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn loc_002_offline_objective_preserves_the_linked_chat_and_prevents_send() -> Test {
    let dir = TempDirGuard::new("local-channel")?;
    let runtime = runtime(&test_config(dir.path())).await?;
    let s = runtime.service();
    let mut connected = sample();
    connected.brief.mode = Reasoning::ChatGptWeb;
    let original = Conversation {
        signed_out: None,
        account: "Studio".into(),
        url: "https://chatgpt.com/c/first".into(),
        profile: "workspace".into(),
    };
    connected.conversation = original.clone();
    let id = s.clone().create(connected).await?;
    let first = get(&s, &id).await?;
    let local = act(
        &s,
        &first,
        ProjectAction::Continue {
            brief: sample().brief,
            conversation: Conversation {
                url: "https://chatgpt.com/c/second".into(),
                ..original.clone()
            },
        },
    )
    .await?;
    assert_eq!(local.conversation, original);
    assert_eq!(local.task.brief.mode, Reasoning::Local);
    assert!(
        act(
            &s,
            &local,
            ProjectAction::Send {
                context: Default::default(),
                references: vec![],
            }
        )
        .await
        .is_err()
    );
    let reopened = get(&s, &id).await?;
    assert!(reopened.pending.is_none() && reopened.turns.is_empty());
    assert_eq!(reopened.conversation, original);
    runtime.shutdown().await?;
    Ok(())
}

#[test]
fn dev_001_invalid_brief_identifies_the_field_without_echoing_its_value() {
    let reject = |brief: &Brief, reason: &str| {
        let result = rusted_agent::project::validate_brief(brief, &Conversation::default());
        assert!(result.is_err_and(|error| {
            let message = error.to_string();
            message.contains(reason) && !message.contains("private-example")
        }));
    };
    let mut brief = sample().brief;
    brief.criteria.push("private-example".repeat(40));
    reject(&brief, "criterion 2");
    brief.criteria = vec!["private-example".into(); 33];
    reject(&brief, "1 to 32");
    brief.criteria.truncate(1);
    brief.scope = vec!["src/".into(), "../private-example".into()];
    reject(&brief, "path 2");
    brief.scope.clear();
    brief.limits.commands = 1;
    brief.checks = vec![Recipe::MakeTest, Recipe::Preview];
    reject(&brief, "Run limits");
}

#[tokio::test]
async fn web_001_003_010_signed_out_profiles_are_explicit_private_and_project_bound() -> Test {
    let dir = TempDirGuard::new("signed-out")?;
    let cfg = test_config(dir.path());
    let app = runtime(&cfg).await?;
    let s = app.service();
    let mut input = sample();
    input.brief.mode = Reasoning::ChatGptWeb;
    assert!(s.clone().create(input.clone()).await.is_err());
    input.conversation.signed_out = Some(Default::default());
    let id = s.clone().create(input.clone()).await?;
    let a = get(&s, &id).await?;
    let other = s.clone().create(input.clone()).await?;
    let b = get(&s, &other).await?;
    assert!(a.conversation.valid_access());
    assert!(!a.conversation.same_browser(&b.conversation));
    assert!(act(&s, &a, ProjectAction::SignIn).await.is_err());
    let resume = |conversation: Conversation| ProjectAction::Continue {
        brief: input.brief.clone(),
        conversation,
    };
    assert!(act(&s, &a, resume(b.conversation.clone())).await.is_err());
    let mut tampered = a.conversation.clone();
    tampered.signed_out = Some(SignedOutChat {
        previous: Some(Box::new(VisibleExchange {
            location: None,
            prompt: "a".repeat(64),
            response: "b".repeat(64),
        })),
    });
    assert!(act(&s, &a, resume(tampered)).await.is_err());
    let next = act(&s, &a, resume(a.conversation.clone())).await?;
    assert_eq!(next.conversation, a.conversation);
    let fresh = act(&s, &next, resume(input.conversation.clone())).await?;
    assert!(!fresh.conversation.same_browser(&next.conversation));
    input.conversation = a.conversation;
    assert!(s.clone().create(input).await.is_err());
    let review = act(
        &s,
        &fresh,
        ProjectAction::Send {
            context: Default::default(),
            references: vec![],
        },
    )
    .await?;
    assert!(
        matches!(&review.pending.as_ref().ok_or("no review")?.operation,
        Operation::Browser{destination, manual:false,..} if destination == &fresh.conversation)
    );
    let view = s
        .view(
            Some(&id),
            ProjectQuery {
                tab: Some("handoff".into()),
                ..Default::default()
            },
        )
        .await?;
    let html = rusted_ui::render_project(view, "csrf");
    assert!(html.contains("Without sign-in"));
    assert!(!html.contains("Private sign-in"));
    app.shutdown().await?;
    let app = runtime(&cfg).await?;
    let restored = get(&app.service(), &id).await?;
    assert_eq!(restored.conversation, fresh.conversation);
    assert!(restored.turns.is_empty());
    app.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn web_013_014_offline_brief_never_implicitly_includes_files_or_retries() -> Test {
    let dir = TempDirGuard::new("handoff")?;
    let runtime = runtime(&test_config(dir.path())).await?;
    let s = runtime.service();
    let mut new = sample();
    new.brief.checks = vec![Recipe::MakeTest, Recipe::Preview];
    new.brief.mode = Reasoning::ChatGptWeb;
    new.conversation = Conversation {
        signed_out: None,
        account: "Studio".into(),
        url: "https://chatgpt.com/c/test".into(),
        profile: "studio".into(),
    };
    let id = s.clone().create(new).await?;
    let p = get(&s, &id).await?;
    let p = act(
        &s,
        &p,
        ProjectAction::Reference {
            name: "context.md".into(),
            bytes: b"My private document".to_vec(),
        },
    )
    .await?;
    let send = act(
        &s,
        &p,
        ProjectAction::Send {
            context: Default::default(),
            references: vec![],
        },
    )
    .await?;
    let view = s.view(Some(&id), ProjectQuery::default()).await?;
    assert!(!view.handoff.contains("private document"));
    for ready in [false, true] {
        let mut review = view.clone();
        review.tab = "handoff".into();
        review.vm_ready = ready;
        let html = rusted_ui::render_project(review, "test");
        assert_eq!(html.matches("exact filename").count(), 1);
        assert!(html.contains("No website activity recorded yet"));
        assert!(html.contains("Save summary"));
        assert!(html.contains("/download/summary-r") && !html.contains("/download/report"));
        let approve = html
            .split_once("value=\"approve\"")
            .and_then(|(_, tag)| tag.split_once('>'))
            .ok_or("missing approval control")?
            .0;
        assert_eq!(approve.contains("disabled"), !ready);
        assert_eq!(
            html.contains("Guest offline. Start the guest to approve"),
            !ready
        );
        assert_eq!(html.contains("name=\"watch\""), ready);
        assert!(html.contains("Expires ") && html.contains(" UTC"));
        assert!(!html.contains("Expires in "));
    }
    for manual in [false, true] {
        let mut active = view.clone();
        active.vm_ready = true;
        active.guest_internet = GuestInternet::Requested;
        let selected = active.selected.as_mut().ok_or("no active project")?;
        selected.task.state = TaskState::Executing;
        let mut claim = selected.pending.take().ok_or("no review")?;
        let Operation::Browser {
            manual: mode,
            wait_secs,
            prompt,
            ..
        } = &mut claim.operation
        else {
            return Err("not a website action".into());
        };
        *mode = manual;
        *wait_secs = if manual { 300 } else { 125 };
        if manual {
            *prompt = None;
        }
        selected.in_flight = Some(claim);
        let html = rusted_ui::render_project(active, "test");
        assert!(html.contains(if manual {
            "Guest internet · up to 5 min"
        } else {
            "Guest internet · up to 125 s"
        }));
        assert_eq!(html.contains("End network access"), manual);
        assert!(html.contains("Follow progress"));
    }
    let mut expired = view.clone();
    expired
        .selected
        .as_mut()
        .and_then(|p| p.pending.as_mut())
        .ok_or("missing pending decision")?
        .request
        .expires_at_epoch_secs = 0;
    let html = rusted_ui::render_project(expired, "test");
    assert!(html.contains("Dismiss expired review"));
    assert!(!html.contains("value=\"approve\""));
    assert!(!html.contains("Start the guest to approve"));
    assert!(view.handoff.contains("make test (offline)"));
    assert!(view.handoff.contains("index.html"));
    assert!(view.handoff.contains("exact filename"));
    assert!(view.handoff.contains(&format!(
        "Download limit {} bytes",
        send.remaining_download()
    )));
    assert!(
        matches!(&send.pending.as_ref().ok_or("missing approval")?.operation,Operation::Browser{references,..} if references.is_empty())
    );
    let blocked = act(&s, &send, decision(&send)?).await?;
    assert_eq!(blocked.task.state, TaskState::Blocked);
    assert_eq!(blocked.task.spent.turns, 0);
    assert!(blocked.turns.is_empty());
    runtime.shutdown().await?;
    Ok(())
}

#[path = "projects/guest.rs"]
mod guest;

async fn settled(s: &Arc<ComposedTaskService>, p: &Project) -> Test<Project> {
    settled_within(s, p, Duration::from_secs(65)).await
}

async fn settled_within(
    s: &Arc<ComposedTaskService>,
    p: &Project,
    limit: Duration,
) -> Test<Project> {
    let mut state = act(s, p, decision(p)?).await?;
    let deadline = tokio::time::Instant::now() + limit;
    while state.in_flight.is_some() {
        if tokio::time::Instant::now() >= deadline {
            return Err("project did not settle".into());
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
        state = get(s, &p.id).await?;
    }
    Ok(state)
}

// Persist the claim and intentionally withhold the final SQLite write. This
// simulates loss of the process between dispatch and recording its receipt.
async fn durable_claim(
    s: &ComposedTaskService,
    p: &mut Project,
) -> Test<(String, AuthorizedToolCall)> {
    let approval = p
        .pending
        .as_ref()
        .ok_or("no review")?
        .request
        .approval_id
        .clone();
    let auth =
        rusted_agent::project::claim(p, &s.build_policy_context(None), &approval, epoch_secs())?;
    if matches!(
        p.in_flight.as_ref().map(|intent| &intent.operation),
        Some(Operation::Browser { .. })
    ) {
        p.private_session = true;
    }
    p.revision += 1;
    let event = ProjectEvent {
        tree: Some(p.current.tree.clone()),
        request: None,
        review: Some(ReviewUpdate::Approved(approval.clone())),
        revision: p.revision,
        task_id: p.task.id.clone(),
        state: p.task.state,
        at: p.updated_at,
        kind: EvidenceKind::Approval,
        note: "Simulated process interruption after durable dispatch.".into(),
    };
    s.storage.projects.save_project(p, &event).await?;
    Ok((approval, auth))
}

async fn prepare_uncommitted_patch(
    cfg: &AppConfig,
    first: &ApplicationRuntime,
) -> Test<(Project, String)> {
    let s = first.service();
    let id = s.clone().create(sample()).await?;
    let p = get(&s, &id).await?;
    let base = act(&s, &p, upload(&p, "notes.txt", b"line one\n".to_vec())).await?;
    let checked = settled(&s, &base).await?;
    let original = settled(&s, &checked).await?;
    assert_eq!(original.task.state, TaskState::Failed);
    let patch = b"--- a/notes.txt\n+++ b/notes.txt\n@@ -1 +1,2 @@\n line one\n+line two\n";
    let mut candidate = act(
        &s,
        &original,
        upload(&original, "repair.diff", patch.to_vec()),
    )
    .await?;
    let (approval, auth) = durable_claim(&s, &mut candidate).await?;
    let vault = rusted_workspace::project::ProjectVault::open(&cfg.storage.artifact_dir, &id)?;
    vault.accept(&mut candidate, auth)?;
    assert_ne!(candidate.current, original.current);
    assert_eq!(
        vault.source(&candidate.current)?.files()["notes.txt"],
        b"line one\nline two\n"
    );
    Ok((original, approval))
}

async fn verify_interrupted_patch(cfg: &AppConfig, original: Project, approval: String) -> Test {
    let id = original.id.clone();
    let second = runtime(cfg).await?;
    let s = second.service();
    let after = get(&s, &id).await?;
    let vault = rusted_workspace::project::ProjectVault::open(&cfg.storage.artifact_dir, &id)?;
    assert_eq!(after.current, original.current);
    assert_eq!(after.checkpoints, original.checkpoints);
    assert_eq!(after.changes.last().and_then(|c| c.accepted), Some(false));
    assert!(after.uncertain.is_none() && after.in_flight.is_none() && after.pending.is_none());
    assert_eq!(
        vault.source(&after.current)?.files()["notes.txt"],
        b"line one\n"
    );
    assert_eq!(after.task.state, TaskState::Failed);
    let events = s.storage.projects.project_events(&id).await?;
    assert_eq!(
        events.last().and_then(|e| e.review.as_ref()),
        Some(&ReviewUpdate::Interrupted(approval.clone()))
    );
    assert!(
        act(
            &s,
            &after,
            ProjectAction::Approve {
                approval_id: approval
            }
        )
        .await
        .is_err()
    );
    second.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn sys_003_recover_after_patch_verification_before_state_commit() -> Test {
    let dir = TempDirGuard::new("v2-apply-stop")?;
    let cfg = test_config(dir.path());
    let first = runtime(&cfg).await?;
    let (original, approval) = prepare_uncommitted_patch(&cfg, &first).await?;
    first.shutdown().await?;
    drop(first);
    verify_interrupted_patch(&cfg, original, approval).await
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn sys_003_process_exit_between_patch_verification_and_commit() -> Test {
    use std::os::unix::process::ExitStatusExt;

    const CHILD: &str = "RUSTED_V2_TEST_PATCH_CONTROLLER";
    if let Some(parent) = std::env::var_os(CHILD) {
        assert_eq!(std::env::current_dir()?, PathBuf::from(parent));
        let root = std::env::current_dir()?.join("controller");
        std::fs::create_dir(&root)?;
        let cfg = test_config(&root);
        let first = runtime(&cfg).await?;
        let expected = prepare_uncommitted_patch(&cfg, &first).await?;
        let tmp = root.join("verified.tmp");
        std::fs::write(&tmp, serde_json::to_vec(&expected)?)?;
        std::fs::rename(tmp, root.join("verified"))?;
        // The parent interrupts this process with SQLite still open. The new
        // bytes exist in the vault but only the claim is committed.
        tokio::time::sleep(Duration::from_secs(40)).await;
        drop(first);
        return Err("uninterrupted controller".into());
    }
    let dir = TempDirGuard::new("patch-interruption")?;
    let parent = dir.path().canonicalize()?;
    let root = parent.join("controller");
    let mut child = tokio::process::Command::new(std::env::current_exe()?)
        .args(["--exact","orchestrator::tests::projects::sys_003_process_exit_between_patch_verification_and_commit","--nocapture"])
        .current_dir(&parent)
        .env(CHILD, &parent)
        .kill_on_drop(true)
        .spawn()?;
    let marker = root.join("verified");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !marker.exists() {
        assert!(
            child.try_wait()?.is_none(),
            "controller stopped before verification"
        );
        assert!(
            Instant::now() < deadline,
            "controller did not reach verification"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    child.kill().await?;
    assert_eq!(child.wait().await?.signal(), Some(9));
    let (original, approval) = serde_json::from_slice(&std::fs::read(&marker)?)?;
    verify_interrupted_patch(&test_config(&root), original, approval).await
}

#[tokio::test]
async fn web_008_sys_005_interrupted_send_survives_manual_reconciliation() -> Test {
    let dir = TempDirGuard::new("web-crash")?;
    let cfg = test_config(dir.path());
    let first = runtime(&cfg).await?;
    let s = first.service();
    let mut new = sample();
    new.brief.mode = Reasoning::ChatGptWeb;
    new.brief.limits.download_bytes = 2 * 1024 * 1024;
    new.conversation = Conversation {
        signed_out: None,
        profile: "studio".into(),
        account: "Atlas".into(),
        url: String::new(),
    };
    let id = s.clone().create(new).await?;
    let p = get(&s, &id).await?;
    let mut p = act(
        &s,
        &p,
        ProjectAction::Send {
            context: Default::default(),
            references: vec![],
        },
    )
    .await?;
    let (approval, _auth) = durable_claim(&s, &mut p).await?;
    first.shutdown().await?;
    drop(s);
    drop(first);
    let second = runtime(&cfg).await?;
    let s = second.service();
    let interrupted = get(&s, &id).await?;
    assert_eq!(interrupted.task.state, TaskState::Failed);
    assert!(interrupted.uncertain.is_some() && interrupted.private_session);
    assert!(interrupted.task.spent.runtime_secs > 0);
    assert_eq!(interrupted.task.spent.download_bytes, 2 * 1024 * 1024);
    assert_eq!(interrupted.turns.len(), 1);
    assert_eq!(interrupted.turns[0].approval_id, approval);
    assert!(interrupted.turns[0].submitted);
    assert_eq!(interrupted.turns[0].approved_bytes, Some(2 * 1024 * 1024));
    assert_eq!(interrupted.remaining_download(), 0);
    // The original claim is reconciled as uncertain. Only the private-session
    // marker remains to protect the desktop through a further restart.
    assert!(interrupted.in_flight.is_none() && interrupted.pending.is_none());
    assert_eq!(
        s.storage.projects.recovery_ids().await?,
        std::slice::from_ref(&id)
    );
    second.shutdown().await?;
    drop(s);
    drop(second);
    let third = runtime(&cfg).await?;
    let s = third.service();
    assert!(s.private_guest.load(Ordering::Acquire));
    assert_eq!(get(&s, &id).await?.revision, interrupted.revision);
    assert_ne!(
        rusted_agent::project::handoff(&interrupted),
        rusted_agent::project::handoff(&p)
    );
    assert_eq!(interrupted.turns[0].status, BrowserStatus::Uncertain);
    assert!(
        act(
            &s,
            &interrupted,
            ProjectAction::Send {
                context: Default::default(),
                references: vec![]
            }
        )
        .await
        .is_err()
    );
    let sign_in = act(&s, &interrupted, ProjectAction::SignIn).await?;
    let login_review = sign_in.pending.as_ref().ok_or("missing sign-in review")?;
    assert!(matches!(&login_review.operation, Operation::Browser{
        manual:true, prompt:None, retrieve:None, max_bytes:0, references, ..
    } if references.is_empty()));
    let still_uncertain = act(
        &s,
        &sign_in,
        ProjectAction::Reject {
            approval_id: login_review.request.approval_id.clone(),
        },
    )
    .await?;
    assert_eq!(still_uncertain.uncertain, interrupted.uncertain);
    let inspect = act(&s, &still_uncertain, ProjectAction::Observe).await?;
    let inspect_claim = inspect.pending.as_ref().ok_or("missing recovery review")?;
    assert!(
        matches!(&inspect_claim.operation,Operation::Browser{prior:Some((_,prompt)),prompt:None,retrieve:None,max_bytes:0,..}
        if prompt==&interrupted.turns[0].prompt)
    );
    let rejected = act(
        &s,
        &inspect,
        ProjectAction::Reject {
            approval_id: inspect_claim.request.approval_id.clone(),
        },
    )
    .await?;
    let reconciled = act(
        &s,
        &rejected,
        ProjectAction::Reconcile {
            observation: "Checked the visible chat manually.".into(),
        },
    )
    .await?;
    assert!(reconciled.uncertain.is_none());
    let duplicate = s
        .clone()
        .act(
            reconciled.id.clone(),
            reconciled.revision,
            ProjectAction::Send {
                context: Default::default(),
                references: vec![],
            },
        )
        .await;
    assert!(
        matches!(duplicate, Err(ApiError::Conflict { message }) if message.contains("already attempted"))
    );
    assert!(s.private_guest.load(Ordering::Acquire));
    act(&s, &reconciled, ProjectAction::ReleaseBrowser).await?;
    assert!(!s.private_guest.load(Ordering::Acquire));
    assert!(s.storage.projects.recovery_ids().await?.is_empty());
    third.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn dev_007_017_repeated_failure_keeps_evidence_when_repair_would_duplicate() -> Test {
    repeated_failure(false, false).await
}

#[tokio::test]
async fn web_008_block_repeated_repair_after_handoff_format_change() -> Test {
    repeated_failure(true, false).await
}

#[tokio::test]
async fn web_008_block_duplicate_signed_out_send_after_text_format_change() -> Test {
    repeated_failure(true, true).await
}

async fn repeated_failure(previous: bool, signed_out: bool) -> Test {
    let dir = TempDirGuard::new(if previous {
        "v2-repeat-legacy"
    } else {
        "v2-repeat-failure"
    })?;
    let cfg = test_config(dir.path());
    let first = runtime(&cfg).await?;
    let s = first.service();
    let mut new = sample();
    new.brief.mode = Reasoning::ChatGptWeb;
    new.conversation = if signed_out {
        Conversation {
            signed_out: Some(SignedOutChat::default()),
            ..Default::default()
        }
    } else {
        Conversation {
            signed_out: None,
            profile: "studio".into(),
            account: "Atlas".into(),
            url: String::new(),
        }
    };
    let id = s.clone().create(new).await?;
    let p = get(&s, &id).await?;
    let change = act(&s, &p, upload(&p, "notes.txt", b"line one\n".to_vec())).await?;
    let check = settled(&s, &change).await?;
    let mut repair = settled(&s, &check).await?;
    assert_eq!(repair.reports.len(), 1);
    let repair_prompt = rusted_agent::project::handoff(&repair);
    assert!(repair_prompt.contains("[FAIL] Criterion 1"));
    assert_eq!(
        repair_prompt.contains("If downloads are unavailable"),
        signed_out
    );
    assert!(matches!(
        repair.pending.as_ref().map(|c| &c.operation),
        Some(Operation::Browser {
            prompt: Some(_),
            ..
        })
    ));
    durable_claim(&s, &mut repair).await?;
    first.shutdown().await?;
    drop((first, s));
    let second = runtime(&cfg).await?;
    let s = second.service();
    let interrupted = get(&s, &id).await?;
    let observed = act(
        &s,
        &interrupted,
        ProjectAction::Reconcile {
            observation: "Checked the visible chat manually.".into(),
        },
    )
    .await?;
    let observed = if previous {
        // Model a database from the earlier preview with its exact prompt
        // hash and size ceiling. A rendering change cannot grant a new turn.
        let mut old = observed;
        let limit = old.turns[0].approved_bytes.ok_or("missing ceiling")?;
        let prompt = if signed_out {
            rusted_agent::project::download_only_handoff(&old, limit)
        } else {
            rusted_agent::project::previous_handoff(&old, limit)
        };
        let vault = rusted_workspace::project::ProjectVault::open(&cfg.storage.artifact_dir, &id)?;
        let hash = vault.put(prompt.as_bytes())?;
        assert_ne!(old.turns[0].prompt, hash);
        old.turns[0].prompt = hash;
        old.revision += 1;
        let event = ProjectEvent {
            tree: Some(old.current.tree.clone()),
            request: None,
            review: None,
            revision: old.revision,
            task_id: old.task.id.clone(),
            state: old.task.state,
            at: old.updated_at,
            kind: EvidenceKind::Observation,
            note: "Earlier review format".into(),
        };
        s.storage.projects.save_project(&old, &event).await?;
        old
    } else {
        observed
    };
    let again = act(&s, &observed, ProjectAction::Check).await?;
    let blocked = settled(&s, &again).await?;
    assert_eq!(
        blocked.task.state,
        TaskState::Blocked,
        "{}",
        blocked.task.note
    );
    assert!(blocked.task.note.contains("already attempted"));
    assert_eq!(blocked.reports.len(), 2);
    assert_eq!(blocked.reports[1].findings[0].passed, Some(false));
    assert_eq!(blocked.turns.len(), 1);
    assert_eq!(blocked.task.spent.turns, 1);
    assert!(
        blocked.pending.is_none() && blocked.in_flight.is_none() && blocked.uncertain.is_none()
    );
    second.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn sys_012_revision_failure_preserves_vault_and_cleanup_resumes_after_commit() -> Test {
    let dir = TempDirGuard::new("cleanup")?;
    let cfg = test_config(dir.path());
    let first = runtime(&cfg).await?;
    let s = first.service();
    let id = s.clone().create(sample()).await?;
    let other = s.clone().create(sample()).await?;
    let p = get(&s, &id).await?;
    assert!(
        s.storage
            .projects
            .delete_project(&id, p.revision + 1)
            .await
            .is_err()
    );
    assert!(s.storage.projects.cleanup_queue().await?.is_empty());
    assert!(s.download(&id, "source").await?.bytes.starts_with(b"PK"));
    let pending = act(&s, &p, ProjectAction::Delete).await?;
    s.storage
        .projects
        .delete_project(&id, pending.revision)
        .await?;
    assert_eq!(
        s.storage.projects.cleanup_queue().await?,
        std::slice::from_ref(&id)
    );
    assert!(s.storage.projects.project_events(&id).await?.is_empty());
    let root = cfg.storage.artifact_dir.join("projects-v2");
    assert!(root.join(&id).is_dir());
    first.shutdown().await?;
    drop(s);
    drop(first);
    let second = runtime(&cfg).await?;
    let s = second.service();
    assert!(s.storage.projects.cleanup_queue().await?.is_empty());
    assert!(!root.join(&id).exists() && root.join(&other).is_dir());
    assert!(s.download(&other, "source").await?.bytes.starts_with(b"PK"));
    second.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn loc_004_release_requires_idle_inference_and_preserves_the_objective() -> Test {
    let dir = TempDirGuard::new("manual-release")?;
    let mut cfg = test_config(dir.path());
    cfg.limits.max_concurrent_tasks = 3;
    cfg.inference.idle_unload_secs = 600;
    let rt = runtime(&cfg).await?;
    let s = rt.service();
    let id = s.clone().create(sample()).await?;
    let p = get(&s, &id).await?;
    let handoff = || ProjectQuery {
        tab: Some("handoff".into()),
        page_only: true,
        ..Default::default()
    };
    let unready = s.view(Some(&id), handoff()).await?;
    assert!(!rusted_ui::render_project(unready, "test").contains("release_model"));
    assert!(s.inference.load().await?.loaded);
    let html = rusted_ui::render_project(s.view(Some(&id), handoff()).await?, "test");
    assert!(html.contains("release_model"));
    assert!(html.contains("After 10 minutes"));

    // This models the gap between one task loading Gemma and submitting work.
    let task = s.concurrency_limiter.clone().acquire_owned().await?;
    assert!(act(&s, &p, ProjectAction::ReleaseModel).await.is_err());
    assert!(s.inference.status().loaded);
    assert_eq!(get(&s, &id).await?, p);
    drop(task);
    let released = act(&s, &p, ProjectAction::ReleaseModel).await?;
    assert!(!s.inference.status().loaded);
    assert_eq!(released.task, p.task);
    assert_eq!(released.current, p.current);
    assert!(
        act(&s, &released, ProjectAction::ReleaseModel)
            .await
            .is_err()
    );
    assert!(s.inference.load().await?.loaded);
    assert!(act(&s, &p, ProjectAction::ReleaseModel).await.is_err());
    let pending = act(
        &s,
        &released,
        ProjectAction::Consult(AdviceRequest {
            purpose: AdviceKind::Plan,
            question: "List two milestones.".into(),
            path: None,
        }),
    )
    .await?;
    assert!(pending.pending.is_some());
    assert!(
        act(&s, &pending, ProjectAction::ReleaseModel)
            .await
            .is_err()
    );
    assert_eq!(get(&s, &id).await?, pending);
    assert!(s.inference.status().loaded);
    let finished = act(&s, &pending, ProjectAction::Cancel).await?;
    let idle = act(&s, &finished, ProjectAction::ReleaseModel).await?;
    assert_eq!(idle.task, finished.task);
    assert!(!s.inference.status().loaded);
    rt.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn loc_001_mod_009_016_local_draft_is_untrusted_and_reviewer_bound() -> Test {
    let dir = TempDirGuard::new("local-model")?;
    let cfg = test_config(dir.path());
    let store = SqliteTaskStore::connect(SqliteStorageConfig::new(
        &cfg.storage.database_path,
        &cfg.storage.artifact_dir,
    ))
    .await?;
    let runtime = ApplicationRuntime::start_with_deps(
        cfg,
        Arc::new(MockInferenceEngine::new(
            test_inference_config(),
            "\x60\x60\x60text\nline two\n\x60\x60\x60",
        )),
        Arc::new(FakeGuestClient::new()),
        StorageBundle::from_store(Arc::new(store)),
        false,
    )
    .await?;
    let s = runtime.service();
    let mut project = sample();
    project.brief.dossier = "Practice notes. ".repeat(190);
    let id = s.clone().create(project).await?;
    let p = get(&s, &id).await?;
    let draft = |path: &str| {
        ProjectAction::Consult(AdviceRequest {
            purpose: AdviceKind::Draft,
            question: "Please draft the requested file.".into(),
            path: Some(path.into()),
        })
    };
    assert!(act(&s, &p, draft("../personal")).await.is_err());
    assert!(
        act(
            &s,
            &p,
            ProjectAction::Consult(AdviceRequest {
                purpose: AdviceKind::Vision,
                question: String::new(),
                path: None
            })
        )
        .await
        .is_err()
    );
    let review = act(&s, &p, draft("notes.txt")).await?;
    assert!(review.advice.is_empty());
    let response = settled(&s, &review).await?;
    assert_eq!(response.current, p.current, "{}", response.task.note);
    assert_eq!(response.advice.len(), 1, "{}", response.task.note);
    let trace = response.advice[0]
        .runtime
        .as_ref()
        .ok_or("missing runtime")?;
    let sample = trace
        .metrics
        .as_ref()
        .ok_or("missing local performance data")?;
    assert!(sample.free_vram_mib.is_none());
    assert!(
        sample.condensed_context,
        "The dossier exceeded the evidence cap."
    );
    if cfg!(target_os = "linux") {
        assert!(sample.rss_after_kib.is_some_and(|rss| rss > 0));
        assert!(sample.process_peak_kib.is_some_and(|peak| peak > 0));
    }
    let mut legacy = serde_json::to_value(trace)?;
    legacy
        .as_object_mut()
        .ok_or("missing trace")?
        .remove("metrics");
    assert!(
        serde_json::from_value::<LocalModelTrace>(legacy)?
            .metrics
            .is_none()
    );
    assert_eq!(trace.assets.len(), 8);
    assert_eq!(trace.assets["metadata/chat_template.jinja"].len(), 64);
    assert!(trace.assets.keys().any(|key| key.starts_with("mmproj-")));
    assert!(
        trace.sampling["max_tokens"]
            .as_u64()
            .is_some_and(|n| n <= 1800)
    );
    assert!(response.turns.is_empty() && response.reports.is_empty());
    assert!(matches!(
        response.pending.as_ref().map(|v| &v.operation),
        Some(Operation::Apply {
            git_check: None,
            ..
        })
    ));
    assert_ne!(review.pending, response.pending);
    assert_eq!(response.task.state, TaskState::AwaitingApproval);
    assert!(act(&s, &response, decision(&review)?).await.is_err());
    let checks = settled(&s, &response).await?;
    let verified = settled(&s, &checks).await?;
    assert_eq!(verified.task.state, TaskState::Completed);
    assert_eq!(verified.current.files, ["notes.txt"]);
    runtime.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn dev_011_operation_retries_dont_renew_the_budget() -> Test {
    let dir = TempDirGuard::new("budget")?;
    let runtime = runtime(&test_config(dir.path())).await?;
    let s = runtime.service();
    let mut project = sample();
    project.brief.limits.patches = 1;
    let id = s.clone().create(project).await?;
    let initial = get(&s, &id).await?;
    let base = act(
        &s,
        &initial,
        upload(&initial, "notes.txt", b"first".to_vec()),
    )
    .await?;
    let checks = settled(&s, &base).await?;
    let failed = settled(&s, &checks).await?;
    assert_eq!(failed.task.state, TaskState::Failed);
    let mut p = failed;
    for _ in 0..2 {
        p = act(&s, &p, upload(&p, "notes.txt", b"line two".to_vec())).await?;
        assert_eq!(p.task.state, TaskState::Blocked);
        assert_eq!(p.task.spent.patches, 1);
        assert!(p.pending.is_none() && p.changes.len() == 1);
    }
    let next = act(
        &s,
        &p,
        ProjectAction::Continue {
            brief: sample().brief,
            conversation: Conversation::default(),
        },
    )
    .await?;
    assert_eq!(next.task.spent.patches, 0);
    assert_eq!(next.current, p.current);
    runtime.shutdown().await?;
    Ok(())
}
mod personal;

#[tokio::test]
async fn loc_004_gpu_shortfall_is_advisory_and_never_blocks_file_work() -> Test {
    let dir = TempDirGuard::new("project-memory-view")?;
    let rt = runtime(&test_config(dir.path())).await?;
    let s = rt.service();
    let id = s.clone().create(sample()).await?;
    let mut view = s.view(Some(&id), ProjectQuery::default()).await?;
    view.tab = "handoff".into();
    view.inference_ready = false;
    let local = view.local.as_mut().ok_or("missing readiness")?;
    local.files_present = true;
    local.backend = rusted_types::InferenceBackendKind::Cuda;
    local.required_mib = 3072;
    local.available_mib = Some(4096);
    local.gpu_mib = Some(5120);
    local.available_gpu_mib = Some(2644);
    let busy = rusted_ui::render_project(view.clone(), "test");
    assert!(busy.contains("2644 MiB free") && busy.contains("5120 MiB to load"));
    assert!(busy.contains("Check memory") && busy.contains("File checks are still available"));
    let local = view.local.as_mut().ok_or("missing readiness")?;
    local.available_gpu_mib = Some(5265);
    local.gpu_layers = Some(9);
    let warm = rusted_ui::render_project(view.clone(), "test");
    assert!(warm.contains("5265 MiB") && warm.contains("GPU layers"));
    assert!(!warm.contains("Check memory") && warm.contains("available on demand"));
    view.inference_ready = true;
    let loaded = rusted_ui::render_project(view, "test");
    assert!(loaded.contains("Gemma loaded") && !loaded.contains("5120 MiB to load"));
    rt.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn dev_012_release_only_the_unstarted_tail_of_a_confirmed_check() -> Test {
    use rusted_agent::project as engine;
    let dir = TempDirGuard::new("unused-commands")?;
    let rt = runtime(&test_config(dir.path())).await?;
    let s = rt.service();
    let mut new = sample();
    new.brief.checks = vec![Recipe::MakeTest, Recipe::MakeRun];
    let id = s.clone().create(new).await?;
    let p = get(&s, &id).await?;
    let mut batch = act(&s, &p, ProjectAction::Check).await?;
    let approval = batch
        .pending
        .as_ref()
        .ok_or("no approval")?
        .request
        .approval_id
        .clone();
    let _auth = engine::claim(
        &mut batch,
        &s.build_policy_context(None),
        &approval,
        epoch_secs(),
    )?;
    assert_eq!(batch.task.spent.commands, 2);
    let mut interrupted = batch.clone();
    engine::interrupt(&mut interrupted, "Process lost", false)?;
    assert_eq!(interrupted.task.spent.commands, 2);
    let report = CheckReport {
        approval_id: approval,
        task_id: batch.task.id.clone(),
        tree: batch.current.tree.clone(),
        screenshot: None,
        observed_at: epoch_secs(),
        findings: vec![],
        commands: vec![CommandReceipt {
            recipe: Recipe::MakeTest,
            exit_code: Some(2),
            lock: None,
            cache: None,
            preview: None,
            timed_out: false,
            truncated: false,
            directory: "/work".into(),
            environment: "fixture".into(),
            duration_ms: 1,
            stdout: String::new(),
            stderr: "Build failed".into(),
        }],
    };
    for (mutation, expected) in [(0, 1), (1, 2), (2, 2), (3, 2), (4, 2), (5, 2)] {
        let mut run = batch.clone();
        let mut evidence = report.clone();
        match mutation {
            1 => evidence.approval_id.push('x'),
            2 => evidence.tree.push('x'),
            3 => evidence.commands[0].exit_code = Some(0),
            4 => evidence.commands[0].recipe = Recipe::MakeRun,
            5 => evidence.commands.clear(),
            _ => {}
        }
        run.reports.push(evidence);
        engine::observed(&mut run, TaskState::Failed, "Stopped")?;
        assert_eq!(run.task.spent.commands, expected, "case {mutation}");
        assert!(run.in_flight.is_none());
    }
    rt.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn sys_009_web_013_block_legacy_helper_before_staging_or_reserving_a_turn() -> Test {
    let dir = TempDirGuard::new("no-account-proof")?;
    let cfg = test_config(dir.path());
    let guest = Arc::new(FakeGuestClient::new());
    let rt = guest::resume_with_guest(&cfg, guest.clone()).await?;
    let s = rt.service();
    for mode in [Reasoning::Local, Reasoning::ChatGptWeb] {
        let mut new = sample();
        new.brief.mode = mode;
        new.brief.checks = vec![Recipe::MakeTest];
        if mode == Reasoning::ChatGptWeb {
            new.conversation = Conversation {
                account: "Atlas".into(),
                profile: "demo".into(),
                ..Default::default()
            };
        }
        let id = s.clone().create(new).await?;
        let p = get(&s, &id).await?;
        let p = act(
            &s,
            &p,
            ProjectAction::Reference {
                name: "private.md".into(),
                bytes: b"Only after approval.".to_vec(),
            },
        )
        .await?;
        let request = if mode == Reasoning::Local {
            ProjectAction::Check
        } else {
            ProjectAction::Send {
                context: Default::default(),
                references: vec![p.references[0].sha256.clone()],
            }
        };
        let review = act(&s, &p, request).await?;
        let key = review
            .pending
            .as_ref()
            .ok_or("missing review")?
            .request
            .approval_id
            .clone();
        let blocked = act(&s, &review, decision(&review)?).await?;
        assert_eq!(blocked.task.state, TaskState::Blocked);
        assert!(blocked.task.note.contains("No project data was sent"));
        assert_eq!(
            blocked.task.note.contains("Timed guest access"),
            mode == Reasoning::ChatGptWeb
        );
        assert_eq!(blocked.task.spent, p.task.spent);
        assert!(
            blocked.pending.is_none() && blocked.in_flight.is_none() && blocked.uncertain.is_none()
        );
        assert!(!blocked.private_session && blocked.turns.is_empty() && blocked.reports.is_empty());
        let events = s.view(Some(&id), ProjectQuery::default()).await?.events;
        assert_eq!(
            events.last().and_then(|e| e.review.clone()),
            Some(ReviewUpdate::Blocked(key))
        );
        assert!(act(&s, &blocked, decision(&review)?).await.is_err());
    }
    assert_eq!(guest.transfer_count.load(AtomicOrdering::SeqCst), 0);
    assert_eq!(guest.write_count.load(AtomicOrdering::SeqCst), 0);
    assert_eq!(guest.egress_state(), VmNetworkEgressState::Disabled);
    rt.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn sys_009_reject_persistent_guest_internet_before_review() -> Test {
    let dir = TempDirGuard::new("legacy-guest")?;
    let mut cfg = test_config(dir.path());
    cfg.vm.network_egress_enabled = true;
    let rt = runtime(&cfg).await?;
    let s = rt.service();
    let mut new = sample();
    new.brief.checks.push(Recipe::MakeTest);
    let id = s.clone().create(new).await?;
    let p = get(&s, &id).await?;
    let blocked = act(&s, &p, ProjectAction::Check).await?;
    assert!(blocked.pending.is_none() && blocked.in_flight.is_none());
    assert_eq!(blocked.task.state, TaskState::Blocked);
    assert!(blocked.task.note.contains("vm.network_egress_enabled"));
    rt.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn web_006_dev_007_updated_evidence_requires_a_fresh_approval() -> Test {
    let dir = TempDirGuard::new("v2-evidence")?;
    let runtime = runtime(&test_config(dir.path())).await?;
    let s = runtime.service();
    let mut new = sample();
    new.brief.mode = Reasoning::ChatGptWeb;
    new.conversation = Conversation {
        signed_out: None,
        account: "Studio".into(),
        profile: "studio".into(),
        url: String::new(),
    };
    let id = s.clone().create(new).await?;
    let initial = get(&s, &id).await?;
    let zip = SourceTree::validated(BTreeMap::from([
        ("notes.txt".to_owned(), b"line one\n".to_vec()),
        (
            "other.txt".to_owned(),
            b"Unrelated private material\n".to_vec(),
        ),
    ]))?
    .to_zip()?;
    let apply = act(&s, &initial, upload(&initial, "base.zip", zip)).await?;
    let checks = act(&s, &apply, decision(&apply)?).await?;
    let original = act(&s, &checks, decision(&checks)?).await?;
    let old = original
        .pending
        .as_ref()
        .ok_or("missing original")?
        .request
        .approval_id
        .clone();
    let replace = |sources: Vec<usize>, diff: bool, screenshot: bool| ProjectAction::Send {
        references: vec![],
        context: HandoffSelection {
            sources,
            diff,
            screenshot,
            replaces: Some(old.clone()),
            note: "Fix only the label.".into(),
        },
    };
    for request in [
        replace(vec![99], false, false),
        replace(vec![0, 0], false, false),
        replace(vec![], false, true),
    ] {
        assert!(act(&s, &original, request).await.is_err());
        assert_eq!(get(&s, &id).await?, original);
    }
    let p = act(&s, &original, replace(vec![0], false, false)).await?;
    let journal = s.storage.projects.project_events(&p.id).await?;
    let edited = journal.last().ok_or("missing updated review")?;
    assert_eq!(edited.review, Some(ReviewUpdate::Superseded(old.clone())));
    assert_eq!(
        edited.request.as_ref(),
        p.pending.as_ref().map(|r| &r.request)
    );
    let claim = p.pending.as_ref().ok_or("new approval")?;
    assert_ne!(claim.request.approval_id, old);
    assert_eq!(p.task.spent, original.task.spent);
    assert!(p.turns.is_empty());
    let Operation::Browser {
        references,
        prompt: Some(hash),
        ..
    } = &claim.operation
    else {
        return Err("missing message".into());
    };
    assert_eq!(references.len(), 1);
    assert_eq!(references[0].name, "source-000.txt");
    assert_eq!(
        s.download(&id, &references[0].sha256).await?.bytes,
        b"line one\n"
    );
    let prompt = String::from_utf8(s.download(&id, hash).await?.bytes)?;
    assert!(!prompt.contains("Unrelated private material"));
    assert!(
        prompt.contains("Fix only the label.") && prompt.contains("source-000.txt · notes.txt")
    );
    assert!(s.download(&id, "export").await?.bytes.starts_with(b"PK"));
    assert!(act(&s, &p, decision(&original)?).await.is_err());
    assert!(act(&s, &p, replace(vec![1], true, false)).await.is_err());
    let latest = act(
        &s,
        &p,
        ProjectAction::Send {
            references: vec![],
            context: HandoffSelection {
                diff: true,
                replaces: Some(claim.request.approval_id.clone()),
                ..Default::default()
            },
        },
    )
    .await?;
    let op = &latest.pending.as_ref().ok_or("review missing")?.operation;
    assert!(
        matches!(op,Operation::Browser{references,..} if references.len()==1 && references[0].sha256==p.changes[0].diff)
    );
    runtime.shutdown().await?;
    Ok(())
}
