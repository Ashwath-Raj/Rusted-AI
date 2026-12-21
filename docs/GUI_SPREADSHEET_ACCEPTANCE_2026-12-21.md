# GUI spreadsheet verification · 2026-12-21

## A. Result

The two-run verification passed on `1583b43` with one initial objective per fresh guest and no follow-up instructions. Gnumeric created and saved both native files through its graphical interface. The previous implementation built ODS files in Rust and used LibreOffice Calc. These runs exercise a different application and a different file format. They do not establish support for every application.

## B. Architecture

M4 and M5, FR-001 through FR-010 and FR-012 through FR-016. The agent now opens an empty graphical application. The production ODS serializer, temporary file publication and create tool are removed. The test module constructs isolated archive fixtures for negative checks.

- `rusted-app` discovers registered handlers and proposes choices based on the rendered browser selection, desktop metadata, accessibility controls and measured grid. The model selects a query, website, series, handler, filename and actions within the observed choices. The existing browser tools open public HTTPS links through GIO, with DuckDuckGo Lite as search provider. The guest selects and copies rendered page text in the graphical browser.
- `rusted-policy` and `rusted-tools` gate and dispatch inputs. The guest clipboard carries literal tab-separated headings and rows. The approval and receipt retain the source URL separately from the spreadsheet.
- `rusted-vm` supplies the unprivileged `rusted-controls` helper. It can select small lists of options inside dialogs, click buttons in the current window and validate a focused filename field. The existing GUI input adapter handles placement. The system uses no spreadsheet automation API, macro or prebuilt template.
- `rusted-tools` reads native gzip XML using the already locked `flate2` 1.1.11 dependency. The XML and archive readers limit input size and forbid DTDs. `rusted-api` recognizes GUI workflows in the knowledge graph and retains historical charts. The new workflow identity excludes traces from the retired file generator. See the [lifecycle](architecture/AGENT_LIFECYCLE.md#researching-a-numeric-table-and-saving-a-chart).

## C. Issues found

A separate disposable preflight using synthetic data exposed an import dialog, an XY default that omitted category labels, a chart that awaited placement and an oversized save dialog. A click at a measured button center avoids blocking the accessibility callback. Using the focused filename allows the agent to verify the destination even when the bottom of a dialog falls outside the display. No preflight actions count toward the two acceptance tasks.

- `task-1797827752-1` stopped after clipboard staging. A focus check ran without a display. It now explicitly reads the X11 display and checks the first complete window ID, including when another zero ID follows it. The sheet was still blank and the workspace empty.
- `task-1797863920-1` reached the chart preview. In a changed dialog the model kept proposing a control from the previous page. Validation blocked each stale selection before input. The agent now omits historical labels from current choices. A rejected selection can be presented again as a numbered list of current controls. A fresh proposal and review are still required.
- In `task-1797864432-1` a separate workload held 3,308 MiB of GPU memory. The model failed to load and the audit contained no tool calls. The other service was paused for testing. It was restored to its active, enabled state afterwards. The Control Room remained healthy.
- `task-1797864468-2` placed the chart successfully. With a full-window screenshot, the model returned only the type. It opened the data menu and proposed another blank workbook, which the reviewer rejected. The agent now reads only the measured plot after placement, with one tool-free reinspection allowed. Failure stops input. Replaying the saved screenshot with the updated prompt and crop in a disposable offline Rust harness yielded all seven labels and the chart type in 2,517 ms. No expected names were provided.
- The ODS verifier previously required a source row written by the retired generator. It now accepts a table without this row and rejects any conflicting attribution. GUI provenance stays in the task approval and receipt.

- On the earlier GUI build `ff14a7d`, [task 1797865004-1](http://127.0.0.1:18485/ui/tasks/task-1797865004-1) completed the population workflow, including seven independently transcribed labels, in 429 s. After restarting, all 362 audit events matched SQLite. The next task `task-1797865591-1` ran out of navigation candidates after six pages and left the workspace empty. [The first table](https://www.worldatlas.com/mountains/10-highest-mountains-in-the-world.html) put the unit in each cell. One issue was that the parser required plain decimal cells. It now preserves a shared alphabetic suffix in the heading, checks the full selected slice and skips mixed units. Tests use unrelated warehouse data. The failed task revoked network access. This guest exceeded the graceful shutdown deadline and the supervisor terminated its owned child. The next unit started normally on the same resources.

- On `c0fcfab`, [task 1797866027-1](http://127.0.0.1:18485/ui/tasks/task-1797866027-1) chose [Worldometer](https://www.worldometers.info/world-population/population-by-country/) independently. Its seven exact saved values and all seven visible labels matched. The 297-event audit survived a full restart. Task `task-1797866447-1` still exhausted the navigation limit. It left the workspace empty and the firewall closed. The longest query term, “elevation”, was absent from the first page, even though the browser title matched the table category and the metric was expressed as height above sea level. A second source split labels across lines without explicit tab separators. Those rows remain ineligible. The new relevance check requires the alternative category term in the objective, query and page title. A private offline replay of the captured selection using the article headline yielded two eligible series with identical values. The regression uses bridge clearances, including unrelated titles, columns, queries and search results.

## D. Inference

Both sessions used one embedded Gemma 4 E2B Q4_K_M with the matching BF16 projection through mistral.rs 0.9.5 (revision `465191d`), CUDA with mixed GPU and CPU placement. The model file SHA-256 was `71e6e8cb64a76da1a734fb8f6ba389d2784950d9902f5e87244fca0a15190c94` and the projector SHA-256 was `04125f8e2a1135824e48064c32157356704e6681a9f3af669af321a3c70c39d7`. The runtime used the GGUF tokenizer after a vocabulary mismatch and disabled paged attention. The runtime used cached weights with the model hub offline. Browsing was scoped to the guest task.

| Live measure | Mountains | Population after restart |
| --- | ---: | ---: |
| Initial objectives / follow-ups | 1 / 0 | 1 / 0 |
| Time to load weights and projector | 15.266 s | 10.984 s |
| Inference responses | 28 | 34 |
| Prompt / output tokens | 5,890 / 521 | 6,941 / 630 |
| Summed inference latency | 40.251 s | 51.068 s |
| Task time | 266 s | 296 s |
| Successful dispatches / total dispatched | 25 / 25 | 30 / 30 |
| Reviewed approvals | 15 | 16 |
| Screenshot digests verified | 22 | 26 |
| Ordered audit events | 297 | 353 |
| Final status | completed | completed |

The totals come from recorded inference responses. They include prompt processing and vision calls. The adapter does not expose time to first token or isolated decode throughput. Wall time includes approval review.

## E. Execution boundary

Ubuntu 26.04.1 host, RTX 3050 Laptop GPU with 6 GB VRAM and QEMU 10.2.1 with KVM, two vCPUs and 3,072 MiB of guest memory. The run used the existing private management TAP, pinned SSH connection, guest agent, local QMP socket and loopback Control Room. Gnumeric 1.12.56 and accessibility support were installed from 11 Ubuntu packages checked against the guest package metadata. This approved provisioning was confined to disposable snapshots. The base image and host packages remained unchanged. The model received no package manager, elevated access, host filesystem or shared folder. The provisioner stopped the unattended package update timers in the disposable guests to avoid contention with offline installation.

## F. Quality gates

Rust 1.100.0. Formatting, diff checks, strict Clippy, the release builds and the private config check passed. Cargo reported an upstream future-compatibility warning for `proc-macro-error2` 2.0.1. The workspace suite passed 281 tests with zero failures and 13 ignored. The ignored cases require provisioned live services, model files, host equipment or dedicated benchmarking time. Tests include a launch with no document argument and zero file writes, stale selection handling, input validation, placement geometry, visual isolation, forged references and numeric mismatches. The ignored startup regression also passed separately with SIGINT, SIGTERM and SIGHUP before SSH readiness.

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

The verified executable is `a382980d68d518801a7844dd8bb86756612c50addf3629d539c690d79ea36a5d`. The helper is `6e61b080dc54c84d5630f87a9ca033d4aa6d54130839f2cd0bd5dc851000f2af`.

## G. Live demonstrations

The reviewer (Codex, delegated by the operator) checked each pending request and submitted the corresponding approval through the authenticated Control Room form. The reviewer supplied no extra model turns, control labels, source hints or corrective inputs to the guest. The Rust controller constrained the tools from the observed state and sometimes exposed a single action. Each operation required a new model proposal. The prompts below are the complete user input to the two final tasks.

### Mountain elevations

> Use an unfamiliar app to research the tallest mountains in the world by elevation online and save a spreadsheet with a bar chart.

[Task 1797866938-1](http://127.0.0.1:18485/ui/tasks/task-1797866938-1) ran with app PID 68206 and QEMU PID 68270. The first generated call was `guest_browser_search_in` with `{"desktop_id":"snap:firefox_firefox","query":"tallest mountains in the world by elevation"}`. The audit recorded `policy requires approval for 'guest_browser_search_in' (High)`, then `approval decision recorded: Approved` and `scoped guest network egress enabled (host_firewall=true)`.

The model selected [WorldAtlas](https://www.worldatlas.com/mountains/10-highest-mountains-in-the-world.html) from Firefox's search results. It chose the first series, with elevation above sea level in meters. The page said “Height (Above Sea Level)” and each metric cell carried the same unit. Both the category and the title matched the topic. The proposed measure became “Height (Above Sea Level) (Meters)”. This is the same public page the previous build had skipped.

The model chose Gnumeric, opened a blank window, requested a screenshot and pasted the literal series. It selected Forward, Finish, Chart…, Bar, Forward, Back and Insert. It found no plot yet and placed the chart with a drag from (343, 283) to (938, 571) on the 1280 × 800 desktop. The visual response included all seven names and “bar chart”. The workspace was empty at this point. The agent selected Save, filled the file chooser, confirmed the checked path and called `guest_sheet_verify`. The final model read-back again matched all seven chart labels. Workflow memory referenced `task-1797866027-1` with status `reused`. Its checks offered four browser shortcuts and eight control labels from prior verified actions. The agent recorded a 16-action workflow.

| Mountain | Saved elevation in meters |
| --- | ---: |
| Mount Everest | 8,849 |
| K2 | 8,611 |
| Kangchenjunga | 8,586 |
| Lhotse | 8,516 |
| Makalu | 8,485 |
| Cho Oyu | 8,188 |
| Dhaulagiri I | 8,167 |

- `tallest_mountains.gnumeric` was 2,549 bytes, SHA-256 `015d6ccad6d1bbbe1152ece055e310892803a9b5424327069b6c5448cf21885d`. Some grid cells clip longer names at the default width. The chart shows complete labels. Gnumeric automatically started the horizontal axis at 8,100 m, which exaggerates the relative differences.
- Final frame `art-1797867196-1015`, SHA-256 `376dee82ad888d0239c9db6ff37687807fc9b4e322dbed71db875a69bd2d472a`. The [graph](http://127.0.0.1:18485/ui/memory?node=task%2Ftask-1797866938-1) referenced this saved frame.

### Cold restart

The health response showed zero active tasks and zero pending approvals. The guest egress policy was `deny`. The supervised unit stopped, discarding the mountain workbook along with its disposable snapshot. The log recorded `composed task service shutdown complete` and `shutdown complete; exiting cleanly`. Both original processes and the QMP socket were gone. A new unit verified the same configuration and executable hashes. The new application PID was 73662 and the new QEMU PID was 73706. The new workspace was empty. The restarted Control Room returned the same completed task summary and all 297 events, identical to the pre-restart record and the ordered SQLite history.

### Country population

> Use an unfamiliar app to research population by country online and save a spreadsheet with a bar chart.

[Task 1797867365-1](http://127.0.0.1:18485/ui/tasks/task-1797867365-1) began with a new Firefox `guest_browser_search_in` call for “population by country”. The agent opened [the World Bank](https://data.worldbank.org/indicator/SP.POP.TOTL) through a desktop handler and found no eligible series. The next model response proposed a URL without the observed `www` prefix. The controller rejected the unobserved destination before navigation. The model then chose the exact [Worldometer URL](https://www.worldometers.info/world-population/population-by-country/) from the result list. The reviewer approved the corrected URL. The agent collected the new rendered page through select-all, copy and clipboard read and chose the 2026 population series.

Memory referenced the mountain task and supplied four checked browser shortcuts. With a different action history it marked the workflow `changed`. The spreadsheet decisions contained no saved control suggestions. The model again chose Gnumeric, pasted, completed the two import steps, selected Chart…, Bar, Forward, Back and Insert and placed the graph at the same measured bounds. It recognized seven labels before Save. It filled and confirmed the observed destination and requested verification. Both independent file and final visual checks passed. The memory record contained 18 actions.

| Category | Saved population |
| --- | ---: |
| India | 1,476,625,576 |
| China | 1,412,914,089 |
| United States | 349,035,494 |
| Indonesia | 287,886,782 |
| Pakistan | 259,299,792 |
| Nigeria | 242,431,832 |
| Brazil | 213,562,666 |

- `Population_by_Country.gnumeric` was 2,570 bytes, SHA-256 `41b784f873b43c18bf2de7a255946e3bc4b6a307d6c7ff4971b869322273816a`. Gnumeric shows the two largest values in scientific notation and clips a heading and one name in its default grid. The saved cell contents and chart categories are complete.
- Final frame `art-1797867655-1016`, SHA-256 `647c0153206d34502bad80ee4b2f5ac363d0c801e5bf058a1be3d329949b0558`. The [graph](http://127.0.0.1:18485/ui/memory?node=task%2Ftask-1797867365-1) referenced the saved frame.

### Independent checks

I compared the visible results and the guest's copied source rows with the reviewed series and the saved cells. In each guest I ran `sha256sum`, `gzip -dt` and `gzip -dc` with a filter for the cells, plot and series dimensions. Both native files contained a `GogBarColPlot` with the heading, categories and values bound in one series to `Sheet1!$B$1`, `Sheet1!$A$2:$A$8` and `Sheet1!$B$2:$B$8`. I verified every screenshot digest and compared the Control Room audit sequence with a read-only query over SQLite. Both traces excluded shell calls, direct filesystem writes and the former spreadsheet creation tool. The health endpoint showed zero active tasks or pending approvals at completion. Both tasks ended with `task-scoped guest network egress revoked on task termination` and the host helper returned `deny`.

## H. Limits

Gnumeric was the only installed compatible spreadsheet application in these two guests. The agent uses constrained tools and a workflow for numeric tables and charts. The examples establish compatibility with this environment. Additional applications may have different controls, import semantics, file choosers or chart formats. Detection needs a regular visible grid for drag placement. The parser selects up to seven consecutive rows with distinct literal labels and decimal quantities, including a consistent single-word unit. It skips percentages, ranges and multi-word units. The receipt verifies the selected source data. It cannot establish independent accuracy of a publisher’s measurements. Both guest workspaces are disposable. No workbook was copied back to the host. At handoff the second guest was running and the population workbook was open. The screenshots and audit history are stored separately from both guests. The chart format, axis limits and column widths are application defaults. The verification confirms chart structure and data fidelity. It does not grade the suitability of automatic axis limits.

## I. Local checkpoints

Branch `codex/control-room-repair-20261210-2147`. These checkpoints are local. No remote push. The pre-existing untracked application data and artifact directories remain outside Git.

- `1cd89fa` moved spreadsheet entry, chart placement and saving to guest GUI interactions.
- `ff14a7d` isolated the plot for visual verification and stopped further input when verification failed.
- `c0fcfab` preserved consistent units in browser data.
- `1583b43` required a shared word in the objective, query, title and category when the metric uses different wording. Both final runs used this checkpoint.

## J. Reproduction

Use the existing private profile and its verified launch wrapper. The profile needs the prepared TAP, network helper, pinned guest host key, private management identity, model cache and CUDA toolkit described in [the previous workstation run](DESKTOP_DISCOVERY_ACCEPTANCE_2026-12-21.md#j-reproduction-on-the-provisioned-workstation). Run from the repository root. Stop the previous test unit when it is safe to discard its snapshot. The wrapper checks the approved profile and binary hashes before launch.

```bash
D="$HOME/.local/state/rusted-app-verification-20261220"
unit="rusted-app-check-$(date +%s)"
(cd "$D" && sha256sum --check cuda.sha256) &&
systemd-run --user --unit="$unit" --collect --service-type=exec \
  --property=KillMode=mixed --property=TimeoutStopSec=90s "$D/launch.sh"
```

After authenticated guest startup and once the guest package manager is idle, install the previously approved offline package set and unprivileged Rust helper in the disposable snapshot. The archived guest packages are local workstation assets. The application also needs sufficient idle GPU memory. The pinned SSH connection is for environment provisioning and independent verification. Application actions run through the regular guest tools.

```bash
set -euo pipefail
guest=(ssh -F /dev/null -o BatchMode=yes -o IdentitiesOnly=yes -o StrictHostKeyChecking=yes
  -o UserKnownHostsFile=state/vm-runtime/known_hosts -o GlobalKnownHostsFile=/dev/null
  -i state/vm-runtime/id_ed25519 rusted@169.254.42.2)
(cd "$D/grid-packages" && sha256sum -c --quiet sha.list && tar -cf - sha.list *.deb) |
  "${guest[@]}" 'set -eu; d=$(mktemp -d); cd "$d"; tar -xf -; sha256sum -c --quiet sha.list; sudo -n env DEBIAN_FRONTEND=noninteractive dpkg --install ./*.deb; dpkg-query -W gnumeric at-spi2-core'
bin=target/release/rusted-controls
hash=$(sha256sum "$bin" | cut -d' ' -f1)
"${guest[@]}" "set -eu; t=\$(mktemp); cat > \"\$t\"; echo '$hash  '\"\$t\" | sha256sum --check; sudo -n install -o root -g root -m 0755 \"\$t\" /usr/local/bin/rusted-controls; rm -- \"\$t\"" < "$bin"
```

Submit the first objective in section G once through the [local Control Room](http://127.0.0.1:18485/). Review the proposed URLs, series, filename and controls before approving them. Do not send any follow-up instructions. Check the file hash, XML ranges, screenshots and egress state before stopping the unit with `systemctl --user stop "$unit"`. Start a new unit, provision its fresh snapshot and submit only the second objective. Compare the new trace with the earlier one in the [memory graph](http://127.0.0.1:18485/ui/memory).

**VERIFIED END-TO-END** for these two GUI spreadsheet tasks on this workstation.
