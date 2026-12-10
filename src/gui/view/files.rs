//! File jobs, conflict decisions, recovery and shutdown. Executor results return to their owning document.
use super::*;
use anyhow::Context as _;

enum InitialTarget {
    Project(PathBuf),
    File(io::Done),
}

impl EditorView {
    pub(super) fn workspace_file_busy(&self) -> bool {
        self.files.has_pending_job()
            || self.prompt
            || self.files.quitting
            || self
                .confirmation
                .as_ref()
                .is_some_and(|c| !matches!(c.decision, Decision::Workspace { .. }))
    }

    pub fn open_initial(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        // Until the tracked open completes, the startup canvas does not own edits.
        self.prompt = true;
        let origin = self.completion_position();
        let task = cx.background_executor().spawn(async move {
            let path = crate::files::resolve_path(&path)
                .with_context(|| format!("Cannot open {}", path.display()))?;
            if path.is_dir() {
                return Ok(InitialTarget::Project(path));
            }

            io::Job::Open {
                path,
                revision: origin.revision,
                document: origin.document_id,
            }
            .run()
            .map(InitialTarget::File)
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |v, cx| {
                v.prompt = false;
                if v.files.quitting {
                    return;
                }
                if v.completion_position() != origin || v.workspace_file_busy() {
                    v.reconcile_editor_state(cx);
                    return;
                }

                match result {
                    Ok(InitialTarget::Project(path)) => v.open_project(path, cx),
                    Ok(InitialTarget::File(done)) => {
                        let io::Done::Open { path, .. } = &done else {
                            unreachable!("initial file job must return a tracked open result");
                        };
                        v.use_initial_file_root(path, cx);
                        #[cfg(feature = "perf")]
                        let requested = path.clone();
                        v.finish_file_job(Ok(done), cx);
                        #[cfg(feature = "perf")]
                        if v.model.editor.buffer.path.as_ref() == Some(&requested) {
                            crate::perf::startup_stage("startup.document_loaded");
                            v.files.startup_paint = Some(StartupPaint {
                                document: v.model.id(),
                                painted: false,
                            });
                        }
                    }
                    Err(error) => v.finish_file_job(Err(error), cx),
                }
            });
        })
        .detach();
    }

    fn use_initial_file_root(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        let directory = path.parent().unwrap_or(path).to_owned();
        self.services.root = directory.clone();
        self.explorer.root = directory.clone();

        if crate::lsp::language(path).is_none() {
            return;
        }

        // Publish the verified document and schedule syntax now. Find its working
        // project before automatic LSP discovery so it sees the right trust scope.
        self.services.defer_language_discovery = true;
        let path = path.to_owned();
        let located = path.clone();
        let task = cx
            .background_executor()
            .spawn(async move { crate::paths::find_project_root(&located) });
        cx.spawn(async move |view, cx| {
            let root = task.await;
            let _ = view.update(cx, |v, cx| {
                if !v.services.defer_language_discovery || v.files.quitting {
                    return;
                }
                v.services.defer_language_discovery = false;

                if v.services.root == directory
                    && v.model.find(&path) == Some(v.model.id())
                    && let Some(root) = root
                {
                    v.services.root = root.clone();
                    if v.explorer.visible && v.explorer.root != root {
                        v.explorer
                            .open(root.clone(), v.model.editor.config.navigation.clone());
                    } else {
                        v.explorer.root = root.clone();
                    }
                    v.record_recent(crate::gui::project_state::RecentKind::Project, root, cx);
                }
                v.reconcile_editor_state(cx);
            });
        })
        .detach();
    }

    pub(super) fn poll_recovery(&mut self, cx: &mut Context<Self>) {
        if self.confirmation.is_some() || self.prompt {
            return;
        }

        let events: Vec<_> = self
            .recovery
            .as_ref()
            .map(|r| r.events.try_iter().collect())
            .unwrap_or_default();

        for event in events {
            match event {
                crate::recovery::Event::Available(entries) => {
                    self.confirmation = Some(Confirmation {
                        decision: Decision::Recovery(entries),
                        document: self.model.id(),
                        revision: self.model.editor.buffer.revision,
                        selected: 0,
                    });
                    self.dismiss_popup();
                    cx.notify();
                }
                crate::recovery::Event::Error(message) => {
                    self.toast(crate::gui::toast::Category::Error, "Recovery", &message, cx)
                }
            }
        }
    }

    /// Dispatch search independently of the serialized file jobs.
    /// Results return to their owning document; reload/search also validate revision.
    pub(super) fn request(&mut self, mut request: Request, cx: &mut Context<Self>) {
        if matches!(request, Request::Search { .. }) {
            self.start_search(
                request,
                search_refresh::Intent::Command {
                    backwards: false,
                    replacement: None,
                },
                cx,
            );
            return;
        }

        // Reject before changing close/reload intent: a second save must not
        // attach a close request to the operation already in flight.
        if (self.files.has_pending_job() || self.services.workspace_active())
            && !matches!(request, Request::Clipboard(_))
        {
            self.model.editor.notify(
                "A file/search operation is in progress; retry when it completes",
                true,
            );
            cx.notify();
            return;
        }

        match &mut request {
            Request::Open { path, .. } | Request::Save { path, .. } => {
                *path = crate::paths::absolute(&self.services.root, path)
            }
            _ => {}
        }

        if let Request::Open { path, .. } = &request
            && self.files.reload.is_none()
            && let Some(id) = self.model.find(path)
        {
            self.model.switch(id);
            if let Some(path) = self.model.editor.buffer.path.clone() {
                self.record_recent(crate::gui::project_state::RecentKind::File, path, cx);
            }
            self.reconcile_editor_state(cx);
            return;
        }

        if let Request::Save { path, quit, .. } = &request {
            if self
                .model
                .find(path)
                .is_some_and(|id| id != self.model.id())
            {
                self.model.editor.notify(
                    "That path belongs to another open document; close it before Save As",
                    true,
                );
                return;
            }

            if *quit {
                self.files.quit_when_clean = self.model.order.len() == 1;
                self.files.closing = Some(self.model.id());
            }
        }

        match request {
            Request::Clipboard(text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            Request::Quit => {
                if self.model.order.len() == 1 {
                    self.finish_quit(cx);
                    return;
                }

                let id = self.model.id();
                let _ = self.model.close_document(id, false);
                self.reconcile_editor_state(cx);
            }
            r => {
                let Some(job) = io::Job::from_request(r, self.model.editor.document_id) else {
                    return;
                };

                self.run_file_job(job, cx);
            }
        }
    }

    pub(super) fn run_file_job(&mut self, mut job: io::Job, cx: &mut Context<Self>) {
        self.files.begin_job(&mut job, &self.model);
        let task = cx.background_executor().spawn(async move { job.run() });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| view.finish_file_job(result, cx));
        })
        .detach();
    }

    pub(super) fn finish_file_job(
        &mut self,
        result: anyhow::Result<io::Done>,
        cx: &mut Context<Self>,
    ) {
        self.files.job_document = None;

        match result {
            Ok(io::Done::CreateDirectory { path }) => {
                self.model
                    .editor
                    .notify(format!("Created {}", path.display()), false);
                self.refresh_explorer();
                self.explorer.reveal(&path);
            }
            Ok(io::Done::Conflict {
                path,
                actual,
                document,
            }) => {
                self.files.quit_when_clean = false;
                self.files.closing = None;

                if let Some(editor) = self.model.get(document) {
                    let revision = editor.buffer.revision;
                    self.confirmation = Some(Confirmation {
                        document,
                        revision,
                        selected: 1,
                        decision: Decision::Conflict {
                            path,
                            actual,
                            overwrite: false,
                        },
                    });
                    self.dismiss_popup();
                }
            }
            Ok(io::Done::Open {
                path,
                text,
                disk_state,
                indentation,
                ..
            }) => {
                if disk_state == crate::files::DiskState::Missing
                    && self
                        .destination
                        .take_if(|target| {
                            crate::paths::path_key(&target.path) == crate::paths::path_key(&path)
                        })
                        .is_some()
                {
                    self.model.editor.notify(
                        format!("Navigation path is unavailable: {}", path.display()),
                        true,
                    );
                    self.continue_quit(cx);
                    self.reconcile_editor_state(cx);
                    return;
                }

                self.record_recent(
                    crate::gui::project_state::RecentKind::File,
                    path.clone(),
                    cx,
                );
                let mut buffer = crate::buffer::Buffer::new(text, Some(path));
                buffer.disk_state = Some(disk_state);
                buffer.indentation = indentation;

                if let Some(target) = self.files.reload.take() {
                    if let Err(error) =
                        self.model
                            .reload(target.document_id, target.expected_revision, buffer)
                    {
                        self.model.editor.notify(error.to_string(), true);
                    }
                } else if let Err(error) = self.model.add(buffer, true) {
                    self.model.editor.notify(error.to_string(), true);
                }

                self.viewport.cache = None;
            }
            Ok(
                done
                @ (io::Done::Save { document: id, .. } | io::Done::Search { document: id, .. }),
            ) => {
                let saved = matches!(&done, io::Done::Save { .. });
                if matches!(&done, io::Done::Search { .. }) {
                    self.viewport.cache = None;
                }
                if let Some(editor) = self.model.get_mut(id) {
                    io::apply(editor, done);
                }
                if saved {
                    self.services.saved(&self.model, id);
                    if let Some(path) = self.model.get(id).and_then(|e| e.buffer.path.clone()) {
                        self.record_recent(crate::gui::project_state::RecentKind::File, path, cx);
                    }
                }
                self.files.finish_pending_close(id, &mut self.model);
            }
            Err(error) => {
                self.files.quit_when_clean = false;
                self.files.reload = None;
                self.destination = None;
                self.files.closing = None;
                self.toast(
                    crate::gui::toast::Category::Error,
                    "File operation failed",
                    &format!("{error:#}"),
                    cx,
                );
                self.model.editor.notify(format!("{error:#}"), true);
            }
        }

        self.continue_quit(cx);
        self.reconcile_editor_state(cx);
    }

    pub(super) fn save(&mut self, quit: bool, force_path: bool, cx: &mut Context<Self>) {
        if self.model.editor.buffer.path.is_some() && !force_path {
            if let Some(r) = self.model.editor.save(None, quit) {
                self.request(r, cx);
            }
            return;
        }

        if self.prompt || self.files.has_pending_job() {
            return;
        }

        self.prompt = true;
        let directory = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let document = self.model.editor.document_id;
        let receiver = cx.prompt_for_new_path(&directory, Some("untitled.txt"));
        cx.spawn(async move |view, cx| {
            let result = receiver.await;
            let _ = view.update(cx, |view, cx| {
                view.prompt = false;

                match result {
                    Ok(Ok(Some(path))) if view.model.editor.document_id == document => {
                        if let Some(r) = view.model.editor.save(Some(path), quit) {
                            view.request(r, cx);
                        }
                    }
                    Ok(Err(e)) => view.model.editor.notify(format!("{e:#}"), true),
                    _ => {
                        view.files.closing = None;
                        view.files.quit_when_clean = false;
                    }
                }

                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_picker(&mut self, cx: &mut Context<Self>) {
        if self.prompt || self.files.has_pending_job() {
            return;
        }

        self.prompt = true;
        let document = self.model.editor.document_id;
        let revision = self.model.editor.buffer.revision;
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |view, cx| {
            let result = receiver.await;
            let _ = view.update(cx, |view, cx| {
                view.prompt = false;

                match result {
                    Ok(Ok(Some(paths)))
                        if view.model.editor.document_id == document
                            && view.model.editor.buffer.revision == revision =>
                    {
                        if let Some(path) = paths.into_iter().next() {
                            view.request(Request::Open { path, revision }, cx);
                        }
                    }
                    Ok(Err(e)) => view.model.editor.notify(format!("{e:#}"), true),
                    _ => {}
                }

                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn finish_quit(&mut self, cx: &mut Context<Self>) {
        if self.services.workspace_active() {
            self.model
                .editor
                .notify("Finish or cancel the workspace edit before closing", true);
            return;
        }

        if self.files.quitting {
            return;
        }

        if self.terminal_live_count(cx) > 0 {
            if self.confirmation.is_none() {
                self.confirmation = Some(Confirmation {
                    decision: Decision::TerminalQuit,
                    document: self.model.id(),
                    revision: self.model.editor.buffer.revision,
                    selected: 1,
                });
                cx.notify();
            }
            return;
        }
        self.finish_confirmed_quit(cx);
    }

    fn finish_confirmed_quit(&mut self, cx: &mut Context<Self>) {
        let terminals_closed = self.terminal_shutdown(cx);
        self.files.quitting = true;
        self.prepare_session_on_close();
        let state_written = self.persist_project_state();
        let recovery_flush = self.recovery.as_mut().map(|recovery| {
            recovery.sync(&self.model);
            recovery.flush()
        });
        let recovery_task = cx.background_executor().spawn(async move {
            if let Some(flush) = recovery_flush {
                let _ = flush.recv();
            }
        });
        self.services.shutdown();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |view, cx| {
            for _ in 0..100 {
                executor.timer(std::time::Duration::from_millis(50)).await;
                if view.update(cx, |v, _| v.services.stopped()).unwrap_or(true) {
                    break;
                }
            }

            for closed in terminals_closed {
                let _ = closed.recv().await;
            }
            recovery_task.await;
            if let Some(written) = state_written {
                match written.recv().await {
                    Ok(Err(error)) => eprintln!("Cannot persist project session: {error:#}"),
                    Err(error) => eprintln!("Project session persistence ended: {error}"),
                    Ok(Ok(())) => {}
                }
            }
            let _ = view.update(cx, |_, cx| cx.quit());
        })
        .detach();
    }

    pub(super) fn continue_quit(&mut self, cx: &mut Context<Self>) {
        if !self.files.quit_when_clean || self.prompt || self.files.has_pending_job() {
            return;
        }
        if self.model.dirty_ids().is_empty() {
            self.finish_quit(cx);
            return;
        }

        if let Some(window) = self.files.quit_window.take() {
            cx.spawn(async move |_, cx| {
                let _ = window.update(cx, |root, window, cx| {
                    root.with_editor(window, cx, |view, window, cx| view.close(window, cx));
                });
            })
            .detach();
        }
    }

    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.manager_ui.open = false;
        window.focus(&self.focus);
        if !self.files.quit_when_clean {
            self.capture_session_on_close();
        }
        self.files.quit_when_clean = true;
        self.files.quit_window = window.window_handle().downcast();
        let dirty_documents = self.model.dirty_ids();
        if dirty_documents.is_empty() && !self.files.has_pending_job() {
            self.finish_quit(cx);
            return false;
        }

        if let Some(id) = dirty_documents.first().copied() {
            self.model.switch(id);
            self.close_document(id, window, cx);
        }

        false
    }

    pub(super) fn close_document(&mut self, id: u64, _window: &mut Window, cx: &mut Context<Self>) {
        if self.files.has_pending_job()
            || self.services.workspace_active()
            || self.prompt
            || self.confirmation.is_some()
        {
            return;
        }

        let Some(editor) = self.model.get(id) else {
            return;
        };

        if !editor.buffer.dirty() {
            let _ = self.model.close_document(id, false);
            self.reconcile_editor_state(cx);
            return;
        }

        let revision = editor.buffer.revision;
        self.dismiss_popup();
        self.confirmation = Some(Confirmation {
            decision: Decision::Close,
            document: id,
            revision,
            selected: 2,
        });
        cx.notify();
    }

    pub(super) fn workspace_confirmation(&mut self, cx: &mut Context<Self>) {
        if self.confirmation.is_none()
            && !self.files.has_pending_job()
            && let Some(approval) = self.services.workspace_approval()
        {
            let token = approval.token;
            self.dismiss_popup();
            self.manager_ui.open = false;
            self.confirmation = Some(Confirmation {
                decision: Decision::Workspace {
                    token,
                    expanded: false,
                    position: 0,
                },
                document: self.model.id(),
                revision: self.model.editor.buffer.revision,
                selected: 1,
            });
            cx.notify();
        }
    }

    fn restore_documents(&mut self, entries: Vec<crate::recovery::Entry>) {
        for entry in entries {
            let path = entry.path.filter(|p| self.model.find(p).is_none());
            let mut buffer = crate::buffer::Buffer::new(ropey::Rope::new(), path);
            buffer.disk_state = entry.baseline;
            buffer.insert(&entry.text);
            buffer.mark_recovered();
            buffer.cursor = entry.cursor.min(buffer.text.len_chars());
            buffer.snap_cursor();

            match self.model.add(buffer, true) {
                Ok(id) => {
                    if let Some(recovery) = &mut self.recovery {
                        recovery.adopt(id, entry.source.clone());
                    }
                    self.recovered_sources.insert(id, entry.source);
                }
                Err(error) => self
                    .model
                    .editor
                    .notify(format!("Recovery failed: {error:#}"), true),
            }
        }
    }

    pub(super) fn answer_confirmation(&mut self, answer: usize, cx: &mut Context<Self>) {
        let Some(confirm) = self.confirmation.take() else {
            return;
        };

        if matches!(confirm.decision, Decision::TerminalQuit) {
            if answer == 0 {
                self.finish_confirmed_quit(cx);
            } else {
                self.files.quit_when_clean = false;
                self.files.quit_window = None;
                cx.notify();
            }
            return;
        }

        if let Decision::Workspace { token, .. } = confirm.decision {
            self.services.file_busy = self.workspace_file_busy();
            self.services
                .workspace_answer(&self.model, token, answer == 0);
            self.reconcile_editor_state(cx);
            return;
        }

        if let Decision::Recovery(entries) = confirm.decision {
            if answer == 0 {
                self.restore_documents(entries);
                self.reconcile_editor_state(cx);
            } else {
                if answer == 1
                    && let Some(recovery) = &self.recovery
                {
                    recovery.discard(&entries);
                }

                cx.notify();
            }

            return;
        }

        if self
            .model
            .get(confirm.document)
            .is_none_or(|e| e.buffer.revision != confirm.revision)
        {
            self.files.quit_when_clean = false;
            self.model
                .editor
                .notify("Document changed; close it again to confirm", true);
            cx.notify();
            return;
        }

        if let Decision::Conflict {
            path,
            actual,
            overwrite,
        } = confirm.decision
        {
            self.model.switch(confirm.document);

            if overwrite {
                if answer == 0 {
                    self.files.overwrite = Some(actual);
                    if let Some(request) = self.model.editor.save(Some(path), false) {
                        self.request(request, cx);
                    }
                }
            } else {
                match answer {
                    0 => {
                        self.files.reload = Some(ReloadTarget {
                            document_id: confirm.document,
                            expected_revision: confirm.revision,
                        });
                        self.request(
                            Request::Open {
                                path,
                                revision: confirm.revision,
                            },
                            cx,
                        );
                    }
                    2 => self.save(false, true, cx),
                    3 => {
                        self.confirmation = Some(Confirmation {
                            document: confirm.document,
                            revision: confirm.revision,
                            selected: 1,
                            decision: Decision::Conflict {
                                path,
                                actual,
                                overwrite: true,
                            },
                        })
                    }
                    _ => {}
                }
            }

            cx.notify();
            return;
        }

        match answer {
            0 => {
                self.model.switch(confirm.document);
                self.files.closing = Some(confirm.document);
                self.save(false, false, cx);
            }
            1 => {
                let _ = self.model.close_document(confirm.document, true);
                self.continue_quit(cx);
                self.reconcile_editor_state(cx);
            }
            _ => {
                self.files.quit_when_clean = false;
                cx.notify();
            }
        }
    }

    pub(super) fn project_picker(&mut self, cx: &mut Context<Self>) {
        if self.prompt {
            return;
        }

        self.prompt = true;
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open project".into()),
        });
        cx.spawn(async move |view, cx| {
            let result = receiver.await;
            let _ = view.update(cx, |v, cx| {
                v.prompt = false;

                if let Ok(Ok(Some(paths))) = result
                    && let Some(root) = paths.into_iter().next()
                {
                    v.open_recent(crate::gui::project_state::RecentKind::Project, root, cx);
                }
            });
        })
        .detach();
    }
}

impl EditorView {
    pub(super) fn synchronize_recovery(&mut self) {
        if let Some(recovery) = &mut self.recovery {
            recovery.sync(&self.model);
            let mut obsolete = Vec::new();
            self.recovered_sources.retain(|id, path| {
                if self.model.get(*id).is_none_or(|e| !e.buffer.dirty()) {
                    obsolete.push(path.clone());
                    false
                } else {
                    true
                }
            });
            if !obsolete.is_empty() {
                recovery.discard_paths(obsolete);
            }
        }
    }
    pub(super) fn apply_pending_navigation(&mut self) {
        if let Some(NavigationTarget {
            path,
            position,
            encoding,
        }) = &self.destination
            && self
                .model
                .editor
                .buffer
                .path
                .as_ref()
                .is_some_and(|p| crate::paths::path_key(p) == crate::paths::path_key(path))
        {
            if let Ok(at) = crate::lsp::offset(&self.model.editor.buffer.text, *position, *encoding)
            {
                self.model.editor.buffer.cursor = at;
                self.model.editor.buffer.snap_cursor();
            } else {
                self.model
                    .editor
                    .notify("The original result position is no longer available", true);
            }

            self.destination = None;
        }
    }
}

#[cfg(feature = "perf")]
pub(super) struct StartupPaint {
    pub(super) document: u64,
    pub(super) painted: bool,
}

#[derive(Default)]
pub(super) struct FileLifecycle {
    #[cfg(feature = "perf")]
    pub(super) startup_paint: Option<StartupPaint>,
    pub(super) job_document: Option<u64>,
    closing: Option<u64>,
    pub(super) quit_when_clean: bool,
    quit_window: Option<WindowHandle<crate::gui::application::NativeWindow>>,
    pub(super) quitting: bool,
    pub(super) reload: Option<ReloadTarget>,
    overwrite: Option<crate::files::DiskState>,
}
impl FileLifecycle {
    pub(super) fn has_pending_job(&self) -> bool {
        self.job_document.is_some()
    }

    fn finish_pending_close(&mut self, id: u64, documents: &mut crate::gui::documents::Documents) {
        if self.closing == Some(id) {
            self.closing = None;
            if documents.get(id).is_some_and(|e| !e.buffer.dirty()) {
                let _ = documents.close_document(id, false);
            }
        }
    }

    fn begin_job(&mut self, job: &mut io::Job, documents: &crate::gui::documents::Documents) {
        if let io::Job::Save {
            path,
            expected,
            protected,
            ..
        } = job
        {
            let buffer = &documents.editor.buffer;

            if buffer
                .path
                .as_ref()
                .is_some_and(|p| crate::paths::path_key(p) == crate::paths::path_key(path))
            {
                *expected = buffer
                    .disk_state
                    .clone()
                    .unwrap_or(crate::files::DiskState::Missing);
            }

            *protected = documents
                .order
                .iter()
                .filter(|id| **id != documents.id())
                .filter_map(|id| documents.get(*id).and_then(|e| e.buffer.path.clone()))
                .collect();

            // Confirmed overwrite uses the disk state seen in the conflict dialog.
            if let Some(approved) = self.overwrite.take() {
                *expected = approved;
            }
        }

        self.job_document = Some(match job {
            io::Job::Open { document, .. }
            | io::Job::CreateDirectory { document, .. }
            | io::Job::Save { document, .. }
            | io::Job::Search { document, .. } => *document,
        });
    }
}
