//! Strict parser for untrusted model-proposed tool calls.

use crate::error::InferenceError;
use rusted_types::{CONTRACT_SCHEMA_VERSION, ToolProposal};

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

    let tool_name = proposal.tool_name.trim();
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

    let trimmed_name = tool_name.to_string();
    let mut proposal = proposal;
    proposal.tool_name = trimmed_name;
    Ok(proposal)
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
}
