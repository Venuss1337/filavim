# FilaVim

FilaVim is a native modal code editor built with Rust, GPUI, and Ropey.
Development takes place on the `main` branch.

Start a change in the [architecture guide](docs/ARCHITECTURE.md), which maps
editor behavior to its owner and traces input, file jobs and language-service
results. [AGENTS.md](AGENTS.md) describes contribution conventions. Run
`pwsh -File scripts/test.ps1 -Mode Fast` for focused development and
`-Mode Full` for shared editing, async or native changes. The
[testing guide](docs/TESTING.md) explains feature sets, fixtures and coverage. For failed saves, missing completions or stuck workers, start with the [debugging guide](docs/DEBUGGING.md).

Transient application events use transparent top-right toasts with hover-paused
lifetime lines; command feedback stays in the command bar. See the
[notification contract](docs/ARCHITECTURE.md#toast-notification-contract) for routing,
durations, reduced motion and manual checks.

```powershell
cargo run --locked --bin filavim -- path\to\file.rs
```

Or open `target/debug/filavim.exe` directly after `cargo build --locked`.
Windows release builds need the SDK shader compiler; use
`./scripts/windows-build.ps1 -Release` (see the checkpoint guide).

W/A/S/D move, I inserts, Esc returns to Normal, V selects, U undoes,
Ctrl-R redoes. Existing word motions, registers, operators and command input
are reused. Ctrl-O opens, Ctrl-S saves, Ctrl-Shift-S saves as. Use `:e path`,
`:w [path]`, `:wq`, `:q`, `:q!`, `:new`, `/search`, and line-number commands.
Opening another file preserves unsaved documents in independent tabs. Document
and window closure offer Save/Discard/Cancel. Ctrl-Tab switches documents; Ctrl-W
closes one. Ctrl-Shift-O opens a project and Ctrl-E focuses its explorer.

Use `:Split` for stacked panes or `:VSplit` for side-by-side panes. `Space s h`
and `Space s v` are the default shortcuts. Click a pane or use `Space s n` and
`Space s p` to change focus. Drag a divider or use `Space s +` and `Space s -`
to resize it. `Space s x` closes the active pane. `:OnlyPane` returns to one pane.

The viewport uses embedded **Agave Nerd Font Mono**, native text shaping,
line numbers, mouse positioning/Visual selection, two-axis scrolling and a
native block/bar cursor with configurable Neovide-style motion.
Fathom is the default theme, with a procedural aurora behind the editor chrome.
Fathom and Cyberdream offer Dark, Muted and Light variants. Rosé Pine Moon remains selectable.

Open `:Commands` or press `Space p` in Normal mode to discover project actions.
`:Files query`, `:Grep regex`,
and `:Buffers query` open searchable pickers. Use Ctrl-Enter to open a location
in another pane, and `:JumpBack` and `:JumpForward` to retrace navigation.
Right-click the explorer for file operations.

`:RecentFiles` and `:RecentProjects` list local history. Launch without an
explicit path to restore the previous project and panes. `:ProjectReplace`
previews selected, undoable replacements across files. `:GitChanges` shows
working-tree and staged changes with file and hunk actions. `:Snippets`
(`Space c s`) inserts built-in or local snippets with numbered fields.

See the [editing and safety guide](docs/EDITING_AND_SAFETY.md) for the controls
and limits of these workflows. Font provenance and licenses are in
[assets/fonts](assets/fonts/README.md).
Historical checkpoints [1](GPUI_CHECKPOINT1.md), [2](GPUI_CHECKPOINT2.md), and
[3–4](GPUI_CHECKPOINTS_3_4.md) record earlier development and validation.
The [pre-cleanup archive](https://github.com/Venuss1337/filavim/tree/archive/pre-native-cleanup) preserves the retired sources and guides. The terminal baseline is `dbcfd3a`.

LSP completion uses a caret-anchored floating menu: type in Insert mode or press
Ctrl-Space; use arrows/Ctrl-N/P, Enter/Tab, and Escape. Documentation appears beside
it, or press F1 for a documentation view in narrow windows. `:Hover`, `:Diagnostics`
(current line), and `:DiagnosticsAll` expose floating information/navigation.
`:Commands`, `:Files query`, `:Buffers`, and `:References` open floating pickers.
Configure `[completion]` with `auto_trigger`, `accept_enter`, and `accept_tab`.
Real rust-analyzer completion/hover/diagnostics are protocol- and native-prepaint-tested;
manual interaction and appearance checks remain necessary. See the checkpoint report.

### Cursor animation

The cursor uses Neovide's four-corner spring motion. Horizontal moves of up to
two cells use the short spring, so ordinary typing and Backspace move as one
shape from rest. Longer movements use directional timing. With the default
trail strength, the leading geometry reaches the destination on the first frame.

Use `:set key=value` or the `[cursor]` table in
`%APPDATA%/filavim-gpui/config.toml` to configure the cursor.

| Setting | Default | Effect |
|---|---:|---|
| `cursor.enabled` | `true` | Enables cursor animation |
| `cursor.smooth` | `true` | Existing switch for cursor animation |
| `cursor.duration_ms` | `150` | Sets the standard spring duration in milliseconds |
| `cursor.short_duration_ms` | `40` | Sets the short spring duration, capped by the standard duration |
| `cursor.trail_size` | `1.0` | Controls the difference between leading and trailing durations, from 0 to 1 |
| `cursor.smear` | `true` | Enables directional deformation. `false` gives rigid spring movement |
| `cursor.animate_in_insert_mode` | `true` | Enables animation in Insert mode |
| `cursor.reduced_motion` | `false` | Makes the caret static when enabled |
| `cursor.fps` | `120` | Caps caret animation redraws requested by the cursor |

Saved settings keep their values. Duration values now tune spring response
instead of specifying an interpolation deadline.


### Native language tools

Use `:LspManager` for native installation, server preferences and workspace process controls.
Choose **Trust project for LSP** to allow language servers to start in the current project.
See [Language intelligence and managed servers](docs/LANGUAGE_INTELLIGENCE.md) for the catalog, controls, and validation limits.

Completion now uses persistent, locally filtered sessions rather than a typing-pause timer.
Language-aware auto-pairs use owned-closer provenance and bypass paste/IME input.
See [COMPLETION_AND_PAIRS.md](COMPLETION_AND_PAIRS.md) for settings, measurements,
validation, limitations, and manual checks.


See the [appearance guide](CYBERDREAM.md) for theme settings, wallpaper controls and palette credits.

See [docs/TESTING.md](docs/TESTING.md) for contributor commands (Fast, Full, LSP, Performance), safe fixtures, deterministic asynchronous tests and headless GPUI coverage.
