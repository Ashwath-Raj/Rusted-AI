# ADR-0008 — Opt-in reasoning channels for engineering projects

- **Status** Accepted by the project owner on 2026-12-28
- **Date** 2026-12-28
- **Supersedes** ADR-0002's single-model restriction, including that restriction in the 2026-12-08 addendum. The selected Gemma E2B files stay the baseline.
- **Affected requirements** M1 FR-003, M2 FR-004–005, M4 FR-015–016, M6 NFR-002/004/007/010–012

## Context

V2 requires continuity across engineering iterations, including optional reasoning through a user-authenticated website. Its candidate list also includes a local planner, math specialist and speech components. The existing architecture permits one model. The [ADR-0002 addendum](ADR-0002-SINGLE-GEMMA4-MODEL.md) already replaced the original 12B weights with E2B. The repository instructions still name the original files and should be aligned with the controlling decision.

## Decision

Keep embedded Gemma 4 E2B as the default, allow an explicitly approved ChatGPT session through the visible guest browser, and admit additional local models one at a time only after measured compatibility, quality, licensing and resource checks, with Rust retaining exclusive authorization authority.

## Alternatives and evidence

- Keep E2B alone. Existing [CPU](../CPU_RELEASE_ACCEPTANCE_2026-12-21.md) and [GUI](../GUI_SPREADSHEET_ACCEPTANCE_2026-12-21.md) trials support bounded tasks. This avoids external disclosure and additional dependencies but leaves assisted engineering and speech out of scope.
- Add the website alone. This retains the existing inference footprint. It needs per-send review, visible state checks, manual authentication and durable deduplication. It adds site availability and UI stability risks.
- Add specialists concurrently. The [existing runtime evidence](../PROJECT_STATUS.md) covers a 6 GiB GPU. There is no measured headroom or quality comparison for concurrent candidates. Sequential evaluation keeps the working baseline available.

## Migration, tests and rollback

Existing tasks stay local. No automatic upload or account access occurs on upgrade. Connected work must disclose the exact destination and outbound material, request scoped egress and revoke it after each operation. Only visible interface interactions are eligible. Account protections always require human intervention. Record uncertain submissions before dispatch and reconcile before any retry.

Keep ADR-0003 in force. Compare the proposed Qwen planner against Gemma with the same tasks, schema, hardware and policy. Record artifact revision, hashes, template, license, memory, latency, accuracy, failure and refusal results. Evaluate specialist and speech components separately and require another decision for a different inference runtime. Each candidate stays disabled until its tests pass. See MOD-001–016 and WEB-001–014 in the V2 proposal. No candidate benchmark or authenticated browser test is asserted here.

Disable additional channels to roll back. Preserve local projects, history and checkpoints. Leave any outstanding external operation blocked for review and continue local-only work with the baseline. No changes to ADRs 0001 or 0003–0007.
