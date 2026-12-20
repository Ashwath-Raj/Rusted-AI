# Guest application discovery and restart checks · 2026-12-21

## A. Executive result

M4 and M5, FR-001 through FR-010 and FR-012 through FR-016. Both final research tasks passed across a complete restart of the app and QEMU. Each used one prompt and discovered Firefox and Mousepad through registered capabilities. The prompts named neither application. Both documents passed visual and byte-level verification. Four approvals per task were handled in the Control Room. Coverage is limited to the supported application roles and desktop behaviors in section H.

## B. Architecture changes

[Open web comparisons](architecture/AGENT_LIFECYCLE.md#open-web-comparisons) now use qualified desktop IDs from the guest’s registered HTTPS and plain text handlers. The controller presents eligible choices to the model. For a different browser it excludes the default HTTPS application and aliases. The model supplies search text, result URLs, launcher IDs, filename, prose and input proposals. A bounded Rust workflow tracks the dependent steps and restricts the tool catalog by observed state. The search service and application roles are known in advance. No chosen application name, topic, answer, source site or screen position is built into the new path.

The changes cover research and navigation in rusted-app, guest requests and GIO launching in rusted-tools, authorization in rusted-policy, the optional browser field in rusted-types, storage fixtures and the rusted-api memory graph. The existing explicit Xedit and single-article workflows remain separate.

## C. Defects and corrections

- The previous comparison workflow assumed one named browser and editor. The system inventory also missed the Snap launcher directory. Discovery now checks desktop metadata, permissions and roles before launch and verifies the foreground application at runtime.
- In diagnostic task `task-1797796067-1` the browser was still starting when repeated screenshots tripped the no-progress guard. The controller now polls foreground metadata with a cancellable 45-second deadline before requesting a new screenshot.
- In `task-1797796118-2` the model kept proposing Find after selecting page text. Policy withheld all three invalid inputs. Clipboard decisions now receive the current selection state without replaying the search objective.
- In `task-1797796528-1` the model failed to produce the required draft call after opening the editor. The display prompt had also used a stem in place of the original word. The draft turn now keeps the exact word, supplies the observed document identity, allows more output tokens and bounds missing-proposal retries to two before any dispatch. Failed input and save operations are never retried.
- In `task-1797797333-1` both source reviews accepted writing instructions. The operator rejected the text in the Control Room. The task was cancelled, egress was revoked and a guest existence check confirmed that the file had never been created. The final build screens each attributed sentence for common imperatives, requires factual assertions in the review, and preserves the original model output through approval.

## D. Inference results

Embedded mistral.rs ran Gemma 4 E2B Q4_K_M with its BF16 projector on CUDA. The non-streaming runtime reports elapsed latency. Time to first token is unavailable. The final-turn rate divides generated tokens by elapsed time for that turn. It includes prompt processing.

| Measurement | Glaciers | Photosynthesis |
|---|---:|---:|
| Authenticated guest readiness | 135.812 s | 138.370 s |
| Model load | 12.559 s | 16.270 s |
| Task time including approvals | 192 s | 173 s |
| Model turns | 22 | 22 |
| Total input / output tokens | 4,829 / 482 | 4,595 / 475 |
| Total model latency | 61.904 s | 48.672 s |
| Final visual input / output tokens | 355 / 16 | 355 / 17 |
| Final-turn tokens per second | 5.20 | 7.15 |
| Actions succeeded / dispatched | 19 / 19 | 19 / 19 |

Only the registered browser and document tools, screenshot, keyboard chord, clipboard read and file read appeared in the model catalogs. All actions were model proposals. The common workflow policy constrains the ordering and permitted shortcuts.

## E. Guest and security results

The workstation used the checked private CUDA profile, loopback port 18485, a private management TAP, QMP and the authenticated SSH guest agent. The Ubuntu desktop had a 1280 × 800 display, 3072 MiB of guest RAM, Firefox registered in the Snap desktop directory and Brave as the default HTTPS handler. The operator approved Mousepad installation in disposable guests. The 12 Ubuntu packages were checked against the guest package index, transferred over pinned SSH and checked again before offline installation. Host packages and the base disk were left unchanged.

The [Control Room](http://127.0.0.1:18485/) displayed the qualified app ID and exact arguments for review. Each run needed three network approvals and one document approval. The operator handled them through the UI. No permanent network permission, host workspace copy-back or user prompts during the tasks were needed. Telemetry showed disabled guest egress after each completed run. Each independent guest `sha256sum` and byte count matched the receipt. The PNG hashes and audit event counts were checked against the private artifact directory and SQLite. The first guest's 15-second graceful shutdown window expired. The supervisor terminated only its owned child, the application exited, the old PID and QMP socket disappeared and the replacement guest booted on the same TAP.

The running executable and reviewed release SHA-256 were `81aeaea44f92b7ac1a4e9bebfc967ac6811668f9fd0b1d4921eb23ab848f2a15` in both sessions. The private configuration SHA-256 was `dea9a1b5236727087e6862ee90d877c8c77602c85e2352ef98955cbe95d178e5`. The second guest lacked the first file. All 216 first-run audit events remained accessible.

## F. Verification commands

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

Formatting, diff validation, strict Clippy and release checks passed. The workspace suite reported 257 passed, 13 ignored and no failures. A separate run of the startup interruption test reaped the owned child and closed the probe and paths on INT, TERM and HUP while SSH was pending. Cargo warned of future incompatibility in the existing proc-macro-error2 2.0.1 dependency. After a dry run and checking the active release path, `cargo clean --profile dev` removed 12,144 temporary build files. The release hash still matched and approximately 43 GiB was available.

## G. Live demonstration

The two final runs below used the same executable and configuration. Each started with one objective via Control Room task submission, no operator instructions and no manual guest interaction. The operator reviewed individual policy decisions. The model used a fresh search, screen inspection, select, copy and clipboard read for each page. It chose links from the visible results, proposed the new document and draft, checked each attribution separately, proposed the save shortcut and read the file. A tool-free visual turn transcribed the visible end of the horizontally scrolled line in the editor. The exact read-back covered the entire file.

**Run 1** · [task-1797797786-1](http://127.0.0.1:18485/ui/tasks/task-1797797786-1)

> Discover an unfamiliar browser and graphical text editor. Search the open web about glaciers, compare two independent sources and save a short summary.

The model compared the example and definition from [Britannica](https://www.britannica.com/science/glacier) with the account of snow compression from [National Geographic](https://education.nationalgeographic.org/resource/glacier/). Both links occurred in the results and both article excerpts were present. Separate external retrieval of Britannica returned an error. Its Firefox capture and copied passage were present in the guest evidence.

- `glaciers_comparison.txt` · 284 bytes · SHA-256 `3c4488bef1e7216cd69e52ab872b3b359b2a17153f9e085c36e5cd55005e8f34`.
- 19 successful actions, four approvals, 15 verified screenshots and 216 audit events. Saved editor frame `art-1797797970-11`.
- Four checked shortcuts from [the earlier volcanoes run](http://127.0.0.1:18485/ui/tasks/task-1797797000-1) were offered. When the browser layout differed the controller withheld further hints. The [task graph](http://127.0.0.1:18485/ui/memory?node=task%2Ftask-1797797786-1) showed the change and the checked source. Both applications linked to the same workflow.

**Run 2 after restart** · [task-1797798161-1](http://127.0.0.1:18485/ui/tasks/task-1797798161-1)

> Discover an unfamiliar browser and graphical text editor. Search the open web about photosynthesis, compare two independent sources and save a short summary.

The new search led to articles on photosynthesis from [Britannica](https://www.britannica.com/science/photosynthesis) and [National Geographic](https://education.nationalgeographic.org/resource/photosynthesis/). Both links occurred in the new result clipboard. The summary compared their descriptions of energy conversion and glucose production. The separate web check could retrieve National Geographic. Britannica was verified from the guest's page evidence.

- `photosynthesis_summary.txt` · 341 bytes · SHA-256 `c7b9af478438d7d1179283d7dd5e8be9e1eef69ea10cf584ae98ec15b4b596a4`.
- 19 successful actions, four approvals, 15 verified screenshots and 216 audit events. Saved editor frame `art-1797798329-11`.
- All seven prior shortcuts passed the live checks and were reused. The [task graph](http://127.0.0.1:18485/ui/memory?node=task%2Ftask-1797798161-1) linked to the glacier task. Opening the workflow in the rendered console showed both applications and all three successful examples.
- The final app was left running with healthy CUDA inference, a ready guest, zero pending approvals and disabled egress. Screenshots are in the private profile under `artifacts/<task-id>/<artifact-id>.png`. They are excluded from Git.

**Earlier discovery run** · [task-1797797000-1](http://127.0.0.1:18485/ui/tasks/task-1797797000-1) on the previous build used [Britannica](https://www.britannica.com/science/volcano) and [USGS](https://www.usgs.gov/programs/VHP/about-volcanoes) with no prior shortcut hints. It saved `volcanoes_comparison.txt` (199 bytes, SHA-256 `966bee3346ef9ee4e4164a4edd6692c2501dd6bb47e1c9c2c7787b6590d96b80`). The first draft contained non-ASCII text and was rejected before dispatch. The revised draft passed both reviews. The saved editor capture is `art-1797797153-11`. All 15 artifact hashes and 219 audit events were checked before retiring that guest.

## H. Known limitations

The tested discovery path covers registered graphical HTTPS browsers and plain-text editors on X11 with a suitable desktop entry, identifiable process, visible document title and standard shortcuts. Novel controls, extra save dialogs, single-instance editors that hide file arguments, other roles and untested desktop environments may need more work. The controller uses an existing research workflow, a DuckDuckGo Lite search adapter, two publishers, a short ASCII comparison and policy-approved desktop actions. It cannot establish independent ownership of source sites, guarantee the correctness of generated prose or verify facts beyond the captured passages. A single model performs writing, review and visual transcription. Heuristics for imperative text are incomplete. App registration and the previous verified procedure can be rediscovered or reused. The guest files themselves disappear with their disposable snapshots. Receipts, source associations and evidence persist in the private profile.

## I. Local checkpoints

Branch `codex/control-room-repair-20261210-2147` with recovery reference `codex/recovery-generic-apps-20261221`. No push.

- `990fdf7` introduced role discovery, typed tools, browser readiness, foreground checks and memory links.
- `ce0920f` preserved the topic and added bounded recovery for a missing draft.
- `a0d4c75` required declarative comparisons and added rejection tests for writing instructions.

The documentation checkpoint records the acceptance results. The two pre-existing untracked runtime directories under `crates/rusted-app` are outside the commits.

## J. Reproduction on the provisioned workstation

Start with the private profile described in the [guest launch procedure](CONTROL_ROOM_ACCEPTANCE_2026-12-20.md#browser-research-and-editor-saves). The checked profile uses a prepared TAP, firewall helper, pinned SSH key, guest image, local model and projector. Verify the release and configuration against the reviewed manifest before launching. With the prior disposable session stopped, run the following in the repository.

```bash
D="$HOME/.local/state/rusted-app-verification-20261220"
unit="rusted-app-check-$(date +%s)"
(cd "$D" && sha256sum --check cuda.sha256) &&
systemd-run --user --unit="$unit" --collect --service-type=exec \
  --property=KillMode=mixed --property=TimeoutStopSec=90s "$D/launch.sh"
```

After authenticated guest startup, provision the approved editor in that snapshot. This workstation has an offline package set checked against the Ubuntu guest package indexes. The following step needs package installation authorization and the existing pinned guest identity.

```bash
set -o pipefail
(cd "$D/guest-packages" && sha256sum -c --quiet sha.list && tar -cf - sha.list *.deb) |
  ssh -F /dev/null -o BatchMode=yes -o IdentitiesOnly=yes -o StrictHostKeyChecking=yes \
    -o UserKnownHostsFile=state/vm-runtime/known_hosts -o GlobalKnownHostsFile=/dev/null \
    -i state/vm-runtime/id_ed25519 rusted@169.254.42.2 \
    'set -eu; d=$(mktemp -d); cd "$d"; tar -xf -; sha256sum -c --quiet sha.list; sudo -n env DEBIAN_FRONTEND=noninteractive dpkg --install ./*.deb; dpkg-query -W mousepad'
```

Submit the first prompt from section G in the [Control Room](http://127.0.0.1:18485/). Review each exact proposal. Check the browser and saved editor frames, source attribution, file read, independent guest file hash and egress revocation. Preserve the task evidence. Stopping the unit discards the guest filesystem. Run `systemctl --user stop "$unit"` and confirm the QEMU child and control socket disappear. Repeat the launch and approved setup, submit only the second prompt and inspect the [knowledge graph](http://127.0.0.1:18485/ui/memory) for the checked source. Live results may change.

**VERIFIED END-TO-END** for the two registered desktop roles, one-prompt research and restart scenario above.
