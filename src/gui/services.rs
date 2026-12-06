//! Document-aware coordination of syntax, LSP runtimes and native popup state.
//!
//! [`Services::update`] schedules/synchronizes work; [`Services::poll`] drains
//! results on the UI thread with bounded server-event collection. Expensive
//! response preparation shares a keyed worker. Document/revision/request identity
//! is checked before publication; completion additionally owns a reusable typing
//! session in [`super::completion`]. GPUI drawing stays in the native view.
mod analysis;
mod requests;
mod responses;
mod servers;
mod workspace;

pub use analysis::{Diagnostic, DiagnosticReport, SyntaxSnapshot};
pub use requests::Kind;
pub use servers::RuntimeInfo;
pub use workspace::{WorkspaceApproval, apply_plan, reconcile_workspace};

use super::documents::Documents;
use crate::lsp::Encoding;
use analysis::{DiagnosticStore, DocumentSyntax};
use requests::PendingRequests;
use responses::{Prepared, ResponseWorker, clean};
use serde_json::Value;
use servers::ServerRuntimes;
use std::{collections::BTreeSet, path::PathBuf};
use workspace::WorkspaceEdits;

#[derive(Default)]
struct ServerPoll {
    changed: bool,
    retry_completion: bool,
}

#[derive(Clone)]
pub enum Choice {
    Text,
    Signature(Vec<std::ops::Range<usize>>),
    Buffer(u64),
    #[cfg(feature = "native")]
    Recent {
        kind: super::project_state::RecentKind,
        path: PathBuf,
    },
    Command(String),
    Replacement(usize),
    ApplyReplacements,
    Location {
        path: PathBuf,
        position: lsp_types::Position,
        encoding: Encoding,
    },
    Position(lsp_types::Position, Encoding),
    Completion(Value),
    Edit(Value),
    Action(RoutedAction),
}

#[derive(Clone)]
pub struct RoutedAction {
    pub value: Value,
    pub server: String,
    pub encoding: Encoding,
    pub resolved: bool,
}

#[derive(Clone)]
pub struct Row {
    pub label: String,
    pub detail: String,
    pub choice: Choice,
}

#[derive(Clone)]
pub struct Panel {
    pub title: String,
    pub request: u64,
    pub server: Option<String>,
    pub presentation: super::popup::Presentation,
    pub rows: Vec<Row>,
    pub selected: usize,
    pub document: u64,
    pub revision: u64,
    pub cursor: usize,
    pub encoding: Encoding,
    pub kind: Kind,
    pub mode: crate::editor::Mode,
}

/// Editor-thread coordinator. Call [`Self::update`] after logical changes and
/// [`Self::poll`] on worker wakes. Both return without waiting for a reply.
pub struct Services {
    workspace: WorkspaceEdits,
    pub file_busy: bool,
    pub workspace_changed: bool,
    pub renamed_paths: Vec<(PathBuf, PathBuf)>,

    pub notifications: std::collections::VecDeque<super::toast::Notification>,
    manager_notified: bool,

    pub root: PathBuf,
    pub manager: crate::lsp_manager::Manager,

    syntax: DocumentSyntax,
    runtimes: ServerRuntimes,
    diagnostics: DiagnosticStore,
    pending: PendingRequests,
    preparation: ResponseWorker,

    serial: u64,
    pub message: Option<String>,

    shutting_down: bool,

    pub panel: Option<Panel>,
    pub signature: Option<Panel>,
    completion: Option<super::completion::Session>,
    #[cfg(feature = "perf")]
    completion_input: Option<std::time::Instant>,
    accept_when_ready: Option<(u64, usize)>,
}

impl Services {
    pub fn new(root: PathBuf) -> Self {
        Self {
            workspace: Default::default(),
            file_busy: false,
            workspace_changed: false,
            renamed_paths: Vec::new(),
            notifications: Default::default(),
            manager_notified: false,
            manager: crate::lsp_manager::Manager::new(root.clone()),
            root,
            syntax: Default::default(),
            runtimes: Default::default(),
            pending: Default::default(),
            preparation: Default::default(),
            diagnostics: Default::default(),
            panel: None,
            serial: 0,
            message: None,
            shutting_down: false,
            completion: None,
            signature: None,
            #[cfg(feature = "perf")]
            completion_input: None,
            accept_when_ready: None,
        }
    }

    fn notification(&mut self, category: super::toast::Category, title: &str, message: &str) {
        // Bound undelivered notices independently of transport/event queue sizes.
        if self.notifications.len() == 16 {
            self.notifications.pop_front();
        }
        self.notifications
            .push_back(super::toast::Notification::new(category, title, message));
    }

    pub fn update(&mut self, docs: &Documents) {
        if self.shutting_down || self.workspace_executing() {
            return;
        }

        let live: BTreeSet<_> = docs.order.iter().copied().collect();
        self.syntax.retain_documents(&live);
        self.diagnostics
            .retain_documents(&live, &mut self.preparation);
        for editor in docs.panes.documents().filter_map(|id| docs.get(id)) {
            self.syntax.schedule(editor);
        }
        self.reconcile_language_ui(docs);

        self.synchronize_servers(docs, &live);
    }

    /// Consume ready work and report whether visible state changed.
    /// Server collection rotates its starting point and yields after its budget;
    /// additional work wakes the view again instead of waiting for an idle timer.
    pub fn poll(&mut self, docs: &mut Documents) -> bool {
        let reaped = self.runtimes.reap_stopped(&mut self.preparation);

        let mut changed = self.poll_manager(docs);
        changed |= self.syntax.poll(docs);
        let transport = self.poll_language_servers(docs);
        changed |= transport.changed;
        changed |= self.publish_prepared(docs);
        if transport.retry_completion {
            self.request_completion(docs, false);
        }
        if reaped || self.runtimes.retry_due() {
            self.update(docs);
            changed = true;
        }

        changed
    }

    fn publish_prepared(&mut self, docs: &mut Documents) -> bool {
        let mut changed = false;
        let workspace_result = self.workspace.take_result();
        let ready = self.preparation.take_ready();

        // Collect both sources before publication: applying a workspace result may enqueue new work.
        if let Some(result) = workspace_result {
            self.publish_workspace(docs, result);
            changed = true;
        }

        for result in ready {
            match result {
                Prepared::Diagnostics {
                    publication,
                    items,
                    truncated,
                } => {
                    changed |= self.publish_diagnostics(docs, publication, items, truncated);
                }
                Prepared::Panel(pending, rows) => {
                    changed |= self.publish_feature_reply(docs, pending, rows);
                }
            }
        }

        changed
    }

    pub fn show(&mut self, docs: &Documents, title: &str, rows: Vec<Row>) {
        self.signature = None;
        self.serial += 1;
        self.panel = Some(Panel {
            title: title.into(),
            request: self.serial,
            server: None,
            presentation: if rows.iter().all(|r| matches!(r.choice, Choice::Text)) {
                super::popup::Presentation::InformationCentered
            } else {
                super::popup::Presentation::Picker
            },
            rows,
            selected: 0,
            document: docs.id(),
            revision: docs.editor.buffer.revision,
            cursor: docs.editor.buffer.cursor,
            encoding: Encoding::Utf16,
            kind: Kind::Hover,
            mode: docs.editor.mode,
        });
    }
}

/// Format potentially large Git results on the same background task that executes Git.
pub fn git_rows(event: crate::git::Event) -> (String, Vec<Row>) {
    match event {
        crate::git::Event::Message(message) => (clean(&message, 8192), Vec::new()),
        crate::git::Event::State { state, .. } => {
            let count = state.files.len();
            (
                format!(
                    "Git · {} · {} files{}",
                    state.branch,
                    count,
                    if count > 2000 {
                        " (first 2000 shown)"
                    } else {
                        ""
                    }
                ),
                state
                    .files
                    .into_iter()
                    .take(2000)
                    .map(|(path, status)| Row {
                        label: format!("{} {}", status, clean(&path.to_string_lossy(), 1024)),
                        detail: String::new(),
                        choice: Choice::Location {
                            path,
                            position: lsp_types::Position::new(0, 0),
                            encoding: Encoding::Utf16,
                        },
                    })
                    .collect(),
            )
        }
        crate::git::Event::Diff(state) => (
            "Git diff (bounded preview)".into(),
            state
                .hunks
                .into_iter()
                .take(200)
                .map(|h| Row {
                    label: clean(&h.patch, 8192),
                    detail: String::new(),
                    choice: Choice::Text,
                })
                .collect(),
        ),
        _ => ("Git operation completed".into(), Vec::new()),
    }
}

#[cfg(test)]
mod tests;
