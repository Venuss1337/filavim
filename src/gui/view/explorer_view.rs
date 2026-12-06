//! Native project tree commands route resource changes through workspace approval.
use super::*;
use crate::{
    gui::services::{Choice, Row},
    lsp,
};
use serde_json::json;
use std::path::{Component, Path};

impl EditorView {
    pub(super) fn explorer_action(&mut self, action: Action, cx: &mut Context<Self>) {
        match action {
            Action::Refresh => self.refresh_explorer(),
            Action::CreateFile => self.explorer_operation("NewFile", "", cx),
            Action::CreateDirectory => self.explorer_operation("NewDirectory", "", cx),
            Action::RenameFile => self.explorer_operation("RenameEntry", "", cx),
            Action::DeleteFile => self.explorer_operation("DeleteEntry", "", cx),
            Action::ParentDirectory => self.explorer.move_tree(false),
            _ => {}
        }
    }

    pub(super) fn open_explorer_entry(&mut self, index: usize, cx: &mut Context<Self>) {
        self.explorer.focused = true;
        if let Some(path) = self.explorer.activate(index) {
            self.explorer.focused = false;
            self.request(
                Request::Open {
                    path,
                    revision: self.model.editor.buffer.revision,
                },
                cx,
            );
        }
        cx.notify();
    }

    pub(super) fn explorer_actions(&mut self, cx: &mut Context<Self>) {
        let rows = [
            ("New file", "NewFile"),
            ("New directory", "NewDirectory"),
            ("Rename selected entry", "RenameEntry"),
            ("Delete selected entry", "DeleteEntry"),
            ("Refresh", "ExplorerRefresh"),
            ("Reveal active document", "ExplorerReveal"),
        ]
        .into_iter()
        .map(|(label, command)| Row {
            label: label.into(),
            detail: String::new(),
            choice: Choice::Command(command.into()),
        })
        .collect();
        self.services.show(&self.model, "Explorer actions", rows);
        cx.notify();
    }

    pub(super) fn refresh_explorer(&mut self) {
        let config = self.model.editor.config.navigation.clone();
        if self.explorer.index.is_none() {
            self.explorer.open(self.explorer.root.clone(), config);
        } else {
            self.explorer.refresh(config);
        }
    }

    pub(super) fn reveal_document(&mut self) {
        let Some(path) = self.model.editor.buffer.path.clone() else {
            self.model
                .editor
                .notify("The active document has no project path", true);
            return;
        };

        if self.explorer.index.is_none() {
            self.refresh_explorer();
        }
        if !self.explorer.reveal(&path) {
            self.model
                .editor
                .notify("The active document is outside the project", true);
        }
    }

    pub(super) fn explorer_operation(
        &mut self,
        operation: &str,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        if self.workspace_file_busy() || self.services.workspace_active() {
            self.model
                .editor
                .notify("Wait for the current file operation", true);
            return;
        }

        let create = matches!(operation, "NewFile" | "NewDirectory");
        let selected = self.explorer.selected_entry();
        if !create && selected.is_none() {
            self.model
                .editor
                .notify("Select a project entry first", true);
            return;
        }
        if name.is_empty() && operation != "DeleteEntry" {
            self.explorer.focused = false;
            self.model.editor.set_mode(Mode::Command);
            self.model.editor.command = format!("{operation} ");
            self.reconcile_editor_state(cx);
            return;
        }

        let root = self.explorer.root.clone();
        let (base, name) = match (create, name.strip_prefix("./"), selected) {
            (true, Some(name), _) => (root.as_path(), name),
            (true, None, Some(row)) if row.entry.directory => (row.entry.path.as_path(), name),
            (_, _, Some(row)) => (row.entry.path.parent().unwrap_or(&root), name),
            _ => (root.as_path(), name),
        };
        let destination = if operation == "DeleteEntry" {
            None
        } else if valid_entry_name(name) {
            Some(base.join(name))
        } else {
            self.model
                .editor
                .notify("Enter one file or directory name", true);
            return;
        };

        let result = match operation {
            "NewDirectory" => {
                self.run_file_job(
                    io::Job::CreateDirectory {
                        root,
                        path: destination.unwrap(),
                        document: self.model.id(),
                    },
                    cx,
                );
                return;
            }
            "NewFile" => {
                lsp::uri(&destination.unwrap()).map(|uri| json!({"kind": "create", "uri": uri}))
            }
            "RenameEntry" => lsp::uri(&selected.unwrap().entry.path).and_then(|from| {
                lsp::uri(&destination.unwrap())
                    .map(|to| json!({"kind": "rename", "oldUri": from, "newUri": to}))
            }),
            "DeleteEntry" => lsp::uri(&selected.unwrap().entry.path)
                .map(|uri| json!({"kind": "delete", "uri": uri, "options": {"recursive": true}})),
            _ => return,
        };
        match result {
            Ok(change) => {
                self.services.file_busy = self.workspace_file_busy();
                self.services.workspace_edit(
                    &self.model,
                    json!({"documentChanges": [change]}),
                    lsp::Encoding::Utf8,
                    None,
                );
            }
            Err(error) => self.model.editor.notify(format!("{error:#}"), true),
        }
        self.reconcile_editor_state(cx);
    }
}

fn valid_entry_name(name: &str) -> bool {
    !name.contains(['/', '\\', ':', '\0'])
        && matches!(
            Path::new(name).components().next(),
            Some(Component::Normal(_))
        )
}
