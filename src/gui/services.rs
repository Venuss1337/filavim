//! Document-aware coordination of syntax, LSP runtimes and native popup state.
//!
//! [`Services::update`] schedules/synchronizes work; [`Services::poll`] drains
//! results on the UI thread with bounded server-event collection. Expensive
//! response preparation shares a keyed worker. Document/revision/request identity
//! is checked before publication; completion additionally owns a reusable typing
//! session in [`super::completion`]. GPUI drawing stays in the native view.
mod analysis;
mod responses;
mod servers;
pub use servers::RuntimeInfo;
use servers::ServerRuntimes;
#[derive(Default)]
struct ServerPoll {
    changed: bool,
    retry_completion: bool,
}
mod workspace;
use workspace::WorkspaceEdits;
pub use workspace::{WorkspaceApproval, apply_plan, reconcile_workspace};

pub use analysis::{Diagnostic, DiagnosticReport, SyntaxSnapshot};
use analysis::{DiagnosticStore, DocumentSyntax};

use super::{completion::apply_completion, documents::Documents};
use crate::{
    background::{self, KeyedWorker},
    buffer::Buffer,
    lsp::{self, Encoding},
};
use responses::{Job, Prepared, clean, completion_row, prepare};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::atomic::Ordering,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Completion,
    Resolve,
    Hover,
    Definition,
    Declaration,
    TypeDefinition,
    References,
    Implementation,
    Signature,
    Formatting,
    RangeFormatting,
    DocumentSymbols,
    WorkspaceSymbols,
    Rename,
    Actions,
    ActionResolve,
    Execute,
}

impl Kind {
    pub fn method(self) -> &'static str {
        match self {
            Self::Completion => "textDocument/completion",
            Self::Resolve => "completionItem/resolve",
            Self::Hover => "textDocument/hover",
            Self::Definition => "textDocument/definition",
            Self::Declaration => "textDocument/declaration",
            Self::TypeDefinition => "textDocument/typeDefinition",
            Self::References => "textDocument/references",
            Self::Implementation => "textDocument/implementation",
            Self::Signature => "textDocument/signatureHelp",
            Self::Formatting => "textDocument/formatting",
            Self::RangeFormatting => "textDocument/rangeFormatting",
            Self::DocumentSymbols => "textDocument/documentSymbol",
            Self::WorkspaceSymbols => "workspace/symbol",
            Self::Rename => "textDocument/rename",
            Self::Actions => "textDocument/codeAction",
            Self::ActionResolve => "codeAction/resolve",
            Self::Execute => "workspace/executeCommand",
        }
    }
}

#[derive(Clone)]
pub enum Choice {
    Text,
    Signature(Vec<std::ops::Range<usize>>),
    Buffer(u64),
    Command(String),
    Location {
        path: PathBuf,
        position: lsp_types::Position,
        encoding: Encoding,
    },
    Position(lsp_types::Position, Encoding),
    Completion(Value),
    Edit(Value),
    Action(Value),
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

#[derive(Clone)]
struct Pending {
    id: u64,
    server: String,
    document: u64,
    revision: u64,
    cursor: usize,
    kind: Kind,
    encoding: Encoding,
    candidate: Option<String>,
    #[cfg(feature = "perf")]
    started: std::time::Instant,
    #[cfg(feature = "perf")]
    prepared: std::time::Instant,

    source_revision: u64,
    snapshot: ropey::Rope,
    session: u64,
    incomplete: bool,
    parent: u64,
    selected: usize,
    mode: crate::editor::Mode,
}

fn same_document_uri(a: &str, b: &str) -> bool {
    a == b
        || match (lsp::path(a), lsp::path(b)) {
            (Ok(a), Ok(b)) => crate::paths::path_key(&a) == crate::paths::path_key(&b),
            _ => false,
        }
}

/// UI-side service state, including lazy servers, syntax snapshots and popup sessions.
/// Call `update` after logical changes and `poll` on worker wakes; neither waits
/// for a server reply. Installation state is owned separately by `manager`.
pub struct Services {
    workspace: WorkspaceEdits,
    pub file_busy: bool,
    pub workspace_changed: bool,

    pub notifications: std::collections::VecDeque<super::toast::Notification>,
    manager_notified: bool,

    pub root: PathBuf,
    pub manager: crate::lsp_manager::Manager,

    syntax: DocumentSyntax,

    runtimes: ServerRuntimes,
    pending: BTreeMap<u64, Pending>,
    preparation: Option<KeyedWorker<String, Job, Prepared>>,

    diagnostics: DiagnosticStore,

    pub panel: Option<Panel>,
    pub signature: Option<Panel>,

    serial: u64,
    pub epoch: u64,
    pub message: Option<String>,

    shutting_down: bool,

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
            notifications: Default::default(),
            manager_notified: false,
            manager: crate::lsp_manager::Manager::new(root.clone()),
            root,
            syntax: Default::default(),
            runtimes: Default::default(),
            pending: BTreeMap::new(),
            preparation: None,
            diagnostics: Default::default(),
            panel: None,
            serial: 0,
            epoch: 0,
            message: None,
            shutting_down: false,
            completion: None,
            signature: None,
            #[cfg(feature = "perf")]
            completion_input: None,
            accept_when_ready: None,
        }
    }

    fn submit(&mut self, key: String, job: Job) {
        self.preparation
            .get_or_insert_with(|| KeyedWorker::new(prepare))
            .submit(key, job);
    }

    fn retire<T: Send + 'static>(&mut self, value: T) {
        self.preparation
            .get_or_insert_with(|| KeyedWorker::new(prepare))
            .retire(value);
    }

    fn notification(&mut self, category: super::toast::Category, title: &str, message: &str) {
        // Bound undelivered notices independently of transport/event queue sizes.
        if self.notifications.len() == 16 {
            self.notifications.pop_front();
        }
        self.notifications
            .push_back(super::toast::Notification::new(category, title, message));
    }

    fn reconcile_language_ui(&mut self, docs: &Documents) {
        let editor = &docs.editor;
        let compatible = self.completion.as_ref().is_some_and(|session| {
            editor.mode == session.mode && session.compatible(docs.id(), &editor.buffer)
        });

        if compatible {
            if self
                .completion
                .as_ref()
                .is_some_and(|c| c.revision != editor.buffer.revision)
            {
                self.accept_when_ready = None;
            }

            if let Some(session) = &mut self.completion {
                session.advance(&editor.buffer);
            }
            if self.panel.as_ref().is_none_or(|p| {
                p.revision != editor.buffer.revision || p.cursor != editor.buffer.cursor
            }) {
                self.publish_completion(docs);
            }
        } else if let Some(old) = self.completion.take() {
            self.retire(old);

            if self
                .panel
                .as_ref()
                .is_some_and(|p| p.kind == Kind::Completion)
            {
                self.panel = None;
            }
        }

        // Cancel obsolete requests before they can install a popup or an edit.
        let stale: Vec<_> = self
            .pending
            .iter()
            .filter(|(_, p)| {
                if p.kind == Kind::Completion {
                    return !self
                        .completion
                        .as_ref()
                        .is_some_and(|c| c.id == p.session && c.document == docs.id());
                }

                if p.kind == Kind::Resolve
                    && self.completion.as_ref().is_none_or(|c| c.id != p.parent)
                {
                    return true;
                }

                docs.id() != p.document
                    || editor.buffer.revision != p.revision
                    || editor.buffer.cursor != p.cursor
                    || editor.mode != p.mode
            })
            .map(|(id, _)| *id)
            .collect();

        for id in stale {
            if let Some(p) = self.pending.remove(&id)
                && let Some(s) = self.runtimes.active.get(&p.server)
            {
                s.client.cancel(id);
            }
        }

        if self.panel.as_ref().is_some_and(|p| {
            docs.id() != p.document
                || editor.buffer.revision != p.revision
                || editor.mode != p.mode
                || editor.buffer.cursor != p.cursor
        }) {
            self.panel = None;
        }

        if self.signature.as_ref().is_some_and(|p| {
            p.document != docs.id()
                || p.revision != editor.buffer.revision
                || p.cursor != editor.buffer.cursor
                || p.mode != editor.mode
        }) {
            self.signature = None;
        }
    }

    pub fn update(&mut self, docs: &Documents) {
        if self.shutting_down || self.workspace_executing() {
            return;
        }

        let live: BTreeSet<_> = docs.order.iter().copied().collect();
        self.syntax.retain_documents(&live);
        for report in self.diagnostics.remove_closed(&live) {
            self.preparation
                .get_or_insert_with(|| KeyedWorker::new(prepare))
                .retire(report);
        }
        self.syntax.retain_worker_documents(&live);
        self.syntax.schedule(&docs.editor);
        self.reconcile_language_ui(docs);

        self.synchronize_servers(docs, &live);
    }

    fn install_information(&mut self, kind: Kind, panel: Option<Panel>) {
        if kind == Kind::Signature
            && self
                .panel
                .as_ref()
                .is_some_and(|p| p.kind == Kind::Completion)
        {
            self.signature = panel;
        } else {
            self.signature = None;
            self.panel = panel;
        }
    }

    fn publish_completion(&mut self, docs: &Documents) {
        if self.completion.is_some()
            && self
                .panel
                .as_ref()
                .is_some_and(|p| p.kind == Kind::Signature)
        {
            self.signature = self.panel.take();
        }

        let Some(session) = &mut self.completion else {
            return;
        };

        if self
            .panel
            .as_ref()
            .is_some_and(|p| p.kind != Kind::Completion)
        {
            return;
        }

        let selected = self
            .panel
            .as_ref()
            .and_then(|p| p.rows.get(p.selected))
            .and_then(super::completion::identity)
            .map(str::to_owned);
        let selected_label = self
            .panel
            .as_ref()
            .and_then(|p| p.rows.get(p.selected))
            .and_then(|row| match &row.choice {
                Choice::Completion(v) => v["label"].as_str(),
                _ => None,
            })
            .map(str::to_owned);
        let mut rows = session.rows(&docs.editor.buffer, &docs.editor.config.completion.matching);
        session.lifecycle = if rows.is_empty() {
            super::completion::Lifecycle::Empty
        } else {
            super::completion::Lifecycle::Visible
        };

        if let Some(old) = self.panel.as_ref().and_then(|p| p.rows.get(p.selected))
            && let Some(current) = rows
                .iter_mut()
                .find(|r| super::completion::identity(r) == super::completion::identity(old))
            && !old.detail.is_empty()
        {
            current.detail = old.detail.clone();
        }

        if rows.is_empty() {
            self.panel = self.signature.take();
            return;
        }

        #[cfg(feature = "perf")]
        if !session.presented {
            crate::perf::record("completion.first_available", session.started.elapsed());
            session.presented = true;
        }

        let selected = selected
            .and_then(|id| {
                rows.iter()
                    .position(|r| super::completion::identity(r) == Some(id.as_str()))
            })
            .or_else(|| {
                selected_label.and_then(|label| {
                    rows.iter().position(
                        |row| matches!(&row.choice, Choice::Completion(v) if v["label"] == label),
                    )
                })
            })
            .unwrap_or(0);
        let provider = match &rows[selected].choice {
            Choice::Completion(v) => v["filavimProvider"].as_str(),
            _ => None,
        };
        let encoding = provider
            .and_then(|key| session.sources.get(key))
            .map_or(Encoding::Utf16, |s| s.encoding);
        self.panel = Some(Panel {
            title: "Completion".into(),
            request: session.id,
            server: provider.map(str::to_owned),
            presentation: super::popup::Presentation::Completion,
            rows,
            selected,
            document: docs.id(),
            revision: docs.editor.buffer.revision,
            cursor: docs.editor.buffer.cursor,
            encoding,
            kind: Kind::Completion,
            mode: docs.editor.mode,
        });
    }

    /// Publish reusable/local candidates before asynchronously refreshing providers.
    /// `manual` permits explicit invocation outside automatic Insert-mode triggers.
    pub fn request_completion(&mut self, docs: &Documents, manual: bool) {
        if self.workspace_active() {
            return;
        }

        #[cfg(feature = "perf")]
        let input = if manual {
            self.completion_input.take();
            None
        } else {
            self.completion_input.take()
        };

        self.runtimes.manual_start = true;
        self.update(docs);
        let editor = &docs.editor;
        if editor.mode != crate::editor::Mode::Insert && !manual {
            return;
        }

        let Some(path) = &editor.buffer.path else {
            return;
        };

        if self.completion.is_none() {
            self.serial += 1;
            self.completion = Some(super::completion::Session::new(
                self.serial,
                docs.id(),
                &editor.buffer,
                editor.mode,
            ));

            #[cfg(feature = "perf")]
            if let Some(at) = input {
                self.completion
                    .as_mut()
                    .expect("session initialized")
                    .started = at;
            }
        }

        let local_key = super::completion::LOCAL_TYPES;

        if !self.completion.as_ref().is_some_and(|s| s.local_checked) {
            self.completion
                .as_mut()
                .expect("session initialized")
                .local_checked = true;
            let rows: Vec<_> = super::completion_context::keywords(&editor.buffer)
                .iter()
                .map(|word| {
                    completion_row(json!({"label":word,"insertText":word,"kind":14,
                    "detail":"TypeScript type keyword · local","filavimResolved":true}))
                })
                .collect();

            if !rows.is_empty() {
                self.completion
                    .as_mut()
                    .expect("session initialized")
                    .sources
                    .insert(
                        local_key.into(),
                        super::completion::Source {
                            rows,
                            text: editor.buffer.text.clone(),
                            revision: editor.buffer.revision,
                            encoding: Encoding::Utf16,
                            incomplete: false,
                            query: String::new(),
                        },
                    );
                self.publish_completion(docs);
            }
        }

        if manual {
            let ids: Vec<_> = self
                .pending
                .iter()
                .filter(|(_, p)| p.kind == Kind::Completion)
                .map(|(id, _)| *id)
                .collect();

            for id in ids {
                if let Some(p) = self.pending.remove(&id)
                    && let Some(server) = self.runtimes.active.get(&p.server)
                {
                    server.client.cancel(id);
                }
            }
        }

        let session = self.completion.as_ref().expect("session initialized");
        let preceding_char = editor
            .buffer
            .cursor
            .checked_sub(1)
            .map(|at| editor.buffer.text.char(at).to_string());
        let mut requests = Vec::new();

        for (key, server) in &self.runtimes.active {
            if !server.ready
                || server.stopped
                || !server.documents.contains_key(&docs.id())
                || !supports(&server.capabilities, Kind::Completion)
            {
                continue;
            }

            // A slow valid request can still supply the narrowed query. Do not starve it by
            // cancelling on every keystroke, and never queue a second request behind it.
            if self
                .pending
                .values()
                .any(|p| p.kind == Kind::Completion && p.server == *key && p.session == session.id)
            {
                continue;
            }

            let source = session.sources.get(key);
            let visible = self.panel.as_ref().is_some_and(|panel| {
                panel.rows.iter().any(|row| {
                matches!(&row.choice, Choice::Completion(v) if v["filavimProvider"] == key.as_str())
            })
            });

            if !manual
                && source.is_some_and(|s| {
                    s.reusable(&editor.buffer, &session.query)
                        && (s.revision == editor.buffer.revision || visible)
                })
            {
                continue;
            }

            let trigger = preceding_char.as_ref().filter(|c| {
                server.capabilities["completionProvider"]["triggerCharacters"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(c)))
            });
            let context = if source.is_some_and(|s| s.incomplete) {
                json!({"triggerKind":3})
            } else if let Some(c) = trigger {
                json!({"triggerKind":2,"triggerCharacter":c})
            } else {
                json!({"triggerKind":1})
            };

            requests.push((key.clone(), server.encoding, context));
        }

        let session_id = session.id;

        for (key, encoding, context) in requests {
            self.serial += 1;
            let id = self.serial;
            let params = json!({
                "textDocument": {"uri": lsp::uri(path).unwrap_or_default()},
                "position": lsp::position(&editor.buffer.text, editor.buffer.cursor, encoding),
                "context": context
            });
            self.runtimes.active[&key]
                .client
                .request(id, Kind::Completion.method(), params);
            self.pending.insert(
                id,
                Pending {
                    id,
                    server: key,
                    document: docs.id(),
                    revision: editor.buffer.revision,
                    cursor: editor.buffer.cursor,
                    kind: Kind::Completion,
                    encoding,
                    source_revision: editor.buffer.revision,
                    snapshot: editor.buffer.text.clone(),
                    session: session_id,
                    incomplete: false,
                    candidate: None,
                    #[cfg(feature = "perf")]
                    started: std::time::Instant::now(),
                    #[cfg(feature = "perf")]
                    prepared: std::time::Instant::now(),
                    parent: 0,
                    selected: 0,
                    mode: editor.mode,
                },
            );
        }
    }

    #[cfg(feature = "perf")]
    pub fn note_completion_input(&mut self, at: std::time::Instant) {
        self.completion_input = Some(at);
    }

    pub fn completion_query(&self) -> &str {
        self.completion.as_ref().map_or("", |c| c.query.as_str())
    }

    pub fn automatic_completion(&mut self, docs: &Documents) {
        let editor = &docs.editor;

        if editor.mode != crate::editor::Mode::Insert
            || !editor.config.completion.enabled
            || !editor.config.completion.auto_trigger
        {
            return;
        }

        let prefix_chars = editor.buffer.cursor - super::completion::prefix(&editor.buffer);
        let preceding_char = editor
            .buffer
            .cursor
            .checked_sub(1)
            .map(|at| editor.buffer.text.char(at).to_string());
        let trigger = preceding_char.as_ref().is_some_and(|c| {
            self.runtimes.active.values().any(|s| {
                s.capabilities["completionProvider"]["triggerCharacters"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(c)))
            })
        });
        let type_position = prefix_chars == 0
            && editor.config.completion.minimum_prefix <= 1
            && !super::completion_context::keywords(&editor.buffer).is_empty();
        if trigger
            || type_position
            || prefix_chars >= editor.config.completion.minimum_prefix.max(1)
        {
            self.request_completion(docs, false);
        }
    }

    pub fn request(&mut self, docs: &Documents, kind: Kind, mut extra: Option<Value>) {
        let preferred = extra
            .as_mut()
            .and_then(Value::as_object_mut)
            .and_then(|v| v.remove("filavimServer"))
            .and_then(|v| v.as_str().map(str::to_owned));
        if kind == Kind::Completion {
            self.request_completion(docs, extra.is_none());
            return;
        }

        self.runtimes.manual_start = true;
        self.update(docs);
        let e = &docs.editor;
        let path = e.buffer.path.as_ref();
        if path.is_none() && kind != Kind::Execute {
            self.message = Some("Save this document before requesting language services".into());
            return;
        }

        // Ruff takes precedence for actions and whole-document formatting.
        let prefer_ruff = matches!(
            kind,
            Kind::Actions | Kind::ActionResolve | Kind::Execute | Kind::Formatting
        );
        let executing_on_preferred_server = kind == Kind::Execute && preferred.is_some();
        let Some((key, server)) = self
            .runtimes
            .active
            .iter()
            .filter(|(key, server)| {
                preferred.as_ref().is_none_or(|preferred| preferred == *key)
                    && server.ready
                    && !server.stopped
                    && (executing_on_preferred_server
                        || server.documents.contains_key(&e.document_id))
                    && supports(&server.capabilities, kind)
            })
            .min_by_key(|(_, server)| (server.id == "ruff") != prefer_ruff)
        else {
            let message = if self.manager.has_snapshot && !self.manager.snapshot.trusted {
                "Trust this project in :LspManager to start language servers"
            } else {
                "Language server unavailable or initializing; use :LspRestart to retry"
            };

            self.message = Some(message.into());
            return;
        };

        let uri = path.and_then(|p| lsp::uri(p).ok()).unwrap_or_default();
        let position = lsp::position(&e.buffer.text, e.buffer.cursor, server.encoding);
        let mut params = match kind {
            Kind::References => json!({
                "textDocument": {"uri": uri},
                "position": position,
                "context": {"includeDeclaration": true}
            }),
            Kind::Formatting | Kind::RangeFormatting => {
                let mut formatting = json!({
                    "textDocument": {"uri": uri},
                    "options": {"tabSize": e.config.tab_width, "insertSpaces": e.config.expand_tabs}
                });

                if kind == Kind::RangeFormatting {
                    let selection = e.selection().unwrap_or(e.buffer.cursor..e.buffer.cursor);
                    formatting["range"] = json!(lsp::selection_range(
                        &e.buffer.text,
                        selection,
                        server.encoding
                    ));
                }

                formatting
            }
            Kind::WorkspaceSymbols => json!({"query": ""}),
            Kind::Actions => json!({
                "textDocument": {"uri": uri},
                "position": position,
                "range": {"start": position, "end": position},
                "context": {"diagnostics": []}
            }),
            Kind::ActionResolve | Kind::Execute => json!({}),
            _ => json!({"textDocument": {"uri": uri}, "position": position}),
        };

        if let Some(extra) = extra
            && let Some(object) = extra.as_object()
        {
            for (k, v) in object {
                params[k] = v.clone();
            }
        }

        if kind == Kind::Execute
            && !server.capabilities["executeCommandProvider"]["commands"]
                .as_array()
                .is_some_and(|commands| commands.iter().any(|c| c == &params["command"]))
        {
            self.message = Some("Server command was not advertised; nothing was executed".into());
            return;
        }

        let cancelled: Vec<_> = self
            .pending
            .iter()
            .filter(|(_, p)| p.document == docs.id() && p.kind == kind)
            .map(|(id, _)| *id)
            .collect();

        for id in cancelled {
            if let Some(p) = self.pending.remove(&id)
                && let Some(s) = self.runtimes.active.get(&p.server)
            {
                s.client.cancel(id);
            }
        }

        let (key, encoding) = (key.clone(), server.encoding);
        self.serial += 1;
        let id = self.serial;
        self.runtimes.active[&key]
            .client
            .request(id, kind.method(), params);
        self.pending.insert(
            id,
            Pending {
                id,
                server: key,
                document: docs.id(),
                revision: e.buffer.revision,
                cursor: e.buffer.cursor,
                kind,
                encoding,
                source_revision: e.buffer.revision,
                snapshot: e.buffer.text.clone(),
                session: 0,
                incomplete: false,
                candidate: None,
                #[cfg(feature = "perf")]
                started: std::time::Instant::now(),
                #[cfg(feature = "perf")]
                prepared: std::time::Instant::now(),
                parent: 0,
                selected: 0,
                mode: e.mode,
            },
        );
    }

    /// Consume ready work and report whether visible state changed.
    /// Server collection rotates its starting point and yields after its budget;
    /// additional work wakes the view again instead of waiting for an idle timer.
    pub fn poll(&mut self, docs: &mut Documents) -> bool {
        self.runtimes.reap_stopped(|client| {
            self.preparation
                .get_or_insert_with(|| KeyedWorker::new(prepare))
                .retire(client)
        });

        let mut changed = self.poll_manager(docs);
        changed |= self.syntax.poll(docs, &mut self.epoch);
        let transport = self.poll_language_servers(docs);
        changed |= transport.changed;
        changed |= self.publish_prepared(docs);
        if transport.retry_completion {
            self.request_completion(docs, false);
        }
        if self.runtimes.retry_due() {
            self.update(docs);
            changed = true;
        }

        changed
    }

    fn receive_reply(
        &mut self,
        docs: &Documents,
        id: u64,
        result: Value,
        error: Option<String>,
        effects: &mut ServerPoll,
    ) {
        if let Some(p) = self.pending.get(&id).cloned() {
            #[cfg(feature = "perf")]
            if p.kind == Kind::Completion {
                crate::perf::record("completion.lsp", p.started.elapsed());
            }
            if let Some(error) = error {
                self.pending.remove(&id);
                // Typing while a request is pending is coalesced. If that
                // older request fails, dispatch the newer state once rather
                // than silently losing the input that was coalesced into it.
                effects.retry_completion |= p.kind == Kind::Completion
                    && p.revision != docs.editor.buffer.revision
                    && docs.editor.config.completion.enabled
                    && docs.editor.config.completion.auto_trigger
                    && self.completion.as_ref().is_some_and(|c| {
                        c.id == p.session
                            && c.mode == docs.editor.mode
                            && c.compatible(docs.id(), &docs.editor.buffer)
                    });
                self.message = Some(error);
                effects.changed = true;
            } else {
                self.submit(
                    format!("r:{}:{}:{:?}", p.server, p.document, p.kind),
                    Job::Reply {
                        pending: p,
                        value: result,
                    },
                );
            }
        } else {
            self.retire(result);
        }
    }

    fn publish_prepared(&mut self, docs: &mut Documents) -> bool {
        let mut changed = false;
        let mut ready = Vec::new();

        let workspace_result = self.workspace.take_result();

        if let Some(worker) = &mut self.preparation {
            const MAX_PREPARED_RESULTS_PER_POLL: usize = 16;
            for _ in 0..MAX_PREPARED_RESULTS_PER_POLL {
                if let Some(r) = worker.poll() {
                    ready.push(r);
                } else {
                    break;
                }
            }
        }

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
                Prepared::Panel(p, mut rows) => {
                    if p.kind == Kind::Execute {
                        changed = true;
                    }
                    #[cfg(feature = "perf")]
                    if p.kind == Kind::Completion {
                        crate::perf::record("completion.prepared_to_update", p.prepared.elapsed());
                    }
                    if p.kind == Kind::Resolve {
                        if let Some(Row {
                            choice: Choice::Completion(v),
                            ..
                        }) = rows.first_mut()
                        {
                            let source = super::completion::Source {
                                rows: Vec::new(),
                                text: p.snapshot.clone(),
                                revision: p.source_revision,
                                encoding: p.encoding,
                                incomplete: false,
                                query: String::new(),
                            };
                            if super::completion::rebase(v, &source, &docs.editor.buffer).is_err() {
                                self.pending.remove(&p.id);
                                continue;
                            }
                        }

                        if self.pending.remove(&p.id).is_some()
                            && docs.id() == p.document
                            && docs.editor.buffer.revision == p.revision
                            && docs.editor.buffer.cursor == p.cursor
                            && docs.editor.mode == p.mode
                            && let Some(panel) = &mut self.panel
                            && panel.request == p.parent
                            && panel.selected == p.selected
                            && let Some(row) = panel.rows.get_mut(p.selected)
                            && (p.candidate.is_none()
                                || super::completion::identity(row) == p.candidate.as_deref())
                            && let Some(mut resolved) = rows.pop()
                        {
                            if let (Choice::Completion(original), Choice::Completion(update)) =
                                (&row.choice, &mut resolved.choice)
                            {
                                if update["kind"].is_null() {
                                    resolved.label = row.label.clone();
                                }
                                let mut merged = original.clone();

                                if let (Some(base), Some(updates)) =
                                    (merged.as_object_mut(), update.as_object())
                                {
                                    base.extend(
                                        updates
                                            .iter()
                                            .filter(|(k, _)| !k.starts_with("filavim"))
                                            .map(|(k, v)| (k.clone(), v.clone())),
                                    );
                                }

                                merged["filavimResolved"] = Value::Bool(true);
                                *update = merged;
                            }

                            *row = resolved;
                            changed = true;
                            if self.accept_when_ready.take() == Some((p.parent, p.selected)) {
                                self.accept(docs);
                            }
                        } else {
                            self.retire(rows);
                        }

                        continue;
                    }

                    if p.kind == Kind::Completion {
                        if self.pending.remove(&p.id).is_some()
                            && self.completion.as_ref().is_some_and(|c| {
                                c.id == p.session
                                    && c.mode == docs.editor.mode
                                    && c.compatible(docs.id(), &docs.editor.buffer)
                            })
                        {
                            let incomplete = p.incomplete;
                            let old_revision = p.revision;

                            if let Some(session) = &mut self.completion {
                                session.advance(&docs.editor.buffer);
                                let query = p.snapshot.slice(session.anchor..p.cursor).to_string();
                                let old = session.sources.insert(
                                    p.server,
                                    super::completion::Source {
                                        rows,
                                        text: p.snapshot,
                                        revision: p.revision,
                                        encoding: p.encoding,
                                        incomplete,
                                        query,
                                    },
                                );
                                if let Some(old) = old {
                                    self.retire(old);
                                }
                            }

                            self.publish_completion(docs);
                            self.resolve_selected(docs);
                            if old_revision != docs.editor.buffer.revision {
                                self.request_completion(docs, false);
                            }
                            changed = true;
                        } else {
                            self.retire(rows);
                        }

                        continue;
                    }

                    if self.pending.remove(&p.id).is_some()
                        && docs.id() == p.document
                        && docs.editor.buffer.revision == p.revision
                        && docs.editor.buffer.cursor == p.cursor
                        && docs.editor.mode == p.mode
                    {
                        if rows.is_empty() {
                            self.message = Some(format!("No results for {}", p.kind.method()));
                        }
                        let panel = (!rows.is_empty()).then_some(Panel {
                            request: p.id,
                            server: Some(p.server.clone()),
                            title: p.kind.method().trim_start_matches("textDocument/").into(),
                            presentation: match p.kind {
                                Kind::Completion => super::popup::Presentation::Completion,
                                Kind::Hover | Kind::Signature => {
                                    super::popup::Presentation::Information
                                }
                                Kind::Actions => super::popup::Presentation::ContextMenu,
                                _ => super::popup::Presentation::Picker,
                            },
                            rows,
                            selected: 0,
                            document: p.document,
                            revision: p.revision,
                            cursor: p.cursor,
                            encoding: p.encoding,
                            kind: p.kind,
                            mode: p.mode,
                        });
                        self.install_information(p.kind, panel);
                        if p.kind == Kind::Completion {
                            self.resolve_selected(docs);
                        }
                        changed = true;
                    } else {
                        self.retire(rows);
                    }
                }
            }
        }

        changed
    }

    pub fn commit_character(&mut self, docs: &mut Documents, c: char) -> bool {
        if self.needs_resolve() {
            return false;
        }

        let Some(panel) = &self.panel else {
            return false;
        };
        if panel.kind != Kind::Completion || docs.editor.mode != crate::editor::Mode::Insert {
            return false;
        }

        let Some(Row {
            choice: Choice::Completion(value),
            ..
        }) = panel.rows.get(panel.selected)
        else {
            return false;
        };

        if !value["commitCharacters"].as_array().is_some_and(|a| {
            a.iter()
                .any(|v| v.as_str().is_some_and(|s| s.chars().eq(std::iter::once(c))))
        }) {
            return false;
        }

        let revision = docs.editor.buffer.revision;
        self.accept(docs);
        if docs.editor.buffer.revision == revision {
            return false;
        }

        let at = docs.editor.buffer.cursor;

        if matches!(c, '(' | '[' | '{') && at >= 2 && docs.editor.buffer.text.char(at - 2) == c {
            docs.editor.buffer.cursor -= 1;
            docs.editor.adopt_completion_pair();
        } else if at == 0 || docs.editor.buffer.text.char(at - 1) != c {
            docs.editor.type_character(c);
        }

        true
    }

    pub fn typed_trigger(&mut self, docs: &Documents, c: char) {
        let trigger = c.to_string();

        if self.runtimes.active.values().any(|s| {
            s.ready
                && s.documents.contains_key(&docs.id())
                && s.capabilities["signatureHelpProvider"]["triggerCharacters"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(&trigger)))
        }) {
            self.request(docs,Kind::Signature,Some(json!({"context":{"triggerKind":2,"triggerCharacter":trigger,"isRetrigger":false}})));
        }
    }

    pub fn accept(&mut self, docs: &mut Documents) -> Option<Choice> {
        if self.needs_resolve() {
            let p = self.panel.as_ref()?;
            self.accept_when_ready = Some((p.request, p.selected));
            self.resolve_selected(docs);
            return None;
        }

        self.accept_when_ready = None;
        if let Some(old) = self.completion.take() {
            self.retire(old);
        }
        let panel = self.panel.take()?;

        if panel.document != docs.id()
            || panel.revision != docs.editor.buffer.revision
            || panel.cursor != docs.editor.buffer.cursor
            || panel.mode != docs.editor.mode
        {
            return None;
        }

        let row = panel.rows.get(panel.selected)?.clone();
        let encoding = if let Choice::Completion(v) = &row.choice {
            v["filavimProvider"]
                .as_str()
                .and_then(|k| self.runtimes.active.get(k))
                .map_or(panel.encoding, |s| s.encoding)
        } else {
            panel.encoding
        };

        match row.choice {
            Choice::Completion(value) => {
                if let Err(e) = apply_completion(&mut docs.editor, value, encoding) {
                    self.message = Some(e.to_string());
                }
                None
            }
            Choice::Position(position, encoding) => {
                docs.editor
                    .buffer
                    .path
                    .clone()
                    .map(|path| Choice::Location {
                        path,
                        position,
                        encoding,
                    })
            }
            Choice::Action(mut value) => {
                let server = panel.server?;

                if value["edit"].is_null()
                    && value["command"].is_null()
                    && value["filavimResolved"] != true
                {
                    if self.runtimes.active.get(&server).is_some_and(|s| {
                        s.capabilities["codeActionProvider"]["resolveProvider"] == true
                    }) {
                        value["filavimServer"] = Value::String(server);
                        self.request(docs, Kind::ActionResolve, Some(value));
                    } else {
                        self.message = Some(
                            "Server returned an action with no supported edit or command".into(),
                        );
                    }

                    return None;
                }

                let command = if value["command"].is_string() {
                    value.clone()
                } else {
                    value["command"].clone()
                };

                let command = command["command"]
                    .is_string()
                    .then_some((server.clone(), command));

                if value["edit"].is_null() {
                    if let Some((server, mut command)) = command {
                        command["filavimServer"] = Value::String(server);
                        self.request(docs, Kind::Execute, Some(command));
                    }
                } else {
                    self.workspace_edit(docs, value["edit"].clone(), panel.encoding, command);
                }

                None
            }
            Choice::Edit(value) => {
                let value = if matches!(panel.kind, Kind::Formatting | Kind::RangeFormatting) {
                    let uri = docs
                        .editor
                        .buffer
                        .path
                        .as_ref()
                        .and_then(|p| lsp::uri(p).ok())
                        .unwrap_or_default();
                    json!({"changes":{uri:value}})
                } else {
                    value
                };

                if value.is_null() {
                    self.message =
                        Some("This action requires a server command; no edit was applied".into());
                    return None;
                }

                self.workspace_edit(docs, value, panel.encoding, None);
                None
            }
            choice => Some(choice),
        }
    }

    fn needs_resolve(&self) -> bool {
        self.panel.as_ref().is_some_and(|p| {
            p.kind == Kind::Completion
                && p.rows
                    .get(p.selected)
                    .and_then(|r| {
                        if let Choice::Completion(v) = &r.choice {
                            v["filavimProvider"].as_str()
                        } else {
                            None
                        }
                    })
                    .or(p.server.as_deref())
                    .and_then(|s| self.runtimes.active.get(s))
                    .is_some_and(|s| s.resolve)
                && p.rows.get(p.selected).is_some_and(
                    |row| matches!(&row.choice,Choice::Completion(v) if v["filavimResolved"]!=true),
                )
        })
    }

    pub fn selection_changed(&mut self, docs: &Documents) {
        self.accept_when_ready = None;
        self.resolve_selected(docs);
    }

    pub fn resolving_selected(&self) -> bool {
        self.panel.as_ref().is_some_and(|panel| {
            self.pending.values().any(|p| {
                p.kind == Kind::Resolve && p.parent == panel.request && p.selected == panel.selected
            })
        })
    }

    pub fn resolve_selected(&mut self, docs: &Documents) {
        if !self.needs_resolve() {
            return;
        }

        let Some(panel) = &self.panel else {
            return;
        };

        if self.pending.values().any(|p| {
            p.kind == Kind::Resolve && p.parent == panel.request && p.selected == panel.selected
        }) {
            return;
        }

        let provider = panel.rows.get(panel.selected).and_then(|r| {
            if let Choice::Completion(v) = &r.choice {
                v["filavimProvider"].as_str()
            } else {
                None
            }
        });

        let Some(server) = provider.map(str::to_owned).or_else(|| panel.server.clone()) else {
            return;
        };

        let Some(Row {
            choice: Choice::Completion(value),
            ..
        }) = panel.rows.get(panel.selected)
        else {
            return;
        };

        let (parent, selected, encoding) = (
            panel.request,
            panel.selected,
            self.runtimes.active[&server].encoding,
        );
        let candidate = super::completion::identity(&panel.rows[panel.selected]).map(str::to_owned);
        let source = self
            .completion
            .as_ref()
            .and_then(|c| c.sources.get(&server));
        let original = source.and_then(|s| {
            s.rows.iter().find_map(|r| {
                if let Choice::Completion(v) = &r.choice {
                    (v["filavimKey"] == value["filavimKey"]).then_some(v)
                } else {
                    None
                }
            })
        });

        let mut value = original.unwrap_or(value).clone();
        let (source_revision, snapshot) = source.map_or_else(
            || (docs.editor.buffer.revision, docs.editor.buffer.text.clone()),
            |s| (s.revision, s.text.clone()),
        );
        if let Some(object) = value.as_object_mut() {
            object.retain(|k, _| !k.starts_with("filavim"));
        }
        let cancelled: Vec<_> = self
            .pending
            .iter()
            .filter(|(_, p)| p.kind == Kind::Resolve)
            .map(|(id, _)| *id)
            .collect();

        for id in cancelled {
            if let Some(p) = self.pending.remove(&id)
                && let Some(s) = self.runtimes.active.get(&p.server)
            {
                s.client.cancel(id);
            }
        }

        self.serial += 1;
        let id = self.serial;
        self.runtimes.active[&server]
            .client
            .request(id, Kind::Resolve.method(), value);
        self.pending.insert(
            id,
            Pending {
                id,
                server,
                document: docs.id(),
                revision: docs.editor.buffer.revision,
                cursor: docs.editor.buffer.cursor,
                kind: Kind::Resolve,
                encoding,
                source_revision,
                snapshot,
                session: 0,
                incomplete: false,
                candidate,
                #[cfg(feature = "perf")]
                started: std::time::Instant::now(),
                #[cfg(feature = "perf")]
                prepared: std::time::Instant::now(),
                parent,
                selected,
                mode: docs.editor.mode,
            },
        );
    }

    pub fn dismiss(&mut self) {
        self.signature = None;
        if let Some(old) = self.completion.take() {
            self.retire(old);
        }
        self.accept_when_ready = None;
        self.panel = None;
        let ids: Vec<_> = self.pending.keys().copied().collect();

        for id in ids {
            if let Some(p) = self.pending.remove(&id)
                && let Some(server) = self.runtimes.active.get(&p.server)
            {
                server.client.cancel(id);
            }
        }
    }

    pub fn completion_ready(&self, docs: &Documents) -> bool {
        self.runtimes
            .active
            .values()
            .any(|s| s.ready && !s.stopped && s.documents.contains_key(&docs.id()))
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
mod tests {
    use super::responses::signature_information;
    use super::*;
    use std::time::Duration;

    fn typescript(source: &str) -> Documents {
        let mut config = crate::config::Config::default();
        config.lsp.enabled = false;
        config.syntax = false;
        let mut d = Documents::new(super::super::model::Model::new(config).unwrap());
        d.add(
            Buffer::new(ropey::Rope::from_str(source), Some("fixture.ts".into())),
            true,
        )
        .unwrap();
        d.editor.buffer.cursor = d.editor.buffer.text.len_chars();
        d.editor.set_mode(crate::editor::Mode::Insert);
        d
    }

    #[test]
    fn local_types_are_immediate_continuous_and_accept_current_unicode_range() {
        let mut d = typescript("type Config = {\n é😀: ");
        let mut s = Services::new(".".into());
        s.automatic_completion(&d);
        let id = s
            .panel
            .as_ref()
            .expect("keywords after colon/whitespace, without LSP")
            .request;

        for c in "str".chars() {
            d.editor.type_character(c);
            s.update(&d);
            s.automatic_completion(&d);
            let panel = s.panel.as_ref().unwrap();
            assert_eq!(panel.request, id);
            assert!(panel.rows.iter().any(|r| r.label.starts_with("string ")));
        }

        d.editor.buffer.backspace();
        s.update(&d);
        s.automatic_completion(&d);
        assert_eq!(s.panel.as_ref().unwrap().request, id);
        let panel = s.panel.as_mut().unwrap();
        panel.selected = panel
            .rows
            .iter()
            .position(|r| r.label.starts_with("string "))
            .unwrap();
        s.accept(&mut d);
        assert_eq!(
            d.editor.buffer.text.to_string(),
            "type Config = {\n é😀: string"
        );
        assert!(s.panel.is_none());
    }

    #[test]
    fn signature_and_completion_keep_independent_presentation_and_expire_safely() {
        let mut d = typescript("type Config = { name: ");
        let mut s = Services::new(".".into());
        s.automatic_completion(&d);
        let completion = s.panel.as_ref().unwrap().request;
        let mut signature = s.panel.as_ref().unwrap().clone();
        signature.kind = Kind::Signature;
        signature.request = 900;
        signature.presentation = super::super::popup::Presentation::Information;
        s.install_information(Kind::Signature, Some(signature.clone()));
        assert_eq!(s.panel.as_ref().unwrap().request, completion);
        assert_eq!(s.signature.as_ref().unwrap().request, 900);
        s.dismiss();
        assert!(s.panel.is_none() && s.signature.is_none());
        s.install_information(Kind::Signature, Some(signature));
        s.automatic_completion(&d);
        assert_eq!(s.panel.as_ref().unwrap().kind, Kind::Completion);
        assert_eq!(s.signature.as_ref().unwrap().kind, Kind::Signature);
        d.editor.type_character('s');
        s.update(&d);
        assert!(
            s.signature.is_none(),
            "a stale signature must not follow unrelated edits"
        );
        assert!(
            s.panel.is_some(),
            "completion keeps its valid prefix session"
        );
    }

    #[test]
    fn local_selection_survives_replacement_by_equivalent_lsp_item() {
        let d = typescript("type Config = { field: ");
        let mut s = Services::new(".".into());
        s.automatic_completion(&d);
        let panel = s.panel.as_mut().unwrap();
        panel.selected = panel
            .rows
            .iter()
            .position(|r| matches!(&r.choice, Choice::Completion(v) if v["label"] == "number"))
            .unwrap();
        let id = panel.request;
        s.completion.as_mut().unwrap().sources.insert(
            "fixture-lsp".into(),
            super::super::completion::Source {
                rows: vec![completion_row(json!({"label":"number","kind":14}))],
                text: d.editor.buffer.text.clone(),
                revision: d.editor.buffer.revision,
                encoding: Encoding::Utf16,
                incomplete: false,
                query: String::new(),
            },
        );
        s.publish_completion(&d);
        let panel = s.panel.as_ref().unwrap();
        assert_eq!(panel.request, id);
        assert!(
            matches!(&panel.rows[panel.selected].choice, Choice::Completion(v) if v["label"] == "number" && v["filavimProvider"] == "fixture-lsp")
        );
    }

    #[test]
    fn local_types_survive_empty_provider_and_retire_on_rename_or_document_switch() {
        let mut d = typescript("interface User { active: boo");
        let mut s = Services::new(".".into());
        s.automatic_completion(&d);
        let session = s.completion.as_mut().unwrap();
        session.sources.insert(
            "empty-mock".into(),
            super::super::completion::Source {
                rows: vec![],
                text: d.editor.buffer.text.clone(),
                revision: d.editor.buffer.revision,
                encoding: Encoding::Utf16,
                incomplete: false,
                query: "boo".into(),
            },
        );
        s.publish_completion(&d);
        assert!(
            s.panel
                .as_ref()
                .unwrap()
                .rows
                .iter()
                .any(|r| r.label.starts_with("boolean "))
        );
        let source = s
            .completion
            .as_mut()
            .unwrap()
            .sources
            .get_mut("empty-mock")
            .unwrap();
        source.rows = vec![completion_row(json!({"label":"boolean","kind":14}))];
        source.revision = u64::MAX;
        s.publish_completion(&d);
        let rows = &s.panel.as_ref().unwrap().rows;
        assert_eq!(
            rows.len(),
            1,
            "unusable remote ranges must not suppress local types"
        );
        assert!(
            matches!(&rows[0].choice, Choice::Completion(v) if v["filavimProvider"] == super::super::completion::LOCAL_TYPES)
        );
        s.completion
            .as_mut()
            .unwrap()
            .sources
            .get_mut("empty-mock")
            .unwrap()
            .revision = d.editor.buffer.revision;
        s.publish_completion(&d);
        assert_eq!(
            s.panel.as_ref().unwrap().rows.len(),
            1,
            "deduplicate valid LSP/local labels"
        );
        assert!(
            matches!(&s.panel.as_ref().unwrap().rows[0].choice, Choice::Completion(v) if v["filavimProvider"] == "empty-mock")
        );
        d.editor.buffer.path = Some("renamed.js".into());
        s.update(&d);
        assert!(s.panel.is_none() && s.completion.is_none());
        d.add(
            Buffer::new(ropey::Rope::from_str("unrelated"), Some("other.ts".into())),
            true,
        )
        .unwrap();
        s.update(&d);
        assert!(s.panel.is_none());
    }

    #[test]
    #[ignore = "optional installed vtsls; FILAVIM_TEST_VTSLS points to its existing JS entrypoint"]
    fn real_vtsls_type_keywords_and_acceptance() {
        let entry = std::env::var("FILAVIM_TEST_VTSLS")
            .expect("set FILAVIM_TEST_VTSLS to installed vtsls.js");
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(
            temp.path().join("tsconfig.json"),
            r#"{"compilerOptions":{"strict":true,"noEmit":true}}"#,
        )
        .unwrap();
        let mut config = crate::config::Config {
            syntax: false,
            ..Default::default()
        };
        config.lsp.servers = vec![lsp::ServerConfig {
            name: "real-vtsls-fixture".into(),
            command: "node".into(),
            args: vec![entry, "--stdio".into()],
            languages: vec!["typescript".into()],
            ..Default::default()
        }];
        let mut d = Documents::new(super::super::model::Model::new(config).unwrap());
        let mut s = Services::new(temp.path().into());
        s.manager =
            crate::lsp_manager::Manager::at(temp.path().join("manager"), temp.path().into());
        assert!(
            s.manager
                .submit(crate::lsp_manager::Operation::TrustWorkspace(true))
        );

        for (index, (source, expected)) in [
            ("type Config = { name: str§ }", "string"),
            (
                "interface User { name: string; age: num§; active: boolean }",
                "number",
            ),
            (
                "type Settings = { theme: string; enabled: boo§; retries: number }",
                "boolean",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            s.dismiss();
            let path = temp.path().join(format!("case{index}.ts"));
            let text = source.replace('§', "");
            std::fs::write(&path, &text).unwrap();
            d.add(Buffer::new(ropey::Rope::from_str(&text), Some(path)), true)
                .unwrap();
            d.editor.buffer.cursor = source[..source.find('§').unwrap()].chars().count();
            d.editor.set_mode(crate::editor::Mode::Insert);
            s.automatic_completion(&d);
            let deadline = std::time::Instant::now() + Duration::from_secs(20);

            while !s.completion.as_ref().is_some_and(|c| {
                c.sources
                    .keys()
                    .any(|k| k != super::super::completion::LOCAL_TYPES)
            }) {
                assert!(
                    std::time::Instant::now() < deadline,
                    "vtsls completion timed out: {:?}",
                    s.message
                );
                s.poll(&mut d);
                std::thread::sleep(Duration::from_millis(5));
            }

            let panel = s.panel.as_mut().expect("type keywords must remain visible");
            panel.selected = panel
                .rows
                .iter()
                .position(|r| matches!(&r.choice, Choice::Completion(v) if v["label"] == expected))
                .expect("primitive keyword missing");
            if let Choice::Completion(v) = &panel.rows[panel.selected].choice {
                println!("{expected}: provider {}", v["filavimProvider"]);
            }
            s.accept(&mut d);

            while s.accept_when_ready.is_some() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "vtsls resolve timed out"
                );
                s.poll(&mut d);
                std::thread::sleep(Duration::from_millis(5));
            }

            assert!(
                d.editor
                    .buffer
                    .text
                    .to_string()
                    .contains(&format!(": {expected}"))
            );
        }

        s.shutdown();
    }

    #[test]
    fn signature_parameter_colors_use_valid_utf16_boundaries() {
        let signature = |parameter: Value| json!({"signatures":[{"label":"f(😀, value)","parameters":[{"label":parameter}]}]});
        let (text, ranges) = signature_information(&signature(json!([6, 11])));
        assert_eq!(&text[ranges[0].clone()], "value");
        let (text, ranges) = signature_information(&signature(json!("value")));
        assert_eq!(&text[ranges[0].clone()], "value");
        assert!(
            signature_information(&signature(json!([3, 4])))
                .1
                .is_empty()
        );
        assert!(
            signature_information(&signature(json!([6, 999])))
                .1
                .is_empty()
        );
    }

    fn editor(text: &str) -> crate::editor::Editor {
        let mut e = crate::editor::Editor::new(crate::config::Config::default());
        e.buffer = Buffer::new(ropey::Rope::from_str(text), None);
        e
    }

    #[test]
    fn completion_additional_edits_preserve_primary_unicode_cursor_and_undo() {
        let mut e = editor("α\nv");
        e.buffer.cursor = 3;
        let before = e.buffer.text.clone();
        apply_completion(&mut e,json!({"label":"variable","textEdit":{"range":{"start":{"line":1,"character":0},"end":{"line":1,"character":1}},"newText":"😀value"},"additionalTextEdits":[{"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":0}},"newText":"use x;\n"}]}),Encoding::Utf16).unwrap();
        assert_eq!(e.buffer.text.to_string(), "use x;\nα\n😀value");
        assert_eq!(e.buffer.cursor, e.buffer.text.len_chars());
        e.buffer.undo();
        assert_eq!(e.buffer.text, before);
    }

    #[test]
    fn diagnostic_uris_follow_platform_path_identity() {
        assert!(same_document_uri(
            "file:///tmp/a%20b.rs",
            "file:///tmp/a%20b.rs"
        ));
        assert!(!same_document_uri("file:///tmp/a.rs", "file:///tmp/b.rs"));
        #[cfg(windows)]
        assert!(same_document_uri(
            "file:///C:/Users/filet/a.rs",
            "file:///c:/Users/filet/a.rs"
        ));
    }

    #[test]
    fn malformed_completion_edits_are_atomic() {
        let mut e = editor("v");
        e.buffer.cursor = 1;
        assert!(
            apply_completion(
                &mut e,
                json!({"label":"value","additionalTextEdits":[{"bad":true}]}),
                Encoding::Utf16
            )
            .is_err()
        );
        assert_eq!(e.buffer.text.to_string(), "v");
        assert_eq!(e.buffer.revision, 0);
    }
}

#[cfg(test)]
mod replay_benchmark {
    use super::*;

    #[test]
    #[ignore = "release-only individual-sample backend/services replay; excludes GPU/display"]
    fn native_services_latency_replay() {
        for loaded in [false, true] {
            let mut config = crate::config::Config::default();
            config.lsp.enabled = false;
            config.syntax = loaded;
            let mut docs = Documents::new(crate::gui::model::Model::new(config).unwrap());
            docs.add(
                Buffer::new(
                    ropey::Rope::from_str(&"fn main() { let value = 42; }\n".repeat(10_000)),
                    Some("replay.rs".into()),
                ),
                true,
            )
            .unwrap();
            let mut services = Services::new(PathBuf::from("."));

            if loaded {
                let diagnostic = json!({"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":1}},"message":"synthetic diagnostic","severity":1});
                services.submit(
                    "stress".into(),
                    Job::Diagnostics {
                        epoch: 0,
                        owner: None,
                        server: "fixture".into(),
                        document: docs.id(),
                        revision: 0,
                        encoding: Encoding::Utf16,
                        value: Value::Array(vec![diagnostic; 50_000]),
                    },
                );
            }

            let mut samples = Vec::with_capacity(10_000);

            for i in 0..10_000 {
                let start = std::time::Instant::now();
                docs.editor.buffer.insert("x");
                if i % 64 == 0 {
                    docs.editor.buffer.end_group();
                }
                services.update(&docs);
                services.poll(&mut docs);
                let e = &docs.editor;
                let _fragment = crate::gui::viewport::VisibleLine::new(
                    &e.buffer,
                    0,
                    e.buffer.column(4).saturating_sub(60),
                    80,
                    4,
                );
                samples.push(start.elapsed().as_nanos());
            }

            samples.sort_unstable();
            println!(
                "services_replay loaded={loaded} samples={} p50_ns={} p95_ns={} p99_ns={} max_ns={}",
                samples.len(),
                samples[5000],
                samples[9500],
                samples[9900],
                samples[9999]
            );
        }
    }
}

fn supports(capabilities: &Value, kind: Kind) -> bool {
    let key = match kind {
        Kind::Completion => "completionProvider",
        Kind::Resolve => "completionProvider",
        Kind::Hover => "hoverProvider",
        Kind::Definition => "definitionProvider",
        Kind::Declaration => "declarationProvider",
        Kind::TypeDefinition => "typeDefinitionProvider",
        Kind::References => "referencesProvider",
        Kind::Implementation => "implementationProvider",
        Kind::Signature => "signatureHelpProvider",
        Kind::Formatting => "documentFormattingProvider",
        Kind::RangeFormatting => "documentRangeFormattingProvider",
        Kind::DocumentSymbols => "documentSymbolProvider",
        Kind::WorkspaceSymbols => "workspaceSymbolProvider",
        Kind::Rename => "renameProvider",
        Kind::Actions | Kind::ActionResolve => "codeActionProvider",
        Kind::Execute => "executeCommandProvider",
    };
    capabilities
        .get(key)
        .is_some_and(|v| v == true || v.is_object())
}

#[cfg(test)]
mod completion_pair_tests {
    use super::*;
    use crate::{
        config::Config,
        editor::{Editor, Mode},
        input::Action,
    };

    #[test]
    fn completion_reuses_owned_delimiters_and_snippet_cursor_without_recursive_pairs() {
        let mut e = Editor::new(Config::default());
        e.set_buffer(Buffer::new(
            ropey::Rope::from_str("foo"),
            Some("a.js".into()),
        ));
        e.buffer.cursor = 3;
        e.set_mode(Mode::Insert);
        e.type_character('(');
        apply_completion(&mut e,json!({"label":"foo","textEdit":{"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":3}},"newText":"foo($0)"},"insertTextFormat":2}),Encoding::Utf16).unwrap();
        assert_eq!(e.buffer.text, "foo()");
        assert_eq!(e.buffer.cursor, 4);
        e.type_character(')');
        assert_eq!(e.buffer.text, "foo()");
        assert_eq!(e.buffer.cursor, 5);
        e.act(Action::Undo);
        assert_eq!(
            e.buffer.text, "foo()",
            "completion acceptance is independently undoable"
        );
    }

    #[test]
    fn completion_new_settings_persist_without_touching_user_files() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("settings.toml");
        let c = crate::setup::save_setting(&path, "pairs.enabled", "false").unwrap();
        assert!(!c.pairs.enabled);
        let c = crate::setup::save_setting(&path, "completion.minimum_prefix", "2").unwrap();
        assert_eq!(c.completion.minimum_prefix, 2);
        let c = crate::setup::save_setting(&path, "completion.matching", "prefix").unwrap();
        assert_eq!(c.completion.matching, "prefix");
        assert!(Config::parse("[pairs.languages]\njs=['abc']").is_err());
        assert!(Config::parse("[completion]\nmatching='invented'").is_err());
    }
}
