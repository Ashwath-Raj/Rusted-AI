use super::*;
use rusted_inference::broker;

fn read_text(vault: &ProjectVault, id: &str) -> Result<String> {
    String::from_utf8(vault.read(id).map_err(file_error)?)
        .map_err(|_| invalid("This item is binary. Download it for inspection."))
}

fn handoff(p: &Project, vault: &ProjectVault) -> Result<String> {
    if let Some(Operation::Browser {
        prompt: Some(hash), ..
    }) = p
        .pending
        .as_ref()
        .or(p.in_flight.as_ref())
        .map(|item| &item.operation)
    {
        return read_text(vault, hash);
    }
    Ok(engine::handoff(p))
}

// Use the saved baseline, never a live read of the host. The approval page
// and its attachment must describe the very same reviewed paths.
fn transfer_diff(vault: &ProjectVault, p: &Project) -> Result<String> {
    let host = vault.source(&p.host).map_err(file_error)?;
    let after = host
        .overlay(vault.source(&p.current).map_err(file_error)?, false)
        .map_err(file_error)?;
    Ok(host.diff(&after))
}

#[derive(Default)]
struct Preview {
    diff: String,
    file: Option<(String, String)>,
    editor: Option<TextEditor>,
}

fn preview(vault: &ProjectVault, p: &Project, q: &ProjectQuery) -> Result<Preview> {
    let mut editor = None;
    let files_page = q.page_only && q.tab.as_deref() == Some("files");
    let file = if let Some(name) = q.file.as_ref() {
        let tree = vault.source(&p.current).map_err(file_error)?;
        let data = tree.files().get(name).ok_or(ApiError::NotFound {
            resource: "source file",
        })?;
        let text = match std::str::from_utf8(data) {
            Ok(text) if data.len() <= limits::MAX_EDIT_BYTES => {
                if files_page && let Some(ending) = LineEnding::detect(text) {
                    editor = Some(TextEditor {
                        open: q.edit,
                        original: Some(files::digest(data)),
                        ending,
                        retry: None,
                    });
                    text.replace("\r\n", "\n")
                } else {
                    privacy::evidence_text(text, limits::MAX_EDIT_BYTES)
                }
            }
            Ok(_) => format!(
                "{} bytes. Download the checkpoint to inspect this large file.",
                data.len()
            ),
            Err(_) => format!(
                "Binary file · {} bytes · SHA-256 {}",
                data.len(),
                files::digest(data)
            ),
        };
        Some((name.clone(), text))
    } else {
        if files_page && q.edit {
            editor = Some(TextEditor {
                open: true,
                ..Default::default()
            });
        }
        None
    };
    let diff = match p.pending.as_ref().map(|item| &item.operation) {
        Some(Operation::CopyBack { .. }) => transfer_diff(vault, p)?,
        Some(Operation::Apply { .. }) => {
            read_text(vault, &p.changes.last().ok_or(ApiError::Internal)?.diff)?
        }
        _ if q.tab.as_deref() == Some("changes") || q.change.is_some() => {
            let change = match q.change {
                Some(i) => Some(
                    p.changes
                        .get(i)
                        .ok_or(ApiError::NotFound { resource: "change" })?,
                ),
                None => p.changes.last(),
            };
            change
                .map(|c| read_text(vault, &c.diff))
                .transpose()?
                .unwrap_or_default()
        }
        _ => String::new(),
    };
    Ok(Preview { diff, file, editor })
}

fn downloadable(p: &Project, id: &str) -> bool {
    p.references.iter().any(|r| r.sha256 == id)
        || p.checkpoints.iter().any(|r| r.archive == id)
        || p.changes
            .iter()
            .any(|r| r.artifact.sha256 == id || r.diff == id || r.result.archive == id)
        || p.turns.iter().any(|t| {
            t.prompt == id
                || t.artifacts
                    .iter()
                    .chain(&t.references)
                    .any(|r| r.sha256 == id)
        })
        || [&p.pending, &p.in_flight, &p.uncertain]
            .into_iter()
            .flatten()
            .any(|review| {
                matches!(&review.operation,Operation::Browser{prompt:Some(hash),references,..}
                if hash==id || references.iter().any(|f|f.sha256==id))
            })
        || p.reports
            .iter()
            .any(|report| report.screenshot.as_deref() == Some(id))
}

fn search_term(query: &ProjectQuery) -> Result<&str> {
    let search = query.search.as_deref().unwrap_or_default().trim();
    if search.chars().count() > 100 || search.chars().any(char::is_control) {
        return Err(invalid(
            "Search using up to 100 characters without control characters.",
        ));
    }
    Ok(search)
}

fn directory(projects: &[ProjectSummary], query: &ProjectQuery) -> Result<ProjectDirectory> {
    let search = search_term(query)?;
    // Rust case conversion keeps Unicode project names searchable across
    // storage backends. No user expression is passed to SQL or a regex.
    let key = search.to_lowercase();
    let mut counts = std::collections::BTreeMap::new();
    let found: Vec<_> = projects
        .iter()
        .filter(|p| key.is_empty() || p.name.to_lowercase().contains(&key) || p.id.contains(&key))
        .filter(|p| {
            let group = ProjectFilter::from(p.state);
            *counts.entry(ProjectFilter::All).or_default() += 1;
            *counts.entry(group).or_default() += 1;
            query.status == ProjectFilter::All || query.status == group
        })
        .collect();
    let matches = found.len();
    let last = matches.div_ceil(limits::PROJECT_PAGE).max(1);
    let page = query.page.unwrap_or(1).clamp(1, last);
    let start = (page - 1) * limits::PROJECT_PAGE;
    Ok(ProjectDirectory {
        search: search.to_owned(),
        status: query.status,
        counts,
        matches,
        page,
        items: found
            .into_iter()
            .skip(start)
            .take(limits::PROJECT_PAGE)
            .cloned()
            .collect(),
    })
}

impl ComposedTaskService {
    pub(super) async fn project_view(
        &self,
        id: Option<&str>,
        query: ProjectQuery,
    ) -> Result<ProjectView> {
        let browse = query.page_only && id.is_none() && query.tab.as_deref() == Some("all");
        let mut projects = if query.page_only && !browse {
            self.storage.projects.recent_projects()
        } else {
            self.storage.projects.list_projects()
        }
        .await
        .map_err(map_storage_err)?;
        let directory = if browse {
            let page = directory(&projects, &query)?;
            projects.truncate(limits::RECENT_PROJECTS);
            Some(page)
        } else {
            None
        };
        let grants = self
            .grants
            .lock()
            .map_err(|_| ApiError::Internal)?
            .iter()
            .map(|(id, g)| (id.clone(), g.mode == WorkspaceAccessMode::ReadWriteStaged))
            .collect();
        let config = &self.config.inference;
        let handoff_page = query.page_only && query.tab.as_deref() == Some("handoff");
        let cuda = config.backend == rusted_types::InferenceBackendKind::Cuda;
        let available_gpu_mib = if cuda {
            self.gpu.free_mib(handoff_page && id.is_some()).await
        } else {
            None
        };
        let local = LocalReadiness {
            files_present: broker::baseline_present(
                &config.model_path,
                &config.mmproj_path,
                &config.tokenizer_dir,
            ),
            backend: config.backend,
            context_length: config.context_length,
            idle_unload_secs: config.idle_unload_secs,
            available_mib: broker::available_mib(),
            required_mib: broker::minimum_ram_mib(config.backend),
            gpu_mib: cuda.then_some(broker::MIN_FREE_VRAM_MIB),
            available_gpu_mib,
            gpu_layers: config.gpu_layers,
            playback: voice::playable(&self.config.speech),
        };
        let vm_ready = self.vm_ready.load(Ordering::Acquire);
        // Read only in-memory state. Opening the status panel never starts
        // the guest, contacts the helper, or probes an external address.
        let (internet_revision, manual) = self.manual_internet.status();
        let guest_internet = if let Some(state) = manual {
            state
        } else if !vm_ready {
            GuestInternet::Idle
        } else if self.config.vm.network_egress_enabled
            || !self.guest_client.is_host_firewall_enforced()
        {
            GuestInternet::SetupRequired
        } else if matches!(
            self.guest_client.egress_state(),
            rusted_vm::NetworkEgressState::Enabled { .. }
        ) {
            GuestInternet::Requested
        } else {
            GuestInternet::Idle
        };
        let mut view = ProjectView {
            file_search: if query.page_only && query.tab.as_deref() == Some("files") {
                search_term(&query)?.to_owned()
            } else {
                String::new()
            },
            change: query
                .change
                .filter(|_| query.page_only && query.tab.as_deref() == Some("changes")),
            advice_through: query.advice_through.filter(|_| handoff_page),
            turns_through: query.turns_through.filter(|_| handoff_page),
            directory,
            run: query
                .run
                .filter(|_| query.page_only && query.tab.as_deref() == Some("checks")),
            local: Some(local),
            draft: None,
            speech: voice::name(&self.config.speech),
            spoken_summary: None,
            playback: None,
            projects,
            grants,
            vm_ready,
            guest_internet,
            internet_revision,
            inference_ready: self.inference.status().loaded,
            tab: query.tab.clone().unwrap_or_else(|| "overview".into()),
            watch: query.page_only && query.watch,
            selected: None,
            events: vec![],
            diff: String::new(),
            file: None,
            editor: None,
            handoff: String::new(),
            notice: None,
        };
        if let Some(id) = id {
            let p = self.read_project(id).await?;
            if query.page_only {
                // Keep an opened older project visible even on narrow screens.
                view.projects.retain(|item| item.id != id);
                view.projects.insert(0, ProjectSummary::from(&p));
                view.projects.truncate(limits::RECENT_PROJECTS);
            }
            // Refreshing a running task should not decompress files or read
            // the entire journal. Keep the JSON endpoint and exports complete.
            let tab = view.tab.as_str();
            let limit = match tab {
                _ if !query.page_only => i64::MAX as u64,
                "history" => HISTORY_PAGE,
                "files" | "changes" | "checks" | "handoff" | "objective" | "export" | "private" => {
                    0
                }
                _ => 3,
            };
            if limit > 0 {
                let through = if query.page_only && tab == "history" {
                    query.through.unwrap_or(p.revision).min(p.revision).max(1)
                } else {
                    p.revision
                };
                view.events = self
                    .storage
                    .projects
                    .event_window(id, through, limit)
                    .await
                    .map_err(map_storage_err)?;
            }
            let pending = p.pending.as_ref().map(|claim| &claim.operation);
            let prompt = matches!(
                pending,
                Some(Operation::Browser {
                    prompt: Some(_),
                    ..
                })
            );
            let prepare = !query.page_only || tab == "handoff" || prompt;
            let details = matches!(
                pending,
                Some(Operation::Apply { .. } | Operation::CopyBack { .. })
            ) || tab == "changes"
                || query.file.is_some()
                || tab == "files" && query.edit
                || query.change.is_some();
            let p = if details || prepare {
                let vault = self.vault(id)?;
                let (project, prepared, content) = blocking(move || {
                    let prepared = if prepare {
                        handoff(&p, &vault)?
                    } else {
                        String::new()
                    };
                    let content = if details {
                        preview(&vault, &p, &query)?
                    } else {
                        Preview::default()
                    };
                    Ok((p, prepared, content))
                })
                .await?;
                view.handoff = prepared;
                view.diff = content.diff;
                view.file = content.file;
                view.editor = content.editor;
                project
            } else {
                p
            };
            if view.local.as_ref().is_some_and(|r| r.playback) {
                view.spoken_summary = voice::summary(&p);
            }
            view.selected = Some(p);
        }
        Ok(view)
    }

    pub(super) async fn project_download(&self, id: &str, item: &str) -> Result<ProjectDownload> {
        let p = self.read_project(id).await?;
        let vault = self.vault(id)?;
        // Browser links refer to a viewed revision. The original unqualified
        // API endpoints still request the latest snapshot explicitly.
        let item = match item.rsplit_once("-r") {
            Some((kind @ ("source" | "summary" | "handoff" | "report" | "export"), revision)) => {
                if revision != p.revision.to_string() {
                    return Err(conflict(
                        "This project changed. Refresh it before downloading.",
                    ));
                }
                kind
            }
            _ => item,
        }
        .to_owned();
        let events = if matches!(item.as_str(), "report" | "export") {
            self.storage
                .projects
                .event_window(id, p.revision, i64::MAX as u64)
                .await
                .map_err(map_storage_err)?
        } else {
            vec![]
        };
        blocking(move || {
            let prefix = format!("{}-r{}", p.id, p.revision);
            let (filename, media_type, bytes) = match item.as_str() {
                "source" => (
                    format!("{prefix}.zip"),
                    "application/zip",
                    vault.read(&p.current.archive).map_err(file_error)?,
                ),
                "summary" => (
                    format!("{prefix}-verification.txt"),
                    "text/plain; charset=utf-8",
                    delivery::summary(&p, &vault)?.into_bytes(),
                ),
                "handoff" => (
                    format!("{prefix}-handoff.txt"),
                    "text/plain; charset=utf-8",
                    handoff(&p, &vault)?.into_bytes(),
                ),
                item if item == format!("transfer-r{}", p.revision)
                    && matches!(
                        p.pending.as_ref().map(|a| &a.operation),
                        Some(Operation::CopyBack { .. })
                    ) =>
                {
                    (
                        format!("{prefix}-host-transfer.diff"),
                        "text/plain; charset=utf-8",
                        transfer_diff(&vault, &p)?.into_bytes(),
                    )
                }
                item if item == format!("changes-r{}", p.revision) => {
                    let start = p.checkpoints.first().ok_or(ApiError::Internal)?;
                    let before = vault.source(start).map_err(file_error)?;
                    let after = vault.source(&p.current).map_err(file_error)?;
                    (
                        format!("{prefix}-changes.diff"),
                        "text/plain; charset=utf-8",
                        before.diff(&after).into_bytes(),
                    )
                }
                "report" | "export" => {
                    let mut project = serde_json::to_value(&p).map_err(|_| ApiError::Internal)?;
                    if item == "report"
                        && let Some(object) = project.as_object_mut()
                    {
                        object.remove("personal");
                    }
                    let report = serde_json::to_vec_pretty(&serde_json::json!({
                        "project":project,"events":events,"handoff":handoff(&p,&vault)?,
                        "verification":delivery::summary(&p,&vault)?,
                        "run":p.task.brief.checks.iter().map(|r|r.argv()).collect::<Vec<_>>(),
                    }))
                    .map_err(|_| ApiError::Internal)?;
                    if item == "report" {
                        (format!("{prefix}.json"), "application/json", report)
                    } else {
                        (
                            format!("{prefix}-export.zip"),
                            "application/zip",
                            vault.export(&p, &report).map_err(file_error)?,
                        )
                    }
                }
                id if rusted_policy::project::is_digest(id) && downloadable(&p, id) => {
                    let ext = if p
                        .reports
                        .iter()
                        .any(|r| r.screenshot.as_deref() == Some(id))
                    {
                        "png"
                    } else if p.changes.iter().any(|c| c.diff == id) {
                        "diff"
                    } else if p.checkpoints.iter().any(|r| r.archive == id)
                        || p.changes.iter().any(|change| change.result.archive == id)
                    {
                        "zip"
                    } else {
                        "bin"
                    };
                    (
                        format!("{prefix}-{}.{ext}", &id[..12]),
                        "application/octet-stream",
                        vault.read(id).map_err(file_error)?,
                    )
                }
                _ => {
                    return Err(ApiError::NotFound {
                        resource: "project item",
                    });
                }
            };
            Ok(ProjectDownload {
                filename,
                media_type,
                bytes,
            })
        })
        .await
    }
}
