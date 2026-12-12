//! Presentation of editor commands: readable titles, icons and the key bindings shown
//! beside them. Dispatch stays in `commands`; picker rows still carry the command name.
use crate::{editor::Mode, gui::icons, input::Action};

/// How one command is presented wherever it appears as a choice.
pub(super) struct Entry {
    pub name: &'static str,
    pub title: &'static str,
    pub icon: char,
    /// Keymap action whose current binding is shown as keycaps.
    pub binding: Option<(Mode, Action)>,
    /// Listed by the Commands picker; other entries only lend icons and bindings to
    /// rows built elsewhere, such as explorer actions.
    pub listed: bool,
}

const fn entry(
    name: &'static str,
    title: &'static str,
    icon: char,
    binding: Option<(Mode, Action)>,
) -> Entry {
    Entry {
        name,
        title,
        icon,
        binding,
        listed: true,
    }
}

const fn normal(action: Action) -> Option<(Mode, Action)> {
    Some((Mode::Normal, action))
}

const fn explorer(action: Action) -> Option<(Mode, Action)> {
    Some((Mode::Explorer, action))
}

const fn unlisted(name: &'static str, icon: char, binding: Option<(Mode, Action)>) -> Entry {
    Entry {
        name,
        title: name,
        icon,
        binding,
        listed: false,
    }
}

/// Commands in picker order, grouped by workflow.
pub(super) const ENTRIES: &[Entry] = &[
    entry("Reference", "Editor reference", icons::KEYBOARD, None),
    entry("Movement", "Movement settings", icons::GEAR, None),
    entry(
        "Files",
        "Find files",
        icons::GO_TO_FILE,
        normal(Action::FindFiles),
    ),
    entry(
        "Grep",
        "Search in project",
        icons::SEARCH,
        normal(Action::LiveGrep),
    ),
    entry(
        "Buffers",
        "Open buffers",
        icons::FILES,
        normal(Action::Buffers),
    ),
    entry(
        "RecentFiles",
        "Recent files",
        icons::HISTORY,
        normal(Action::RecentFiles),
    ),
    entry(
        "OpenProject",
        "Open project…",
        icons::FOLDER_OPEN,
        normal(Action::Projects),
    ),
    entry("RecentProjects", "Recent projects", icons::REPO, None),
    entry(
        "Terminal",
        "Toggle terminal",
        icons::TERMINAL,
        normal(Action::Terminal),
    ),
    entry("TerminalNew", "New terminal", icons::ADD, None),
    entry("TerminalFocus", "Focus terminal", icons::TERMINAL, None),
    entry(
        "TerminalNext",
        "Next terminal session",
        icons::ARROW_RIGHT,
        None,
    ),
    entry(
        "TerminalExpand",
        "Expand or restore terminal",
        icons::WINDOW_MAXIMIZE,
        None,
    ),
    entry(
        "TerminalRename",
        "Rename terminal session",
        icons::EDIT,
        None,
    ),
    entry(
        "TerminalClose",
        "Close terminal session",
        icons::CLOSE,
        None,
    ),
    entry("SaveSession", "Save session", icons::SAVE, None),
    entry("RestoreSession", "Restore session", icons::SYNC, None),
    entry("ClearRecent", "Clear recent history", icons::TRASH, None),
    entry(
        "Explorer",
        "Toggle explorer",
        icons::LIST_TREE,
        normal(Action::Explorer),
    ),
    entry("ExplorerActions", "Explorer actions…", icons::TOOLS, None),
    entry("ExplorerRefresh", "Refresh explorer", icons::REFRESH, None),
    entry(
        "ExplorerReveal",
        "Reveal active file in explorer",
        icons::LIST_TREE,
        None,
    ),
    entry(
        "VSplit",
        "Split right",
        icons::SPLIT_RIGHT,
        normal(Action::SplitVertical),
    ),
    entry(
        "Split",
        "Split down",
        icons::SPLIT_DOWN,
        normal(Action::SplitHorizontal),
    ),
    entry(
        "NextPane",
        "Focus next pane",
        icons::ARROW_RIGHT,
        normal(Action::FocusNext),
    ),
    entry(
        "PreviousPane",
        "Focus previous pane",
        icons::ARROW_LEFT,
        normal(Action::FocusPrevious),
    ),
    entry(
        "GrowPane",
        "Grow pane",
        icons::ADD,
        normal(Action::GrowSplit),
    ),
    entry(
        "ShrinkPane",
        "Shrink pane",
        icons::REMOVE,
        normal(Action::ShrinkSplit),
    ),
    entry(
        "ClosePane",
        "Close pane",
        icons::CLOSE,
        normal(Action::CloseView),
    ),
    entry("OnlyPane", "Close other panes", icons::WINDOW, None),
    entry(
        "Snippets",
        "Insert snippet…",
        icons::SNIPPET,
        normal(Action::Snippets),
    ),
    entry(
        "SearchResults",
        "Reopen search results",
        icons::SEARCH,
        None,
    ),
    entry("JumpBack", "Jump back", icons::ARROW_LEFT, None),
    entry("JumpForward", "Jump forward", icons::ARROW_RIGHT, None),
    entry("ProjectReplace", "Replace in project", icons::REPLACE, None),
    entry(
        "ProjectReplaceRegex",
        "Replace in project (regex)",
        icons::REPLACE,
        None,
    ),
    entry(
        "ReplacementPreview",
        "Review replacements",
        icons::DIFF,
        None,
    ),
    entry(
        "Diagnostics",
        "Diagnostics on this line",
        icons::WARNING,
        None,
    ),
    entry(
        "DiagnosticsAll",
        "All diagnostics in file",
        icons::WARNING,
        None,
    ),
    entry("DiagnosticNext", "Next diagnostic", icons::ARROW_DOWN, None),
    entry(
        "DiagnosticPrevious",
        "Previous diagnostic",
        icons::ARROW_UP,
        None,
    ),
    entry(
        "Hover",
        "Show hover information",
        icons::INFO,
        normal(Action::Hover),
    ),
    entry(
        "Definition",
        "Go to definition",
        icons::SYMBOL,
        normal(Action::Definition),
    ),
    entry("Declaration", "Go to declaration", icons::SYMBOL, None),
    entry(
        "TypeDefinition",
        "Go to type definition",
        icons::SYMBOL,
        None,
    ),
    entry(
        "Implementation",
        "Go to implementation",
        icons::SYMBOL,
        normal(Action::Implementation),
    ),
    entry(
        "References",
        "Find references",
        icons::REFERENCES,
        normal(Action::References),
    ),
    entry(
        "DocumentSymbols",
        "Document symbols",
        icons::LIST_TREE,
        None,
    ),
    entry("WorkspaceSymbols", "Workspace symbols", icons::SYMBOL, None),
    entry(
        "CodeActions",
        "Code actions…",
        icons::LIGHTBULB,
        normal(Action::CodeActions),
    ),
    entry(
        "Format",
        "Format document",
        icons::EDIT,
        normal(Action::FormatDocument),
    ),
    entry("FormatRange", "Format selection", icons::EDIT, None),
    entry("LspManager", "Language servers…", icons::SERVER, None),
    entry(
        "LspInfo",
        "Language server status",
        icons::INFO,
        normal(Action::LspInfo),
    ),
    entry(
        "LspRestart",
        "Restart language servers",
        icons::REFRESH,
        None,
    ),
    entry(
        "GitChanges",
        "Git changes",
        icons::SOURCE_CONTROL,
        normal(Action::GitStatus),
    ),
    entry(
        "GitDiff",
        "Diff current file",
        icons::DIFF,
        normal(Action::GitDiff),
    ),
    entry("GitStage", "Stage current file", icons::ADD, None),
    entry("GitUnstage", "Unstage current file", icons::REMOVE, None),
    entry("GitCommit", "Commit staged changes…", icons::COMMIT, None),
    entry("GitStatus", "Git status", icons::SOURCE_CONTROL, None),
    unlisted("Rename", icons::EDIT, normal(Action::RenameSymbol)),
    unlisted("NewFile", icons::NEW_FILE, explorer(Action::CreateFile)),
    unlisted(
        "NewDirectory",
        icons::NEW_FOLDER,
        explorer(Action::CreateDirectory),
    ),
    unlisted("RenameEntry", icons::EDIT, explorer(Action::RenameFile)),
    unlisted("DeleteEntry", icons::TRASH, explorer(Action::DeleteFile)),
];

pub(super) fn lookup(name: &str) -> Option<&'static Entry> {
    ENTRIES.iter().find(|entry| entry.name == name)
}

/// Rows of the Commands picker; the dispatched command name travels in the choice.
pub(super) fn rows() -> Vec<crate::gui::services::Row> {
    ENTRIES
        .iter()
        .filter(|entry| entry.listed)
        .map(|entry| crate::gui::services::Row {
            label: entry.title.into(),
            detail: String::new(),
            choice: crate::gui::services::Choice::Command(entry.name.into()),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI's glob exports its own `test` attribute.
    use std::prelude::v1::test;

    #[test]
    fn listed_commands_are_unique_titled_and_dispatchable() {
        let mut names = std::collections::BTreeSet::new();
        for entry in ENTRIES {
            assert!(names.insert(entry.name), "{} listed twice", entry.name);
            assert!(!entry.title.is_empty());
        }

        let rows = rows();
        assert_eq!(rows.len(), ENTRIES.iter().filter(|e| e.listed).count());
        assert!(rows.iter().all(|row| row.detail.is_empty()));
        assert!(rows.iter().any(|row| matches!(
            &row.choice,
            crate::gui::services::Choice::Command(name) if name == "Files"
        ) && row.label == "Find files"));
        assert!(lookup("NewFile").is_some_and(|entry| !entry.listed));
        assert!(lookup("Unknown").is_none());
    }
}
