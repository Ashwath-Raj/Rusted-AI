//! Local consultations never receive a tool list. A draft may enter the
//! existing intake and diff review path, but cannot authorize its own use.
use super::*;
use rusted_inference::broker::{self, Role, Route};
use rusted_types::FinishReason;
use std::fmt::Write;

mod prompt;

const SOURCE_LIMIT: usize = 8192;
const ANSWER_LIMIT: usize = 16384;

fn instruction(kind: AdviceKind) -> &'static str {
    match kind {
        AdviceKind::Plan => {
            "Propose a short ordered plan. Give dependencies and a concrete way to check each step."
        }
        AdviceKind::Diagnose => {
            "Use the recorded observations to explain the earliest failure. Suggest one targeted fix and how to verify it. State any uncertainty."
        }
        AdviceKind::Vision => {
            "Compare the supplied project screenshot with the objective. Identify visible labels and locations. Distinguish missing items from uncertain ones."
        }
        AdviceKind::Draft => {
            "Produce the complete proposed contents of the one named file. Return a single fenced code block with no prose. Preserve unrelated work. If context is missing, ask for it instead."
        }
    }
}

fn draft(answer: &str) -> Option<&str> {
    let (header, body) = answer.trim().split_once('\n')?;
    let language = header.strip_prefix("\x60\x60\x60")?.trim();
    if !language
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"#+-_".contains(&b))
    {
        return None;
    }
    let file = body.strip_suffix("\x60\x60\x60")?;
    (!file.contains("\x60\x60\x60") && !file.trim().is_empty() && file.ends_with('\n'))
        .then_some(file)
}

/// Track both the evidence caps here and the separate token limit. A short
/// tokenizer result does not imply every supporting file or log fit.
#[derive(Default)]
struct Excerpts {
    shortened: bool,
}

impl Excerpts {
    fn part(&mut self, data: &str, limit: usize) -> String {
        let mut text = privacy::evidence_text(data, limit);
        if data.len() > limit {
            self.shortened = true;
            text.push_str("\n[excerpt ends]");
        }
        text
    }

    fn context(&mut self, p: &Project, kind: AdviceKind) -> String {
        let brief = &p.task.brief;
        let mut details = format!(
            "Permitted paths: {}\nAcceptance criteria: {}\nContext: {}\n",
            if brief.scope.is_empty() {
                "Project source only".to_owned()
            } else {
                self.part(&brief.scope.join(", "), 640)
            },
            self.part(&brief.criteria.join("\n"), 1500),
            self.part(&brief.dossier, 2500),
        );
        let _ = writeln!(
            details,
            "Source files: {}",
            self.part(&p.current.files.join(", "), 1000)
        );
        // Do not leak the result of other screenshot checks to the visual observer.
        if kind == AdviceKind::Vision {
            return details;
        }
        let mut data = String::new();
        if let Some(report) = p.matching_report() {
            self.shortened |= report.findings.len() > 12;
            for c in &report.commands {
                self.shortened |= c.truncated;
                let _ = writeln!(
                    data,
                    "Command {} exit {:?}, timeout {}",
                    c.recipe.argv().join(" "),
                    c.exit_code,
                    c.timed_out
                );
                if c.exit_code != Some(0) {
                    let _ = writeln!(
                        data,
                        "Output: {}\n{}",
                        self.part(&c.stderr, 1400),
                        self.part(&c.stdout, 650)
                    );
                }
            }
            for f in report.findings.iter().take(12) {
                let _ = writeln!(
                    data,
                    "Observed {:?}: {}",
                    f.passed,
                    self.part(&f.evidence, 190)
                );
            }
        }
        if kind == AdviceKind::Diagnose {
            data.push_str(&details);
            data
        } else {
            details.push_str(&data);
            details
        }
    }
}

impl ComposedTaskService {
    pub(super) fn request_local(&self, p: &mut Project, request: AdviceRequest) -> Result<()> {
        if request.question.len() > 2048 || privacy::sensitive(&request.question) {
            return Err(invalid(
                "Shorten the question or remove possible credentials.",
            ));
        }
        if let Some(path) = &request.path {
            files::check_path(path).map_err(file_error)?;
            if request.purpose != AdviceKind::Draft && !p.current.files.contains(path) {
                return Err(invalid("Select a file in this checkpoint."));
            }
            if request.purpose == AdviceKind::Draft
                && !p.task.brief.scope.is_empty()
                && !p.task.brief.scope.iter().any(|s| {
                    if s.ends_with('/') {
                        path.starts_with(s)
                    } else {
                        s == path
                    }
                })
            {
                return Err(invalid("This draft would be outside the allowed paths."));
            }
        } else if request.purpose == AdviceKind::Draft {
            return Err(invalid("Enter the project-relative file to draft."));
        }
        if request.purpose == AdviceKind::Diagnose && p.matching_report().is_none() {
            return Err(invalid("Run the project checks first."));
        }
        let screenshot = if request.purpose == AdviceKind::Vision {
            Some(
                p.matching_report()
                    .and_then(|r| r.screenshot.clone())
                    .ok_or_else(|| invalid("Run Preview on this checkpoint first."))?,
            )
        } else {
            None
        };
        let seconds = p
            .task
            .brief
            .limits
            .runtime_secs
            .saturating_sub(p.task.spent.runtime_secs)
            .min(240);
        self.request(
            p,
            Operation::Consult {
                request,
                screenshot,
                seconds,
            },
        )
    }

    pub(super) async fn run_local(
        &self,
        p: &mut Project,
        vault: ProjectVault,
        request: AdviceRequest,
        screenshot: Option<String>,
        seconds: u64,
        cancel: &CancellationToken,
    ) -> Result<String> {
        let start = Instant::now();
        let kind = request.purpose;
        let role = match kind {
            AdviceKind::Vision => Role::Vision,
            AdviceKind::Plan => Role::Planning,
            AdviceKind::Diagnose | AdviceKind::Draft => Role::Assistant,
        };
        if broker::route(role, false) != Route::Gemma {
            return Err(invalid("The requested local model is unavailable."));
        }
        if screenshot.as_deref()
            != p.matching_report()
                .filter(|_| kind == AdviceKind::Vision)
                .and_then(|r| r.screenshot.as_deref())
        {
            return Err(conflict("The source preview changed."));
        }
        let mut text = String::new();
        let file = request.path.clone();
        let screen = screenshot.clone();
        let snapshot = p.current.clone();
        let data = blocking(move || {
            let mut excerpts = Excerpts::default();
            if let Some(path) = file {
                files::check_path(&path).map_err(file_error)?;
                let tree = vault.source(&snapshot).map_err(file_error)?;
                if let Some(raw) = tree.files().get(&path) {
                    let body = std::str::from_utf8(raw)
                        .map_err(|_| invalid("Choose a plain text file."))?;
                    if kind == AdviceKind::Draft && body.len() > SOURCE_LIMIT {
                        return Err(invalid(
                            "Choose a source file of 8 KiB or less for a complete draft.",
                        ));
                    }
                    if kind == AdviceKind::Draft {
                        if privacy::sensitive(body)
                            || body
                                .chars()
                                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
                        {
                            return Err(invalid(
                                "Choose a plain text file without sensitive content for a draft.",
                            ));
                        }
                        let _ = writeln!(text, "File {path}\n{body}");
                    } else {
                        let _ =
                            writeln!(text, "File {path}\n{}", excerpts.part(body, SOURCE_LIMIT));
                    }
                } else if kind == AdviceKind::Draft {
                    let _ = writeln!(text, "New file: {path}");
                } else {
                    return Err(invalid("The selected file is no longer present."));
                }
            }
            let image = screen
                .map(|hash| {
                    vault.read(&hash).map(|bytes| ImageInput {
                        format: ImageFormat::Png,
                        bytes,
                    })
                })
                .transpose()
                .map_err(file_error)?;
            Ok((text, image, excerpts))
        })
        .await?;
        let (source, image, mut excerpts) = data;
        let input = prompt::Input {
            objective: p.task.brief.objective.clone(),
            source,
            extra: excerpts.context(p, kind),
            question: request.question.clone(),
            kind,
        };
        let task_id = p.task.id.clone();
        let available_before_mib = broker::available_mib();
        let (rss_before_kib, _) = broker::process_memory_kib();
        let resident_at_start = self.inference.status().loaded;
        let (signal, rx) = tokio::sync::watch::channel(false);
        let inference = async {
            let requested = Instant::now();
            self.inference
                .load()
                .await
                .map_err(|e| e.operator_message())?;
            let load_wait_ms = requested.elapsed().as_millis() as u64;
            let ready = Instant::now();
            let config = &self.config.inference;
            let fitted = input
                .fit(
                    self.inference.as_ref(),
                    config.context_length,
                    config.sampling.clone(),
                )
                .await?;
            let message = if let Some(frame) = image {
                InferenceMessage::with_images(InferenceRole::User, fitted.text, vec![frame])
            } else {
                InferenceMessage::text(InferenceRole::User, fitted.text)
            };
            let system = InferenceMessage::text(InferenceRole::System, fitted.system);
            let req = InferenceRequest::new(
                Some(task_id),
                vec![system, message],
                fitted.sampling.clone(),
            )
            .with_timeout_secs(seconds)
            .with_enable_thinking(false);
            if cancel.is_cancelled() {
                return Err("Local request cancelled. The project is unchanged.".to_owned());
            }
            let answer = self
                .inference
                .infer_cancellable(req, rx)
                .await
                .map_err(|e| e.operator_message())?;
            let inference_ms = ready.elapsed().as_millis() as u64;
            if !answer.raw_tool_calls.is_empty()
                || !answer.tool_proposals.is_empty()
                || answer.finish_reason != FinishReason::Stop
                || answer.content.trim().is_empty()
                || answer.content.len() > ANSWER_LIMIT
                || privacy::sensitive(&answer.content)
            {
                return Err("The model returned incomplete text, a tool proposal or sensitive material. No reply was accepted.".to_owned());
            }
            let (rss_after_kib, process_peak_kib) = broker::process_memory_kib();
            let metrics = LocalRunMetrics {
                text_input_tokens: fitted.measured,
                condensed_context: excerpts.shortened || fitted.condensed,
                resident_at_start,
                load_wait_ms,
                inference_ms,
                rss_before_kib,
                rss_after_kib,
                process_peak_kib,
                free_vram_mib: None,
            };
            Ok((answer, fitted.sampling, metrics))
        };
        tokio::pin!(inference);
        let response = tokio::select! {
            biased;
            ()=cancel.cancelled()=>{
                let _=signal.send(true);
                let _=tokio::time::timeout(Duration::from_secs(1),&mut inference).await;
                Err("Local request cancelled. The project is unchanged.".to_owned())
            },
            result=tokio::time::timeout(Duration::from_secs(seconds),&mut inference)=>match result{
                Ok(outcome)=>outcome,
                Err(_)=>{let _=signal.send(true);Err("The local model exceeded this request’s time limit.".to_owned())},
            },
        };
        // Diagnostics cannot take a successful response past its deadline.
        // A missing sample is distinct from zero available memory.
        let free_vram_mib = if response.is_ok()
            && self.config.inference.backend == rusted_types::InferenceBackendKind::Cuda
        {
            let remaining = Duration::from_secs(seconds).saturating_sub(start.elapsed());
            tokio::select! {
                biased;
                () = cancel.cancelled() => None,
                result = tokio::time::timeout(remaining.min(Duration::from_millis(450)),broker::gpu_free_mib()) =>
                    result.ok().and_then(|sample| sample.ok()).flatten(),
            }
        } else {
            None
        };
        dispatch::charge_time(p, start);
        let (reply, sampling, mut metrics) = match response {
            Ok(text) => text,
            Err(note) => {
                engine::observed(
                    p,
                    if cancel.is_cancelled() {
                        TaskState::Cancelled
                    } else {
                        TaskState::Blocked
                    },
                    &note,
                )?;
                return Ok(note);
            }
        };
        let answer = reply.content;
        metrics.free_vram_mib = free_vram_mib;
        let note =
            "Gemma returned a suggestion. Review it in Handoff. No project file has been changed.";
        engine::observed(p, TaskState::Planning, note)?;
        let model = format!("{} · {}", broker::BASELINE, broker::SDK_REV);
        let mut log = format!(
            "Local Gemma · {} · {} ms · unverified suggestion",
            kind.label(),
            start.elapsed().as_millis()
        );
        p.advice.push(Advice {
            task_id: p.task.id.clone(),
            request: request.clone(),
            model,
            runtime: Some(LocalModelTrace {
                metadata: broker::METADATA.to_owned(),
                tokenizer: Some("Embedded Gemma GGUF vocabulary (pinned SDK fallback)".into()),
                assets: broker::MANIFEST
                    .lines()
                    .filter_map(|row| row.split_once("  "))
                    .map(|(digest, name)| (name.to_owned(), digest.to_owned()))
                    .collect(),
                backend: self.config.inference.backend,
                context_length: self.config.inference.context_length,
                sampling: serde_json::to_value(&sampling).map_err(|_| ApiError::Internal)?,
                gpu_layers: self.config.inference.gpu_layers,
                metrics: Some(metrics),
                usage: reply.usage,
                available_before_mib,
                available_after_mib: broker::available_mib(),
            }),
            tree: p.current.tree.clone(),
            screenshot,
            answer: privacy::evidence_text(&answer, ANSWER_LIMIT),
            duration_ms: start.elapsed().as_millis() as u64,
            at: epoch_secs(),
        });
        if kind == AdviceKind::Draft && !cancel.is_cancelled() {
            if let (Some(file), Some(path)) = (draft(&answer), request.path) {
                let input = Incoming {
                    name: "gemma-draft.txt".into(),
                    data: file.as_bytes().to_vec(),
                    path: Some(path),
                    replace: false,
                    base: p.current.tree.clone(),
                    source: "Untrusted local Gemma draft".into(),
                    at: epoch_secs(),
                };
                match self.stage_candidate(p,Candidate::Artifact(input)).await{
                    Ok(())=>log.push_str(&format!(" · {}",dispatch::candidate_note(p))),
                    Err(_)=>p.task.note="Gemma returned text but the draft did not produce a valid, new in-scope change. Review the suggestion in Handoff.".into(),
                }
            } else {
                p.task.note =
                    "Gemma did not return one complete file. Review its response in Handoff."
                        .into();
            }
        }
        Ok(log)
    }
}
