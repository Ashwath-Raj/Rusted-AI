---
name: gemma4-mistralrs-validation
description: Validates the exact local Gemma 4 Q4_K_M GGUF and matching BF16 vision projector through embedded mistral.rs, including text, image, tool-call parsing, CUDA, memory, and offline tests.
---

# Gemma 4 + mistral.rs compatibility validation

Use for M1 only. Read `docs/research/MODEL_COMPATIBILITY.md`, ADR-0002, ADR-0003, and the `rusted-inference` interface in the architecture docs.

## Hard constraints

- Exact selected HauhauCS Gemma4-12B-QAT-Uncensored artifact and its matching BF16 `mmproj`.
- Embedded mistral.rs Rust SDK; no inference HTTP daemon.
- No Ollama process, endpoint, package, config, or fallback.
- Do not silently change model, runtime, quantization, projector, or chat template.
- Do not download large model assets or change global GPU/CUDA configuration without owner approval.

## Validation sequence

1. Record model repository revision, filenames, sizes, and SHA-256 hashes.
2. Confirm the checked-in mistral.rs version and exact API signatures from its versioned docs/source.
3. Build the selected CUDA profile for the host or document a CPU profile if CUDA is unsupported.
4. Load main GGUF and matching projector together from local paths.
5. Run fixed text-generation smoke test.
6. Run fixed image/screenshot interpretation smoke test using the same model instance.
7. Parse a structured tool proposal into typed application data; reject malformed JSON, unknown tools, extra/missing fields, and out-of-range arguments.
8. Repeat text and image tests with network disabled after assets are provisioned.
9. Record GPU, driver, CUDA feature set, system RAM, VRAM, load time, TTFT, decode rate, and image latency.

Use a disposable test harness and keep model assets outside Git. Separate upstream compatibility statements from project test evidence. Mark M1 verified only when every required gate passes and the evidence report is committed.
