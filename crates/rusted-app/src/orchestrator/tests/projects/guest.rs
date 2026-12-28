//! Operator-invoked acceptance test against a dedicated, already running
//! offline VM. Uses the actual SSH protocol, policy, guest binaries and SQL.
use super::*;
use rusted_vm::{
    QemuGuestRuntimeClient, SshGuestTransport, SshManagementConfig, VmConfig, VmSupervisor,
};

#[cfg(feature = "axum-server")]
#[path = "guest/room.rs"]
mod room;

fn offline_client(
    scratch: &std::path::Path,
    fixture: Option<Arc<dyn rusted_vm::HostEgressFirewall>>,
) -> Test<Arc<dyn GuestRuntimeClient>> {
    let keys = std::path::PathBuf::from(std::env::var("RUSTED_V2_TEST_SSH_DIR")?).canonicalize()?;
    let test_user = std::env::var("RUSTED_V2_TEST_ACCOUNT").as_deref() == Ok("tester");
    let transport = SshGuestTransport::new(SshManagementConfig {
        ssh_binary: "/usr/bin/ssh".into(),
        guest_user: if test_user { "tester" } else { "rusted" }.into(),
        management_host: "169.254.42.2".into(),
        management_port: 22,
        private_key_path: keys.join("id_ed25519"),
        known_hosts_path: keys.join("known_hosts"),
        guest_agent_command: if fixture.is_some() {
            "/usr/local/bin/v2-test-fixture"
        } else if test_user {
            "/usr/local/bin/v2-test-ssh"
        } else {
            "/usr/local/bin/rusted-guest-agent"
        }
        .into(),
        connect_timeout_secs: 5,
    })?;
    // No VM lifecycle or QMP access is needed. The unused supervisor cannot
    // discover an active VM or modify an existing overlay.
    let sup = VmSupervisor::new(VmConfig {
        vm_id: "project-guest-acceptance".into(),
        qemu_binary: "/usr/bin/qemu-system-x86_64".into(),
        enable_kvm: true,
        machine_type: "q35".into(),
        cpu_model: "host".into(),
        resources: Default::default(),
        disk: rusted_vm::VmDiskConfig {
            base_image: scratch.join("unused.qcow2"),
            overlay_image: scratch.join("overlay.qcow2"),
            interface: Default::default(),
            snapshot_mode: false,
        },
        qmp: rusted_vm::QmpSocketConfig::new(scratch.join("qmp.sock")),
        runtime_dir: scratch.into(),
        display: rusted_vm::VmDisplayConfig::None,
        network: Default::default(),
        timeouts: Default::default(),
    })?;
    Ok(Arc::new(QemuGuestRuntimeClient::with_host_firewall(
        Arc::new(tokio::sync::Mutex::new(sup)),
        Arc::new(transport),
        scratch.into(),
        fixture,
    )))
}

#[tokio::test]
#[ignore = "requires a disposable offline QEMU guest, private SSH keys and a graphical session"]
async fn pat_001_dev_004_006_008_009_016_guest_round_trip() -> Test {
    let dir = TempDirGuard::new("guest-v2")?;
    let cfg = test_config(dir.path());
    let guest = offline_client(dir.path(), None)?;
    let store = SqliteTaskStore::connect(SqliteStorageConfig::new(
        &cfg.storage.database_path,
        &cfg.storage.artifact_dir,
    ))
    .await?;
    let runtime = ApplicationRuntime::start_with_deps(
        cfg,
        Arc::new(MockInferenceEngine::new(
            test_inference_config(),
            "untrusted",
        )),
        guest,
        StorageBundle::from_store(Arc::new(store)),
        true,
    )
    .await?;
    let s = runtime.service();
    let mut project = sample();
    project.brief.checks = vec![Recipe::MakeTest, Recipe::Preview];
    project.brief.criteria = vec![
        "output Passed offline".into(),
        "visible Workflow verified".into(),
        "contains results.txt | passed".into(),
    ];
    let id = s.clone().create(project).await?;
    let p = get(&s, &id).await?;
    let tree=SourceTree::validated(BTreeMap::from([
        ("notes.txt".into(),b"line one\n".to_vec()),
        ("Makefile".into(),b"test:\n\t@grep -q 'line two' notes.txt\n\t@echo passed >results.txt\n\t@echo Passed offline\n".to_vec()),
        ("index.html".into(),b"<!doctype html><title>Smoke test</title><h1>Workflow verified</h1><span hidden>Hidden</span>".to_vec()),
    ]))?;
    let review = act(&s, &p, upload(&p, "base.zip", tree.to_zip()?)).await?;
    let checks = settled(&s, &review).await?;
    let failed = settled(&s, &checks).await?;
    assert_eq!(failed.task.state, TaskState::Failed, "{}", failed.task.note);
    let report = failed
        .reports
        .last()
        .ok_or_else(|| failed.task.note.clone())?;
    assert_eq!(report.commands.len(), 1);
    assert_eq!(report.commands[0].exit_code, Some(2), "{report:?}");
    let change = act(
        &s,
        &failed,
        upload(
            &failed,
            "feature.patch",
            b"--- a/notes.txt\n+++ b/notes.txt\n@@ -1 +1,2 @@\n line one\n+line two\n".to_vec(),
        ),
    )
    .await?;
    let checks = settled(&s, &change).await?;
    let git = checks
        .changes
        .last()
        .and_then(|c| c.git_check.as_ref())
        .ok_or_else(|| checks.task.note.clone())?;
    assert_eq!(git.exit_code, Some(0), "{git:?}");
    let verified = settled(&s, &checks).await?;
    let report = verified.reports.last().ok_or("missing receipt")?;
    assert_eq!(
        verified.task.state,
        TaskState::Completed,
        "{} {report:?}",
        verified.task.note
    );
    assert!(report.findings.iter().all(|c| c.passed == Some(true)));
    let proof = report.screenshot.as_ref().ok_or("No proof")?;
    let bytes = s.download(&id, proof).await?.bytes;
    assert_eq!(rusted_workspace::project::digest(&bytes), *proof);
    assert!(bytes.starts_with(b"\x89PNG"));
    assert_eq!(verified.checkpoints.len(), 3);
    assert!(s.download(&id, "export").await?.bytes.starts_with(b"PK"));
    let summary = String::from_utf8(s.download(&id, "summary").await?.bytes)?;
    assert!(summary.contains("Guest dry run   git apply --check"));
    assert!(summary.contains("Other runs for this brief") && summary.contains("Exit 2 "));
    assert!(summary.contains("Exit 0 ") && summary.contains(&report.tree));
    eprintln!("Receipt: {report:?}");
    runtime.shutdown().await?;
    Ok(())
}

// This test double observes enable/revoke calls. It cannot change host firewall
// rules or connect the VM to an external network. Actual firewall acceptance
// is separate from the offline web fixture.
#[derive(Default)]
struct FixtureFirewall {
    enabled: AtomicBool,
    uses: AtomicUsize,
}
impl rusted_vm::HostEgressFirewall for FixtureFirewall {
    fn probe_project_status(&self) -> Result<String, VmError> {
        self.probe_status()
    }
    fn enable_project_lease(&self, id: &str, seconds: u64) -> Result<(), VmError> {
        assert!((1..=600).contains(&seconds));
        self.enable_task_egress(id)
    }
    fn enforce_default_denied(&self) -> Result<(), VmError> {
        self.revoke_egress("start")
    }
    fn enable_task_egress(&self, profile: &str) -> Result<(), VmError> {
        assert!(rusted_policy::project::is_digest(profile));
        assert!(!self.enabled.swap(true, Ordering::SeqCst));
        self.uses.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn revoke_egress(&self, _: &str) -> Result<(), VmError> {
        self.enabled.store(false, Ordering::SeqCst);
        Ok(())
    }
    fn probe_status(&self) -> Result<String, VmError> {
        Ok(if self.enabled.load(Ordering::SeqCst) {
            "allow"
        } else {
            "deny"
        }
        .into())
    }
    fn is_host_enforced(&self) -> bool {
        true
    }
}

#[tokio::test]
#[ignore = "isolated network namespace and local_engineering_site test fixture in disposable guest only"]
async fn web_fixture_two_turn_repair() -> Test {
    repair_via_visible_fixture(None, None, false).await
}

#[tokio::test]
#[ignore = "isolated desktop fixture started with RUSTED_V2_SITE_ACCESS=signed-out"]
async fn web_fixture_signed_out_two_turn_repair() -> Test {
    repair_via_visible_fixture(None, Some(true), false).await
}

#[tokio::test]
#[ignore = "isolated desktop fixture started with RUSTED_V2_SITE_ACCESS=signed-out-root"]
async fn web_fixture_signed_out_homepage_repair() -> Test {
    repair_via_visible_fixture(None, Some(false), false).await
}

#[tokio::test]
#[ignore = "isolated network namespace and a fresh local_engineering_site in a disposable guest"]
async fn web_fixture_005_long_multilingual_dossier() -> Test {
    use std::fmt::Write as _;
    let mut dossier = String::new();
    for n in 1..=160 {
        write!(
            dossier,
            "Project note {n}. Preserve the names Köln, पुणे and 東京. Keep the text <notes> & readonly.\nFile list entry {n}: examples/guide-{n}.md\n\n"
        )?;
    }
    dossier.push_str("End of brief. Check the exact file list and keep the rest unchanged.");
    assert!((20_000..=32_768).contains(&dossier.len()));
    repair_via_visible_fixture(Some(dossier), None, false).await
}

#[tokio::test]
#[ignore = "isolated desktop fixture started with RUSTED_V2_SITE_ACCESS=signed-out-text"]
async fn web_fixture_signed_out_text_only_repair() -> Test {
    repair_via_visible_fixture(None, Some(true), true).await
}

async fn repair_via_visible_fixture(
    dossier: Option<String>,
    temporary: Option<bool>,
    text_only: bool,
) -> Test {
    let signed_out = temporary.is_some();
    require_isolated_desktop()?;
    let dir = TempDirGuard::new("website-v2")?;
    let mut cfg = test_config(dir.path());
    cfg.vm.network_egress_enabled = false;
    let firewall = Arc::new(FixtureFirewall::default());
    let guest = offline_client(dir.path(), Some(firewall.clone()))?;
    let store = SqliteTaskStore::connect(SqliteStorageConfig::new(
        &cfg.storage.database_path,
        &cfg.storage.artifact_dir,
    ))
    .await?;
    let runtime = ApplicationRuntime::start_with_deps(
        cfg,
        Arc::new(MockInferenceEngine::new(
            test_inference_config(),
            "untrusted",
        )),
        guest,
        StorageBundle::from_store(Arc::new(store)),
        true,
    )
    .await?;
    let s = runtime.service();
    let mut project = sample();
    project.conversation = if signed_out {
        Conversation {
            signed_out: Some(SignedOutChat::default()),
            ..Default::default()
        }
    } else {
        Conversation {
            signed_out: None,
            account: "Atlas".into(),
            url: String::new(),
            profile: format!("fixture-{}", std::process::id()),
        }
    };
    project.brief.mode = Reasoning::ChatGptWeb;
    project.brief.checks = vec![Recipe::MakeTest];
    project.brief.limits.browser_secs = 45;
    if let Some(text) = dossier {
        project.brief.dossier = text;
    }
    project.brief.criteria.push("output Passed offline".into());
    let id = s.clone().create(project).await?;
    let p = get(&s, &id).await?;
    let p = if text_only {
        p
    } else {
        act(
            &s,
            &p,
            ProjectAction::Reference {
                name: "brief.md".into(),
                bytes: b"Only this reference.".to_vec(),
            },
        )
        .await?
    };
    let mut review = act(
        &s,
        &p,
        ProjectAction::Send {
            context: Default::default(),
            references: p.references.iter().map(|r| r.sha256.clone()).collect(),
        },
    )
    .await?;
    for (i, expected) in ["base.zip", "fix.patch"].iter().enumerate() {
        let ready = settled(&s, &review).await?;
        assert!(!firewall.enabled.load(Ordering::SeqCst));
        assert_eq!(firewall.uses.load(Ordering::SeqCst), i + 1);
        let turn = ready.turns.last().ok_or_else(|| ready.task.note.clone())?;
        eprintln!("Loopback turn {}: {turn:?} {}", i + 1, ready.task.note);
        assert_eq!(turn.status, BrowserStatus::Complete);
        assert_eq!(turn.signed_out, signed_out);
        if signed_out {
            assert!(turn.conversation.is_empty());
            let session = ready
                .conversation
                .signed_out
                .as_ref()
                .ok_or("lost temporary browser")?;
            let pair = session.previous.as_ref().ok_or("no verified exchange")?;
            assert_eq!(pair.location, turn.temporary_location);
            assert_eq!(pair.location.is_some(), temporary == Some(true));
            if let Some(location) = &pair.location {
                assert_eq!(
                    *location,
                    rusted_workspace::project::digest(
                        b"https://chatgpt.com/uc/01234567-89ab-cdef-0123-456789abcdef"
                    )
                );
                assert!(!serde_json::to_string(&ready)?.contains("/uc/"));
            }
            assert_eq!(pair.prompt, turn.prompt);
            assert_eq!(Some(&pair.response), turn.response.as_ref());
            assert!(
                ready
                    .conversation
                    .matches_visible(turn.observed_prompt.as_deref(), turn.response.as_deref())
            );
        } else {
            assert_eq!(turn.conversation, "https://chatgpt.com/c/fixture-42");
        }
        assert!(turn.submitted && turn.observed_prompt.as_ref() == Some(&turn.prompt));
        assert_eq!(turn.artifacts.len(), 1);
        if text_only {
            assert_eq!(turn.artifacts[0].name, "reply-files.zip");
            assert!(
                turn.downloads.is_empty() && turn.references.is_empty() && turn.excerpt.is_none()
            );
            assert_eq!(
                turn.source_reply,
                Some(SourceReply::Packaged {
                    files: if i == 0 { 2 } else { 1 }
                })
            );
            let change = ready.changes.last().ok_or("no text candidate")?;
            assert_eq!(change.accepted, None);
            assert_eq!(change.artifact.sha256, turn.artifacts[0].sha256);
            assert!(change.source.contains("local ZIP from reply text"));
            assert!(change.source.contains(&turn.prompt));
            assert!(
                change
                    .source
                    .contains(turn.response.as_deref().ok_or("no response digest")?)
            );
        } else {
            assert_eq!(turn.artifacts[0].name, *expected);
            assert_eq!(turn.source_reply, None);
        }
        assert_eq!(ready.current.tree, review.current.tree);
        let checks = settled(&s, &ready).await?;
        let mut after = settled(&s, &checks).await?;
        assert_eq!(after.reports.len(), i + 1, "{}", after.task.note);
        if i == 0 {
            assert_eq!(after.task.state, TaskState::AwaitingApproval);
            assert_eq!(after.reports[0].commands[0].exit_code, Some(2));
            let v = s.view(Some(&id), ProjectQuery::default()).await?;
            assert!(v.handoff.contains("Missing second line"));
            assert_eq!(after.task.spent.turns, 1);
            let old = after
                .pending
                .as_ref()
                .ok_or("no repair review")?
                .request
                .approval_id
                .clone();
            after = act(
                &s,
                &after,
                ProjectAction::Send {
                    references: vec![],
                    context: HandoffSelection {
                        diff: !text_only,
                        replaces: Some(old.clone()),
                        note: if text_only {
                            "Return only the corrected files as JSON."
                        } else {
                            "Use this diff to repair the failed check."
                        }
                        .into(),
                        ..Default::default()
                    },
                },
            )
            .await?;
            assert!(
                act(&s, &after, ProjectAction::Approve { approval_id: old })
                    .await
                    .is_err()
            );
            assert_eq!(after.task.spent.turns, 1);
        } else {
            assert_eq!(
                after.task.state,
                TaskState::Completed,
                "{}",
                after.task.note
            );
            assert_eq!(after.checkpoints.len(), 3);
            assert_eq!(after.task.spent.turns, 2);
            assert_eq!(after.reports[1].commands[0].exit_code, Some(0));
            if signed_out {
                let checked = act(&s, &after, ProjectAction::Observe).await?;
                assert_eq!(checked.conversation, after.conversation);
                assert_eq!(checked.task.spent.turns, 2);
                assert!(matches!(
                    &checked
                        .pending
                        .as_ref()
                        .ok_or("missing inspection")?
                        .operation,
                    Operation::Browser {
                        prompt: None,
                        manual: false,
                        ..
                    }
                ));
                assert!(!firewall.enabled.load(Ordering::SeqCst));
            }
            assert_ne!(after.turns[0].response, after.turns[1].response);
            if text_only {
                assert!(after.current.files.iter().any(|path| path == "Makefile"));
                let zip = s.download(&id, "source").await?;
                let tree = rusted_workspace::project::SourceTree::from_zip(&zip.bytes)?;
                let expected = format!(
                    "line one\nline two\n{}",
                    "Köln & पुणे\t東京 <notes> \"measurements\"\n".repeat(400)
                );
                assert!(expected.len() > 16 * 1024);
                assert_eq!(tree.files()["notes.txt"], expected.as_bytes());
                eprintln!("Recovered {} exact bytes of UTF-8 source", expected.len());
                assert_eq!(
                    after.task.spent.download_bytes,
                    after.turns.iter().map(|t| t.artifacts[0].size).sum::<u64>()
                );
            } else {
                assert_eq!(after.turns[1].references[0].sha256, after.changes[0].diff);
            }
            assert!(s.download(&id, "export").await?.bytes.starts_with(b"PK"));
        }
        review = after;
    }
    runtime.shutdown().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "fresh local_engineering_site in a disposable isolated guest"]
async fn web_fixture_cancel_after_send_reconcile_and_collect() -> Test {
    interrupted_website(Interruption::AfterSend).await
}

#[tokio::test]
#[ignore = "close only the disposable guest browser on the first fixture POST"]
async fn web_fixture_reopen_known_chat_after_browser_exit() -> Test {
    interrupted_website(Interruption::BrowserExit).await
}

#[tokio::test]
#[ignore = "fresh local_engineering_site in a disposable isolated guest"]
async fn web_fixture_uncommitted_download_recovers_without_second_click() -> Test {
    interrupted_website(Interruption::LostReceipt).await
}

#[tokio::test]
#[ignore = "isolated desktop fixture started with RUSTED_V2_SITE_ACCESS=signed-out-text"]
async fn web_fixture_signed_out_reconcile_text_without_resending() -> Test {
    interrupted_website(Interruption::TextOnly).await
}

enum Interruption {
    TextOnly,
    AfterSend,
    BrowserExit,
    LostReceipt,
}

async fn interrupted_website(interruption: Interruption) -> Test {
    let text_only = matches!(interruption, Interruption::TextOnly);
    let drop_receipt = matches!(interruption, Interruption::LostReceipt);
    let close_browser = matches!(interruption, Interruption::BrowserExit);
    assert_eq!(std::env::var("RUSTED_V2_TEST_ACCOUNT")?, "tester");
    assert!(
        std::fs::read_to_string("/proc/net/route")?
            .lines()
            .skip(1)
            .all(|s| s.split_whitespace().next() == Some("rustedtap0")
                && s.split_whitespace().nth(1) != Some("00000000"))
    );
    let dir = TempDirGuard::new("cancel-web-v2")?;
    let cfg = test_config(dir.path());
    let firewall = Arc::new(FixtureFirewall::default());
    let guest = offline_client(dir.path(), Some(firewall.clone()))?;
    let store = Arc::new(
        SqliteTaskStore::connect(SqliteStorageConfig::new(
            &cfg.storage.database_path,
            &cfg.storage.artifact_dir,
        ))
        .await?,
    );
    let start = || {
        ApplicationRuntime::start_with_deps(
            cfg.clone(),
            Arc::new(MockInferenceEngine::new(
                test_inference_config(),
                "untrusted",
            )),
            guest.clone(),
            StorageBundle::from_store(store.clone()),
            true,
        )
    };
    let runtime = start().await?;
    let s = runtime.service();
    let mut project = sample();
    project.conversation = if text_only {
        Conversation {
            signed_out: Some(SignedOutChat::default()),
            ..Default::default()
        }
    } else {
        Conversation {
            signed_out: None,
            account: "Atlas".into(),
            url: if close_browser {
                "https://chatgpt.com/c/fixture-42".into()
            } else {
                String::new()
            },
            profile: format!("interrupt-{}", std::process::id()),
        }
    };
    if !drop_receipt {
        project.brief.dossier = "Slow collection".into();
    }
    project.brief.mode = Reasoning::ChatGptWeb;
    project.brief.limits.browser_secs = 40;
    let id = s.clone().create(project).await?;
    let initial = get(&s, &id).await?;
    let review = act(
        &s,
        &initial,
        ProjectAction::Send {
            context: Default::default(),
            references: vec![],
        },
    )
    .await?;
    let run = rusted_tools::project::run_id(review.pending.as_ref().ok_or("no review")?);
    let (marker, lost) = if drop_receipt {
        // Persist the dispatch, then simulate a crash after the guest has
        // downloaded the file but before the host commits the browser turn.
        let mut uncommitted = review;
        let (_, auth) = durable_claim(&s, &mut uncommitted).await?;
        let vault = rusted_workspace::project::ProjectVault::open(&cfg.storage.artifact_dir, &id)?;
        let turn = rusted_tools::project::browser::run(
            guest.as_ref(),
            &uncommitted,
            &vault,
            auth,
            &CancellationToken::new(),
            None,
        )
        .await?;
        assert_eq!(turn.status, BrowserStatus::Complete, "{turn:?}");
        let file = turn.artifacts.first().ok_or("no collected file")?;
        assert_eq!(file.name, "base.zip");
        (turn.prompt, Some(file.sha256.clone()))
    } else {
        let working = act(&s, &review, decision(&review)?).await?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let marker = loop {
            if let Ok(bytes) = guest
                .read_file(
                    format!("engineering/{run}/submitted"),
                    128,
                    Duration::from_secs(3),
                )
                .await
            {
                break String::from_utf8(bytes)?;
            }
            if tokio::time::Instant::now() >= deadline {
                return Err("no submission marker".into());
            }
            tokio::time::sleep(Duration::from_millis(120)).await;
        };
        let _ = act(&s, &working, ProjectAction::Cancel).await?;
        (marker, None)
    };
    runtime.shutdown().await?;
    assert!(!firewall.enabled.load(Ordering::SeqCst));
    drop(s);
    drop(runtime);
    tokio::time::sleep(Duration::from_secs(3)).await;
    if close_browser {
        // The test harness closes Brave inside its isolated desktop. Require
        // a lost window before proving the app can reopen an approved URL.
        guest.begin_project_lease(&run, 12)?;
        let missing = guest
            .website(
                rusted_types::web::BrowserStep {
                    run: run.clone(),
                    destination: initial.conversation.clone(),
                    step: rusted_types::web::Interaction::Inspect,
                },
                Duration::from_secs(6),
            )
            .await;
        guest.try_set_egress_state(rusted_vm::NetworkEgressState::Disabled)?;
        guest.verify_project_egress(false)?;
        let missing = missing?;
        assert!(!missing.matched && !missing.activated && missing.reply.is_none());
    }
    let restarted = start().await?;
    let s = restarted.service();
    let interrupted = get(&s, &id).await?;
    assert!(interrupted.uncertain.is_some(), "{}", interrupted.task.note);
    assert!(s.private_guest.load(Ordering::Acquire));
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
    let review = act(&s, &interrupted, ProjectAction::Observe).await?;
    let recovered = settled(&s, &review).await?;
    let reply = recovered.turns.last().ok_or("no recovered reply")?;
    assert_eq!(
        reply.observed_prompt.as_deref(),
        Some(marker.as_str()),
        "{reply:?}"
    );
    assert_eq!(reply.status, BrowserStatus::Complete);
    assert!(recovered.uncertain.is_none());
    if text_only {
        assert!(!reply.submitted);
        assert!(reply.excerpt.is_none() && reply.downloads.is_empty());
        let prior = interrupted
            .uncertain
            .as_ref()
            .ok_or("missing interrupted request")?;
        let approved = interrupted
            .turns
            .iter()
            .find(|t| t.approval_id == prior.request.approval_id)
            .ok_or("missing submitted turn")?;
        assert_eq!(approved.task_id, initial.task.id);
        assert_eq!(approved.task_id, prior.request.task_id);
        assert_ne!(reply.task_id, approved.task_id);
        assert_eq!(approved.base, initial.current.tree);
        assert!(approved.signed_out && approved.submitted);
        assert_eq!(approved.prompt, marker);
        assert!(
            matches!(review.pending.as_ref().map(|c|&c.operation),Some(Operation::Browser{ prior:Some((id,hash)),.. }) if id==&run && hash==&marker)
        );
        assert_eq!(
            reply.source_reply,
            Some(SourceReply::Packaged { files: 2 }),
            "{reply:?}"
        );
        assert!(recovered.pending.is_none() && recovered.changes.is_empty());
        let file = &reply.artifacts[0];
        assert_eq!(recovered.task.spent.download_bytes, file.size);
        let v = s
            .view(
                Some(&id),
                ProjectQuery {
                    tab: Some("handoff".into()),
                    ..Default::default()
                },
            )
            .await?;
        let html = rusted_ui::render_project(v, "test");
        assert!(html.contains("ZIP assembled locally") && html.contains("Inspect changes"));
        let read_only = act(&s, &recovered, ProjectAction::Observe).await?;
        let checked = settled(&s, &read_only).await?;
        let observation = checked.turns.last().ok_or("no repeated observation")?;
        assert!(observation.source_reply.is_none() && observation.artifacts.is_empty());
        assert_eq!(checked.task.spent.download_bytes, file.size);
        let stage = act(
            &s,
            &checked,
            ProjectAction::StageDownload {
                artifact: file.sha256.clone(),
            },
        )
        .await?;
        assert!(matches!(
            stage.pending.as_ref().map(|c| &c.operation),
            Some(Operation::Apply { .. })
        ));
        assert_eq!(stage.current, initial.current);
        assert_eq!(stage.task.spent.turns, 1);
        assert!(stage.changes[0].source.contains(&marker));
        assert!(!firewall.enabled.load(Ordering::SeqCst));
        restarted.shutdown().await?;
        return Ok(());
    }
    // A new disposable guest can have the same visible conversation and no
    // run directory. Exercise the read-only path with an absent run ID.
    let inspect_lost = |prompt: String| rusted_types::web::BrowserStep {
        run: "a".repeat(64),
        destination: initial.conversation.clone(),
        step: rusted_types::web::Interaction::Reconcile {
            run: "b".repeat(64),
            prompt,
        },
    };
    let attempt = inspect_lost(marker.clone());
    assert!(matches!(
        guest.website(attempt.clone(), Duration::from_secs(6)).await,
        Err(VmError::PolicyViolation { .. })
    ));
    // The extra transport-level probes have their own mock firewall lease.
    // Neither probe goes through the application dispatch used above.
    guest.begin_project_lease(&attempt.run, 15)?;
    let observed = guest.website(attempt, Duration::from_secs(6)).await;
    let wrong = guest
        .website(inspect_lost("c".repeat(64)), Duration::from_secs(6))
        .await;
    guest.try_set_egress_state(rusted_vm::NetworkEgressState::Disabled)?;
    guest.verify_project_egress(false)?;
    let (observed, wrong) = (observed?, wrong?);
    assert!(observed.matched && !observed.activated);
    assert_eq!(observed.last_user.as_ref(), Some(&marker));
    assert!(!wrong.matched && !wrong.activated && wrong.excerpt.is_none());
    assert_eq!(
        recovered.conversation.url,
        "https://chatgpt.com/c/fixture-42"
    );
    assert!(
        act(
            &s,
            &recovered,
            ProjectAction::Send {
                context: Default::default(),
                references: vec![]
            }
        )
        .await
        .is_err()
    );
    let response = reply.response.clone().ok_or("no reply hash")?;
    let retrieve = || ProjectAction::Retrieve {
        response: response.clone(),
        name: "base.zip".into(),
    };
    let first = act(&s, &recovered, retrieve()).await?;
    let (review, original) = if drop_receipt {
        assert!(
            recovered
                .turns
                .iter()
                .all(|t| t.artifacts.is_empty() && t.collecting.is_none())
        );
        assert_eq!(
            first.task.spent.download_bytes,
            limits::MAX_TREE_BYTES as u64
        );
        (first, run)
    } else {
        // The local website serves half of the archive, then stalls. Interrupt
        // collection, verify that no partial file was staged, and inspect the
        // original transfer once the browser has received the remaining bytes.
        let original =
            rusted_tools::project::run_id(first.pending.as_ref().ok_or("no download review")?);
        let pending = act(&s, &first, decision(&first)?).await?;
        let path = format!(
            "engineering/{original}/download-{}",
            rusted_workspace::project::digest(b"base.zip")
        );
        let until = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            if let Ok(marker) = guest
                .read_file(path.clone(), 128, Duration::from_secs(3))
                .await
            {
                assert_eq!(marker, response.as_bytes());
                break;
            }
            if tokio::time::Instant::now() >= until {
                return Err("no download activation".into());
            }
            tokio::time::sleep(Duration::from_millis(155)).await;
        }
        tokio::time::sleep(Duration::from_millis(2450)).await;
        let mut stopped = act(&s, &pending, ProjectAction::Cancel).await?;
        while stopped.in_flight.is_some() {
            if tokio::time::Instant::now() >= until {
                return Err("download did not cancel".into());
            }
            tokio::time::sleep(Duration::from_millis(155)).await;
            stopped = get(&s, &id).await?;
        }
        assert_eq!(
            stopped.task.state,
            TaskState::Cancelled,
            "{}",
            stopped.task.note
        );
        assert!(stopped.changes.is_empty() && stopped.pending.is_none());
        let last = stopped.turns.last().ok_or("no interrupted transfer")?;
        assert!(last.artifacts.is_empty());
        assert_eq!(last.status, BrowserStatus::Incomplete);
        assert_eq!(last.collecting.as_deref(), Some("base.zip"));
        assert!(!firewall.enabled.load(Ordering::SeqCst));
        (act(&s, &stopped, retrieve()).await?, original)
    };
    assert!(matches!(
        review.pending.as_ref().map(|r| &r.operation),
        Some(Operation::Browser { prior: Some((prior, hash)), retrieve: Some((requested, name)), .. })
            if prior == &original && hash == &response && requested == &response && name == "base.zip"
    ));
    let downloaded = settled(&s, &review).await?;
    assert!(
        matches!(
            downloaded.pending.as_ref().map(|p| &p.operation),
            Some(Operation::Apply { .. })
        ),
        "{}",
        downloaded.task.note
    );
    assert_eq!(downloaded.turns.iter().filter(|t| t.submitted).count(), 1);
    assert_eq!(downloaded.task.spent.turns, 1);
    let collected = downloaded.turns.last().ok_or("missing collection")?;
    let file = collected.artifacts.first().ok_or("missing file")?;
    if let Some(expected) = lost {
        assert_eq!(file.sha256, expected);
    }
    let origin = rusted_workspace::project::ProjectVault::open(&cfg.storage.artifact_dir, &id)?
        .download_origin(
            &downloaded.conversation,
            collected.response.as_deref().ok_or("no reply")?,
            &file.name,
        )?;
    assert_eq!(origin, Some(original));
    assert_eq!(
        firewall.uses.load(Ordering::SeqCst),
        if drop_receipt {
            4
        } else {
            5 + usize::from(close_browser)
        }
    );
    assert!(!firewall.enabled.load(Ordering::SeqCst));
    restarted.shutdown().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a fresh private test website in a network-isolated, disposable QEMU guest"]
async fn web_fixture_private_application_and_message() -> Test {
    use super::personal::{application, contact, example, prepare_facts, private, request};
    use rusted_types::personal::{Observation, PrivateCommand, Purpose};
    assert_eq!(std::env::var("RUSTED_V2_TEST_ACCOUNT")?, "tester");
    let routes = std::fs::read_to_string("/proc/net/route")?;
    assert!(
        routes
            .lines()
            .skip(1)
            .all(|s| s.split_whitespace().next() == Some("rustedtap0")
                && s.split_whitespace().nth(1) != Some("00000000"))
    );
    let dir = TempDirGuard::new("private-fixture")?;
    let mut cfg = test_config(dir.path());
    cfg.vm.network_egress_enabled = false;
    let firewall = Arc::new(FixtureFirewall::default());
    let guest = offline_client(dir.path(), Some(firewall.clone()))?;
    let store = SqliteTaskStore::connect(SqliteStorageConfig::new(
        &cfg.storage.database_path,
        &cfg.storage.artifact_dir,
    ))
    .await?;
    let runtime = ApplicationRuntime::start_with_deps(
        cfg,
        Arc::new(MockInferenceEngine::new(
            test_inference_config(),
            "untrusted",
        )),
        guest,
        StorageBundle::from_store(Arc::new(store)),
        true,
    )
    .await?;
    let s = runtime.service();
    let mut project = example();
    project.brief.limits.browser_secs = 12;
    let id = s.clone().create(project).await?;
    let mut p = prepare_facts(&s, &get(&s, &id).await?).await?;
    for message in [true, false] {
        let target = if message {
            contact("+12025550103")
        } else {
            application("Full name: Jamie L\nEmail: jamie@example.test", true)
        };
        p = act(&s, &p, target).await?;
        for (purpose, expected) in [
            (Purpose::Visit, Observation::Opened),
            (Purpose::Inspect, Observation::Identified),
            (Purpose::Prepare, Observation::Prepared),
            (Purpose::Submit, Observation::Confirmed),
            (Purpose::Inspect, Observation::Confirmed),
        ] {
            if message && purpose == Purpose::Prepare {
                p = act(
                    &s,
                    &p,
                    private(PrivateCommand::Compose {
                        text: "Test fixture only.".into(),
                    }),
                )
                .await?;
            }
            if purpose != Purpose::Submit && purpose != Purpose::Inspect {
                assert!(act(&s, &p, request(Purpose::Submit)).await.is_err());
            }
            let review = act(&s, &p, request(purpose)).await?;
            assert!(review.pending.is_some(), "{}", review.task.note);
            p = settled(&s, &review).await?;
            eprintln!(
                "message={message} step={purpose:?} state={:?} note={}",
                p.personal.observed, p.task.note
            );
            assert!(!firewall.enabled.load(Ordering::SeqCst));
            assert_eq!(p.personal.observed, Some(expected));
            assert!(p.uncertain.is_none());
        }
        assert!(act(&s, &p, request(Purpose::Submit)).await.is_err());
        p = act(&s, &p, private(PrivateCommand::Discard)).await?;
    }
    assert_eq!(p.personal.submissions.len(), 2);
    assert!(p.personal.submissions.iter().all(|s| s.confirmed.is_some()));
    assert_eq!(firewall.uses.load(Ordering::SeqCst), 10);
    runtime.shutdown().await?;
    Ok(())
}

fn require_isolated_desktop() -> Test {
    assert_eq!(std::env::var("RUSTED_V2_TEST_ACCOUNT")?, "tester");
    assert!(
        std::fs::read_to_string("/proc/net/route")?
            .lines()
            .skip(1)
            .all(|s| s.split_whitespace().next() == Some("rustedtap0")
                && s.split_whitespace().nth(1) != Some("00000000"))
    );
    Ok(())
}

/// Keep the answer out of the brief, filenames, selected sources and textual
/// criteria. Check each image against its own capture, including after a change.
#[tokio::test]
#[ignore = "isolated graphical guest and RUSTED_V2_TEST_PROFILE with the real Gemma model"]
async fn loc_001_003_005_guest_preview_with_local_inference() -> Test {
    require_isolated_desktop()?;
    let dir = TempDirGuard::new("offline-guest-vision")?;
    let profile = PathBuf::from(std::env::var("RUSTED_V2_TEST_PROFILE")?);
    let model = crate::startup(Some(&profile))?;
    let mut cfg = test_config(dir.path());
    cfg.inference = model.config().inference.clone();
    let backend = cfg.inference.backend;
    let guest = offline_client(dir.path(), None)?;
    let store = SqliteTaskStore::connect(SqliteStorageConfig::new(
        &cfg.storage.database_path,
        &cfg.storage.artifact_dir,
    ))
    .await?;
    let runtime = ApplicationRuntime::start_with_deps(
        cfg,
        model.inference(),
        guest,
        StorageBundle::from_store(Arc::new(store)),
        true,
    )
    .await?;
    let s = runtime.service();
    let mut project = sample();
    project.brief.objective = "Show a station name and an action on a departures page.".into();
    project.brief.checks = vec![Recipe::Preview];
    project.brief.criteria = vec!["file index.html".into(), "visible Departures".into()];
    let id = s.clone().create(project).await?;
    let mut p = get(&s, &id).await?;
    let mut previous = None;
    let mut hits = 0;
    for station in ["Lime Harbor", "Cedar Point"] {
        let page = format!(
            r#"<!doctype html><title>Departures</title>
<style>body{{padding:60px;font:32px sans-serif}}button{{font:24px sans-serif;padding:16px}}</style>
<main>Departures<h1>{station}</h1><button>View map</button></main>"#
        );
        let review = act(&s, &p, upload(&p, "index.html", page.into_bytes())).await?;
        let checks = settled(&s, &review).await?;
        let verified = settled(&s, &checks).await?;
        assert_eq!(
            verified.task.state,
            TaskState::Completed,
            "{}",
            verified.task.note
        );
        let report = verified
            .matching_report()
            .ok_or("missing guest verification")?;
        let proof = report.screenshot.as_ref().ok_or("missing PNG")?;
        assert_ne!(previous.as_ref(), Some(proof));
        assert!(
            report
                .findings
                .iter()
                .all(|f| !f.evidence.contains(station))
        );
        let preview = report.commands[0]
            .preview
            .as_ref()
            .ok_or("missing preview")?;
        assert!(preview.visible.contains(station));
        assert_eq!(&preview.screenshot, proof);
        let request = ProjectAction::Consult(AdviceRequest {
            purpose: AdviceKind::Vision,
            question: "Read the exact station name in the large heading and the button label. Use one short sentence.".into(),
            path: None,
        });
        let ask = act(&s, &verified, request).await?;
        p = settled_within(&s, &ask, Duration::from_secs(250)).await?;
        assert_eq!(p.advice.len(), verified.advice.len() + 1, "{}", p.task.note);
        assert_eq!(p.current, verified.current);
        assert_eq!(p.reports, verified.reports);
        let advice = p.advice.last().ok_or("missing model answer")?;
        assert_eq!(advice.screenshot.as_ref(), Some(proof));
        let trace = advice.runtime.as_ref().ok_or("missing runtime")?;
        assert_eq!(trace.backend, backend);
        assert!(!trace.assets.is_empty());
        let stats = trace.metrics.as_ref().ok_or("missing measurements")?;
        let answer = advice.answer.to_lowercase();
        let matched = answer.contains(&station.to_lowercase()) && answer.contains("view map");
        hits += usize::from(matched);
        println!(
            "{backend:?} matched={matched} proof={proof} {stats:?} {:?}",
            advice.answer
        );
        previous = Some(proof.clone());
    }
    runtime.shutdown().await?;
    assert_eq!(hits, 2, "Both independent image questions must match");
    Ok(())
}

#[tokio::test]
#[ignore = "isolated guest with Rust, Cargo, rustfmt, Clippy, GCC and the test-only SSH envelope"]
async fn dev_006_dev_018_guest_locked_build() -> Test {
    use std::collections::BTreeMap;
    require_isolated_desktop()?;
    let dir = TempDirGuard::new("locked-build")?;
    let cfg = test_config(dir.path());
    let firewall = Arc::new(FixtureFirewall::default());
    let guest = offline_client(dir.path(), Some(firewall.clone()))?;
    let store = SqliteTaskStore::connect(SqliteStorageConfig::new(
        &cfg.storage.database_path,
        &cfg.storage.artifact_dir,
    ))
    .await?;
    let runtime = ApplicationRuntime::start_with_deps(
        cfg,
        Arc::new(MockInferenceEngine::new(
            test_inference_config(),
            "untrusted",
        )),
        guest,
        StorageBundle::from_store(Arc::new(store)),
        true,
    )
    .await?;
    let s = runtime.service();
    let mut project = sample();
    let recipes = [
        Recipe::CargoFetch,
        Recipe::CargoFmt,
        Recipe::CargoClippy,
        Recipe::CargoBuild,
        Recipe::CargoTest,
        Recipe::CargoRun,
    ];
    project.brief.checks = recipes.to_vec();
    project.brief.criteria = vec![
        "output test result: ok".into(),
        "output Verification example".into(),
        "contains result.txt | written offline".into(),
    ];
    let id = s.clone().create(project).await?;
    let p = get(&s, &id).await?;
    let lock = b"version = 3\n\n[[package]]\nname = \"fixture\"\nversion = \"0.1.0\"\n";
    let tree = SourceTree::validated(BTreeMap::from([
        (
            "Cargo.toml".into(),
            b"[package]\nname=\"fixture\"\nversion=\"0.1.0\"\nedition=\"2021\"\n".to_vec(),
        ),
        ("Cargo.lock".into(), lock.to_vec()),
        (
            "src/main.rs".into(),
            br#"fn main() -> std::io::Result<()> {
    println!("Verification example");
    std::fs::write("result.txt", "written offline")
}
#[test]
fn offline() {
    assert_eq!(std::env::var("CARGO_NET_OFFLINE").as_deref(), Ok("true"));
    assert!(!std::path::Path::new("/home/tester").exists());
}
"#
            .to_vec(),
        ),
    ]))?;
    let review = act(&s, &p, upload(&p, "base.zip", tree.to_zip()?)).await?;
    let checks = settled(&s, &review).await?;
    assert_eq!(firewall.uses.load(Ordering::SeqCst), 0);
    let verified = settled(&s, &checks).await?;
    assert_eq!(firewall.uses.load(Ordering::SeqCst), 1);
    assert!(!firewall.enabled.load(Ordering::SeqCst));
    let report = verified
        .reports
        .last()
        .ok_or_else(|| verified.task.note.clone())?;
    assert_eq!(
        verified.task.state,
        TaskState::Completed,
        "{} {report:?}",
        verified.task.note
    );
    assert_eq!(report.commands.len(), recipes.len());
    for (actual, expected) in report.commands.iter().zip(recipes) {
        assert_eq!(actual.recipe, expected);
        assert!(actual.successful());
        assert!(actual.duration_ms > 0);
        assert!(!actual.truncated);
        println!("{expected:?} {} ms", actual.duration_ms);
    }
    let checked = report.commands[0]
        .lock
        .as_ref()
        .ok_or("no lockfile evidence")?;
    assert_eq!(checked.before, rusted_workspace::project::digest(lock));
    assert_eq!(checked.after.as_ref(), Some(&checked.before));
    assert!(report.commands[1..].iter().all(|c| c.lock.is_none()));
    runtime.shutdown().await?;
    Ok(())
}

pub(super) async fn resume_with_guest(
    cfg: &AppConfig,
    guest: Arc<dyn GuestRuntimeClient>,
) -> Test<ApplicationRuntime> {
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
        guest,
        StorageBundle::from_store(Arc::new(store)),
        true,
    )
    .await?)
}

#[tokio::test]
#[ignore = "requires an isolated disposable Ubuntu guest with the current helper and Make"]
async fn sys_011_guest_build_enospc_preserves_checkpoint_after_restart() -> Test {
    require_isolated_desktop()?;
    let dir = TempDirGuard::new("guest-build-enospc")?;
    let mut cfg = test_config(dir.path());
    cfg.vm.network_egress_enabled = false;
    let guest = offline_client(dir.path(), None)?;
    let first = resume_with_guest(&cfg, guest.clone()).await?;
    let s = first.service();
    let mut new = sample();
    new.brief.checks = vec![Recipe::MakeTest, Recipe::MakeRun];
    new.brief.criteria = vec!["file notes.txt".into(), "output finished".into()];
    let id = s.clone().create(new).await?;
    let empty = get(&s, &id).await?;
    // Write only inside the guest command's own 128 MiB tmpfs. Verify the
    // mount before allocating, and cap each file well below RLIMIT_FSIZE.
    let makefile = concat!(
        "test:\n",
        "\t@test \"$$(stat -f -c %T /tmp)\" = tmpfs\n",
        "\t@test \"$$(df -B1 --output=size /tmp | tail -1)\" -eq 134217728\n",
        "\t@echo generated >notes.txt\n",
        "\t@dd if=/dev/zero of=/tmp/first bs=1M count=70 status=none\n",
        "\t@dd if=/dev/zero of=/tmp/second bs=1M count=70 status=none\n",
        "run:\n\t@echo finished\n"
    );
    let tree = SourceTree::validated(BTreeMap::from([
        ("Makefile".into(), makefile.as_bytes().to_vec()),
        ("notes.txt".into(), b"preserve original\n".to_vec()),
    ]))?;
    let change = act(&s, &empty, upload(&empty, "base.zip", tree.to_zip()?)).await?;
    let checks = settled(&s, &change).await?;
    let failed = settled(&s, &checks).await?;
    assert_eq!(failed.task.state, TaskState::Failed, "{}", failed.task.note);
    let report = failed.reports.last().ok_or("missing disk failure")?;
    assert_eq!(report.commands.len(), 1);
    let command = &report.commands[0];
    eprintln!("Disk check: {command:?}");
    assert_eq!(command.exit_code, Some(2));
    assert!(command.stderr.contains("No space left on device"));
    assert_eq!(failed.current, checks.current);
    assert_eq!(failed.task.spent.commands, 1);
    drop(s);
    first.shutdown().await?;
    let second = resume_with_guest(&cfg, guest).await?;
    let s = second.service();
    let reopened = get(&s, &id).await?;
    assert_eq!(reopened.current, checks.current);
    assert_eq!(reopened.checkpoints, checks.checkpoints);
    assert_eq!(reopened.task.state, TaskState::Failed);
    assert_eq!(reopened.task.spent.commands, 1);
    let archive = s.download(&id, "source").await?;
    assert_eq!(SourceTree::from_zip(&archive.bytes)?.files(), tree.files());
    second.shutdown().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated disposable Ubuntu guest with the current helper and Make"]
async fn sys_004_interrupted_guest_check_recovers_receipt_without_replay() -> Test {
    let dir = TempDirGuard::new("guest-receipt-restart")?;
    let mut cfg = test_config(dir.path());
    cfg.vm.network_egress_enabled = false;
    let guest = offline_client(dir.path(), None)?;
    let first = resume_with_guest(&cfg, guest.clone()).await?;
    let s = first.service();
    let mut new = sample();
    new.brief.checks = vec![Recipe::MakeTest];
    new.brief.criteria = vec!["contains ledger.txt | executed".into()];
    let id = s.clone().create(new).await?;
    let empty = get(&s, &id).await?;
    let tree = SourceTree::validated(BTreeMap::from([(
        "Makefile".into(),
        b"test:\n\t@echo executed >>ledger.txt\n\t@echo done\n".to_vec(),
    )]))?;
    let change = act(&s, &empty, upload(&empty, "base.zip", tree.to_zip()?)).await?;
    let mut checks = settled(&s, &change).await?;
    let (approval, auth) = durable_claim(&s, &mut checks).await?;
    let vault = rusted_workspace::project::ProjectVault::open(&cfg.storage.artifact_dir, &id)?;
    // Only the durable dispatch is visible to the restarted service. Leave the
    // successful read-back uncommitted so it cannot certify the objective.
    let outcome = rusted_tools::project::run_checks(
        guest.clone(),
        &checks,
        vault,
        auth,
        &CancellationToken::new(),
    )
    .await?;
    assert!(outcome.findings.iter().all(|f| f.passed == Some(true)));
    let receipt = outcome.commands.first().ok_or("missing command")?;
    assert_eq!(receipt.exit_code, Some(0));
    first.shutdown().await?;
    drop((s, first));
    let second = resume_with_guest(&cfg, guest.clone()).await?;
    let s = second.service();
    let recovered = get(&s, &id).await?;
    assert_eq!(recovered.task.state, TaskState::Failed);
    assert_eq!(recovered.task.spent.commands, 1);
    assert!(
        recovered.uncertain.is_none()
            && recovered.pending.is_none()
            && recovered.in_flight.is_none()
    );
    let report = recovered
        .reports
        .last()
        .ok_or_else(|| recovered.task.note.clone())?;
    assert_eq!(report.commands, outcome.commands);
    assert!(report.findings.is_empty());
    let events = s.storage.projects.project_events(&id).await?;
    assert_eq!(
        events.last().and_then(|e| e.review.as_ref()),
        Some(&ReviewUpdate::Interrupted(approval))
    );
    assert!(act(&s, &change, decision(&change)?).await.is_err());
    let bytes = guest
        .read_file(
            format!("{}/ledger.txt", receipt.directory),
            256,
            Duration::from_secs(5),
        )
        .await?;
    assert_eq!(bytes, b"executed\n");
    second.shutdown().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires an isolated disposable Ubuntu guest with the current helper and Make"]
async fn sys_010_dev_013_takeover_during_guest_command_does_not_replay() -> Test {
    let dir = TempDirGuard::new("guest-stop")?;
    let mut cfg = test_config(dir.path());
    cfg.vm.network_egress_enabled = false;
    let guest = offline_client(dir.path(), None)?;
    let runtime = resume_with_guest(&cfg, guest.clone()).await?;
    let s = runtime.service();
    let mut new = sample();
    new.brief.checks = vec![Recipe::MakeTest];
    new.brief.limits.command_secs = 45;
    new.brief.criteria = vec!["contains ledger.txt | finished".into()];
    let id = s.clone().create(new).await?;
    let empty = get(&s, &id).await?;
    assert!(act(&s, &empty, ProjectAction::InspectCheck).await.is_err());
    let tree = SourceTree::validated(BTreeMap::from([(
        "Makefile".into(),
        b"test:\n\t@echo begun >>ledger.txt\n\t@sleep 30\n\t@echo finished >>ledger.txt\n".to_vec(),
    )]))?;
    let change = act(&s, &empty, upload(&empty, "base.zip", tree.to_zip()?)).await?;
    let checks = settled(&s, &change).await?;
    let claim = checks.pending.as_ref().ok_or("check review missing")?;
    let run = rusted_tools::project::run_id(claim);
    let path = format!("engineering/{run}/source/ledger.txt");
    let started = act(&s, &checks, decision(&checks)?).await?;
    assert!(started.in_flight.is_some());
    let wait = Duration::from_millis(200);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        if let Ok(bytes) = guest
            .read_file(path.clone(), 256, Duration::from_secs(2))
            .await
        {
            assert_eq!(bytes, b"begun\n");
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "Command never began"
        );
        tokio::time::sleep(wait).await;
    }
    let _ = act(&s, &started, ProjectAction::Pause).await?;
    let mut stopped = get(&s, &id).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
    while stopped.in_flight.is_some() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "Cancellation not acknowledged"
        );
        tokio::time::sleep(wait).await;
        stopped = get(&s, &id).await?;
    }
    assert!(stopped.paused);
    assert_eq!(stopped.task.state, TaskState::Cancelled);
    if stopped.uncertain.is_some() {
        tokio::time::sleep(Duration::from_secs(1)).await;
        stopped = act(&s, &stopped, ProjectAction::InspectCheck).await?;
    }
    assert!(stopped.uncertain.is_none(), "{}", stopped.task.note);
    assert_eq!(stopped.reports.len(), 1);
    let report = &stopped.reports[0];
    assert_eq!(report.approval_id, claim.request.approval_id);
    assert!(report.findings.is_empty());
    assert_eq!(report.commands.len(), 1);
    assert!(!report.commands[0].successful());
    assert_eq!(stopped.task.spent.commands, 1);
    assert!(
        act(&s, &stopped, ProjectAction::InspectCheck)
            .await
            .is_err()
    );
    assert_eq!(
        guest.read_file(path, 256, Duration::from_secs(2)).await?,
        b"begun\n"
    );
    runtime.shutdown().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "isolated QEMU website fixture and RUSTED_GROUNDING_DIR/proof.png test capture"]
async fn web_fixture_dev_003_portfolio() -> Test {
    assert_eq!(std::env::var("RUSTED_V2_TEST_ACCOUNT")?, "tester");
    let routes = std::fs::read_to_string("/proc/net/route")?;
    assert!(
        routes
            .lines()
            .skip(1)
            .all(|s| s.split_whitespace().next() == Some("rustedtap0")
                && s.split_whitespace().nth(1) != Some("00000000"))
    );
    let dir = TempDirGuard::new("v2-portfolio")?;
    let mut cfg = test_config(dir.path());
    cfg.vm.network_egress_enabled = false;
    let firewall = Arc::new(FixtureFirewall::default());
    let guest = offline_client(dir.path(), Some(firewall.clone()))?;
    let runtime = resume_with_guest(&cfg, guest.clone()).await?;
    let s = runtime.service();
    let reference =
        std::path::PathBuf::from(std::env::var("RUSTED_GROUNDING_DIR")?).join("proof.png");
    let png = std::fs::read(reference)?;
    let digest = rusted_workspace::project::digest(&png);
    let mut project = sample();
    project.brief.objective =
        "Create a portfolio for Avery Jordan with a Release notes project.".into();
    project.brief.dossier = "Use only the supplied profile and design. Include Open report.".into();
    project.brief.criteria = vec![
        "contains dist/index.html | Avery Jordan".into(),
        "contains dist/index.html | Open report".into(),
        "contains dist/report.html | First guest build".into(),
        "output Portfolio built".into(),
    ];
    project.conversation = Conversation {
        signed_out: None,
        account: "Atlas".into(),
        profile: format!("portfolio-{}", std::process::id()),
        url: "https://chatgpt.com/c/portfolio".into(),
    };
    project.brief.mode = Reasoning::ChatGptWeb;
    project.brief.checks = vec![Recipe::MakeTest];
    project.brief.limits.browser_secs = 45;
    project.references = vec![
        ("design.png".into(), png),
        ("private.txt".into(), b"UNSELECTED".to_vec()),
    ];
    let id = s.clone().create(project).await?;
    let initial = get(&s, &id).await?;
    let review = act(
        &s,
        &initial,
        ProjectAction::Send {
            references: vec![digest.clone()],
            context: Default::default(),
        },
    )
    .await?;
    let candidate = settled(&s, &review).await?;
    let receipt = candidate
        .turns
        .last()
        .ok_or_else(|| candidate.task.note.clone())?;
    assert_eq!(
        receipt.status,
        BrowserStatus::Complete,
        "{}",
        candidate.task.note
    );
    assert_eq!(receipt.conversation, "https://chatgpt.com/c/portfolio");
    assert_eq!(receipt.references.len(), 1);
    assert_eq!(receipt.references[0].sha256, digest);
    assert_eq!(
        receipt.artifacts.first().map(|f| f.name.as_str()),
        Some("portfolio.zip")
    );
    assert!(candidate.current.files.is_empty());
    let checks = settled(&s, &candidate).await?;
    let done = settled(&s, &checks).await?;
    assert_eq!(done.task.state, TaskState::Completed, "{}", done.task.note);
    assert_eq!(done.current.files.len(), 3);
    let report = done.matching_report().ok_or("No report")?;
    assert_eq!(report.findings.len(), 4);
    assert!(report.findings.iter().all(|f| f.passed == Some(true)));
    assert_eq!(firewall.uses.load(Ordering::SeqCst), 1);
    assert!(!firewall.enabled.load(Ordering::SeqCst));
    let zip = s.download(&id, "source").await?;
    let tree = SourceTree::from_zip(&zip.bytes)?;
    assert!(tree.files().contains_key("index.html") && !tree.files().contains_key("private.txt"));
    runtime.shutdown().await?;
    Ok(())
}

// This opt-in fixture creates only a new scratch project. The child never
// selects or approves a project supplied by an operator.
async fn crash_fixture_controller(root: &Path) -> Test {
    std::fs::create_dir(root)?;
    let cfg = test_config(root);
    let guest = offline_client(root, None)?;
    let app = resume_with_guest(&cfg, guest).await?;
    let service = app.service();
    let mut new = sample();
    new.brief.checks = vec![Recipe::MakeTest];
    new.brief.criteria = vec!["contains ledger.txt | finished".into()];
    let id = service.clone().create(new).await?;
    let empty = get(&service, &id).await?;
    let tree = SourceTree::validated(BTreeMap::from([(
        "Makefile".into(),
        b"test:\n\t@echo begun >>ledger.txt\n\t@sleep 9\n\t@echo finished >>ledger.txt\n".to_vec(),
    )]))?;
    let change = act(&service, &empty, upload(&empty, "base.zip", tree.to_zip()?)).await?;
    let checks = settled(&service, &change).await?;
    let claim = checks.pending.as_ref().ok_or("expected check review")?;
    let run = rusted_tools::project::run_id(claim);
    let started = act(&service, &checks, decision(&checks)?).await?;
    assert_eq!(started.in_flight.as_ref(), Some(claim));
    // Publish the original ID only after the durable claim was read back.
    let marker = root.join("running.tmp");
    std::fs::write(
        &marker,
        serde_json::to_vec(&(id, run, &claim.request.approval_id))?,
    )?;
    std::fs::rename(marker, root.join("running"))?;
    tokio::time::sleep(Duration::from_secs(45)).await;
    Err("controller was not interrupted during the fixture".into())
}

#[tokio::test]
#[ignore = "SIGKILL of a throwaway controller, requires the isolated offline guest and Make"]
async fn sys_004_terminate_controller_during_guest_make() -> Test {
    use std::os::unix::process::ExitStatusExt;
    const CHILD: &str = "RUSTED_V2_DISPOSABLE_CONTROLLER";
    if std::env::var_os(CHILD).is_some() {
        return crash_fixture_controller(&std::env::current_dir()?.join("controller")).await;
    }
    let dir = TempDirGuard::new("controller-kill")?;
    let guest = offline_client(dir.path(), None)?;
    let root = dir.path().join("controller");
    let keys = PathBuf::from(std::env::var("RUSTED_V2_TEST_SSH_DIR")?).canonicalize()?;
    let mut child = tokio::process::Command::new(std::env::current_exe()?)
        .args([
            "--ignored",
            "--exact",
            "orchestrator::tests::projects::guest::sys_004_terminate_controller_during_guest_make",
            "--nocapture",
        ])
        .current_dir(dir.path())
        .env(CHILD, "1")
        .env("RUSTED_V2_TEST_SSH_DIR", keys)
        .kill_on_drop(true)
        .spawn()?;
    let pause = Duration::from_millis(160);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(26);
    let marker = root.join("running");
    while !marker.exists() {
        assert!(
            child.try_wait()?.is_none(),
            "controller stopped before dispatch"
        );
        assert!(tokio::time::Instant::now() < deadline, "no active dispatch");
        tokio::time::sleep(pause).await;
    }
    let (id, run, approval): (String, String, String) =
        serde_json::from_slice(&std::fs::read(marker)?)?;
    let path = format!("engineering/{run}/source/ledger.txt");
    loop {
        if let Ok(bytes) = guest
            .read_file(path.clone(), 128, Duration::from_secs(2))
            .await
        {
            assert_eq!(bytes, b"begun\n");
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the guest never started"
        );
        tokio::time::sleep(pause).await;
    }
    child.kill().await?;
    assert_eq!(child.wait().await?.signal(), Some(9));
    let restarted = resume_with_guest(&test_config(&root), guest.clone()).await?;
    let service = restarted.service();
    let mut recovered = get(&service, &id).await?;
    assert_eq!(recovered.task.state, TaskState::Failed);
    assert_eq!(recovered.task.spent.commands, 1);
    assert!(recovered.pending.is_none() && recovered.in_flight.is_none());
    let events = service.storage.projects.project_events(&id).await?;
    assert_eq!(
        events.last().and_then(|e| e.review.as_ref()),
        Some(&ReviewUpdate::Interrupted(approval.clone()))
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(16);
    while recovered.uncertain.is_some() {
        assert!(
            act(&service, &recovered, ProjectAction::Check)
                .await
                .is_err()
        );
        assert!(
            tokio::time::Instant::now() < deadline,
            "{}",
            recovered.task.note
        );
        tokio::time::sleep(Duration::from_millis(800)).await;
        recovered = act(&service, &recovered, ProjectAction::InspectCheck).await?;
    }
    assert_eq!(recovered.reports.len(), 1);
    let report = &recovered.reports[0];
    assert_eq!(report.approval_id, approval);
    assert_eq!(report.commands.len(), 1);
    assert!(report.findings.is_empty());
    assert_eq!(recovered.task.state, TaskState::Failed);
    assert_eq!(recovered.task.spent.commands, 1);
    let bytes = guest.read_file(path, 128, Duration::from_secs(3)).await?;
    if report.commands[0].successful() {
        assert_eq!(bytes, b"begun\nfinished\n");
    } else {
        assert_eq!(bytes, b"begun\n");
    }
    restarted.shutdown().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "needs the disposable guest to exercise asynchronous Git staging"]
async fn sys_010_cancel_patch_before_commit_and_reopen() -> Test {
    let dir = TempDirGuard::new("stop-patch")?;
    let cfg = test_config(dir.path());
    let guest = offline_client(dir.path(), None)?;
    let first = resume_with_guest(&cfg, guest.clone()).await?;
    let service = first.service();
    let id = service.clone().create(sample()).await?;
    let empty = get(&service, &id).await?;
    let base = SourceTree::validated(BTreeMap::from([(
        "notes.txt".into(),
        b"line one\n".to_vec(),
    )]))?;
    let change = act(&service, &empty, upload(&empty, "base.zip", base.to_zip()?)).await?;
    let checks = settled(&service, &change).await?;
    let failed = settled(&service, &checks).await?;
    assert_eq!(failed.task.state, TaskState::Failed);
    let proposed = act(
        &service,
        &failed,
        upload(
            &failed,
            "feature.patch",
            b"--- a/notes.txt\n+++ b/notes.txt\n@@ -1 +1,2 @@\n line one\n+line two\n".to_vec(),
        ),
    )
    .await?;
    let applying = act(&service, &proposed, decision(&proposed)?).await?;
    assert!(applying.in_flight.as_ref().is_some_and(|claim| matches!(
        claim.operation,
        Operation::Apply {
            git_check: Some(_),
            ..
        }
    )));
    let mut cancelled = act(&service, &applying, ProjectAction::Cancel).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while cancelled.in_flight.is_some() {
        assert!(tokio::time::Instant::now() < deadline, "patch did not stop");
        tokio::time::sleep(Duration::from_millis(150)).await;
        cancelled = get(&service, &id).await?;
    }
    assert_eq!(cancelled.task.state, TaskState::Cancelled);
    first.shutdown().await?;
    drop((service, first));
    let second = resume_with_guest(&cfg, guest).await?;
    let service = second.service();
    let restored = get(&service, &id).await?;
    assert_eq!(restored.current, failed.current);
    assert_eq!(restored.checkpoints, failed.checkpoints);
    assert_eq!(restored.task.state, TaskState::Cancelled);
    assert_eq!(
        restored.changes.last().and_then(|c| c.accepted),
        Some(false)
    );
    assert!(
        restored.pending.is_none() && restored.in_flight.is_none() && restored.uncertain.is_none()
    );
    assert!(
        act(&service, &restored, decision(&proposed)?)
            .await
            .is_err()
    );
    second.shutdown().await?;
    Ok(())
}
