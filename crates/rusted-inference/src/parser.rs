//! Strict parser for untrusted model-proposed tool calls.

use crate::error::InferenceError;
use rusted_types::{CONTRACT_SCHEMA_VERSION, RawToolCallProposal, ToolProposal};
use std::collections::BTreeMap;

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

        // Empty output
        assert!(matches!(
            parse_tool_proposal("   ", &allowed),
            Err(InferenceError::MalformedModelOutput { .. })
        ));

        // Malformed JSON
        assert!(matches!(
            parse_tool_proposal("{not json", &allowed),
            Err(InferenceError::MalformedModelOutput { .. })
        ));

        // Unsupported schema version
        assert!(matches!(
            parse_tool_proposal(
                r#"{"schema_version":99,"tool_name":"guest_shell","arguments":{}}"#,
                &allowed
            ),
            Err(InferenceError::MalformedModelOutput { .. })
        ));

        // Whitespace-only tool name
        assert!(matches!(
            parse_tool_proposal(
                r#"{"schema_version":1,"tool_name":"   ","arguments":{}}"#,
                &allowed
            ),
            Err(InferenceError::MalformedModelOutput { .. })
        ));

        // Unknown tool
        assert!(matches!(
            parse_tool_proposal(
                r#"{"schema_version":1,"tool_name":"host_rm_rf","arguments":{}}"#,
                &allowed
            ),
            Err(InferenceError::MalformedModelOutput { .. })
        ));

        // Extra field (deny_unknown_fields)
        assert!(matches!(
            parse_tool_proposal(
                r#"{"schema_version":1,"tool_name":"guest_shell","arguments":{},"bypass_policy":true}"#,
                &allowed
            ),
            Err(InferenceError::MalformedModelOutput { .. })
        ));

        // Missing required field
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

        // 1. Valid native tool-call parsing (with whitespace normalization)
        let valid = RawToolCallProposal {
            tool_name: " guest_screenshot ".to_string(),
            arguments_json: r#"{"display":0}"#.to_string(),
        };
        let parsed = parse_native_tool_call(&valid, &allowed)?;
        assert_eq!(parsed.tool_name, "guest_screenshot");
        assert_eq!(parsed.arguments.get("display"), Some(&serde_json::json!(0)));

        // 2. Invalid JSON arguments
        let bad_json = RawToolCallProposal {
            tool_name: "guest_shell".to_string(),
            arguments_json: "{not valid json".to_string(),
        };
        assert!(matches!(
            parse_native_tool_call(&bad_json, &allowed),
            Err(InferenceError::MalformedModelOutput { .. })
        ));

        // 3. Unknown tool name
        let unknown_tool = RawToolCallProposal {
            tool_name: "host_exec".to_string(),
            arguments_json: "{}".to_string(),
        };
        assert!(matches!(
            parse_native_tool_call(&unknown_tool, &allowed),
            Err(InferenceError::MalformedModelOutput { .. })
        ));

        // 4. Missing / empty tool name
        let empty_tool = RawToolCallProposal {
            tool_name: "   ".to_string(),
            arguments_json: "{}".to_string(),
        };
        assert!(matches!(
            parse_native_tool_call(&empty_tool, &allowed),
            Err(InferenceError::MalformedModelOutput { .. })
        ));

        // 5. Invalid argument object structure (array or scalar instead of JSON object)
        for non_object in ["[]", "\"hello\"", "123", "null"] {
            let bad_structure = RawToolCallProposal {
                tool_name: "guest_shell".to_string(),
                arguments_json: non_object.to_string(),
            };
            assert!(matches!(
                parse_native_tool_call(&bad_structure, &allowed),
                Err(InferenceError::MalformedModelOutput { .. })
            ));
        }

        Ok(())
    }
}
