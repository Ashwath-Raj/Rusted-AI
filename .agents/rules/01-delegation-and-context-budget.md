---
trigger: model_decision
description: Use when deciding whether to delegate work, invoke subagents, or expand project context. Keeps RUSTED AI work token-efficient and avoids conflicting agents.
---

# Delegation and context budget

- Keep one primary agent responsible for implementation, integration, and final verification.
- Delegate only independent work with a bounded deliverable; prefer read-only reconnaissance, compatibility research, and verification.
- Use no more than two subagents concurrently for ordinary work. Do not use Swarm/Teamwork for routine milestone tasks.
- Never run parallel agents that edit the same files or shared workspace. Use isolated worktrees for any explicitly approved parallel implementation.
- Prefer `flash` subagents for bounded read-only exploration and routine test review; reserve `pro` for security/architecture questions that materially require deeper reasoning.
- Subagents have isolated context. Give them the task, relevant requirement IDs, and exact document paths; do not paste the entire project specification.
- Ask for concise findings: conclusion, relevant paths/line ranges, requirement IDs, evidence, risks, and next action. No generic project summaries.
- Use the relevant skill instead of repeating long procedures in prompts. Read only the canonical docs required by the root `AGENTS.md` and the current milestone.
- Use Context7 only to resolve a specific current library/API question. Do not fetch documentation when the exact API is already established in the checked-in code or lockfile.
