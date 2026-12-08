---
name: change-verification
description: Verifies a RUSTED AI code change against requirement IDs, milestone acceptance criteria, Rust quality gates, tests, and evidence-based project status.
---

# Change verification

Use before reporting a milestone or feature complete. Read root `AGENTS.md`, the exact requirement IDs, the current milestone in `docs/ROADMAP.md`, the owning architecture document, and applicable ADRs.

## Procedure

1. Inspect the full diff and `git status`; identify unrelated user changes.
2. Run `git diff --check` and the relevant Rust format/lint/test gates.
3. Run targeted unit/component/integration/model/VM/UI tests required by the changed behavior. Do not claim unrun tests passed.
4. Verify runtime behavior when the requirement demands it; compilation is not runtime evidence.
5. Check security boundaries and failure paths, not only happy paths.
6. Update `docs/PROJECT_STATUS.md` only if evidence changed. For `Verified`, record commit SHA, command, result, OS/hardware/runtime details, and limitations.
7. Report PASS/FAIL/NOT RUN and exact blockers. Do not commit, push, or release unless authorized.

## Status semantics

- Not Started: no implementation evidence.
- In Progress: active work exists.
- Implemented: code exists, verification incomplete.
- Verified: required tests and runtime evidence pass.
- Blocked: explicit dependency or acceptance failure.
- Deprecated: intentionally retired with rationale.
