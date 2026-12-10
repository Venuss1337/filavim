# Configuration

FilaVim uses its built-in defaults until you create a TOML file or change a setting from the command bar. Use [config.example.toml](../config.example.toml) as a starting point for a new file, or copy individual sections into an existing file.

| Platform | Config file |
| --- | --- |
| Windows | `%APPDATA%/filavim-gpui/config.toml` |
| macOS and Linux | `$XDG_CONFIG_HOME/filavim-gpui/config.toml`, falling back to `~/.config/filavim-gpui/config.toml` |

`FILAVIM_GPUI_CONFIG` overrides the entire path. This is useful for opening a separate configuration without changing your usual one. Invalid settings or unsupported fields produce a load error. FilaVim uses a separate configuration directory from the retired terminal edition.

To persist a supported change from the editor, press **Esc** and use `:set key=value`. For example, `:set completion.auto_trigger=false` keeps manual completion available on **Ctrl+Space**. Restart FilaVim after editing the TOML file externally.

## Editing and keyboard settings

- `tab_width` accepts 1–16. `expand_tabs` controls whether indentation uses spaces, `auto_indent` copies indentation on a new line, and `detect_indentation` can override the width and style per file when the existing text gives enough evidence.
- `restore_session` defaults to `true`. Set it to `false` to start without restoring the last workspace when no path is supplied.
- `line_numbers` controls the gutter. `syntax` controls Tree-sitter highlighting. `syntax_max_bytes` defaults to 2 MiB.
- `[keybindings.normal]`, `[keybindings.insert]`, `[keybindings.visual]` and `[keybindings.command]` take action names. Use lowercase key names, `ctrl-` and `shift-` for modifiers, and spaces between keys in a sequence. For example, `"space z" = "save"` adds a Normal-mode save binding and `"e" = "noop"` disables an existing binding. See the [action and binding definitions](../src/input.rs) for valid names. Some shortcuts belong to the native window and overlays.

## Settings by workflow

| Settings | Guide |
| --- | --- |
| `font_size`, `[theme]`, `[background]`, `[cursor]` | [Appearance](APPEARANCE.md) |
| `[completion]`, `[lsp]` | [Language intelligence](LANGUAGE_INTELLIGENCE.md) |
| `[terminal]` | [Integrated terminal](TERMINAL.md) |
| `[pairs]`, `[navigation]`, `[git]` | [Editing and file safety](EDITING_AND_SAFETY.md) |

The `[navigation]` table controls visibility of hidden files, ignore rules and the indexing and result limits. Git integration requires `git` on PATH and can be disabled by setting `enabled = false` under `[git]`. The language manager keeps tool receipts, workspace trust and server preferences separately from this file.
