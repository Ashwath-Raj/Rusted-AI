//! Drive the normal Control Room from a browser inside the same isolated
//! network namespace as the test runner. Only the guest site is a fixture.
use super::*;

#[tokio::test]
#[ignore = "interactive Control Room, isolated desktop and fresh local_engineering_site"]
async fn web_fixture_control_room() -> Test {
    require_isolated_desktop()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let dir = TempDirGuard::new("room-repair")?;
    let mut cfg = test_config(dir.path());
    cfg.control_room.port = addr.port();
    cfg.vm.network_egress_enabled = false;
    let firewall = Arc::new(FixtureFirewall::default());
    let guest = offline_client(dir.path(), Some(firewall.clone()))?;
    let runtime = resume_with_guest(&cfg, guest).await?;
    let service = runtime.service();
    eprintln!("Isolated Control Room http://{addr}/projects/start");
    // A follow-up objective gives the operator time to inspect the verified
    // checkpoint and download the delivery before this temporary server exits.
    let outcome: Test<Project> = tokio::select! {
        served = rusted_api::serve_on_listener(listener, runtime.control_room_app_state()) => {
            served.map_err(Box::<dyn std::error::Error>::from)
                .and_then(|()| Err("server stopped before the follow-up".into()))
        }
        _ = tokio::time::sleep(Duration::from_secs(270)) => Err("Control Room exercise timed out".into()),
        project = follow_up(&service) => project,
    };
    runtime.shutdown().await?;
    let p = outcome?;
    assert!(!firewall.enabled.load(Ordering::SeqCst));
    assert_eq!(firewall.uses.load(Ordering::SeqCst), 2);
    assert_eq!(p.history.len(), 1);
    assert_eq!(p.history[0].state, TaskState::Completed);
    assert_eq!(p.history[0].spent.turns, 2);
    assert_eq!(p.task.brief.mode, Reasoning::Local);
    assert_eq!(p.checkpoints.len(), 3);
    assert_eq!(p.turns.len(), 2);
    assert_eq!(p.reports.len(), 2);
    assert_eq!(p.changes.len(), 2);
    for (i, (name, code)) in [("base.zip", 2), ("fix.patch", 0)].iter().enumerate() {
        let turn = &p.turns[i];
        assert_eq!(turn.conversation, p.conversation.url);
        assert!(turn.submitted && turn.observed_prompt.as_ref() == Some(&turn.prompt));
        assert_eq!(turn.status, BrowserStatus::Complete);
        assert_eq!(turn.artifacts.len(), 1);
        let change = &p.changes[i];
        assert_eq!(change.artifact.name, *name);
        assert_eq!(change.artifact.sha256, turn.artifacts[0].sha256);
        assert_eq!(change.accepted, Some(true));
        assert_eq!(change.result.tree, p.checkpoints[i + 1].tree);
        assert_eq!(p.reports[i].commands.len(), 1);
        assert_eq!(p.reports[i].commands[0].recipe, Recipe::MakeTest);
        assert_eq!(p.reports[i].commands[0].exit_code, Some(*code));
    }
    assert_ne!(p.turns[0].response, p.turns[1].response);
    assert_eq!(p.turns[0].references.len(), 1);
    assert_eq!(p.turns[1].references.len(), 1);
    assert_eq!(p.turns[1].references[0].sha256, p.changes[0].diff);
    assert_eq!(p.current.tree, p.checkpoints[2].tree);
    Ok(())
}

async fn follow_up(s: &ComposedTaskService) -> Test<Project> {
    let mut revision = None;
    loop {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let listing = s.view(None, ProjectQuery::default()).await?;
        if let Some(item) = listing.projects.first()
            && revision != Some(item.revision)
        {
            revision = Some(item.revision);
            let p = get(s, &item.id).await?;
            if !p.history.is_empty() {
                return Ok(p);
            }
        }
    }
}
