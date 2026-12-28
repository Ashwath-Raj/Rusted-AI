//! Engineering permissions are derived from exact task, tree and typed operation.
//! These are controller-only operations and are never advertised as model tools.

use super::*;
use rusted_types::{
    privacy::sensitive,
    project::{Budgets, Conversation, Operation, Recipe},
};
use serde_json::Value;
use std::collections::BTreeMap;

fn invalid() -> PolicyError {
    PolicyError::InvalidArguments {
        tool_name: "project".into(),
        reason: "Invalid project scope, destination, digest or budget.".into(),
    }
}

/// An operator-only capability for a single interactive guest session. It is
/// neither serializable nor a model tool and never modifies a task's policy.
#[derive(Debug)]
pub struct ManualInternetGrant(TaskId);

impl ManualInternetGrant {
    /// Identity of the manual session whose lease may be maintained.
    pub fn task(&self) -> &TaskId {
        &self.0
    }
}

/// The only caller is the origin/session/CSRF-checked operator form. Keep
/// this separate from model approval replay and persistent network profiles.
pub fn approve_manual_internet(
    task: TaskId,
    context: &PolicyContext,
    action: rusted_types::project::VmInternetAction,
    enforced: bool,
) -> Result<ManualInternetGrant, PolicyError> {
    if !matches!(action, rusted_types::project::VmInternetAction::Connect)
        || !task.as_str().starts_with("vm-internet-")
        || !enforced
        || !context.allow_network_egress_via_approval
        || context.network_egress_enabled
        || context.persistent_network_egress
        || context
            .granted_capabilities
            .contains(&Capability::GuestNetworkEgress)
    {
        return Err(PolicyError::CapabilityDenied {
            reason: "Manual internet requires operator approval and a default-denied guest.".into(),
        });
    }
    Ok(ManualInternetGrant(task))
}

/// Validate a digest without using any caller-supplied path.
#[must_use]
pub fn is_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

/// Only normal ChatGPT conversation URLs are destinations. Disallow arbitrary
/// origins, query parameters, fragments, credentials and encoded path components.
#[must_use]
pub fn valid_conversation(c: &Conversation) -> bool {
    (c.url.is_empty() || rusted_types::web::conversation_url(&c.url))
        && (c.signed_out.is_none() || c.valid_access())
        && c.account.len() <= 96
        && !sensitive(&c.account)
        && !c.account.chars().any(char::is_control)
        && c.profile.len() <= 48
        && c.profile
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

/// Hardware-independent upper bounds, applied again on the guest.
#[must_use]
pub fn valid_budgets(b: &Budgets) -> bool {
    (1..=12).contains(&b.turns)
        && (1..=24).contains(&b.patches)
        && (1..=64).contains(&b.commands)
        && (1..=32 * 1024 * 1024).contains(&b.download_bytes)
        && (1..=7200).contains(&b.runtime_secs)
        && (1..=300).contains(&b.command_secs)
        && (1..=600).contains(&b.browser_secs)
        && (256..=65536).contains(&b.output_bytes)
}

/// Fixed operation name derived independently of the caller.
#[must_use]
pub fn tool_name(op: &Operation) -> &'static str {
    match op {
        Operation::Private { .. } => "project_private",
        Operation::Consult { .. } => "project_consult",
        Operation::Apply { .. } => "project_apply",
        Operation::Browser { .. } => "project_browser",
        Operation::Check { .. } => "project_check",
        Operation::CopyBack { .. } => "workspace_copy_back",
        Operation::Delete => "project_delete",
    }
}

/// Build the immutable input to both original evaluation and decision replay.
pub fn proposal(id: &str, tree: &str, op: &Operation) -> Result<ToolProposal, PolicyError> {
    Ok(ToolProposal {
        schema_version: CONTRACT_SCHEMA_VERSION,
        tool_name: tool_name(op).into(),
        arguments: BTreeMap::from([
            ("project".into(), Value::String(id.into())),
            ("tree".into(), Value::String(tree.into())),
            (
                "operation".into(),
                serde_json::to_value(op).map_err(|_| invalid())?,
            ),
        ]),
    })
}

pub(super) fn classify(proposal: &ToolProposal) -> Result<ClassifiedAction, PolicyError> {
    let args = &proposal.arguments;
    if args.len() != 3
        || !args
            .get("project")
            .and_then(Value::as_str)
            .and_then(|s| s.strip_prefix("p-"))
            .is_some_and(|id| {
                id.len() == 32
                    && id
                        .bytes()
                        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            })
        || !args
            .get("tree")
            .and_then(Value::as_str)
            .is_some_and(is_digest)
    {
        return Err(invalid());
    }
    let op: Operation = serde_json::from_value(args.get("operation").ok_or_else(invalid)?.clone())
        .map_err(|_| invalid())?;
    if tool_name(&op) != proposal.tool_name {
        return Err(invalid());
    }
    let mut capabilities = BTreeSet::new();
    let mut risk_tier = RiskTier::High;
    match op {
        Operation::Private {
            purpose,
            fingerprint,
            seconds,
        } if is_digest(&fingerprint) && (1..=600).contains(&seconds) => {
            use rusted_types::personal::Purpose;
            capabilities.extend([Capability::GuestNetworkEgress, Capability::GuestGuiObserve]);
            if purpose != Purpose::Inspect {
                capabilities.insert(Capability::GuestGuiInput);
            }
            if purpose == Purpose::Prepare {
                capabilities.extend([Capability::GuestRead, Capability::GuestFilesystemWrite]);
            }
            if purpose == Purpose::Submit {
                risk_tier = RiskTier::Critical;
            }
        }
        Operation::Consult {
            request,
            screenshot,
            seconds,
        } if (1..=240).contains(&seconds)
            && request.question.len() <= 2048
            && !request.question.contains('\0')
            && !sensitive(&request.question)
            && request.path.as_deref().is_none_or(|path| {
                !path.is_empty()
                    && path.len() <= 320
                    && !sensitive(path)
                    && !path.chars().any(char::is_control)
                    && !path.contains(['\\', ':'])
                    && path
                        .split('/')
                        .all(|s| !matches!(s, "" | "." | ".." | ".git"))
            })
            && (request.purpose != rusted_types::project::AdviceKind::Draft
                || request.path.is_some())
            && (request.purpose == rusted_types::project::AdviceKind::Vision)
                == screenshot.is_some()
            && screenshot.as_deref().is_none_or(is_digest) =>
        {
            risk_tier = RiskTier::Low;
            capabilities.insert(Capability::WorkspaceStage);
        }
        Operation::Apply {
            artifact,
            result,
            git_check,
        } if is_digest(&artifact)
            && is_digest(&result)
            && git_check.as_ref().is_none_or(valid_budgets) =>
        {
            capabilities.insert(Capability::WorkspaceStage);
            if git_check.is_some() {
                capabilities.extend([
                    Capability::GuestRead,
                    Capability::GuestFilesystemWrite,
                    Capability::GuestShell,
                ]);
            }
        }
        Operation::Check {
            recipes,
            limits,
            cache,
        } if valid_budgets(&limits)
            && recipes.len() <= 8
            && recipes.len() <= usize::from(limits.commands)
            && !recipes.contains(&Recipe::GitApplyCheck)
            && !recipes.iter().skip(1).any(|r| r.install())
            && recipes.first().is_some_and(|r| r.cached()) == cache.is_some()
            && cache.as_ref().is_none_or(|c| c.valid()) =>
        {
            capabilities.insert(Capability::WorkspaceStage);
            if recipes.is_empty() {
                // File-only evidence is read from the private checkpoint.
                // It still needs the same one-use human review.
                risk_tier = RiskTier::Low;
            } else {
                capabilities.extend([Capability::GuestRead, Capability::GuestFilesystemWrite]);
            }
            if recipes.iter().any(|r| *r != Recipe::Preview) {
                capabilities.insert(Capability::GuestShell);
            }
            if recipes.contains(&Recipe::Preview) {
                capabilities.extend([Capability::GuestGuiObserve, Capability::GuestGuiInput]);
            }
            if recipes.iter().copied().any(Recipe::network) {
                capabilities.insert(Capability::GuestNetworkEgress);
            }
        }
        Operation::Browser {
            destination,
            prompt,
            references,
            wait_secs,
            max_bytes,
            manual,
            retrieve,
            prior,
        } if valid_conversation(&destination)
            && (1..=600).contains(&wait_secs)
            && destination.valid_access()
            && (!manual || destination.signed_out.is_none())
            && retrieve
                .as_ref()
                .is_none_or(|(response, _)| destination.can_retrieve(response))
            && prior.as_ref().is_none_or(|(run, hash)| {
                !manual
                    && prompt.is_none()
                    && is_digest(run)
                    && is_digest(hash)
                    && retrieve
                        .as_ref()
                        .is_none_or(|(response, _)| response == hash)
            })
            && (!manual || prompt.is_none() && retrieve.is_none())
            && retrieve.as_ref().is_none_or(|(response, name)| {
                prompt.is_none() && is_digest(response) && rusted_types::web::plain_name(name)
            })
            && max_bytes <= 2 * 1024 * 1024
            && (max_bytes > 0 || prompt.is_none() && retrieve.is_none())
            && prompt.as_deref().is_none_or(is_digest)
            && (references.is_empty() || prompt.is_some())
            && references.len() <= 8
            && references.iter().all(|r| {
                is_digest(&r.sha256)
                    && r.size <= 2 * 1024 * 1024
                    && rusted_types::web::plain_name(&r.name)
            }) =>
        {
            capabilities.extend([
                Capability::GuestNetworkEgress,
                Capability::GuestGuiObserve,
                Capability::GuestGuiInput,
                Capability::GuestRead,
                Capability::GuestFilesystemWrite,
            ]);
        }
        Operation::CopyBack {
            grant,
            manifest,
            paths,
        } if !grant.is_empty()
            && grant.len() <= 128
            && is_digest(&manifest)
            && !paths.is_empty()
            && paths.len() <= 256
            && paths.iter().all(|p| {
                p.len() <= 320
                    && !p.contains(['\\', ':'])
                    && !p.chars().any(char::is_control)
                    && p.split('/').all(|s| !matches!(s, "" | "." | ".." | ".git"))
            }) =>
        {
            capabilities.insert(Capability::WorkspaceCopyBack);
        }
        Operation::Delete => {
            risk_tier = RiskTier::Critical;
            capabilities.insert(Capability::DestructiveAction);
        }
        _ => return Err(invalid()),
    }
    Ok(ClassifiedAction {
        tool_name: proposal.tool_name.clone(),
        capabilities,
        risk_tier,
        idempotent: false,
        requires_approval: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fr_005_009_file_checks_require_review_but_no_guest_rights()
    -> Result<(), Box<dyn std::error::Error>> {
        let op = Operation::Check {
            recipes: vec![],
            cache: None,
            limits: Budgets::default(),
        };
        let auth = classify(&proposal(
            &format!("p-{}", "a".repeat(32)),
            &"b".repeat(64),
            &op,
        )?)?;
        assert_eq!(
            auth.capabilities,
            BTreeSet::from([Capability::WorkspaceStage])
        );
        assert_eq!(auth.risk_tier, RiskTier::Low);
        assert!(auth.requires_approval);
        Ok(())
    }

    #[test]
    fn loc_001_dev_018_cached_install_requires_review_without_egress()
    -> Result<(), Box<dyn std::error::Error>> {
        use rusted_types::project::PackageCache;
        let cache = Box::new(PackageCache {
            run: "a".repeat(64),
            sha256: "b".repeat(64),
            files: 1,
            bytes: 4,
        });
        let evaluate = |recipes, cache| {
            let op = Operation::Check {
                recipes,
                cache,
                limits: Budgets::default(),
            };
            classify(&proposal(
                &format!("p-{}", "a".repeat(32)),
                &"b".repeat(64),
                &op,
            )?)
        };
        for (online, offline) in [
            (Recipe::CargoFetch, Recipe::CargoCached),
            (Recipe::NpmCi, Recipe::NpmCached),
        ] {
            let auth = evaluate(vec![offline], Some(cache.clone()))?;
            assert!(auth.requires_approval);
            assert!(!auth.capabilities.contains(&Capability::GuestNetworkEgress));
            assert!(
                evaluate(vec![online], None)?
                    .capabilities
                    .contains(&Capability::GuestNetworkEgress)
            );
            assert!(evaluate(vec![offline], None).is_err());
            assert!(evaluate(vec![online], Some(cache.clone())).is_err());
            assert!(evaluate(vec![online, offline], Some(cache.clone())).is_err());
            assert!(evaluate(vec![Recipe::MakeTest, offline], Some(cache.clone())).is_err());
            let mut changed = cache.clone();
            changed.run = "../other".into();
            assert!(evaluate(vec![offline], Some(changed)).is_err());
        }
        Ok(())
    }

    #[test]
    fn web_001_003_signed_out_access_requires_an_explicit_project_session()
    -> Result<(), Box<dyn std::error::Error>> {
        let request = |destination: Conversation, manual: bool| {
            let op = Operation::Browser {
                destination,
                manual,
                prior: None,
                retrieve: None,
                prompt: None,
                references: vec![],
                wait_secs: 10,
                max_bytes: 100,
            };
            classify(&proposal(
                &format!("p-{}", "a".repeat(32)),
                &"b".repeat(64),
                &op,
            )?)
        };
        let mut guest = Conversation {
            profile: format!("guest-{}", "a".repeat(32)),
            ..Default::default()
        };
        assert!(request(guest.clone(), false).is_err());
        guest.signed_out = Some(Default::default());
        let review = request(guest.clone(), false)?;
        assert!(
            review.requires_approval
                && review
                    .capabilities
                    .contains(&Capability::GuestNetworkEgress)
        );
        assert!(request(guest.clone(), true).is_err());
        guest.account = "Atlas".into();
        assert!(request(guest.clone(), false).is_err());
        guest.account.clear();
        guest.profile = "other".into();
        assert!(request(guest, false).is_err());
        let old = r#"{"account":"Atlas","profile":"work","url":""}"#;
        let legacy: Conversation = serde_json::from_str(old)?;
        assert_eq!(serde_json::to_string(&legacy)?, old);
        assert!(request(legacy, true).is_ok());
        Ok(())
    }

    #[test]
    fn web_014_mod_016_exact_scope_and_egress_are_mandatory()
    -> Result<(), Box<dyn std::error::Error>> {
        let op = Operation::Browser {
            destination: Conversation {
                signed_out: None,
                profile: "test".into(),
                account: "Test".into(),
                url: String::new(),
            },
            manual: false,
            prior: None,
            retrieve: None,
            prompt: Some("a".repeat(64)),
            references: vec![],
            wait_secs: 10,
            max_bytes: 100,
        };
        let task = TaskId::new("engineering")?;
        let step = PlanStepId::new("turn")?;
        let p = proposal(&format!("p-{}", "a".repeat(32)), &"b".repeat(64), &op)?;
        let mut context = PolicyContext::with_standard_guest_capabilities();
        assert!(matches!(
            PolicyEngine::evaluate(&context, &task, &step, &p),
            PolicyDecision::Denied { .. }
        ));
        context.network_egress_enabled = true;
        context.persistent_network_egress = true;
        context
            .granted_capabilities
            .insert(Capability::GuestNetworkEgress);
        assert!(matches!(
            PolicyEngine::evaluate(&context, &task, &step, &p),
            PolicyDecision::RequiresApproval { .. }
        ));
        let mut tampered = p.clone();
        tampered.arguments.insert("extra".into(), Value::Bool(true));
        assert!(classify(&tampered).is_err());
        for url in [
            "https://chatgpt.com@other.example/c/abc",
            "https://chatgpt.com/c/../api",
            "https://chatgpt.com/c/a?q=1",
            "http://chatgpt.com/c/a",
        ] {
            assert!(!valid_conversation(&Conversation {
                url: url.to_owned(),
                ..Default::default()
            }));
        }
        Ok(())
    }
}
