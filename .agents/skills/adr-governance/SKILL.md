---
name: adr-governance
description: Evaluates a proposed architectural change against RUSTED AI's accepted ADRs and prepares a superseding decision record with evidence when required.
---

# Architecture decision governance

Use whenever a change would alter a fixed model, runtime, language, framework, VM boundary, network policy, persistence choice, or crate responsibility.

1. Identify the existing ADR and exact decision being challenged.
2. State the concrete failure or requirement that makes change necessary; preference or novelty is insufficient.
3. Compare alternatives using reproducible evidence: compatibility, correctness, security, latency, memory, maintenance, licensing, and migration cost as applicable.
4. Describe consequences, migration plan, tests, and rollback path.
5. Prepare a new ADR with status `Proposed`, explicitly superseding the prior ADR.
6. Stop for project-owner approval. Do not implement the architectural change before approval.

If no fixed decision is affected, do not create an ADR merely to document routine implementation details.
