//! App-independent XDG role discovery. The guest launches a trusted desktop
//! entry through GIO. We never interpret Exec as a command line.
use super::{active, query, words};
use rusted_tools::schema::{DESKTOP_ROOTS, launcher_path, valid_desktop_id};
use rusted_vm::GuestRuntimeClient;

pub const SEARCH: &str = "guest_browser_search_in";
pub const VISIT: &str = "guest_browser_open_in";
pub const OPEN: &str = "guest_document_open";
pub const TYPE: &str = "guest_document_type";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    executable: String,
    class: String,
    browser: bool,
    spreadsheet: bool,
    pub(super) extension: Option<&'static str>,
}
impl Entry {
    fn parse(id: &str, text: &str) -> Option<Self> {
        launcher_path(id)?;
        let mut lines = text.lines().skip_while(|s| *s != "[Desktop Entry]");
        lines.next()?;
        let fields = lines
            .take_while(|s| !s.starts_with('['))
            .collect::<Vec<_>>();
        let get = |key: &str| fields.iter().find_map(|s| s.strip_prefix(key));
        if get("Type=")? != "Application"
            || ["Hidden=", "NoDisplay="]
                .iter()
                .any(|key| get(key) == Some("true"))
        {
            return None;
        }
        let has =
            |key: &str, value: &str| get(key).is_some_and(|s| s.split(';').any(|k| k == value));
        let browser =
            has("Categories=", "WebBrowser") && has("MimeType=", "x-scheme-handler/https");
        let editor = has("Categories=", "TextEditor") && has("MimeType=", "text/plain");
        let extension = rusted_tools::workbook::extension(get("MimeType=")?);
        let spreadsheet = has("Categories=", "Spreadsheet") && extension.is_some();
        let terminal = get("Terminal=") == Some("true");
        if browser == (editor || spreadsheet) || terminal {
            return None;
        }
        let name = get("Name=")?;
        if name.is_empty()
            || name.len() > 64
            || !name
                .chars()
                .all(|c| c.is_alphanumeric() || " ._+-".contains(c))
        {
            return None;
        }
        let mut cmd = get("Exec=")?.split_whitespace();
        let executable = cmd.next()?.rsplit('/').next()?;
        if !valid_desktop_id(executable)
            || !cmd.any(|flag| {
                matches!(flag, "%u" | "%U") || (!browser && matches!(flag, "%f" | "%F"))
            })
        {
            return None;
        }
        let class = get("StartupWMClass=")
            .filter(|s| valid_desktop_id(s))
            .unwrap_or(executable);
        Some(Self {
            id: id.into(),
            name: name.into(),
            executable: executable.into(),
            class: class.into(),
            browser,
            spreadsheet,
            extension,
        })
    }

    fn matches(&self, class: &str) -> bool {
        [&self.class, &self.executable, &self.name]
            .iter()
            .any(|a| a.eq_ignore_ascii_case(class))
    }

    pub async fn read(vm: &dyn GuestRuntimeClient, id: &str) -> Option<Self> {
        let path = launcher_path(id)?;
        // Never follow a symlink, a user-owned entry or a writable launcher.
        let mode = query(vm, "stat", &["-c", "%u:%a:%F", &path]).await?;
        if !matches!(
            mode.trim(),
            "0:644:regular file" | "0:755:regular file" | "0:444:regular file"
        ) {
            return None;
        }
        let contents = query(vm, "head", &["-c", "24000", &path]).await?;
        Self::parse(id, &contents)
    }

    pub async fn browser_active(&self, vm: &dyn GuestRuntimeClient, id: &str, props: &str) -> bool {
        let Some((class, pid)) = properties(props) else {
            return false;
        };
        self.browser
            && self.matches(class)
            && self.owns_process(vm, pid).await
            && active(vm).await.as_deref() == Some(id)
    }
    async fn owns_process(&self, vm: &dyn GuestRuntimeClient, pid: &str) -> bool {
        query(vm, "ps", &["-p", pid, "-o", "comm="])
            .await
            .is_some_and(|s| {
                let comm = s.trim();
                self.matches(comm)
                    || (!comm.is_empty()
                        && self
                            .executable
                            .strip_prefix(comm)
                            .is_some_and(|s| s.starts_with('-')))
            })
    }
    /// Some applications start a different process through a launcher.
    /// Require the registered window class and exact document title, also
    /// binding a transient dialog to its same-process parent.
    pub async fn sheet_focus(
        &self,
        vm: &dyn GuestRuntimeClient,
        path: &str,
    ) -> Option<(String, u32, String, bool)> {
        if !self.spreadsheet {
            return None;
        }
        let id = active(vm).await?;
        let props = query(
            vm,
            "xprop",
            &[
                "-display",
                ":0",
                "-id",
                &id,
                "WM_CLASS",
                "_NET_WM_PID",
                "_NET_WM_NAME",
                "WM_TRANSIENT_FOR",
            ],
        )
        .await?;
        let (_, pid) = properties(&props)?;
        let parent = props
            .lines()
            .find(|s| s.starts_with("WM_TRANSIENT_FOR("))
            .and_then(|s| s.split_once("0x"))
            .and_then(|(_, h)| u32::from_str_radix(h.trim(), 16).ok())
            .filter(|n| *n > 0);
        let main = if let Some(n) = parent {
            query(
                vm,
                "xprop",
                &[
                    "-display",
                    ":0",
                    "-id",
                    &format!("0x{n:x}"),
                    "WM_CLASS",
                    "_NET_WM_PID",
                    "_NET_WM_NAME",
                ],
            )
            .await?
        } else {
            props.clone()
        };
        let (class, owner) = properties(&main)?;
        if owner != pid
            || !self.matches(class)
            || (!path.is_empty()
                && !title(&main)?
                    .split(|c: char| !c.is_ascii_alphanumeric() && !"._-".contains(c))
                    .any(|s| s == path))
            || active(vm).await.as_deref() != Some(&id)
        {
            return None;
        }
        Some((
            id,
            pid.parse().ok()?,
            title(&props)?.chars().take(150).collect(),
            parent.is_some(),
        ))
    }

    pub async fn document(
        &self,
        vm: &dyn GuestRuntimeClient,
        path: &str,
    ) -> Option<(String, String)> {
        if self.browser || self.spreadsheet {
            return None;
        }
        let id = active(vm).await?;
        let props = query(
            vm,
            "xprop",
            &[
                "-display",
                ":0",
                "-id",
                &id,
                "WM_CLASS",
                "_NET_WM_PID",
                "_NET_WM_NAME",
            ],
        )
        .await?;
        let (class, pid) = properties(&props)?;
        if !self.matches(class) || !self.owns_process(vm, pid).await {
            return None;
        }
        let title = props
            .lines()
            .find(|l| l.starts_with("_NET_WM_NAME("))?
            .split_once(" = ")?
            .1;
        if !title
            .split(|c: char| !c.is_ascii_alphanumeric() && !"._-".contains(c))
            .any(|t| t == path)
        {
            return None;
        }
        let args = query(vm, "ps", &["-ww", "-p", pid, "-o", "args="]).await?;
        let cwd = query(vm, "pwd", &[]).await?;
        let expected = format!("{}/{path}", cwd.trim_end());
        let mut cmd = args.split_whitespace();
        if args.lines().count() != 1
            || cmd.next()?.rsplit('/').next()? != self.executable
            || !cmd.any(|s| s == expected || s == format!("file://{expected}"))
            || active(vm).await.as_deref() != Some(&id)
        {
            return None;
        }
        Some((id, pid.to_owned()))
    }
}
fn title(props: &str) -> Option<&str> {
    Some(
        props
            .lines()
            .find(|s| s.starts_with("_NET_WM_NAME("))?
            .split_once(" = ")?
            .1,
    )
}
fn properties(props: &str) -> Option<(&str, &str)> {
    let class = props
        .lines()
        .find(|l| l.starts_with("WM_CLASS("))?
        .split('"')
        .nth(3)?;
    let pid = props
        .lines()
        .find(|l| l.starts_with("_NET_WM_PID("))?
        .split_once(" = ")?
        .1
        .trim();
    (pid.parse::<u32>().ok()? > 0).then_some((class, pid))
}

#[derive(Default)]
pub struct Inventory {
    pub browsers: Vec<Entry>,
    pub editors: Vec<Entry>,
    pub browser: Option<Entry>,
    pub editor: Option<Entry>,
    pub target: Option<(String, String)>,
}
impl Inventory {
    pub async fn scan(vm: &dyn GuestRuntimeClient, goal: &str) -> Self {
        let mut entries = vec![];
        for (scope, root) in DESKTOP_ROOTS {
            let Some(files) = query(vm, "ls", &["-1", root]).await else {
                continue;
            };
            let paths = files
                .lines()
                .filter_map(|s| s.strip_suffix(".desktop"))
                .filter(|s| valid_desktop_id(s))
                .take(256)
                .map(|s| format!("{root}/{s}.desktop"))
                .collect::<Vec<_>>();
            for group in paths.chunks(46) {
                let mut args = vec!["-lE", "^Categories=.*(TextEditor|WebBrowser|Spreadsheet)"];
                args.extend(group.iter().map(String::as_str));
                let Some(hits) = query(vm, "grep", &args).await else {
                    continue;
                };
                for path in hits
                    .lines()
                    .filter(|s| group.iter().any(|p| p == s))
                    .take(16)
                {
                    let Some(stem) = path
                        .rsplit('/')
                        .next()
                        .and_then(|s| s.strip_suffix(".desktop"))
                    else {
                        continue;
                    };
                    if let Some(entry) = Entry::read(vm, &format!("{scope}:{stem}")).await {
                        entries.push(entry);
                    }
                }
            }
        }
        let default = query(
            vm,
            "xdg-mime",
            &["query", "default", "x-scheme-handler/https"],
        )
        .await
        .unwrap_or_default();
        Self::select(entries, goal, default.trim())
    }
    fn select(entries: Vec<Entry>, goal: &str, default: &str) -> Self {
        let sentence = format!(" {} ", words(goal).join(" "));
        let alternate = words(goal).iter().any(|s| {
            matches!(
                s.as_str(),
                "different" | "alternative" | "unfamiliar" | "another" | "nondefault"
            )
        });
        let (mut browsers, mut editors): (Vec<_>, Vec<_>) =
            entries.into_iter().partition(|a| a.browser);
        editors.retain(|e| e.spreadsheet == super::sheet::wanted(goal));
        for group in [&mut browsers, &mut editors] {
            let explicit = |e: &Entry| {
                [&e.name, &e.executable]
                    .iter()
                    .any(|s| sentence.contains(&format!(" {} ", words(s).join(" "))))
            };
            if group.iter().any(explicit) {
                group.retain(explicit);
            } else if group.first().is_some_and(|e| e.browser) && alternate {
                let default_exec = group
                    .iter()
                    .find(|e| {
                        e.id.split_once(':')
                            .is_some_and(|(_, s)| Some(s) == default.strip_suffix(".desktop"))
                    })
                    .map(|e| e.executable.clone());
                group.retain(|e| Some(&e.executable) != default_exec.as_ref());
            }
            group.sort_by_key(|a| a.executable.clone());
            group.dedup_by(|a, b| a.executable == b.executable);
            group.truncate(8);
        }
        Self {
            browsers,
            editors,
            ..Default::default()
        }
    }
    pub fn describe(list: &[Entry]) -> String {
        list.iter()
            .map(|a| format!("{} ({})", a.id, a.name))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

use super::State;
use rusted_types::{ToolDefinition, ToolProposal};
use serde_json::json;

impl Inventory {
    pub fn tools(
        &self,
        state: State,
        path: &str,
        mut defs: Vec<ToolDefinition>,
    ) -> Vec<ToolDefinition> {
        for d in &mut defs {
            let (name, desc, candidates) = match d.name.as_str() {
                super::web::SEARCH => (
                    SEARCH,
                    "Search the web with an installed browser and a short plain query.",
                    self.browsers.as_slice(),
                ),
                "guest_browser_open" => (
                    VISIT,
                    "Open one exact search result in the selected browser.",
                    self.browser.as_slice(),
                ),
                super::web::OPEN => (
                    OPEN,
                    "Open a new plain .txt file using a registered graphical editor.",
                    self.editors.as_slice(),
                ),
                super::web::TYPE => (
                    TYPE,
                    "Type the comparison into the current document.",
                    self.editor.as_slice(),
                ),
                _ => {
                    d.description = d.description.replace("Brave", "the selected browser");
                    continue;
                }
            };
            d.name = name.into();
            d.description = desc.into();
            let ids: Vec<_> = candidates.iter().map(|e| &e.id).collect();
            d.parameters_schema["properties"]["desktop_id"] = json!({"type":"string","enum":ids});
            if let Some(fields) = d.parameters_schema["required"].as_array_mut() {
                fields.push(json!("desktop_id"));
            }
            if name == TYPE {
                d.parameters_schema["properties"]["path"] = json!({"type":"string","enum":[path]});
            }
        }
        defs.retain(|d| match d.name.as_str() {
            super::READ => state == State::Saved,
            super::HOTKEY => matches!(state, State::Page | State::Selection | State::Draft),
            super::CLIP => state == State::Copied,
            "guest_screenshot" => state == State::Loading,
            OPEN => state == State::Material,
            TYPE => state == State::Blank,
            _ => true,
        });
        defs
    }

    pub fn select_call(&mut self, tool: &str, id: &str) -> bool {
        match tool {
            SEARCH => {
                self.browser = self.browsers.iter().find(|a| a.id == id).cloned();
                self.browser.is_some()
            }
            VISIT => self.browser.as_ref().is_some_and(|e| e.id == id),
            OPEN | super::sheet::OPEN_GRID => {
                self.editor = self.editors.iter().find(|a| a.id == id).cloned();
                self.editor.is_some()
            }
            TYPE => self.editor.as_ref().is_some_and(|e| e.id == id),
            _ => true,
        }
    }
    pub async fn focused(&self, vm: &dyn GuestRuntimeClient, path: &str) -> bool {
        let Some(editor) = self.editor.as_ref() else {
            return false;
        };
        self.target.is_some()
            && editor.document(vm, path).await == self.target
            && super::vacant(vm, path).await
    }
}

/// Repeat the trust and role check after a potentially long approval delay.
pub(crate) async fn dispatch_ready(vm: &dyn GuestRuntimeClient, call: &ToolProposal) -> bool {
    let arg = |key: &str| {
        call.arguments
            .get(key)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
    };
    let Some(entry) = Entry::read(vm, arg("desktop_id")).await else {
        return false;
    };
    let path = arg("path");
    match call.tool_name.as_str() {
        SEARCH | VISIT => entry.browser,
        OPEN => !entry.browser && !entry.spreadsheet && super::vacant(vm, path).await,
        super::sheet::OPEN_GRID | super::sheet::INPUT => {
            if !entry.spreadsheet
                || entry.extension != path.rsplit_once('.').map(|(_, s)| s)
                || !super::vacant(vm, path).await
            {
                return false;
            }
            if call.tool_name == super::sheet::OPEN_GRID {
                return true;
            }
            let Some((id, pid, _, modal)) = entry.sheet_focus(vm, "").await else {
                return false;
            };
            let action = call
                .arguments
                .get("input")
                .and_then(|v| v.get("action"))
                .and_then(|v| v.as_str());
            id == arg("window")
                && call.arguments.get("pid") == Some(&serde_json::json!(pid))
                && modal == matches!(action, Some("fill" | "confirm"))
        }
        TYPE => entry.document(vm, path).await.is_some() && super::vacant(vm, path).await,
        _ => false,
    }
}

// A horizontally scrolled document can hide its first words. Verify a
// contiguous passage independently of the full byte-for-byte read-back.
pub(super) fn matches_text(visible: &[String], draft: &[String]) -> bool {
    visible
        .windows(5)
        .any(|phrase| draft.windows(5).any(|line| line == phrase))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handlers_must_declare_the_document_format() -> Result<(), String> {
        let entry = EDITOR.replace("TextEditor", "Spreadsheet").replace(
            "text/plain",
            "application/vnd.oasis.opendocument.spreadsheet",
        );
        let handler = Entry::parse("system:graph", &entry).ok_or("no handler")?;
        assert!(Entry::parse("system:graph", &entry.replace("Spreadsheet", "Viewer")).is_none());
        let editor = Entry::parse("system:text", EDITOR).ok_or("no editor")?;
        let roles = Inventory::select(
            vec![editor, handler],
            "research and save a spreadsheet with a chart",
            "",
        );
        assert_eq!(roles.editors.len(), 1);
        assert_eq!(roles.editors[0].id, "system:graph");
        Ok(())
    }

    const BROWSER: &str = "[Desktop Entry]\nType=Application\nName=Orbit\nExec=/usr/bin/orbit %u\nCategories=WebBrowser;\nMimeType=x-scheme-handler/https;\nStartupWMClass=Orbit-Win";
    const EDITOR: &str = "[Desktop Entry]\nType=Application\nName=Folio\nExec=folio %F\nCategories=Utility;TextEditor;\nMimeType=text/plain;";

    #[test]
    fn roles_require_visible_graphical_launchers_and_matching_mime_types() {
        for invalid in [
            format!("{EDITOR}\nTerminal=true"),
            format!("{EDITOR}\nNoDisplay=true"),
            format!("{BROWSER}\nHidden=true"),
            EDITOR.replace("%F", "--options"),
            BROWSER.replace("https", "http"),
            EDITOR.replace("TextEditor", "Settings"),
            EDITOR.replace(
                "text/plain",
                "text/html\n[Desktop Action Edit]\nMimeType=text/plain",
            ),
        ] {
            assert!(Entry::parse("system:folio", &invalid).is_none());
        }
        assert!(Entry::parse("user:orbit", BROWSER).is_none());
        assert!(Entry::parse("snap:../bad", EDITOR).is_none());
    }

    #[test]
    fn alternate_filters_default_alias_and_pins_roles() -> Result<(), String> {
        let ordinary = Entry::parse("system:orb", BROWSER).ok_or("browser")?;
        let alias = Entry::parse("system:alt", BROWSER).ok_or("alias")?;
        let other = Entry::parse(
            "snap:sky",
            &BROWSER.replace("orbit", "sky").replace("Orbit", "Sky"),
        )
        .ok_or("alternate")?;
        let note = Entry::parse("system:folio", EDITOR).ok_or("editor")?;
        let mut inventory = Inventory::select(
            vec![ordinary, alias, other.clone(), note.clone()],
            "Discover an unfamiliar browser and text editor",
            "orb.desktop",
        );
        assert_eq!(inventory.browsers, [other]);
        assert_eq!(inventory.editors, [note]);
        assert!(!inventory.select_call(SEARCH, "system:folio"));
        assert!(inventory.select_call(SEARCH, "snap:sky"));
        assert!(!inventory.select_call(VISIT, "system:orb"));
        assert!(inventory.select_call(OPEN, "system:folio"));
        assert!(!inventory.select_call(TYPE, "snap:sky"));
        assert!(inventory.select_call(TYPE, "system:folio"));
        Ok(())
    }

    #[test]
    fn catalog_and_workflow_identity_come_from_the_selected_pair() -> Result<(), String> {
        let mut task = super::super::Research::new("Compare two web sources and save a summary.")
            .ok_or("task")?;
        let browser = Entry::parse("snap:orbit", BROWSER).ok_or("browser")?;
        let editor = Entry::parse("system:folio", EDITOR).ok_or("editor")?;
        task.apps = Some(Inventory::select(vec![browser, editor], "", ""));
        let first = task.catalog(&[]);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].name, SEARCH);
        assert_eq!(
            first[0].parameters_schema["properties"]["desktop_id"]["enum"],
            json!(["snap:orbit"])
        );
        task.state = State::Draft;
        assert!(task.permits(&["ctrl".into(), "s".into()]));
        assert!(!task.permits(&["ctrl".into(), "o".into()]));
        let (app, identity, typing) = task.identity();
        assert_eq!((app, typing), ("Folio", TYPE));
        task.apps.as_mut().ok_or("apps")?.browsers[0].id = "system:orbit".into();
        assert_ne!(identity, task.identity().1);
        Ok(())
    }

    #[test]
    fn blind_read_requires_a_contiguous_visible_passage() {
        let draft = words("Only this long line of text is visible.");
        assert!(matches_text(&words("line of text is visible"), &draft));
        assert!(!matches_text(&words("line of words is visible"), &draft));
        assert!(!matches_text(&words("visible"), &draft));
    }
}
