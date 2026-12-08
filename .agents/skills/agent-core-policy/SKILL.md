---
name: agent-core-policy
description: Implements RUSTED AI task plans, lifecycle state machine, typed tool contracts, deterministic permission policy, approvals, audit events, and bounded recovery.
---

# Agent core and deterministic policy

Use for M2. Canonical references: `docs/architecture/AGENT_LIFECYCLE.md`, `docs/architecture/SYSTEM_ARCHITECTURE.md`, `docs/REQUIREMENTS.md`, `docs/security/THREAT_MODEL.md`, and ADRs.

## Invariants

- One Gemma model proposes plans/actions; Rust owns all state transitions and authorization.
- Model output is untrusted and must parse into versioned typed contracts.
- Only the policy engine can authorize tool dispatch.
- Tools have explicit capabilities, argument bounds, deadlines, cancellation, and structured results.
- Denied or malformed requests never reach adapters.
- Do not automatically retry non-idempotent/destructive actions. Initial maximum retry count is two per step only for transient, idempotent operations.
- A tool success is not a verified step; a verified step is not a completed task unless all acceptance conditions hold.

## Procedure

1. Implement shared task, plan, step, capability, approval, tool request/result, event, and terminal-status types.
2. Implement the lifecycle exactly as defined in `AGENT_LIFECYCLE.md`; reject unspecified transitions.
3. Derive risk and capabilities in Rust from tool identity and arguments, not from model self-reported labels.
4. Implement a deterministic policy function with explicit approval/denial outcomes.
5. Dispatch only validated and authorized typed requests through a registry.
6. Record state transitions, decisions, approvals, results, and verification evidence.
7. Test every allowed/disallowed transition, policy denial, malformed request, approval timeout, cancellation, uncertain outcome, and retry boundary.

Do not invent extra states or weaken lifecycle acceptance criteria without an approved ADR/document change.
