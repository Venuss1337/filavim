//! Handbook topics organized by task. Palette-backed commands share binding metadata
//! with their picker rows, while editor actions read the current document's keymap.
use super::{Action, Mode, icons};
use crate::input::Keymap;

pub(super) struct Topic {
    pub title: &'static str,
    pub aliases: &'static str,
    pub icon: char,
    pub intro: &'static str,
    pub entries: &'static [Entry],
}

pub(super) struct Entry {
    pub title: &'static str,
    pub detail: &'static str,
    pub command: &'static str,
    binding: Binding,
}

enum Binding {
    Palette,
    Configured(Mode, Action),
    Window(&'static str),
}

impl Entry {
    pub fn keys<'a>(&self, keymap: &'a Keymap) -> Option<&'a str> {
        if let Binding::Window(keys) = self.binding {
            return Some(keys);
        }
        let (mode, action) = self.configured_binding()?;
        keymap.sequence(mode, action)
    }

    pub fn configured_binding(&self) -> Option<(Mode, Action)> {
        match self.binding {
            Binding::Configured(mode, action) => Some((mode, action)),
            Binding::Palette => {
                let (name, _) = crate::editor::command_parts(self.command.trim_start_matches(':'));
                super::super::command_palette::lookup(name)?.binding
            }
            Binding::Window(_) => None,
        }
    }
}

const fn command(title: &'static str, example: &'static str, detail: &'static str) -> Entry {
    Entry {
        title,
        detail,
        command: example,
        binding: Binding::Palette,
    }
}

const fn key(title: &'static str, mode: Mode, action: Action, detail: &'static str) -> Entry {
    Entry {
        title,
        detail,
        command: "",
        binding: Binding::Configured(mode, action),
    }
}

/// Native window and panel accelerators whose routing does not consult the keymap.
const fn shortcut(
    title: &'static str,
    keys: &'static str,
    example: &'static str,
    detail: &'static str,
) -> Entry {
    Entry {
        title,
        detail,
        command: example,
        binding: Binding::Window(keys),
    }
}

const MOVEMENT: Entry = command(
    "Movement settings",
    ":Movement",
    "Choose a mode, then select a shortcut to change it. You can also add a key or restore an action’s defaults.",
);

pub(super) const TOPICS: &[Topic] = &[
    Topic {
        title: "Essentials",
        aliases: "beginner start basic open edit save close quit",
        icon: icons::FILE,
        intro: "Open a file, make a change, and save it. Commands start with a colon in Normal mode and run when you press Enter.",
        entries: &[
            shortcut(
                "Open a file",
                "ctrl-o",
                r#":e "notes this week.md""#,
                "Pick a file or type a path. Opening another file keeps other documents available in their tabs.",
            ),
            command(
                "Make an untitled document",
                ":new",
                "Start a new buffer. Give it a path when you save.",
            ),
            key(
                "Start typing",
                Mode::Normal,
                Action::Insert,
                "Insert mode accepts ordinary text, paste, and platform text composition.",
            ),
            shortcut(
                "Save the current document",
                "ctrl-s",
                ":w",
                "Use :w notes.md to name an untitled file, or Ctrl+Shift+S to choose a destination.",
            ),
            shortcut(
                "Close the current tab",
                "ctrl-w",
                ":bd",
                "Closing a modified document offers Save, Discard, and Cancel. Use :qa to close the application.",
            ),
            key(
                "Discover commands",
                Mode::Normal,
                Action::Palette,
                "The command palette lists project and editing actions. Type to filter and use Enter to choose.",
            ),
            command(
                "Keep a few keys nearby",
                ":help",
                "Quick help shows common actions. Use its Reference button to return to this handbook.",
            ),
        ],
    },
    Topic {
        title: "Modal editing",
        aliases: "normal insert visual movement selection yank register undo redo vim operator",
        icon: icons::KEYBOARD,
        intro: "Normal mode moves and acts on text, Insert mode enters text, and Visual mode extends a selection as you move.",
        entries: &[
            MOVEMENT,
            key(
                "Move up",
                Mode::Normal,
                Action::Up,
                "Keep the current column when possible.",
            ),
            key(
                "Move left",
                Mode::Normal,
                Action::Left,
                "Move to the previous grapheme.",
            ),
            key(
                "Move down",
                Mode::Normal,
                Action::Down,
                "Keep the current column when possible.",
            ),
            key(
                "Move right",
                Mode::Normal,
                Action::Right,
                "Move to the next grapheme.",
            ),
            key(
                "Next word",
                Mode::Normal,
                Action::WordForward,
                "Jump to the beginning of the next word. Use the paired backward action to reverse direction.",
            ),
            key(
                "Select text",
                Mode::Normal,
                Action::Visual,
                "Enter Visual mode, then move to extend the selection. Typing an opening delimiter can surround it.",
            ),
            key(
                "Return to Normal mode",
                Mode::Insert,
                Action::Normal,
                "Leave Insert mode. A completion menu may consume the first Escape while it is open.",
            ),
            key(
                "Copy selection",
                Mode::Visual,
                Action::Copy,
                "Copy selected text and update the editor register. In Normal mode, Copy works on the current line.",
            ),
            key(
                "Cut selection",
                Mode::Visual,
                Action::Cut,
                "Remove the selection and store it for pasting.",
            ),
            key(
                "Paste from register",
                Mode::Normal,
                Action::Paste,
                "Paste the editor register. A linewise register pastes below the current line.",
            ),
            key(
                "Delete the current line",
                Mode::Normal,
                Action::DeleteLine,
                "Remove the whole line in one operation.",
            ),
            key(
                "Undo an edit",
                Mode::Normal,
                Action::Undo,
                "Undo the latest editing transaction, including a group of typed characters.",
            ),
            key(
                "Redo an edit",
                Mode::Normal,
                Action::Redo,
                "Reapply an undone transaction until a new edit starts another branch.",
            ),
        ],
    },
    Topic {
        title: "Files and projects",
        aliases: "folder directory tree explorer create rename delete recents restore history workspace",
        icon: icons::FOLDER_OPEN,
        intro: "Open a folder to work across its files, or open a standalone document directly.",
        entries: &[
            command(
                "Open a project folder",
                ":OpenProject",
                "Choose a directory to open its explorer, search its files, and use project-scoped tools.",
            ),
            command(
                "Show the file tree",
                ":Explorer",
                "Use Ctrl+E to focus the explorer. Right-click a row to see file actions, or open :ExplorerActions.",
            ),
            command(
                "Create a file",
                ":NewFile ./notes.md",
                "The dot prefix creates the file at the project root. With a selection, a bare name creates an entry inside the selected directory or beside the selected file. Use :NewDirectory for a folder.",
            ),
            command(
                "Rename a file or folder",
                ":RenameEntry",
                "Select an entry from the tree. Renames and deletes go through workspace approval. Use :DeleteEntry to request deletion with a retained backup.",
            ),
            command(
                "Reopen a recent file",
                ":RecentFiles notes",
                "Type part of its name to filter. Use :RecentProjects to switch back to another folder.",
            ),
            command(
                "Restore a previous workspace",
                ":RestoreSession",
                "The last session remembers open tabs and panes. :SaveSession records the current arrangement. Set restore_session = false for a blank start. Unsaved text is handled by recovery.",
            ),
        ],
    },
    Topic {
        title: "Tabs and splits",
        aliases: "pane panel split horizontally vertically side by side resize focus buffers",
        icon: icons::SPLIT_RIGHT,
        intro: "A tab owns a document. Panes can show separate files or different places in the same file, with edits and undo shared across its panes.",
        entries: &[
            command(
                "Switch documents",
                ":Buffers",
                "Choose an open buffer. Ctrl+Tab cycles tabs, and Ctrl+Shift+Tab cycles backward.",
            ),
            command(
                "Split right",
                ":VSplit",
                "Open a side-by-side pane. Choose another tab to display it in the focused pane.",
            ),
            command(
                "Split down",
                ":Split",
                "Open a pane below the current pane. Repeat to make nested splits.",
            ),
            command(
                "Move between panes",
                ":NextPane",
                "Click the target pane, or use :PreviousPane to go in the opposite direction.",
            ),
            command(
                "Resize a split",
                ":GrowPane",
                "Drag the divider or use :ShrinkPane to make the focused pane smaller.",
            ),
            command(
                "Close the focused pane",
                ":ClosePane",
                "Closing a pane preserves its document and any unsaved edits. :OnlyPane keeps the focused pane and closes its neighbors.",
            ),
        ],
    },
    Topic {
        title: "Search and navigation",
        aliases: "find text grep fuzzy filter go to line file function symbols back forward",
        icon: icons::SEARCH,
        intro: "Use document search for the current buffer, a picker for project matches, or symbol commands when your language server supports them.",
        entries: &[
            shortcut(
                "Find text in this document",
                "ctrl-f",
                ":find config",
                "Search for a literal term or use :find-regex for a pattern. F3 and Shift+F3 step between matches.",
            ),
            command(
                "Find a file by name",
                ":Files parser",
                "Search the project index by name or path. Enter opens the file and Ctrl+Enter opens it in another pane.",
            ),
            command(
                "Search across project files",
                ":Grep TODO|FIXME",
                "Search project contents with a regular expression. Open a match or use :SearchResults to return to the last result list.",
            ),
            command(
                "Find named symbols",
                ":DocumentSymbols",
                "Navigate the current file by symbol, or use :WorkspaceSymbols config to search symbols across the workspace.",
            ),
            command(
                "Return to a previous location",
                ":JumpBack",
                "Step backward through recorded jumps. Use :JumpForward to retrace your steps, or type :42 to move to a line by number.",
            ),
        ],
    },
    Topic {
        title: "Replacement",
        aliases: "replace across files project wide substitution regex captures search and replace",
        icon: icons::REPLACE,
        intro: "A document replacement edits the current buffer. A project replacement previews changes across files and keeps the accepted edits in their buffers for review.",
        entries: &[
            shortcut(
                "Replace the current match",
                "ctrl-h",
                ":replace new_name",
                "Find the old text first. The replacement uses your current search options.",
            ),
            command(
                "Replace all document matches",
                ":replace-all new_name",
                "Apply the replacement in one undoable edit. With a regex search, use ${1} or ${name} to insert a capture.",
            ),
            command(
                "Preview replacements across files",
                ":ProjectReplace old_name",
                "Enter the replacement when prompted. Toggle matches with Space, inspect a diff with F1, and apply with Ctrl+Enter. Save affected documents after review.",
            ),
            command(
                "Replace using captures across files",
                ":ProjectReplaceRegex item_(\\d+)",
                "Enter entry_${1} at the prompt to keep the captured digits. An edit or disk change can invalidate the preview. Reopen it with :ReplacementPreview.",
            ),
        ],
    },
    Topic {
        title: "Language intelligence",
        aliases: "language server lsp install setup trust authorization autocomplete diagnostics rename format hover",
        icon: icons::SERVER,
        intro: "Syntax highlighting is available independently. Completion, navigation and other language features use the installed server and its advertised capabilities.",
        entries: &[
            command(
                "Set up the recommended tool",
                ":LspManager",
                "Open a source file and use its language-tool status to jump to the matching manager entry. Review the server and choose Install. Managed tools download only on request.",
            ),
            command(
                "Authorize a project",
                ":LspManager",
                "Choose Trust project for LSP in the manager. Installation and workspace trust are separate. A trusted server can run project code with your permissions.",
            ),
            key(
                "Request completion",
                Mode::Insert,
                Action::Complete,
                "Open suggestions in Insert mode. Choose a row and accept it with the configured completion keys. Documentation is available with F1 in a narrow window.",
            ),
            command(
                "Inspect a symbol",
                ":Hover",
                "Read information about the symbol at the cursor. Use :Definition, :Implementation, or :References for navigation.",
            ),
            command(
                "Inspect diagnostics",
                ":DiagnosticsAll",
                "Open all diagnostics for the file. :Diagnostics shows the current line. :DiagnosticNext and :DiagnosticPrevious move among findings.",
            ),
            command(
                "Format source",
                ":Format",
                "Format the document using a capable server. :FormatRange formats the selected range.",
            ),
            command(
                "Rename a symbol",
                ":Rename new_name",
                "Position the cursor on the symbol. Text edits stay unsaved in their affected buffers. Some workspace changes require approval.",
            ),
            command(
                "Apply a suggested fix",
                ":CodeActions",
                "Choose a quick fix or refactor applicable to the cursor or selection. Review any workspace approval before proceeding.",
            ),
        ],
    },
    Topic {
        title: "Terminal",
        aliases: "shell console pty powershell cmd command prompt cargo build interrupt copy paste",
        icon: icons::COMMAND,
        intro: "Open an interactive shell when you need one. A terminal keeps the directory it started in, even after you switch projects.",
        entries: &[
            command(
                "Open or hide the terminal",
                ":Terminal",
                "The first open starts a shell. Hiding the panel leaves its sessions running.",
            ),
            command(
                "Start another shell",
                ":TerminalNew pwsh",
                "Choose an available shell or use :TerminalNew without an argument to start the configured default. Click a session tab or use :TerminalNext to switch.",
            ),
            shortcut(
                "Return focus to the editor",
                "ctrl-shift-e",
                ":TerminalFocus",
                "While the terminal is focused, typing reaches the shell. Use Ctrl+C to interrupt a running command.",
            ),
            command(
                "Name a session",
                ":TerminalRename Build",
                "Choose a name that helps you find the shell later.",
            ),
            command(
                "Expand the terminal",
                ":TerminalExpand",
                "Drag the upper divider to resize the panel, or expand it to give an interactive program more room.",
            ),
            shortcut(
                "Paste into the terminal",
                "ctrl-shift-v",
                "",
                "Select terminal text with the mouse and use Ctrl+Shift+C to copy. Paste goes to the active shell.",
            ),
            command(
                "Close a terminal session",
                ":TerminalClose",
                "Review the confirmation before interrupting an active session. Sessions do not run again after application restart.",
            ),
        ],
    },
    Topic {
        title: "Git",
        aliases: "source control status staged unstage diff hunk commit index version control",
        icon: icons::SOURCE_CONTROL,
        intro: "Git actions use the on-disk files and repository index. Save your changes before staging them.",
        entries: &[
            command(
                "Review working and staged changes",
                ":GitChanges",
                "Choose a file and a staged or working-tree diff. Inspect the selected hunk with F1, or use Enter to stage an unstaged hunk or unstage a staged one.",
            ),
            command(
                "Stage a saved file",
                ":GitStage",
                "Stage the current file from disk. Use :GitUnstage to remove it from the index.",
            ),
            command(
                "Commit the index",
                ":GitCommit",
                "Enter a commit message after reviewing staged changes.",
            ),
        ],
    },
    Topic {
        title: "Snippets",
        aliases: "template abbreviation expand placeholders tabstop tab stops",
        icon: icons::SNIPPET,
        intro: "Use snippets for repeatable code patterns, with numbered fields you can fill in place.",
        entries: &[
            command(
                "Browse and insert snippets",
                ":Snippets",
                "Filter by name or prefix. Press F1 to preview the expansion and Enter to insert it.",
            ),
            shortcut(
                "Move through fields",
                "tab",
                "",
                "Tab advances and Shift+Tab goes back. Escape leaves the snippet. Edits to one mirrored field propagate to its other occurrences.",
            ),
            command(
                "Add your own snippets",
                "",
                r#"In snippets.json next to the configuration file, define e.g. {"Log":{"prefix":"log","body":"console.log(${1:value});$0"}}. An optional scope lists language IDs."#,
            ),
        ],
    },
    Topic {
        title: "Appearance",
        aliases: "theme fathom cyberdream rose pine light dark muted wallpaper transparency cursor motion font accessibility",
        icon: icons::GEAR,
        intro: "Fathom is the default palette. Change appearance from the command line or use the matching setting in config.toml.",
        entries: &[
            command(
                "Choose a palette or variant",
                ":set theme.variant=light",
                "Fathom and Cyberdream support Dark, Muted, and Light. Use :set theme.name=rose-pine-moon for Rosé Pine Moon.",
            ),
            command(
                "Set a wallpaper",
                ":set background.image=wallpapers/aurora.webp",
                "PNG, JPEG, and WebP are supported. Relative paths start from your configuration directory. The default backdrop is a procedural aurora.",
            ),
            command(
                "Adjust translucency",
                ":set theme.transparent=false",
                "Use opaque panels, or adjust editor_opacity, popup_opacity, and sidebar_opacity under theme.surfaces.",
            ),
            command(
                "Change type size",
                ":set font_size=20",
                "FilaVim uses Agave Nerd Font Mono for code and scales chrome with the configured font size.",
            ),
            command(
                "Reduce motion",
                ":set cursor.reduced_motion=true",
                "Use a static cursor and reduce overlay motion. For a moving cursor with less stretch, decrease cursor.trail_size.",
            ),
        ],
    },
    Topic {
        title: "Safety and recovery",
        aliases: "dirty unsaved external modification conflict overwritten reload copy crash restore backup destructive data",
        icon: icons::SHIELD,
        intro: "FilaVim checks file identity and content before saving. Local recovery snapshots protect eligible unsaved buffers after an interrupted session.",
        entries: &[
            command(
                "Resolve an outside edit",
                ":w",
                "If the file changed on disk, choose Reload to take the external version, Keep to continue editing, or Save copy to preserve a separate file. Overwrite requires another confirmation.",
            ),
            command(
                "Recover unsaved work",
                "",
                "At startup, choose Recover for abandoned snapshots. They open as unsaved buffers. The usual conflict checks apply when you save.",
            ),
            command(
                "Review destructive project actions",
                "",
                "File and language-tool operations that need approval show their planned changes. Read the approval before confirming and follow the reported backup location if part of an operation fails.",
            ),
        ],
    },
    Topic {
        title: "Configuration",
        aliases: "settings options config toml indentation spaces tabs bindings remap leader startup",
        icon: icons::GEAR,
        intro: "Settings are optional. FilaVim runs with defaults until you change them.",
        entries: &[
            MOVEMENT,
            command(
                "Locate the preferences file",
                "",
                "On Windows, use %APPDATA%/filavim-gpui/config.toml. On macOS and Linux, use $XDG_CONFIG_HOME/filavim-gpui/config.toml or ~/.config/filavim-gpui/config.toml. FILAVIM_GPUI_CONFIG overrides the path.",
            ),
            command(
                "Adjust editing preferences",
                ":set tab_width=2",
                "Set expand_tabs for spaces or tabs. Disable detect_indentation if you want to enforce your settings regardless of a file's contents.",
            ),
            command(
                "Customize bindings by mode",
                "",
                r#"Under [keybindings.normal], add "space z" = "save" to assign that action. Use "noop" to disable a binding. The reference shows shortcuts from the active keymap."#,
            ),
            command(
                "Tune language and project tools",
                "",
                "Use [completion] and [pairs] to customize automatic suggestions and delimiters. [lsp], [navigation], and [git] configure the corresponding services.",
            ),
        ],
    },
];
