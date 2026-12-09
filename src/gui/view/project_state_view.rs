//! Session startup, explicit history actions and persistence acknowledgement.
use super::*;
use crate::{
    background::LatestWorker,
    gui::{
        project_state::{ProjectState, RecentKind, Session},
        services::{Choice, Row},
    },
    navigation::{Item, Target},
};
use std::path::Path;

type WriteResult = async_channel::Receiver<anyhow::Result<()>>;
type StateWriter = LatestWorker<(ProjectState, async_channel::Sender<anyhow::Result<()>>), ()>;

#[derive(Default)]
pub(super) struct ProjectStateView {
    state: ProjectState,
    writer: Option<StateWriter>,
    close_session: Option<Session>,
    history_generation: u64,
}

impl EditorView {
    pub(in crate::gui) fn start_project_state(
        &mut self,
        initial: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let path = crate::config::Config::path().with_file_name("project-state.json");
        let storage = path.clone();
        let task = cx
            .background_executor()
            .spawn(async move { ProjectState::read(&storage) });
        self.prompt = true;
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |v, cx| {
                v.prompt = false;
                match result {
                    Ok(state) => v.project_state.state = state,
                    Err(error) => v
                        .model
                        .editor
                        .notify(format!("Cannot read project history: {error:#}"), true),
                }
                v.project_state.writer = Some(LatestWorker::new(
                    move |(state, response): (
                        ProjectState,
                        async_channel::Sender<anyhow::Result<()>>,
                    ),
                          _| {
                        let _ = response.try_send(state.write(&path));
                    },
                ));

                if let Some(path) = initial {
                    v.open_initial(path, cx);
                } else if v.project_state.state.session.is_some() {
                    v.restore_project_session(cx);
                } else {
                    v.reconcile_editor_state(cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn persist_project_state(&self) -> Option<WriteResult> {
        let worker = self.project_state.writer.as_ref()?;
        let (sender, receiver) = async_channel::bounded(1);
        worker.submit((self.project_state.state.clone(), sender));
        Some(receiver)
    }

    fn persist_recents(&self, cx: &mut Context<Self>) {
        let Some(written) = self.persist_project_state() else {
            return;
        };
        cx.spawn(async move |view, cx| {
            if let Ok(Err(error)) = written.recv().await {
                let _ = view.update(cx, |v, cx| {
                    v.toast(
                        crate::gui::toast::Category::Error,
                        "Project history",
                        &error.to_string(),
                        cx,
                    );
                });
            }
        })
        .detach();
    }

    pub(super) fn record_recent(
        &mut self,
        kind: RecentKind,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        if self.project_state.state.record(kind, path) {
            self.project_state.history_generation += 1;
            self.persist_recents(cx);
        }
    }

    pub(super) fn clear_recents(&mut self, cx: &mut Context<Self>) {
        self.project_state.state.clear();
        self.project_state.history_generation += 1;
        self.persist_recents(cx);
        self.model
            .editor
            .notify("Recent files and projects cleared", false);
    }

    pub(super) fn has_recents(&self, kind: RecentKind) -> bool {
        !self.project_state.state.recent(kind).is_empty()
    }

    pub(super) fn show_recents(&mut self, kind: RecentKind, query: String, cx: &mut Context<Self>) {
        self.project_state.history_generation += 1;
        let generation = self.project_state.history_generation;
        let origin = self.completion_position();
        let entries = self.project_state.state.recent(kind).to_vec();
        let task = cx.background_executor().spawn(async move {
            let items: Vec<_> = entries
                .into_iter()
                .map(|path| {
                    let available = kind.available(&path);
                    let label = crate::paths::display_path(&path);
                    let mut item = Item::file(path, label);
                    item.detail = if available {
                        String::new()
                    } else {
                        "Unavailable".into()
                    };
                    item
                })
                .collect();
            crate::navigation::rank(&items, &query, 64, || false)
        });

        cx.spawn(async move |view, cx| {
            let matches = task.await;
            let _ = view.update(cx, |v, cx| {
                if v.project_state.history_generation != generation
                    || v.completion_position() != origin
                {
                    return;
                }
                let rows = matches
                    .into_iter()
                    .filter_map(|result| {
                        let item = result.item;
                        let Target::File(path) = item.target else {
                            return None;
                        };
                        Some(Row {
                            label: item.label,
                            detail: item.detail,
                            choice: Choice::Recent { kind, path },
                        })
                    })
                    .collect();
                let title = match kind {
                    RecentKind::File => "Recent files · Delete removes an entry",
                    RecentKind::Project => "Recent projects · Delete removes an entry",
                };
                v.services.show(&v.model, title, rows);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn remove_recent(&mut self, kind: RecentKind, path: &Path, cx: &mut Context<Self>) {
        self.project_state.state.remove(kind, path);
        self.persist_recents(cx);
        self.show_recents(kind, String::new(), cx);
    }

    pub(super) fn open_recent(&mut self, kind: RecentKind, path: PathBuf, cx: &mut Context<Self>) {
        if self.workspace_file_busy() || self.services.workspace_active() {
            self.model
                .editor
                .notify("Wait for the current file operation", true);
            return;
        }

        self.prompt = true;
        let task = cx.background_executor().spawn(async move {
            let resolved = crate::files::resolve_path(&path)?;
            anyhow::ensure!(
                kind.available(&resolved),
                "Recent path is unavailable: {}",
                resolved.display()
            );
            Ok::<_, anyhow::Error>(resolved)
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |v, cx| {
                v.prompt = false;
                if v.files.quitting {
                    return;
                }
                match result {
                    Ok(path) => match kind {
                        RecentKind::File => v.request(
                            Request::Open {
                                path,
                                revision: v.model.editor.buffer.revision,
                            },
                            cx,
                        ),
                        RecentKind::Project => v.open_project(path, cx),
                    },
                    Err(error) => {
                        v.model.editor.notify(error.to_string(), true);
                        v.reconcile_editor_state(cx);
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn open_project(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.dismiss_popup();
        self.services.restart();
        self.replacement.cancel();
        self.navigation.clear();
        self.services.root = root.clone();
        self.explorer
            .open(root.clone(), self.model.editor.config.navigation.clone());
        self.record_recent(RecentKind::Project, root, cx);
        self.reconcile_editor_state(cx);
    }

    pub(super) fn save_project_session(&mut self, cx: &mut Context<Self>) {
        self.project_state.state.session = Some(Session::capture(&self.services.root, &self.model));
        self.persist_recents(cx);
        self.model.editor.notify("Session recorded", false);
    }

    pub(super) fn capture_session_on_close(&mut self) {
        self.project_state.close_session = Some(Session::capture(&self.services.root, &self.model));
    }

    pub(super) fn prepare_session_on_close(&mut self) {
        self.project_state.state.session = Some(
            self.project_state
                .close_session
                .take()
                .unwrap_or_else(|| Session::capture(&self.services.root, &self.model)),
        );
    }

    pub(super) fn restore_project_session(&mut self, cx: &mut Context<Self>) {
        if self.workspace_file_busy()
            || self.services.workspace_active()
            || !self.model.dirty_ids().is_empty()
        {
            self.model.editor.notify(
                "Finish pending operations and save dirty buffers before restoring a session",
                true,
            );
            return;
        }
        let Some(session) = self.project_state.state.session.clone() else {
            self.model
                .editor
                .notify("There is no saved workspace session", true);
            return;
        };

        self.prompt = true;
        let task = cx
            .background_executor()
            .spawn(async move { session.load() });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |v, cx| {
                v.prompt = false;
                if v.files.quitting {
                    return;
                }
                let result = result.and_then(|mut loaded| {
                    let docs = loaded.documents(&v.model)?;
                    Ok((docs, loaded.session.root, loaded.missing))
                });
                match result {
                    Ok((docs, root, missing)) => {
                        v.model = docs;
                        v.viewport = TextViewport::new();
                        v.parked_viewports.clear();
                        v.split_bounds.clear();
                        v.open_project(root, cx);
                        v.viewport.follow_cursor = false;
                        if missing > 0 {
                            v.model.editor.notify(
                                format!("Session restored; {missing} unavailable tab(s) skipped"),
                                true,
                            );
                        }
                    }
                    Err(error) => v
                        .model
                        .editor
                        .notify(format!("Cannot restore session: {error:#}"), true),
                }
                v.poll_recovery(cx);
                cx.notify();
            });
        })
        .detach();
    }
}
