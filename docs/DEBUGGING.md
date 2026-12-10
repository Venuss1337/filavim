# Debugging FilaVim

Run the development editor with `cargo run --locked --bin filavim -- path/to/fixture.rs`.
Use a scratch project for file conflicts and workspace edits. The regression suites
create temporary directories and use a mock language server.

## Completion and server startup

Run `cargo run --locked --bin filavim --features diagnostics -- path/to/fixture.rs`.
Trigger completion, then open `:LspInfo`. The two completion rows show the current
document and revision, completion settings, session, eligible provider count, pending
completion request count across servers, and the most recent recorded decision.
Entering command mode can end the typing session. Compare the last request's
document, revision and session with the current row. A compatible prefix edit
can legitimately accept a response from an earlier revision.

An accepted empty list means the provider replied without candidates. Accepted
candidates may still be filtered by the current prefix. A retired request or a
replaced session explains a discard. A provider error takes the failure path.
There is one in-memory decision slot. Later decisions replace it, restart clears
it, and replies arriving after cancellation may no longer have an associated request.
The slot contains numeric identities and a fixed reason. It collects no query,
document text, protocol payload or server output. Ordinary builds omit the slot.

If there are zero providers, inspect project trust, tool resolution, startup,
retry state and advertised capabilities in `:LspManager`. Treat its existing
stderr view as private external-process output. For reproduction with a mock,
run `cargo test --locked --no-default-features --features test-tools,diagnostics --test checkpoint2 completion_`.
Follow dispatch and publication in [requests.rs](../src/gui/services/requests.rs)
and prefix compatibility in [completion.rs](../src/gui/completion.rs).

## Managed tool failures

Read the operation status in `:LspManager` first. For an install or rollback,
distinguish executable validation, initialization, shutdown acknowledgment, and
process cleanup. For a tool that started before the failure, inspect server
stderr through the existing manager controls. Probe failures retain the previous
receipts. Compare `state.json` before and after a failed operation in an isolated
`FILAVIM_LSP_HOME`, including `managed_node` and both package receipt sets.
Cleanup skips leased generations. The process fixture
`transport_releases_inherited_pipes_and_descendants_after_server_exit` checks
that a descendant retaining the server's old pipes also loses its connection.

For code actions, compare the selected range and current diagnostics revision.
When a server returns a command, compare its ID with `executeCommandProvider`
from the same server instance. A command in an action can be absent from that
list, as with Pyright's stub-generation action.

## Startup and terminal

For an explicit path, trace the verified open in `EditorView::open_initial`
and the independent history reconciliation in `finish_project_history`.
Check the document identity and save baseline before diagnosing language-tool
startup. The optional `perf` build records internal startup stages in
`:CompletionPerf`. [Measurement boundaries](TESTING.md#measurements-and-ci).

For a terminal failure, read its dock message first and verify the configured
shell executable and working directory. Reproduce in a scratch directory with
an explicit shell. Trace startup, output and close acknowledgement through
`Session` and the platform adapter. On Windows check the pseudoconsole and
private job creation separately. On POSIX inspect controlling-terminal and
direct child lifetime. Run the focused shell fixture with
`cargo test --locked --no-default-features --features test-tools --lib real_shell_accepts_input_resizes_and_releases_the_pty`.
Use the [terminal guide](TERMINAL.md) for user controls.

## Files, workers and rendering

| Symptom | First observation and next check |
|---|---|
| Save failed | Read the file-job error chain for the document and snapshot state. A changed baseline routes to a conflict dialog. A failure verifying the new baseline can occur after writing. Inspect the destination before retrying. Check recovery notices separately. Reproduce with `cargo test --locked --test file_safety`. |
| Workspace edit partly applied | Read the failing change number, retained filesystem effects and backup locations. The protocol's `failedChange` is zero-based. An original can already be in backup when the rename fails. Follow `apply_step` into `reconcile_workspace` using the [workspace map](ARCHITECTURE.md#ordered-workspace-edits). Run `cargo test --locked --no-default-features --features test-tools --test checkpoint2 workspace_resources`. |
| Shutdown pending | Start at `EditorView::finish_quit`. File/approval state can defer shutdown. Once shutdown starts, inspect `Services::stopped`, the manager job and retiring clients. Recovery flush acknowledgment is awaited separately on the background executor. The recovery test `unavailable_root_reports_failure_and_flush_does_not_hang` exercises worker failure. |
| Cursor misplaced or scrolling reshapes rows | Start at `prepare_rows` and `prepare_editor_cursor` in [rendering.rs](../src/gui/view/rendering.rs). Inspect visible bounds, cache compatibility, scalar-to-byte mapping and shaped pixel positions. Cursor animation has a separate entity. Run `cargo test --locked --features gpui-tests --lib gpui_resize_selection_geometry_and_idle_layout_reuse`. The optional `perf` counters and [testing guide](TESTING.md) cover repeated shaping. |
| Split focuses the wrong text | Inspect `Documents::focus_pane`, `Panes::layout`, and `EditorView::changed_pane`. Confirm the pane ID, document ID, revision, scroll position and viewport bounds before checking popup placement. |
| Session restored a blank pane | Check the path and stored tab reference in `project-state.json`, the tracked-open result in `Session::load`, and the session size bound. Unsaved text stays in recovery. |
| Project replace rejected a preview | Compare the indexed path, owning buffer revision and captured disk baseline in `project_replace::Preview`, then follow `WorkspaceJob::Plan`. Refresh the preview after external edits. |
| Git rejects a hunk | Compare the selected patch with the corresponding staged or working-tree diff in `git::execute`. Inspect the Git subprocess result and refresh the view. |

For a bug report include the commit, OS, enabled features, minimal scratch-file
steps and expected versus observed result. Include the relevant decision or
failed stage. Redact paths, usernames, server arguments and external messages.
Keep recovery snapshots, backup contents, config files and raw LSP traffic private.
