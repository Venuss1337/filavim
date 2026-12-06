//! Editor-side workspace edit lifecycle, from a client or server request through
//! approval, commit, document reconciliation and the reply to its originating instance.
//! Disk planning and execution remain in crate::lsp::workspace.
use super::{Documents, Kind, Services};
use crate::buffer::Buffer;
use crate::lsp::{self, Encoding};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize},
    mpsc::Receiver,
};
#[cfg(all(test, feature = "gpui-tests"))]
use std::time::Duration;
use std::{collections::BTreeSet, path::PathBuf, sync::atomic::Ordering};

pub struct WorkspaceApproval {
    pub token: u64,
    pub summaries: Vec<String>,
    pub reasons: Vec<String>,
    plan: lsp::workspace::Plan,
    context: WorkspaceContext,
}

struct WorkspaceReplyTarget {
    server_key: String,
    request_id: Value,
    server_started: std::time::Instant,
}

pub(super) struct WorkspaceContext {
    root: PathBuf,
    token: u64,
    indexed: bool,
    documents: Vec<lsp::workspace::OpenDocument>,

    reply: Option<WorkspaceReplyTarget>,
    command: Option<(String, Value)>,
    subscriptions: Vec<FileSubscription>,
}

impl WorkspaceContext {
    /// Approval covers exactly the original set of named buffers, paths and revisions.
    fn matches_workspace(&self, root: &std::path::Path, docs: &Documents) -> bool {
        crate::paths::path_key(&self.root) == crate::paths::path_key(root)
            && self.documents.iter().all(|d| {
                docs.get(d.id).is_some_and(|e| {
                    e.buffer.path.as_ref() == Some(&d.path)
                        && e.buffer.revision == d.snapshot.revision
                })
            })
            && docs
                .order
                .iter()
                .filter_map(|id| docs.get(*id))
                .filter(|e| e.buffer.path.is_some())
                .count()
                == self.documents.len()
    }
}

struct FileSubscription {
    server_key: String,
    server_started: std::time::Instant,
    options: Value,
}

pub(super) struct FileNotifications {
    key: String,
    started: std::time::Instant,
    messages: Vec<(String, Value)>,
}

enum WorkspaceJob {
    Plan {
        value: Value,
        root: PathBuf,
        context: WorkspaceContext,
        encoding: Encoding,
        expected_disk: Vec<(PathBuf, crate::files::DiskState)>,
    },
    Commit {
        plan: lsp::workspace::Plan,
        context: WorkspaceContext,
    },
}

pub(super) enum WorkspaceResult {
    Planned(
        WorkspaceContext,
        Result<lsp::workspace::Plan, lsp::workspace::Failure>,
    ),
    Committed(
        WorkspaceContext,
        lsp::workspace::Outcome,
        Vec<FileNotifications>,
    ),
}

#[allow(
    clippy::large_enum_variant,
    reason = "There is one coordinator per editor. Keeping its single approval inline preserves allocation-free phase transitions."
)]
#[derive(Default)]
enum WorkspacePhase {
    #[default]
    Idle,
    Planning,
    AwaitingApproval(WorkspaceApproval),
    Executing,
}

#[derive(Default)]
pub(super) struct WorkspaceEdits {
    phase: WorkspacePhase,
    cancel: Arc<AtomicBool>,
    progress: Arc<AtomicUsize>,
    total: usize,
    task: Option<Receiver<WorkspaceResult>>,
    requests: BTreeSet<String>,
    leased_servers: BTreeSet<String>,
}

impl WorkspaceEdits {
    fn begin_planning(&mut self) {
        self.cancel = Default::default();
        self.progress = Default::default();
        self.total = 0;
        self.phase = WorkspacePhase::Planning;
    }

    fn take_approval(&mut self) -> Option<WorkspaceApproval> {
        match std::mem::take(&mut self.phase) {
            WorkspacePhase::AwaitingApproval(approval) => Some(approval),
            phase => {
                self.phase = phase;
                None
            }
        }
    }

    pub(super) fn leased_servers(&self) -> &BTreeSet<String> {
        &self.leased_servers
    }

    pub(super) fn take_result(&mut self) -> Option<WorkspaceResult> {
        let result = self.task.as_ref()?.try_recv().ok()?;
        self.task = None;
        Some(result)
    }

    fn submit(&mut self, job: WorkspaceJob) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.task = Some(rx);
        let cancel = self.cancel.clone();
        let progress = self.progress.clone();
        std::thread::spawn(move || {
            let result = match job {
                WorkspaceJob::Plan {
                    value,
                    root,
                    context,
                    encoding,
                    expected_disk,
                } => {
                    let result = lsp::workspace::plan_cancellable(
                        &value,
                        &root,
                        context.documents.clone(),
                        encoding,
                        &expected_disk,
                        &cancel,
                    );
                    WorkspaceResult::Planned(context, result)
                }
                WorkspaceJob::Commit { plan, context } => {
                    let outcome =
                        lsp::workspace::execute_with_progress(plan, &cancel, |completed, _| {
                            progress.store(completed, Ordering::Relaxed);
                            crate::background::wake();
                        });
                    let notifications = context
                        .subscriptions
                        .iter()
                        .map(|subscription| FileNotifications {
                            key: subscription.server_key.clone(),
                            started: subscription.server_started,
                            messages: lsp::workspace::notifications(
                                &outcome,
                                &subscription.options,
                            ),
                        })
                        .collect();
                    WorkspaceResult::Committed(context, outcome, notifications)
                }
            };
            let _ = tx.send(result);
            crate::background::wake();
        });
    }
}

impl Services {
    pub fn workspace_active(&self) -> bool {
        !matches!(self.workspace.phase, WorkspacePhase::Idle)
    }

    pub fn workspace_preparing(&self) -> bool {
        matches!(self.workspace.phase, WorkspacePhase::Planning)
    }

    pub fn workspace_executing(&self) -> bool {
        matches!(self.workspace.phase, WorkspacePhase::Executing)
    }

    pub fn workspace_approval(&self) -> Option<&WorkspaceApproval> {
        match &self.workspace.phase {
            WorkspacePhase::AwaitingApproval(approval) => Some(approval),
            _ => None,
        }
    }

    pub fn workspace_status(&self) -> Option<String> {
        match &self.workspace.phase {
            WorkspacePhase::Executing => Some(format!(
                "Workspace edit: {}/{} processed · Esc cancels",
                self.workspace.progress.load(Ordering::Relaxed),
                self.workspace.total
            )),
            WorkspacePhase::Planning => Some("Planning workspace edit · Esc cancels".into()),
            WorkspacePhase::AwaitingApproval(_) => Some("Review workspace edit".into()),
            WorkspacePhase::Idle => None,
        }
    }

    pub fn workspace_edit(
        &mut self,
        docs: &Documents,
        value: Value,
        encoding: Encoding,
        command: Option<(String, Value)>,
    ) {
        self.workspace_plan(docs, value, encoding, None, command, Vec::new());
    }

    pub fn workspace_edit_from_preview(
        &mut self,
        docs: &Documents,
        value: Value,
        expected_disk: Vec<(PathBuf, crate::files::DiskState)>,
    ) {
        self.workspace_plan(docs, value, Encoding::Utf32, None, None, expected_disk);
    }

    pub(super) fn receive_workspace_edit(
        &mut self,
        docs: &Documents,
        key: &str,
        id: Value,
        params: Value,
    ) {
        let encoding = self.runtimes.active[key].encoding;
        let started = self.runtimes.active[key].started;
        let request_key = format!("{key}:{started:?}:{id}");
        // A repeated active request ID cannot redirect an approved
        // plan. IDs may be reused legitimately after its reply.
        if !self.workspace.requests.insert(request_key) {
            return;
        }

        self.workspace_plan(
            docs,
            params["edit"].clone(),
            encoding,
            Some(WorkspaceReplyTarget {
                server_key: key.to_owned(),
                request_id: id,
                server_started: started,
            }),
            None,
            Vec::new(),
        );
    }

    fn workspace_plan(
        &mut self,
        docs: &Documents,
        value: Value,
        encoding: Encoding,
        reply: Option<WorkspaceReplyTarget>,
        command: Option<(String, Value)>,
        expected_disk: Vec<(PathBuf, crate::files::DiskState)>,
    ) {
        let documents = docs
            .order
            .iter()
            .filter_map(|id| {
                let e = docs.get(*id)?;

                Some(lsp::workspace::OpenDocument {
                    id: *id,
                    path: e.buffer.path.clone()?,
                    snapshot: lsp::Snapshot {
                        text: e.buffer.text.clone(),
                        revision: e.buffer.revision,
                    },
                    baseline: e.buffer.disk_state.clone(),
                    dirty: e.buffer.dirty(),
                })
            })
            .collect();
        self.serial += 1;
        let context = WorkspaceContext {
            root: self.root.clone(),
            token: self.serial,
            indexed: value.get("changes").is_none() && value["documentChanges"].is_array(),
            documents,
            reply,
            command,
            subscriptions: Vec::new(),
        };

        if self.workspace_active() || self.file_busy || self.shutting_down {
            self.workspace_reply(&context,json!({"applied":false,"failureReason":"Another file/workspace operation is active; retry after it finishes"}));
            self.message = Some(
                "Workspace edit not started: another file/workspace operation is active".into(),
            );
            return;
        }

        if let Err(error) = lsp::validate_workspace_edit(&value) {
            let reason = error.to_string();
            self.workspace_reply(&context, json!({"applied":false,"failureReason":reason}));
            self.message = Some(reason);
            return;
        }

        self.workspace.begin_planning();
        self.panel = None;
        self.signature = None;
        self.workspace.submit(WorkspaceJob::Plan {
            value,
            root: self.root.clone(),
            context,
            encoding,
            expected_disk,
        });
    }

    pub(super) fn publish_workspace(&mut self, docs: &mut Documents, result: WorkspaceResult) {
        match result {
            WorkspaceResult::Planned(context, result) => {
                self.workspace.phase = WorkspacePhase::Idle;

                match result {
                    Err(error) => {
                        let reason = error.to_string();
                        self.workspace_reply(&context, json!({
                                "applied": false, "failureReason": reason, "failedChange": error.index
                            }));
                        self.message = Some(reason);
                    }
                    Ok(_) if self.workspace.cancel.load(Ordering::Relaxed) => {
                        let reason = "Workspace edit cancelled before execution";
                        self.workspace_reply(
                            &context,
                            json!({"applied": false, "failureReason": reason}),
                        );
                        self.message = Some(reason.into());
                    }
                    Ok(plan) => {
                        let token = context.token;
                        let needs_confirmation = !plan.confirmations.is_empty();
                        self.workspace.phase =
                            WorkspacePhase::AwaitingApproval(WorkspaceApproval {
                                token,
                                summaries: plan.steps.iter().map(|s| s.summary.clone()).collect(),
                                reasons: plan.confirmations.clone(),
                                plan,
                                context,
                            });
                        if !needs_confirmation {
                            self.workspace_answer(docs, token, true);
                        }
                    }
                }
            }
            WorkspaceResult::Committed(context, outcome, notifications) => {
                self.finish_workspace_commit(docs, context, outcome, notifications);
            }
        }
    }

    pub fn workspace_answer(&mut self, docs: &Documents, token: u64, approved: bool) {
        if self.workspace_approval().is_none_or(|a| a.token != token) {
            return;
        }

        let mut approval = self.workspace.take_approval().unwrap();
        let documents_match = approval.context.matches_workspace(&self.root, docs);
        let owner_alive = approval.context.reply.as_ref().is_none_or(|target| {
            self.runtimes
                .active
                .get(&target.server_key)
                .is_some_and(|server| {
                    server.started == target.server_started
                        && !server.stopped
                        && !server.client.stopped.load(Ordering::Acquire)
                })
        });

        let rejection = if !approved {
            Some("Workspace edit rejected/cancelled by user")
        } else if !documents_match {
            Some("Workspace or open document changed since approval was requested")
        } else if !owner_alive {
            Some("The language-server instance requesting approval has stopped")
        } else if self.file_busy {
            Some("A conflicting file operation is active")
        } else if self.shutting_down {
            Some("Application shutting down")
        } else {
            None
        };

        if let Some(reason) = rejection {
            self.workspace_reply(
                &approval.context,
                json!({"applied":false,"failureReason":reason}),
            );
            self.message = Some(reason.into());
            return;
        }

        approval.context.subscriptions = self
            .runtimes
            .active
            .iter()
            .map(|(key, server)| FileSubscription {
                server_key: key.clone(),
                server_started: server.started,
                options: server.capabilities["workspace"]["fileOperations"].clone(),
            })
            .collect();
        self.workspace.total = approval.plan.steps.len();
        self.workspace.phase = WorkspacePhase::Executing;
        let affected: BTreeSet<_> = approval
            .context
            .documents
            .iter()
            .filter(|d| approval.plan.steps.iter().any(|s| s.touches(&d.path)))
            .map(|d| d.id)
            .collect();
        self.pending
            .cancel_workspace_conflicts(&self.runtimes, &affected);

        self.completion = None;
        self.panel = None;
        self.signature = None;
        self.workspace.submit(WorkspaceJob::Commit {
            plan: approval.plan,
            context: approval.context,
        });
    }

    pub fn cancel_workspace(&mut self, docs: &Documents) {
        if let Some(approval) = self.workspace_approval() {
            let token = approval.token;
            self.workspace_answer(docs, token, false);
        } else if self.workspace_active() {
            self.workspace.cancel.store(true, Ordering::Relaxed);
            self.message = Some(
                "Workspace cancellation requested; committed changes and backups are retained"
                    .into(),
            );
        }
    }

    fn finish_workspace_commit(
        &mut self,
        docs: &mut Documents,
        context: WorkspaceContext,
        mut outcome: lsp::workspace::Outcome,
        notifications: Vec<FileNotifications>,
    ) {
        self.workspace.phase = WorkspacePhase::Idle;

        if let Err(error) = reconcile_workspace(docs, &outcome) {
            if let Some(failure) = &mut outcome.failure {
                failure
                    .reason
                    .push_str(&format!("; editor reconciliation: {error}"));
            } else {
                outcome.failure = Some(error);
            }
        }

        // Keep the initiating server alive through its reply and optional follow-up command.
        if let Some(target) = &context.reply {
            self.workspace
                .leased_servers
                .insert(target.server_key.clone());
        }
        if let Some((key, _)) = &context.command {
            self.workspace.leased_servers.insert(key.clone());
        }
        self.workspace_invalidate(docs, &outcome, &context.documents);

        for FileNotifications {
            key,
            started,
            messages,
        } in notifications
        {
            if let Some(server) = self.runtimes.active.get(&key)
                && server.started == started
            {
                for (method, params) in messages {
                    server.client.notify(&method, params);
                }
            }
        }

        self.update(docs);
        self.workspace_reply(&context, outcome.response());
        self.workspace_changed = outcome.applied.iter().any(|a| a.changed_disk());
        self.renamed_paths
            .extend(
                outcome
                    .applied
                    .iter()
                    .filter_map(|change| match &change.step.operation {
                        lsp::workspace::Operation::Rename { from, to, .. } => {
                            Some((from.clone(), to.clone()))
                        }
                        _ => None,
                    }),
            );
        let message = outcome.summary();
        self.notification(
            if outcome.failure.is_some() {
                crate::gui::toast::Category::Error
            } else {
                crate::gui::toast::Category::Success
            },
            "Workspace edit",
            &message,
        );
        self.message = Some(message);

        if outcome.failure.is_none()
            && let Some((server, mut command)) = context.command
        {
            command["filavimServer"] = Value::String(server);
            self.request(docs, Kind::Execute, Some(command));
        }

        self.workspace.leased_servers.clear();
        self.update(docs);
    }

    fn workspace_invalidate(
        &mut self,
        docs: &Documents,
        outcome: &lsp::workspace::Outcome,
        before: &[lsp::workspace::OpenDocument],
    ) {
        let mut affected: BTreeSet<_> = before
            .iter()
            .filter(|d| outcome.applied.iter().any(|s| s.touches(&d.path)))
            .map(|d| d.id)
            .collect();
        affected.extend(docs.order.iter().filter_map(|id| {
            docs.get(*id)
                .and_then(|e| e.buffer.path.as_ref())
                .filter(|p| outcome.applied.iter().any(|s| s.touches(p)))
                .map(|_| *id)
        }));

        for id in &affected {
            self.syntax.invalidate(*id);
        }
        self.diagnostics.invalidate(&affected);

        for server in self.runtimes.active.values_mut() {
            for id in &affected {
                server.close_document(*id, &mut self.serial);
            }
        }
    }

    fn workspace_reply(&mut self, context: &WorkspaceContext, mut result: Value) {
        if !context.indexed
            && let Some(result) = result.as_object_mut()
        {
            result.remove("failedChange");
        }

        if let Some(WorkspaceReplyTarget {
            server_key: key,
            request_id: id,
            server_started: started,
        }) = &context.reply
        {
            self.workspace
                .requests
                .remove(&format!("{key}:{started:?}:{id}"));

            if let Some(server) = self.runtimes.active.get(key)
                && server.started == *started
            {
                server.client.respond(id.clone(), result);
            }
        }
    }

    pub(super) fn reject_approval_on_shutdown(&mut self) {
        if let Some(approval) = self.workspace.take_approval() {
            self.workspace_reply(
                &approval.context,
                json!({"applied":false,"failureReason":"Application shutting down"}),
            );
        }
    }

    #[cfg(all(test, feature = "gpui-tests"))]
    pub(crate) fn wait_workspace_task(&mut self) {
        if let Some(receiver) = self.workspace.task.take() {
            let result = receiver
                .recv_timeout(Duration::from_secs(10))
                .expect("Workspace worker acknowledgement");
            let (tx, rx) = std::sync::mpsc::channel();
            tx.send(result).unwrap();
            self.workspace.task = Some(rx);
        }
    }
}

/// Replay the committed prefix into the editor. Each text step must still match its
/// planned snapshot. Preserve newer edits and record the first reconciliation failure.
/// Text edits share one undo group per document and remain unsaved.
pub fn reconcile_workspace(
    docs: &mut Documents,
    outcome: &lsp::workspace::Outcome,
) -> Result<(), lsp::workspace::Failure> {
    use lsp::workspace::Operation;
    let mut grouped = BTreeSet::new();
    let mut failure = None;

    for applied in &outcome.applied {
        for removed in &applied.displaced {
            for id in docs.order.clone() {
                let editor = docs.get_mut(id).unwrap();

                if editor
                    .buffer
                    .path
                    .as_ref()
                    .is_some_and(|p| lsp::workspace::relative_path(p, removed).is_some())
                {
                    editor.buffer.path = None;
                    editor.buffer.disk_state = None;
                    editor.buffer.mark_recovered();
                    editor.snippet = None;
                }
            }
        }

        match &applied.step.operation {
            Operation::Text {
                path,
                before,
                edits,
            } => {
                let id = if let Some(id) = docs.find(path) {
                    id
                } else {
                    let mut buffer = Buffer::new(before.clone(), Some(path.clone()));
                    buffer.disk_state = applied.baselines.get(path).cloned();

                    match docs.add(buffer, false) {
                        Ok(id) => id,
                        Err(error) => {
                            failure.get_or_insert_with(|| lsp::workspace::Failure {
                                index: applied.step.index,
                                reason: format!("Cannot open workspace document: {error:#}"),
                            });
                            continue;
                        }
                    }
                };

                let editor = docs.get_mut(id).unwrap();

                if editor.buffer.text != *before {
                    failure.get_or_insert_with(|| lsp::workspace::Failure {
                        index: applied.step.index,
                        reason: "Document changed during workspace execution; disk prefix retained, new editor text preserved".into(),
                    });
                    continue;
                }

                if grouped.insert(id) {
                    editor.buffer.end_group();
                    editor.buffer.begin_group();
                }

                let mut cursor = editor.buffer.cursor;
                let mut anchor = editor.anchor;

                for (range, text) in edits {
                    let inserted = text.chars().count();
                    cursor = project_workspace_position(cursor, range, inserted);
                    anchor = anchor.map(|at| project_workspace_position(at, range, inserted));
                    editor.buffer.replace(range.clone(), text);
                }

                editor.buffer.cursor = cursor.min(editor.buffer.text.len_chars());
                editor.buffer.snap_cursor();

                if let Some(at) = anchor {
                    let saved = editor.buffer.cursor;
                    editor.buffer.cursor = at.min(editor.buffer.text.len_chars());
                    editor.buffer.snap_cursor();
                    editor.anchor = Some(editor.buffer.cursor);
                    editor.buffer.cursor = saved;
                }

                editor.snippet = None;
            }
            Operation::Rename { from, to, .. } => {
                for id in docs.order.clone() {
                    let editor = docs.get_mut(id).unwrap();

                    if let Some(path) = editor
                        .buffer
                        .path
                        .as_ref()
                        .map(|p| PathBuf::from(crate::paths::display_path(p)))
                        && let Some(suffix) = lsp::workspace::relative_path(&path, from)
                    {
                        let path = if suffix.as_os_str().is_empty() {
                            to.clone()
                        } else {
                            to.join(&suffix)
                        };

                        editor.buffer.disk_state = applied.baselines.get(&path).cloned();
                        editor.buffer.path = Some(path);
                        editor.snippet = None;
                    }
                }
            }
            Operation::Create { path, .. } => {
                if let Some(id) = docs.find(path) {
                    docs.get_mut(id).unwrap().buffer.disk_state =
                        applied.baselines.get(path).cloned();
                }
            }
            Operation::Delete { .. } | Operation::Ignore => (),
        }
    }

    for id in grouped {
        if let Some(editor) = docs.get_mut(id) {
            editor.buffer.end_group();
        }
    }

    failure.map_or(Ok(()), Err)
}

fn project_workspace_position(at: usize, range: &std::ops::Range<usize>, inserted: usize) -> usize {
    if at >= range.end {
        at.saturating_add_signed(inserted as isize - range.len() as isize)
    } else if at > range.start {
        range.start + inserted
    } else {
        at
    }
}

pub fn apply_plan(docs: &mut Documents, plan: Vec<lsp::PlannedDocument>) -> anyhow::Result<()> {
    for d in &plan {
        if let Some(id) = docs.find(&d.path) {
            let e = docs.get(id).unwrap();
            anyhow::ensure!(
                d.revision == Some(e.buffer.revision) && d.before == e.buffer.text,
                "Document changed before workspace edit"
            );
        } else {
            anyhow::ensure!(
                d.revision.is_none(),
                "Document closed before workspace edit"
            );
        }
    }

    for d in plan {
        let id = if let Some(id) = docs.find(&d.path) {
            id
        } else {
            let mut buffer = Buffer::new(d.before, Some(d.path));
            buffer.disk_state = d.disk_state;
            docs.add(buffer, false)?
        };

        let e = docs.get_mut(id).unwrap();
        e.buffer.end_group();
        e.buffer.begin_group();
        for (r, t) in d.edits {
            e.buffer.replace(r, &t);
        }
        e.buffer.end_group();
    }

    Ok(())
}
