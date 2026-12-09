//! Strict parser and streaming accumulator for untrusted model-proposed tool calls.

use crate::error::InferenceError;
use rusted_types::{CONTRACT_SCHEMA_VERSION, RawToolCallProposal, ToolCallDelta, ToolProposal};
use std::collections::BTreeMap;

/// Maximum number of distinct tool-call slots permitted in a single model response.
pub const MAX_TOOL_CALLS_PER_RESPONSE: usize = 32;

/// Maximum accumulated JSON argument byte length per tool call (256 KiB).
pub const MAX_TOOL_CALL_ARGUMENTS_BYTES: usize = 256 * 1024;

/// Extracts and validates a [`ToolProposal`] from raw model output.
///
/// Rejects malformed JSON, unknown fields, unsupported schema versions,
/// empty tool names, and tools not present in `allowed_tools`.
pub fn parse_tool_proposal(
    raw: &str,
    allowed_tools: &[&str],
) -> Result<ToolProposal, InferenceError> {
    let trimmed = strip_json_fence(raw.trim());
    if trimmed.is_empty() {
        return Err(InferenceError::MalformedModelOutput {
            message: "empty model output where JSON tool proposal was expected".to_string(),
        });
    }

    let proposal: ToolProposal =
        serde_json::from_str(trimmed).map_err(|err| InferenceError::MalformedModelOutput {
            message: format!("invalid tool proposal JSON: {err}"),
        })?;

    if proposal.schema_version != CONTRACT_SCHEMA_VERSION {
        return Err(InferenceError::MalformedModelOutput {
            message: format!(
                "unsupported tool proposal schema_version {} (expected {CONTRACT_SCHEMA_VERSION})",
                proposal.schema_version
            ),
        });
    }

    let tool_name = validate_allowed_tool_name(&proposal.tool_name, allowed_tools)?;
    let mut proposal = proposal;
    proposal.tool_name = tool_name;
    Ok(proposal)
}

/// Parses and validates a native [`RawToolCallProposal`] into a typed [`ToolProposal`].
///
/// Ensures runtime-reported `tool_calls` undergo the same allowlist and JSON object
/// validation as text-emitted tool proposals before reaching `rusted-policy`.
pub fn parse_native_tool_call(
    raw: &RawToolCallProposal,
    allowed_tools: &[&str],
) -> Result<ToolProposal, InferenceError> {
    if raw.arguments_json.len() > MAX_TOOL_CALL_ARGUMENTS_BYTES {
        return Err(InferenceError::MalformedModelOutput {
            message: format!(
                "native tool-call arguments size {} exceeds limit of {MAX_TOOL_CALL_ARGUMENTS_BYTES} bytes",
                raw.arguments_json.len()
            ),
        });
    }
    let tool_name = validate_allowed_tool_name(&raw.tool_name, allowed_tools)?;
    let arguments: BTreeMap<String, serde_json::Value> = serde_json::from_str(&raw.arguments_json)
        .map_err(|err| InferenceError::MalformedModelOutput {
            message: format!("invalid native tool-call arguments JSON: {err}"),
        })?;

    Ok(ToolProposal {
        schema_version: CONTRACT_SCHEMA_VERSION,
        tool_name,
        arguments,
    })
}

/// Parses and validates all native [`RawToolCallProposal`] entries in a response in order.
pub fn parse_native_tool_calls(
    raw_calls: &[RawToolCallProposal],
    allowed_tools: &[&str],
) -> Result<Vec<ToolProposal>, InferenceError> {
    if raw_calls.len() > MAX_TOOL_CALLS_PER_RESPONSE {
        return Err(InferenceError::MalformedModelOutput {
            message: format!(
                "response contains {} tool calls, exceeding limit of {MAX_TOOL_CALLS_PER_RESPONSE}",
                raw_calls.len()
            ),
        });
    }
    let mut proposals = Vec::with_capacity(raw_calls.len());
    for raw in raw_calls {
        proposals.push(parse_native_tool_call(raw, allowed_tools)?);
    }
    Ok(proposals)
}

#[derive(Debug, Default)]
struct PartialToolCall {
    id: Option<String>,
    tool_name: Option<String>,
    arguments_json: String,
}

/// Deterministic reassembler for fragmented streaming [`ToolCallDelta`] events.
///
/// Accumulates partial JSON argument strings per `index` and validates completeness,
/// JSON-object syntax, and tool-name allowlists upon stream finalization.
#[derive(Debug, Default)]
pub struct ToolCallStreamAccumulator {
    slots: BTreeMap<usize, PartialToolCall>,
}

impl ToolCallStreamAccumulator {
    /// Creates an empty [`ToolCallStreamAccumulator`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` if at least one tool-call delta has been observed.
    #[must_use]
    pub fn has_calls(&self) -> bool {
        !self.slots.is_empty()
    }

    /// Incorporates a single [`ToolCallDelta`] fragment into its indexed slot.
    pub fn push_delta(&mut self, delta: &ToolCallDelta) -> Result<(), InferenceError> {
        if !self.slots.contains_key(&delta.index) && self.slots.len() >= MAX_TOOL_CALLS_PER_RESPONSE
        {
            return Err(InferenceError::MalformedModelOutput {
                message: format!(
                    "streaming response exceeded maximum of {MAX_TOOL_CALLS_PER_RESPONSE} tool calls"
                ),
            });
        }

        let entry = self.slots.entry(delta.index).or_default();

        if let Some(id) = &delta.id {
            let trimmed_id = id.trim();
            if !trimmed_id.is_empty() {
                match &entry.id {
                    None => entry.id = Some(trimmed_id.to_string()),
                    Some(existing) if existing == trimmed_id => {}
                    Some(existing) => {
                        return Err(InferenceError::MalformedModelOutput {
                            message: format!(
                                "conflicting tool-call id at index {} ('{existing}' vs '{trimmed_id}')",
                                delta.index
                            ),
                        });
                    }
                }
            }
        }

        if let Some(name) = &delta.tool_name {
            let trimmed_name = name.trim();
            if !trimmed_name.is_empty() {
                match &entry.tool_name {
                    None => entry.tool_name = Some(trimmed_name.to_string()),
                    Some(existing) if existing == trimmed_name => {}
                    Some(existing) => {
                        return Err(InferenceError::MalformedModelOutput {
                            message: format!(
                                "conflicting tool_name at index {} ('{existing}' vs '{trimmed_name}')",
                                delta.index
                            ),
                        });
                    }
                }
            }
        }

        let new_len = entry
            .arguments_json
            .len()
            .saturating_add(delta.arguments_delta.len());
        if new_len > MAX_TOOL_CALL_ARGUMENTS_BYTES {
            return Err(InferenceError::MalformedModelOutput {
                message: format!(
                    "streaming tool-call arguments at index {} exceeded {MAX_TOOL_CALL_ARGUMENTS_BYTES} bytes",
                    delta.index
                ),
            });
        }
        entry.arguments_json.push_str(&delta.arguments_delta);
        Ok(())
    }

    /// Finalizes accumulated fragments into raw proposals and validated [`ToolProposal`]s.
    ///
    /// Rejects incomplete streams missing a tool name, truncated/malformed JSON arguments,
    /// non-object JSON arguments, and tools outside `allowed_tools`.
    pub fn finalize_and_validate(
        self,
        allowed_tools: &[&str],
    ) -> Result<(Vec<RawToolCallProposal>, Vec<ToolProposal>), InferenceError> {
        let mut raw_calls = Vec::with_capacity(self.slots.len());
        let mut validated = Vec::with_capacity(self.slots.len());

        for (index, partial) in self.slots {
            let tool_name =
                partial
                    .tool_name
                    .ok_or_else(|| InferenceError::MalformedModelOutput {
                        message: format!(
                            "incomplete streaming tool call at index {index}: missing tool_name"
                        ),
                    })?;

            if partial.arguments_json.trim().is_empty() {
                return Err(InferenceError::MalformedModelOutput {
                    message: format!(
                        "incomplete streaming tool call '{tool_name}' at index {index}: empty arguments JSON"
                    ),
                });
            }

            let raw = RawToolCallProposal {
                id: partial.id,
                index: Some(index),
                tool_name,
                arguments_json: partial.arguments_json,
            };
            let proposal = parse_native_tool_call(&raw, allowed_tools)?;
            raw_calls.push(raw);
            validated.push(proposal);
        }

        Ok((raw_calls, validated))
    }
}

fn validate_allowed_tool_name(
    raw_name: &str,
    allowed_tools: &[&str],
) -> Result<String, InferenceError> {
    let tool_name = raw_name.trim();
    if tool_name.is_empty() {
        return Err(InferenceError::MalformedModelOutput {
            message: "tool_name must not be empty".to_string(),
        });
    }

    if !allowed_tools.contains(&tool_name) {
        return Err(InferenceError::MalformedModelOutput {
            message: format!("unknown or disallowed tool_name '{tool_name}'"),
        });
    }

    Ok(tool_name.to_string())
}

fn strip_json_fence(input: &str) -> &str {
    let without_prefix = input
        .strip_prefix("```json")
        .or_else(|| input.strip_prefix("```"))
        .map(str::trim_start);

    match without_prefix {
        Some(rest) => rest.strip_suffix("```").map_or(rest, str::trim_end),
        None => input,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_valid_tool_proposal_with_or_without_fence() -> Result<(), InferenceError> {
        let allowed = ["guest_shell", "guest_screenshot"];
        let raw = r#"```json
{"schema_version":1,"tool_name":" guest_screenshot ","arguments":{"display":0}}
```"#;
        let parsed = parse_tool_proposal(raw, &allowed)?;
        assert_eq!(parsed.tool_name, "guest_screenshot");
        assert_eq!(parsed.arguments.get("display"), Some(&serde_json::json!(0)));
        Ok(())
    }

    #[test]
    fn rejects_malformed_json_unknown_tool_extra_and_missing_fields() {
        let allowed = ["guest_shell", "guest_screenshot"];

        assert!(matches!(
            parse_tool_proposal("   ", &allowed),
            Err(InferenceError::MalformedModelOutput { .. })
        ));

        assert!(matches!(
            parse_tool_proposal("{not json", &allowed),
            Err(InferenceError::MalformedModelOutput { .. })
        ));

        assert!(matches!(
            parse_tool_proposal(
                r#"{"schema_version":99,"tool_name":"guest_shell","arguments":{}}"#,
                &allowed
            ),
            Err(InferenceError::MalformedModelOutput { .. })
        ));

        assert!(matches!(
            parse_tool_proposal(
                r#"{"schema_version":1,"tool_name":"   ","arguments":{}}"#,
                &allowed
            ),
            Err(InferenceError::MalformedModelOutput { .. })
        ));

        assert!(matches!(
            parse_tool_proposal(
                r#"{"schema_version":1,"tool_name":"host_rm_rf","arguments":{}}"#,
                &allowed
            ),
            Err(InferenceError::MalformedModelOutput { .. })
        ));

        assert!(matches!(
            parse_tool_proposal(
                r#"{"schema_version":1,"tool_name":"guest_shell","arguments":{},"bypass_policy":true}"#,
                &allowed
            ),
            Err(InferenceError::MalformedModelOutput { .. })
        ));

        assert!(matches!(
            parse_tool_proposal(
                r#"{"schema_version":1,"tool_name":"guest_shell"}"#,
                &allowed
            ),
            Err(InferenceError::MalformedModelOutput { .. })
        ));
    }

    #[test]
    fn parse_native_tool_call_enforces_same_validation_boundary() -> Result<(), InferenceError> {
        let allowed = ["guest_shell", "guest_screenshot"];

        let valid = RawToolCallProposal::new(" guest_screenshot ", r#"{"display":0}"#);
        let parsed = parse_native_tool_call(&valid, &allowed)?;
        assert_eq!(parsed.tool_name, "guest_screenshot");
        assert_eq!(parsed.arguments.get("display"), Some(&serde_json::json!(0)));

        let bad_json = RawToolCallProposal::new("guest_shell", "{not valid json");
        assert!(matches!(
            parse_native_tool_call(&bad_json, &allowed),
            Err(InferenceError::MalformedModelOutput { .. })
        ));

        let unknown_tool = RawToolCallProposal::new("host_exec", "{}");
        assert!(matches!(
            parse_native_tool_call(&unknown_tool, &allowed),
            Err(InferenceError::MalformedModelOutput { .. })
        ));

        let empty_tool = RawToolCallProposal::new("   ", "{}");
        assert!(matches!(
            parse_native_tool_call(&empty_tool, &allowed),
            Err(InferenceError::MalformedModelOutput { .. })
        ));

        for non_object in ["[]", "\"hello\"", "123", "null"] {
            let bad_structure = RawToolCallProposal::new("guest_shell", non_object);
            assert!(matches!(
                parse_native_tool_call(&bad_structure, &allowed),
                Err(InferenceError::MalformedModelOutput { .. })
            ));
        }

        Ok(())
    }

    #[test]
    fn stream_accumulator_reassembles_fragmented_multiple_tool_calls() -> Result<(), InferenceError>
    {
        let allowed = ["guest_screenshot", "guest_shell"];
        let mut acc = ToolCallStreamAccumulator::new();

        acc.push_delta(&ToolCallDelta {
            index: 0,
            id: Some("call_0".to_string()),
            tool_name: Some("guest_screenshot".to_string()),
            arguments_delta: r#"{"disp"#.to_string(),
        })?;
        acc.push_delta(&ToolCallDelta {
            index: 1,
            id: Some("call_1".to_string()),
            tool_name: Some("guest_shell".to_string()),
            arguments_delta: r#"{"argv":["ls","#.to_string(),
        })?;
        acc.push_delta(&ToolCallDelta {
            index: 0,
            id: None,
            tool_name: None,
            arguments_delta: r#"lay":0}"#.to_string(),
        })?;
        acc.push_delta(&ToolCallDelta {
            index: 1,
            id: Some("call_1".to_string()),
            tool_name: Some("guest_shell".to_string()),
            arguments_delta: r#""-la"]}"#.to_string(),
        })?;

        let (raw, proposals) = acc.finalize_and_validate(&allowed)?;
        assert_eq!(raw.len(), 2);
        assert_eq!(proposals.len(), 2);
        assert_eq!(proposals[0].tool_name, "guest_screenshot");
        assert_eq!(
            proposals[0].arguments.get("display"),
            Some(&serde_json::json!(0))
        );
        assert_eq!(proposals[1].tool_name, "guest_shell");
        assert_eq!(
            proposals[1].arguments.get("argv"),
            Some(&serde_json::json!(["ls", "-la"]))
        );
        Ok(())
    }

    #[test]
    fn stream_accumulator_rejects_incomplete_or_malformed_streams() -> Result<(), InferenceError> {
        let allowed = ["guest_screenshot", "guest_shell"];

        // Missing tool_name
        let mut missing_name = ToolCallStreamAccumulator::new();
        missing_name.push_delta(&ToolCallDelta {
            index: 0,
            id: Some("call_0".to_string()),
            tool_name: None,
            arguments_delta: r#"{"display":0}"#.to_string(),
        })?;
        assert!(matches!(
            missing_name.finalize_and_validate(&allowed),
            Err(InferenceError::MalformedModelOutput { .. })
        ));

        // Truncated JSON arguments
        let mut truncated = ToolCallStreamAccumulator::new();
        truncated.push_delta(&ToolCallDelta {
            index: 0,
            id: Some("call_0".to_string()),
            tool_name: Some("guest_screenshot".to_string()),
            arguments_delta: r#"{"display":"#.to_string(),
        })?;
        assert!(matches!(
            truncated.finalize_and_validate(&allowed),
            Err(InferenceError::MalformedModelOutput { .. })
        ));

        // Conflicting tool_name on same index
        let mut conflicting = ToolCallStreamAccumulator::new();
        conflicting.push_delta(&ToolCallDelta {
            index: 0,
            id: None,
            tool_name: Some("guest_screenshot".to_string()),
            arguments_delta: "{".to_string(),
        })?;
        let conflict_err = conflicting.push_delta(&ToolCallDelta {
            index: 0,
            id: None,
            tool_name: Some("guest_shell".to_string()),
            arguments_delta: "}".to_string(),
        });
        assert!(matches!(
            conflict_err,
            Err(InferenceError::MalformedModelOutput { .. })
        ));

        Ok(())
    }
}
