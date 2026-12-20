//! Semantic inputs common to any guest application exposing accessible actions.
use super::{GuestRuntimeClient, ToolDefinition, ToolProposal, Window, query, sha256_hex};
use serde::Deserialize;
use serde_json::json;

pub(crate) const ACTIVATE: &str = "guest_control_activate";

#[derive(Deserialize)]
struct Control {
    label: String,
    role: String,
    handle: String,
    #[serde(default)]
    default: bool,
    #[serde(default)]
    focused: bool,
    #[serde(default)]
    checked: bool,
}
impl Control {
    fn digest(&self) -> String {
        sha256_hex(format!("{}\0{}", self.role, self.label).as_bytes())
    }
}

#[derive(Deserialize)]
pub(crate) struct Panel {
    window: String,
    pid: u32,
    controls: Vec<Control>,
    labels: Vec<String>,
}
impl Panel {
    pub(crate) async fn scan(vm: &dyn GuestRuntimeClient, window: &Window) -> Option<Self> {
        let data = query(vm, "rusted-controls", &[]).await?;
        Self::parse(&data, &window.id, window.pid)
    }
    fn parse(data: &str, id: &str, pid: u32) -> Option<Self> {
        let mut panel: Self = serde_json::from_str(data).ok()?;
        if panel.window != id || panel.pid != pid || panel.controls.len() > 128 {
            return None;
        }
        let mut count = std::collections::HashMap::new();
        for c in &panel.controls {
            *count.entry(c.label.clone()).or_insert(0) += 1;
        }
        panel.controls.retain(|c| {
            count.get(&c.label) == Some(&1)
                && !c.label.is_empty()
                && c.label.len() <= 80
                && !c.label.chars().any(char::is_control)
                && c.handle.len() == 64
                && c.handle.bytes().all(|b| b.is_ascii_hexdigit())
        });
        (!panel.controls.is_empty()).then_some(panel)
    }

    /// Preserve defaults when the task does not ask for a particular
    /// setting. Do not offer a previously executed handle to the model.
    pub(crate) fn remaining(
        mut self,
        used: &[(String, String)],
        goal: &str,
        modal: bool,
    ) -> Option<Self> {
        let goal = super::words(goal);
        self.controls.retain(|c| {
            let setting = matches!(
                c.role.as_str(),
                "radio button" | "check box" | "toggle button"
            );
            // Reduce the set of irrelevant actions for a local document.
            // This lexical filter supplements the independent approval gate.
            let label = super::words(&c.label);
            let unrelated = label.split_whitespace().any(|word| {
                matches!(
                    word,
                    "execute"
                        | "run"
                        | "script"
                        | "macro"
                        | "macros"
                        | "install"
                        | "remove"
                        | "delete"
                        | "download"
                        | "upload"
                        | "print"
                        | "export"
                        | "publish"
                        | "share"
                        | "email"
                        | "send"
                        | "mail"
                        | "extensions"
                        | "online"
                        | "updates"
                        | "preferences"
                        | "customize"
                )
            });
            !unrelated
                && !used.iter().any(|(handle, _)| handle == &c.handle)
                && (!modal || !setting || goal.contains(&label))
        });
        // A focused default button on a blocking dialog can be identified
        // without guessing from its label, position or the application name.
        // Never use a default as permission to dispatch.
        if modal
            && self
                .controls
                .iter()
                .any(|c| c.default && c.focused && c.role == "push button")
            && !self
                .controls
                .iter()
                .any(|c| goal.contains(&super::words(&c.label)) && !c.default)
        {
            self.controls
                .retain(|c| c.default && c.focused && c.role == "push button");
        }
        (!self.controls.is_empty()).then_some(self)
    }

    /// After visual progress, prefer actions named in the original objective
    /// over controls for exploring or formatting the new content. If the app
    /// uses different vocabulary, keep the full eligible catalog.
    pub(crate) fn prefer_explicit(&mut self, goal: &str) {
        let sentence = format!(" {} ", super::words(goal));
        let explicit = |item: &Control| {
            let text = super::words(&item.label);
            text.len() >= 3 && sentence.contains(&format!(" {text} "))
        };
        if self.controls.iter().any(explicit) {
            self.controls.retain(explicit);
        }
    }

    pub(crate) fn definition(&self) -> ToolDefinition {
        let labels: Vec<_> = self.controls.iter().map(|c| &c.label).collect();
        ToolDefinition::new(
            ACTIVATE,
            "Invoke one enabled control by its exact visible label.",
            json!({
                "type":"object","properties":{"label":{"type":"string","enum":labels}},"required":["label"],"additionalProperties":false
            }),
        )
    }
    pub(crate) fn context(&self) -> String {
        let names: Vec<_> = self
            .controls
            .iter()
            .map(|c| {
                let state = if c.default {
                    " (default)"
                } else if c.checked {
                    " (checked)"
                } else if c.focused {
                    " (focused)"
                } else {
                    ""
                };
                format!("{}{state}", c.label)
            })
            .collect();
        format!(
            "Observed labels {:?}. Available controls {:?}.",
            self.labels, names
        )
    }
    pub(crate) fn lookup(&self, digest: &str) -> Option<&str> {
        self.controls
            .iter()
            .find(|c| c.digest() == digest)
            .map(|c| c.label.as_str())
    }
    // Only a current observation can supply the capability handle. The model
    // selects a label. The guest repeats all checks at the point of action.
    pub(crate) fn bind(&self, call: &mut ToolProposal) -> Option<String> {
        if call.tool_name != ACTIVATE || call.arguments.len() != 1 {
            return None;
        }
        let label = call.arguments.get("label")?.as_str()?;
        let c = self.controls.iter().find(|c| c.label == label)?;
        call.arguments.insert("handle".into(), json!(c.handle));
        Some(c.digest())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserve_dialog_defaults_and_hide_consumed_controls() -> Result<(), String> {
        let data = json!({"window":"0x4","pid":9,"controls":[
            {"role":"radio button","label":"Square","handle":"a".repeat(64)},
            {"role":"push button","label":"Run example","handle":"c".repeat(64)},
            {"role":"push button","label":"Share via email","handle":"d".repeat(64)},
            {"role":"push button","label":"Apply","handle":"b".repeat(64)}
        ],"labels":[]})
        .to_string();
        let panel = || Panel::parse(&data, "0x4", 9).ok_or("bad dialog");
        let used = [("b".repeat(64), "Apply".to_owned())];
        assert!(panel()?.remaining(&used, "Draw a line", true).is_none());
        assert!(panel()?.remaining(&used, "Draw a square", true).is_some());
        let fresh = panel()?
            .remaining(&[], "Draw a line", true)
            .ok_or("no actions")?;
        assert_eq!(
            fresh.definition().parameters_schema["properties"]["label"]["enum"],
            json!(["Apply"])
        );
        Ok(())
    }

    #[test]
    fn only_focused_dialog_defaults_narrow_the_action_catalog() -> Result<(), String> {
        let data=json!({"window":"0x7","pid":8,"controls":[
            {"role":"push button","label":"Learn more","handle":"d".repeat(64)},
            {"role":"push button","label":"Continue","default":true,"focused":true,"handle":"c".repeat(64)}
        ],"labels":[]}).to_string();
        let panel = |modal| {
            Panel::parse(&data, "0x7", 8)
                .and_then(|p| p.remaining(&[], "Create a table", modal))
                .ok_or("missing controls")
        };
        let mut full = panel(false)?;
        full.prefer_explicit("A different language");
        assert_eq!(full.controls.len(), 2);
        full.prefer_explicit("Show the results and continue");
        assert_eq!(full.controls.len(), 1);
        assert_eq!(full.controls[0].label, "Continue");
        assert_eq!(
            panel(true)?.definition().parameters_schema["properties"]["label"]["enum"],
            json!(["Continue"])
        );
        Ok(())
    }

    #[test]
    fn handles_must_be_current_unique_and_from_the_probe() -> Result<(), String> {
        let data = |labels: &[&str], n: &str| {
            json!({"window":"0x4","pid":9,"controls":labels.iter().map(|s|json!({"role":"push button","label":s,"handle":n.repeat(64)})).collect::<Vec<_>>(),"labels":[]}).to_string()
        };
        let raw = data(&["Rotate"], "a");
        assert!(Panel::parse(&raw, "0x4", 8).is_none());
        assert!(Panel::parse(&raw, "0x3", 9).is_none());
        assert!(Panel::parse(&data(&["Rotate", "Rotate"], "b"), "0x4", 9).is_none());
        let mut call = ToolProposal {
            schema_version: 1,
            tool_name: ACTIVATE.into(),
            arguments: [("label".into(), json!("Rotate"))].into(),
        };
        let panel = Panel::parse(&raw, "0x4", 9).ok_or("missing panel")?;
        let digest = panel
            .bind(&mut call)
            .ok_or("did not resolve current label")?;
        assert_eq!(call.arguments["handle"], "a".repeat(64));
        assert!(panel.bind(&mut call).is_none());
        let next = Panel::parse(&data(&["Rotate"], "b"), "0x4", 9).ok_or("no new panel")?;
        assert_eq!(next.lookup(&digest), Some("Rotate"));
        call.arguments.remove("handle");
        assert_eq!(next.bind(&mut call), Some(digest));
        assert_eq!(call.arguments["handle"], "b".repeat(64));
        Ok(())
    }
}
