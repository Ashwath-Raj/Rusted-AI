# Web research and chart verification · 2026-12-21

## A. Executive result

M4 and M5, FR-001 through FR-010 and FR-012 through FR-016. Both single-prompt tasks on the same CUDA build passed across an app and QEMU restart. Each independently researched data online, created a data-only spreadsheet, inserted a real chart through the discovered graphical application and saved the result. The reviewer approved scoped actions without additional task messages. This verifies the two workflows on this guest. Section H describes the limits of the approach.

## B. Architecture changes

The [agent lifecycle](architecture/AGENT_LIFECYCLE.md#discovering-controls-in-unfamiliar-applications) describes the new app-independent control discovery, task-bound source series and saved chart verification. Registered applications can be matched by name, generic name or category. For the chart workflow, the document handler must also declare the spreadsheet category and the OpenDocument spreadsheet MIME type. The existing browser research path uses DuckDuckGo Lite and checks the selection and clipboard shortcuts. The chart path has no fixed target app, source article, research topic, wizard sequence, click coordinates or answer data.

Rust exposes a specific capability for representing public numeric tables as data-only ODS files. The agent chooses a public result, series, registered application and destination. The application creates the chart through accessibility actions selected by the agent against real windows. The tools use `zip` 8.6.0 for bounded ZIP interchange and `roxmltree` 0.21.3 for namespace-aware XML verification. The model and runtime are unchanged.

## C. Defects and corrections

- On a clean guest, four dictionary dependencies from a previous editor installation were missing from the first offline package set. The verified set now includes those dependencies and installs 65 Ubuntu packages.
- In diagnostic task `task-1797800792-1`, the model tried to reactivate a selected radio button. The repeat guard refused the second input and stopped the task. The new control catalog withholds consumed handles and preserves unrelated dialog settings. A regression test uses a synthetic dialog with unrelated labels.
- In `task-1797801611-1` the agent proposed an action on a startup tip about changing the app interface. The reviewer rejected it before execution. The chart task now withholds unrelated actions such as executing commands or sharing documents. It can request a fresh model selection for an unavailable action before any dispatch.
- In `task-1797801956-1` the model attempted to page through startup tips a second time. The page number changed the live handle. The reviewer declined the second action. The helper now reports default, focused and checked states, skips selected radio buttons and lets the app constrain a blocking dialog using its observed focused default.
- Task `task-1797802353-1` displayed a real chart but kept exploring formatting because the on-disk data was unchanged. The reviewer stopped it. A tool-free image check now separates unsaved progress from missing work, followed by independent file and visual verification.
- The first successful run, `task-1797802816-1`, verified seven rows and the chart. Its graph pointed to the launch frame because the approval path returned pixels without updating the persisted screenshot ID. Calc also placed the chart over the values. Approval now carries the persisted frame ID and dimensions back to the loop, and the sheet reserves space for the plot with right-aligned values and a separate source row. The first run is retained as historical evidence.
- After a verified country chart and cold restart, task `task-1797803694-1` exhausted its six-destination budget. Firefox had broken cells onto separate lines. The new fallback joins line breaks at tabs only, then revalidates headings and row widths. Replaying the actual captures recovered five series on the first page and rejected the missing headings on the next page. A regression fixture uses other labels and numbers.
- Loading the full interactive dashboard while the model and guest were active caused memory pressure and one approval click timed out. The approval was still pending. The reviewer switched to the authenticated Control Room form, checking the task, pending approval ID, arguments and expiry for each action. The task did not receive any corrective instruction.

## D. Inference results

The release uses the existing CUDA profile and one embedded Gemma 4 E2B model through mistral.rs. The model makes both tool selections and the final visual assessment. The last turn sees the application image without the expected answer or access to tools.

| Observed on the same release | Urban populations | Country areas |
| --- | ---: | ---: |
| Operator prompts / follow-ups | 1 / 0 | 1 / 0 |
| Completed tool calls | 20 / 20 | 20 / 20 |
| Reviewed approvals | 10 | 10 |
| Inference responses | 23 | 23 |
| Prompt / completion tokens | 5,514 / 456 | 5,446 / 418 |
| Model load | 10.559 s | 10.192 s |
| Summed inference latency | 36.036 s | 35.761 s |
| Total task time including reviews | 176 s | 192 s |
| Verified screenshot hashes | 17 | 17 |
| SQLite audit records | 237 | 237 |
| Category names matched visually | 5 / 7 | 7 / 7 |
| Rows matched exactly on disk | 7 / 7 | 7 / 7 |

## E. Guest and security results

Task-scoped network access is disabled by default. Search and page visits, creation and each accessible action require review. Package installation and helper deployment used the approved disposable snapshots only. The host packages and base image were unchanged. There was no host workspace copy-back. The guest helper was built in Rust, hash checked, installed root-owned and run as the desktop user.

## F. Verification commands

```bash
cargo fmt --all -- --check
git diff --check
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0
cargo clippy --workspace --all-targets --locked -j2 -- -D warnings
cargo test --locked -j2 -p rusted-app --lib interrupt_before_ssh_ready -- --ignored --nocapture --test-threads=1
cargo test --workspace --locked -j2 --no-fail-fast
cargo build -j2 --release --locked -p rusted-vm --bin rusted-controls
export CUDA_HOME=/usr/local/cuda-13.1 CUDA_ROOT=/usr/local/cuda-13.1 CUDA_PATH=/usr/local/cuda-13.1
export PATH="$CUDA_HOME/bin:$PATH" LD_LIBRARY_PATH="$CUDA_HOME/lib64:${LD_LIBRARY_PATH:-}"
cargo build --release --locked -j4 -p rusted-app --features cuda
D="$HOME/.local/state/rusted-app-verification-20261220"
(cd "$D" && ./rusted-cuda --config cuda.toml --check-config && sha256sum --check cuda.sha256)
```

Formatting, diff checks and strict Clippy passed. The workspace suite passed 271 tests with 0 failures and 13 ignored. The separate pre-SSH interruption test passed for INT, TERM and HUP. Cargo reported an upstream future incompatibility in `proc-macro-error2` 2.0.1. Release SHA-256 was `9c690494bece4701b45582641d5879a8b1b2561ae71a19dbc5dac53362891008`. Helper SHA-256 was `65e0508f2b3cd1f31acf6a481a57da8b2a21b118a2bf76c1d023321427f3a460`.

## G. Live demonstration

### Urban populations

> Use an unfamiliar app to research the population of the largest cities in the world online and save a spreadsheet with a chart.

[Task 1](http://127.0.0.1:18485/ui/tasks/task-1797804167-1) ran on app PID 416735 and QEMU PID 416777. The guest workspace started empty. The model chose Firefox, opened [Worldometer’s largest urban areas](https://www.worldometers.info/population/largest-cities-in-the-world/) and selected 2026 urban-area population estimates from five available measures. Those estimates describe built-up areas and can differ from municipal counts. It chose LibreOffice Calc 24.2.7 and `largest_cities_population.ods`. All seven pairs matched the source including the exact spelling and accents. The model's tool-free screenshot reading matched five category names after tokenization. It simplified the spelling of Tōkyō and Al-Qahirah. The file retained both original strings.

The file was 17,987 bytes. The independent guest hash and verifier both reported SHA-256 `e86a2273aee062e6bed26df9f65ed27d2c5c543bc15bd8a808309a91cf3f7fee`. The [task graph](http://127.0.0.1:18485/ui/memory?node=task%2Ftask-1797804167-1) points to the saved chart frame `art-1797804336-1010`. It shows revalidation against [the previous successful country chart](http://127.0.0.1:18485/ui/tasks/task-1797803326-1).

### Restart

After the independent checks, the guest did not exit within the 15-second graceful shutdown window. The supervisor terminated its owned child and the service exited cleanly. The old guest process and QMP endpoint were confirmed absent before launch. Discarding this snapshot removed the city workbook. The task record, approvals, source data, hash, screenshots and workflow remained in SQLite and the private artifact store. The next unit started from the same binary and profile hashes and an empty guest workspace. The verified Ubuntu packages and helper were installed again before the model received a new topic.

### Country areas

> Use an unfamiliar app to research the largest countries by area online and save a spreadsheet with a chart.

[Task 2](http://127.0.0.1:18485/ui/tasks/task-1797804526-1) ran on app PID 419797 and QEMU PID 419841. The guest started without the target file. The agent discovered Firefox and LibreOffice Calc 24.2.7. It searched the open web, selected [WorldAtlas, The Largest Countries in the World](https://www.worldatlas.com/geography/the-largest-countries-in-the-world.html), chose total area in square kilometres, and created `largest_countries.ods`. The seven pairs matched the selected source table. The [workflow graph](http://127.0.0.1:18485/ui/memory?node=task%2Ftask-1797804526-1) points to the saved chart frame `art-1797804711-1010`. All seven labels were recognized on screen.

The file was 16,600 bytes. Both the independent guest hash and verifier reported SHA-256 `332c76175168bbe00ffb1262b8a49c3acff7758641f83a5be9b930695c9978c4`. The archive passed `unzip -t`. Independent XML inspection found an embedded bar chart with categories `Data.A2:Data.A8`, numeric values `Data.B2:Data.B8`, a measure label from B1 and the page URL below the data. The earlier successful run supplied only revalidated workflow hints. The guest created a new workbook from a new browser selection.

### Checks across both runs

The first independent screen reading returned `NONE` on each data-only sheet. Each later reading identified a bar chart. The stored ODS packages passed archive checks, and direct inspection confirmed category and numeric ranges, seven referenced pairs and the corresponding source URLs. The screenshots show the chart between the row labels and values. The country chart has crowded axis labels and a small tooltip in the saved frame. The full names remain visible in column A.

Each run rechecked four keyboard hints and seven matching control hints. The Control Room recorded seven unique activation handles per run, with no handle repeated across runs. The second task linked directly to the city task and both graph evidence IDs matched the final saved frames. Both task URLs returned HTTP 200. The Control Room reported a healthy VM and inference backend, zero pending approvals and disabled guest egress. The final workbook was left open at `/home/rusted/workspace/largest_countries.ods` in the guest managed by `rusted-app-sheet9.service`.

The implementation spans these parts of the repository.

- `rusted-app` handles role selection, browser tables, live controls, chart progress and evidence propagation.
- `rusted-vm` supplies `rusted-controls`. The typed tool schemas, executor and workbook checks are in `rusted-tools`, with the dependency pins in its Cargo manifest and the workspace lockfile.
- `rusted-policy` gates control activation and document tools. `rusted-types` stores the optional label digest. `rusted-api` displays the workflow in the graph.
- The lifecycle, project status and acceptance report record the implemented boundaries and evidence.

## H. Known limitations

This is evidence for registered desktop applications, with two web topics and a cold restart. It cannot establish universal compatibility. An app may omit accessible actions, provide an ambiguous window identity, use a custom canvas, expose a different dialog model or save a different file format. For ordinary desktop actions, the controller also has visual input tools. The verified chart path needs a matching XDG handler, X11, AT-SPI, GIO, the unprivileged guest helper and a compatible ODS chart.

The agent chooses from displayed public links and eligible table series. It uses one source for this task and does not cross-check disputed definitions. The browser adapter uses a bounded text selection, and table extraction expects tabs, unambiguous headings, distinct text categories and plain numbers. It takes up to the first seven records per series. Other formats and inaccessible pages may yield no eligible result. A missing control or unverified chart can end the run. The name-based control exclusions supplement explicit review and cannot predict every side effect. A saved spreadsheet is scoped to its disposable guest. Neither task installed software autonomously or received unrestricted egress.

## I. Local checkpoints

Branch `codex/control-room-repair-20261210-2147`. The recovery reference is `codex/recovery-spreadsheet-20261221`. No remote push. The pre-existing untracked app data and artifact directories were left alone.

| Commit | Scope |
| --- | --- |
| `43bffb8` | Registered handlers, AT-SPI, validated series, ODS, approval and graph integration |
| `63f5da9` | Unused actions and unchanged settings |
| `3e0fd82` | Scoped document actions and pre-dispatch recovery |
| `c32abdd` | Accessible default, focus and checked state |
| `cb383b6` | Distinguish visual progress from file persistence |
| `8058987` | Correct graph evidence and space for the plot |
| `b38ca94` | Block-level browser cells and ambiguous data rejection |

The evidence-only checkpoint contains this report and the project status entry.

## J. Reproduction on the provisioned workstation

Use the existing private profile and its verified launch wrapper. The profile needs the prepared TAP, network helper, pinned guest host key, private management identity, model cache and CUDA toolkit described in [the previous workstation run](DESKTOP_DISCOVERY_ACCEPTANCE_2026-12-21.md#j-reproduction-on-the-provisioned-workstation). Run from the repository root. Stop the previous test unit when it is safe to discard its snapshot. The wrapper checks the approved profile and binary hashes before launch.

```bash
D="$HOME/.local/state/rusted-app-verification-20261220"
unit="rusted-app-check-$(date +%s)"
(cd "$D" && sha256sum --check cuda.sha256) &&
systemd-run --user --unit="$unit" --collect --service-type=exec \
  --property=KillMode=mixed --property=TimeoutStopSec=90s "$D/launch.sh"
```

After authenticated guest startup, install the previously approved offline package set and unprivileged Rust helper in the disposable snapshot. The archived guest packages are local workstation assets. The pinned SSH connection is for environment provisioning and independent verification. Application actions run through the regular guest tools.

```bash
set -euo pipefail
guest=(ssh -F /dev/null -o BatchMode=yes -o IdentitiesOnly=yes -o StrictHostKeyChecking=yes
  -o UserKnownHostsFile=state/vm-runtime/known_hosts -o GlobalKnownHostsFile=/dev/null
  -i state/vm-runtime/id_ed25519 rusted@169.254.42.2)
(cd "$D/sheet-packages" && sha256sum -c --quiet sha.list && tar -cf - sha.list *.deb) |
  "${guest[@]}" 'set -eu; d=$(mktemp -d); cd "$d"; tar -xf -; sha256sum -c --quiet sha.list; sudo -n env DEBIAN_FRONTEND=noninteractive dpkg --install ./*.deb; dpkg-query -W libreoffice-calc libreoffice-gtk3 at-spi2-core unzip'
bin=target/release/rusted-controls
hash=$(sha256sum "$bin" | cut -d' ' -f1)
"${guest[@]}" "set -eu; t=\$(mktemp); cat > \"\$t\"; echo '$hash  '\"\$t\" | sha256sum --check; sudo -n install -o root -g root -m 0755 \"\$t\" /usr/local/bin/rusted-controls; rm -- \"\$t\"" < "$bin"
```

Submit the first objective in section G once through the [local Control Room](http://127.0.0.1:18485/). Review the proposed URLs, series, filename and controls before approving them. Do not send any follow-up instructions. Check the file hash, XML ranges, screenshots and egress state before stopping the unit with `systemctl --user stop "$unit"`. Start a new unit, provision its fresh snapshot and submit only the second objective. Compare the new trace with the earlier one in the [memory graph](http://127.0.0.1:18485/ui/memory).

**VERIFIED END-TO-END** for these two one-prompt research and chart tasks on the same build, across a complete restart.
