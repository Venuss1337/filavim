//! Feature requests from dispatch to publication. Requests remain in flight during
//! background decoding: cancellation in that interval must still suppress the reply.
//! Completion may reuse a compatible typing session; other panels require the
//! original document, revision, cursor and mode.
use super::{
    Choice, Documents, Encoding, Panel, Row, ServerPoll, ServerRuntimes, Services,
    responses::{Job, completion_row},
};
use crate::gui::{
    completion::{self, apply_completion},
    completion_context, popup,
};
use crate::lsp;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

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

#[derive(Clone)]
pub(super) struct Pending {
    id: u64,
    pub(super) server: String,
    document: u64,
    revision: u64,
    cursor: usize,
    pub(super) kind: Kind,
    pub(super) encoding: Encoding,
    candidate: Option<String>,
    #[cfg(feature = "perf")]
    started: std::time::Instant,
    #[cfg(feature = "perf")]
    pub(super) prepared: std::time::Instant,

    source_revision: u64,
    snapshot: ropey::Rope,
    session: u64,
    pub(super) incomplete: bool,
    pub(super) parent: u64,
    selected: usize,
    mode: crate::editor::Mode,
}

impl Pending {
    fn matches_editor(&self, docs: &Documents) -> bool {
        self.document == docs.id()
            && self.revision == docs.editor.buffer.revision
            && self.cursor == docs.editor.buffer.cursor
            && self.mode == docs.editor.mode
    }
}

/// The diagnostic build retains one decision, independent of request and buffer lifetimes.
#[cfg(feature = "diagnostics")]
struct CompletionDecision {
    request: u64,
    document: u64,
    revision: u64,
    session: u64,
    outcome: &'static str,
}

#[cfg(feature = "diagnostics")]
impl Pending {
    fn decision(&self, outcome: &'static str) -> CompletionDecision {
        CompletionDecision {
            request: self.id,
            document: self.document,
            revision: self.revision,
            session: self.session,
            outcome,
        }
    }
}

#[derive(Default)]
pub(super) struct PendingRequests {
    by_id: BTreeMap<u64, Pending>,
    #[cfg(feature = "diagnostics")]
    last_completion: Option<CompletionDecision>,
}

impl PendingRequests {
    fn cancel_matching(
        &mut self,
        runtimes: &ServerRuntimes,
        mut obsolete: impl FnMut(&Pending) -> bool,
    ) {
        for (id, request) in self.by_id.extract_if(.., |_, request| obsolete(request)) {
            #[cfg(feature = "diagnostics")]
            if request.kind == Kind::Completion {
                self.last_completion = Some(request.decision("cancelled"));
            }
            if let Some(server) = runtimes.active.get(&request.server) {
                server.client.cancel(id);
            }
        }
    }

    pub(super) fn cancel_workspace_conflicts(
        &mut self,
        runtimes: &ServerRuntimes,
        affected: &BTreeSet<u64>,
    ) {
        self.cancel_matching(runtimes, |request| {
            request.kind != Kind::Execute && affected.contains(&request.document)
        });
    }

    pub(super) fn executing_servers(&self) -> impl Iterator<Item = &String> {
        self.by_id
            .values()
            .filter(|request| request.kind == Kind::Execute)
            .map(|request| &request.server)
    }

    pub(super) fn forget_server(&mut self, key: &str) {
        self.by_id.retain(|_, request| request.server != key);
    }
}

impl Services {
    #[cfg(feature = "diagnostics")]
    pub(super) fn completion_diagnostics(&self, docs: &Documents) -> [Row; 2] {
        let config = &docs.editor.config.completion;
        let pending = self
            .pending
            .by_id
            .values()
            .filter(|request| request.kind == Kind::Completion)
            .count();
        let providers = self
            .runtimes
            .active
            .values()
            .filter(|server| {
                server.ready
                    && !server.stopped
                    && server.tracks_document(docs.id())
                    && supports(&server.capabilities, Kind::Completion)
            })
            .count();
        let session = self.completion.as_ref().map(|session| session.id);
        let detail = self.pending.last_completion.as_ref().map_or_else(
            || "No completion decision recorded".to_owned(),
            |last| {
                format!(
                    "Last request {} · document {} revision {} · session {} · {}",
                    last.request, last.document, last.revision, last.session, last.outcome
                )
            },
        );
        let status = format!(
            "Completion · enabled {} · auto {} · document {} revision {} · session {:?} · {} providers · {} pending",
            config.enabled,
            config.auto_trigger,
            docs.id(),
            docs.editor.buffer.revision,
            session,
            providers,
            pending
        );
        [status, detail].map(|label| Row {
            label,
            detail: String::new(),
            choice: Choice::Text,
        })
    }

    pub(super) fn reconcile_language_ui(&mut self, docs: &Documents) {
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
            self.preparation.retire(old);

            if self
                .panel
                .as_ref()
                .is_some_and(|p| p.kind == Kind::Completion)
            {
                self.panel = None;
            }
        }

        // Cancel obsolete requests before they can install a popup or an edit.
        self.pending.cancel_matching(&self.runtimes, |p| {
            if p.kind == Kind::Completion {
                return !self
                    .completion
                    .as_ref()
                    .is_some_and(|c| c.id == p.session && c.document == docs.id());
            }

            if p.kind == Kind::Resolve && self.completion.as_ref().is_none_or(|c| c.id != p.parent)
            {
                return true;
            }

            !p.matches_editor(docs)
        });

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

    pub fn automatic_completion(&mut self, docs: &Documents) {
        let editor = &docs.editor;

        if editor.mode != crate::editor::Mode::Insert
            || !editor.config.completion.enabled
            || !editor.config.completion.auto_trigger
        {
            return;
        }

        let prefix_chars = editor.buffer.cursor - completion::prefix(&editor.buffer);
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
            && !completion_context::keywords(&editor.buffer).is_empty();
        if trigger
            || type_position
            || prefix_chars >= editor.config.completion.minimum_prefix.max(1)
        {
            self.request_completion(docs, false);
        }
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
            self.completion = Some(completion::Session::new(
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

        let session = self.completion.as_mut().expect("session initialized");
        if add_local_keywords(session, &editor.buffer) {
            self.publish_completion(docs);
        }

        if manual {
            self.pending
                .cancel_matching(&self.runtimes, |p| p.kind == Kind::Completion);
        }

        self.request_completion_providers(docs, path, manual);
    }

    fn request_completion_providers(
        &mut self,
        docs: &Documents,
        path: &std::path::Path,
        manual: bool,
    ) {
        let editor = &docs.editor;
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
                || !server.tracks_document(docs.id())
                || !supports(&server.capabilities, Kind::Completion)
            {
                continue;
            }

            // A slow valid request can still supply the narrowed query. Do not starve it by
            // cancelling on every keystroke, and never queue a second request behind it.
            if self
                .pending
                .by_id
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
            self.pending.by_id.insert(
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

    pub(super) fn publish_completion(&mut self, docs: &Documents) {
        if self.panel.as_ref().is_some_and(|panel| {
            self.accept_when_ready == Some((panel.request, panel.selected))
                && panel.document == docs.id()
                && panel.revision == docs.editor.buffer.revision
                && panel.cursor == docs.editor.buffer.cursor
                && panel.mode == docs.editor.mode
        }) {
            // A refresh may replace even an identically labeled candidate.
            // Hold the row the user accepted until its resolve returns.
            return;
        }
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
            .and_then(completion::identity)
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
            completion::Lifecycle::Empty
        } else {
            completion::Lifecycle::Visible
        };

        if let Some(old) = self.panel.as_ref().and_then(|p| p.rows.get(p.selected))
            && let Some(current) = rows
                .iter_mut()
                .find(|r| completion::identity(r) == completion::identity(old))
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
                    .position(|r| completion::identity(r) == Some(id.as_str()))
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
            presentation: popup::Presentation::Completion,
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

    #[cfg(feature = "perf")]
    pub fn note_completion_input(&mut self, at: std::time::Instant) {
        self.completion_input = Some(at);
    }

    pub fn completion_query(&self) -> &str {
        self.completion.as_ref().map_or("", |c| c.query.as_str())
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

        let executing_on_preferred_server = kind == Kind::Execute && preferred.is_some();
        let mut providers: Vec<_> = self
            .runtimes
            .active
            .iter()
            .filter(|(key, server)| {
                preferred.as_ref().is_none_or(|preferred| preferred == *key)
                    && server.ready
                    && !server.stopped
                    && (executing_on_preferred_server || server.tracks_document(e.document_id))
                    && supports(&server.capabilities, kind)
            })
            .map(|(key, server)| {
                let complementary =
                    crate::lsp_catalog::entry(&server.id).is_some_and(|entry| entry.complementary);
                // Keep Ruff's existing whole-document formatting priority.
                let priority = match (kind, server.id.as_str()) {
                    (Kind::Formatting, "ruff") => 0,
                    _ if complementary => 2,
                    _ => 1,
                };
                (priority, key.clone())
            })
            .collect();
        if providers.is_empty() {
            let message = if self.manager.has_snapshot && !self.manager.snapshot.trusted {
                "Trust this project in :LspManager to start language servers"
            } else {
                "Language server unavailable or initializing; use :LspRestart to retry"
            };
            self.message = Some(message.into());
            return;
        }

        self.pending.cancel_matching(&self.runtimes, |p| {
            p.document == docs.id() && (p.kind == kind || p.kind == Kind::Actions)
        });
        providers.sort_unstable();
        let grouped = kind == Kind::Actions
            || kind == Kind::Hover
                && providers.len() > 1
                && providers
                    .iter()
                    .any(|(_, key)| self.runtimes.active[key].id == "tailwindcss");
        let group = if grouped {
            self.panel = None;
            self.serial += 1;
            self.serial
        } else {
            providers.truncate(1);
            0
        };
        for (_, key) in providers {
            self.send_feature_request(docs, kind, extra.as_ref(), key, group);
        }
    }

    fn send_feature_request(
        &mut self,
        docs: &Documents,
        kind: Kind,
        extra: Option<&Value>,
        key: String,
        group: u64,
    ) {
        let e = &docs.editor;
        let path = e.buffer.path.as_ref();
        let server = &self.runtimes.active[&key];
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
            Kind::Actions => {
                let selection = e.selection().unwrap_or(e.buffer.cursor..e.buffer.cursor);
                let range = lsp::selection_range(&e.buffer.text, selection, server.encoding);
                let position_key = |p: lsp_types::Position| (p.line, p.character);
                let diagnostics: Vec<_> = self
                    .current_diagnostics(docs.id(), e.buffer.revision)
                    .filter(|report| report.server == key.as_str())
                    .flat_map(|report| report.items)
                    .filter(|item| {
                        position_key(item.range.start) <= position_key(range.end)
                            && position_key(range.start) <= position_key(item.range.end)
                    })
                    .filter_map(|item| item.protocol.as_deref())
                    .collect();
                json!({
                    "textDocument": {"uri": uri},
                    "range": range,
                    "context": {"diagnostics": diagnostics, "triggerKind": 1}
                })
            }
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

        let encoding = server.encoding;
        self.serial += 1;
        let id = self.serial;
        self.runtimes.active[&key]
            .client
            .request(id, kind.method(), params);
        self.pending.by_id.insert(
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
                parent: group,
                selected: 0,
                mode: e.mode,
            },
        );
    }

    pub(super) fn receive_reply(
        &mut self,
        docs: &Documents,
        id: u64,
        result: Value,
        error: Option<String>,
        effects: &mut ServerPoll,
    ) {
        if let Some(p) = self.pending.by_id.get(&id).cloned() {
            #[cfg(feature = "perf")]
            if p.kind == Kind::Completion {
                crate::perf::record("completion.lsp", p.started.elapsed());
            }
            if let Some(error) = error {
                #[cfg(feature = "diagnostics")]
                if p.kind == Kind::Completion {
                    self.pending.last_completion = Some(p.decision("provider error"));
                }
                self.pending.by_id.remove(&id);
                if p.kind == Kind::Resolve && self.accept_when_ready == Some((p.parent, p.selected))
                {
                    self.accept_when_ready = None;
                }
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
                self.preparation.submit(
                    format!("r:{}:{}:{:?}", p.server, p.document, p.kind),
                    Job::Reply {
                        pending: p,
                        value: result,
                    },
                );
            }
        } else {
            self.preparation.retire(result);
        }
    }

    pub(super) fn publish_feature_reply(
        &mut self,
        docs: &mut Documents,
        p: Pending,
        rows: Vec<Row>,
    ) -> bool {
        match p.kind {
            Kind::Resolve => self.publish_resolved_candidate(docs, p, rows),
            Kind::Completion => {
                #[cfg(feature = "perf")]
                crate::perf::record("completion.prepared_to_update", p.prepared.elapsed());
                self.publish_provider_candidates(docs, p, rows)
            }
            _ => self.publish_feature_panel(docs, p, rows),
        }
    }

    fn publish_resolved_candidate(
        &mut self,
        docs: &mut Documents,
        p: Pending,
        mut rows: Vec<Row>,
    ) -> bool {
        if let Some(Row {
            choice: Choice::Completion(v),
            ..
        }) = rows.first_mut()
        {
            let source = completion::Source {
                rows: Vec::new(),
                text: p.snapshot.clone(),
                revision: p.source_revision,
                encoding: p.encoding,
                incomplete: false,
                query: String::new(),
            };
            // The server can fill in additional edits and documentation. The
            // already-rebased primary edit belongs to the selected candidate.
            v.as_object_mut()
                .unwrap()
                .retain(|key, _| key == "additionalTextEdits");
            if let Err(error) = completion::rebase(v, &source, &docs.editor.buffer) {
                self.pending.by_id.remove(&p.id);
                if self.accept_when_ready == Some((p.parent, p.selected)) {
                    self.accept_when_ready = None;
                    self.message = Some(format!(
                        "Completion resolve edit cannot be applied: {error}"
                    ));
                    return true;
                }
                return false;
            }
        }

        if self.pending.by_id.remove(&p.id).is_some()
            && p.matches_editor(docs)
            && let Some(panel) = &mut self.panel
            && panel.request == p.parent
            && panel.selected == p.selected
            && let Some(row) = panel.rows.get_mut(p.selected)
            && (p.candidate.is_none() || completion::identity(row) == p.candidate.as_deref())
            && let Some(mut resolved) = rows.pop()
        {
            if let (Choice::Completion(original), Choice::Completion(update)) =
                (&row.choice, &mut resolved.choice)
            {
                resolved.label = row.label.clone();
                let mut merged = original.clone();
                if let Some(edits) = update.get_mut("additionalTextEdits") {
                    merged["additionalTextEdits"] = edits.take();
                }

                merged["filavimResolved"] = Value::Bool(true);
                *update = merged;
            }

            *row = resolved;
            if self.accept_when_ready.take() == Some((p.parent, p.selected)) {
                self.accept(docs);
            }
            true
        } else {
            if self.accept_when_ready == Some((p.parent, p.selected)) {
                self.accept_when_ready = None;
            }
            self.preparation.retire(rows);
            false
        }
    }

    fn publish_provider_candidates(
        &mut self,
        docs: &Documents,
        p: Pending,
        rows: Vec<Row>,
    ) -> bool {
        let rejection = if self.pending.by_id.remove(&p.id).is_none() {
            Some("request retired during preparation")
        } else {
            match &self.completion {
                None => Some("session ended"),
                Some(current) if current.id != p.session => Some("session replaced"),
                Some(current) if current.mode != docs.editor.mode => Some("editor mode changed"),
                Some(current) if !current.compatible(docs.id(), &docs.editor.buffer) => {
                    Some("document or prefix changed")
                }
                Some(_) => None,
            }
        };
        #[cfg(feature = "diagnostics")]
        {
            let accepted = if rows.is_empty() {
                "accepted empty list"
            } else {
                "accepted candidates"
            };
            self.pending.last_completion = Some(p.decision(rejection.unwrap_or(accepted)));
        }
        if rejection.is_some() {
            self.preparation.retire(rows);
            return false;
        }

        let incomplete = p.incomplete;
        let old_revision = p.revision;

        if let Some(session) = &mut self.completion {
            session.advance(&docs.editor.buffer);
            let query = p.snapshot.slice(session.anchor..p.cursor).to_string();
            let old = session.sources.insert(
                p.server,
                completion::Source {
                    rows,
                    text: p.snapshot,
                    revision: p.revision,
                    encoding: p.encoding,
                    incomplete,
                    query,
                },
            );
            if let Some(old) = old {
                self.preparation.retire(old);
            }
        }

        self.publish_completion(docs);
        self.resolve_selected(docs);
        if old_revision != docs.editor.buffer.revision {
            self.request_completion(docs, false);
        }
        true
    }

    fn publish_feature_panel(&mut self, docs: &Documents, p: Pending, rows: Vec<Row>) -> bool {
        if self.pending.by_id.remove(&p.id).is_some() && p.matches_editor(docs) {
            if p.parent != 0 && matches!(p.kind, Kind::Hover | Kind::Actions) {
                if let Some(panel) = &mut self.panel
                    && panel.kind == p.kind
                    && panel.request == p.parent
                {
                    if rows.is_empty() {
                        return false;
                    }
                    if panel.server.as_deref() != Some(p.server.as_str()) {
                        panel.server = None;
                    }
                    panel.rows.extend(rows);
                    return true;
                }
                if rows.is_empty()
                    && self
                        .pending
                        .by_id
                        .values()
                        .any(|request| request.kind == p.kind && request.parent == p.parent)
                {
                    return false;
                }
            }
            if rows.is_empty() {
                self.message = Some(format!("No results for {}", p.kind.method()));
            }
            let panel = (!rows.is_empty()).then_some(Panel {
                request: if p.parent != 0 && matches!(p.kind, Kind::Hover | Kind::Actions) {
                    p.parent
                } else {
                    p.id
                },
                server: Some(p.server.clone()),
                title: p.kind.method().trim_start_matches("textDocument/").into(),
                presentation: match p.kind {
                    Kind::Hover | Kind::Signature => popup::Presentation::Information,
                    Kind::Actions => popup::Presentation::ContextMenu,
                    _ => popup::Presentation::Picker,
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
            true
        } else {
            self.preparation.retire(rows);
            p.kind == Kind::Execute
        }
    }

    pub fn resolve_selected(&mut self, docs: &Documents) {
        if !self.needs_resolve() {
            return;
        }

        let Some(panel) = &self.panel else {
            return;
        };

        let candidate = panel
            .rows
            .get(panel.selected)
            .and_then(completion::identity);
        if self.pending.by_id.values().any(|p| {
            p.kind == Kind::Resolve
                && p.parent == panel.request
                && p.selected == panel.selected
                && p.candidate.as_deref() == candidate
                && p.matches_editor(docs)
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
        let candidate = candidate.map(str::to_owned);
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
        self.pending
            .cancel_matching(&self.runtimes, |p| p.kind == Kind::Resolve);

        self.serial += 1;
        let id = self.serial;
        self.runtimes.active[&server]
            .client
            .request(id, Kind::Resolve.method(), value);
        self.pending.by_id.insert(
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

    pub fn resolving_selected(&self) -> bool {
        self.panel.as_ref().is_some_and(|panel| {
            self.pending.by_id.values().any(|p| {
                p.kind == Kind::Resolve && p.parent == panel.request && p.selected == panel.selected
            })
        })
    }

    /// A native row callback can outlive the panel for which GPUI built it.
    #[cfg(feature = "native")]
    pub(in crate::gui) fn select_panel_row(&mut self, request: u64, index: usize) -> bool {
        let Some(panel) = self.panel.as_mut().filter(|panel| panel.request == request) else {
            return false;
        };
        panel.selected = index;
        true
    }

    pub fn selection_changed(&mut self, docs: &Documents) {
        self.accept_when_ready = None;
        self.resolve_selected(docs);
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
                && s.tracks_document(docs.id())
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
            self.preparation.retire(old);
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
            Choice::Action(super::RoutedAction {
                mut value,
                server,
                encoding,
                resolved,
            }) => {
                self.pending.cancel_matching(&self.runtimes, |request| {
                    request.kind == Kind::Actions && request.parent == panel.request
                });
                if !self
                    .runtimes
                    .active
                    .get(&server)
                    .is_some_and(|server| server.ready && !server.stopped)
                {
                    return None;
                }

                if value["edit"].is_null() && !resolved {
                    if self.runtimes.active.get(&server).is_some_and(|s| {
                        s.capabilities["codeActionProvider"]["resolveProvider"] == true
                    }) && (value["command"].is_null() || !value["data"].is_null())
                    {
                        // A command-backed action can still need its edit
                        // filled in first, as with TypeScript's Fix All.
                        value["filavimServer"] = Value::String(server);
                        self.request(docs, Kind::ActionResolve, Some(value));
                        return None;
                    }
                    if value["command"].is_null() {
                        self.message = Some(
                            "Server returned an action with no supported edit or command".into(),
                        );
                        return None;
                    }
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
                    self.workspace_edit(docs, value["edit"].clone(), encoding, command);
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

    pub(super) fn install_information(&mut self, kind: Kind, panel: Option<Panel>) {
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

    pub fn dismiss(&mut self) {
        self.signature = None;
        if let Some(old) = self.completion.take() {
            self.preparation.retire(old);
        }
        self.accept_when_ready = None;
        self.panel = None;
        self.pending.cancel_matching(&self.runtimes, |_| true);
    }

    pub fn completion_ready(&self, docs: &Documents) -> bool {
        self.runtimes
            .active
            .values()
            .any(|s| s.ready && !s.stopped && s.tracks_document(docs.id()))
    }
}

/// Check the local TypeScript source once per typing session. Its rows can be
/// displayed immediately, while provider requests are still in flight.
fn add_local_keywords(session: &mut completion::Session, buffer: &crate::buffer::Buffer) -> bool {
    if session.local_checked {
        return false;
    }
    session.local_checked = true;

    let rows: Vec<_> = completion_context::keywords(buffer)
        .iter()
        .map(|word| {
            completion_row(json!({
                "label":word, "insertText":word, "kind":14,
                "detail":"TypeScript type keyword · local", "filavimResolved":true
            }))
        })
        .collect();
    if rows.is_empty() {
        return false;
    }

    session.sources.insert(
        completion::LOCAL_TYPES.into(),
        completion::Source {
            rows,
            text: buffer.text.clone(),
            revision: buffer.revision,
            encoding: Encoding::Utf16,
            incomplete: false,
            query: String::new(),
        },
    );
    true
}
