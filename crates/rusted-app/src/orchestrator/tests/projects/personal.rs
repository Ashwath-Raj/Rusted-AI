use super::*;
use rusted_tools::project::personal as browser;
use rusted_types::personal::*;

pub(super) const JOB: &str =
    "https://jobs.lever.co/test/01234567-abcd-1234-bcab-123456789012/apply";
pub(super) fn private(request: PrivateCommand) -> ProjectAction {
    ProjectAction::Private { request }
}
pub(super) fn request(purpose: Purpose) -> ProjectAction {
    private(PrivateCommand::Review { purpose })
}

pub(super) fn example() -> NewProject {
    let mut project = sample();
    project.references=vec![
        ("profile.json".into(),br#"{"Full name":"Jamie Lee","Skills":["Rust","SQL"]}"#.to_vec()),
        ("resume.txt".into(),b"City: Pune\nEmail: jamie@example.test\n".to_vec()),
        ("roles.json".into(),format!(r#"[{{"title":"Developer","employer":"Example","location":"Pune","requirements":["Rust","Go"],"url":"{JOB}"}},{{"title":"Designer","employer":"Studio","location":"Remote","requirements":["Sketch"]}}]"#).into_bytes()),
    ];
    project
}

pub(super) async fn prepare_facts(s: &Arc<ComposedTaskService>, p: &Project) -> Test<Project> {
    let mut p = p.clone();
    for source in p
        .references
        .iter()
        .take(2)
        .map(|r| r.sha256.clone())
        .collect::<Vec<_>>()
    {
        p = act(s, &p, private(PrivateCommand::Import { source })).await?;
    }
    assert_eq!(p.personal.facts.len(), 4);
    assert!(p.personal.facts.iter().all(|f| f.confirmed.is_none()));
    let source = p.references[2].sha256.clone();
    p = act(
        s,
        &p,
        private(PrivateCommand::Search {
            source,
            query: "developer pune".into(),
        }),
    )
    .await?;
    assert_eq!(p.personal.matches.roles.len(), 1);
    assert_eq!(
        p.personal.matches.roles[0].gaps(&p.personal.facts),
        ["Rust", "Go"]
    );
    assert!(
        act(s, &p, application("Full name: Jamie Lee", false))
            .await
            .is_err()
    );
    for i in 0..4 {
        let value = if i == 0 {
            "Jamie L".into()
        } else {
            p.personal.facts[i].original.clone()
        };
        p = act(s, &p, private(PrivateCommand::Confirm { index: i, value })).await?;
    }
    assert_eq!(p.personal.facts[0].original, "Jamie Lee");
    assert_eq!(p.personal.facts[0].confirmed.as_deref(), Some("Jamie L"));
    assert_eq!(p.personal.matches.roles[0].gaps(&p.personal.facts), ["Go"]);
    assert!(!rusted_agent::project::handoff(&p).contains("Jamie"));
    Ok(p)
}

pub(super) fn application(answers: &str, attachment: bool) -> ProjectAction {
    private(PrivateCommand::Apply {
        profile: format!("job-{}", std::process::id()),
        role: 0,
        answers: answers.into(),
        attachment: attachment
            .then(|| rusted_workspace::project::digest(b"City: Pune\nEmail: jamie@example.test\n")),
    })
}

pub(super) fn contact(number: &str) -> ProjectAction {
    private(PrivateCommand::Contact {
        profile: format!("private-{}", std::process::id()),
        contact: "Alex".into(),
        number: number.into(),
    })
}

#[tokio::test]
async fn ext_001_002_003_004_sources_gaps_and_gate() -> Test {
    let dir = TempDirGuard::new("personal-directory")?;
    let rt = runtime(&test_config(dir.path())).await?;
    let s = rt.service();
    let id = s.clone().create(example()).await?;
    let p = prepare_facts(&s, &get(&s, &id).await?).await?;
    for unsupported in [
        "Degree: MSc",
        "Certification: Cloud expert",
        "Internship: Example",
        "Full name: Jamie Lee",
        "Skills: Rust, SQL, Go",
    ] {
        assert!(act(&s, &p, application(unsupported, false)).await.is_err());
    }
    let p = act(
        &s,
        &p,
        application("Full name: Jamie L\nEmail: jamie@example.test", true),
    )
    .await?;
    assert!(act(&s, &p, request(Purpose::Submit)).await.is_err());
    assert!(act(&s, &p, request(Purpose::Prepare)).await.is_err());
    let review = act(&s, &p, request(Purpose::Inspect)).await?;
    let pending = review.pending.as_ref().ok_or("missing review")?;
    assert!(!serde_json::to_string(&pending.request)?.contains("jamie"));
    assert!(matches!(
        pending.operation,
        Operation::Private {
            purpose: Purpose::Inspect,
            ..
        }
    ));
    let held = act(&s, &review, decision(&review)?).await?;
    assert_eq!(held.task.state, TaskState::Blocked);
    assert!(held.personal.submissions.is_empty());
    let events = s.storage.projects.project_events(&id).await?;
    assert!(
        events
            .iter()
            .all(|e| !e.note.to_lowercase().contains("jamie"))
    );
    for item in ["summary", "report"] {
        let result = String::from_utf8(s.download(&id, item).await?.bytes)?;
        assert!(!result.to_lowercase().contains("jamie"));
        assert!(result.contains("Unverified"));
    }
    rt.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn ext_005_006_007_exactly_bound_submission_across_restart_and_projects() -> Test {
    let dir = TempDirGuard::new("private-restart")?;
    let cfg = test_config(dir.path());
    let first = runtime(&cfg).await?;
    let s = first.service();
    let mut saved = String::new();
    for round in 0..2 {
        let id = s.clone().create(sample()).await?;
        let p = get(&s, &id).await?;
        assert!(act(&s, &p, contact("Alex")).await.is_err());
        let mut p = act(&s, &p, contact("+12025550103")).await?;
        let compose = private(PrivateCommand::Compose {
            text: "Check the draft.".into(),
        });
        assert!(act(&s, &p, compose.clone()).await.is_err());
        // Simulate the separately tested guest observation and preparation.
        p.personal.observed = Some(Observation::Identified);
        save(&s, &mut p).await?;
        let mut p = act(&s, &p, compose).await?;
        p.personal.observed = Some(Observation::Prepared);
        p.personal.prepared = Some("a".repeat(64));
        save(&s, &mut p).await?;
        let mut p = act(&s, &p, request(Purpose::Submit)).await?;
        let approval = p
            .pending
            .as_ref()
            .ok_or("missing review")?
            .request
            .approval_id
            .clone();
        let _auth = rusted_agent::project::claim(
            &mut p,
            &s.build_policy_context(None),
            &approval,
            epoch_secs(),
        )?;
        for number in [true, false] {
            let mut altered = p.clone();
            let draft = altered.personal.draft.as_mut().ok_or("missing draft")?;
            let Material::Message {
                number: target,
                text,
                ..
            } = &mut draft.material
            else {
                return Err("not a message".into());
            };
            if number {
                *target = "+12025550104".into();
            } else {
                text.push('!');
            }
            assert!(browser::reserve(&mut altered, epoch_secs()).is_err());
        }
        browser::reserve(&mut p, epoch_secs()).map_err(std::io::Error::other)?;
        p.private_session = true;
        if round == 1 {
            assert!(save(&s, &mut p).await.is_err());
            assert!(get(&s, &id).await?.personal.submissions.is_empty());
        } else {
            saved = id.clone();
            save(&s, &mut p).await?;
        }
    }
    first.shutdown().await?;
    drop(s);
    drop(first);
    let second = runtime(&cfg).await?;
    let s = second.service();
    let p = get(&s, &saved).await?;
    assert!(p.uncertain.is_some());
    assert_eq!(p.personal.submissions.len(), 1);
    assert!(p.personal.submissions[0].confirmed.is_none());
    assert!(act(&s, &p, request(Purpose::Submit)).await.is_err());
    assert!(
        act(
            &s,
            &p,
            ProjectAction::Reconcile {
                observation: "Probably okay".into()
            }
        )
        .await
        .is_err()
    );
    let review = act(&s, &p, request(Purpose::Inspect)).await?;
    assert!(matches!(
        review.pending.as_ref().map(|c| &c.operation),
        Some(Operation::Private {
            purpose: Purpose::Inspect,
            ..
        })
    ));
    second.shutdown().await?;
    Ok(())
}

async fn save(s: &ComposedTaskService, p: &mut Project) -> Test {
    p.revision += 1;
    let event = ProjectEvent {
        tree: Some(p.current.tree.clone()),
        request: p.pending.as_ref().map(|r| r.request.clone()),
        review: None,
        revision: p.revision,
        task_id: p.task.id.clone(),
        state: p.task.state,
        at: p.updated_at,
        kind: EvidenceKind::Approval,
        note: "Private test fixture.".into(),
    };
    s.storage.projects.save_project(p, &event).await?;
    Ok(())
}
