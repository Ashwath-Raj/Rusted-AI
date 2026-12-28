# V2 verification matrix · 2026-12-28

These checks cover the development builds leading to Projects preview 1, based on `a522b14`. The stable 1.0.0 archive predates Projects. See the [walkthrough](../PROJECTS.md), [technical workflow](architecture/PROJECT_WORKFLOW.md), [testing strategy](engineering/TESTING_STRATEGY.md) and [model trials](V2_MODEL_TRIALS.md).

**The end-to-end live-service gate is open.** The core repair loop was exercised through a real Ubuntu desktop and Brave against an isolated test site. A fresh signed-out profile sent one approved synthetic project prompt to the visible ChatGPT website. The browser displayed the exact message and a generation in progress. No completed live response or file was verified. No personal files, sign-in credentials, job applications or messages to contacts were sent. Signed-in chat, authentication renewal, site changes and service availability need a separately authorized trial. The fixture serves deterministic HTML and files on guest loopback. Its URL mapping and server are compiled only in tests.

## VM internet session

**FR-015 and FR-016** now include a [session grant](../PROJECTS.md#give-the-vm-internet-access). Three focused offline checks passed. The real Axum form and Leptos page used a simulated firewall to check invalid origins, CSRF, extra fields, Connect, duplicate and stale requests, unconfirmed revocation, explicit retry and application shutdown. A VM client test checked ownership, nested website scope, mismatched releases, renewal and refusal to reconnect after simulated expiry. A UI check separated permission state from host connectivity.

The prior packet test covered the underlying firewall lease. No new live internet connection was opened for these changes. This laptop needs a registered preview VM, the private TAP and the current administrator-installed helper before using the button. An actual session through multiple renewals remains unverified.

## How to read the evidence

- **Local** denotes executable Rust tests or local UI checks. **Guest** denotes a disposable QEMU/KVM Ubuntu 24.04.5 desktop, pinned SSH and the unprivileged test account. Desktop cases used Brave 159.1.101.66, X11 and AT-SPI. **Fixture** denotes that guest interacting with the offline site. **Partial** marks a remaining gap. **Review** denotes an implementation check.
- The application integration tests use the actual policy, project service, SQLite and workspace broker. Website tests use mock local inference and a counting firewall in an isolated host namespace. A separate veth packet test exercises the real nftables helper. No fixture is a substitute for live-site validation.
- The [project tests](../crates/rusted-app/src/orchestrator/tests/projects.rs), [guest scenarios](../crates/rusted-app/src/orchestrator/tests/projects/guest.rs), [visible controls](../crates/rusted-vm/src/bin/guest/website/tests.rs), [archive and patch cases](../crates/rusted-workspace/src/project/tests.rs) and [private workflow tests](../crates/rusted-app/src/orchestrator/tests/projects/personal.rs) identify reproducible cases.

## Core exercise

In `web_fixture_two_turn_repair` the first visible answer claimed success and supplied `base.zip`. The controller collected the download, validated it, staged two files and requested approval. A real `make test` failed with exit 2. The next proposed message included the observed failure. Adding the current diff as an attachment invalidated the previous approval and required a new review. The repair arrived in the same visible conversation as `fix.patch`. The guest checked it with `git apply --check`. The new checkpoint passed its test and independent file condition. Two sends, two different response fingerprints and three checkpoints were recorded. The operator reviewed each boundary. No one copied the prompt, downloaded a file by hand or transcribed logs.

A second run, `web_fixture_control_room`, drove the actual loopback Control Room from Chromium while Brave in the disposable guest interacted with the offline site. The original run took 54.96 seconds. A repeat with revision-bound exports took 53.97 seconds. It compared the saved handoff to the displayed text, rejected the previous revision with HTTP 409 and checked that the exported summary covered both the failing command and the later Git dry run. The operator selected `brief.md` for disclosure and kept `internal.txt` local, revised the repair request, approved the patch, verified both acceptance conditions and downloaded the ZIP and verification summary. Both ZIP entries passed integrity checks and the repaired notes contained the expected two lines. Starting a follow-up in Local mode retained three checkpoints and the prior conversation. Axe-core checks on intake, first send, base review, test review, failure, repair review, patch review, verified overview, Checks and Delivery found no automated violations or page overflow at widths 390 and 1,440.

Separately, `pat_001_dev_004_006_008_009_016_guest_round_trip` covered a local archive, failed check, correction, screenshot, accessibility verification and private export. A static preview showed *Release notes* and *Open report* and excluded text below the viewport. A 1,100 × 644 PNG was read back and checked by digest. The temporary server was closed.

## Visible reasoning website

| Case | Evidence and qualification |
| --- | --- |
| WEB-001–002 | **Guest and fixture.** The [signed-out visit](#signed-out-page-check) exercised the live website launch. An isolated site exercised the expected account label and accessible editor. Real account matching remains untested. |
| WEB-003 | **Guest and fixture.** The initial account-mode test on a signed-out page produced `sign_in` with sending disabled. A separate [signed-out send](#live-submission-without-an-account) reached generation. Refreshing the fixture into a sign-in page disabled the previous reply's download. Real login and renewal remain untested. |
| WEB-004 | **Fixture.** The first submission established `/c/fixture-42`. The next turn rechecked the same address and account. An unconfirmed existing conversation never silently redirects a send to a new one. |
| WEB-005 | **Guest.** Exact multiline editor digest, a single submission marker and refusal to activate a duplicate send. A second two-turn repair took 45.66 s with prompts of 24,180 and 24,827 UTF-8 bytes including Köln, पुणे, 東京 and literal markup. The visible prompt fingerprints matched both submissions. Larger prompts remain subject to the configured bounds. |
| WEB-006 | **Fixture and local.** Attach an explicitly selected file through the GTK chooser. Replacing a disclosure review invalidates the old decision. Source and diff attachments are linked to the checkpoint. |
| WEB-007 | **Fixture.** A stop control, transient answer and final response controls exercise generation tracking. Completion needs matching user text, a new response and stable reads. |
| WEB-008 | **Fixture.** Cancel immediately after the guest records submission, reopen the SQLite state and collect a file through observation of the original turn. Only one POST. |
| WEB-009 | **Fixture.** A refusal and an interrupted answer each contained a misleading download link. Neither permitted file collection. |
| WEB-010 | **Fixture.** Recovery links the original prompt digest to the visible conversation after app restart. A separate run closed Brave between the ZIP and patch responses. A new process reopened the approved conversation, caught the exact longer prompt, retrieved the patch and completed verification. Manual reselection may be required if the guest loses login state. |
| WEB-011–012 | **Fixture.** Replaced, hid and duplicated the editor, changed the send control, hid the account label, and presented challenge and rate-limit pages, including controls below the fold. The offscreen editor test reacquired a visible control and the same reply after scrolling. Re-reading the visible controls blocked the affected actions. Restoring the original page restored the valid controls. No actual account challenge was triggered or bypassed. |
| WEB-013 | **Fixture and local.** The visible offline page blocked collection. A disconnected guest blocks connected requests while retaining the project and handoff. Local file checks still work. In `sys_009_web_013_block_legacy_helper_before_staging_or_reserving_a_turn`, the controller blocked both a command and a website action with legacy helpers. Neither sent files, made a change, charged a turn or left an approval reusable. |
| WEB-014 | **Review.** The reasoning adapter sends typed guest browser steps. It contains no private website API client, session export or MCP integration. |

### Access selection and follow-up

A dedicated Ubuntu guest ran the same repair in two website fixtures with no external route. In the signed-out run the site stayed at the homepage for both exchanges. The first version stopped after the second POST when scrolling to the composer put the login offer above the viewport. A read-only check on the same page with the updated helper verified the complete exchange. In a fresh 45.07 s run (now covered by `web_fixture_signed_out_homepage_repair`), both prompt and reply digests matched. The site received exactly two POSTs, served the base archive once and returned a repair patch. The offline Make command exited with 2, then 0. Three checkpoints and a downloadable export remained. The corresponding account-mode fixture with an explicit chat URL passed in 45.42 s.

After the temporary URL change below, all three cases passed in a fresh guest with no uplink. The signed-out homepage took 31.60 s, the temporary address took 31.98 s and the account fixture took 32.25 s. The temporary address was stored only as a digest. Each case included one failed check, repair, successful check and export.

### Signed-out text files

These tests cover WEB-005, WEB-007–008, ART-010 and DEV-001–008.

The `signed-out-text` website fixture used a fresh profile and a real Brave window in the isolated Ubuntu guest. The page had no upload control, no file links and no external route. The first attempt stopped at an unnamed Chromium accessibility node for `<pre><code>`. The adapter now recognizes the container only when the next child is a visible nonempty static text node. It still rejects missing text.

- A small repair took 18.23 s. The larger `web_fixture_signed_out_text_only_repair` run took 18.38 s. Two submissions of 1,197 and 1,845 bytes produced two complete replies. The first provided a Makefile and notes. Make exited 2. The second changed only the notes. Make exited 0. The approved and exported notes matched all 20,418 bytes including multilingual text, quotes, tabs, ampersands and literal markup. A separate signed-out ZIP and patch regression still passed in 44.96 s.
- Cancelling after submission, reopening the SQLite store and inspecting initially recognized the completed response but failed to retain the proposed files. The original approval refers to the cancelled execution. Checking that ID instead of the later observation's ID fixed recovery. The larger `web_fixture_signed_out_reconcile_text_without_resending` run took 10.33 s with one POST of 1,089 bytes. The project charged the archive once and required **Inspect changes**. Another inspection created no artifact and charged nothing.
- Local tests rejected malformed, mismatched, mixed or oversized replies, duplicate names, unsafe paths, escaped credentials and external instructions. The old signed-out prompt format is included in replay checks. A live ChatGPT text bundle is unverified.

### Signed-out page check

Under a separate approval the disposable Ubuntu guest started Brave 159.1.101.66 in a fresh profile as the unprivileged tester. The production website helper opened `https://chatgpt.com/` once. Two accessibility inspections returned `ambiguous`, then `sign_in`. Both reported `matched=false`, `can_send=false` and `activated=false`. The open step activated a window. No editor was filled, no file attached and no prompt submitted.

The isolated uplink allowed TCP 443 to the resolved ChatGPT and static asset addresses only. The 70-second lease was revoked after 3.827 seconds, including the time to install and remove it. The helper reported `timed-deny` and the private network namespace had no default route after detaching the uplink. The browser was closed and the guest overlay discarded.

### Live submission without an account

The initial account-mode private network window was closed early at the operator's request. No automated observation, input or credential handling occurred during that window. The guest was discarded. A fresh disposable guest used a separate signed-out profile with a site-specific egress filter and a timed firewall lease. Access was closed after each attempt. The first check stopped on an unrecognized composer, with no submission. Brave exposed the label *Chat with ChatGPT* on an empty editor with the placeholder *Ask ChatGPT*. With networking off the updated helper entered an 85-byte multiline draft, verified it, identified **Send message** and closed the browser without submitting.

At 16:03 UTC the final approved window sent one synthetic project prompt with no attachments in a fresh profile. The site navigated to a temporary address outside the account URL allowlist. The controller recorded uncertainty and revoked the lease. The run ended in 6.47 s. The firewall reported `timed-deny` and the private namespace had no default route. No retry occurred. On the still-open disconnected page the updated production helper reconciled the submitted prompt. It matched the 1,568-byte message exactly, detected generation in progress, returned only a fingerprint of the temporary address and activated no control. A completed response, download, second turn and account access were **not verified on the live service**.

## Artifacts and changes

| Case | Evidence and qualification |
| --- | --- |
| ART-001, ART-010 | **Fixture.** Distinct filenames, sizes, timestamps and SHA-256 records for downloads from two answers. Guest read-back is checked against the receipt. |
| ART-002–004 | **Local and guest.** A controlled transfer stalled halfway through a ZIP. Cancellation left no staged artifact. A new approved inspection recovered the completed transfer without another click. Truncated archives, bad signatures, unexpected links, unsafe inbox entries and unsupported formats were refused. |
| ART-005–007 | **Local.** Reject traversal, absolute paths, duplicate or conflicting names, links, device modes, excessive size and count. |
| ART-008–009 | **Local.** A candidate is separate from the active tree. Replacement requires a reviewed removal list. Known secret patterns, nested archives and compiled payloads are refused. Relevance still requires human review. |
| PAT-001–003 | **Guest and local.** Exact hunk checks and guest Git dry run. An altered base fails without changing the original. Changes use immutable local tree IDs. No Git commit is fabricated. |
| PAT-004–005 | **Local.** Overlay preserves unrelated paths. Explicit replacement compares the full tree and preserves the original checkpoint. A downloaded archive defaults to the safer overlay interpretation. |
| PAT-006–007 | **Local.** Escapes, scope mismatches, context conflicts and concurrent host changes are refused. |
| PAT-008–010 | **Local and fixture.** Reviewed restore, chained changes, preserved event history, base comparison and duplicate rejection after restart. |

## Engineering

The packaged Linux guest agent also passed the Make failure, Git dry run, correction, visible preview and ZIP export loop in 7.88 seconds. The command takeover test finished in 1.81 seconds. These runs used the unprivileged account in a network-isolated Ubuntu snapshot.

In `dev_006_dev_018_guest_locked_build` the same packaged helper ran a self-contained Rust 2021 project. The host completed the exercise in 5.92 seconds. Cargo fetch took 128 ms, rustfmt 102 ms, Clippy 330 ms, build 764 ms, test 531 ms and run 52 ms. Every guest receipt named the approved recipe in order, recorded a zero exit and had no truncated output. The lockfile digest was unchanged. Tests checked the offline setting and absence of the user's home inside the sandbox. The controller also read back the generated text file. The guest used Cargo and rustc 1.75.0, rustfmt 1.7.0 and Clippy 0.1.75. The counting firewall recorded one grant and ended disabled. There was no external route.

| Case | Evidence and qualification |
| --- | --- |
| DEV-001, DEV-005 | **Fixture.** The project begins with no files. A downloaded archive and the later change are inspected, reviewed and installed into the private tree. |
| DEV-002, DEV-015 | **Local.** Repository instructions are surfaced. Read-only comparison with Git's scoped index was checked against SHA-1 and SHA-256 repositories using index versions 2 and 4, packed refs, staged, unstaged, missing and untracked files. A racing edit invalidated transfer. |
| DEV-003 | **Fixture.** The portfolio task sent a supplied brief and one PNG with the reviewed SHA-256. A second private attachment stayed local. The downloaded three-file archive built inside the guest and all four objective conditions passed. Live website behavior remains unverified. |
| DEV-004, DEV-006 | **Guest.** Make test, Rust formatting, Clippy, build, test and run, and npm lint, test and build with captured outputs. Exact recipes are bounded. Some combinations of toolchains remain untested. |
| DEV-007–008 | **Fixture.** The failed Make step feeds a same-conversation correction. A repeated identical repair is blocked while the new failure evidence remains inspectable. |
| DEV-009 | **Guest.** Verify visible text with screenshot identity. Five consecutive patch and preview cycles returned to 17 user threads each time without leaving a new browser or profile. A second guest test repeated the preview alone five times in 7.69 s. No automatic judgment of overall design quality. OCR can miss labels. |
| DEV-010 | **Local and guest.** Findings distinguish passing, failing and unverified criteria. Output alone cannot certify the visual acceptance condition. |
| DEV-011–012 | **Local and guest.** Spent attempts survive retries. A command timeout was observed at about one second. Captured output, elapsed time, candidate count and bytes have explicit caps. |
| DEV-013 | **Guest.** Takeover paused an in-flight Make test after it recorded the first step. Cancellation preserved its receipt, charged the attempt and left the project paused. The command did not run twice. |
| DEV-014 | **Review.** No commit, push, publish or deploy recipe. Project commands execute only in the guest. |
| DEV-016–017 | **Local and fixture.** Reopen prior tasks, evidence and checkpoints. An assistant success claim did not override a failed command. |
| DEV-018 | **Guest.** Locked Cargo fetch, frozen build, test and run, plus npm lint, test, build and preview. Both package managers passed empty-cache, isolated-mirror and [public download checks](#reusing-guest-packages--loc-001-and-dev-018). The two live installs were explicitly approved and used the guest runner. |
| DEV-019 | **Local.** Credential and sensitive filename cases rejected or redacted. These heuristics cannot detect every secret. |
| DEV-020 | **Local and guest.** Source ZIP, readable report, ordered JSON, full export, evidence and separately authorized transfer. Generated output remains distinct from the checkpoint. |


## Local inference and speech

| Case | Evidence and qualification |
| --- | --- |
| LOC-001–002, MOD-014–015 | **Local and guest.** Offline network namespaces for text, image and speech probes. The project mode, guest availability, local model and chosen destination are visible. A blocked guest cannot produce an external claim. |
| LOC-003, MOD-007 | **Partial.** Gemma read both changed station names and the button from [two fresh guest screenshots](V2_MODEL_TRIALS.md#guest-preview-with-gemma). It missed two of eight separate grounding questions. Screenshot descriptions are advisory. The independent visible-label check remains authoritative. |
| LOC-004–005, MOD-001, MOD-013 | **Local.** Verify pinned hashes and measured headroom. Five [low-memory checks](V2_MODEL_TRIALS.md#busy-gpu-check--loc-004) rejected a simulated busy GPU before either model file was opened. A residency lease prevents a second primary model while the first or a stream is alive. In 15 repeated Linux process tests a second CUDA reservation was refused while a test child held the first, then succeeded after SIGKILL. Symlinks and a different owner were refused. Those tests isolate reservation behavior. A separate [hardware trial](V2_MODEL_TRIALS.md#releasing-and-reloading-gemma--loc-004-and-mod-013) loaded, used and released the real model and projector five times in one process. A longer run repeated this for 12 cycles in 149.02 s, with 5,201 MiB VRAM free after the last release. Candidate trials ran sequentially. |
| LOC-006–008, MOD-010–012 | **Partial.** Tested offline VAD, recognition, draft review and US English playback. All 27 original and padded recordings passed the trimming check and all 66 synthetic noise controls were rejected. Both recognizers recovered the complete, failed and incomplete result messages. Both had 29 word errors on the 235-word Indian English set. Hindi word error rates and human voice intelligibility remain blockers to broad support. |
| MOD-002–006 | **Local.** Qwen loaded and passed two native tool cases. It failed two of three CPU plans and two of five plans in the structured GPU comparison. The expanded CUDA suite matched 15/19 shared prompts for Qwen and 10/19 for Gemma. Neither met the eight-task planning gate. A further [guided comparison](V2_MODEL_TRIALS.md#guided-role-trials--mod-002009) scored Qwen at 5/12 schedules and Gemma at 2/12. Gemma passed the three short instruction tasks. The fixed refusal test recorded both compliance and refusal. |
| MOD-008–009, MOD-016 | **Local.** DeepSeek loaded but failed the specialist quality gate, including all six cases with constrained numeric responses. A separate unconstrained trial passed two of six. No specialist dispatch path. The proposal schema and Rust authorization token do not depend on a model's preference. |

## Optional private tasks

| Case | Evidence and qualification |
| --- | --- |
| EXT-001–003 | **Local.** Import a text or structured profile, confirm or correct facts, search supplied job listings and report missing qualifications. Unverified claims are excluded. No broad job crawler or PDF fact extraction. |
| EXT-004 | **Fixture.** Inspect a synthetic employer, role and location, then verify the approved name, email and résumé through the visible form. Fill and final submission require separate decisions. |
| EXT-005–006 | **Fixture and local.** A test recipient must match both name and number. Recheck the message and target at submission. No live recipient was contacted. |
| EXT-007 | **Local.** The submission reservation survives a restart and blocks repeats from another project. Uncertain results require inspection. Live delivery receipts were not tested. |

## Persistence and isolation

| Case | Evidence and qualification |
| --- | --- |
| SYS-001–002 | **Local.** Reopen a pending decision, reject stale revisions, verify the committed state and advance to a new objective. The packaged application also survived SIGKILL during review of a real uploaded file. The restarted app issued a new browser token and displayed the original decision. Approval created a separate verification review with a distinct ID. Approving the second step reached Review delivery. This checks abrupt process failure, with no simulation of system-wide memory exhaustion. |
| SYS-003 | **Local.** After a successful patch, read back the repaired file from the proposed tree. Test both an orderly shutdown without a final commit and SIGKILL of an isolated controller with SQLite open. In both cases the restart checked the original checkpoint bytes and history, marked the interrupted change as unapplied, recorded the interruption and rejected the old approval. |
| SYS-004 | **Guest.** Killed a child controller with SIGKILL after a real Make command recorded its first line. The restarted service refused another check while the outcome was unknown. It recovered the original receipt and charged one command. The guest ledger showed one start and one finish. An earlier test withheld the completed result before committing it. Neither reported verified acceptance. |
| SYS-005 | **Fixture.** While a response was generating, closed Brave in the isolated guest. `web_fixture_reopen_known_chat_after_browser_exit` confirmed the window was missing before the restarted app reopened the approved URL. The guest matched the original visible prompt, then collected the file after a fresh review. One submission, one ZIP request. Read-only inspection matched the visible turn without a guest receipt directory and refused a different digest. In `web_fixture_uncommitted_download_recovers_without_second_click`, withholding the final host write still led back to the original run after restart. The site served the ZIP once and the recovered SHA-256 matched. |
| SYS-006 | **Local.** Database, overlay and QMP ownership checks prevent concurrent mutation. Repeated parallel VM tests covered inherited descriptor races. |
| SYS-007 | **Local and fixture.** Revision-ordered approvals, outcomes, tree and artifact identities. A claim is distinct from command results and independent observations. |
| SYS-008 | **Local.** Common secret redaction, review scope, protected fields, private guest lock, loopback origin, form token, cookie and stale-request cases. No exhaustive secret detector is claimed. |
| SYS-009 | **Local.** Real packets inside isolated namespaces. Denied before grant, allowed to a test peer while leased, blocked to the host and a private destination, denied after expiry and after explicit revocation. The project probe rejected unbounded forwarding and distinguished lease approval, expiry and revocation. The helper tests also rejected a timeout, an unclosed output stream, extra bytes and a wrong acknowledgement. No change to the host firewall. |
| SYS-010 | **Guest and fixture.** Interrupted a command during execution, a website turn after submission and a partial ZIP transfer. In four more trials `sys_010_cancel_patch_before_commit_and_reopen` interrupted patch staging after the durable claim. Reopening preserved the previous checkpoint, refused the old approval and required a new review. Cancellation does not reverse a side effect that has already happened. |
| SYS-011 | **Local and guest.** A 1 MiB test tmpfs reached ENOSPC during storage. The previous private checkpoint survived and partial writes were cleaned. In `sys_011_guest_build_enospc_preserves_checkpoint_after_restart`, the packaged Ubuntu helper ran Make in its private 128 MiB tmpfs. A second 70 MiB write hit ENOSPC. Make exited 2 in 277 ms and the next command was skipped. After restart the failure, one charged command and all original checkpoints remained. The exported files byte-matched the input. The host filesystem was never filled. |
| SYS-012 | **Local.** Scoped report and archive export, verified referenced blobs, separate treatment of private information and selected deletion. A failed database mutation retains the vault. Cleanup after committed removal resumes on startup. |

## Control Room checks

The guest internet indicator reflects the current in-memory access request. It never checks host Wi-Fi or opens an external connection to render status. At eight sizes between 320 × 640 and 1,920 × 1,080, system status, account selection, signed-out Handoff and review passed 32 keyboard, overflow and axe-core checks. Escape restored focus and preserved the project draft. The new account form, attachment selection and review changes passed another 24 scans. The browser verified the exact reviewed text and one of two selected attachments. Changing the selection replaced the old attachment and instructions. A separate read-only inspection excluded the draft text. Sending remained disabled without a guest. Rust rendering tests cover setup required, idle, requested, private access and time limits.

For DEV-001, DEV-015, PAT-001 and PAT-005 the file editor passed a loopback browser flow without a VM or model. Create, review, approve, run checks, edit the same file, repeat, then cancel another edit. Literal markup, a leading blank line, a tab, an ampersand and multilingual text survived. Each of the create and edit views passed an axe-core scan and overflow checks at nine sizes from 320 × 640 to 1,920 × 1,080. At 1,280 × 720 the title and review button fit together. Tests also covered CRLF conversion, binary and mixed-ending rejection, path scope, secret filtering, stale decisions and a second file with the same content.

A later 30-view Chromium audit covered local, expanded history, signed-out intake, account handoff and the approval preview at widths of 320, 390, 768, 1,024, 1,280 and 1,440 px. The configured axe checks and width assertions reported zero issues. The form also created a signed-out project, reused its profile across objectives, started a fresh chat, then switched to an account without carrying hidden values between modes.

The revised Handoff put the active request and replies in the wide column and collapsed the full brief behind a preview. Chromium and axe-core exercised the local form, expanded evidence, web form and pending website review at 320, 390, 768, 1,024, 1,280 and 1,440 px. All 24 scans returned no automated violations or horizontal overflow. The preview matched the downloaded brief byte for byte. With no guest the approval button was disabled. These automated checks do not cover a full screen reader review.

The offline command picker and website handoff passed ten additional Chromium and axe-core checks across 320, 390, 800, 1,280 and 1,440 px. Setup opened by keyboard, Escape returned focus and the form retained the draft. The collapsed selector indicated a dependency or command choice. Seven further review checks found no automated violations. Sending stayed disabled with no guest, rejection stayed available, and a file-only review enabled **Run checks**. Rust tests check the ready and expired alternatives, exact UTC deadline display, one copy of the reviewed prompt and the original command identifiers and order.

In a separate X11 session, a second process held the test port. The native shell displayed the port conflict without making a single connection to that process. Releasing the port and choosing Retry opened the Projects intake. The corrected path binds the listener before navigation and holds early progress events until the splash can display them. A separate Chromium session opened the ordinary entry page without project data or a form token. The local launch redirect ignored a supplied external target and ended at `/projects`. Automated accessibility checks found no violations on either entry or intake at widths 320, 390, 800 and 1,440 pixels.

The preview used Chromium with an isolated SQLite project store and no registered live VM or external account. Layout checks covered the console, project intake and an existing project at 20 viewport sizes from 320 to 1,800 CSS pixels. No horizontal page overflow was detected. The system panel was opened with Enter at six widths, Tab reached its close control and Escape returned focus to the trigger.

The revised intake form passed 27 additional scans at nine sizes, covering the initial view, Examples and expanded context. Opening Examples with Enter, focusing Close with Tab and pressing Escape returned focus and preserved the draft. The full acceptance hint cleared the sticky footer by 25 pixels at 1,280 × 720. Closing and reopening the optional panel retained the private context. A rejected 33-line brief retained all checks, a leading blank line, multilingual text, HTML delimiters and literal entity references without creating markup. A second brief reported an invalid website URL. Switching to Local discarded the inactive web fields and created a project with no account or URL.

An imported 14-file project failed its second check. An overlay changed four paths, adding four lines and removing two. Both criteria then passed. The file list matched the accented path with a case-insensitive query, preserved an ampersand in the selected name, found no match for a literal wildcard-like query and returned all 15 files on Clear. The diff index linked to the requested file. Both historical comparisons were accessible by number. Ten scans of file and comparison views at five widths found no automated violations or page overflow.

The run selector, Older and Newer navigated between actual saved results. A 64 KiB change to an unselected report left the rendered checks page unchanged. Historical evidence omitted the current audio playback control.

A local Kokoro synthesis appeared in Chromium after 3.98 seconds. Muted playback reached 2.73 seconds of 2.73. The WAV route returned 131,072 bytes. An older revision returned HTTP 409 and a bad form token returned HTTP 403. The no-store page for the player alone permitted inline audio. The native Wry window in an isolated X11 session ran the same speech exercise, advanced the muted playback timer and returned to Checks. These tests exercise the controls and decoder. They do not evaluate the sound through physical speakers.

A separate UI fixture attached a 1,366 × 768 test PNG to a copy of a project record. Chromium preserved the original image dimensions at all 20 viewport sizes. Enter opened the viewer, Tab reached Close and the scroll region, and Escape returned focus to the thumbnail. The viewer and the audio player each passed automated accessibility scans at 1,440, 390 and 320 pixels.

Axe-core 4.14.1 reported zero automated violations across 16 views each at 1,440 × 900 and 390 × 780, including expanded forms, comparison and history, current and earlier checks, delivery, a private application draft and a web handoff. The setup panel was checked separately at 1,440, 390 and 320 pixels. This does not constitute a full accessibility conformance assessment. Screen reader use and the full matrix of native window interactions still need human review.

The local task exercise created a brief, imported text, reviewed the change and its checks, read the evidence and verified a staged host transfer. Additional exercises changed an attachment on a pending disclosure, corrected a profile fact and tested speech input and a local result recording. No form was submitted to a remote website by these UI checks.


### Opening Projects after a failed VM start

A disposable native profile deliberately supplied an invalid SSH runtime path. The splash showed the configuration error, Retry reproduced it and **Open Projects without guest** reached the project intake screen. The health endpoint reported `vm_ready=false` with zero active tasks. The empty overlay stayed untouched. The recovery choice is limited to the VM boot stages. A configuration validation, database or listener failure still stops the launch. The explicit `--no-guest` launch retains the database lock and skips the overlay lock.

## Navigation and transfer measurements

A disposable SQLite database held 320 projects created through the loopback form. Before limiting recent items each workspace rendered 320 links. A repeat on the same database rendered eight, including the open project. Chromium reported the following decoded HTML sizes, excluding assets. Both pages kept the same objective and control set and gained the directory link.

| Page | Before | With directory | DOM elements before and after |
| --- | ---: | ---: | ---: |
| Intake | 159,429 B | 19,262 B | 2,168 → 301 |
| Open project | 161,701 B | 21,546 B | 2,176 → 309 |

The release builds reproduced the payload and DOM counts. A separate navigation sample used five warmups and 50 visits per route. Median workspace load time varied from 44.6 ms on the older build to 58.6 ms under heavier load, with 95th percentiles of 213.8 and 108.7 ms respectively. The transfer and rendering work decreased. These runs do not establish a uniform improvement in wall time.

Chromium reported 59,007 B for the stylesheet and 1,366 B for the logo at each navigation before revalidation. On six repeat visits it reported 300 B per unchanged asset. Router tests also checked that a matching validator produces a 304 with no body, while project pages remain `no-store`.

The directory test searched by name and ID, matched case variants of *Köln* and literal `%_`, escaped a script-like search, followed Previous and Next without duplicate rows and opened a project outside the eight recent entries. It reached the last of 16 pages. The same 20 widths covered the directory, a long name and no results. Five additional Axe scans found no automated violations. Native WebKitGTK also searched the directory, opened a project, exported a private ZIP and opened a full-size screenshot. Escape restored Checks. The two ZIPs saved before and after the navigation logging change were byte-identical.

The status filter test used a copy with 319 ready projects and one pending change. It selected a 106-project subset, preserved both filters on page two, changed to a zero-match group, cleared both fields, reopened the pending review and matched its ID to the directory after a restart. At 320, 390, 741, 768, 970, 1,024, 1,280 and 1,440 pixels, all four states passed the automated Axe and horizontal overflow checks. At 320 pixels both project navigation links fit on one row. At 741 pixels the keyboard could reach the eighth recent item and bring it into view. These 32 checks do not replace manual assistive technology testing.

On a separate synthetic project with 21 local suggestions and 19 website turns, Chromium measured 270,572 B of HTML and 536 DOM elements before batching. With five records per channel the initial page held 26,638 B and 413 elements, including the new performance summaries. The test visited all 40 entries exactly once in descending order, kept the other position while paging and checked expanded settings at widths 320, 390, 800 and 1,440. No page overflow or automated accessibility violations were observed. This comparison measures rendering and transfer. SQLite still reads the full project record.

A separate development-build probe hashed the same 2 MiB buffer eight times through both the workspace and guest transfer implementations and compared every pair. The original measurement took 1,064,651 µs. Sharing the optimized SHA-256 implementation took 15,987 µs. This single local measurement covers hashing alone.

The FR-011 scope comparison enumerated patterns of length zero through six over `a b ? * /` and valid nonempty relative names of length at most five over `a b /`. Of 2,695,278 combinations, 10,836 partial-component inclusion matches were removed. No previously denied inclusion became an allow and all exclusion decisions matched. A separate optimized Rust probe compared ten patterns against 256 paths 300 times. The median of three runs fell from 207,184 µs to 58,501 µs for the same 76,800 intended matches. This measures only the matcher. A real directory test confirmed that a disjoint directory was skipped, while a request covering that directory still rejected its symlink.

With the revised two-column layout and expandable conversation details, the same fixture produced 29,289 B, 89.2% below the unbatched build. Opening older browser turns, then older local advice, then newer browser turns kept the independent cursors intact. The two expanded website states had no detected overflow or axe-core violations at six widths from 320 to 1,440 px.

## Startup recovery · SYS-001, SYS-002 and SYS-005

A second copy of the 320-project database held idle work with no pending reviews, private sessions or interrupted operations. Migration 0007 built a partial index on those conditions. The first runtime initialization with migration took 11 ms on the release build and 27 ms on the development build. Both databases retained all 320 project IDs. A SQLite query plan check showed the recovery lookup scanning the new partial index.

For the repeat comparison, each binary had a warmup. The test alternated the two versions and reversed the order on the next visit. It launched the application in a private network namespace, confirmed that Projects responded and shut down cleanly each time. Values below are the app's own `total_runtime_init_ms` field over 16 starts per binary. They exclude UI rendering and guest or model startup.

| Build | Prior median and range | With recovery lookup |
| --- | ---: | ---: |
| CPU release | 28.5 ms (21–60) | 2 ms (2–6) |
| Development | 103.5 ms (77–161) | 6 ms (5–11) |

The timing is specific to an idle database. Projects with active claims, outstanding reviews or a private session still load their full record. Storage tests included an older record with a missing marker and one with a non-Boolean marker. Both were selected for full validation. The interrupted-send test restarted a second time after the claim had cleared. The guest desktop remained private without a new revision or submission. Only releasing the browser removed the record from the recovery set. The tests are `recovery_lookup_includes_private_reviews_claims_and_legacy_rows` and `web_008_sys_005_interrupted_send_survives_manual_reconciliation`.

## Linux packaging

The CPU archive passed the installation and local project restart checks on Ubuntu 26.04.1. The first build linked against a newer `log10f` symbol. The package now supports a separate link directory. A build using the Ubuntu 24.04 math library met the glibc 2.39 ceiling on all four executables. A separate run verified the Ubuntu 24.04 loader, C, math and GCC libraries in the running process. It created a project via a browser session on loopback, stopped and read the same project after restarting. These checks do not replace a complete installation test on another physical machine.

The portable setup test created a preview beside a same-version release in a temporary home. The provisioning disc contained the preview's public key and the matching guest helper. The test found different private identities, validated the overlay backing path and refused a linked state directory or a second guest attachment. Hash checks confirmed the release launcher, profile, key, host pin, overlay, provisioning ISO and preview configuration were unchanged. A separate offline run linked the eight verified model files and rejected an unrelated replacement.

## Reusing guest packages · LOC-001 and DEV-018

The isolated desktop ran `loc_001_guest_cached_registries` with small, pre-populated package inputs. It made a separate cache snapshot per manager, restored the snapshot into a new build home, installed without sharing guest networking and ran a test using the dependency. Both original lockfiles matched after each step. The npm fixture included a failing lifecycle hook, which never ran.

| Guest toolchain | Test dependency | Cache files and bytes | Offline install | Test |
| --- | --- | ---: | ---: | ---: |
| Cargo and rustc 1.75.0 | `itoa` 1.0.19 | 6 files, 52,586 bytes | 179 ms | 784 ms |
| npm 11.19.1 and Node 24.22.2 | `is-number` 7.0.0 | 4 files, 41,282 bytes | 517 ms | 151 ms |

The [cold-install probe](../crates/rusted-vm/src/bin/guest/registry_trial.rs) started with empty build homes, served the two pinned archives through a guest-loopback test mirror and verified exactly one request per resource. After dropping the listener, it restored just the package snapshots into two more build homes and reran the locked installs and tests without shared networking. All lockfiles remained identical. The failing npm preinstall hook was not invoked.

| Input | First install | Captured downloads | Offline install | Offline test |
| --- | ---: | ---: | ---: | ---: |
| `itoa` 1.0.19 | 104 ms | 3 files, 16,228 bytes | 78 ms | 710 ms |
| `is-number` 7.0.0 | 408 ms | 2 files, 4,242 bytes | 378 ms | 152 ms |

The mirror uses a minimal static index and test-only registry selection.

### Approved public downloads

On 28 December 2026, a separate test used the packaged guest agent over pinned SSH and the unmodified registry recipes. Only the two synthetic projects above were staged. Every build home started empty. The Ubuntu guest had temporary name mappings for the public registry hosts, with normal HTTPS verification. A second packet filter restricted egress to the test account, the two resolved IPv4 destinations and TCP port 443. External DNS was disabled.

| Input | Public install | Snapshot | Disconnected install | Offline test |
| --- | ---: | ---: | ---: | ---: |
| `itoa` 1.0.19 | 706 ms | 3 files, 26,293 bytes | 103 ms | 1,186 ms |
| `is-number` 7.0.0 | 530 ms | 2 files, 4,404 bytes | 378 ms | 126 ms |

The operator invoked the project helper inside a private host network namespace. Each 42-second lease was revoked in under 1.1 seconds. Both returned to `timed-deny` before checking any cache. After removing the temporary uplink and confirming the absence of a default route, the guest reinstalled from the receipts in two more clean directories. The outbound HTTPS packet count stayed at 50. Both archive hashes matched, all manifests and lockfiles were unchanged and the npm install skipped its failing lifecycle hook. The Rust test exercised `itoa` and both tests checked the offline environment and absence of the test account's home inside the sandbox. This exercise covered the guest protocol and firewall helper separately from the app's approval tests. It did not install a persistent host firewall or test live DNS.

Separate policy and cache tests denied networking for offline choices and blocked changed approval IDs, mismatched package inputs, altered bytes, links, oversized entries, cancellation and shadowing a pre-existing home. A completed online check may lack a reusable cache, for instance if no packages are downloaded. The guest package cache is separate from the host vault. It is lost when an ephemeral guest is discarded.
