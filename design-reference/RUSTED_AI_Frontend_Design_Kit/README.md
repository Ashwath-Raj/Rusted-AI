# RUSTED AI Frontend Design Kit

This kit contains the approved visual reference and implementation contract for the RUSTED AI desktop operations console.

## Contents

- `reference/rusted-ai-approved-ui-reference.png` — the user-approved 1536 × 1024 interface reference.
- `brand/rusted-ai-mark.svg` — a lightweight vector mark for the application header/sidebar.
- `design/design-tokens.json` — low-glare graphite/blue palette, typography, spacing, radii and effects.
- `design/layout-spec.md` — layout proportions and resizing behavior.
- `design/interaction-contract.md` — behavior and truthful telemetry requirements.
- `implementation/ANTIGRAVITY_IMPLEMENTATION_PROMPT.md` — full staged implementation prompt.

## How to use

1. Extract this ZIP into the RUSTED AI repository, preferably under `design-reference/`.
2. Open the existing RUSTED AI repository as the Antigravity workspace (not just the extracted kit folder).
3. Paste the implementation prompt from `implementation/ANTIGRAVITY_IMPLEMENTATION_PROMPT.md`.
4. Keep the reference image visible while implementing and compare the running native application against it.

The screenshot is a layout/style reference only. Its displayed task names, timestamps, metrics, temperatures and activity are illustrative and must never be copied as runtime data.
