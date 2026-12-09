//! Native query, selection and confirmation for undoable project replacements.
use super::*;
use crate::{
    gui::{
        project_replace::{OpenSource, Preview, Query, Scan},
        services::{Choice, Row},
    },
    paths,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
pub(super) struct ReplacementView {
    query: Option<(String, bool)>,
    pending: Option<Arc<AtomicBool>>,
    preview: Option<Preview>,
}

impl ReplacementView {
    pub(super) fn cancel(&mut self) {
        self.query = None;
        self.preview = None;
        if let Some(cancelled) = self.pending.take() {
            cancelled.store(true, Ordering::Relaxed);
        }
    }

    /// Whether the previewed match at `index` will be replaced.
    pub(super) fn selected(&self, index: usize) -> bool {
        self.preview
            .as_ref()
            .and_then(|preview| preview.matches.get(index))
            .is_some_and(|entry| entry.selected)
    }
}

impl EditorView {
    pub(super) fn prompt_replacement(
        &mut self,
        pattern: &str,
        regex: bool,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_popup();
        self.replacement.cancel();
        if pattern.is_empty() {
            let name = if regex {
                "ProjectReplaceRegex "
            } else {
                "ProjectReplace "
            };
            self.model.editor.set_mode(Mode::Command);
            self.model.editor.command = name.into();
        } else {
            self.replacement.query = Some((pattern.into(), regex));
            self.model.editor.set_mode(Mode::Command);
            self.model.editor.command = "ReplaceWith ".into();
        }
        self.reconcile_editor_state(cx);
    }

    pub(super) fn scan_replacement(&mut self, replacement: String, cx: &mut Context<Self>) {
        let Some((pattern, regex)) = self.replacement.query.take() else {
            self.model
                .editor
                .notify("Start a project replacement with :ProjectReplace", true);
            return;
        };
        let Some(index) = self.explorer.index.clone() else {
            self.model
                .editor
                .notify("Wait for the project index before searching", true);
            return;
        };

        let open = self
            .model
            .order
            .iter()
            .filter_map(|id| {
                let editor = self.model.get(*id)?;
                let path = editor.buffer.path.as_ref()?;
                Some((
                    paths::path_key(path),
                    OpenSource {
                        id: *id,
                        revision: editor.buffer.revision,
                        disk: editor.buffer.disk_state.clone(),
                        text: editor.buffer.text.clone(),
                    },
                ))
            })
            .collect();

        let mut options = self.model.editor.search_options;
        options.regex = regex;
        let scan = Scan {
            query: Query {
                pattern,
                replacement,
                options,
            },
            open,
            index,
            config: self.model.editor.config.navigation.clone(),
        };
        let cancel = Arc::new(AtomicBool::new(false));
        self.replacement.pending = Some(cancel.clone());
        self.model
            .editor
            .notify("Preparing replacement preview · Esc cancels", false);
        let token = cancel.clone();
        let task = cx
            .background_executor()
            .spawn(async move { scan.run(|| cancel.load(Ordering::Relaxed)) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |v, cx| {
                if v.replacement
                    .pending
                    .as_ref()
                    .is_none_or(|pending| !Arc::ptr_eq(&token, pending))
                {
                    return;
                }
                v.replacement.pending = None;
                match result {
                    Ok(preview) => {
                        v.replacement.preview = Some(preview);
                        v.show_replacements(cx);
                    }
                    Err(error) => v.model.editor.notify(format!("{error:#}"), true),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn show_replacements(&mut self, cx: &mut Context<Self>) {
        let Some(preview) = &self.replacement.preview else {
            self.model
                .editor
                .notify("There is no current replacement preview", true);
            return;
        };
        if preview.matches.is_empty() {
            let qualifier = if preview.truncated {
                " in scanned results"
            } else {
                ""
            };
            self.model.editor.notify(
                format!(
                    "No replacement matches{qualifier} · {} unread or oversized file(s)",
                    preview.skipped
                ),
                preview.skipped > 0,
            );
            return;
        }

        let rows = replacement_rows(preview);
        let qualifier = if preview.truncated {
            " · Incomplete"
        } else {
            ""
        };
        let title =
            format!("Replace preview{qualifier} · Space match · F2 file · Ctrl-Enter apply");
        self.services.show(&self.model, &title, rows);
        cx.notify();
    }

    pub(super) fn toggle_replacement(
        &mut self,
        index: usize,
        whole_file: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(preview) = &mut self.replacement.preview else {
            return;
        };
        let Some(row) = preview.matches.get_mut(index) else {
            return;
        };
        let selected = !row.selected;
        if whole_file {
            let path = row.path.clone();
            for row in preview.matches.iter_mut().filter(|row| row.path == path) {
                row.selected = selected;
            }
        } else {
            row.selected = selected;
        }

        let selected = self
            .services
            .panel
            .as_ref()
            .map_or(index + 1, |panel| panel.selected);
        let rows = replacement_rows(preview);
        if let Some(panel) = &mut self.services.panel {
            panel.rows = rows;
        } else {
            self.show_replacements(cx);
            if let Some(panel) = &mut self.services.panel {
                panel.selected = selected;
            }
        }
        cx.notify();
    }

    pub(super) fn cancel_replacements(&mut self, cx: &mut Context<Self>) -> bool {
        let preview_focused = self.services.panel.as_ref().is_some_and(|panel| {
            panel
                .rows
                .first()
                .is_some_and(|row| matches!(row.choice, Choice::ApplyReplacements))
        });
        let entering_replacement =
            self.replacement.query.is_some() && self.model.editor.mode == Mode::Command;
        if self.replacement.pending.is_none() && !preview_focused && !entering_replacement {
            return false;
        }
        if entering_replacement {
            self.model.editor.command.clear();
            self.model.editor.set_mode(Mode::Normal);
        }
        self.replacement.cancel();
        self.dismiss_popup();
        self.model
            .editor
            .notify("Project replacement cancelled", false);
        cx.notify();
        true
    }

    pub(super) fn apply_replacements(&mut self, cx: &mut Context<Self>) {
        let Some(preview) = &self.replacement.preview else {
            return;
        };
        if paths::path_key(&preview.root) != paths::path_key(&self.services.root) {
            self.model
                .editor
                .notify("Project changed; start a new replacement preview", true);
            return;
        }
        if self.workspace_file_busy() || self.services.workspace_active() {
            self.model.editor.notify(
                "Wait for the file operation before applying replacements",
                true,
            );
            return;
        }

        let selected = preview.select(|path| {
            let id = self.model.find(path)?;
            Some((id, self.model.get(id)?.buffer.revision))
        });
        match selected {
            Ok(selected) => {
                self.replacement.cancel();
                self.services.file_busy = self.workspace_file_busy();
                self.services.workspace_edit_from_preview(
                    &self.model,
                    selected.edit,
                    selected.baselines,
                );
                self.reconcile_editor_state(cx);
            }
            Err(error) => self.model.editor.notify(format!("{error:#}"), true),
        }
        cx.notify();
    }
}

fn replacement_rows(preview: &Preview) -> Vec<Row> {
    let count = preview.matches.iter().filter(|row| row.selected).count();
    let apply = Row {
        label: format!("Apply {count} selected replacement(s)"),
        detail: format!(
            "{} unread or oversized file(s) · Changes remain unsaved",
            preview.skipped
        ),
        choice: Choice::ApplyReplacements,
    };
    std::iter::once(apply)
        .chain(preview.matches.iter().enumerate().map(|(index, row)| Row {
            // The picker draws the checkbox from the preview's selection.
            label: row.label.clone(),
            detail: row.detail.clone(),
            choice: Choice::Replacement(index),
        }))
        .collect()
}
