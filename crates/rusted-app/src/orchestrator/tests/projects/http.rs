//! The real Axum + Leptos + SQLite boundary, without binding a listening port.
use super::*;
use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
    response::Response,
};
use tower::ServiceExt;

const HOST: &str = "127.0.0.1:8484";
const ORIGIN: &str = "http://127.0.0.1:8484";

async fn text(response: Response) -> Test<String> {
    Ok(String::from_utf8(
        to_bytes(response.into_body(), 1_048_576).await?.to_vec(),
    )?)
}

#[tokio::test]
async fn project_pages_authenticate_before_disclosing_and_check_all_form_guards() -> Test {
    let dir = TempDirGuard::new("projects-http")?;
    let app = runtime(&test_config(dir.path())).await?;
    let router = rusted_api::build_router(app.control_room_app_state());
    let mut new = sample();
    new.brief.objective = "Keep this objective private <script>alert(2)</script>".into();
    let id = app.service().create(new).await?;
    let path = format!("/projects/{id}");
    let session = app.session_token_for_desktop();
    let cookie = format!("rusted_session={session}");
    let csrf = app.csrf_token_for_desktop();
    let get = |uri: &str| Request::get(uri).header(header::HOST, HOST);
    let start = router
        .clone()
        .oneshot(get("/projects/start?next=https://example.com").body(Body::empty())?)
        .await?;
    assert_eq!(start.status(), StatusCode::SEE_OTHER);
    assert_eq!(start.headers()[header::LOCATION], "/projects");
    assert_eq!(start.headers()[header::CACHE_CONTROL], "no-store");
    let issued = start.headers()[header::SET_COOKIE].to_str()?;
    assert!(issued.starts_with(&cookie) && issued.contains("HttpOnly; SameSite=Strict"));
    assert!(text(start).await?.is_empty());
    let initial = router
        .clone()
        .oneshot(
            get(&path)
                .header(header::IF_NONE_MATCH, "*")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(initial.status(), StatusCode::OK);
    assert!(!initial.headers().contains_key(header::ETAG));
    assert_eq!(initial.headers()[header::CACHE_CONTROL], "no-store");
    assert!(
        initial.headers()[header::SET_COOKIE]
            .to_str()?
            .contains("HttpOnly; SameSite=Strict")
    );
    let hint = text(initial).await?;
    assert!(hint.contains("Open local projects") && hint.contains("Open console"));
    assert!(!hint.contains(session));
    assert!(!hint.contains("private") && !hint.contains(csrf) && !hint.contains(&id));
    for subpath in ["download/report", "download/source", "screen/bad"] {
        let result = router
            .clone()
            .oneshot(get(&format!("{path}/{subpath}")).body(Body::empty())?)
            .await?;
        assert_eq!(result.status(), StatusCode::UNAUTHORIZED);
    }
    let page = router
        .clone()
        .oneshot(
            get(&path)
                .header(header::COOKIE, &cookie)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(page.status(), StatusCode::OK);
    assert_eq!(page.headers()[header::REFERRER_POLICY], "same-origin");
    let html = text(page).await?;
    assert!(html.contains("Keep this objective private") && html.contains("&lt;script"));
    assert!(!html.contains("<script>") && !html.contains(session));
    let report = router
        .clone()
        .oneshot(
            get(&format!("{path}/download/report"))
                .header(header::COOKIE, &cookie)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(report.status(), StatusCode::OK);
    assert_eq!(report.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(report.headers()[header::CACHE_CONTROL], "no-store");
    assert!(
        report.headers()[header::CONTENT_DISPOSITION]
            .to_str()?
            .starts_with("attachment;")
    );
    let form = |host: &str, origin: &str, auth: &str, token: &str, revision: &str| {
        Request::post(&path)
            .header(header::HOST, host)
            .header(header::ORIGIN, origin)
            .header(header::COOKIE, auth)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(format!(
                "revision={revision}&csrf_token={token}&action=check"
            )))
    };
    for (host, origin, auth, token, revision, status) in [
        (
            "elsewhere.invalid",
            ORIGIN,
            cookie.as_str(),
            csrf,
            "1",
            StatusCode::FORBIDDEN,
        ),
        (
            HOST,
            "https://elsewhere.invalid",
            &cookie,
            csrf,
            "1",
            StatusCode::FORBIDDEN,
        ),
        (HOST, ORIGIN, "", csrf, "1", StatusCode::UNAUTHORIZED),
        (HOST, ORIGIN, &cookie, "wrong", "1", StatusCode::FORBIDDEN),
        (
            HOST,
            ORIGIN,
            &cookie,
            csrf,
            "stale",
            StatusCode::BAD_REQUEST,
        ),
        (HOST, ORIGIN, &cookie, csrf, "0", StatusCode::CONFLICT),
        (HOST, ORIGIN, &cookie, csrf, "1", StatusCode::SEE_OTHER),
        (HOST, ORIGIN, &cookie, csrf, "1", StatusCode::CONFLICT),
    ] {
        let result = router
            .clone()
            .oneshot(form(host, origin, auth, token, revision)?)
            .await?;
        assert_eq!(result.status(), status);
    }
    let p = super::get(&app.service(), &id).await?;
    assert!(p.pending.is_some());
    assert_eq!(p.revision, 2);
    for (auth, token, expected) in [
        ("", csrf, StatusCode::UNAUTHORIZED),
        (cookie.as_str(), "other", StatusCode::FORBIDDEN),
        (&cookie, csrf, StatusCode::CONFLICT),
    ] {
        let request = Request::post(format!("{path}/play"))
            .header(header::HOST, HOST)
            .header(header::ORIGIN, ORIGIN)
            .header(header::COOKIE, auth)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(format!(
                "revision=1&csrf_token={token}&display=inline"
            )))?;
        let rejected = router.clone().oneshot(request).await?;
        assert_eq!(rejected.status(), expected);
        if expected == StatusCode::CONFLICT {
            assert!(
                !rejected.headers()[header::CONTENT_SECURITY_POLICY]
                    .to_str()?
                    .contains("media-src data:")
            );
            let body = text(rejected).await?;
            assert!(!body.contains("<audio") && body.contains("Refresh before listening"));
        }
    }
    assert_eq!(super::get(&app.service(), &id).await?.revision, 2);
    app.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn json_api_requires_separate_authorization_and_rejects_extra_fields() -> Test {
    let dir = TempDirGuard::new("projects-api")?;
    let app = runtime(&test_config(dir.path())).await?;
    let router = rusted_api::build_router(app.control_room_app_state());
    let api = "/api/v1/projects";
    let auth = format!("Bearer {}", app.session_token_for_desktop());
    let result = router
        .clone()
        .oneshot(
            Request::get(api)
                .header(header::HOST, HOST)
                .header(
                    header::COOKIE,
                    format!("rusted_session={}", app.session_token_for_desktop()),
                )
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(result.status(), StatusCode::UNAUTHORIZED);
    let post = |uri: &str| {
        Request::post(uri)
            .header(header::HOST, HOST)
            .header(header::ORIGIN, ORIGIN)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, &auth)
    };
    let body = serde_json::to_vec(&sample())?;
    let denied = router
        .clone()
        .oneshot(post(api).body(Body::from(body.clone()))?)
        .await?;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    let post = |uri: &str| post(uri).header("x-csrf-token", app.csrf_token_for_desktop());
    let created = router
        .clone()
        .oneshot(post(api).body(Body::from(body))?)
        .await?;
    assert_eq!(created.status(), StatusCode::CREATED);
    let data: serde_json::Value = serde_json::from_str(&text(created).await?)?;
    let id = data["id"].as_str().ok_or("missing project id")?;
    let uri = format!("{api}/{id}");
    let invalid = serde_json::json!({"revision":1,"command":ProjectAction::Check,"approved":true});
    let extra = router
        .clone()
        .oneshot(post(&uri).body(Body::from(invalid.to_string()))?)
        .await?;
    assert_eq!(extra.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let detail = |path: &str| {
        Request::get(path)
            .header(header::HOST, HOST)
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
    };
    let hint = router
        .clone()
        .oneshot(detail(&format!("{uri}?page_only=true"))?)
        .await?;
    assert_eq!(hint.status(), StatusCode::BAD_REQUEST);
    let view = router.oneshot(detail(&uri)?).await?;
    assert_eq!(view.status(), StatusCode::OK);
    assert_eq!(view.headers()[header::CACHE_CONTROL], "no-store");
    let v: ProjectView = serde_json::from_str(&text(view).await?)?;
    assert_eq!(v.events.len(), 1);
    assert!(!v.handoff.is_empty());
    app.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn large_library_bounds_navigation_and_keeps_complete_api_and_search_results() -> Test {
    let dir = TempDirGuard::new("project-directory")?;
    let app = runtime(&test_config(dir.path())).await?;
    let service = app.service();
    let size = limits::PROJECT_PAGE + 3;
    for n in 0..size {
        let mut new = sample();
        new.name = if n == 0 {
            "Köln 100%_ <Draft>".into()
        } else {
            format!("Workspace {n}")
        };
        new.brief.dossier = "private details hidden in the directory".into();
        service.clone().create(new).await?;
    }
    let query = |search: &str, page| ProjectQuery {
        tab: Some("all".into()),
        search: Some(search.to_owned()),
        page: Some(page),
        page_only: true,
        ..ProjectQuery::default()
    };
    let api = service
        .view(
            None,
            ProjectQuery {
                page_only: false,
                ..query("Workspace", 2)
            },
        )
        .await?;
    assert_eq!(api.projects.len(), size);
    assert!(api.directory.is_none());
    let first = service.view(None, query("", 0)).await?;
    assert_eq!(first.projects, api.projects[..limits::RECENT_PROJECTS]);
    let page = first.directory.ok_or("missing directory")?;
    assert_eq!(page.matches, size);
    assert_eq!(page.items, api.projects[..limits::PROJECT_PAGE]);
    let last = service
        .view(None, query("", usize::MAX))
        .await?
        .directory
        .ok_or("missing last page")?;
    assert_eq!(last.page, 2);
    assert_eq!(last.items, api.projects[limits::PROJECT_PAGE..]);
    let other = api.projects.last().ok_or("missing project")?;
    let selected = service
        .view(
            Some(&other.id),
            ProjectQuery {
                page_only: true,
                ..Default::default()
            },
        )
        .await?;
    assert_eq!(selected.projects.first(), Some(other));
    assert_eq!(selected.projects.len(), limits::RECENT_PROJECTS);
    let by_id = service
        .view(None, query(&other.id.to_uppercase(), 1))
        .await?
        .directory
        .ok_or("ID lookup")?;
    assert_eq!(by_id.items.as_slice(), std::slice::from_ref(other));
    assert!(
        service
            .view(None, query(&"x".repeat(101), 1))
            .await
            .is_err()
    );
    let router = rusted_api::build_router(app.control_room_app_state());
    let cookie = format!("rusted_session={}", app.session_token_for_desktop());
    let browse = |search: &str| {
        Request::get(format!("/projects?tab=all&search={search}"))
            .header(header::HOST, HOST)
            .header(header::COOKIE, &cookie)
            .body(Body::empty())
    };
    let result = router.clone().oneshot(browse("K%C3%96LN+100%25_")?).await?;
    assert_eq!(result.status(), StatusCode::OK);
    let html = text(result).await?;
    assert_eq!(html.matches("class=\"pr-entry\"").count(), 1);
    assert!(html.contains("Köln 100%_ &lt;Draft"));
    assert!(!html.contains("private details hidden"));
    let oldest = get(&service, &other.id).await?;
    let archive = SourceTree::validated(BTreeMap::from([(
        "test.txt".to_owned(),
        b"Review the change".to_vec(),
    )]))?
    .to_zip()?;
    let pending = act(&service, &oldest, upload(&oldest, "base.zip", archive)).await?;
    assert_eq!(pending.task.state, TaskState::AwaitingApproval);
    let review = service
        .view(
            None,
            ProjectQuery {
                status: ProjectFilter::Review,
                ..query("", 2)
            },
        )
        .await?
        .directory
        .ok_or("review directory")?;
    assert_eq!((review.page, review.matches), (1, 1));
    assert_eq!(review.items[0].id, other.id);
    assert_eq!(review.counts.get(&ProjectFilter::Ready), Some(&(size - 1)));
    assert_eq!(review.counts.get(&ProjectFilter::All), Some(&size));
    let html = text(router.clone().oneshot(browse("&status=review")?).await?).await?;
    assert!(html.contains("Review needed (1)") && html.contains("Clear filters"));
    assert_eq!(html.matches("class=\"pr-entry\"").count(), 1);
    let html = text(
        router
            .clone()
            .oneshot(browse(&format!("{}&status=ready", other.id))?)
            .await?,
    )
    .await?;
    assert!(html.contains("No matching projects") && html.contains("Review needed (1)"));
    let html = text(
        router
            .clone()
            .oneshot(browse("&status=ready&page=2")?)
            .await?,
    )
    .await?;
    assert!(html.contains("Page 2 of 2") && html.contains("name=\"status\" value=\"ready\""));
    assert_eq!(
        html.matches("class=\"pr-entry\"").count(),
        size - 1 - limits::PROJECT_PAGE
    );
    assert_eq!(
        router
            .clone()
            .oneshot(browse("&status=unknown")?)
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );
    let html = text(router.oneshot(browse("%22%3E%3Cscript%3E")?).await?).await?;
    assert!(html.contains("No matching projects") && !html.contains("<script>"));
    app.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn dev_001_pat_001_web_editor_only_echoes_safe_current_drafts() -> Test {
    let dir = TempDirGuard::new("edit-routes")?;
    let app = runtime(&test_config(dir.path())).await?;
    let router = rusted_api::build_router(app.control_room_app_state());
    let s = app.service();
    let id = s.clone().create(sample()).await?;
    let p = get(&s, &id).await?;
    let cookie = format!("rusted_session={}", app.session_token_for_desktop());
    let csrf = app.csrf_token_for_desktop();
    let uri = format!("/projects/{id}");
    let submit = |path: &str, input: &str, token: &str| {
        Request::post(&uri)
        .header(header::HOST,HOST).header(header::ORIGIN,ORIGIN).header(header::COOKIE,&cookie)
        .header(header::CONTENT_TYPE,"application/x-www-form-urlencoded")
        .body(Body::from(format!("action=edit_text&revision={}&csrf_token={token}&base={}&path={path}&original=&text={input}",p.revision,p.current.tree)))
    };
    let forged = router
        .clone()
        .oneshot(submit("notes.txt", "one", "wrong")?)
        .await?;
    assert!(forged.status().is_client_error());
    let bad = router
        .clone()
        .oneshot(submit(
            "..%2Fbad",
            "%3C%2Ftextarea%3E%3Cscript%3Euntrusted%3C%2Fscript%3E",
            csrf,
        )?)
        .await?;
    assert!(bad.status().is_client_error());
    assert_eq!(bad.headers()[header::CACHE_CONTROL], "no-store");
    let html = text(bad).await?;
    assert!(html.contains("Review changes") && html.contains("&lt;script&gt;untrusted"));
    assert!(!html.contains("<script>untrusted"));
    let secret = router
        .clone()
        .oneshot(submit("notes.txt", "password%3DHiddenValue", csrf)?)
        .await?;
    assert!(secret.status().is_client_error());
    assert!(!text(secret).await?.contains("HiddenValue"));
    assert_eq!(p, get(&s, &id).await?);
    let result = router
        .clone()
        .oneshot(submit("notes.txt", "line+two%0D%0A", csrf)?)
        .await?;
    assert_eq!(result.status(), StatusCode::SEE_OTHER);
    assert!(
        result.headers()[header::LOCATION]
            .to_str()?
            .contains("tab=changes")
    );
    let stale = router
        .oneshot(submit("notes.txt", "StaleSourceDraft", csrf)?)
        .await?;
    assert!(stale.status().is_client_error());
    assert!(!text(stale).await?.contains("StaleSourceDraft"));
    let review = get(&s, &id).await?;
    assert_eq!(review.current, p.current);
    assert_eq!(review.changes.len(), 1);
    assert!(review.pending.is_some());
    app.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn fr_015_016_vm_internet_requires_operator_and_stops_on_shutdown() -> Test {
    let dir = TempDirGuard::new("session-internet")?;
    let mut cfg = test_config(dir.path());
    cfg.vm.network_egress_enabled = false;
    let guest = Arc::new(FakeGuestClient {
        manual_test: true,
        ..FakeGuestClient::new()
    });
    let app = ApplicationRuntime::start_with_deps(
        cfg,
        Arc::new(MockInferenceEngine::new(
            test_inference_config(),
            "untrusted",
        )),
        guest.clone(),
        StorageBundle::in_memory(),
        true,
    )
    .await?;
    let router = rusted_api::build_router(app.control_room_app_state());
    let cookie = format!("rusted_session={}", app.session_token_for_desktop());
    let csrf = app.csrf_token_for_desktop();
    let post = |action: &str, revision: u64, origin: &str, token: &str| {
        Request::post("/projects/vm/internet")
            .header(header::HOST, HOST)
            .header(header::ORIGIN, origin)
            .header(header::COOKIE, &cookie)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(format!(
                "action={action}&revision={revision}&csrf_token={token}"
            )))
    };
    let read = || {
        Request::get("/projects?tab=internet")
            .header(header::HOST, HOST)
            .header(header::COOKIE, &cookie)
            .body(Body::empty())
    };
    let page = text(router.clone().oneshot(read()?).await?).await?;
    assert!(page.contains("Give VM full internet access"));
    for request in [
        post("connect", 0, "https://elsewhere.invalid", csrf)?,
        post("connect", 0, ORIGIN, "bad")?,
        post("connect&allow_lan=true", 0, ORIGIN, csrf)?,
    ] {
        assert!(
            router
                .clone()
                .oneshot(request)
                .await?
                .status()
                .is_client_error()
        );
    }
    assert!(!guest.manual_open.load(Ordering::SeqCst));
    let send = |action: &str, revision| post(action, revision, ORIGIN, csrf);
    let response = router.clone().oneshot(send("connect", 0)?).await?;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        response.headers()[header::LOCATION],
        "/projects?tab=internet"
    );
    assert!(guest.manual_open.load(Ordering::SeqCst));
    let page = text(router.clone().oneshot(read()?).await?).await?;
    assert!(page.contains("Disconnect VM internet") && page.contains("Access on"));
    let service = app.service();
    assert!(service.manual_internet.owner_for(false).is_err());
    assert!(service.manual_internet.owner_for(true)?.is_some());
    assert_eq!(
        router.clone().oneshot(send("connect", 0)?).await?.status(),
        StatusCode::CONFLICT
    );
    guest.reject_close.store(true, Ordering::SeqCst);
    let unconfirmed = router.clone().oneshot(send("disconnect", 1)?).await?;
    assert_eq!(unconfirmed.status(), StatusCode::CONFLICT);
    assert!(text(unconfirmed).await?.contains("Check firewall"));
    assert!(service.manual_internet.owner_for(true).is_err());
    guest.reject_close.store(false, Ordering::SeqCst);
    assert_eq!(
        router
            .clone()
            .oneshot(send("disconnect", 2)?)
            .await?
            .status(),
        StatusCode::SEE_OTHER
    );
    assert!(!guest.manual_open.load(Ordering::SeqCst));
    assert_eq!(
        router.clone().oneshot(send("connect", 0)?).await?.status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        router.oneshot(send("connect", 3)?).await?.status(),
        StatusCode::SEE_OTHER
    );
    assert!(guest.manual_open.load(Ordering::SeqCst));
    app.shutdown().await?;
    assert!(!guest.manual_open.load(Ordering::SeqCst));
    Ok(())
}
