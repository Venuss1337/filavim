# Editing and file safety

See [Getting started](GETTING_STARTED.md) for mode changes, movement, and opening
and saving files. Use the command bar from Normal mode.

## Tabs and splits

Ctrl-Tab switches tabs and Ctrl-W closes the active tab. Use `:Split` for stacked
panes (`Space s h`) or `:VSplit` for side-by-side panes (`Space s v`). Click a
pane or use `Space s n` and `Space s p` to move focus. Drag a divider or use
`Space s +` and `Space s -` to resize it. `Space s x` closes a pane. Use
`:OnlyPane` to collapse the layout to the focused pane.

When two panes show the same tab, edits, undo and saving affect the shared
document. Each pane keeps its own cursor and scroll position. Closing a pane
changes the layout. Closing a dirty tab or quitting prompts for a save decision.

## Project file operations

Right-click an explorer row or run `:ExplorerActions` for file and directory
commands. With explorer focus, Enter opens a file or toggles a directory, Left
collapses or selects the parent, and Right expands or selects the first child.
N creates a file, Shift-N creates a directory, F2 renames, Delete requests
deletion, and F5 refreshes. `:ExplorerReveal` expands the ancestors of the
current project file. `:NewFile`, `:NewDirectory`, `:RenameEntry`, and
`:DeleteEntry` act on the explorer selection. New entries are created inside a
selected directory or alongside a selected file. Use `:NewFile ./name` or
`:NewDirectory ./name` to create an entry at the project root.

Rename and deletion use the ordered workspace edit approval and revalidate
filesystem identity before execution. Deletion retains the original resource
in a backup and keeps affected open documents as untitled buffers. A directory deletion includes its children and goes through the same
confirmation.

## Recents, sessions and navigation

`:RecentFiles [query]` and `:RecentProjects [query]` rank local paths by name.
Unavailable paths are identified in the preview. Delete removes the selected
entry and `:ClearRecent` clears both lists. Each list holds up to 64 entries.

`:SaveSession` records the current project and arrangement, and a normal quit
records them automatically. `:RestoreSession` reopens the saved project and up
to 64 named tabs, restores panes, and clamps cursor positions to current file
contents. A pane whose file is unavailable shows an untitled buffer. Launching
with an explicit file or directory takes precedence over automatic restoration.
Sessions store paths and view positions in `project-state.json` beside the
native configuration. Recovery continues to own unsaved contents and prompts
separately. Project trust is evaluated normally after restoration.

`:Files [query]`, `:Grep regex`, `:Buffers [query]`, `:DocumentSymbols`, and
`:WorkspaceSymbols [query]` use Enter for the current pane and Ctrl-Enter for the
next pane. Ctrl-Enter creates a vertical split when the editor has one pane.
`:SearchResults` reopens the last file, grep, or buffer result list for this
project. `:JumpBack` and `:JumpForward` follow recent picker jumps.

## Project replacement

Use `:ProjectReplace pattern` for literals or `:ProjectReplaceRegex pattern`
for captures such as `$1`. Enter the replacement in the next command prompt.
An empty replacement removes the matches. `:search-case on|off` and
`:search-word on|off` control case and whole-word matching. In the preview,
Space toggles a match, F2 toggles the file, F1 opens a before-and-after preview,
and Ctrl-Enter applies the selected matches. Escape cancels. Reopen a dismissed
preview with `:ReplacementPreview`.

Preview matching reads dirty open buffers and tracked snapshots for other files
within the project index. Application rechecks document identity, revision and
disk state. Changed sources require a new preview. The picker marks incomplete
results and reports unread or oversized files. It retains up to the configured
result limit, capped at 1,000 matches and 2 MiB of replacement output. Applied
changes remain unsaved and undoable in each affected tab. Save each document to
write it to disk.

## Git

`:GitChanges` shows the branch and both status columns. Open a file row to view
staged or working-tree hunks, stage the saved file, or unstage it. In a diff, F1
opens the selected hunk preview. Enter stages a working-tree hunk or unstages a
staged hunk. Changed patches must be refreshed before applying. Binary files
and metadata-only changes may have no text hunks and can be staged as files.

`:GitCommit` prompts for a message and commits the current Git index. Git commands
operate on the index and saved files. Unsaved editor text remains in the buffer
until explicitly saved. `:GitStatus`, `:GitDiff [staged]`, `:GitStage`, and
`:GitUnstage` remain available.

## Snippets

Use `:Snippets [query]` or `Space c s`. F1 previews the expansion and Enter
inserts it. Tab and Shift-Tab move between fields, and Escape returns to Normal.
Built-ins include examples for Rust, Python, TypeScript, HTML, CSS/SCSS/Less,
YAML, TOML, Lua, Go, and C/C++.

Add local snippets in `snippets.json` beside the native configuration. Each
JSON property names a snippet and has a `prefix` string or array and a `body`
string or array of lines. Optional `scope` is a comma-separated list of LSP
language IDs. An omitted scope applies to every document language. Optional
`description` appears in the preview. This supports numbered fields, mirrors,
nested defaults and `$0`. Variables, choices and transformations are unsupported.

## File safety

Opening a missing filename resolves its existing parent and creates an in-memory
buffer. Saving tracks SHA-256, file identity, size, creation and modification
metadata. Checks run on the background executor, including a check just before
atomic replacement. New destinations use atomic no-clobber creation.

A disk conflict offers Reload, Keep, Save copy, or Overwrite. Reload explicitly
discards the editor version. Keep leaves both versions intact. Overwrite requires
a second confirmation and is checked against the observed external version again.
The dialog shows the destination and disk/editor sizes or external deletion.
On Windows, a temporary read handle denies ordinary write access during final
verification and ReplaceFileW. Existing incompatible writers cause an actionable
save failure. Delete sharing permits replacement, so another process can still
replace the path. ReplaceFileW creates a backup; the displaced file is compared
with the expected baseline before cleanup. A detected boundary change retains the
external version at the reported backup path and leaves the editor dirty, even
though the editor snapshot may already be at the destination. Partial API failures
retain available snapshot/backup paths for inspection. These exceptional paths
require manual comparison; they are not a transactional rollback.

There is no general expected-identity compare-and-swap parameter in these APIs.
Other filesystems retain the check-to-rename race. Privileged/mapped/path-mutating
writers and filesystem-specific behavior are not perfectly prevented. A rewrite
that restores identical bytes and all tracked metadata/identity is indistinguishable
from no change. Same-timestamp content changes and same-content identity replacements
are detected. Ordinary typing never probes disk.

References: [CreateFile sharing](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-createfilew),
[ReplaceFile behavior and partial failures](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-replacefilew).

## Recovery

Snapshots are local, beside the native configuration under `recovery/session-*`.
Each session holds a filesystem lock. Active sessions are excluded from recovery.
Changed Rope roots are coalesced off-thread: 750 ms quiet debounce, at most two
seconds during sustained editing. One atomic, synced JSON snapshot per document
contains its original path, disk baseline, cursor and text. Each document is limited
to 16 MiB; exceeding this limit produces a native error. Closing/discarding and
successful clean saves remove obsolete entries. Shutdown flushes pending cleanup.

Startup offers Recover, Discard or Later for abandoned snapshots. Recovery opens
dirty buffers without writing the original files. If the original changed, saving
uses the normal conflict workflow. A path already open is recovered as an untitled
copy, preserving both editor documents. Original snapshots remain until their
recovered copy is persisted successfully or explicitly saved/discarded. Interrupted
snapshot writes leave the previous committed JSON intact. Malformed and interrupted
snapshots are moved to unique `.quarantine` files in their original session. The
native error identifies the source and retained location. If quarantine fails, the
original stays in place and the error explains that failure. Other valid entries
continue to recover. Error text excludes malformed field values/document contents.
The 16 MiB decoded limit stays in place to bound memory and storage work; the JSON
read bound allows six-byte escaping per text byte. Oversized writes keep previous
snapshots and identify the affected document and unprotected latest edits.

There is no automatic age-based deletion of unsaved content. Old snapshots remain
until a user decision; empty abandoned session directories are cleaned up.

## Search and replacement

- Ctrl-F opens `find ` in the existing native command bar; Ctrl-H opens `replace `.
- `:find text` searches literally. `:find-regex pattern` searches a regular expression.
- F3 / Shift-F3 or `:find-next` / `:find-prev` navigate with wraparound.
- `:search-case on|off` enables/disables case sensitivity.
- `:search-word on|off` toggles Unicode word boundaries.
- `:search-regex on|off` changes interpretation of the current query.
- `:replace text` replaces the current/next match. Repeating it advances after the
  replacement. `:replace-all text` replaces all matches in one undo operation.
- `:search-clear` removes the query/highlights. Escape closes command entry.

Regex replacement uses Rust regex semantics: `$1`, `${1}`, `$name`, `${name}` and
`$$` for a literal dollar. Use braces when a following letter belongs to literal
replacement text. Literal replacement does not expand dollar references. Regex
look-around and backreferences in patterns are unsupported by the regex engine.
Empty search text clears matching; explicit zero-width regexes are supported.

Jobs operate on document/revision/query/options snapshots with cancellation
generations. Edits trigger a 150ms quiet debounce; repeated input supersedes pending
scans. Search does not hold the file-operation busy flag, so saves remain available.
Automatic results update counts/highlights without changing cursor, mode or command
input. Small unaffected highlight sets are projected during debounce; intersecting
or excessively large stale sets wait for fresh results. Navigation and replacement
always compute valid snapshot results. Invalid patterns show native errors without
repeated idle rescans. Cancellation is checked between matches, not within one
regex engine call.
Search/replace uses the existing command bar rather than a separate form panel.

## Comments and indentation

Ctrl-/ or `:Comment` toggles the current line or selected lines. YAML, TOML and
Python use `#`. Lua uses `--`. Go, SCSS and Less use `//`, alongside Rust,
JavaScript, TypeScript, C, C++ and JSONC. HTML and CSS wrap the selected
nonblank text in their respective block comments. Apply or remove a block from
complete constructs, since selections inside an existing attribute, string,
or comment can change the surrounding syntax. A selection containing
incompatible comment delimiters is rejected. Standard JSON rejects comments.
A toggle is one undo operation.

Tab indents selected lines; Shift-Tab unindents current/selected lines. `:Indent`
and `:Unindent` expose the same operations. Existing file indentation is detected
on the background open job. Spaces use a conservative common-width estimate;
tabs retain the configured tab stop. Global `tab_width` and `expand_tabs` are the
fallbacks. Set `detect_indentation = false` to force those global settings.
Enter preserves leading indentation and adds one level after common open block
delimiters, Python and YAML colons, or basic Lua block openers. Existing owned-pair newline behavior is preserved.
This is conservative indentation, not a language formatter.

## Auto-pairs

Typing an opening delimiter can insert its matching closer. Typing an owned
closer skips over it. Backspace between untouched empty delimiters removes both,
and Enter between paired block delimiters can indent an interior line. Type an
opening delimiter in a characterwise Visual selection to surround it in one
undo step.

Pairing applies to deliberate typing. Paste, IME input, snippets and workspace
edits use their normal edit paths. Comment and string detection falls back to
a bounded local scan while syntax results are pending. Plain text and untitled
buffers have no default pairing. Rust apostrophe pairing is conservative because
apostrophes also introduce lifetimes and labels.

Set `pairs.enabled=false` to turn pairing off or tune the individual behaviors
in `[pairs]`. `[pairs.languages]` maps extensions to lists of two-character pairs.
An empty list disables pairing for that extension. See the [example](../config.example.toml).

## Modal command coverage

FilaVim has its own modal bindings and command set. Advanced Vim operators,
counts, macros, text objects and repeat commands are outside the current command
set. Use `:Commands` to discover actions and `:Reference` for examples and live bindings.
