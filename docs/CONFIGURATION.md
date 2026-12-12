# Configuration

FilaVim uses its built-in defaults until you change a setting or create a TOML file. Use [config.example.toml](../config.example.toml) as a starting point for a new file, or copy individual sections into an existing file.

| Platform | Config file |
| --- | --- |
| Windows | `%APPDATA%/filavim-gpui/config.toml` |
| macOS and Linux | `$XDG_CONFIG_HOME/filavim-gpui/config.toml`, falling back to `~/.config/filavim-gpui/config.toml` |

`FILAVIM_GPUI_CONFIG` overrides the entire path. This is useful for opening a separate configuration without changing your usual one. Invalid settings or unsupported fields produce a load error. FilaVim uses a separate configuration directory from the retired terminal edition.

To persist a supported change from the editor, press **Esc** and use `:set key=value`. For example, `:set completion.auto_trigger=false` keeps manual completion available on **Ctrl+Space**. Restart FilaVim after editing the TOML file externally.

## Movement settings

In Normal mode, press **Space**, **,** and **Enter**, or click **Movement settings** in the empty `:set` bar. You can also choose **Movement settings** in Commands, open **Configuration** in Reference, or run `:Movement`.

1. Choose **Normal**, **Visual**, **Insert** or **Explorer**. Each has its own shortcuts. Visual movement extends a selection. Explorer movement navigates the file tree.
2. Select a key to replace it, or **+** to add an alternative. Press up to four keys in sequence. **Backspace** undoes a key and **Esc** cancels.
3. Check the preview and press **Enter** or **Save**. The change applies to all tabs after the file is saved. For example, replacing **D** with **L** in Normal mode keeps **→** and leaves Visual mode unchanged.

Use **Remove** to disable one shortcut. **Reset** restores all default shortcuts for one action in the selected mode and removes its alternatives. Both ask for confirmation. With the keyboard, **Tab** cycles modes, **↑/↓** selects an action, **←/→** selects a shortcut or **+**, and **Enter** starts capture. **Del** and **R** open the removal and reset previews.

If a shortcut is taken, free it first. A sequence cannot hide another shortcut or start with a key that already resolves on its own. Window shortcuts, text entry in Insert and selection surround keys in Visual keep their existing roles. Open menus and snippets still handle their own navigation first.

Movement settings use the same `[keybindings]` tables as manual edits. A disabled default gets a `noop` override. A save refuses to replace bindings changed on disk since loading. Restart to pick up manual changes. Like `:set`, saving rewrites TOML formatting and does not retain comments.

## Editing and keyboard settings

- `tab_width` accepts 1–16. `expand_tabs` controls whether indentation uses spaces, `auto_indent` copies indentation on a new line, and `detect_indentation` can override the width and style per file when the existing text gives enough evidence.
- `restore_session` defaults to `true`. Set it to `false` to start without restoring the last workspace when no path is supplied.
- `line_numbers` controls the gutter. `syntax` controls Tree-sitter highlighting. `syntax_max_bytes` defaults to 2 MiB.
- `[keybindings.normal]`, `[keybindings.insert]`, `[keybindings.visual]`, `[keybindings.explorer]` and `[keybindings.command]` take action names. Use lowercase key names, `ctrl-`, `alt-` and `shift-` for modifiers, and spaces between keys in a sequence. For example, `"space z" = "save"` adds a Normal-mode save binding and `"e" = "noop"` disables an existing binding. See the [action and binding definitions](../src/input.rs) for valid names. Some shortcuts belong to the native window and overlays.

## Settings by workflow

| Settings | Guide |
| --- | --- |
| `font_size`, `[theme]`, `[background]`, `[cursor]` | [Appearance](APPEARANCE.md) |
| `[completion]`, `[lsp]` | [Language intelligence](LANGUAGE_INTELLIGENCE.md) |
| `[terminal]` | [Integrated terminal](TERMINAL.md) |
| `[pairs]`, `[navigation]`, `[git]` | [Editing and file safety](EDITING_AND_SAFETY.md) |

The `[navigation]` table controls visibility of hidden files, ignore rules and the indexing and result limits. Git integration requires `git` on PATH and can be disabled by setting `enabled = false` under `[git]`. The language manager keeps tool receipts, workspace trust and server preferences separately from this file.
