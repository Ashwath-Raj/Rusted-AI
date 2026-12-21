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
pub(crate) struct Field {
    pub(crate) value: String,
    pub(crate) handle: String,
}
#[derive(Deserialize)]
pub(crate) struct Panel {
    window: String,
    pid: u32,
    controls: Vec<Control>,
    labels: Vec<String>,
    pub(crate) field: Option<Field>,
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
        (!panel.controls.is_empty() || panel.field.is_some()).then_some(panel)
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
            let choice = c.role == "table cell";
            !unrelated
                && (!choice || (modal && !c.checked && goal.split_whitespace().any(|s| s == label)))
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

    pub(crate) fn choose_setting(&mut self, goal: &str) {
        let choice = |c: &Control| {
            c.role == "table cell"
                && super::words(goal)
                    .split_whitespace()
                    .any(|w| w == super::words(&c.label))
        };
        if self.controls.iter().any(choice) {
            self.controls.retain(choice);
        }
    }

    /// Reformat the *same* live candidates when a model repeats a stale
    /// label. Numbers are local to this observation and never persisted.
    pub(crate) fn numbered(&self) -> (String, ToolDefinition) {
        let choices: Vec<_> = self
            .controls
            .iter()
            .enumerate()
            .map(|(i, c)| format!("{} = {:?}", i + 1, c.label))
            .collect();
        let numbers: Vec<_> = (1..=choices.len()).map(|n| n.to_string()).collect();
        (
            choices.join(", "),
            ToolDefinition::new(
                ACTIVATE,
                "Choose one current control by number.",
                json!({
                    "type":"object","properties":{"option":{"type":"string","enum":numbers}},"required":["option"],"additionalProperties":false
                }),
            ),
        )
    }

    pub(crate) fn bind_number(&self, call: &mut ToolProposal) -> Option<String> {
        if call.tool_name != ACTIVATE || call.arguments.len() != 1 {
            return None;
        }
        let value = call.arguments.get("option")?.as_str()?;
        let index = value.parse::<usize>().ok()?;
        if value != index.to_string() {
            return None;
        }
        let c = self.controls.get(index.checked_sub(1)?)?;
        call.arguments.remove("option");
        call.arguments.insert("label".into(), json!(c.label));
        self.bind(call)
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
    fn stale_label_reselection_binds_only_to_a_live_option() -> Result<(), String> {
        let data = json!({"window":"0x9","pid":10,"labels":[],"controls":[
            {"role":"push button","label":"Leave","handle":"1".repeat(64)},
            {"role":"push button","label":"Commit","handle":"2".repeat(64)}
        ]})
        .to_string();
        let p = Panel::parse(&data, "0x9", 10).ok_or("No panel")?;
        let mut call = ToolProposal {
            schema_version: 1,
            tool_name: ACTIVATE.into(),
            arguments: [("label".into(), json!("Previous"))].into(),
        };
        assert!(p.bind(&mut call).is_none());
        let (context, tool) = p.numbered();
        assert!(!context.contains("Previous"));
        assert_eq!(
            tool.parameters_schema["properties"]["option"]["enum"],
            json!(["1", "2"])
        );
        for bad in ["0", "3", "-1", "01", "Previous"] {
            call.arguments = [("option".into(), json!(bad))].into();
            assert!(p.bind_number(&mut call).is_none());
        }
        call.arguments = [("option".into(), json!("2"))].into();
        assert!(p.bind_number(&mut call).is_some());
        assert_eq!(call.arguments["label"], "Commit");
        assert_eq!(call.arguments["handle"], "2".repeat(64));
        assert!(!call.arguments.contains_key("option"));
        Ok(())
    }
    #[test]
    fn only_relevant_unselected_options_survive_a_dialog_scan() -> Result<(), String> {
        let payload = json!({"window":"0x9","pid":44,"labels":[],"controls":[
            {"role":"table cell","label":"Amber","checked":true,"handle":"1".repeat(64)},
            {"role":"table cell","label":"Sage","handle":"2".repeat(64)},
            {"role":"table cell","label":"Cobalt","handle":"3".repeat(64)},
            {"role":"push button","label":"Proceed","handle":"4".repeat(64)}
        ]})
        .to_string();
        let dialog = |goal: &str| -> Result<_, String> {
            let mut result = Panel::parse(&payload, "0x9", 44)
                .and_then(|p| p.remaining(&[], goal, true))
                .ok_or("no panel")?;
            result.choose_setting(goal);
            Ok(result.definition().parameters_schema["properties"]["label"]["enum"].clone())
        };
        assert_eq!(dialog("Make a sage heading")?, json!(["Sage"]));
        assert_eq!(dialog("Make an amber heading")?, json!(["Proceed"]));
        assert_eq!(dialog("Create a document")?, json!(["Proceed"]));
        Ok(())
    }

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
