//! Projects use the same loopback host, Strict session and origin/CSRF checks
//! as the live console. Forms are ordinary POST/redirect/GET and work offline.
use super::*;
use crate::ProjectService;
use axum::extract::Multipart;
use rusted_types::project::*;
use std::{collections::BTreeMap, str::FromStr};

type Fields = BTreeMap<String, String>;
type Page = Result<Response, ApiRejection>;

#[derive(Clone)]
pub(super) struct Projects {
    service: Arc<dyn ProjectService>,
    render: fn(ProjectView, &str) -> String,
}

impl AppState {
    /// Connect the engineering project repository and Leptos server renderer.
    #[must_use]
    pub fn with_projects(
        mut self,
        service: Arc<dyn ProjectService>,
        render: fn(ProjectView, &str) -> String,
    ) -> Self {
        self.projects = Some(Projects { service, render });
        self
    }
    fn projects(&self) -> Result<&Projects, ApiError> {
        self.projects.as_ref().ok_or(ApiError::ServiceUnavailable {
            message: "Project service unavailable.".into(),
        })
    }
}

pub(super) fn api() -> Router<AppState> {
    Router::new()
        .route("/api/v1/projects", get(list).post(create))
        .route("/api/v1/projects/{id}", get(detail).post(mutate))
        .route("/api/v1/projects/{id}/download/{item}", get(api_download))
}

pub(super) fn pages() -> Router<AppState> {
    Router::new()
        .route("/projects", get(index).post(new_form))
        .route("/projects/start", get(start))
        .route("/projects/vm/internet", post(vm_internet))
        .route("/projects/intake", post(new_intake))
        .route("/projects/{id}", get(project).post(action_form))
        .route("/projects/{id}/intake", post(follow_up))
        .route("/projects/{id}/play", post(playback))
        .route("/projects/{id}/screen/{item}", get(screen))
        .route("/projects/{id}/upload", post(upload))
        .route("/projects/{id}/download/{item}", get(download))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InternetForm {
    csrf_token: String,
    action: VmInternetAction,
    revision: u64,
}

async fn vm_internet(
    State(s): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<InternetForm>,
) -> Page {
    validate_browser_form(&s, &headers, &form.csrf_token)?;
    if let Err(error) = s
        .projects()?
        .service
        .clone()
        .vm_internet(form.action, form.revision)
        .await
    {
        let query = ProjectQuery {
            tab: Some("internet".into()),
            ..Default::default()
        };
        return page(&s, &headers, None, query, Some(error)).await;
    }
    Ok((
        StatusCode::SEE_OTHER,
        [(header::LOCATION, "/projects?tab=internet")],
    )
        .into_response())
}

// Native WebKit manages its own cookie jar. Establish the HttpOnly session
// before the first view, without sending credentials via the UI event loop.
// Never include project data or use a caller-supplied redirect destination.
async fn start(State(s): State<AppState>) -> Response {
    let mut response = html_response(&s, String::new());
    *response.status_mut() = StatusCode::SEE_OTHER;
    response.headers_mut().insert(
        header::LOCATION,
        header::HeaderValue::from_static("/projects"),
    );
    response
}

async fn list(State(s): State<AppState>) -> Page {
    let view = s
        .projects()?
        .service
        .view(None, ProjectQuery::default())
        .await?;
    Ok(Json(view.projects).into_response())
}
async fn detail(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<ProjectQuery>,
) -> Page {
    Ok(Json(s.projects()?.service.view(Some(&id), query).await?).into_response())
}
async fn create(State(s): State<AppState>, Json(new): Json<NewProject>) -> Page {
    let id = s.projects()?.service.clone().create(new).await?;
    Ok((StatusCode::CREATED, Json(serde_json::json!({"id":id}))).into_response())
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mutation {
    revision: u64,
    command: ProjectAction,
}
async fn mutate(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(m): Json<Mutation>,
) -> Page {
    s.projects()?
        .service
        .clone()
        .act(id, m.revision, m.command)
        .await?;
    Ok(StatusCode::ACCEPTED.into_response())
}

async fn api_download(State(s): State<AppState>, Path((id, item)): Path<(String, String)>) -> Page {
    let result = s.projects()?.service.download(&id, &item).await?;
    let disposition = format!("attachment; filename=\"{}\"", result.filename);
    Ok((
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::CONTENT_TYPE, result.media_type),
            (header::CONTENT_DISPOSITION, &disposition),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; sandbox",
            ),
        ],
        result.bytes,
    )
        .into_response())
}
async fn download(s: State<AppState>, path: Path<(String, String)>, headers: HeaderMap) -> Page {
    validate_browser_session(&s, &headers)?;
    api_download(s, path).await
}

async fn screen(
    State(s): State<AppState>,
    Path((id, item)): Path<(String, String)>,
    headers: HeaderMap,
) -> Page {
    validate_browser_session(&s, &headers)?;
    let result = s.projects()?.service.download(&id, &item).await?;
    if !result.filename.ends_with(".png") || !result.bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(ApiError::NotFound {
            resource: "screenshot",
        }
        .into());
    }
    Ok((
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::CONTENT_TYPE, "image/png"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; sandbox",
            ),
        ],
        result.bytes,
    )
        .into_response())
}

fn redirect(id: Option<&str>, tab: &str) -> Response {
    let target = match id {
        Some(id) => format!("/projects/{id}?tab={tab}"),
        None => "/projects".to_owned(),
    };
    (StatusCode::SEE_OTHER, [(header::LOCATION, target)]).into_response()
}

async fn index(
    State(s): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<ProjectQuery>,
) -> Page {
    page(&s, &headers, None, query, None).await
}

async fn project(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<ProjectQuery>,
) -> Page {
    page(&s, &headers, Some(&id), query, None).await
}

async fn page(
    s: &AppState,
    headers: &HeaderMap,
    id: Option<&str>,
    mut query: ProjectQuery,
    error: Option<ApiError>,
) -> Page {
    if validate_browser_session(s, headers).is_err() && s.browser_session_token.is_some() {
        // This first response only establishes the local session. Never interpolate
        // the requested ID, query, project list, names or form tokens here.
        return Ok(html_response(s, r#"<!doctype html>
<html lang="en" data-theme="dark">
<head>
  <meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
  <title>Open Projects · RUSTED AI</title>
  <link rel="stylesheet" href="/assets/control_room.css">
  <link rel="icon" href="/assets/rusted-ai-mark.svg" type="image/svg+xml">
</head>
<body class="pr-body">
  <main class="pr-welcome">
    <div>
      <div class="pr-welcome-brand"><img width="35" height="35" alt="" src="/assets/rusted-ai-mark.svg">RUSTED AI</div>
      <h1>Projects</h1>
      <p>Continue a saved project or start a new one. Your work stays on this computer until you approve sharing it.</p>
      <div class="pr-actions">
        <a class="pr-btn primary" href="">Open local projects</a>
        <a class="pr-btn" href="/">Open console</a>
      </div>
    </div>
  </main>
</body>
</html>"#.to_owned()));
    }
    validate_browser_session(s, headers)?;
    let projects = s.projects()?;
    query.page_only = true;
    if query.tab.as_deref() != Some("files") {
        query.file = None;
        query.edit = false;
    }
    if query.tab.as_deref() != Some("changes") {
        query.change = None;
    }
    let view = projects.service.view(id, query).await?;
    render_page(s, view, error).await
}

async fn render_page(s: &AppState, mut view: ProjectView, error: Option<ApiError>) -> Page {
    let projects = s.projects()?;
    let mut status = StatusCode::OK;
    if let Some(error) = error {
        status = StatusCode::from_u16(error.status_code()).unwrap_or(StatusCode::BAD_REQUEST);
        view.notice = Some(error.into_redacted_response().message);
    }
    let csrf = s.browser_csrf_token.clone().ok_or(ApiError::Internal)?;
    let render = projects.render;
    let has_audio = view.playback.is_some();
    let html = tokio::task::spawn_blocking(move || render(view, &csrf))
        .await
        .map_err(|_| ApiError::Internal)?;
    let mut response = html_response(s, html);
    if has_audio {
        // The audio was generated for this exact response. No shared cache,
        // separate media URL or subsequent unauthenticated GET is necessary.
        response.headers_mut().insert(
            header::CONTENT_SECURITY_POLICY,
            format!("{HTML_CSP}; media-src data:")
                .parse()
                .map_err(|_| ApiError::Internal)?,
        );
    }
    *response.status_mut() = status;
    Ok(response)
}

fn bad(text: &str) -> ApiError {
    ApiError::InvalidRequest {
        message: text.into(),
    }
}
fn field<'a>(form: &'a Fields, key: &str) -> &'a str {
    form.get(key).map(String::as_str).unwrap_or_default()
}
fn number<T: FromStr>(form: &Fields, key: &str, default: T) -> Result<T, ApiError> {
    match form.get(key) {
        Some(v) => v.parse().map_err(|_| bad("Check the numeric settings.")),
        None => Ok(default),
    }
}
fn lines(form: &Fields, key: &str) -> Vec<String> {
    field(form, key)
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}
fn optional(form: &Fields, key: &str) -> Option<String> {
    form.get(key)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}
fn intake(form: &Fields) -> Result<NewProject, ApiError> {
    let b = Budgets::default();
    let limits = Budgets {
        turns: number(form, "turns", b.turns)?,
        patches: number(form, "patches", b.patches)?,
        commands: number(form, "commands", b.commands)?,
        runtime_secs: number(form, "runtime_secs", b.runtime_secs)?,
        browser_secs: number(form, "browser_secs", b.browser_secs)?,
        command_secs: number(form, "command_secs", b.command_secs)?,
        output_bytes: number(form, "output_bytes", b.output_bytes)?,
        download_bytes: number(form, "download_bytes", b.download_bytes)?,
    };
    let mode = match field(form, "mode") {
        "local" => Reasoning::Local,
        "web" => Reasoning::ChatGptWeb,
        _ => return Err(bad("Choose local or ChatGPT web mode.")),
    };
    let install = match field(form, "install") {
        "" => None,
        "cargo" => Some(Recipe::CargoFetch),
        "npm" => Some(Recipe::NpmCi),
        "cargo_cached" => Some(Recipe::CargoCached),
        "npm_cached" => Some(Recipe::NpmCached),
        _ => return Err(bad("Choose a supported package source.")),
    };
    let selected = Recipe::ALL
        .iter()
        .enumerate()
        .filter(|(i, _)| form.contains_key(&format!("check_{i}")))
        .map(|(_, r)| *r);
    if form.contains_key("install") && selected.clone().any(Recipe::install) {
        return Err(bad("Select only one package source."));
    }
    let checks = install.into_iter().chain(selected).collect();
    Ok(NewProject {
        references: Vec::new(),
        name: field(form, "name").trim().into(),
        grant: optional(form, "grant"),
        brief: Brief {
            objective: field(form, "objective").trim().into(),
            dossier: field(form, "dossier").replace("\r\n", "\n"),
            criteria: lines(form, "criteria"),
            scope: lines(form, "scope"),
            mode,
            checks,
            limits,
        },
        // CSS hides the connected fields when the operator switches to
        // local mode, but browsers still submit their previous values.
        conversation: match (mode, field(form, "web_access")) {
            (Reasoning::Local, _) => Conversation::default(),
            (Reasoning::ChatGptWeb, "guest") => Conversation {
                profile: if form.contains_key("fresh_chat") {
                    String::new()
                } else {
                    field(form, "guest_session").trim().into()
                },
                signed_out: Some(SignedOutChat::default()),
                ..Default::default()
            },
            (Reasoning::ChatGptWeb, "" | "account") => Conversation {
                account: field(form, "account").trim().into(),
                profile: field(form, "profile").trim().into(),
                url: field(form, "url").trim().into(),
                signed_out: None,
            },
            _ => return Err(bad("Choose how to access ChatGPT.")),
        },
    })
}

async fn new_form(
    State(s): State<AppState>,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Page {
    validate_browser_form(&s, &headers, field(&fields, "csrf_token"))?;
    let result = async { s.projects()?.service.clone().create(intake(&fields)?).await }.await;
    match result {
        Ok(id) => Ok(redirect(Some(&id), "overview")),
        Err(error) => {
            page(
                &s,
                &headers,
                None,
                ProjectQuery {
                    tab: Some("new".into()),
                    ..Default::default()
                },
                Some(error),
            )
            .await
        }
    }
}

fn private_action(form: &Fields, action: &str) -> Result<ProjectAction, ApiError> {
    use rusted_types::personal::{PrivateCommand as Command, Purpose};
    let text = |key| field(form, key).to_owned();
    let request = match action {
        "private_profile" => Command::Import {
            source: text("source"),
        },
        "private_confirm" => Command::Confirm {
            index: number(form, "index", usize::MAX)?,
            value: text("value"),
        },
        "private_search" => Command::Search {
            source: text("source"),
            query: text("query"),
        },
        "private_apply" => Command::Apply {
            profile: text("profile"),
            role: number(form, "role", usize::MAX)?,
            answers: text("answers"),
            attachment: optional(form, "attachment"),
        },
        "private_contact" => Command::Contact {
            profile: text("profile"),
            contact: text("contact"),
            number: text("number"),
        },
        "private_compose" => Command::Compose {
            text: text("message"),
        },
        "private_discard" => Command::Discard,
        "private_visit" => Command::Review {
            purpose: Purpose::Visit,
        },
        "private_inspect" => Command::Review {
            purpose: Purpose::Inspect,
        },
        "private_prepare" => Command::Review {
            purpose: Purpose::Prepare,
        },
        "private_submit" => Command::Review {
            purpose: Purpose::Submit,
        },
        _ => return Err(bad("Unknown private action.")),
    };
    Ok(ProjectAction::Private { request })
}

fn action(form: &Fields) -> Result<ProjectAction, ApiError> {
    let review = field(form, "approval_id").to_owned();
    Ok(match field(form, "action") {
        private if private.starts_with("private_") => return private_action(form, private),
        "continue" => {
            let i = intake(form)?;
            ProjectAction::Continue {
                brief: i.brief,
                conversation: i.conversation,
            }
        }
        "edit_text" => ProjectAction::EditText(text_edit(form)?),
        "check" => ProjectAction::Check,
        "consult" => ProjectAction::Consult(AdviceRequest {
            purpose: match field(form, "purpose") {
                "plan" => AdviceKind::Plan,
                "diagnose" => AdviceKind::Diagnose,
                "vision" => AdviceKind::Vision,
                "draft" => AdviceKind::Draft,
                _ => return Err(bad("Choose a local task.")),
            },
            path: optional(form, "local_file"),
            question: field(form, "question").trim().into(),
        }),
        "send" => ProjectAction::Send {
            references: form
                .keys()
                .filter_map(|k| k.strip_prefix("ref_").map(str::to_owned))
                .collect(),
            context: HandoffSelection {
                note: field(form, "turn_note").trim().replace("\r\n", "\n"),
                sources: form
                    .keys()
                    .filter_map(|k| k.strip_prefix("source_"))
                    .map(|i| i.parse().map_err(|_| bad("Invalid source selection.")))
                    .collect::<Result<Vec<usize>, _>>()?,
                diff: form.contains_key("share_diff"),
                screenshot: form.contains_key("share_screen"),
                replaces: optional(form, "replaces"),
            },
        },
        "observe" => ProjectAction::Observe,
        "inspect_check" => ProjectAction::InspectCheck,
        "sign_in" => ProjectAction::SignIn,
        "release_model" => ProjectAction::ReleaseModel,
        "release_browser" => ProjectAction::ReleaseBrowser,
        "retrieve" => ProjectAction::Retrieve {
            response: field(form, "response").into(),
            name: field(form, "name").into(),
        },
        "stage_download" => ProjectAction::StageDownload {
            artifact: field(form, "artifact").into(),
        },
        "copy_back" => ProjectAction::CopyBack,
        "delete" => ProjectAction::Delete,
        "approve" => ProjectAction::Approve {
            approval_id: review,
        },
        "reject" => ProjectAction::Reject {
            approval_id: review,
        },
        "restore" => ProjectAction::Restore {
            tree: field(form, "tree").into(),
        },
        "cancel" => ProjectAction::Cancel,
        "pause" => ProjectAction::Pause,
        "resume" => ProjectAction::Resume,
        "reconcile" => ProjectAction::Reconcile {
            observation: field(form, "observation").into(),
        },
        _ => return Err(bad("Unknown project action.")),
    })
}

fn text_edit(form: &Fields) -> Result<EditedFile, ApiError> {
    let get = |key: &str| {
        form.get(key)
            .cloned()
            .ok_or_else(|| bad("The text edit is incomplete. Reopen Files."))
    };
    Ok(EditedFile {
        path: get("path")?,
        text: get("text")?,
        original: optional(form, "original"),
        base: get("base")?,
    })
}

// Return a safe draft for correctable validation errors. Do not persist any
// part of an invalid submission or attach stale text to a newer checkpoint.
async fn edit_error(s: &AppState, id: &str, fields: &Fields, error: ApiError) -> Page {
    let mut query = ProjectQuery {
        tab: Some("files".into()),
        page_only: true,
        ..Default::default()
    };
    let mut draft = text_edit(fields).ok().filter(|edit| {
        matches!(error, ApiError::InvalidRequest { .. })
            && edit.path.len() <= 320
            && !edit.path.chars().any(char::is_control)
            && !rusted_types::privacy::sensitive(&edit.path)
            && edit.text.len() <= limits::MAX_EDIT_BYTES * 2
    });
    if let Some(edit) = &mut draft {
        edit.text = edit.text.replace("\r\n", "\n");
        if LineEnding::detect(&edit.text).is_some() {
            query.edit = true;
            query.file = edit.original.is_some().then(|| edit.path.clone());
        } else {
            draft = None;
        }
    }
    let service = &s.projects()?.service;
    let mut view = match service.view(Some(id), query).await {
        Err(ApiError::NotFound { .. }) => {
            service
                .view(
                    Some(id),
                    ProjectQuery {
                        tab: Some("files".into()),
                        page_only: true,
                        ..Default::default()
                    },
                )
                .await?
        }
        result => result?,
    };
    if let (Some(p), Some(editor), Some(edit)) = (&view.selected, &mut view.editor, draft)
        && number(fields, "revision", 0).ok() == Some(p.revision)
        && edit.base == p.current.tree
        && edit.original == editor.original
    {
        editor.retry = Some(edit);
    }
    render_page(s, view, Some(error)).await
}

async fn dispatch(
    s: &AppState,
    headers: &HeaderMap,
    id: &str,
    fields: &Fields,
    command: Result<ProjectAction, ApiError>,
) -> Page {
    let tab = match field(fields, "action") {
        k if k.starts_with("private_") || field(fields, "return_tab") == "private" => "private",
        "reference" => "files",
        "continue" => "objective",
        "consult" | "release_model" | "send" | "observe" | "sign_in" | "retrieve" => "handoff",
        "import" | "restore" | "edit_text" => "changes",
        _ => "overview",
    };
    let run = async {
        let revision = number(fields, "revision", 0)?;
        s.projects()?
            .service
            .clone()
            .act(id.into(), revision, command?)
            .await
    }
    .await;
    match run {
        Ok(()) => {
            if field(fields, "action") == "approve"
                && matches!(
                    s.projects()?
                        .service
                        .view(
                            Some(id),
                            ProjectQuery {
                                tab: Some("checks".into()),
                                page_only: true,
                                ..Default::default()
                            }
                        )
                        .await,
                    Err(ApiError::NotFound { .. })
                )
            {
                return Ok(redirect(None, "overview"));
            }
            let target = if tab == "objective" { "overview" } else { tab };
            if field(fields, "action") == "approve" && fields.contains_key("watch") {
                return Ok(redirect(Some(id), &format!("{target}&watch=true")));
            }
            Ok(redirect(Some(id), target))
        }
        Err(error) if field(fields, "action") == "edit_text" => {
            edit_error(s, id, fields, error).await
        }
        Err(error) => {
            page(
                s,
                headers,
                Some(id),
                ProjectQuery {
                    tab: Some(tab.into()),
                    ..Default::default()
                },
                Some(error),
            )
            .await
        }
    }
}

async fn action_form(
    State(s): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Page {
    validate_browser_form(&s, &headers, field(&fields, "csrf_token"))?;
    dispatch(&s, &headers, &id, &fields, action(&fields)).await
}

async fn upload(
    State(s): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    mut body: Multipart,
) -> Page {
    s.guard
        .validate_origin(HttpMethod::Post, header_str(&headers, header::ORIGIN))?;
    validate_browser_session(&s, &headers)?;
    let mut fields = Fields::new();
    let mut document = None;
    let malformed = |_| bad("Incomplete or oversized upload. Check the request size limit.");
    while let Some(part) = body.next_field().await.map_err(malformed)? {
        let key = part
            .name()
            .ok_or_else(|| bad("Missing upload field."))?
            .to_owned();
        if key == "file" && document.is_none() {
            let name = part
                .file_name()
                .ok_or_else(|| bad("Select a file."))?
                .to_owned();
            let bytes = part.bytes().await.map_err(malformed)?;
            document = Some((name, bytes.to_vec()));
        } else if matches!(
            key.as_str(),
            "action" | "base" | "path" | "replace" | "revision" | "csrf_token"
        ) && !fields.contains_key(&key)
        {
            let text = part.text().await.map_err(malformed)?;
            if text.len() > 1024 {
                return Err(bad("Invalid upload parameter.").into());
            }
            fields.insert(key, text);
        } else {
            return Err(bad("Unexpected or repeated upload parameter.").into());
        }
    }
    validate_browser_form(&s, &headers, field(&fields, "csrf_token"))?;
    let command = document
        .ok_or_else(|| bad("Select a project file."))
        .and_then(|(name, bytes)| match field(&fields, "action") {
            "reference" => Ok(ProjectAction::Reference { name, bytes }),
            "import" => Ok(ProjectAction::Import {
                name,
                bytes,
                base: field(&fields, "base").to_owned(),
                replace: fields.contains_key("replace"),
                path: optional(&fields, "path"),
            }),
            _ => Err(bad("Choose an upload type.")),
        });
    dispatch(&s, &headers, &id, &fields, command).await
}

async fn new_intake(State(s): State<AppState>, headers: HeaderMap, body: Multipart) -> Page {
    submit_intake(&s, &headers, None, body).await
}

async fn follow_up(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Multipart,
) -> Page {
    submit_intake(&s, &headers, Some(&id), body).await
}

async fn submit_intake(
    s: &AppState,
    headers: &HeaderMap,
    id: Option<&str>,
    mut body: Multipart,
) -> Page {
    s.guard
        .validate_origin(HttpMethod::Post, header_str(headers, header::ORIGIN))?;
    validate_browser_session(s, headers)?;
    let service = s.projects()?.service.clone();
    let mut fields = Fields::new();
    let mut references = Vec::new();
    let mut recording = None;
    let malformed = |_| bad("Incomplete form or files above the upload limit.");
    while let Some(part) = body.next_field().await.map_err(malformed)? {
        let key = part
            .name()
            .ok_or_else(|| bad("Missing form field."))?
            .to_owned();
        if let Some(name) = part.file_name().map(str::to_owned) {
            let bytes = part.bytes().await.map_err(malformed)?;
            if name.is_empty() && bytes.is_empty() {
                continue;
            }
            if key == "recording"
                && recording.is_none()
                && name.to_ascii_lowercase().ends_with(".wav")
            {
                recording = Some(bytes.to_vec());
            } else if key == "references" && id.is_none() && references.len() < 8 {
                references.push((name, bytes.to_vec()));
            } else {
                return Err(bad("Choose one WAV or up to eight dossier files.").into());
            }
        } else {
            if key.len() > 80 || fields.len() >= 72 || fields.contains_key(&key) {
                return Err(bad("Invalid or repeated form field.").into());
            }
            let text = part.text().await.map_err(malformed)?;
            if text.len() > 65536 {
                return Err(bad("A field is too long.").into());
            }
            fields.insert(key, text);
        }
    }
    validate_browser_form(s, headers, field(&fields, "csrf_token"))?;
    let query = ProjectQuery {
        tab: Some(if id.is_some() { "objective" } else { "new" }.to_owned()),
        page_only: true,
        ..Default::default()
    };
    let mut input = match intake(&fields) {
        Ok(input) => input,
        Err(error) => return page(s, headers, id, query, Some(error)).await,
    };
    let mut draft = input.clone();
    let result = async {
        if field(&fields, "intent") == "transcribe" {
            let wav = recording.ok_or_else(|| bad("Select a WAV recording."))?;
            let transcript = service
                .transcribe(wav, field(&fields, "language").to_owned())
                .await?;
            draft.brief.objective = if draft.brief.objective.is_empty() {
                transcript
            } else {
                format!("{}\n{transcript}", draft.brief.objective)
            };
            if draft.brief.objective.len() > 4096 {
                return Err(bad("The combined objective is too long."));
            }
            return Ok(None);
        }
        if recording.is_some() {
            return Err(bad(
                "Transcribe your recording and review the draft before submitting.",
            ));
        }
        if let Some(id) = id {
            let revision = number(&fields, "revision", 0)?;
            service
                .clone()
                .act(
                    id.into(),
                    revision,
                    ProjectAction::Continue {
                        brief: input.brief,
                        conversation: input.conversation,
                    },
                )
                .await?;
            Ok(Some(id.to_owned()))
        } else {
            input.references = references;
            service.clone().create(input).await.map(Some)
        }
    }
    .await;
    if let Ok(Some(created)) = &result {
        return Ok(redirect(Some(created), "overview"));
    }
    let mut view = service.view(id, query).await?;
    // Never echo a suspected secret, even in a local validation response.
    if fields
        .iter()
        .filter(|(key, _)| key.as_str() != "csrf_token")
        .all(|(_, text)| !rusted_types::privacy::sensitive(text))
    {
        view.draft = Some(draft);
    }
    render_page(s, view, result.err()).await
}

async fn playback(
    State(s): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Page {
    validate_browser_form(&s, &headers, field(&fields, "csrf_token"))?;
    let revision = number(&fields, "revision", 0)?;
    match s.projects()?.service.playback(&id, revision).await {
        Ok(bytes) if field(&fields, "display") == "inline" => {
            if !(44..=2 * 1024 * 1024).contains(&bytes.len())
                || !bytes.starts_with(b"RIFF")
                || bytes.get(8..12) != Some(b"WAVE")
            {
                return Err(ApiError::Internal.into());
            }
            let query = ProjectQuery {
                page_only: true,
                tab: Some("checks".into()),
                ..Default::default()
            };
            let mut view = s.projects()?.service.view(Some(&id), query).await?;
            let error = if view
                .selected
                .as_ref()
                .is_some_and(|p| p.revision == revision)
                && view.spoken_summary.is_some()
            {
                view.playback = Some(bytes);
                None
            } else {
                Some(ApiError::Conflict {
                    message:
                        "The project changed while preparing the audio. Review the current checks."
                            .into(),
                })
            };
            render_page(&s, view, error).await
        }
        Ok(bytes) => Ok((
            [
                (header::CACHE_CONTROL, "no-store"),
                (header::CONTENT_TYPE, "audio/wav"),
                (
                    header::CONTENT_DISPOSITION,
                    "inline; filename=\"project-summary.wav\"",
                ),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ],
            bytes,
        )
            .into_response()),
        Err(error) => {
            page(
                &s,
                &headers,
                Some(&id),
                ProjectQuery {
                    tab: Some("checks".into()),
                    ..Default::default()
                },
                Some(error),
            )
            .await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loc_002_local_intake_ignores_inactive_web_fields() -> Result<(), ApiError> {
        let mut fields = Fields::from([
            ("mode".into(), "local".into()),
            ("account".into(), "Studio".into()),
            ("profile".into(), "projects".into()),
            ("url".into(), "https://chatgpt.com/c/studio".into()),
        ]);
        assert_eq!(intake(&fields)?.conversation, Conversation::default());
        fields.insert("mode".into(), "web".into());
        let web = intake(&fields)?.conversation;
        assert_eq!(web.account, "Studio");
        assert_eq!(web.profile, "projects");
        assert_eq!(web.url, "https://chatgpt.com/c/studio");
        assert!(web.signed_out.is_none());
        fields.insert("web_access".into(), "guest".into());
        let guest = intake(&fields)?.conversation;
        assert!(
            guest.signed_out.is_some()
                && guest.profile.is_empty()
                && guest.account.is_empty()
                && guest.url.is_empty()
        );
        fields.insert("guest_session".into(), "resume".into());
        assert_eq!(intake(&fields)?.conversation.profile, "resume");
        fields.insert("fresh_chat".into(), "on".into());
        assert_eq!(intake(&fields)?.conversation, guest);
        fields.insert("web_access".into(), "account".into());
        assert_eq!(intake(&fields)?.conversation, web);
        fields.insert("web_access".into(), "auto".into());
        assert!(intake(&fields).is_err());
        fields.insert("mode".into(), "local".into());
        assert_eq!(intake(&fields)?.conversation, Conversation::default());
        Ok(())
    }

    #[test]
    fn loc_001_dev_018_package_source_is_explicit_and_precedes_guest_commands()
    -> Result<(), ApiError> {
        for (value, expected) in [
            ("cargo", Recipe::CargoFetch),
            ("cargo_cached", Recipe::CargoCached),
            ("npm", Recipe::NpmCi),
            ("npm_cached", Recipe::NpmCached),
        ] {
            let mut fields = Fields::from([
                ("mode".into(), "local".into()),
                ("install".into(), value.into()),
                ("check_3".into(), "on".into()),
            ]);
            assert_eq!(
                intake(&fields)?.brief.checks,
                [expected, Recipe::CargoBuild]
            );
            fields.insert("check_0".into(), "on".into());
            assert!(intake(&fields).is_err());
            fields.remove("install");
            assert_eq!(
                intake(&fields)?.brief.checks,
                [Recipe::CargoFetch, Recipe::CargoBuild]
            );
            fields.remove("check_0");
            fields.insert("install".into(), "custom".into());
            assert!(intake(&fields).is_err());
        }
        Ok(())
    }
}
