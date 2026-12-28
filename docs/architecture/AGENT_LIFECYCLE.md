# RUSTED AI — Agent Lifecycle and State Machine

**Purpose:** Define the only valid task lifecycle.  
**Owner:** `rusted-agent` crate

## 1. Lifecycle principle

A task is a controlled state machine, not an unbounded model/tool loop. Every transition is validated in Rust. The model cannot change the task state directly.

```mermaid
stateDiagram-v2
    [*] --> Queued
    Queued --> Understanding
    Understanding --> Planning
    Planning --> Validating
    Validating --> AwaitingApproval: approval required
    Validating --> Executing: authorized
    Validating --> Blocked: denied or missing capability
    AwaitingApproval --> Executing: approved
    AwaitingApproval --> Blocked: policy or grant invalidated
    AwaitingApproval --> Failed: approval/audit persistence failure
    AwaitingApproval --> Cancelled: rejected/cancelled
    AwaitingApproval --> TimedOut: approval deadline reached
    Executing --> Observing
    Executing --> Recovering: retryable failure
    Executing --> Failed: terminal failure
    Observing --> Verifying
    Observing --> Recovering: retryable observation failure
    Observing --> Failed: terminal failure
    Verifying --> Planning: objective not complete; more steps
    Verifying --> Recovering: bounded recovery needed
    Verifying --> Completed: all acceptance conditions met
    Verifying --> PartiallyCompleted: some conditions met; cannot continue
    Verifying --> Blocked: missing capability or policy denial
    Verifying --> Failed: objective failed
    Recovering --> Validating: bounded retry revalidation
    Recovering --> Planning: bounded recovery succeeded
    Recovering --> Blocked: recovery blocked by policy
    Recovering --> Failed: retries exhausted
    Queued --> Cancelled
    Understanding --> Cancelled
    Planning --> Cancelled
    Completed --> [*]
    PartiallyCompleted --> [*]
    Failed --> [*]
    Blocked --> [*]
    Cancelled --> [*]
    TimedOut --> [*]
```

## 2. State definitions

| State | Meaning | Allowed next states |
|---|---|---|
| `Queued` | Task accepted and waiting for an execution slot. | Understanding, Cancelled, TimedOut |
| `Understanding` | Interpret goal, constraints, and completion conditions. | Planning, Blocked, Failed, Cancelled, TimedOut |
| `Planning` | Produce or revise a bounded plan. | Validating, Completed, PartiallyCompleted, Blocked, Failed, Cancelled, TimedOut |
| `Validating` | Validate step schema, capabilities, policy, and resource limits. | Executing, AwaitingApproval, Blocked, Failed, Cancelled, TimedOut |
| `AwaitingApproval` | A human decision is required before the protected action. | Executing, Blocked, Failed, Cancelled, TimedOut |
| `Executing` | One authorized tool action is running. | Observing, Recovering, Failed, Cancelled, TimedOut |
| `Observing` | Collect tool result and current guest state. | Verifying, Recovering, Failed, Cancelled, TimedOut |
| `Verifying` | Compare observed state with the step/task completion conditions. | Planning, Completed, PartiallyCompleted, Recovering, Blocked, Failed, Cancelled, TimedOut |
| `Recovering` | Perform a bounded, policy-approved recovery action. | Validating, Planning, Blocked, Failed, Cancelled, TimedOut |
| `Completed` | All task acceptance conditions are evidenced. | Terminal |
| `PartiallyCompleted` | Some work succeeded; remaining work is impossible, denied, or abandoned. | Terminal |
| `Blocked` | Policy or missing capability prevents safe continuation. | Terminal; resubmission creates a new task |
| `Failed` | Task cannot proceed due to an unrecoverable error. | Terminal |
| `Cancelled` | User or shutdown cancelled the task. | Terminal |
| `TimedOut` | Required approval was not received before its deadline. | Terminal |

Terminal states are immutable. Resuming a terminal task creates a new task linked to the prior task ID; it does not rewrite history.

## 3. Plan and step contract

A plan must include:

- Stable task and plan IDs.
- Ordered steps with stable step IDs.
- Step objective and expected result.
- Tool name and typed arguments, where applicable.
- Required capabilities.
- Risk tier and approval requirement.
- Deadline and retry policy.
- Observable completion condition.
- Dependencies on preceding steps.

The model may propose a plan. Rust validates size limits, references, tool availability, permissions, and step dependencies before execution.

## 4. Execution loop

For each step:

1. Validate the step schema and dependencies.
2. Derive required capability and risk tier from the tool and arguments in Rust.
3. Ask the policy engine to authorize the step.
4. If approval is required, pause in `AwaitingApproval` and record the request.
5. Dispatch only an authorized typed request.
6. Enforce deadline, output-size, and resource limits.
7. Record the structured tool result.
8. Capture a new observation when the action can change guest state.
9. Evaluate the completion condition.
10. Continue, recover, or terminate according to deterministic rules.

## 5. Retry and recovery rules

- Retry only errors explicitly classified as transient and only when the action is idempotent.
- Maximum automatic retry count is **2 per step**, with bounded backoff. This value is a fixed initial policy, not model-controlled.
- Never automatically retry deletion, package installation, upload, message sending, account changes, or other non-idempotent/external-side-effect operations.
- A retry must revalidate current state and permissions.
- If an action may have succeeded but the result is uncertain, observe first; do not blindly repeat.
- Recovery must not escalate permissions or invent new tools.
- Exhausted recovery transitions to `Failed` or `PartiallyCompleted` with evidence.

## 6. Timeouts and cancellation

- Every task, model call, tool call, and approval request has an explicit deadline.
- User cancellation is propagated to model generation and tools where supported.
- A task cancellation does not guarantee an external side effect has been reversed. Record the last known state and any uncertain operation.
- On application shutdown, persist state before stopping workers. In-flight external actions are marked interrupted/unknown, not successful.

## 7. Verification semantics

Tool success and task success are different:

- **Tool success:** the adapter completed its operation according to its own contract.
- **Step verified:** the observed system state satisfies the step's completion condition.
- **Task completed:** all required task acceptance conditions are verified.

When a step cannot be observed, mark it unverified and do not claim task completion. The model's statement that an action succeeded is not evidence by itself.

After GUI input, the executor allows the guest up to 600 ms to redraw before capture, capped at one third of the cancellable observation deadline. An explicit GUI wait already supplies its own delay. An animation or network request may take longer. Inspect the resulting frame and observe again if the target is still loading. Only the newest screenshot stays in the inference context. Earlier frames remain available as task artifacts.

Visual browser search requires a nonempty screenshot within the capture limit. If capture fails after navigation, the search outcome is unknown. Candidate counts come from structured searches only. A visual search requires inspection of the actual pixels, and a successful capture alone establishes neither the number of matches nor the subject of a photograph.

The orchestrator audits a response that ends at the token limit or with a generation error and fails the task before dispatching any proposals from that response. Inspect the last recorded state before starting a follow-up task.

### Desktop checks

An explicit sentence such as `Type exactly "Sample text" once.` supplies an independent check on a GUI task. The orchestrator requires a successful `guest_gui_type` dispatch with the matching literal for each such sentence before accepting a final response. The parser recognizes this capitalization, straight double quotes, and an optional `once` at a sentence or line boundary. It never generates or retries input. A matching dispatch still requires visual verification of placement and independent verification of a saved file.

For a separate read-only question, start a task with `Inspect guest screenshot only. ` followed by the question. The only allowed proposal is one `guest_screenshot` call through normal policy and dispatch. The answer request contains the image and question with no action tools. Both requests and the screenshot reference stay in the audit trail. This allows a reviewer to withhold the expected answer and remove captions or filenames from view before testing perception. The answer remains a model judgment.

### Photo discovery

A single request such as `Find a photo of three birds on a branch.` activates visual search. The same flow accepts `Find an image of`, `Find a picture of`, `Find a photograph of`, `Search for an image of` or `Search for a photo of` followed by a short description. It uses the ordinary task budget, cancellation, audit, guest browser and network approval path.

1. Gemma proposes the image search query. The browser runs in the guest after authorization. Rust examines the actual screenshot for aligned rows of thumbnails separated by light gutters. Requested colors help rank candidates. Only the first eight candidates in that ranking are inspected.
2. Gemma describes each isolated thumbnail in a separate inference request with no tools, search terms or page captions. If the scene starts with a supported quantity, the first number in the description must agree. A second visual comparison checks the scene against the request. A rejection advances to the next candidate without clicking.
3. For an accepted candidate the app computes the center of the detected rectangle. Gemma must propose a left click there. Rust checks its arguments before the ordinary policy and guest dispatch path. The new screenshot must contain a dark preview panel with a photograph that matches the selected pixels after scaling or center cropping.
4. The app stores the preview crop alongside the desktop screenshot. Gemma describes that crop without the query or its earlier assessment. The preview must also pass a separate visual comparison against the requested scene. For an explicit count of one, an initial singular article is acceptable if the description contains no other number. A contradictory count or negative visual comparison rejects that preview. Before trying another result, the controller must uniquely relocate an untried thumbnail above the preview in the latest screenshot. It compares pixels and dimensions and discards old coordinates. It opens at most three different previews. Missing frames, unmatched previews and exhausted candidates fail the task. The controller records the decisions and drops temporary internet access at termination.

If navigation or preview rendering is incomplete, the observation phase can wait two seconds and then four seconds for fresh frames. It persists each new frame under the same step. The original browser action runs once. Click bounds come from the latest observed display. If the preview extends to the bottom of a short display, the model can propose one vertical scroll of two wheel steps. Any other action or distance is rejected at this stage. The scroll passes through policy and the new frame must still match the selected thumbnail. Remaining clipping prevents completion.

### Workflow memory

At the start of a photo task the controller checks the installed Brave version. It looks for the most recent verified grid for that version and display in completed tasks. A known row boundary lets the detector skip header rows. The measured first row position, height and horizontal span must each match the stored landmark within four pixels, allowing for thumbnail rounding. The display dimensions must match exactly. Any discrepancy causes a full scan. Missing version information disables reuse. Every thumbnail, click and preview still requires fresh pixels and the usual policy checks.

On success Rust records a versioned `LearningRecorded` audit event with the observed layout, check result, source task and preview artifact ID. The workflow projection excludes all non-completed tasks, including a crash between observation and completion. Only this typed observation can narrow a future grid scan. The isolated photo turns receive no prior answers or free-form memory. General tasks outside the dedicated discovery and desktop flows retain the reviewed skill retrieval path.

This flow inspects the rendered search results. It does not scrape the DOM or open an arbitrary source site. A changed page layout can prevent detection. The pixel comparison checks continuity between views. The semantic match remains a model judgment.

## 8. Required tests

- Every allowed transition succeeds.
- Every unspecified transition is rejected.
- Terminal states cannot transition.
- Approval timeout and rejection are terminal and audited.
- Cancellation propagates and preserves the last known state.
- Retry limit is enforced.
- Non-idempotent actions are never automatically retried.
- Uncertain outcomes trigger observation before any retry.

## Learning a desktop workflow

For an objective naming a guest application, the orchestrator matches a system desktop entry from the guest inventory. The model can propose `guest_app_open` with only that bare ID. The policy requires guest input and observation capabilities. The guest adapter uses a fixed launcher with a single system desktop file and no file or URL parameters. For an objective about the current window, the first tool is a screenshot instead. A change of instructions cancels the pending workflow.

On a successful observation, Rust checks the active X11 window class against the application and samples the client area. The window title is discarded. Before each proposed input it compares the corresponding saved step with the new display dimensions, window size and flags, executable size and modification time, and coarse luminance samples from the header and body. Missing revision information, a clipped window or a mismatch withholds the helper. The current foreground ID is checked again after inference. Standard window state goals also use the window manager flags and the guest's own keyboard bindings.

The model receives at most one checked hint for the current step. It must independently propose one typed input through the existing policy and verification path. Verification uses a fresh screenshot, an observed change after input, and a separate visual judgment. An unexpected application switch or failed observation stops the flow. A failed or interrupted task cannot supply a helper.

For a window-only request, Gemma describes the screen while Rust verifies the requested flags and client dimensions against the display. The controller rechecks the active window after inference. Geometry alone cannot certify a task that also requires work within an application. Input translation preserves printable text and canonicalizes special X11 key names.

For a request ending in a named menu, the controller looks for a row of text groups at the top of the current client. Gemma transcribes the strip without being shown the desired label. The number of labels must agree with the measured regions, and the requested label must be unambiguous. On a later run the stored ordinal narrows transcription to one current label. A changed count or label digest causes a new full-row read. A stored menu reference contains only an ordinal, count and label digest.

The click proposal turn uses the measured point in the tool schema. It follows the visual transcription turn and does not ask the model to estimate the location a second time. Rust independently validates the proposed arguments and checks for changed pixels at the heading and below it. Gemma reads the visible commands from a crop. The controller also requires a mapped X11 menu at the selected heading owned by the same process as the foreground application. Custom menus without this native signal cannot certify a reusable result in this flow.

A completed task can contribute a versioned `app-v1` observation to the same SQLite audit projection used for photo layouts. Lookup is scoped to the actual application class and a digest of the whitespace-normalized objective. The record includes the ordered input types, validated shortcut tokens, per-step preconditions, comparison outcome, source task and final artifact ID. It excludes raw prompts, titles, typed text, paths and click coordinates. The ordinary task audit remains separate. No helper carries permissions or executes on its own.

## Guest file evidence

For an explicit single-file objective in the [acceptance format](../engineering/TESTING_STRATEGY.md#guest-file-acceptance), the orchestrator restricts the model to the read and write schemas. The model chooses each action. Rust checks the target and literal UTF-8 contents before dispatch. This narrow format supplies an expected value independently of the model proposal. General natural-language requests do not have that independent parser.

The application uses confined guest-agent WriteFile and ReadFile operations. Directory transfer stays with workspace staging. A complete write acknowledgement leaves verification pending. A subsequent successful read of the same normalized path must match every byte. Invalid UTF-8, an outstanding write at finalization, or another write to an unverified target cannot establish success. The proof event identifies both calls, the path and the byte count. The model receives its linked tool results before its final answer. For this single-file format screenshots remain artifacts outside the model prompt.

## Browser research and guest documents

### Discovering controls in unfamiliar applications

For a named app, the controller matches the requested name or an unambiguous registered generic name or category in the system and Snap desktop directories. A name outranks a generic role. Personal desktop files and command lines are outside this interface. The launch uses GIO. The focused application must match its observed class before receiving any input.

On an X11 guest with AT-SPI and the Rust `rusted-controls` binary installed, an ordinary desktop task can also choose an enabled control by its exact visible label. The helper looks up the active process on the guest accessibility bus, identifies a single window with the matching title and bounds traversal by time, depth, node count and result count. It skips document contents and virtual data grids. It exposes single-action controls and bounded selectable options in small dialog tables. It can also identify the focused, editable name field of a file chooser. It skips the chooser's file list. For a push button in a frame it can click the live button center after checking the accessible bounds and focus. This keeps blocking dialogs from holding the accessibility callback open. The controller drops ambiguous labels. In the local chart workflow it also withholds consumed handles and unrelated commands. When a blocking dialog has a focused default button and the goal names no alternative, the controller can narrow the choices to that default. The model still proposes the action and the operator still reviews it. The guest resolves the control again after approval and checks focus, process, bus owner, object, role, label and enabled state before invoking the action once. The model receives no executable strings or object paths. If semantic discovery is unavailable, ordinary desktop tasks retain visual input tools.

The audit preserves the original model selection. Rust binds the selected action to the observed window, control handle, source rows or measured rectangle before schema and policy validation. A repeatable workflow keeps a role and label digest in each semantic step. A later run must rediscover the control and match the application revision and visual landmarks before it can suggest a hint. Only a fresh model proposal can request activation.

### Researching a numeric table and saving a chart

When the objective calls for a spreadsheet and a chart, registered handler discovery checks for a graphical spreadsheet application and a MIME type with a supported read-back format. A browser makes a task-approved search. The model chooses among observed public destinations and collects the rendered page. If the first page has no eligible table, the model can select another unused result under the existing navigation budget. A source normally needs to mention the main search term. When a publisher uses different wording for the metric, the controller can also accept a series whose category shares a content word with the goal, query and browser title. Only those matching series remain eligible in that case. The parser looks for consecutive tab-separated rows with distinct literal labels and finite decimal values. It checks thousands separators and preserves units in the heading. When every selected cell has the same single alphabetic unit after whitespace, the parser moves that literal unit to the column heading without converting the values. It skips mixed units, missing headings and inconsistent suffixes. If a browser wraps individual cells onto separate lines and the ordinary parser finds no usable series, it joins only line breaks next to explicit tab separators and checks the row widths again. The model selects an observed series, registered handler and new filename. Approval includes the displayed URL, exact data and destination.

The launch opens the selected desktop entry without a file argument. The application owns the blank workbook and all document serialization. The model can request a literal clipboard paste, choose a control, select a visible dialog option, drag on the grid, fill the filename or accept a reviewed destination. Each requires a fresh decision and approval. The clipboard carries only the validated headings and selected rows as tab-separated text. The source URL remains in the task record. A new workflow identity separates these interactions from historical data-only ODS launches.

The controller binds the document to the process, class and window. It checks same-process transient dialogs, excludes consumed handles and prioritizes labels from the objective. For placement, the controller measures repeating separators on the live image and checks for an empty rectangle beyond the data. When the application returns to the document, the same model inspects the image without tools to assess whether a chart has appeared. Past button labels stay out of the current action list. If a selection is invalid before dispatch, the model can choose again from a numbered version of the same live controls. Only the current observation can resolve a number. No placement, dialog confirmation or input is automatically retried.

The agent must choose a new simple name. The guest fills the focused chooser field with the full workspace path. A separate decision can accept it only after reading back the path and checking again for an existing file or symlink. The file chooser can extend below the display, so the helper uses its focused text entry and default key. Failure to match the saved window, destination or data prevents success.

Read-only validation uses pinned `zip` for ODS, `flate2` for gzip XML and `roxmltree` with bounded input, a node limit and DTDs disabled. The native XML verifier checks the exact literal cells and the series heading, category and value references within the same chart. When the model has placed the chart by dragging, the visual check isolates that rectangle from the surrounding worksheet. The final check uses a fresh image after saving. It must identify a graph type and match at least two category labels without seeing expected answers. An incomplete reading allows one more inspection of the same pixels without tools. Failure then stops further input. The ODS reader accepts GUI tables without a source row and checks any legacy source row against the approval.

### Open web comparisons

For a web comparison and saved summary, the controller discovers installed graphical applications in the guest's system and Snap desktop directories. It reads the main desktop entry, checking ownership, permissions, visibility, category, supported MIME type and launch arguments. It offers HTTPS browsers and plain text editors by qualified desktop ID. A request for an unfamiliar or different browser filters out the default HTTPS handler and aliases of its executable. With no suitable pair the workflow stops. Gemma selects a browser and proposes a topic query. The search adapter encodes the query for DuckDuckGo Lite. Search and each subsequent navigation require individual network approval. The controller extracts complete public HTTPS candidates from the copied results. Snippets do not count as articles. Gemma must choose an observed link. The controller checks the foreground browser window and process and collects topical paragraphs from the newly opened page before accepting it. It limits navigation to six result attempts. Two different publisher labels and distinct excerpts are required. The label check groups subdomains and common country suffixes. It cannot establish editorial independence or detect every syndicated article. Source A and B in the draft correspond to the two requested URLs in the task receipt.

The model selects a registered editor and an unused workspace filename. The executor passes the resolved launcher path and the target as separate arguments to GIO. It never interprets desktop entry commands as shell input. The controller checks the active window, application class, process, title, file argument and destination before typing and saving. It repeats the role and target checks after text approval. The common graphical path permits standard select-all, copy and save chords only in the corresponding states. It requires exact guest read-back allowing a final line feed, plus a blind transcription matching at least five consecutive words in the saved document. This works when the editor scrolls a long line sideways. Editors that require an additional save dialog or do not expose the document argument are unsupported.

Workflow memory records both application names and scopes the intent to the pair of qualified IDs. With a unique pair, the controller checks live window geometry, revision, landmarks and permitted shortcuts before offering a prior shortcut. Graph links reflect the observed browser and editor. Search text, article URLs, prose and filenames are never replayed as actions.

An explicit request for Xedit uses the existing Brave and Xedit path. It measures the text pane and toolbar in the live window tree. Gemma transcribes the rendered buttons without the task or expected labels. Rust restricts proposed clicks to the measured document pane and the identified Save control. It checks Xedit and the document argument before input. Approval binds the filename and paragraph after a separate evidence review. Read-back must match the approved paragraph, allowing one final line feed from the editor. Only the editor client is shown to Gemma for visual verification. The comparison workflow has its own topic-independent identifier. Reuse never supplies queries, destinations, text or fixed click coordinates.

Editor tools are withheld until two excerpts have been collected. Typing additionally requires a chosen document path. For a comparison the draft must attribute separate claims to A and B in that order. Each claim must share at least two distinct content words with its own excerpt. The controller rejects additional sentences, common assertions of consensus and common instructions in place of a claim. The reviewer also checks whether the text is a factual statement. Each attribution gets a separate tool-free model turn containing only the corresponding claim and excerpt. Both must pass on the same draft before an approval can be requested. A new draft resets both checks. These checks can miss errors of interpretation.

For comparison tasks, copied excerpts use straight quotes and hyphens in place of typographic punctuation. The original clipboard evidence stays in the task trace. The comparison accepts a label as the grammatical subject or as a heading followed by a colon. The reviewer sees the corresponding claim in either case. The writer receives the original query word even when matching uses a stem. If the registered editor draft generation returns a missing-tool error, the controller may request another proposal within the same two-retry budget as rejected drafts. This applies only before a proposal is queued. The proposed editor text is never rewritten after generation.

### Single reference research

For a request to research a subject in the browser and save a summary in a text editor, the controller keeps separate evidence for navigation, page selection, a copied article, a new document, typing, saving and reading back the result. Action turns present the objective, observed state and tool catalog to Gemma. Rust checks each proposal against the current evidence. An unavailable operation is removed for that state. The controller never dispatches an alternative on the model's behalf. The model proposes the URL, keys, filename and prose. Rust checks the preconditions before sending a proposal to the ordinary policy and approval path. Rejected drafts and invalid shortcuts can be reconsidered before dispatch. A failed input or an uncertain save stops the task.

The reference adapter accepts direct HTTPS English and Simple English Wikipedia articles with titles present in the objective. It requires a matching page title in the active Brave window. Gemma can request a fresh screenshot for visual reading or use browser input to select and copy the article. For a visual read, the same model transcribes the foreground client without the topic, task, tool list or previous text. A matching subject and sufficient text are required. The clipboard route replaces the guest clipboard and requires a matching heading and paragraph text. The draft context includes at most 1,800 characters of evidence as untrusted data. Lexical checks screen drafts for topical overlap, unsupported numbers, long copied passages and some dropped uncertainty qualifiers. In a separate tool-free turn Gemma compares the proposed paragraph with the article. Only a positive review with no tool proposals can release the exact, still-unexecuted native proposal into the normal validation and approval path. The review cannot authorize execution, change text, choose a path or independently establish truth.

The new-document adapter starts GNU nano directly in its own Xfce terminal with user configuration disabled, restricted mode, soft wrapping and no extra newline. The guest agent supplies its confined working directory. Only unused bare text filenames are eligible. Typing a single printable ASCII paragraph needs approval bound to its path and text. The controller checks the foreground terminal, editor child and unused destination again after approval and before saving. A successful result requires a byte-identical confined file read and a visual subject check on the saved editor frame. The existing host copy-back policy is unchanged.

A completed record uses a workflow digest independent of topic. Hints retain only checked shortcuts and application preconditions. Browser toolbar and editor footer samples, display and client dimensions, window flags and executable metadata are compared before reuse. A mismatch suppresses further hints. The source page, clipboard text, filename and draft stay out of reusable hints. They can appear in the task audit. Both applications link to the workflow in the knowledge graph. A disposable guest restart preserves host SQLite evidence and discards the guest document.

## Persistent projects

The [project workflow](PROJECT_WORKFLOW.md) uses the same task states for a bounded objective on a persistent tree. A committed approval is the dispatch boundary. Valid pending reviews survive restart. In-flight work enters observation and reconciliation. A recovered command receipt can record an exit without satisfying any condition. Only the recorded findings on a matching brief and checkpoint can verify a result.

A proposed change can lead to a check review. A failure can lead to a website repair review. Either review requires a fresh decision. Failure to construct the next review leaves the preceding receipt available. Only an explicit new objective resets limits. Local consultations produce advisory text or one staged file. They have no execution authority.
