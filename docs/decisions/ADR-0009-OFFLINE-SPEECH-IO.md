# ADR-0009 — Optional offline speech input and output

- **Status** Accepted by the project owner on 2026-12-28
- **Date** 2026-12-28
- **Scope** M1, M2, M5 and M6. FR-003, FR-005 and FR-013. V2 LOC-006–008 and MOD-010–014.
- **Amends** ADR-0003 only for speech conversion. ADR-0008 still governs admission.

## Context

The pinned mistral.rs revision supports the existing Gemma and GGUF paths. Its speech implementation in mistralrs-core/src/speech_models is Dia. Its Voxtral encoder cannot directly run the proposed Whisper, Silero and Kokoro files. Sending recordings to a service would conflict with the requested offline mode.

## Decision

Keep text, planning and vision in embedded mistral.rs. Permit an optional CPU-only Rust adapter to [sherpa-onnx](https://docs.rs/sherpa-onnx/) for voice activity detection, transcription and speech synthesis. It embeds native ONNX libraries. Keep it separate from the model decision and tool dispatch interfaces. Load only pinned local files, process one bounded request at a time and keep the default build free of speech model downloads.

A transcript must be visible and editable before submission through the normal task path. Spoken text comes from a displayed result selected by the operator. Neither audio input nor a speech component can authorize an operation. Do not capture the microphone automatically or retain raw audio by default.

## Alternatives and validation

- Keep written input and output. This is the default and the rollback path.
- Use distinct backends per speech model. This would introduce multiple dependency chains and more native packaging work.
- Use one in-process offline speech adapter. Verify the exact binary and asset identities, licenses, packaged library loading and CPU memory. Evaluate voice activity, transcription error rates, language coverage, latency and output quality before recommending it.

Disable the optional feature and remove the private asset directory to roll back. No project or task migration is needed.
