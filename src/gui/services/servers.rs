//! Runtime selection, process lifetime and document synchronization. Server events are
//! collected fairly before dispatch, so applying an event cannot change the collection order.
use super::{Choice, Documents, Row, ServerPoll, Services, responses::ResponseWorker};
use crate::gui::toast;
use crate::{
    background,
    buffer::Buffer,
    lsp::{self, Encoding},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// Runtime state without cloning details or retrieving the process stderr.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RuntimePhase {
    Starting,
    Running,
    RetryScheduled,
    Stopped,
    Failed,
}

impl RuntimePhase {
    fn label(self) -> &'static str {
        match self {
            Self::Starting => "Starting",
            Self::Running => "Running",
            Self::RetryScheduled => "Retry scheduled",
            Self::Stopped => "Stopped",
            Self::Failed => "Failed",
        }
    }
}

#[derive(Clone, Debug)]
pub struct RuntimeInfo {
    pub root: PathBuf,
    pub command: String,
    pub args: Vec<String>,
    pub state: &'static str,
    pub startup: Option<Duration>,
    pub failure: Option<String>,
    pub capabilities: Value,
    pub stderr: String,
}

struct SyncedDocument {
    uri: String,
    revision: u64,
    diagnostic_request: Option<DiagnosticPull>,
    diagnostics_dirty: bool,
}

#[derive(Clone, Copy)]
struct DiagnosticPull {
    request: u64,
    revision: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SaveNotification {
    Disabled,
    UriOnly,
    IncludeText,
}

pub(super) struct Server {
    pub(super) client: lsp::Client,
    pub(super) ready: bool,
    pub(super) encoding: Encoding,
    documents: BTreeMap<u64, SyncedDocument>,
    pub(super) stopped: bool,
    pub(super) resolve: bool,
    save_notification: SaveNotification,
    pub(super) id: String,
    root: PathBuf,
    config: lsp::ServerConfig,
    pub(super) started: std::time::Instant,
    startup: Option<Duration>,
    pub(super) capabilities: Value,
    failure: Option<String>,
    retries: usize,
    retry_at: Option<std::time::Instant>,
}

const MAX_EVENTS_PER_POLL: usize = 32;
const EVENT_COLLECTION_BUDGET: Duration = Duration::from_millis(2);
const LSP_RETRY_DELAYS: [Duration; 2] = [Duration::from_millis(250), Duration::from_secs(1)];

impl Server {
    fn start(
        id: String,
        root: PathBuf,
        config: lsp::ServerConfig,
        timeout_ms: u64,
        retries: usize,
        authorize: impl FnOnce() -> anyhow::Result<()> + Send + 'static,
    ) -> Self {
        Self {
            client: lsp::Client::start_checked(
                config.clone(),
                root.clone(),
                Duration::from_millis(timeout_ms),
                authorize,
            ),
            ready: false,
            encoding: Encoding::Utf16,
            documents: BTreeMap::new(),
            stopped: false,
            resolve: false,
            save_notification: SaveNotification::Disabled,
            id,
            root,
            config,
            started: std::time::Instant::now(),
            startup: None,
            capabilities: Value::Null,
            failure: None,
            retries,
            retry_at: None,
        }
    }

    fn sync_document(
        &mut self,
        id: u64,
        path: &std::path::Path,
        language: &str,
        buffer: &Buffer,
    ) -> bool {
        if self.stopped {
            return false;
        }

        let Ok(uri) = lsp::uri(path) else {
            return false;
        };

        let previous = self.documents.get(&id);

        if previous.is_some_and(|synced| synced.uri == uri && synced.revision == buffer.revision) {
            return false;
        }

        // A path change closes the old URI before opening the same buffer under its new name.
        let previous_revision = match previous {
            Some(synced) if synced.uri == uri => Some(synced.revision),
            Some(SyncedDocument {
                uri: old_uri,
                diagnostic_request,
                ..
            }) => {
                if let Some(pull) = diagnostic_request {
                    self.client.cancel(pull.request);
                }
                self.client.notify(
                    "textDocument/didClose",
                    json!({"textDocument": {"uri": old_uri}}),
                );
                None
            }
            None => None,
        };
        let changes = previous_revision.and_then(|revision| {
            buffer
                .changes_since(revision)
                .map(|edits| (revision, edits))
        });
        self.client.document_changes(
            uri.clone(),
            language.into(),
            buffer.revision,
            buffer.text.clone(),
            previous_revision.is_none(),
            changes,
        );
        let diagnostic_request =
            previous_revision.and_then(|_| previous.and_then(|old| old.diagnostic_request));
        self.documents.insert(
            id,
            SyncedDocument {
                uri,
                revision: buffer.revision,
                diagnostic_request,
                diagnostics_dirty: true,
            },
        );
        if self.capabilities["diagnosticProvider"]["interFileDependencies"] == true {
            self.mark_diagnostics_dirty();
        }
        true
    }

    fn phase(&self) -> RuntimePhase {
        if self.retry_at.is_some() {
            RuntimePhase::RetryScheduled
        } else if self.failure.is_some() {
            RuntimePhase::Failed
        } else if self.stopped || self.client.stopped.load(Ordering::Acquire) {
            RuntimePhase::Stopped
        } else if self.ready {
            RuntimePhase::Running
        } else {
            RuntimePhase::Starting
        }
    }

    pub(super) fn tracks_document(&self, document: u64) -> bool {
        self.documents.contains_key(&document)
    }

    /// Match publishDiagnostics against the URI and last revision sent to this process.
    /// Servers may omit the protocol version.
    pub(super) fn diagnostic_document(
        &self,
        uri: &str,
        version: Option<u64>,
    ) -> Option<(u64, u64)> {
        let (&document, synced) = self
            .documents
            .iter()
            .find(|(_, synced)| same_document_uri(&synced.uri, uri))?;
        version
            .is_none_or(|version| version == synced.revision)
            .then_some((document, synced.revision))
    }

    pub(super) fn close_document(&mut self, id: u64, serial: &mut u64) {
        if let Some(SyncedDocument {
            uri,
            diagnostic_request,
            ..
        }) = self.documents.remove(&id)
        {
            if let Some(pull) = diagnostic_request {
                self.client.cancel(pull.request);
            }
            self.client
                .notify("textDocument/didClose", json!({"textDocument":{"uri":uri}}));
            if self.capabilities["diagnosticProvider"]["interFileDependencies"] == true {
                self.mark_diagnostics_dirty();
            }
            self.request_diagnostics(serial);
        }
    }

    fn request_diagnostics(&mut self, serial: &mut u64) {
        if self.stopped || !self.capabilities["diagnosticProvider"].is_object() {
            return;
        }
        let provider = &self.capabilities["diagnosticProvider"];
        // Reserve transport capacity for synchronization and foreground requests.
        const MAX_PULLS: usize = 8;
        let slots = MAX_PULLS.saturating_sub(
            self.documents
                .values()
                .filter(|doc| doc.diagnostic_request.is_some())
                .count(),
        );
        for document in self
            .documents
            .values_mut()
            .filter(|doc| doc.diagnostics_dirty && doc.diagnostic_request.is_none())
            .take(slots)
        {
            let mut params = json!({"textDocument": {"uri": document.uri}});
            if let Some(identifier) = provider["identifier"].as_str() {
                params["identifier"] = json!(identifier);
            }
            *serial += 1;
            self.client
                .request(*serial, "textDocument/diagnostic", params);
            document.diagnostic_request = Some(DiagnosticPull {
                request: *serial,
                revision: document.revision,
            });
            document.diagnostics_dirty = false;
        }
    }

    fn mark_diagnostics_dirty(&mut self) {
        for document in self.documents.values_mut() {
            document.diagnostics_dirty = true;
        }
    }

    /// Retire the pull even if the buffer changed, so the latest revision can be requested.
    fn finish_diagnostic_pull(&mut self, id: u64) -> Option<(String, u64)> {
        let document = self.documents.values_mut().find(|doc| {
            doc.diagnostic_request
                .is_some_and(|pull| pull.request == id)
        })?;
        let pull = document.diagnostic_request.take()?;
        Some((document.uri.clone(), pull.revision))
    }

    fn initialized(&mut self, encoding: Encoding, capabilities: Value) {
        self.ready = true;
        self.client.notify(
            "workspace/didChangeConfiguration",
            json!({"settings":self.config.settings}),
        );
        self.startup = Some(self.started.elapsed());

        let save = &capabilities["textDocumentSync"]["save"];
        self.save_notification = if save.is_object() && save["includeText"] == true {
            SaveNotification::IncludeText
        } else if save == true || save.is_object() {
            SaveNotification::UriOnly
        } else {
            SaveNotification::Disabled
        };
        self.encoding = encoding;
        self.resolve =
            capabilities["completionProvider"]["resolveProvider"].as_bool() == Some(true);
        self.capabilities = capabilities;
    }

    fn record_stop(&mut self, message: &str, shutting_down: bool) {
        self.stopped = true;
        self.failure = Some(message.to_owned());

        if self.ready
            && self.startup.is_some_and(|startup| {
                self.started.elapsed().saturating_sub(startup) >= Duration::from_secs(60)
            })
        {
            self.retries = 0;
        }

        if !shutting_down && let Some(delay) = LSP_RETRY_DELAYS.get(self.retries).copied() {
            self.retry_at = Some(std::time::Instant::now() + delay);
            std::thread::spawn(move || {
                std::thread::sleep(delay);
                background::wake();
            });
        }
    }

    /// Returns true when dynamic registration asks us to reconsider completion for the active input.
    fn answer_client_request(&mut self, id: Value, method: &str, params: &Value) -> bool {
        if matches!(
            method,
            "client/registerCapability" | "client/unregisterCapability"
        ) {
            let registrations = params
                .get("registrations")
                .or_else(|| params.get("unregisterations"))
                .or_else(|| params.get("unregistrations"));

            if registrations.and_then(Value::as_array).is_none_or(|items| {
                items
                    .iter()
                    .any(|r| r["method"] != "textDocument/completion")
            }) {
                self.client.respond_error(
                    id,
                    -32602,
                    "Only dynamic completion registration is supported",
                );
                return false;
            }
        }

        let result = match method {
            "client/registerCapability" => {
                for registration in params["registrations"].as_array().into_iter().flatten() {
                    if registration["method"] == "textDocument/completion" {
                        let options = registration["registerOptions"]
                            .as_object()
                            .map_or_else(|| json!({}), |options| Value::Object(options.clone()));
                        self.resolve = options["resolveProvider"] == true;
                        self.capabilities["completionProvider"] = options;
                    }
                }

                Value::Null
            }
            "client/unregisterCapability" => {
                for registration in params["unregisterations"].as_array().into_iter().flatten() {
                    if registration["method"] == "textDocument/completion" {
                        self.capabilities["completionProvider"] = Value::Null;
                        self.resolve = false;
                    }
                }

                Value::Null
            }
            "workspace/configuration" => lsp::configuration_values(&self.config.settings, params),
            "workspace/workspaceFolders" => {
                let root = &self.root;
                json!([{
                    "uri": lsp::uri(root).unwrap_or_default(),
                    "name": root.file_name().unwrap_or_default().to_string_lossy()
                }])
            }
            "window/showMessageRequest" => Value::Null,
            _ => {
                self.client
                    .respond_error(id, -32601, "Client method is unsupported");
                return false;
            }
        };
        self.client.respond(id, result);

        method == "client/registerCapability"
    }
}

#[derive(Default)]
pub(super) struct ServerRuntimes {
    pub(super) active: BTreeMap<String, Server>,
    retired: Vec<lsp::Client>,
    retiring: BTreeMap<String, Arc<AtomicBool>>,
    paused: BTreeSet<String>,
    pub(super) manual_start: bool,
    first_server_index: usize,
}

impl ServerRuntimes {
    fn collect_events(&mut self) -> Vec<(String, lsp::Event)> {
        let keys: Vec<_> = self.active.keys().cloned().collect();
        let mut events = Vec::new();

        if !keys.is_empty() {
            let start = std::time::Instant::now();
            'drain: loop {
                let mut found = false;

                for i in 0..keys.len() {
                    let key = &keys[(i + self.first_server_index) % keys.len()];
                    if let Ok(event) = self.active[key].client.events.try_recv() {
                        events.push((key.clone(), event));
                        found = true;
                    }

                    if events.len() >= MAX_EVENTS_PER_POLL
                        || start.elapsed() >= EVENT_COLLECTION_BUDGET
                    {
                        background::wake();
                        break 'drain;
                    }
                }

                if !found {
                    break;
                }
            }
            self.first_server_index = (self.first_server_index + 1) % keys.len();
        }

        events
    }

    pub(super) fn reap_stopped(&mut self, worker: &mut ResponseWorker) -> bool {
        let retiring = self.retired.len();
        for client in std::mem::take(&mut self.retired) {
            if client.stopped.load(Ordering::Acquire) {
                worker.retire(client);
            } else {
                self.retired.push(client);
            }
        }
        self.retired.len() != retiring
    }

    pub(super) fn retry_due(&self) -> bool {
        self.active.values().any(|server| {
            server
                .retry_at
                .is_some_and(|at| at <= std::time::Instant::now())
        })
    }
}

impl Services {
    pub(super) fn synchronize_servers(&mut self, docs: &Documents, live: &BTreeSet<u64>) {
        for server in self.runtimes.active.values_mut() {
            let closed: Vec<_> = server
                .documents
                .keys()
                .filter(|id| !live.contains(id))
                .copied()
                .collect();

            for id in closed {
                server.close_document(id, &mut self.serial);
            }
        }

        let config = &docs.editor.config.lsp;
        let paths = if config.enabled && !self.defer_language_discovery {
            docs.order
                .iter()
                .filter_map(|id| docs.get(*id)?.buffer.path.as_ref())
                .filter(|path| lsp::language(path).is_some())
                .cloned()
                .collect()
        } else {
            BTreeSet::new()
        };

        // Observe all eligible documents, including parked tabs. Opening a text
        // file beside a source document must not stop that document's server.
        self.manager.set_workspace(&self.root);
        self.manager.observe(paths);
        if !config.enabled {
            if !self.runtimes.active.is_empty() {
                self.restart();
            }
            return;
        }
        if self.defer_language_discovery || !config.auto_start && !self.runtimes.manual_start {
            return;
        }

        self.runtimes
            .retiring
            .retain(|_, stopped| !stopped.load(Ordering::Acquire));

        let Some(authorization) = &self.manager.snapshot.authorization else {
            let obsolete: Vec<_> = self.runtimes.active.keys().cloned().collect();
            for key in obsolete {
                self.stop_instance(&key);
            }
            return;
        };
        let authorization = authorization.clone();

        if !self.manager.has_snapshot {
            return;
        }

        let mut desired = BTreeMap::<String, BTreeSet<u64>>::new();
        let mut synchronized = BTreeSet::new();
        let defaults = lsp::Config::default();
        let preferences = self.manager.preferences();

        for id in &docs.order {
            let e = docs.get(*id).unwrap();
            let Some(path) = &e.buffer.path else {
                continue;
            };

            if !self
                .manager
                .snapshot
                .trusted_paths
                .contains(&crate::paths::path_key(path))
            {
                continue;
            }

            let Some(language) = lsp::language(path) else {
                continue;
            };

            let configurations =
                self.configurations_for(e, path, language, &defaults, &preferences);

            for resolved in configurations {
                if preferences.all_disabled == Some(true) {
                    continue;
                }

                let config = resolved.config;
                let key = format!("{}@{}", config.name, crate::paths::path_key(&resolved.root));
                desired.entry(key.clone()).or_default().insert(*id);
                if self.runtimes.paused.contains(&resolved.id)
                    || self.runtimes.retiring.contains_key(&key)
                {
                    continue;
                }
                if self
                    .runtimes
                    .active
                    .get(&key)
                    .is_some_and(|s| s.config != config)
                {
                    self.stop_instance(&key);
                    continue;
                }

                let mut retries = 0;

                if let Some(server) = self.runtimes.active.get(&key)
                    && server.client.stopped.load(Ordering::Acquire)
                    && server
                        .retry_at
                        .is_some_and(|at| at <= std::time::Instant::now())
                {
                    retries = server.retries + 1;
                    self.stop_instance(&key);
                    self.runtimes.retiring.remove(&key);
                }

                let server = self.runtimes.active.entry(key.clone()).or_insert_with(|| {
                    let authorization = authorization.clone();
                    let root = resolved.root.clone();
                    let document = path.clone();
                    #[cfg(feature = "perf")]
                    crate::perf::startup_stage("startup.lsp_activation_scheduled");
                    Server::start(
                        resolved.id,
                        resolved.root,
                        config,
                        e.config.lsp.timeout_ms,
                        retries,
                        move || authorization.check(&root, Some(&document)),
                    )
                });
                if server.sync_document(*id, path, language, &e.buffer) {
                    synchronized.insert(key);
                }
            }
        }

        for key in synchronized {
            self.runtimes
                .active
                .get_mut(&key)
                .unwrap()
                .request_diagnostics(&mut self.serial);
        }

        // A path-resolution refresh must not retire a compatible process between
        // closing its old URI and opening the new one. Likewise, acknowledge a
        // server edit and queue its command before releasing its process lease.
        if self.manager.busy {
            return;
        }
        let obsolete: Vec<_> = self
            .runtimes
            .active
            .keys()
            .filter(|key| {
                !desired.contains_key(*key)
                    && !self.workspace.leased_servers().contains(*key)
                    && !self
                        .pending
                        .executing_servers()
                        .any(|server| server == *key)
            })
            .cloned()
            .collect();
        for key in obsolete {
            self.stop_instance(&key);
        }
        for (key, documents) in desired {
            if let Some(server) = self.runtimes.active.get_mut(&key) {
                let detached: Vec<_> = server
                    .documents
                    .keys()
                    .filter(|id| !documents.contains(id))
                    .copied()
                    .collect();
                for id in detached {
                    server.close_document(id, &mut self.serial);
                    self.diagnostics.remove_document_source(&key, id);
                }
            }
        }
    }

    fn configurations_for(
        &self,
        e: &crate::editor::Editor,
        path: &std::path::Path,
        language: &str,
        defaults: &lsp::Config,
        preferences: &crate::lsp_manager::Preferences,
    ) -> Vec<crate::lsp_manager::Resolved> {
        let explicit = e
            .config
            .lsp
            .servers
            .iter()
            .find(|s| s.enabled && s.languages.iter().any(|l| l == language));
        let custom = explicit.is_some_and(|s| !defaults.servers.iter().any(|d| d == s));
        let catalog_language = crate::lsp_catalog::primary(language).is_some();
        // Preserve legacy custom configurations until the user explicitly
        // chooses a catalog primary for this language and scope.
        let manager_primary_override = preferences.primary.contains_key(language);
        let use_editor_config = custom && !manager_primary_override || !catalog_language;
        let mut configurations: Vec<_> = if use_editor_config {
            e.config
                .lsp
                .servers
                .iter()
                .filter(|s| s.enabled && s.languages.iter().any(|l| l == language))
                .map(|s| crate::lsp_manager::Resolved {
                    id: s.name.clone(),
                    root: self.root.clone(),
                    config: s.clone(),
                })
                .collect()
        } else {
            Vec::new()
        };

        if let Some(resolved) = self
            .manager
            .snapshot
            .resolved
            .get(&crate::paths::path_key(path))
        {
            for item in resolved {
                if (!use_editor_config
                    || crate::lsp_catalog::entry(&item.id)
                        .is_some_and(|entry| entry.project_scoped()))
                    && (explicit.is_some() || preferences.enabled.contains(&item.id))
                    && !configurations.iter().any(|existing| existing.id == item.id)
                {
                    configurations.push(item.clone());
                }
            }
        }
        configurations
    }

    fn server_stopped(&mut self, key: &str, message: String, docs: &Documents) {
        if self
            .signature
            .as_ref()
            .is_some_and(|p| p.server.as_deref() == Some(key))
        {
            self.signature = None;
        }

        let server = self.runtimes.active.get_mut(key).unwrap();
        server.record_stop(&message, self.shutting_down);

        self.diagnostics.remove_server(key);
        self.pending.forget_server(key);
        self.remove_server_panel(key);
        if let Some(session) = &mut self.completion {
            session.sources.remove(key);
        }
        self.publish_completion(docs);

        if !self.shutting_down {
            self.notification(toast::Category::Error, "Language server", &message);
        }
    }

    /// Defer completion retries until the caller has published prepared replies.
    pub(super) fn poll_language_servers(&mut self, docs: &mut Documents) -> ServerPoll {
        let mut effects = ServerPoll::default();

        for (key, event) in self.runtimes.collect_events() {
            match event {
                lsp::Event::Ready {
                    encoding,
                    capabilities,
                } => {
                    let server = self.runtimes.active.get_mut(&key).unwrap();
                    server.initialized(encoding, capabilities);
                    #[cfg(feature = "perf")]
                    crate::perf::startup_stage("startup.lsp_ready");
                    server.request_diagnostics(&mut self.serial);
                    self.automatic_completion(docs);
                    self.notification(
                        toast::Category::Information,
                        "Language server",
                        &format!("{key} ready"),
                    );
                    effects.changed = true;
                }
                lsp::Event::Stopped(message) => {
                    self.server_stopped(&key, message, docs);
                    effects.changed = true;
                }
                lsp::Event::ServerRequest { id, method, params } => {
                    if method == "workspace/diagnostic/refresh" {
                        let server = self.runtimes.active.get_mut(&key).unwrap();
                        server.client.respond(id, Value::Null);
                        server.mark_diagnostics_dirty();
                        server.request_diagnostics(&mut self.serial);
                        continue;
                    }
                    if method == "workspace/applyEdit" {
                        self.receive_workspace_edit(docs, &key, id, params);
                        continue;
                    }

                    if self
                        .runtimes
                        .active
                        .get_mut(&key)
                        .unwrap()
                        .answer_client_request(id, &method, &params)
                    {
                        // Some servers advertise completion only after initialization.
                        // Re-evaluate the current input when it becomes available.
                        self.automatic_completion(docs);
                    }
                }
                lsp::Event::Notification { method, params }
                    if method == "textDocument/publishDiagnostics" =>
                {
                    self.receive_diagnostics(&key, params);
                }
                lsp::Event::Reply {
                    id,
                    mut result,
                    error,
                } => {
                    let server = self.runtimes.active.get_mut(&key).unwrap();
                    if let Some((uri, revision)) = server.finish_diagnostic_pull(id) {
                        server.request_diagnostics(&mut self.serial);
                        if result["kind"] == "full" && result["items"].is_array() {
                            self.prepare_diagnostics(
                                &key,
                                &uri,
                                Some(revision),
                                result["items"].take(),
                            );
                        }
                    } else {
                        self.receive_reply(docs, id, result, error, &mut effects);
                    }
                }
                _ => {}
            }
        }

        effects
    }

    pub(super) fn poll_manager(&mut self, docs: &Documents) -> bool {
        let manager_was_busy = self.manager.busy;
        let operation = self.manager.operation.clone();

        if manager_was_busy && !self.manager_notified {
            self.manager_notified = true;

            if let Some(crate::lsp_manager::Operation::Install(id)) = &operation {
                self.notification(
                    toast::Category::Information,
                    "Language tools",
                    &format!("Installing / updating {id}"),
                );
            }
        }

        let changed = self.manager.poll();

        if manager_was_busy && !self.manager.busy {
            self.manager_notified = false;

            if self.manager.loaded
                && matches!(
                    &operation,
                    Some(
                        crate::lsp_manager::Operation::Install(_)
                            | crate::lsp_manager::Operation::Remove(_)
                            | crate::lsp_manager::Operation::Rollback(_)
                            | crate::lsp_manager::Operation::RepairRuntime
                            | crate::lsp_manager::Operation::Cleanup
                    )
                )
            {
                if let Some(error) = self.manager.error.clone() {
                    self.notification(toast::Category::Error, "Language tools", &error);
                } else if let Some(notice) = self.manager.snapshot.operation_notice.take() {
                    self.notification(toast::Category::Information, "Language tools", &notice);
                } else {
                    let message = match &operation {
                        Some(crate::lsp_manager::Operation::Install(id)) => {
                            format!("{id} installation completed")
                        }
                        Some(crate::lsp_manager::Operation::Remove(id)) => {
                            format!("{id} managed installation removed")
                        }
                        Some(crate::lsp_manager::Operation::Rollback(id)) => {
                            format!("Previous managed {id} version activated")
                        }
                        Some(crate::lsp_manager::Operation::RepairRuntime) => {
                            "Managed Node runtime verified and activated".into()
                        }
                        Some(crate::lsp_manager::Operation::Cleanup) => {
                            "Unused tool cleanup completed".into()
                        }
                        _ => unreachable!(),
                    };
                    self.notification(toast::Category::Success, "Language tools", &message);
                }
            }
        }

        if manager_was_busy
            && !self.manager.busy
            && self.manager.loaded
            && self.manager.error.is_none()
        {
            use crate::lsp_manager::{Change, Operation};

            match self.manager.operation.take() {
                Some(Operation::Install(id))
                | Some(Operation::Configure {
                    change: Change::Select(id),
                    ..
                })
                | Some(Operation::Configure {
                    change: Change::Enable(id, true),
                    ..
                }) => {
                    self.runtimes.paused.remove(&id);
                }
                _ => {}
            }
        }

        if changed {
            self.update(docs);
            if manager_was_busy && !self.manager.busy && self.manager.snapshot.trusted {
                self.automatic_completion(docs);
            }
        }

        changed
    }

    pub fn saved(&mut self, docs: &Documents, document: u64) {
        self.update(docs);
        let Some(editor) = docs.get(document) else {
            return;
        };

        for server in self.runtimes.active.values() {
            if server.save_notification != SaveNotification::Disabled
                && let Some(SyncedDocument { uri, .. }) = server.documents.get(&document)
            {
                let include_text = server.save_notification == SaveNotification::IncludeText;
                // A newer dirty buffer would describe different text than the snapshot just saved.
                if include_text && editor.buffer.dirty() {
                    continue;
                }

                server.client.saved(
                    uri.clone(),
                    include_text.then(|| editor.buffer.text.clone()),
                );
            }
        }
    }

    pub fn info(&mut self, docs: &Documents) {
        let rows = self
            .runtimes
            .active
            .iter()
            .map(|(name, s)| Row {
                label: format!(
                    "{}: {} · {} documents · outgoing {} / {} bytes · incoming {}",
                    name,
                    if s.stopped {
                        "stopped"
                    } else if s.ready {
                        "ready"
                    } else {
                        "initializing"
                    },
                    s.documents.len(),
                    s.client.input_metrics.snapshot().depth,
                    s.client.input_metrics.snapshot().approximate_bytes,
                    s.client.event_metrics.snapshot().depth
                ),
                detail: String::new(),
                choice: Choice::Text,
            })
            .collect();

        #[cfg(feature = "diagnostics")]
        let rows = {
            let mut rows: Vec<Row> = rows;
            rows.extend(self.completion_diagnostics(docs));
            rows
        };
        self.show(docs, "Language servers", rows);
    }

    fn remove_server_panel(&mut self, key: &str) {
        if self.panel.as_ref().is_some_and(|panel| {
            panel.server.as_deref() == Some(key)
                || panel.rows.iter().any(|row| match &row.choice {
                    Choice::Action(action) => action.server == key,
                    Choice::Completion(item) => item["filavimProvider"].as_str() == Some(key),
                    _ => false,
                })
        }) {
            self.panel = None;
            self.accept_when_ready = None;
        }
    }

    fn stop_instance(&mut self, key: &str) {
        if self
            .signature
            .as_ref()
            .is_some_and(|p| p.server.as_deref() == Some(key))
        {
            self.signature = None;
        }

        if let Some(session) = &mut self.completion {
            session.sources.remove(key);
        }
        if let Some(server) = self.runtimes.active.remove(key) {
            server.client.shutdown();
            self.runtimes
                .retiring
                .insert(key.into(), server.client.stopped.clone());
            self.runtimes.retired.push(server.client);
            self.pending.forget_server(key);
            self.diagnostics.remove_server(key);

            self.remove_server_panel(key);
        }
    }

    pub fn control(&mut self, id: &str, start: bool, restart: bool) {
        if start {
            self.runtimes.manual_start = true;
            self.runtimes.paused.remove(id);
        } else {
            self.runtimes.paused.insert(id.into());
        }

        let failed = self
            .runtimes
            .active
            .values()
            .any(|s| s.id == id && (s.stopped || s.client.stopped.load(Ordering::Acquire)));

        if !start || restart || failed {
            let keys: Vec<_> = self
                .runtimes
                .active
                .iter()
                .filter(|(_, s)| s.id == id)
                .map(|(k, _)| k.clone())
                .collect();
            for key in keys {
                self.stop_instance(&key);
            }
            if !self.shutting_down {
                self.notification(
                    toast::Category::Information,
                    "Language server",
                    &format!(
                        "{id}: {}",
                        if start {
                            "restart requested"
                        } else {
                            "stop requested"
                        }
                    ),
                );
            }
        }
    }

    pub fn runtime(&self, id: &str) -> Vec<RuntimeInfo> {
        self.runtimes
            .active
            .values()
            .filter(|s| s.id == id)
            .map(|s| RuntimeInfo {
                root: s.root.clone(),
                command: s.config.command.clone(),
                args: s.config.args.clone(),
                state: s.phase().label(),
                startup: s.startup,
                failure: s.failure.clone(),
                capabilities: s.capabilities.clone(),
                stderr: s.client.stderr(),
            })
            .collect()
    }

    pub fn document_runtime_phase(&self, document: u64, id: &str) -> Option<RuntimePhase> {
        self.runtimes
            .active
            .values()
            .find(|server| server.id == id && server.tracks_document(document))
            .map(Server::phase)
    }

    pub fn paused(&self, id: &str) -> bool {
        self.runtimes.paused.contains(id)
    }

    pub fn restart(&mut self) {
        self.signature = None;
        if let Some(old) = self.completion.take() {
            self.preparation.retire(old);
        }
        for (key, server) in std::mem::take(&mut self.runtimes.active) {
            self.runtimes
                .retiring
                .insert(key, server.client.stopped.clone());
            server.client.shutdown();
            self.runtimes.retired.push(server.client);
        }

        self.pending = Default::default();
        self.accept_when_ready = None;
        self.diagnostics.retire_reports(&mut self.preparation);
        self.panel = None;
        self.preparation.cancel_all();
    }

    pub fn shutdown(&mut self) {
        self.reject_approval_on_shutdown();

        self.shutting_down = true;
        self.manager.shutdown();
        for s in self.runtimes.active.values() {
            s.client.shutdown();
        }
    }

    pub fn stopped(&self) -> bool {
        !self.workspace_executing()
            && !self.workspace_preparing()
            && !self.manager.busy
            && self
                .runtimes
                .active
                .values()
                .all(|s| s.client.stopped.load(Ordering::Acquire))
            && self
                .runtimes
                .retired
                .iter()
                .all(|s| s.stopped.load(Ordering::Acquire))
    }
}

pub(super) fn same_document_uri(a: &str, b: &str) -> bool {
    a == b
        || match (lsp::path(a), lsp::path(b)) {
            (Ok(a), Ok(b)) => crate::paths::path_key(&a) == crate::paths::path_key(&b),
            _ => false,
        }
}
