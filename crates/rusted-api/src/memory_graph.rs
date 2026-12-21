//! Read-only, server-rendered focus graph for the Learning inspector.
use super::escape_html as esc;
use rusted_types::learning::{LayoutCheck, LearningMemorySnapshot, MemoryNoteStatus};
use std::collections::BTreeMap;

#[derive(Default, serde::Deserialize)]
pub(super) struct View {
    node: Option<String>,
    q: Option<String>,
}

struct Node {
    kind: &'static str,
    title: String,
    description: String,
    links: Vec<(String, &'static str)>,
    runs: usize,
}

#[derive(Default)]
struct Graph(BTreeMap<String, Node>);

impl Graph {
    fn node(&mut self, id: &str, kind: &'static str, title: &str, description: &str) {
        self.0
            .entry(id.into())
            .or_insert_with(|| Node {
                kind,
                title: title.into(),
                description: description.into(),
                links: vec![],
                runs: 0,
            })
            .runs += 1;
    }

    fn link(&mut self, from: &str, to: &str, relation: &'static str, back: &'static str) {
        for (a, b, r) in [(from, to, relation), (to, from, back)] {
            if let Some(n) = self.0.get_mut(a)
                && !n.links.iter().any(|(id, _)| id == b)
            {
                n.links.push((b.into(), r));
            }
        }
    }

    fn project(s: &LearningMemorySnapshot) -> Self {
        let mut graph = Self::default();
        graph.node(
            "brave",
            "app",
            "Brave",
            s.overview
                .detected_browser_version
                .as_deref()
                .unwrap_or("Browser version pending"),
        );
        graph.node(
            "desktop",
            "app",
            "Guest desktop",
            "Completed workflows in the isolated guest",
        );
        graph.link("desktop", "brave", "application", "runs in");
        let mut layouts: Vec<(&str, &rusted_types::learning::GridLayout, String)> = Vec::new();
        for w in &s.workflows {
            if w.steps.is_empty() {
                continue;
            }
            let task = format!("task/{}", w.task_id);
            let app_id;
            let app = if let Some(d) = &w.desktop {
                app_id = format!("app/{}", d.application);
                graph.node(
                    &app_id,
                    "app",
                    &d.application,
                    "Verified in the guest desktop",
                );
                graph.link("desktop", &app_id, "application", "runs in");
                app_id.as_str()
            } else if w.steps.iter().any(|v| v.starts_with("guest_browser_")) {
                "brave"
            } else {
                "desktop"
            };
            let path = w
                .steps
                .iter()
                .map(|s| {
                    s.trim_start_matches("guest_")
                        .trim_start_matches("gui_")
                        .trim_start_matches("browser_")
                        .replace('_', " ")
                })
                .collect::<Vec<_>>();
            let flow = w.desktop.as_ref().map_or_else(
                || format!("flow/{}", w.steps.join("/")),
                |d| format!("flow/{app}/{}/{}", d.intent, w.steps.join("/")),
            );
            let document = w.steps.iter().any(|s| {
                matches!(
                    s.as_str(),
                    "guest_editor_type" | "guest_xedit_type" | "guest_document_type"
                )
            }) && w
                .steps
                .iter()
                .any(|s| matches!(s.as_str(), "guest_browser_open" | "guest_browser_open_in"));
            let label = if w
                .steps
                .iter()
                .any(|s| matches!(s.as_str(), "guest_sheet_create" | "guest_sheet_open"))
                && w.steps.last().is_some_and(|s| s == "guest_sheet_verify")
            {
                "Research → chart".into()
            } else if document {
                "Research → save summary".into()
            } else if w.steps == ["guest_browser_search_images", "guest_gui_click"] {
                "Image preview".into()
            } else if w.steps
                == [
                    "guest_browser_search_images",
                    "guest_gui_click",
                    "guest_gui_scroll",
                ]
            {
                "Scroll preview".into()
            } else if path.len() > 1 {
                format!("{} → {}", path[0], path[path.len() - 1])
            } else {
                path[0].clone()
            };
            let mut description = path.join(" → ");
            if let Some(d) = &w.desktop {
                let keys = d
                    .actions
                    .iter()
                    .filter(|a| !a.shortcut.is_empty())
                    .map(|a| a.shortcut.join("+"))
                    .collect::<Vec<_>>();
                for menu in d.actions.iter().filter_map(|a| a.menu.as_ref()) {
                    description.push_str(&format!(
                        " · menu {} of {}",
                        menu.index.saturating_add(1),
                        menu.count
                    ));
                }
                if !keys.is_empty() {
                    description.push_str(&format!(" · {}", keys.join(" → ")));
                }
            }
            graph.node(&flow, "workflow", &label, &description);
            graph.link(app, &flow, "workflow", "observed in");
            if let Some(name) = w.desktop.as_ref().and_then(|d| d.browser.as_ref()) {
                let browser = format!("app/{name}");
                graph.node(&browser, "app", name, "Discovered web browser");
                graph.link("desktop", &browser, "application", "runs in");
                graph.link(&browser, &flow, "workflow", "observed in");
            } else if document {
                graph.link("brave", &flow, "workflow", "observed in");
            }
            for (step, title) in w.steps.iter().zip(&path) {
                let action = format!("action/{step}");
                graph.node(&action, "action", title, step);
                graph.link(&flow, &action, "uses", "part of");
            }
            let mut detail = String::from("Completed task · successful actions only");
            if let Some(d) = &w.desktop {
                let state = match d.check {
                    LayoutCheck::New => "First verified workflow",
                    LayoutCheck::Changed => "Changed · learned again",
                    LayoutCheck::Reused => "Reused after window and visual checks",
                    LayoutCheck::Unavailable => "No confirmed helper",
                };
                detail = format!("{state} · {} · evidence {}", d.application, d.evidence);
                graph.node(&task, "task", w.task_id.as_str(), &detail);
                if let Some(src) = &d.source
                    && s.workflows.iter().any(|t| &t.task_id == src)
                {
                    let source = format!("task/{src}");
                    graph.node(&source, "task", src.as_str(), "");
                    graph.link(&task, &source, "checked against", "checked by");
                }
            }
            if let Some(g) = &w.grid {
                let state = match g.check {
                    LayoutCheck::New => "New layout",
                    LayoutCheck::Reused => "Reused after visual check",
                    LayoutCheck::Changed => "Changed · scanned again",
                    LayoutCheck::Unavailable => "Version unknown · scanned again",
                };
                let (width, height) = g.layout.display;
                let (top, h) = g.layout.row;
                let (left, right) = g.layout.span;
                let ver = g.browser_version.as_deref().unwrap_or("Unknown version");
                let layout = if let Some((_, _, key)) = layouts
                    .iter()
                    .find(|(v, layout, _)| *v == ver && layout.same_grid(&g.layout))
                {
                    key.clone()
                } else {
                    let key = format!("layout/{ver}/{width}/{height}/{left}/{right}/{top}/{h}");
                    layouts.push((ver, &g.layout, key.clone()));
                    key
                };
                let description = format!(
                    "{ver} · grid from {left} to {right} px · first row starts at {top} px and is {h} px tall. {state}."
                );
                graph.node(
                    &layout,
                    "layout",
                    &format!("{width} × {height}"),
                    &description,
                );
                graph.link(&flow, &layout, "verified layout", "used by");
                graph.link(app, &layout, "learned layout", "observed in");
                detail = format!("{state} · evidence {}", g.evidence);
                graph.node(&task, "task", w.task_id.as_str(), &detail);
                graph.link(&task, &layout, "observed", "evidence");
                if let Some(src) = &g.source
                    && s.workflows
                        .iter()
                        .any(|t| &t.task_id == src && !t.steps.is_empty())
                {
                    let source = format!("task/{src}");
                    graph.node(&source, "task", src.as_str(), "");
                    graph.link(&task, &source, "checked against", "checked by");
                }
            }
            graph.node(&task, "task", w.task_id.as_str(), &detail);
            if let Some(n) = graph.0.get_mut(&task) {
                n.description = detail;
            }
            graph.link(&flow, &task, "example", "workflow");
        }
        for note in s
            .temporary_lessons
            .iter()
            .filter(|l| l.status != MemoryNoteStatus::Rejected)
            .take(128)
        {
            let id = format!("note/{}", note.lesson_id);
            graph.node(
                &id,
                "note",
                &note.title,
                &format!("{:?} · {}", note.status, note.reusable_lesson),
            );
            graph.link("brave", &id, "note", "about");
            if let Some(t) = &note.task_id {
                let task = format!("task/{t}");
                graph.node(&task, "task", t.as_str(), "Source task");
                graph.link(&id, &task, "source", "informed");
            }
        }
        for skill in s.reusable_skills.iter().take(128) {
            let id = format!("skill/{}", skill.skill_id);
            graph.node(
                &id,
                "skill",
                &skill.title,
                &format!("Version {} · {}", skill.version, skill.lesson),
            );
            graph.link("brave", &id, "skill", "about");
            for t in skill.related_task_ids.iter().take(16) {
                let task = format!("task/{t}");
                graph.node(&task, "task", t.as_str(), "Source task");
                graph.link(&id, &task, "source", "informed");
            }
        }
        graph
    }
}

fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_".contains(&b) {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

fn dot(id: &str, node: &Node, x: i32, y: i32, center: bool) -> String {
    let title = esc(&node.title);
    let short = if node.kind == "task" && node.title.chars().count() > 15 {
        format!(
            "…{}",
            esc(&node
                .title
                .chars()
                .skip(node.title.chars().count() - 11)
                .collect::<String>())
        )
    } else if node.title.chars().count() > 15 {
        format!("{}…", esc(&node.title.chars().take(14).collect::<String>()))
    } else {
        title.clone()
    };
    let radius = if center { 12 } else { 7 };
    format!(
        r#"<a class="kg-{}" href="?node={}" aria-label="{title}"><title>{title}</title><g transform="translate({x},{y})"><circle class="halo" r="{}"/><circle r="{radius}"/><text y="{}">{short}</text></g></a>"#,
        node.kind,
        encode(id),
        radius + 5,
        radius + 16
    )
}

pub(super) fn render(s: &LearningMemorySnapshot, view: View) -> String {
    let graph = Graph::project(s);
    let focus = view
        .node
        .as_deref()
        .filter(|k| graph.0.contains_key(*k))
        .unwrap_or("brave");
    let n = &graph.0[focus];
    let query = view
        .q
        .as_deref()
        .unwrap_or("")
        .trim()
        .chars()
        .take(80)
        .collect::<String>();
    let lower = query.to_lowercase();
    let mut neighbors: Vec<_> = n
        .links
        .iter()
        .filter_map(|(k, r)| graph.0.get(k).map(|v| (k, *r, v)))
        .collect();
    neighbors.sort_by_key(|(_, _, v)| match v.kind {
        "layout" => 0,
        "workflow" => 1,
        "skill" => 2,
        "app" => 3,
        "action" => 4,
        _ => 5,
    });
    let mut lines = String::new();
    let mut dots = dot(focus, n, 180, 116, true);
    for ((key, _, neighbor), (x, y)) in neighbors.iter().zip([
        (74, 61),
        (286, 65),
        (278, 178),
        (81, 181),
        (180, 24),
        (180, 215),
    ]) {
        lines.push_str(&format!(r#"<path d="M180 116 L{x} {y}"/>"#));
        dots.push_str(&dot(key, neighbor, x, y, false));
    }
    let repeat = if matches!(n.kind, "workflow" | "layout") {
        format!(" · {} {}", n.runs, if n.runs == 1 { "run" } else { "runs" })
    } else {
        String::new()
    };
    let jump = if n.kind == "task" {
        format!(
            r#"<a target="_blank" rel="noopener" href="/ui/tasks/{}">Open task ↗</a>"#,
            encode(&n.title)
        )
    } else {
        String::new()
    };
    let mut html = format!(
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Knowledge graph · RUSTED AI</title><link rel="stylesheet" href="/assets/control_room.css"></head>
    <body class="kg"><main>
    <header><strong>Knowledge graph</strong><a href="/ui/memory">Home</a><a href="">Refresh</a></header>
    <section class="kg-grid"><div><svg viewBox="0 0 360 255" aria-label="{} and connected memories">{lines}{dots}</svg>
    <article><small class="kg-{}">{}{repeat}</small><h2>{}</h2><p>{}</p>{jump}</article></div>
    <div><form method="get"><input type="search" name="q" value="{}" maxlength="80" aria-label="Search all memories" placeholder="Search {} nodes"><button>Search</button></form>"#,
        esc(&n.title),
        n.kind,
        n.kind,
        esc(&n.title),
        esc(&n.description),
        esc(&query),
        graph.0.len()
    );
    let results: Vec<_> = if lower.is_empty() {
        neighbors
    } else {
        graph
            .0
            .iter()
            .filter(|(_, v)| {
                v.title.to_lowercase().contains(&lower)
                    || v.description.to_lowercase().contains(&lower)
                    || v.kind.contains(&lower)
            })
            .map(|(k, v)| (k, v.kind, v))
            .collect()
    };
    html.push_str(&format!(
        "<h3>{} · {}</h3>",
        if lower.is_empty() {
            "Connections"
        } else {
            "Search results"
        },
        results.len()
    ));
    for (key, relation, v) in results {
        let runs = if matches!(v.kind, "workflow" | "layout") {
            format!(" · {}×", v.runs)
        } else {
            String::new()
        };
        html.push_str(&format!(r#"<a class="kg-row kg-{}" href="?node={}"><span>{}{runs}</span><small>{relation}</small></a>"#,v.kind,encode(key),esc(&v.title)));
    }
    html.push_str("</div></section><footer>Recent history · up to 128 completed tasks. Workflows show observed actions. Verified app steps and browser layouts are checked before reuse. No actions run from this view.</footer></main></body></html>");
    html
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusted_types::{
        TaskId,
        learning::{GridLayout, GridObservation, WorkflowTrace},
    };

    #[test]
    fn application_graph_separates_identical_paths_and_links_the_checked_source()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut snapshot = LearningMemorySnapshot::default();
        for (id, app, source) in [
            ("task-three", "Notes", Some(TaskId::new("task-one")?)),
            ("task-two", "Viewer", None),
            ("task-one", "Notes", None),
        ] {
            snapshot.workflows.push(WorkflowTrace {
                task_id: TaskId::new(id)?,
                updated_at_epoch_secs: 1,
                steps: vec!["guest_app_open".into(), "guest_gui_hotkey".into()],
                grid: None,
                desktop: Some(rusted_types::learning::AppWorkflow {
                    browser: None,
                    application: app.into(),
                    intent: "same".into(),
                    actions: vec![],
                    check: if source.is_some() {
                        LayoutCheck::Reused
                    } else {
                        LayoutCheck::New
                    },
                    source,
                    evidence: "proof".into(),
                }),
            });
        }
        let graph = Graph::project(&snapshot);
        assert_eq!(graph.0.values().filter(|n| n.kind == "workflow").count(), 2);
        assert_eq!(graph.0["app/Notes"].runs, 2);
        let task = &graph.0["task/task-three"];
        assert!(task.description.contains("Reused"));
        assert!(
            task.links
                .contains(&("task/task-one".into(), "checked against"))
        );
        Ok(())
    }

    #[test]
    fn research_links_the_discovered_browser_and_editor() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut snapshot = LearningMemorySnapshot::default();
        snapshot.workflows.push(WorkflowTrace {
            task_id: TaskId::new("paired")?,
            updated_at_epoch_secs: 1,
            grid: None,
            steps: vec![
                "guest_browser_open_in".into(),
                "guest_document_type".into(),
                "guest_fs_read".into(),
            ],
            desktop: Some(rusted_types::learning::AppWorkflow {
                browser: Some("Orbit".into()),
                application: "Folio".into(),
                intent: "pair".into(),
                actions: vec![],
                check: LayoutCheck::New,
                source: None,
                evidence: "proof".into(),
            }),
        });
        let graph = Graph::project(&snapshot);
        let (flow, _) = graph
            .0
            .iter()
            .find(|(_, n)| n.title == "Research → save summary")
            .ok_or("missing workflow")?;
        for id in ["app/Orbit", "app/Folio"] {
            assert!(graph.0[id].links.contains(&(flow.clone(), "workflow")));
        }
        assert!(!graph.0["brave"].links.contains(&(flow.clone(), "workflow")));
        Ok(())
    }

    #[test]
    fn repeated_routes_share_nodes_and_link_to_their_sources()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut s = LearningMemorySnapshot::default();
        for i in [2, 1] {
            s.workflows.push(WorkflowTrace {
                task_id: TaskId::new(format!("example-{i}"))?,
                updated_at_epoch_secs: i,
                steps: vec![
                    "guest_browser_search_images".into(),
                    "guest_gui_click".into(),
                ],
                desktop: None,
                grid: Some(GridObservation {
                    browser_version: Some("Brave 1".into()),
                    layout: GridLayout {
                        display: (800, 600),
                        span: (10, 780 + i as u32),
                        row: (200, 120),
                    },
                    check: if i == 2 {
                        LayoutCheck::Reused
                    } else {
                        LayoutCheck::New
                    },
                    source: if i == 2 {
                        Some(TaskId::new("example-1")?)
                    } else {
                        None
                    },
                    evidence: "<private>".into(),
                }),
            });
        }
        let graph = Graph::project(&s);
        let flows: Vec<_> = graph.0.values().filter(|n| n.kind == "workflow").collect();
        assert_eq!(flows.len(), 1);
        assert_eq!(flows[0].runs, 2);
        assert_eq!(graph.0.values().filter(|n| n.kind == "layout").count(), 1);
        let html = render(
            &s,
            View {
                node: Some("task/example-2".into()),
                q: None,
            },
        );
        assert!(html.contains("Reused after visual check"));
        assert!(html.contains("checked against"));
        assert!(html.contains("task%2Fexample-1"));
        assert!(html.contains("&lt;private&gt;"));
        assert!(!html.contains("<private>"));
        Ok(())
    }
}
