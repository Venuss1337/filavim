# Integrated terminal

Open the terminal with **Space t** in Normal mode or run `:Terminal`. The first
open starts a shell. The same command, or the dock’s hide control, hides the dock
without stopping its sessions. Use **Ctrl+Shift+E** from the terminal to return
focus to the editor while leaving the dock open.

## Work with sessions

- `:TerminalNew` starts another shell. On Windows, use `:TerminalNew pwsh`,
  `:TerminalNew powershell`, or `:TerminalNew cmd` to choose an installed shell.
  On macOS and Linux, use `:TerminalNew shell` for the system shell. In the dock,
  **+** starts the default shell and the arrow beside it lists the others.
- Click a session tab or use `:TerminalNext` to switch. Use `:TerminalRename Build`
  to label the active tab and `:TerminalFocus` to reveal and focus it.
- Drag the divider to resize. Use `:TerminalExpand` or the dock control to expand
  or restore the terminal.
- Use `:TerminalClose`, the tab’s close control or a middle-click on the tab.
  Hover reveals the close control on inactive tabs. Closing a live session asks
  for confirmation. A shell that exits can leave output visible for inspection.

A new shell starts in the project folder or the standalone file’s containing
folder. A running shell keeps its own directory when you switch projects.
FilaVim supports up to six sessions. Closing the editor asks before ending
live sessions. Workspace restoration never starts shells or replays commands.

## Input and display

The terminal supports interactive shell input, ANSI colors and styles,
Unicode, cursor-addressed output, alternate screens and bracketed paste. The
shell owns command-line history. Use the wheel or **Shift+PageUp/PageDown** to
browse scrollback. Drag to select text. Use **Ctrl+Shift+C/V** to copy or paste
(**Command+C/V** on macOS). **Ctrl+C** sends an interrupt to the shell or its
foreground application.

Shell output cannot control the editor clipboard, open links, change the window
title, or run editor commands. Output-driven OSC features, including hyperlinks
and clipboard requests, terminal application mouse reporting, graphics and extended keyboard protocols are outside
the supported terminal surface. Full desktop qualification is focused on
Windows x64. The terminal uses the system ConPTY API (Windows 10 version 1809 or newer). POSIX session teardown uses a terminal hangup and reaps the owned
shell. Detached and separate background jobs can outlive that shell.

## Configure the default shell

In your [user configuration](CONFIGURATION.md), set an executable name on PATH
or an absolute path. Supply arguments as an array of individual strings.
For example:

```toml
[terminal]
shell = "pwsh.exe"
args = ["-NoLogo"]
scrollback = 1000
```

With no shell configured, Windows tries PowerShell, Windows PowerShell, then
Command Prompt. POSIX uses `$SHELL` or `/bin/sh`. Scrollback defaults to 1,000
lines and accepts 0–5,000. Shell changes apply to newly opened sessions.
On Windows, Command Prompt requires a drive-letter directory. Use PowerShell
for a UNC project or open it through a mapped drive.
The editor never starts a terminal just because a project is opened or restored.
