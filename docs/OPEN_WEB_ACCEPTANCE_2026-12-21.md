# Open web comparison in Xedit · 2026-12-21

## A. Executive result

M4 and M5, FR-001 through FR-010 and FR-012 through FR-016. Both final tasks passed on the same CUDA build. The acceptance criterion was a one-prompt web comparison, a visible save in another editor, a cold restart and a second one-prompt comparison on a new topic. The operator reviewed individual actions in the Control Room. No additional messages, example answers, search destinations or manual guest inputs were supplied to either agent task.

## B. Architecture

The [open web comparison workflow](architecture/AGENT_LIFECYCLE.md#open-web-comparisons) uses the existing Rust task controller and policy engine. The search adapter opens DuckDuckGo Lite in guest Brave. The model chooses the query and selects observed links. Search snippets never enter the comparison evidence. Brave copies the opened pages through normal desktop input. The controller extracts relevant paragraphs and tracks the association between each excerpt and its requested URL. The model chooses the filename, writes a comparison, reads the Xedit controls, proposes the clicks and requests a read-back. Rust checks current geometry and restricts clicks to the identified controls. No topic, answer, destination article or absolute click point is built into the application.

The implementation changes cover the app research controller, web and Xedit adapters, app inspection, menu click definitions, orchestration, tool schemas and executor, policy and Control Room memory projection. The prior single-reference and nano path remains available.

## C. Defects and corrections

- The original adapter accepted a direct encyclopedia title and only knew the terminal editor. The new comparison path requires two independently opened articles and checks for different publisher labels and duplicate excerpts.
- Early editor proposals could consume inference turns before both sources were read. The policy already stopped dispatch. The tool catalog now withholds Xedit until the necessary evidence exists.
- The diagnostic tasks `task-1797791293-1` and `task-1797791636-1` saved files with matching hashes. The first ascribed an aesthetic judgment from one page to both sources. The second ambiguously attached an origin to the forces instead of the waves. The revised workflow checks each attributed clause against its own passage, rejects an extra joint conclusion and requires a separate tool-free review for each claim. Regression tests exercise swapped evidence, premature editor tools and an extra unsupported conclusion.
- One boot timed out before authenticated SSH. The supervisor reported a clean QEMU exit and no task was submitted. The next boot with the same configuration succeeded. In `task-1797792573-1` the joint review rejected all three drafts, including supported claims. No text was entered. Each review now receives a single excerpt and a single claim. A fresh draft must pass both checks again. The isolated review input has a regression test.
- The isolated reviews passed on `task-1797793210-1`. On the next boot, `task-1797793526-1` failed closed on labels with colons, typographic punctuation and long copied phrases. The fix accepts both label styles, normalizes quotes and dashes in the evidence given to the writer and requests shorter paraphrases. The original recorded page text, proposed document, approval and byte checks remain unchanged.
- The guest's classic Xedit client lacks the usual window process property. The adapter checks for a single matching process, the active window class, the command and filename. It reads the rendered toolbar separately from the document. Only an unambiguous Save label can enable a save click.

## D. Embedded inference

Gemma 4 E2B Q4_K_M with its matching BF16 projector ran through embedded mistral.rs on CUDA. The controller treats web material as untrusted. The review and visual transcription turns have no tools. The graph stores an application workflow independent of the topic and checks browser shortcuts against fresh application and window observations. It never replays file contents, URLs or the previous task's text.

## E. Guest and security

The existing loopback console, private TAP, pinned guest agent, egress controls and disposable QEMU overlay remained in use. The operator reviewed the model's query and individual HTTPS destinations and approved the exact guest filename and paragraph. Xedit saved through the GUI. The confined read-back, separately requested guest `sha256sum` and saved screenshot were checked before retiring a guest. There was no host workspace copy-back. SQLite and the private PNG evidence survived shutdown.

## F. Commands and checks

```bash
cargo fmt --all -- --check
git diff --check
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0
cargo clippy --workspace --all-targets --locked -j4 -- -D warnings
cargo test --locked -j3 -p rusted-app --lib interrupt_before_ssh_ready -- --ignored --nocapture --test-threads=1
cargo test --workspace --locked -j3 --no-fail-fast
export CUDA_HOME=/usr/local/cuda-13.1 CUDA_ROOT=/usr/local/cuda-13.1 CUDA_PATH=/usr/local/cuda-13.1
export PATH="$CUDA_HOME/bin:$PATH" LD_LIBRARY_PATH="$CUDA_HOME/lib64:${LD_LIBRARY_PATH:-}"
cargo build --release --locked -j1 -p rusted-app --features cuda
D="$HOME/.local/state/rusted-app-verification-20261220"
(cd "$D" && ./rusted-cuda --config cuda.toml --check-config && sha256sum --check cuda.sha256)
```

Formatting, diff checks and strict Clippy passed. The workspace suite passed 249 tests with 13 ignored and no failures. The separate interrupt test reaped QEMU and closed the SSH probe and runtime paths for INT, TERM and HUP. Cargo reported the existing future compatibility warning for proc-macro-error2 2.0.1. A concurrent release build ended without replacing the executable. The build was repeated separately.

## G. Live demonstration

The prompts were submitted exactly once per task.

1. Search the open web about rainbows, compare two independent sources and save a short summary in Xedit.
2. Search the open web about ocean tides, compare two independent sources and save a short summary in Xedit.

The first app and QEMU processes (251957 and 252065) exited, and the first QMP socket disappeared. New processes (262525 and 262717) started from the same checked binary with SHA-256 `2e96d6dc7257fc0c529a5d062d1aa308933a53513eaa68cfa43fc1f999a2a303`. The second guest did not contain the first file.

| Evidence | Rainbows | Ocean tides |
|---|---|---|
| Task | [task-1797794112-1](http://127.0.0.1:18485/ui/tasks/task-1797794112-1) | [task-1797794437-1](http://127.0.0.1:18485/ui/tasks/task-1797794437-1) |
| Source A | [National Geographic](https://education.nationalgeographic.org/resource/rainbow/) | [NOAA](https://www.noaa.gov/education/resource-collections/ocean-coasts/tides) |
| Source B | [HowStuffWorks](https://science.howstuffworks.com/nature/climate-weather/storms/rainbow.htm) | [NASA](https://science.nasa.gov/moon/tides/) |
| File | `rainbow_summary.txt` | `ocean_tides_summary.txt` |
| Bytes | 208 | 150 |
| Saved frame | `art-1797794251-12` | `art-1797794589-12` |
| File SHA-256 | `f529a8234543679d78b70066bcf893e4e64c9e2e51159f26930e9a2751a3151b` | `23ca7f93aedafcd23e37d9645884640421dc0161a8a79a8e2715e0d93987a6a6` |
| Operator messages / follow-ups | 1 / 0 | 1 / 0 |
| Approvals / successful tool calls / checked PNG hashes | 4 / 20 / 16 | 4 / 20 / 16 |
| API / SQLite events | 238 / 238 | 253 / 253 |
| CUDA load time | 20,703 ms | 17,403 ms |
| Model turns and total inference latency | 27 in 46,014 ms | 32 in 49,564 ms |
| Prompt / generated tokens | 6,853 / 472 | 8,053 / 566 |

Both queries ran in Brave and each URL appeared in that task's copied search results. The agent used Select All and Copy on the results and the two article pages. It opened Xedit, read the toolbar, clicked the text area and proposed the draft. Two individual reviews passed before the Control Room presented the document for approval. The agent typed the paragraph, clicked Save and requested an exact file read. The editor-only visual turn transcribed the result. Both final frames showed the saved filename and paragraph. Approval, read-back and the independent guest hashes matched.

The first paragraph compared the description of droplets and the order of colors with an account of refraction. The external page checker could not fetch HowStuffWorks. The live guest had the article text, including its explanation of light bending, in the recorded clipboard evidence. The tide paragraph contrasted NOAA’s discussion of coastal navigation with NASA’s explanation of the Moon’s gravitational role. The model revised the tide paragraph once before approval without a new operator message. The summaries compare emphasis in two sentences. Neither evaluates the relative credibility of the publishers.

The [tide task in the memory graph](http://127.0.0.1:18485/ui/memory?node=task%2Ftask-1797794437-1) linked back to the rainbow task. The first task reused previously checked browser actions. Three requests on the tide task contained checked shortcut hints before the controller detected changed observations and recorded fresh learning. The final graph reported five completed examples of the workflow across builds. The console listed both final tasks as completed. CUDA and QEMU were healthy with zero pending approvals and disabled guest egress. Private receipts and PNGs remain under `$D/data` and `$D/artifacts`.

The storage cleanup used `cargo clean --profile dev` and `cargo clean --config 'profile.acceptance-cpu.inherits="release"' --profile acceptance-cpu` after checking their dry runs. The two old profiles held 46,667 files. Temporary test builds were cleaned again after verification. Free space increased from 5.2 GiB to approximately 43.2 GiB. The current release and its dependencies were preserved and the running executable hash was verified again.

## H. Known limitations

This covers the tested Brave, DuckDuckGo Lite and Xedit combination. The browser adapter needs complete display URLs and readable page text. It filters results by publisher label and content, which cannot prove independent ownership or account for redirects. The comparison is a short attributed paragraph. A and B map to the links in the receipt. The review is fallible and uses the same model as the writer. Approval is still required for each network destination and for the document text. The first file goes away with the first guest. Screenshots and the task transcript are durable in the private verification profile.

## I. Local checkpoints

- `87fbcebdd8cb61d28f38eaadde67e0712c75722e` added the web and editor workflow.
- `ddf54187626f94eee940db74567705bf28ee57de` tightened attribution and editing preconditions.
- `0718b4a5110658e58b2d9f05de5e7288632862c9` isolated the per-article reviews.
- `5db25ea8a461850f054a5471b90ea86f3b6e8237` added label and typography handling.

## J. Repeat on the provisioned workstation

Use the checked profile and systemd user launcher from the [browser research procedure](CONTROL_ROOM_ACCEPTANCE_2026-12-20.md#browser-research-and-editor-saves). Start with a fresh guest. Submit the first objective from section G. Review the query, each chosen link and the exact file proposal in the Control Room without sending additional instructions. Inspect source captures and compare the saved editor frame, read-back and independent guest hash. Preserve that evidence before stopping the test unit, which discards its overlay. Confirm that the guest exited and its QMP socket disappeared. Relaunch with the same SQLite store and binary. Submit only the second objective. Check the task links in the [knowledge graph](http://127.0.0.1:18485/ui/memory), the new articles and the saved result. Confirm disabled egress after both tasks.
