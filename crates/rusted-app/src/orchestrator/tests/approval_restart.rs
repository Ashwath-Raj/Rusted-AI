use super::*;
use rusted_storage::{SqliteStorageConfig, SqliteTaskStore};
use rusted_types::{ApprovalDecision, ApprovalRequest};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn open(cfg: &AppConfig) -> TestResult<StorageBundle> {
    let config = SqliteStorageConfig::new(&cfg.storage.database_path, &cfg.storage.artifact_dir);
    Ok(StorageBundle::from_store(Arc::new(
        SqliteTaskStore::connect(config).await?,
    )))
}

struct Interrupted {
    _dir: TempDirGuard,
    cfg: AppConfig,
    guest: Arc<FakeGuestClient>,
    request: ApprovalRequest,
}

impl Interrupted {
    async fn new(deadline: u64) -> TestResult<Self> {
        let dir = TempDirGuard::new("review")?;
        let mut cfg = test_config(dir.path());
        cfg.vm.require_guest_write_approval = true;
        cfg.limits.task_deadline_secs = deadline;
        let guest = Arc::new(FakeGuestClient::new());
        let engine = SequentialInferenceEngine::new(vec![scripted_tool_response(
            "native-write",
            "guest_fs_write",
            r#"{"path":"review.txt","contents":"one"}"#,
        )]);
        let first = ApplicationRuntime::start_with_deps(
            cfg.clone(),
            Arc::new(engine),
            guest.clone(),
            open(&cfg).await?,
            true,
        )
        .await?;
        let service = first.service();
        let mut events = service.subscribe_events(None)?;
        let task = service.submit_task(SubmitTaskRequest {
            objective: "Create guest file `review.txt` with exact contents `one`. Read it back and verify.".to_owned(),
            workspace_grant_id: None, workspace_mode: None,
        }).await?;
        let request = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(ControlRoomEvent::ApprovalRequested(req)) = events.recv().await {
                    break req;
                }
            }
        })
        .await?;
        // Drop the worker without executing orderly cancellation or modifying SQLite.
        let worker = service
            .active_tasks
            .lock()
            .map_err(|_| "lock")?
            .remove(task.task_id.as_str())
            .and_then(|mut entry| entry.join_handle.take())
            .ok_or("missing worker")?;
        worker.abort();
        let _ = worker.await;
        first.shutdown().await?;
        assert_eq!(guest.write_count.load(AtomicOrdering::SeqCst), 0);
        Ok(Self {
            _dir: dir,
            cfg,
            guest,
            request,
        })
    }

    async fn restart(&self) -> TestResult<ApplicationRuntime> {
        let engine = SequentialInferenceEngine::new(vec![
            scripted_tool_response("native-read", "guest_fs_read", r#"{"path":"review.txt"}"#),
            scripted_final_response("Verified one"),
        ]);
        Ok(ApplicationRuntime::start_with_deps(
            self.cfg.clone(),
            Arc::new(engine),
            self.guest.clone(),
            open(&self.cfg).await?,
            true,
        )
        .await?)
    }

    fn decision(&self, decision: ApprovalDecision) -> SubmitApprovalRequest {
        SubmitApprovalRequest {
            task_id: self.request.task_id.clone(),
            step_id: self.request.step_id.clone(),
            decision,
            reviewer_note: None,
        }
    }
}

#[tokio::test]
async fn restored_approval_resumes_once_and_preserves_native_write_proof() -> TestResult {
    let trial = Interrupted::new(120).await?;
    let app = trial.restart().await?;
    let service = app.service();
    let id = &trial.request.task_id;
    service.resume_task(id).await?;
    let waiting = service.get_task_detail(id).await?;
    assert_eq!(waiting.summary.state, TaskState::AwaitingApproval);
    assert_eq!(waiting.approvals[0].request, trial.request);
    assert_eq!(trial.guest.write_count.load(AtomicOrdering::SeqCst), 0);
    let (first, second) = tokio::join!(
        service.submit_approval(trial.decision(ApprovalDecision::Approved)),
        service.submit_approval(trial.decision(ApprovalDecision::Approved))
    );
    assert_ne!(first.is_ok(), second.is_ok(), "{first:?}, {second:?}");
    let detail = wait_for_terminal(&app, id).await?;
    assert_eq!(
        detail.summary.state,
        TaskState::Completed,
        "{:?}",
        detail.summary
    );
    assert_eq!(trial.guest.write_count.load(AtomicOrdering::SeqCst), 1);
    assert!(
        detail
            .audit_events
            .iter()
            .any(|e| e.kind == TaskAuditEventKind::VerificationRecorded
                && e.summary.contains("native-write")
                && e.summary.contains("native-read"))
    );
    assert!(
        detail
            .audit_events
            .windows(2)
            .all(|pair| pair[1].sequence == pair[0].sequence + 1)
    );
    app.shutdown().await?;
    let later = trial.restart().await?;
    assert!(
        later
            .service()
            .submit_approval(trial.decision(ApprovalDecision::Approved))
            .await
            .is_err()
    );
    assert_eq!(trial.guest.write_count.load(AtomicOrdering::SeqCst), 1);
    later.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn rejecting_a_recovered_review_does_not_dispatch() -> TestResult {
    let trial = Interrupted::new(120).await?;
    let app = trial.restart().await?;
    app.service()
        .submit_approval(trial.decision(ApprovalDecision::Rejected))
        .await?;
    assert_eq!(
        wait_for_terminal(&app, &trial.request.task_id)
            .await?
            .summary
            .state,
        TaskState::Cancelled
    );
    assert_eq!(trial.guest.write_count.load(AtomicOrdering::SeqCst), 0);
    app.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn revoked_or_expired_review_cannot_be_resumed() -> TestResult {
    for expired in [false, true] {
        let mut trial = Interrupted::new(if expired { 2 } else { 120 }).await?;
        if expired {
            tokio::time::sleep(Duration::from_millis(2050)).await;
        } else {
            trial.cfg.vm.require_guest_write_approval = false;
        }
        let app = trial.restart().await?;
        let id = &trial.request.task_id;
        let detail = app.service().get_task_detail(id).await?;
        assert_eq!(
            detail.summary.state,
            if expired {
                TaskState::TimedOut
            } else {
                TaskState::Blocked
            }
        );
        assert_eq!(detail.summary.pending_approval_count, 0);
        assert!(app.service().resume_task(id).await.is_err());
        assert!(
            app.service()
                .submit_approval(trial.decision(ApprovalDecision::Approved))
                .await
                .is_err()
        );
        assert_eq!(trial.guest.write_count.load(AtomicOrdering::SeqCst), 0);
        app.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn interrupted_dispatch_with_unknown_outcome_is_never_replayed() -> TestResult {
    let trial = Interrupted::new(120).await?;
    let id = &trial.request.task_id;
    let storage = open(&trial.cfg).await?;
    let events = storage.audits.list_events(id, None).await?;
    let claim = rusted_types::ApprovalRecord {
        request: trial.request.clone(),
        decision: ApprovalDecision::Approved,
        reviewer_note: None,
    };
    let event = TaskAuditEvent {
        sequence: events.last().ok_or("missing audit")?.sequence + 1,
        task_id: id.clone(),
        kind: TaskAuditEventKind::ApprovalRecorded,
        state: TaskState::AwaitingApproval,
        step_id: Some(trial.request.step_id.clone()),
        summary: "approval decision recorded: Approved".into(),
    };
    storage
        .approvals
        .resolve_approval(&claim, TaskState::Executing, &event)
        .await?;
    drop(storage);
    let app = trial.restart().await?;
    assert_eq!(
        app.service().get_task_detail(id).await?.summary.state,
        TaskState::Failed
    );
    assert!(app.service().resume_task(id).await.is_err());
    assert!(
        app.service()
            .submit_approval(trial.decision(ApprovalDecision::Approved))
            .await
            .is_err()
    );
    assert_eq!(trial.guest.write_count.load(AtomicOrdering::SeqCst), 0);
    app.shutdown().await?;
    Ok(())
}
