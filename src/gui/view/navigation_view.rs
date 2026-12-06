//! Project and document pickers, cancellable searches and bounded location history.
use super::*;
use crate::{
    gui::services::{Choice, Row},
    lsp::{self, Encoding},
    navigation::{self, Item, Target},
};
use lsp_types::Position;
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const MAX_JUMPS: usize = 96;

#[derive(Clone, PartialEq, Eq)]
struct Location {
    document: u64,
    path: Option<PathBuf>,
    position: Position,
}

#[derive(Default)]
pub(super) struct NavigationView {
    back: VecDeque<Location>,
    forward: VecDeque<Location>,
    search: Option<Arc<AtomicBool>>,
    results: Option<(String, Vec<Row>)>,
}

impl NavigationView {
    fn cancel_search(&mut self) -> bool {
        if let Some(cancelled) = self.search.take() {
            cancelled.store(true, Ordering::Relaxed);
            true
        } else {
            false
        }
    }

    pub(super) fn clear(&mut self) {
        self.cancel_search();
        *self = Self::default();
    }
}

impl EditorView {
    fn current_location(&self) -> Location {
        let buffer = &self.model.editor.buffer;
        Location {
            document: self.model.id(),
            path: buffer.path.clone(),
            position: lsp::position(&buffer.text, buffer.cursor, Encoding::Utf32),
        }
    }

    fn navigate_pane(&mut self, other_pane: bool, cx: &mut Context<Self>) -> bool {
        if self.workspace_file_busy() || self.services.workspace_active() {
            self.model
                .editor
                .notify("Wait for the current file operation", true);
            return false;
        }
        if !other_pane {
            return true;
        }

        if let Some(pane) = self.model.panes.neighbor(false) {
            self.activate_pane(pane, cx)
        } else {
            let previous = self.model.panes.active();
            self.pane_action(Action::SplitVertical, cx);
            self.model.panes.active() != previous
        }
    }

    pub(super) fn navigate_to(
        &mut self,
        target: NavigationTarget,
        other_pane: bool,
        cx: &mut Context<Self>,
    ) {
        let origin = self.current_location();
        if self.navigate_pane(other_pane, cx) {
            push_location(&mut self.navigation.back, origin);
            self.navigation.forward.clear();
            self.open_at(target, cx);
        }
    }

    pub(super) fn navigate_buffer(
        &mut self,
        document: u64,
        other_pane: bool,
        cx: &mut Context<Self>,
    ) {
        let origin = self.current_location();
        if self.navigate_pane(other_pane, cx) && self.model.switch(document) {
            push_location(&mut self.navigation.back, origin);
            self.navigation.forward.clear();
            self.reconcile_editor_state(cx);
        }
    }

    fn open_at(&mut self, target: NavigationTarget, cx: &mut Context<Self>) {
        let path = target.path.clone();
        self.destination = Some(target);
        self.request(
            Request::Open {
                path,
                revision: self.model.editor.buffer.revision,
            },
            cx,
        );
    }

    pub(super) fn jump_history(&mut self, back: bool, cx: &mut Context<Self>) {
        if !self.navigate_pane(false, cx) {
            return;
        }
        let current = self.current_location();
        let (source, destination) = if back {
            (&mut self.navigation.back, &mut self.navigation.forward)
        } else {
            (&mut self.navigation.forward, &mut self.navigation.back)
        };
        let Some(location) = source.pop_back() else {
            self.model
                .editor
                .notify("There is no location in that direction", false);
            return;
        };
        push_location(destination, current);

        if self.model.switch(location.document) {
            let editor = &mut self.model.editor;
            if let Ok(at) = lsp::offset(&editor.buffer.text, location.position, Encoding::Utf32) {
                editor.buffer.cursor = at;
                editor.buffer.snap_cursor();
            } else {
                editor.notify("Original location changed in the document", true);
            }
            self.reconcile_editor_state(cx);
        } else if let Some(path) = location.path {
            self.open_at(
                NavigationTarget {
                    path,
                    position: location.position,
                    encoding: Encoding::Utf32,
                },
                cx,
            );
        } else {
            self.model
                .editor
                .notify("That untitled document has been closed", true);
        }
    }

    pub(super) fn project_search(&mut self, query: String, grep: bool, cx: &mut Context<Self>) {
        let Some(index) = self.explorer.index.clone() else {
            self.model.editor.notify(
                "Project index is loading. Try again once the explorer is ready.",
                true,
            );
            if !self.explorer.visible {
                self.refresh_explorer();
            }
            return;
        };

        let config = self.model.editor.config.navigation.clone();
        let title = if grep { "Project grep" } else { "Files" };
        self.search_picker(title, cx, move |cancel| {
            let cancelled = || cancel.load(Ordering::Relaxed);
            let result = if grep {
                navigation::grep(&index, &query, &config, cancelled)
            } else {
                navigation::SearchResults {
                    matches: navigation::rank(&index.files, &query, config.max_results, cancelled),
                    message: if index.truncated {
                        "Project index is truncated".into()
                    } else {
                        String::new()
                    },
                }
            };
            let rows = result
                .matches
                .into_iter()
                .filter_map(|result| {
                    let item = result.item;
                    let Target::File(path) = item.target else {
                        return None;
                    };
                    Some(Row {
                        label: item.label,
                        detail: item.detail,
                        choice: Choice::Location {
                            path,
                            position: Position::new(item.line as u32, item.column as u32),
                            encoding: Encoding::Utf32,
                        },
                    })
                })
                .collect();
            (rows, result.message)
        });
    }

    pub(super) fn buffer_picker(&mut self, query: String, cx: &mut Context<Self>) {
        let items: Vec<_> = self
            .model
            .order
            .iter()
            .filter_map(|id| {
                let editor = self.model.get(*id)?;
                let label = editor
                    .buffer
                    .path
                    .as_ref()
                    .map_or_else(|| "Untitled".into(), |path| path.display().to_string());
                Some(Item {
                    label,
                    target: Target::Buffer(*id),
                    line: 0,
                    column: 0,
                    detail: if editor.buffer.dirty() {
                        "Unsaved changes".into()
                    } else {
                        String::new()
                    },
                })
            })
            .collect();
        let limit = self.model.editor.config.navigation.max_results;
        self.search_picker("Buffers", cx, move |cancel| {
            let rows = navigation::rank(&items, &query, limit, || cancel.load(Ordering::Relaxed))
                .into_iter()
                .filter_map(|result| {
                    let item = result.item;
                    let Target::Buffer(id) = item.target else {
                        return None;
                    };
                    Some(Row {
                        label: item.label,
                        detail: item.detail,
                        choice: Choice::Buffer(id),
                    })
                })
                .collect();
            (rows, String::new())
        });
    }

    fn search_picker(
        &mut self,
        title: &'static str,
        cx: &mut Context<Self>,
        run: impl FnOnce(Arc<AtomicBool>) -> (Vec<Row>, String) + Send + 'static,
    ) {
        self.navigation.cancel_search();
        self.dismiss_popup();
        let cancel = Arc::new(AtomicBool::new(false));
        self.navigation.search = Some(cancel.clone());
        let token = cancel.clone();
        self.model
            .editor
            .notify(format!("{title} · Searching · Esc cancels"), false);

        let task = cx.background_executor().spawn(async move { run(cancel) });
        cx.spawn(async move |view, cx| {
            let (rows, message) = task.await;
            let _ = view.update(cx, |v, cx| {
                if v.navigation
                    .search
                    .as_ref()
                    .is_none_or(|pending| !Arc::ptr_eq(&token, pending))
                {
                    return;
                }
                v.navigation.search = None;
                let status = if rows.is_empty() && message.is_empty() {
                    "No results".into()
                } else {
                    message
                };
                let has_results = !rows.is_empty();
                v.navigation.results = Some((title.into(), rows));
                if has_results {
                    v.reopen_search_results(cx);
                }
                let invalid = status.starts_with("Invalid regex:");
                v.model.editor.notify(status, invalid);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn reopen_search_results(&mut self, cx: &mut Context<Self>) {
        let Some((title, rows)) = &self.navigation.results else {
            self.model
                .editor
                .notify("There are no recent search results", false);
            return;
        };
        let rows = rows
            .iter()
            .filter(|row| match row.choice {
                Choice::Buffer(id) => self.model.get(id).is_some(),
                _ => true,
            })
            .cloned()
            .collect();
        self.services.show(&self.model, title, rows);
        cx.notify();
    }

    pub(super) fn cancel_navigation_search(&mut self, cx: &mut Context<Self>) -> bool {
        if self.navigation.cancel_search() {
            self.model.editor.notify("Search cancelled", false);
            cx.notify();
            true
        } else {
            false
        }
    }
}

fn push_location(history: &mut VecDeque<Location>, location: Location) {
    if history.back() == Some(&location) {
        return;
    }
    if history.len() == MAX_JUMPS {
        history.pop_front();
    }
    history.push_back(location);
}
