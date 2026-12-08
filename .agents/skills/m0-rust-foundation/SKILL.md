---
name: m0-rust-foundation
description: Implements and verifies RUSTED AI milestone M0: Cargo workspace, crate boundaries, toolchain, configuration, tracing, error conventions, quality gates, and CI.
---

# M0 — Rust workspace foundation

Use this skill only for M0. Canonical references: root `AGENTS.md`, `docs/ROADMAP.md` (M0), `docs/REQUIREMENTS.md` (NFRs), `docs/architecture/SYSTEM_ARCHITECTURE.md`, and `docs/engineering/RUST_ENGINEERING_STANDARD.md`.

## Procedure

1. Inspect `git status`, repository contents, current toolchain, and installed Rust components. Preserve existing user work.
2. Map the exact crate boundaries in `SYSTEM_ARCHITECTURE.md`. Keep the workspace minimal but real; do not create empty placeholder crates for future features unless the M0 architecture explicitly requires a compilable skeleton.
3. Select a tested stable Rust toolchain and record it in `rust-toolchain.toml`. Pin dependency versions and commit `Cargo.lock` for the application.
4. Implement validated configuration loading, structured `tracing` initialization, shared error conventions, and clean startup/shutdown boundaries.
5. Establish formatting, Clippy, unit-test, and CI checks using the exact M0 commands.
6. Do not implement model inference, VM operations, tool execution, or Control Room UI in M0.
7. Run all M0 exit commands. Fix warnings; do not suppress lints broadly.
8. Update `docs/PROJECT_STATUS.md` with commit/evidence only after checks actually run. Do not claim a subsystem is Verified from compilation alone.

## Required commands

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Completion report

List changed files, workspace crate graph, key dependency choices, exact commands/results, CI status, and any blockers. M0 passes only when all roadmap exit criteria pass. Do not commit or push unless explicitly authorized.
