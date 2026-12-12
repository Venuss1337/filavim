# FilaVim architecture

This map describes the native editor. Start at the
subsystem responsible for a change, inspect its types and callers, then follow
only the relevant flow. [AGENTS.md](../AGENTS.md) defines engineering conventions;
[TESTING.md](TESTING.md) defines verification and coverage limits.

## Active application boundary

[Cargo.toml](../Cargo.toml) is a single package, not a multi-crate workspace.
Cargo lists its supported tests explicitly. The default `native` feature enables
GPUI **0.2.2** and image decoding. The
`filavim` binary requires `native`; `gpui-tests`, `test-tools`, `perf` and `diagnostics` are opt-in.
[src/lib.rs](../src/lib.rs) and [gui/mod.rs](../src/gui/mod.rs) define the active
module graph. Several `gui` adapters compile without GPUI for headless testing.

The [pre-native cleanup snapshot](https://github.com/Venuss1337/filavim/tree/bf8bceea3cafead8dab0a94f04172ab3cd9c4c59) preserves the retired terminal sources, tests and guides. It is also available as the `archive/pre-native-cleanup` tag.

```mermaid
flowchart TD
    Main[main.rs: config and arguments] --> App[gui/application.rs: native window]
    App --> View[EditorView: focus, documents, viewport and effects]
    View --> Docs[Documents: active and inactive Models]
    Docs --> Core[Editor / Buffer: modal state, Rope and undo]
    View --> Services[Services: syntax, LSP and popup state]
    Services --> Workers[Syntax / keyed preparation / LSP transport workers]
    View --> IO[GPUI executor: file and search jobs]
    Workers --> Wake[Coalesced wake channel]
    Wake --> View
    IO --> View
    App --> Cursor[CursorView: independent visual frames]
    View --> Cursor
```

## Ownership and source map

| Responsibility | Implementation and boundary |
|---|---|
| Bootstrap/window | [main.rs](../src/main.rs) loads config and dispatches CLI/smoke modes. [gui/application.rs](../src/gui/application.rs) registers embedded Agave, creates the native window and routes close requests. |
| Editing authority | [buffer.rs](../src/buffer.rs) owns Rope, cursor, journal and undo snapshots. [editor.rs](../src/editor.rs) owns modal state, selection, commands and pairing. |
| Input | [gui/input.rs](../src/gui/input.rs) translates GPUI keys; [input.rs](../src/input.rs) resolves semantic `Action`s. [gui/model.rs](../src/gui/model.rs) handles committed text and IME ranges around one real Editor. |
| Multiple documents | [gui/documents.rs](../src/gui/documents.rs) owns the active Model and inactive Models. Switching moves them; text/history is not rebuilt. Document IDs, paths and tab order are distinct identities. |
| UI coordination | [gui/view.rs](../src/gui/view.rs), `EditorView`: routes focus/keys/commands, dispatches effects, owns service/explorer adapters and visible-row cache. The tool-manager overlay lives in [manager_view.rs](../src/gui/manager_view.rs). [view/smoke.rs](../src/gui/view/smoke.rs) exercises the real handlers in explicit native smoke mode. |
| Viewport/shaping | [gui/viewport.rs](../src/gui/viewport.rs), `VisibleLine`: clipped display strings and scalar/byte mapping. `EditorView::prepare` shapes visible rows and reuses compatible cached rows; `paint` draws geometry/decorations. |
| Cursor | [gui/cursor.rs](../src/gui/cursor.rs) is time-based four-corner simulation; [cursor_view.rs](../src/gui/cursor_view.rs) owns GPUI scheduling/clipping. The root caches editor content separately from cursor frames. No particles. |
| Language services | [gui/services.rs](../src/gui/services.rs) coordinates document updates, worker wakes and publication on the editor thread. The language-service module map below identifies the owners of each step. |
| Completion | [gui/completion.rs](../src/gui/completion.rs), `Session`/`Source`: context lifetime, provider snapshots, matching, edit rebasing and application of the selected completion as one undo group. [completion_context.rs](../src/gui/completion_context.rs) provides conservative local TypeScript type keywords. |
| Popup policy/chrome | [gui/popup.rs](../src/gui/popup.rs): headless placement and input routing. [view/overlays.rs](../src/gui/view/overlays.rs) owns routing and hit bounds. [popup_view.rs](../src/gui/view/popup_view.rs) and [dialog_view.rs](../src/gui/view/dialog_view.rs) render the surfaces using [design.rs](../src/gui/design.rs) tokens and [floating.rs](../src/gui/floating.rs) helpers. |
| Notifications | [gui/toast.rs](../src/gui/toast.rs): controlled-time, bounded lifetime/stack model. [toast_view.rs](../src/gui/toast_view.rs): native translucent overlay, independent entity and single owned animation timer. Services queues application notices; command feedback remains in Editor. |
| LSP transport | [lsp.rs](../src/lsp.rs), `Client`: process threads, framed JSON-RPC, initialization, synchronization, cancellation, events and shutdown. It never mutates editor state. |
| Language tool processes | [lsp_process.rs](../src/lsp_process.rs) owns Windows jobs and POSIX process groups for transport and installer workers. Transport watches the leader independently of its pipes and keeps generation leases through teardown. |
| LSP installation | [lsp_catalog.rs](../src/lsp_catalog.rs) defines curated packages; [lsp_manager.rs](../src/lsp_manager.rs) owns receipts/preferences/resolution and asynchronous tool operations. `gui/manager_view.rs` renders their real state. Installation and runtime status are separate. |
| Syntax | [syntax.rs](../src/syntax.rs), `SyntaxService`: Tree-sitter jobs coalesce per document; results carry generation/revision identity. `project_highlights` retains viewport-relevant old highlighting across edits. |
| Files/search | [gui/io.rs](../src/gui/io.rs): `Job`/`Done` snapshot protocol. [files.rs](../src/files.rs) performs synchronous UTF-8 reads, atomic saves and literal Rope search; callers schedule disk work off-thread. |
| Explorer/project search | [gui/explorer.rs](../src/gui/explorer.rs) owns native tree state and indexing/projection workers. [navigation.rs](../src/navigation.rs) implements ignore-aware indexing, fuzzy ranking, regex grep, rows and bounded previews. |
| Git/utilities | [git.rs](../src/git.rs) provides subprocess jobs/results. Native commands in `EditorView` dispatch supported operations and present rows through Services; transport/installation does not own this UI. |
| Settings/appearance | [config.rs](../src/config.rs): validated native/core settings. [appearance.rs](../src/appearance.rs): theme/background options and persistence; [palette.rs](../src/palette.rs): RGB palettes; [gui/theme.rs](../src/gui/theme.rs): resolved semantic GPUI colors. |
| Wallpaper/font | [gui/wallpaper.rs](../src/gui/wallpaper.rs) loads a bounded wallpaper or generates the [procedural backdrop](../src/gui/backdrop.rs) off-thread and retains a reusable GPUI image with stale-load protection. Chrome uses the system UI font. Agave remains the code and icon font, with provenance in [assets/fonts](../assets/fonts/README.md). |
| Shared worker primitives | [background.rs](../src/background.rs): replaceable/keyed jobs, cooperative cancellation and wakes. [queue.rs](../src/queue.rs): depth and payload admission limits, terminal delivery and queue metrics. |

Within `Services::poll`, manager changes are applied before syntax results and
transport events. Prepared workspace edits and language replies are published
before the deferred completion retry. Preserve that order when changing the
service loop.

The LSP input queue emits one overload signal when admission first closes. The
event queue has no overflow callback. Its worker uses `send_terminal` to report
shutdown even after ordinary events have been rejected.

Document tabs, Git status and LSP preferences use `paths::path_key` for lexical
lookup. File identity and write-conflict checks belong to `files.rs`.

## Native editor maintenance map

The native view uses one GPUI entity for input, worker callbacks and layout.
Its [coordinator](../src/gui/view.rs) owns the wake subscription and orders search,
recovery, deferred navigation, service updates and completion after editor changes.

| Follow an interaction | Implementation |
|---|---|
| A key or platform text event arrives | [interaction.rs](../src/gui/view/interaction.rs) checks workspace restrictions, manager, prompt and confirmation before popup routing. Search shortcuts, marked text and snippet navigation have explicit places in that order. Committed and marked text reach the per-document Model through separate platform callbacks. |
| A command schedules a file change | [commands.rs](../src/gui/view/commands.rs) dispatches application commands. [files.rs](../src/gui/view/files.rs) prepares the job, applies its result, and carries close or quit intent through conflict and recovery decisions. |
| A popup changes selection | [overlays.rs](../src/gui/view/overlays.rs) owns mounted request identity, scroll handles and hit bounds. Services owns the selected row and resolves or accepts it. Mouse callbacks carry the request ID captured by their row. |
| Scrolling, cursor placement or IME geometry looks wrong | [rendering.rs](../src/gui/view/rendering.rs) owns shaped rows and the content compatibility check. Prepaint positions reused rows before deriving the cursor target. Platform ranges and pointer hit tests use those same shaped lines. |
| Change window chrome or layout | [layout.rs](../src/gui/view/layout.rs) composes the backdrop and docked surfaces. [title_view.rs](../src/gui/view/title_view.rs) owns tabs and window controls, [sidebar_view.rs](../src/gui/view/sidebar_view.rs) presents the explorer, and [status_view.rs](../src/gui/view/status_view.rs) presents the status and command capsule. The cursor entity remains a sibling of the cached editor content. |

The [built-in reference](../src/gui/view/reference.rs) is an offline editor
surface with its own search, scroll and focus state. Its shortcuts come from
the active keymap and command palette metadata. It never creates a document
or participates in document saves, recovery, project history or language activation.

[Movement settings](../src/gui/view/reference/movement.rs) reuse the Reference
surface and own only the in-progress shortcut edit. Capture translates native
keys through the same adapter as the editor. [Keymap](../src/input/movement.rs)
checks exact and prefix conflicts and prepares overrides against the built-in
defaults. [Settings persistence](../src/setup.rs) validates the current file
and uses a checked save on the background executor. After success,
`Documents::configure` publishes the new bindings across tabs without restarting
services. See [Movement settings](CONFIGURATION.md#movement-settings) for scope.

## Input, coordinates and rendering

Key events enter `EditorView::key`, pass popup/focus routing, then the active
Model/keymap and `Editor::act`. Text/IME uses the view's `EntityInputHandler` and
Model's text methods. User character typing reaches `Editor::type_character` and
[pairs.rs](../src/pairs.rs); paste/composition/programmatic edits have separate
paths so pairing is not recursively applied. Do not add another Vim dispatcher.

Buffer edits update revision, undo state, bounded edit history and display caches.
`EditorView::reconcile_editor_state` calls `Services::update`, advances automatic completion when
logical identity changes, and requests a GPUI update. Rendering consumes the real
buffer through visible fragments, not a second document representation.

Coordinate units must remain explicit:

- Buffer cursor, selections and edit ranges: Unicode scalar indices, with navigation
  at grapheme boundaries. Saved-state identity is separate from monotonic revision.
- Syntax `Highlight::range`, Tree-sitter edits and viewport queries: UTF-8 bytes.
- `VisibleLine::boundaries`: absolute document scalars paired with bytes in the
  displayed fragment; tabs/control sanitization changes that display string only.
- GPUI text-input/composition ranges: UTF-16, converted by Model. Pixel positions
  come from shaped text, not byte counts or assumed Unicode widths.
- LSP positions use the negotiated encoding. [coordinates.rs](../src/coordinates.rs)
  converts scalar indices to protocol positions for the edit journal and outgoing
  requests. Incoming edits use `lsp::offset` to validate unit boundaries.

Cursor targets derive from shaped logical positions in window coordinates.
`Cursor` retargets four critically damped springs using per-corner movement
durations. `CursorView` samples the first pose one cursor frame interval ahead,
then advances by elapsed time. Only the cursor entity requests subsequent GPUI
frames, through a single callback while movement is active.

The scene identity includes the document, pane and geometry. Changes of coordinate
space snap to the new target. Vertical scrolling translates the current trajectory
with the rows, while a compatible command-line transition can span both clips.
Editing, hit testing, completion placement and IME use the logical coordinates.

## Asynchronous lifecycles

### Startup and service activation

An explicit path starts a tracked open before the project history read completes.
File jobs retain the normal disk identity and save baseline. While the open is
pending the initial canvas does not accept editing. An explicit file becomes
editable as soon as its tracked result is published. Project metadata and syntax
work finish asynchronously.

The project-history owner merges visits made during startup into the loaded
history before writing. Without a path, restoration remains the default.
Disabling `restore_session` lets the untitled editor become usable independently
of history. Recovery remains a separate decision and keeps its existing durable
snapshot rules.

Standalone text documents use their containing folder without project-wide
indexing or language-tool discovery. Supported source files can resolve project
markers in the background. Automatic manager discovery considers the recognized
languages in open documents and their selected tools. Opening Language Tools
explicitly uses the full catalog. Both paths use the same trust checks and
process lifecycle.

### Project workflows

The [explorer](../src/gui/explorer.rs) owns indexed paths, expansion and tree
selection. File creation, rename and deletion use the ordered workspace edit
planner and reconcile open documents through the same path as server edits.
Directory creation uses the workspace path checks and the serialized file job.

[Project state](../src/gui/project_state.rs) persists bounded recents and one
session. It stores tab and pane metadata with no buffer text. Startup reads
tracked disk snapshots on the executor and gives restored documents fresh IDs.
Recovery owns unsaved text, and the language manager continues to own trust.

[Navigation](../src/gui/view/navigation_view.rs) retains bounded result rows
and history locations and cancels superseded search jobs. [Project
replacement](../src/gui/project_replace.rs) retains only bounded match edits
and their source identities. The workspace planner verifies captured
baselines before interpreting positions and revalidates them at execution.
[Git](../src/git.rs) owns subprocess arguments and index operations, while
the [Git view](../src/gui/view/git_view.rs) maps rows to explicit actions.
[Snippet insertion](../src/gui/view/snippet_view.rs) reuses the LSP expansion
and numbered field session.

### File operations and documents

`Editor::act`/commands return typed `Request`s. `EditorView::request` handles
clipboard/quit directly and dispatches file/search `Job::run` via GPUI's background
executor. The view admits one file job at a time, while editing can continue. Document
search has its own debounced generation/task and never holds the file busy flag.
Ordinary Open adds or switches a document; reload uses document/revision validation.
Save/search results route to their owning document, including inactive tabs.

[Documents](../src/gui/documents.rs) owns one model per live tab. A
[pane](../src/gui/panes.rs) holds the ID of a displayed document and its parked
cursor, selection and scroll position. Focus parks the outgoing position and
projects the next one through the document's bounded edit journal. All edits,
undo history, revisions, saving, recovery and LSP identity belong to the document.
Closing or collapsing panes changes the layout alone. Closing a tab reconciles
every pane showing it.

[Pane rendering](../src/gui/view/pane_view.rs) uses one viewport cache per visible
pane. The focused cache owns current hit testing and input geometry. Parked
caches shape visible rows from the same authoritative buffers. Parsed syntax
generations invalidate only the matching document's visible caches. The focused
pane owns completion and other document-scoped popups. Changing pane focus
cancels the outgoing pending requests before synchronizing the next view.

File-backed Buffers retain the disk state returned by a verified open or save.
`files::DiskState` combines streaming SHA-256 content verification with creation
and modification metadata plus platform file identity; typing does not read disk. Save jobs carry the expected
baseline and paths owned by other documents. The background job resolves paths,
checks destination ownership, verifies the baseline before writing and again
immediately before atomic replacement, and verifies the written content before
acknowledgment. Conflict results return to the native confirmation panel with
Reload, Keep, Save copy and a separately confirmed Overwrite decision. Overwrite
uses the observed conflict baseline, so another external change rejects it again.
Generic filesystem APIs cannot provide an atomic compare-and-replace against
uncooperative external writers; a narrow check-to-rename race remains.

A save writes its captured Rope/state snapshot. Completion acknowledges that saved
state, so newer edits remain dirty. Search results require matching revision.
Dirty close/quit uses the existing confirmation flow; never bypass it to simplify UI.

### Recovery snapshots

`recovery.rs` owns a coalescing local snapshot worker. `EditorView::reconcile_editor_state`
publishes changed Rope roots for active and inactive documents, and publishes
removals after save or deliberate close/discard. A 750ms debounce is capped at
two seconds during sustained typing. Each document snapshot is limited to 16 MiB
and atomically replaces its previous synced JSON snapshot. Storage is beside the
native config in `recovery/session-*`; session locks exclude running instances.
Startup offers abandoned sessions through the existing native decision overlay.
Recovered documents are dirty buffers, never automatic disk writes; their stored
disk baseline participates in normal conflict checks. Original recovery entries
remain until a replacement snapshot is durable, or a successful save/deliberate discard. Shutdown asynchronously
flushes pending cleanup before exit. TestWindow fixtures disable automatic access
to persistent recovery storage; storage tests use isolated temporary directories.

### LSP, completion and syntax

| To investigate | Start here |
|---|---|
| A server starts, stops or sees an old URI | [servers.rs](../src/gui/services/servers.rs) selects and retires runtimes, rotates event collection, and owns the last URI and revision sent to each process. |
| A popup arrives late or accepts the wrong candidate | [requests.rs](../src/gui/services/requests.rs) owns pending request identity, cancellation and publication. Follow `publish_provider_candidates` for session reuse and `publish_resolved_candidate` for selection identity. |
| A response has incorrect rows or ranges | [responses.rs](../src/gui/services/responses.rs) converts wire payloads on one keyed worker. It returns the original request or diagnostic publication identity with the result. |
| A diagnostic or highlight outlives its document | [analysis.rs](../src/gui/services/analysis.rs) validates diagnostic origin, revision and invalidation epoch, and pairs parser results with the latest requested generation. Rendering and navigation borrow the accepted snapshots. |
| An edit awaits approval or its server disappears | [services/workspace.rs](../src/gui/services/workspace.rs) owns the approval, cancellation, progress and reply address. It rechecks the initiating instance before execution and delivery. Disk planning and execution belong to [lsp_workspace.rs](../src/lsp_workspace.rs). |

`Services::update` resolves selected tools/project roots and lazily starts compatible
server instances. The installer resolves executables; `lsp::Client` handles process
startup/initialize and emits readiness/capability events. Opening/editing/saving/
closing documents schedules protocol synchronization. No service wait belongs in paint.
Companion selection checks project markers on the manager worker. A synchronized
document can belong to multiple runtimes. Push diagnostics and bounded,
revision-tagged diagnostic pulls converge in the same per-producer store.
Code action replies share a picker and carry their own server and position
encoding through resolution and application.

The manager gates both executable discovery and activation on project trust.
The worker verifies the approved directory identity and resolves contained document
and server roots before Services may start a project process. Trust is persisted
with manager receipts and changing trust invalidates the resolved snapshot.
The native overlay requests changes through the same worker as other manager
operations. Managed tools can be staged and probed in isolated temporary workspaces.

Completion flow:

1. `reconcile_editor_state` / typed triggers / explicit invocation reach `automatic_completion`
   or `request_completion` after document reconciliation.
2. A compatible `Session` persists across prefix edits. Existing sources filter
   immediately; contextual local TypeScript keywords can publish without an LSP.
3. Providers refresh asynchronously as needed; incomplete lists and trigger
   characters have distinct request behavior. Pending request identity is separate
   from session identity and popup visibility.
4. Transport replies enter `Services::poll`; expensive preparation uses the shared
   keyed worker. Server-event collection rotates and yields on count/time budgets.
5. Publication validates context/request identity and provider revisions. Candidates
   can be rebased through retained prefix edits; an old revision is not automatically
   useless, but unavailable history or incompatible edits must reject reuse.
6. The view renders `Panel` rows with stable session identity, preserves appropriate
   selection and accepts through `Services::accept`. Replacement/additional edits
   are validated against current documents; snippets use existing expansion support.

Signature help has its own panel state so completion and parameter assistance can
coexist. Hover/diagnostics/actions use existing native floating presentations.
Request routing belongs in Services, placement in `popup.rs`, styling in
`floating.rs`; do not make the status line another interactive selection model.

The shared [file association table](../src/language.rs) supplies LSP language IDs,
the syntax grammar selector, and language-aware editing. The syntax worker
retains the outer document tree for incremental edits. HTML can add bounded
inline script and style spans from Tree-sitter included ranges without retaining
a second document buffer.

Syntax jobs/results carry document, revision and generation. Services validates all
three, retains live-document state, and requests viewport projection of old spans
while new parses run. Highlights use bytes; do not transform them as scalar ranges.

### Ordered workspace edits

| Maintenance question | Implementation |
|---|---|
| Which paths and text does the next change see? | [planning.rs](../src/lsp_workspace/planning.rs) captures the approval baseline once. Its `Simulation` moves the simulated filesystem, document snapshots and text-source mappings together. Edits within one protocol change use one snapshot. The next change sees the updated text. |
| What makes an approved operation eligible to run? | [execution.rs](../src/lsp_workspace/execution.rs) rechecks every original observation before starting. For each step it checks immediate parent identities, acquires commit guards and verifies targets against simulated state and any baselines produced by earlier steps. [filesystem.rs](../src/lsp_workspace/filesystem.rs) implements component checks, identity comparisons, Windows sharing guards and platform-specific no-replace moves. |
| What survives a failure or cancellation? | `Execution::retain_original` records a displaced original before rescanning its backup. `Execution::apply_step` records any irreversible part of a failed step alongside the completed prefix. A failed operation can therefore leave both a backup and an open buffer to recover. |
| How does the editor use the result? | [lsp_workspace.rs](../src/lsp_workspace.rs) defines the ordered outcome and derives file notifications. [services/workspace.rs](../src/gui/services/workspace.rs) owns approval and replays displacements, renames and text edits into open documents before replying to the server. Text edits stay unsaved with one undo group per affected document. |

### Terminal sessions

The [terminal dock](../src/gui/view/terminal_view.rs) owns focus and the session
list. It creates its GPUI entity only on explicit request. Each
[session](../src/terminal.rs) has its own Alacritty grid, PTY, child process,
input queue and teardown acknowledgement. On Windows the system ConPTY hosts
the shell, which is assigned to a private kill-on-close job before resuming.
On POSIX, the PTY establishes a controlling terminal and shell session through
`portable-pty`. Closing terminal I/O hangs up foreground terminal jobs and the
owner reaps the shell.

The reader parses streaming output off the UI thread, bounded by grid dimensions,
scrollback and parser limits. Only terminal state is published to the native
surface, with coalesced wakes and bounded input. Hidden sessions retain grid and
process state. Editor input, file saves and recovery never depend on terminal
output. Application quit waits for PTY teardown. See the [terminal guide](TERMINAL.md)
for controls and platform limits.

### Scheduling and shutdown

`LatestWorker` replaces one pending job; `KeyedWorker` preserves independent keys
on one preparation thread. Cancellation checks generations cooperatively. The LSP
queues cap admitted work at 256 messages and 32 MiB of estimated payload per queue.
Initialization backlog and pending requests have separate limits. Overflow closes
the transport, delivers a terminal error and leaves retry policy with Services.
These limits are per transport and payload estimates do not measure total heap use.

Workers call `background::wake`; the view drains a capacity-one async notification
channel and polls services/explorer. This coalesces wakes rather than polling every
16 ms. `WakeGuard` is currently one process-wide callback, not multi-window routing.
Worker Drop signals closure without UI-thread joins. Services controls retirement
and shutdown of LSP clients; process failures do not authorize unlimited restart loops.

## Toast notification contract

Use `toast::Notification::new(Category, title, message)` for application events.
Defaults are success/info/warning/error = 3/4/5/7 seconds, after a 180 ms entrance;
`for_duration` overrides the deadline and `persistent` requires explicit dismissal.
`ToastView::show` runs on the UI thread, including an entity update after awaiting
background work. Services has a bounded queue drained by EditorView; do not call
GPUI entities directly from process threads. `EditorView::toast` is the native helper.

Toasts are deferred above editor/popups in the top-right, below the custom title
row, and do not reserve editor layout or request keyboard focus. They use the
same themed surface as other floating controls. Shared strings are retained and
the overlay does not rebuild the editor on lifetime frames.
One owned GPUI executor timer requests updates around 60 Hz only while needed.
Reduced motion (`cursor.reduced_motion`) removes slide/fade; lifetime progress
remains, updating around 30 Hz. Hover pauses countdown and stops timer work once
the entrance settles. Exit lasts 220 ms; all timing uses monotonic elapsed time.
The header timestamp is display-only UTC wall time. Closing uses the small ×.

The stack is newest first and capped at three. Duplicate visible title/message/
category notices reuse their existing ID without extending lifetime. Under pressure
the oldest ordinary toast is replaced; persistent items are protected. If all three
are persistent, `show` returns None rather than allocating an unbounded backlog.
Text is bounded to 64 title/600 message characters and the displayed message area
is clipped for compactness; detailed errors remain in existing manager/error state.
On very short windows the stack is clipped to available window height.

Current producers: appearance setting success/failure, wallpaper errors, LSP
readiness/failure and explicit stop/restart requests, diagnostic-limit warnings,
and installer start/completion/failure milestones. Regular file/command feedback
(`:w`, search results, prompts), mode labels and typing do not become toasts.
Manager progress/details remain in its existing panel; notifications do not replace
troubleshooting state or create another interactive command interface.

Controlled-time tests live in `toast.rs`; the GPUI integration test covers an async
notice, focus/command preservation, resize, dismissal and unchanged editor shapes.
For manual appearance checks: use `:set theme.variant=muted` (restore with
`:set theme.variant=dark`), hover
the notice to pause its line, move off to resume, then use ×; type in Insert and
command modes while it is visible. LSP readiness/failure notices require an enabled
server. Check notice readability over code and confirm idle work stops.

## Finding the right change and keeping this map current

Use the ownership table to choose a file, search its responsible symbol and callers,
then inspect the closest tests. For example, completion flicker starts at Session,
`Services::publish_completion` and `EditorView::reconcile_editor_state`/`accept_popup`; a misplaced
popup starts at `popup::place`/`assistance` and the view's caret geometry. A save
race starts at `Request::Save`, `gui::io::apply` and document routing, not paint.

Keep contracts beside code with `///`, module boundaries with `//!`, and only
non-obvious reasons in `//`. Update this map for ownership/interface/data-flow
changes, not every implementation adjustment. Remove stale comments when touching
the relevant code. Update AGENTS for workflow/layout changes; link focused guides
instead of duplicating them. See [Language intelligence](LANGUAGE_INTELLIGENCE.md),
[Editing and file safety](EDITING_AND_SAFETY.md), and [Appearance](APPEARANCE.md).

## Editing features

[EDITING_AND_SAFETY.md](EDITING_AND_SAFETY.md) documents native commands and limits.
`search.rs` evaluates literal/regex/capture replacement snapshots on the existing
I/O executor. `gui::io::apply` validates revision before one undoable replacement.
The view consumes scalar match ranges and clips them to visible rows; edits hide
stale ranges. `editing.rs` supplies line comment/indent transactions and conservative
indent detection, evaluated on the background open job. `Action` centrally and
exhaustively classifies unavailable native features for default binding filtering,
user-config validation and explicit-command feedback. Document replacement uses the `regex` crate for captures and replacement expansion.

## Search refresh and file safety

`gui/search_refresh.rs` is a child of EditorView, scheduling the existing search
jobs independently of the file busy flag. Automatic scans debounce 150ms; one
owned task/generation supersedes previous work. Publication checks document,
revision, query, options and generation. Cancellation is cooperative between
matches; a single regex engine scan is not interrupted. Automatic publication
never moves the cursor, switches mode or replaces command-bar input. Small visual
highlight sets project through the bounded edit journal while results are pending;
large/stale journals hide hints until a full background rescan. Navigation and
replacement never use provisional hints. Persistent status reports current counts.

Recovery scanning isolates session/entry errors, quarantines damaged/interrupted
files under unique `.quarantine` names, and reports source/retained locations without
serde field contents. JSON I/O is buffered. The 16 MiB decoded limit is retained;
encoded bounds allow worst-case escaping. Windows saves hold a write-denying,
delete-sharing handle during verification and ReplaceFileW, retain the displaced
file until it is checked, and preserve backup/snapshot paths on failures. This is
not an atomic compare-and-swap; see EDITING_AND_SAFETY.md for platform guarantees.
