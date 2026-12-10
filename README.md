# FilaVim

FilaVim is a native, keyboard-oriented modal code editor built with Rust and GPUI. It pairs a command-driven editing workflow with Fathom’s translucent panels, a soft aurora backdrop, and configurable Neovide-style cursor motion.

![FilaVim on Windows with the Fathom Dark theme and Rust syntax highlighting](assets/screenshots/fathom.webp)

## Build and open

FilaVim is in active pre-1.0 development. Build from source using stable Rust. Prebuilt binaries aren’t published. On Windows x64, install the C++ Build Tools, a Windows SDK with `fxc.exe`, and PowerShell 7.2 or newer. Then run:

```powershell
git clone https://github.com/Venuss1337/filavim.git
cd filavim
pwsh -File scripts/windows-build.ps1 -Release
.\target\release\filavim.exe .
```

Pass a file path in place of `.` to open a single file. Press **Space p** in Normal mode to find commands. Use `:Reference` for the searchable offline handbook. On a supported file, the language-tool status opens setup for the matching server. Install or select a tool and approve project trust to activate it. Windows preferences live in `%APPDATA%/filavim-gpui/config.toml`. See [Getting started](docs/GETTING_STARTED.md) for prerequisites, default controls, and first-run setup.

## Editing and project work

- **Code editing.** Normal, Insert and Visual modes, a command bar, Tree-sitter highlighting, language-aware pairs and snippets with numbered fields.
- **Language tools.** Managed servers provide contextual completion, diagnostics, symbol navigation, and server-dependent formatting, rename and code actions.
- **Project navigation.** Browse and manage files in the explorer, work across tabs and nested splits, and preview project-wide search-and-replace changes.
- **Integrated terminal.** Open interactive shell sessions on demand without leaving the editor. [Terminal guide](docs/TERMINAL.md).
- **Changes and recovery.** Stage or unstage Git files and hunks, reopen recent work and restore the last workspace layout. Saves check for external changes, and recovery snapshots preserve eligible unsaved buffers.

[FilaVim’s editing guide](docs/EDITING_AND_SAFETY.md) covers commands and file safety. [Language intelligence](docs/LANGUAGE_INTELLIGENCE.md) lists server integrations and their requirements. [Configuration](docs/CONFIGURATION.md) and [Appearance](docs/APPEARANCE.md) cover keybindings, themes, wallpaper and reduced motion.

## Platform status

**Windows x64** has native desktop smoke coverage and real language-server qualification. **Linux and macOS** run the core test suite in CI. Native desktop qualification on those platforms is still pending. [Testing and qualification](docs/TESTING.md#platform-qualification) records what each check covers.

## Contributing and license

See [Contributing](CONTRIBUTING.md) to find the responsible subsystem, run focused checks, or report a bug. FilaVim is licensed under [GPL-3.0-only](LICENSE). Bundled assets and adapted code are credited in the [third-party notices](THIRD_PARTY_NOTICES.md).
