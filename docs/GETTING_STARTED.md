# Getting started

FilaVim is currently installed by building from source. Windows x64 is the qualified desktop platform. See [platform qualification](TESTING.md#platform-qualification) for Linux and macOS test coverage.

## Build on Windows x64

1. Install Git, PowerShell 7.2 or newer (`pwsh`), and the current stable Rust toolchain. The project uses Rust edition 2024 and a checked-in dependency lockfile. CI follows stable and the project has no declared minimum supported Rust version.
2. Install Visual Studio Build Tools with **Desktop development with C++** and a Windows 10 or 11 SDK that includes [FXC](https://learn.microsoft.com/en-us/windows/win32/direct3dtools/fxc). Use the Rust `stable-x86_64-pc-windows-msvc` toolchain with these build tools. Use an x64 Developer PowerShell if the native C compiler or linker is missing from your environment.
3. Build and launch from the repository root.

```powershell
git clone https://github.com/Venuss1337/filavim.git
cd filavim
rustup toolchain install stable-x86_64-pc-windows-msvc
rustup override set stable-x86_64-pc-windows-msvc
pwsh -File scripts/windows-build.ps1 -Release
.\target\release\filavim.exe .
```

The [build script](../scripts/windows-build.ps1) looks for an x64 `fxc.exe` under the installed Windows SDK. If the SDK is installed elsewhere, set `GPUI_FXC_PATH` to the full executable path before building. Use `target/release/filavim.exe` for everyday editing.

## Open files and projects

The executable takes one file or directory path. Quote paths containing spaces.
Windows paths can contain Unicode. For example:

```powershell
.\target\release\filavim.exe 'C:\Projects\Café notes\draft.md'
.\target\release\filavim.exe 'C:\Projects\Café notes'
```

Launching with no path restores the previous project and panes by default.
Set `restore_session = false` to start with a blank editor. An explicit path
takes precedence over session restoration. A missing file with an existing
parent opens as a new document and is created when you save. An invalid path
reports an open error.

In Windows Explorer, right-click a file, choose **Open with**, then use
**Choose another app** and the option to select an app on your PC. Browse to
the built `filavim.exe`. Use Windows’ one-time option to leave the existing
association in place.

Inside the editor, **Ctrl+O** opens a file, **Ctrl+Shift+O** opens a folder, and **Ctrl+E** opens or focuses the explorer. **Ctrl+Tab** switches tabs.

The default Normal-mode movement keys are **W/A/S/D**. Press **I** to insert, **Esc** to return to Normal, **V** to select, **U** to undo and **Ctrl+R** to redo. Use **Ctrl+S** or `:w` to save. **Space p** opens the command palette. Use `:help` for a quick shortcut reminder, or `:Reference` for the searchable handbook with your configured keys. See [Editing and file safety](EDITING_AND_SAFETY.md) for search, splits, Git, snippets and recovery.

To change movement keys, open **Commands → Movement settings** or press **Space**, **,** and **Enter** in Normal mode. See [Movement settings](CONFIGURATION.md#movement-settings) for alternatives, conflicts and resets.

## Enable language tools

Open a supported source file. The editor is usable while the syntax and
language workers prepare. Click the language-tool status in the bottom bar or
run `:LspManager` from Normal mode to open its catalog entry. Choose **Install**
and confirm the managed download, or select an existing executable.

Use **Review trust** for a folder whose code and settings you trust. Language
servers run with your permissions and can execute project code. Installation
and project authorization are separate decisions.

Open a supported file in that project and press **Ctrl+Space** in Insert mode to request completion. See [Language intelligence](LANGUAGE_INTELLIGENCE.md) for tool-specific prerequisites, trust, and troubleshooting.

FilaVim runs with defaults on first launch. To customize them, see the [configuration paths and example](CONFIGURATION.md).
