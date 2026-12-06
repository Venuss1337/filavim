//! GPUI integration point for input, documents, asynchronous services and presentation.
//!
//! `reconcile_editor_state` reconciles logical state with services; `request` dispatches effects;
//! `prepare` caches visible shaped rows and `paint` draws the editor. Worker wakes
//! are coalesced through a bounded async channel. Cursor animation is a sibling
//! entity, not another editing authority or a reason to reshape document text.
#[cfg(all(test, feature = "gpui-tests"))]
#[path = "integration_tests.rs"]
mod integration_tests;
#[path = "manager_view.rs"]
mod manager_ui;
#[path = "search_refresh.rs"]
mod search_refresh;
mod smoke;

use super::{FONT_FAMILY, input, io, model::Model, theme::Theme, viewport::VisibleLine};
use crate::{
    editor::{Mode, Request},
    input::Action,
};
use gpui::{prelude::*, *};
use manager_ui::ManagerUi;
use std::{ops::Range, path::PathBuf};

#[derive(Clone, Copy, PartialEq, Eq)]
struct CompletionPosition {
    document_id: u64,
    revision: u64,
    cursor_char: usize,
}

struct ReloadTarget {
    document_id: u64,
    expected_revision: u64,
}

struct NavigationTarget {
    path: PathBuf,
    position: lsp_types::Position,
    encoding: crate::lsp::Encoding,
}

enum Decision {
    Workspace {
        token: u64,
        expanded: bool,
        position: usize,
    },
    Recovery(Vec<crate::recovery::Entry>),
    Close,
    Conflict {
        path: PathBuf,
        actual: crate::files::DiskState,
        overwrite: bool,
    },
}

struct Confirmation {
    decision: Decision,
    document: u64,
    revision: u64,
    selected: usize,
}

const GUTTER: f32 = 68.0;
const PADDING: f32 = 12.0;

#[derive(Clone)]
struct Row {
    source: VisibleLine,
    shape: ShapedLine,
    number: ShapedLine,
    active_number: ShapedLine,
    origin: Point<Pixels>,
    search_bytes: Vec<Range<usize>>,
}

struct Cache {
    document: u64,
    revision: u64,
    epoch: u64,
    top: usize,
    left: usize,
    columns: usize,
    rows: usize,
    lines: Vec<Row>,
    end_marker: ShapedLine,
    search: String,
}

struct CommandLine {
    line: ShapedLine,
    font_size: f32,
    color: Hsla,
    origin: Point<Pixels>,
    bounds: Bounds<Pixels>,
}

/// UI-thread owner of documents, focus, popups, viewport cache and service adapters.
/// Keep blocking work behind executor jobs or the existing service workers.
pub struct EditorView {
    pub model: super::documents::Documents,
    manager_ui: ManagerUi,
    pub(super) cursor: Entity<super::cursor_view::CursorView>,
    pub(super) toasts: Entity<super::toast_view::ToastView>,
    focus: FocusHandle,
    theme: Theme,
    wallpaper: Entity<super::wallpaper::Wallpaper>,

    bounds: Option<Bounds<Pixels>>,
    cell: Pixels,
    gutter: f32,
    cache: Option<Cache>,
    command_line: Option<CommandLine>,
    follow_cursor: bool,

    busy: bool,
    prompt: bool,
    dragging: bool,
    // Wheel events can move less than one row or column. Carry the remainder to the next event.
    scroll_y: f32,
    scroll_x: f32,

    pub painted_frames: u64,
    shaped_rows: u64,
    reused_rows: u64,

    confirmation: Option<Confirmation>,
    overwrite: Option<crate::files::DiskState>,

    recovery: Option<crate::recovery::Recovery>,
    recovered_sources: std::collections::BTreeMap<u64, PathBuf>,

    search_key: Option<search_refresh::Key>,
    search_generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    search_task: Option<Task<()>>,

    popup_scroll: ScrollHandle,
    documentation_scroll: ScrollHandle,
    documentation_only: bool,
    popup_bounds: Vec<Bounds<Pixels>>,
    pub popup_frames: u64,
    popup_request: Option<u64>,
    #[cfg(feature = "perf")]
    popup_is_completion: bool,
    workspace_scroll: UniformListScrollHandle,
    popup_list_scroll: UniformListScrollHandle,

    services: super::services::Services,
    explorer: super::explorer::Explorer,
    _wake: crate::background::WakeGuard,

    closing: Option<u64>,
    quitting: bool,
    quit_when_clean: bool,
    quit_window: Option<WindowHandle<super::application::NativeWindow>>,

    destination: Option<NavigationTarget>,
    reload: Option<ReloadTarget>,

    tool_busy: bool,
    typed_character: Option<char>,
    #[cfg(feature = "perf")]
    input_started: Option<std::time::Instant>,
    completion_identity: Option<CompletionPosition>,

    resizing: bool,
    title_drag: Option<Point<Pixels>>,
    explorer_scroll: UniformListScrollHandle,
}

impl EditorView {
    pub fn new(model: Model, cx: &mut Context<Self>) -> Self {
        let theme = Theme::new(&model.editor.config);
        let toasts = cx.new(|_| super::toast_view::ToastView::new(&model.editor.config));
        let wallpaper =
            cx.new(|cx| super::wallpaper::Wallpaper::new(&model.editor.config, theme, cx));
        cx.subscribe(
            &wallpaper,
            |view, _, error: &super::wallpaper::WallpaperError, cx| {
                view.toast(super::toast::Category::Error, "Wallpaper", &error.0, cx);
            },
        )
        .detach();
        let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let (tx, rx) = async_channel::bounded(1);
        let wake = crate::background::WakeGuard::install(std::sync::Arc::new(move || {
            let _ = tx.try_send(());
        }));
        cx.spawn(async move |view, cx| {
            while rx.recv().await.is_ok() {
                if view.update(cx, Self::poll_workers).is_err() {
                    break;
                }
            }
        })
        .detach();
        let focus = cx.focus_handle();
        let cursor = cx.new(|_| super::cursor_view::CursorView::new(focus.clone()));
        Self {
            manager_ui: ManagerUi::default(),
            toasts,
            cursor,
            services: super::services::Services::new(root.clone()),
            explorer: super::explorer::Explorer::new(root),
            _wake: wake,
            closing: None,
            quitting: false,
            quit_when_clean: false,
            quit_window: None,
            destination: None,
            reload: None,
            tool_busy: false,
            typed_character: None,
            #[cfg(feature = "perf")]
            input_started: None,
            completion_identity: None,
            resizing: false,
            title_drag: None,
            explorer_scroll: UniformListScrollHandle::new(),
            model: super::documents::Documents::new(model),
            theme,
            wallpaper,
            focus,
            bounds: None,
            cell: px(10.),
            gutter: GUTTER,
            cache: None,
            command_line: None,
            follow_cursor: true,
            busy: false,
            prompt: false,
            dragging: false,
            scroll_y: 0.,
            scroll_x: 0.,
            painted_frames: 0,
            shaped_rows: 0,
            reused_rows: 0,
            confirmation: None,
            overwrite: None,
            recovery: if cfg!(test) {
                None
            } else {
                Some(crate::recovery::Recovery::new(
                    crate::config::Config::path().with_file_name("recovery"),
                ))
            },
            recovered_sources: Default::default(),
            search_key: None,
            search_generation: Default::default(),
            search_task: None,
            popup_scroll: ScrollHandle::new(),
            documentation_scroll: ScrollHandle::new(),
            documentation_only: false,
            popup_bounds: Vec::new(),
            popup_frames: 0,
            popup_request: None,
            #[cfg(feature = "perf")]
            popup_is_completion: false,
            workspace_scroll: UniformListScrollHandle::new(),
            popup_list_scroll: UniformListScrollHandle::new(),
        }
    }

    fn poll_workers(&mut self, cx: &mut Context<Self>) {
        self.services.file_busy = self.workspace_file_busy();
        let services_changed = self.services.poll(&mut self.model);
        let explorer_changed = self.explorer.poll();

        if self.services.workspace_changed {
            self.services.workspace_changed = false;
            self.explorer
                .refresh(self.model.editor.config.navigation.clone());
        }

        self.workspace_confirmation(cx);
        self.service_notifications(cx);
        self.poll_recovery(cx);
        if services_changed || explorer_changed {
            self.reconcile_editor_state(cx);
        }
    }

    fn workspace_file_busy(&self) -> bool {
        self.busy
            || self.prompt
            || self.quitting
            || self
                .confirmation
                .as_ref()
                .is_some_and(|c| !matches!(c.decision, Decision::Workspace { .. }))
    }

    fn input_enabled(&self) -> bool {
        !self.services.workspace_executing
            && !self.explorer.focused
            && !self.manager_ui.open
            && !self.prompt
            && !self.quitting
            && self.confirmation.is_none()
            && self.services.panel.as_ref().is_none_or(|p| {
                !matches!(
                    p.presentation,
                    super::popup::Presentation::Picker | super::popup::Presentation::ContextMenu
                )
            })
            && self.model.input_enabled()
    }

    fn toast(
        &mut self,
        category: super::toast::Category,
        title: &str,
        message: &str,
        cx: &mut Context<Self>,
    ) {
        self.toasts.update(cx, |toasts, cx| {
            toasts.show(
                super::toast::Notification::new(category, title, message),
                cx,
            );
        });
    }

    fn service_notifications(&mut self, cx: &mut Context<Self>) {
        while let Some(notification) = self.services.notifications.pop_front() {
            self.toasts.update(cx, |toasts, cx| {
                toasts.show(notification, cx);
            });
        }
    }

    fn dismiss_popup(&mut self) {
        self.documentation_only = false;
        self.services.dismiss();
        self.popup_bounds.clear();
    }

    fn accept_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .services
            .panel
            .as_ref()
            .is_some_and(|p| self.popup_request != Some(p.request))
        {
            return;
        }

        self.documentation_only = false;
        let accepting_completion = self
            .services
            .panel
            .as_ref()
            .is_some_and(|p| p.kind == super::services::Kind::Completion);
        let revision = self.model.editor.buffer.revision;

        if let Some(choice) = self.services.accept(&mut self.model) {
            match choice {
                super::services::Choice::Location {
                    path,
                    position,
                    encoding,
                } => {
                    self.destination = Some(NavigationTarget {
                        path: path.clone(),
                        position,
                        encoding,
                    });
                    self.request(
                        Request::Open {
                            path,
                            revision: self.model.editor.buffer.revision,
                        },
                        cx,
                    );
                }
                super::services::Choice::Buffer(id) => {
                    self.model.switch(id);
                }
                super::services::Choice::Command(command) => self.command(command, window, cx),
                _ => {}
            }
        }

        if accepting_completion && revision != self.model.editor.buffer.revision {
            // Acceptance is a programmatic edit, not another typed prefix.
            self.completion_identity = Some(self.completion_position());
        }

        self.reconcile_editor_state(cx);
    }

    fn completion_position(&self) -> CompletionPosition {
        CompletionPosition {
            document_id: self.model.id(),
            revision: self.model.editor.buffer.revision,
            cursor_char: self.model.editor.buffer.cursor,
        }
    }

    fn line_height(&self) -> f32 {
        (self.model.editor.config.font_size * 1.45).ceil()
    }

    pub fn focus(&self, window: &mut Window, _cx: &mut App) {
        window.focus(&self.focus);
    }

    pub fn open_initial(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let task = cx.background_executor().spawn(async move {
            let path = std::fs::canonicalize(&path).unwrap_or(path);
            (path.is_dir(), crate::paths::project_root(&path), path)
        });
        cx.spawn(async move |view, cx| {
            let (directory, root, path) = task.await;
            let _ = view.update(cx, |v, cx| {
                v.services.root = root.clone();
                v.explorer.root = root;

                if directory {
                    v.services.restart();
                    v.services.root = path.clone();
                    v.explorer
                        .open(path, v.model.editor.config.navigation.clone());
                    v.reconcile_editor_state(cx);
                } else {
                    v.request(
                        Request::Open {
                            path,
                            revision: v.model.editor.buffer.revision,
                        },
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    fn poll_recovery(&mut self, cx: &mut Context<Self>) {
        if self.confirmation.is_some() {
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
                    self.toast(super::toast::Category::Error, "Recovery", &message, cx)
                }
            }
        }
    }

    /// Reconcile after input or an applied result; completion follows logical identity.
    fn reconcile_editor_state(&mut self, cx: &mut Context<Self>) {
        self.services.file_busy = self.workspace_file_busy();
        self.workspace_confirmation(cx);
        self.refresh_search(cx);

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

        self.poll_recovery(cx);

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
            }

            self.destination = None;
        }

        self.follow_cursor = true;
        self.services.update(&self.model);
        self.service_notifications(cx);
        if let Some(message) = self.services.message.take() {
            self.model.editor.notify(message, false);
        }
        let identity = self.completion_position();

        if self.completion_identity != Some(identity) {
            self.completion_identity = Some(identity);
            if self.model.marked.is_none() {
                self.services.automatic_completion(&self.model);
            }
        }

        cx.notify();
    }

    /// Dispatch search independently of the serialized file jobs.
    /// Results return to their owning document; reload/search also validate revision.
    fn request(&mut self, mut request: Request, cx: &mut Context<Self>) {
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
        if (self.busy || self.services.workspace_active())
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
            && self.reload.is_none()
            && let Some(id) = self.model.find(path)
        {
            self.model.switch(id);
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
                self.quit_when_clean = self.model.order.len() == 1;
                self.closing = Some(self.model.id());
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
                let Some(mut job) = io::Job::from_request(r, self.model.editor.document_id) else {
                    return;
                };

                if let io::Job::Save {
                    path,
                    expected,
                    protected,
                    ..
                } = &mut job
                {
                    let buffer = &self.model.editor.buffer;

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

                    *protected = self
                        .model
                        .order
                        .iter()
                        .filter(|id| **id != self.model.id())
                        .filter_map(|id| self.model.get(*id).and_then(|e| e.buffer.path.clone()))
                        .collect();

                    // Confirmed overwrite uses the disk state seen in the conflict dialog.
                    if let Some(approved) = self.overwrite.take() {
                        *expected = approved;
                    }
                }

                self.busy = true;
                let task = cx.background_executor().spawn(async move { job.run() });
                cx.spawn(async move |view, cx| {
                    let result = task.await;
                    let _ = view.update(cx, |view, cx| view.finish_file_job(result, cx));
                })
                .detach();
            }
        }
    }

    fn finish_file_job(&mut self, result: anyhow::Result<io::Done>, cx: &mut Context<Self>) {
        self.busy = false;

        match result {
            Ok(io::Done::Conflict {
                path,
                actual,
                document,
            }) => {
                self.quit_when_clean = false;
                self.closing = None;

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
                let mut buffer = crate::buffer::Buffer::new(text, Some(path));
                buffer.disk_state = Some(disk_state);
                buffer.indentation = indentation;

                if let Some(target) = self.reload.take() {
                    if let Err(error) =
                        self.model
                            .reload(target.document_id, target.expected_revision, buffer)
                    {
                        self.model.editor.notify(error.to_string(), true);
                    }
                } else if let Err(error) = self.model.add(buffer, true) {
                    self.model.editor.notify(error.to_string(), true);
                }

                self.cache = None;
            }
            Ok(
                done
                @ (io::Done::Save { document: id, .. } | io::Done::Search { document: id, .. }),
            ) => {
                let saved = matches!(&done, io::Done::Save { .. });
                if matches!(&done, io::Done::Search { .. }) {
                    self.cache = None;
                }
                if let Some(editor) = self.model.get_mut(id) {
                    io::apply(editor, done);
                }
                if saved {
                    self.services.saved(&self.model, id);
                }
                if self.closing == Some(id) {
                    self.closing = None;
                    if self.model.get(id).is_some_and(|e| !e.buffer.dirty()) {
                        let _ = self.model.close_document(id, false);
                    }
                }
            }
            Err(error) => {
                self.quit_when_clean = false;
                self.reload = None;
                self.destination = None;
                self.closing = None;
                self.toast(
                    super::toast::Category::Error,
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

    fn save(&mut self, quit: bool, force_path: bool, cx: &mut Context<Self>) {
        if self.model.editor.buffer.path.is_some() && !force_path {
            if let Some(r) = self.model.editor.save(None, quit) {
                self.request(r, cx);
            }
            return;
        }

        if self.prompt || self.busy {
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
                        view.closing = None;
                        view.quit_when_clean = false;
                    }
                }

                cx.notify();
            });
        })
        .detach();
    }

    fn open_picker(&mut self, cx: &mut Context<Self>) {
        if self.prompt || self.busy {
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

    fn finish_quit(&mut self, cx: &mut Context<Self>) {
        if self.services.workspace_active() {
            self.model
                .editor
                .notify("Finish or cancel the workspace edit before closing", true);
            return;
        }

        if self.quitting {
            return;
        }

        self.quitting = true;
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
            for tick in 0..100 {
                executor.timer(std::time::Duration::from_millis(50)).await;
                let (stopped, installing) = view
                    .update(cx, |v, _| (v.services.stopped(), v.services.manager.busy))
                    .unwrap_or((true, false));
                if stopped || tick >= 29 && !installing {
                    break;
                }
            }

            recovery_task.await;
            let _ = view.update(cx, |_, cx| cx.quit());
        })
        .detach();
    }

    fn continue_quit(&mut self, cx: &mut Context<Self>) {
        if !self.quit_when_clean || self.prompt || self.busy {
            return;
        }
        if self.model.dirty_ids().is_empty() {
            self.finish_quit(cx);
            return;
        }

        if let Some(window) = self.quit_window.take() {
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
        self.quit_when_clean = true;
        self.quit_window = window.window_handle().downcast();
        let dirty_documents = self.model.dirty_ids();
        if dirty_documents.is_empty() && !self.busy {
            self.finish_quit(cx);
            return false;
        }

        if let Some(id) = dirty_documents.first().copied() {
            self.model.switch(id);
            self.close_document(id, window, cx);
        }

        false
    }

    fn close_document(&mut self, id: u64, _window: &mut Window, cx: &mut Context<Self>) {
        if self.busy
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

    fn workspace_confirmation(&mut self, cx: &mut Context<Self>) {
        if self.confirmation.is_none()
            && !self.busy
            && let Some(approval) = &self.services.workspace_approval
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

    fn answer_confirmation(&mut self, answer: usize, cx: &mut Context<Self>) {
        let Some(confirm) = self.confirmation.take() else {
            return;
        };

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
            self.quit_when_clean = false;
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
                    self.overwrite = Some(actual);
                    if let Some(request) = self.model.editor.save(Some(path), false) {
                        self.request(request, cx);
                    }
                }
            } else {
                match answer {
                    0 => {
                        self.reload = Some(ReloadTarget {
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
                self.closing = Some(confirm.document);
                self.save(false, false, cx);
            }
            1 => {
                let _ = self.model.close_document(confirm.document, true);
                self.continue_quit(cx);
                self.reconcile_editor_state(cx);
            }
            _ => {
                self.quit_when_clean = false;
                cx.notify();
            }
        }
    }

    fn project_picker(&mut self, cx: &mut Context<Self>) {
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
                    v.services.restart();
                    v.services.root = root.clone();
                    v.explorer
                        .open(root, v.model.editor.config.navigation.clone());
                    v.reconcile_editor_state(cx);
                }
            });
        })
        .detach();
    }

    fn setting(&mut self, key: String, value: String, cx: &mut Context<Self>) {
        if self.tool_busy {
            return;
        }

        self.tool_busy = true;
        let appearance =
            key.starts_with("theme.") || key == "theme_name" || key.starts_with("background.");
        let keeps_language_services =
            appearance || key.starts_with("cursor.") || key.starts_with("completion.");
        let task = cx.background_executor().spawn(async move {
            crate::setup::save_setting(&crate::config::Config::path(), &key, &value)
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |v, cx| {
                v.tool_busy = false;

                match result.and_then(|config| {
                    v.model.configure(config.clone())?;
                    Ok(config)
                }) {
                    Ok(config) => {
                        v.theme = Theme::new(&config);
                        v.toasts
                            .update(cx, |toasts, cx| toasts.configure(&config, cx));

                        if appearance {
                            v.cache = None;
                            v.command_line = None;
                            v.wallpaper.update(cx, |wallpaper, cx| {
                                wallpaper.configure(&config, v.theme, false, cx)
                            });
                        }

                        if !keeps_language_services {
                            v.cache = None;
                            v.services.restart();
                        }

                        if appearance {
                            v.toast(
                                super::toast::Category::Success,
                                "Appearance",
                                "Appearance settings saved",
                                cx,
                            );
                        } else {
                            v.model.editor.notify("Setting saved", false);
                        }
                    }
                    Err(e) if appearance => v.toast(
                        super::toast::Category::Error,
                        "Appearance",
                        &format!("{e:#}"),
                        cx,
                    ),
                    Err(e) => v.model.editor.notify(format!("{e:#}"), true),
                }

                v.reconcile_editor_state(cx);
            });
        })
        .detach();
    }

    fn project_search(&mut self, query: String, grep: bool, cx: &mut Context<Self>) {
        if self.tool_busy {
            return;
        }

        let Some(index) = self.explorer.index.clone() else {
            self.model.editor.notify(
                "Open a project and wait for its index before :Files or :Grep",
                true,
            );
            return;
        };

        let config = self.model.editor.config.navigation.clone();
        let document = self.model.id();
        let revision = self.model.editor.buffer.revision;
        self.tool_busy = true;
        let task = cx.background_executor().spawn(async move {
            if grep {
                crate::navigation::grep(&index, &query, &config, || false)
            } else {
                crate::navigation::SearchResults {
                    matches: crate::navigation::rank(
                        &index.files,
                        &query,
                        config.max_results,
                        || false,
                    ),
                    message: String::new(),
                }
            }
        });

        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |v, cx| {
                v.tool_busy = false;
                if v.model.id() != document || v.model.editor.buffer.revision != revision {
                    return;
                }

                let rows = result
                    .matches
                    .into_iter()
                    .filter_map(|m| {
                        m.item.path().map(|path| super::services::Row {
                            label: format!("{} {}", m.item.label, m.item.detail),
                            detail: String::new(),
                            choice: super::services::Choice::Location {
                                path: path.to_path_buf(),
                                position: lsp_types::Position::new(
                                    m.item.line as u32,
                                    m.item.column as u32,
                                ),
                                encoding: crate::lsp::Encoding::Utf32,
                            },
                        })
                    })
                    .collect();
                v.services
                    .show(&v.model, if grep { "Project grep" } else { "Files" }, rows);
                v.model.editor.notify(result.message, false);
                cx.notify();
            });
        })
        .detach();
    }

    fn git(&mut self, name: &str, arg: &str, cx: &mut Context<Self>) {
        if self.tool_busy {
            return;
        }
        if !self.model.editor.config.git.enabled {
            self.model
                .editor
                .notify("Git is disabled in configuration", true);
            return;
        }

        if name == "GitStage" && self.model.editor.buffer.dirty() {
            self.model.editor.notify(
                "Save this document before staging its on-disk contents",
                true,
            );
            return;
        }

        let root = self.services.root.clone();
        let e = &self.model.editor;
        let path = e.buffer.path.clone();
        let document = self.model.id();
        let revision = e.buffer.revision;
        let job = match name {
            "GitStatus" => crate::git::Job::Refresh {
                root,
                path,
                text: Some(e.buffer.text.clone()),
                revision,
            },
            "GitCommit" => crate::git::Job::Commit {
                root,
                message: arg.into(),
            },
            _ => {
                let Some(path) = path else {
                    self.model.editor.notify("Save this document first", true);
                    return;
                };

                if name == "GitDiff" {
                    crate::git::Job::Diff {
                        root,
                        path,
                        staged: arg == "staged",
                    }
                } else {
                    crate::git::Job::Stage {
                        root,
                        path,
                        undo: name == "GitUnstage",
                    }
                }
            }
        };

        self.tool_busy = true;
        let task = cx
            .background_executor()
            .spawn(async move { crate::git::execute(job).map(super::services::git_rows) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |v, cx| {
                v.tool_busy = false;

                match result {
                    Ok((title, rows))
                        if v.model.id() == document
                            && v.model.editor.buffer.revision == revision =>
                    {
                        if rows.is_empty() {
                            v.model.editor.notify(title, false);
                        } else {
                            v.services.show(&v.model, &title, rows);
                        }
                    }
                    Ok(_) => v.model.editor.notify(
                        "Git job completed; document changed, reopen Git results to refresh",
                        false,
                    ),
                    Err(e) => v.model.editor.notify(format!("{e:#}"), true),
                }

                cx.notify();
            });
        })
        .detach();
    }

    fn document_search(
        &mut self,
        backwards: bool,
        replacement: Option<(String, bool)>,
        cx: &mut Context<Self>,
    ) {
        let editor = &self.model.editor;
        let start = if backwards || replacement.is_some() || editor.search_ranges.is_empty() {
            editor.buffer.cursor
        } else {
            editor.buffer.next(editor.buffer.cursor)
        };

        self.start_search(
            Request::Search {
                text: editor.buffer.text.clone(),
                query: editor.last_search.clone(),
                start,
                revision: editor.buffer.revision,
            },
            search_refresh::Intent::Command {
                backwards,
                replacement,
            },
            cx,
        );
    }

    fn command(&mut self, command: String, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        let (name, arg) = crate::editor::command_parts(command.trim());

        if self.busy && matches!(name, "q!" | "bd!") {
            self.model.editor.notify(
                "Wait for the pending file operation before discarding this document",
                true,
            );
            return;
        }

        let mut action_name = String::new();

        for (index, ch) in name.chars().enumerate() {
            if ch.is_uppercase() && index > 0 {
                action_name.push('_');
            }
            action_name.extend(ch.to_lowercase());
        }

        if let Ok(action) = Action::parse(&action_name)
            && let Some(reason) = action.unavailable_reason()
        {
            self.model.editor.notify(reason, true);
            return;
        }

        use super::services::Kind;

        match name {
            "Comment" | "comment" => {
                self.model.editor.toggle_comment();
                self.reconcile_editor_state(cx);
                return;
            }
            "Indent" | "indent" => {
                self.model.editor.indent_lines(false);
                self.reconcile_editor_state(cx);
                return;
            }
            "Unindent" | "unindent" => {
                self.model.editor.indent_lines(true);
                self.reconcile_editor_state(cx);
                return;
            }
            "find" | "find-regex" => {
                self.model.editor.last_search = arg.into();
                self.model.editor.search_ranges.clear();
                self.model.editor.search_options.regex = name == "find-regex";
                self.document_search(false, None, cx);
                return;
            }
            "find-next" | "find-prev" => {
                self.document_search(name == "find-prev", None, cx);
                return;
            }
            "replace" | "replace-all" => {
                self.document_search(false, Some((arg.into(), name == "replace-all")), cx);
                return;
            }
            "search-case" | "search-word" | "search-regex" => {
                if !matches!(arg, "on" | "off") {
                    self.model.editor.notify("Use on or off", true);
                    return;
                }

                let value = arg == "on";

                match name {
                    "search-case" => self.model.editor.search_options.ignore_case = !value,
                    "search-word" => self.model.editor.search_options.whole_word = value,
                    _ => self.model.editor.search_options.regex = value,
                }

                self.document_search(false, None, cx);
                return;
            }
            "search-clear" => {
                self.model.editor.last_search.clear();
                self.model.editor.search_ranges.clear();
                self.model.editor.notify("Search cleared", false);
                self.cache = None;
                self.reconcile_editor_state(cx);
                return;
            }

            #[cfg(feature = "perf")]
            "CompletionPerf" => {
                let rows = crate::perf::report()
                    .lines()
                    .map(|line| super::services::Row {
                        label: line.into(),
                        detail: String::new(),
                        choice: super::services::Choice::Text,
                    })
                    .collect();
                self.services
                    .show(&self.model, "Completion performance (microseconds)", rows);
            }
            #[cfg(feature = "perf")]
            "CompletionPerfReset" => {
                crate::perf::reset();
                self.model.editor.notify("Performance samples reset", false);
            }
            "BackgroundReload" => {
                let config = self.model.editor.config.clone();
                self.wallpaper.update(cx, |wallpaper, cx| {
                    wallpaper.configure(&config, self.theme, true, cx)
                });
            }
            "LspManager" | "LspInstall" => {
                self.open_manager(cx);
                return;
            }
            "LspSettings" => {
                match arg.split_once(char::is_whitespace).and_then(|(id, value)| {
                    serde_json::from_str(value)
                        .ok()
                        .map(|settings| (id, settings))
                }) {
                    Some((id, settings)) => {
                        self.services
                            .manager
                            .submit(crate::lsp_manager::Operation::Configure {
                                workspace: true,
                                change: crate::lsp_manager::Change::Settings(id.into(), settings),
                            });
                    }
                    None => self
                        .model
                        .editor
                        .notify("Use :LspSettings server-id {\"section\":{...}}", true),
                }

                return;
            }
            "LspPath" => {
                if let Some((id, path)) = arg.split_once(char::is_whitespace) {
                    if let Some(entry) = crate::lsp_catalog::entry(id) {
                        self.services
                            .manager
                            .submit(crate::lsp_manager::Operation::Configure {
                                workspace: true,
                                change: crate::lsp_manager::Change::Custom(
                                    id.into(),
                                    crate::lsp_manager::Launch {
                                        command: path.trim().trim_matches('"').into(),
                                        args: entry.args.iter().map(|s| s.to_string()).collect(),
                                    },
                                ),
                            });
                    } else {
                        self.model
                            .editor
                            .notify("Unknown catalog server identifier", true);
                    }
                } else {
                    self.model
                        .editor
                        .notify("Use :LspPath server-id absolute-executable-path", true);
                }

                self.open_manager(cx);
                return;
            }
            "set" => {
                if let Some((key, value)) = arg.split_once('=') {
                    self.setting(key.trim().into(), value.trim().into(), cx);
                } else {
                    self.model
                        .editor
                        .notify("Use :set key=value (for example font_size=20)", true);
                }

                return;
            }
            "new" | "enew" | "new!" => {
                let _ = self.model.add(crate::buffer::Buffer::default(), true);
            }
            "Buffers" => {
                let rows = self
                    .model
                    .order
                    .iter()
                    .map(|id| {
                        let e = self.model.get(*id).unwrap();
                        super::services::Row {
                            label: format!(
                                "{}{}",
                                e.buffer
                                    .path
                                    .as_ref()
                                    .map_or_else(|| "Untitled".into(), |p| p.display().to_string()),
                                if e.buffer.dirty() { " [+]" } else { "" }
                            ),
                            detail: String::new(),
                            choice: super::services::Choice::Buffer(*id),
                        }
                    })
                    .collect();

                self.services.show(&self.model, "Buffers", rows);
            }
            "Commands" => {
                let rows = [
                    "OpenProject",
                    "Explorer",
                    "Buffers",
                    "Files",
                    "Diagnostics",
                    "DiagnosticNext",
                    "DiagnosticPrevious",
                    "Hover",
                    "Definition",
                    "Declaration",
                    "TypeDefinition",
                    "Implementation",
                    "DocumentSymbols",
                    "WorkspaceSymbols",
                    "FormatRange",
                    "References",
                    "Format",
                    "CodeActions",
                    "LspManager",
                    "LspInfo",
                    "LspRestart",
                    "GitStatus",
                    "GitDiff",
                    "GitStage",
                    "GitUnstage",
                ]
                .into_iter()
                .map(|command| super::services::Row {
                    label: command.into(),
                    detail: String::new(),
                    choice: super::services::Choice::Command(command.into()),
                })
                .collect();
                self.services.show(&self.model, "Commands", rows);
            }
            "Implementation" => self
                .services
                .request(&self.model, Kind::Implementation, None),
            "Signature" => self.services.request(&self.model, Kind::Signature, None),
            "LspInfo" => self.services.info(&self.model),
            "Diagnostics" => self.services.diagnostics_at(&self.model),
            "DiagnosticsAll" => self.services.show_diagnostics(&self.model),
            "Files" | "Grep" => {
                self.project_search(arg.to_owned(), name == "Grep", cx);
                return;
            }
            "GitStatus" | "GitDiff" | "GitStage" | "GitUnstage" | "GitCommit" => {
                self.git(name, arg, cx);
                return;
            }
            "bn" | "bnext" => self.model.cycle(false),
            "bp" | "bprevious" => self.model.cycle(true),
            "q" | "quit" if self.model.order.len() == 1 => {
                self.close(window, cx);
                return;
            }
            "q!" if self.model.order.len() == 1 => {
                let id = self.model.id();
                let _ = self.model.close_document(id, true);
                self.finish_quit(cx);
                return;
            }
            "bd" | "q" | "quit" => {
                self.close_document(self.model.id(), window, cx);
                return;
            }
            "bd!" | "q!" => {
                let id = self.model.id();
                let _ = self.model.close_document(id, true);
            }
            "qa" => {
                self.close(window, cx);
                return;
            }
            "Explorer" => {
                self.explorer.visible = !self.explorer.visible;

                if self.explorer.visible && self.explorer.index.is_none() {
                    self.explorer.open(
                        self.explorer.root.clone(),
                        self.model.editor.config.navigation.clone(),
                    );
                }
            }
            "ExplorerFocus" => {
                if self.explorer.index.is_none() {
                    self.explorer.open(
                        self.explorer.root.clone(),
                        self.model.editor.config.navigation.clone(),
                    );
                }

                self.explorer.focused = true;
                self.explorer.visible = true;
            }
            "SidebarWidth" => {
                if let Ok(width) = arg.parse::<f32>() {
                    self.explorer.width = width.clamp(140., 600.);
                }
            }
            "OpenProject" => {
                self.project_picker(cx);
                return;
            }
            "Hover" => self.services.request(&self.model, Kind::Hover, None),
            "DiagnosticNext" => self.services.navigate_diagnostic(&mut self.model, false),
            "DiagnosticPrevious" => self.services.navigate_diagnostic(&mut self.model, true),
            "DocumentSymbols" => self
                .services
                .request(&self.model, Kind::DocumentSymbols, None),
            "WorkspaceSymbols" => self.services.request(
                &self.model,
                Kind::WorkspaceSymbols,
                Some(serde_json::json!({"query":arg})),
            ),
            "FormatRange" => self
                .services
                .request(&self.model, Kind::RangeFormatting, None),
            "Definition" => self.services.request(&self.model, Kind::Definition, None),
            "Declaration" => self.services.request(&self.model, Kind::Declaration, None),
            "TypeDefinition" => self
                .services
                .request(&self.model, Kind::TypeDefinition, None),
            "References" => self.services.request(&self.model, Kind::References, None),
            "Complete" => self.services.request(&self.model, Kind::Completion, None),
            "Format" => self.services.request(&self.model, Kind::Formatting, None),
            "CodeActions" => self.services.request(&self.model, Kind::Actions, None),
            "Rename" => self.services.request(
                &self.model,
                Kind::Rename,
                Some(serde_json::json!({"newName":arg})),
            ),
            "LspRestart" => self.services.restart(),
            "e!" if arg.is_empty() => {
                if let Some(path) = self.model.editor.buffer.path.clone() {
                    self.reload = Some(ReloadTarget {
                        document_id: self.model.id(),
                        expected_revision: self.model.editor.buffer.revision,
                    });
                    self.request(
                        Request::Open {
                            path,
                            revision: self.model.editor.buffer.revision,
                        },
                        cx,
                    );
                }
            }
            "e" | "edit" | "e!" if !arg.is_empty() => {
                self.request(
                    Request::Open {
                        path: PathBuf::from(arg),
                        revision: self.model.editor.buffer.revision,
                    },
                    cx,
                );
            }
            _ => {
                if let Some(request) = self.model.editor.execute_command(&command) {
                    self.request(request, cx);
                }
            }
        }

        self.reconcile_editor_state(cx);
    }

    fn route_confirmation_key(
        &mut self,
        k: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(confirmation) = &mut self.confirmation else {
            return false;
        };

        let (choices, cancel_choice) = match &confirmation.decision {
            Decision::Close | Decision::Recovery(_) | Decision::Workspace { .. } => (3, 2),
            Decision::Conflict {
                overwrite: true, ..
            } => (2, 1),
            Decision::Conflict {
                overwrite: false, ..
            } => (4, 1),
        };

        if matches!(k.key.as_str(), "space" | "d")
            && let Decision::Workspace { expanded, .. } = &mut confirmation.decision
        {
            *expanded = !*expanded;
            cx.notify();
            window.prevent_default();
            cx.stop_propagation();
            return true;
        }

        if let Decision::Workspace {
            token,
            expanded: true,
            position,
        } = &mut confirmation.decision
            && matches!(
                k.key.as_str(),
                "up" | "down" | "pageup" | "pagedown" | "home" | "end"
            )
        {
            let count = self
                .services
                .workspace_approval
                .as_ref()
                .filter(|a| a.token == *token)
                .map_or(0, |a| a.summaries.len() + a.reasons.len());
            *position = match k.key.as_str() {
                "home" => 0,
                "end" => count.saturating_sub(1),
                "up" => position.saturating_sub(1),
                "down" => (*position + 1).min(count.saturating_sub(1)),
                "pageup" => position.saturating_sub(8),
                _ => (*position + 8).min(count.saturating_sub(1)),
            };
            self.workspace_scroll
                .scroll_to_item(*position, ScrollStrategy::Top);
            cx.notify();
            window.prevent_default();
            cx.stop_propagation();
            return true;
        }

        match k.key.as_str() {
            "escape" => self.answer_confirmation(cancel_choice, cx),
            "enter" => {
                let selected = confirmation.selected;
                self.answer_confirmation(selected, cx);
            }
            "left" | "up" => {
                confirmation.selected = (confirmation.selected + choices - 1) % choices
            }
            "right" | "down" | "tab" => {
                let step = if k.modifiers.shift { choices - 1 } else { 1 };

                confirmation.selected = (confirmation.selected + step) % choices
            }
            _ => {}
        }

        cx.stop_propagation();
        window.prevent_default();
        cx.notify();
        true
    }

    fn route_popup_key(
        &mut self,
        k: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(panel) = &mut self.services.panel else {
            return false;
        };

        if panel.presentation == super::popup::Presentation::Completion {
            if k.key == "f1" || self.documentation_only && k.key == "escape" {
                self.documentation_only = !self.documentation_only;
                self.popup_scroll.set_offset(point(px(0.), px(0.)));
                cx.stop_propagation();
                window.prevent_default();
                cx.notify();
                return true;
            }

            if self.documentation_only && matches!(k.key.as_str(), "pagedown" | "pageup") {
                let offset = self.popup_scroll.offset();
                self.popup_scroll.set_offset(point(
                    offset.x,
                    offset.y + px(if k.key == "pagedown" { -120. } else { 120. }),
                ));
                cx.stop_propagation();
                window.prevent_default();
                cx.notify();
                return true;
            }
        }

        use super::popup::Route;
        let config = &self.model.editor.config.completion;
        let route = super::popup::route(
            panel.presentation,
            &k.key,
            k.modifiers.control,
            k.modifiers.control || k.modifiers.alt || k.modifiers.platform,
            k.modifiers.shift,
            config.accept_enter,
            config.accept_tab,
        );

        match route {
            Route::Dismiss => self.dismiss_popup(),
            Route::Next => {
                panel.selected = (panel.selected + 1).min(panel.rows.len().saturating_sub(1))
            }
            Route::Previous => panel.selected = panel.selected.saturating_sub(1),
            Route::Accept => self.accept_popup(window, cx),
            Route::Scroll(direction) => {
                let offset = self.popup_scroll.offset();
                self.popup_scroll
                    .set_offset(point(offset.x, offset.y - px(direction as f32 * 120.)));
            }
            Route::Block => {}
            Route::Pass => {}
        }

        if matches!(route, Route::Next | Route::Previous) {
            if let Some(p) = &self.services.panel {
                self.popup_list_scroll
                    .scroll_to_item(p.selected, ScrollStrategy::Top);
            }

            self.documentation_scroll.set_offset(point(px(0.), px(0.)));
            self.services.selection_changed(&self.model);
        }

        if route != Route::Pass {
            cx.stop_propagation();
            window.prevent_default();
            cx.notify();
            return true;
        }

        false
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.services.file_busy = self.workspace_file_busy();

        if self.services.workspace_executing
            || self.services.workspace_preparing() && event.keystroke.key == "escape"
        {
            if event.keystroke.key == "escape" {
                self.services.cancel_workspace(&self.model);
                self.reconcile_editor_state(cx);
            }

            window.prevent_default();
            cx.stop_propagation();
            return;
        }

        #[cfg(feature = "perf")]
        {
            self.input_started = Some(std::time::Instant::now());
        }
        if self.manager_ui.open {
            self.manager_key(event, window, cx);
            return;
        }

        self.typed_character = None;
        let k = &event.keystroke;
        if self.prompt {
            return;
        }
        if self.route_confirmation_key(k, window, cx) {
            return;
        }
        if k.modifiers.control && self.model.marked.is_none() && matches!(k.key.as_str(), "f" | "h")
        {
            self.dismiss_popup();
            self.model.editor.set_mode(Mode::Command);
            self.model.editor.command = if k.key == "f" { "find " } else { "replace " }.into();
            self.reconcile_editor_state(cx);
            window.prevent_default();
            cx.stop_propagation();
            return;
        }

        if k.key == "f3" {
            self.document_search(k.modifiers.shift, None, cx);
            window.prevent_default();
            cx.stop_propagation();
            return;
        }

        if self.model.marked.is_some() {
            self.dismiss_popup();
            return;
        }

        if k.key == "tab"
            && self.model.editor.mode == Mode::Insert
            && self.model.editor.snippet_next(k.modifiers.shift)
        {
            self.dismiss_popup();
            self.reconcile_editor_state(cx);
            cx.stop_propagation();
            window.prevent_default();
            return;
        }

        if self.route_popup_key(k, window, cx) {
            return;
        }

        if self.explorer.focused {
            match k.key.as_str() {
                "escape" => self.explorer.focused = false,
                "up" | "w" => self.explorer.selected = self.explorer.selected.saturating_sub(1),
                "down" | "s" => {
                    self.explorer.selected =
                        (self.explorer.selected + 1).min(self.explorer.rows.len().saturating_sub(1))
                }
                "enter" | "right" => {
                    if let Some(path) = self.explorer.activate(self.explorer.selected) {
                        self.explorer.focused = false;
                        self.request(
                            Request::Open {
                                path,
                                revision: self.model.editor.buffer.revision,
                            },
                            cx,
                        );
                    }
                }
                _ => {}
            }

            self.explorer_scroll
                .scroll_to_item(self.explorer.selected, ScrollStrategy::Top);
            cx.notify();
            window.prevent_default();
            return;
        }

        if k.modifiers.control {
            match k.key.as_str() {
                "e" => {
                    if !self.explorer.visible {
                        self.command("Explorer".into(), window, cx);
                    }
                    self.explorer.focused = !self.explorer.focused;
                    cx.notify();
                    window.prevent_default();
                    return;
                }
                "tab" => {
                    self.model.cycle(k.modifiers.shift);
                    self.reconcile_editor_state(cx);
                    window.prevent_default();
                    return;
                }
                "w" => {
                    self.close_document(self.model.id(), window, cx);
                    window.prevent_default();
                    return;
                }
                "space" => {
                    self.services
                        .request(&self.model, super::services::Kind::Completion, None);
                    self.reconcile_editor_state(cx);
                    window.prevent_default();
                    return;
                }
                "o" if k.modifiers.shift => {
                    self.project_picker(cx);
                    window.prevent_default();
                    return;
                }
                _ => {}
            }
        }

        if (k.modifiers.control || k.modifiers.platform) && !k.modifiers.alt {
            match k.key.as_str() {
                "o" => {
                    self.open_picker(cx);
                    cx.stop_propagation();
                    window.prevent_default();
                    return;
                }
                "s" => {
                    self.save(false, k.modifiers.shift, cx);
                    cx.stop_propagation();
                    window.prevent_default();
                    return;
                }
                "c" | "x" if self.model.editor.mode == Mode::Visual => {
                    let action = if k.key == "c" {
                        Action::Copy
                    } else {
                        Action::Cut
                    };
                    if let Some(r) = self.model.act(action) {
                        self.request(r, cx);
                    }
                    self.reconcile_editor_state(cx);
                    cx.stop_propagation();
                    window.prevent_default();
                    return;
                }
                "z" if k.modifiers.platform => {
                    let action = if k.modifiers.shift {
                        Action::Redo
                    } else {
                        Action::Undo
                    };

                    self.model.act(action);
                    self.reconcile_editor_state(cx);
                    cx.stop_propagation();
                    window.prevent_default();
                    return;
                }
                "v" if self.input_enabled() || self.model.editor.mode == Mode::Visual => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) {
                        if self.model.editor.mode == Mode::Visual {
                            self.model.editor.paste_external(&text);
                        } else {
                            self.model.replace_input(None, &text, false, None);
                        }

                        self.reconcile_editor_state(cx);
                    }

                    cx.stop_propagation();
                    window.prevent_default();
                    return;
                }
                _ => {}
            }
        }

        let Some(key) = input::translate(k) else {
            return;
        };

        // TSF/IME owns printable Insert/Command text, including AltGr. Modal
        // shortcuts must not also be inserted by the platform's text callback.
        if self.model.editor.mode == Mode::Visual
            && self.model.editor.config.pairs.surround
            && let Some(c) = crate::input::text_character(key)
            && crate::pairs::surround_closer(
                &self.model.editor.buffer,
                c,
                &self.model.editor.config.pairs,
            )
            .is_some()
        {
            self.model.editor.type_character(c);
            self.reconcile_editor_state(cx);
            cx.stop_propagation();
            window.prevent_default();
            return;
        }

        if self.model.editor.mode == Mode::Insert && self.model.marked.is_none() {
            self.typed_character = crate::input::text_character(key);
        }
        let (handled, request) = self.model.key(key);

        if let Some(command) = self.model.command.take() {
            self.command(command, window, cx);
            window.prevent_default();
            return;
        }

        if let Some(action) = self.model.action.take() {
            use super::services::Kind;

            match action {
                Action::ToggleComment | Action::Unindent => {}
                Action::Buffers => self.command("Buffers".into(), window, cx),
                Action::Palette => self.command("Commands".into(), window, cx),
                Action::FindFiles | Action::LiveGrep | Action::RenameSymbol | Action::Settings => {
                    self.model.editor.set_mode(Mode::Command);
                    self.model.editor.command = match action {
                        Action::FindFiles => "Files ",
                        Action::LiveGrep => "Grep ",
                        Action::RenameSymbol => "Rename ",
                        _ => "set ",
                    }
                    .into();
                }
                Action::Complete => self.services.request(&self.model, Kind::Completion, None),
                Action::Implementation => {
                    self.services
                        .request(&self.model, Kind::Implementation, None)
                }
                Action::CodeActions => self.services.request(&self.model, Kind::Actions, None),
                Action::SignatureHelp => self.services.request(&self.model, Kind::Signature, None),
                Action::LspInfo => self.services.info(&self.model),
                Action::Projects => self.project_picker(cx),
                Action::NextBuffer => self.model.cycle(false),
                Action::PreviousBuffer => self.model.cycle(true),
                Action::CloseBuffer => self.close_document(self.model.id(), window, cx),
                Action::Explorer => self.command("Explorer".into(), window, cx),
                Action::Hover => self.services.request(&self.model, Kind::Hover, None),
                Action::Definition => self.services.request(&self.model, Kind::Definition, None),
                Action::References => self.services.request(&self.model, Kind::References, None),
                Action::FormatDocument => {
                    self.services.request(&self.model, Kind::Formatting, None)
                }
                Action::GitStatus => self.git("GitStatus", "", cx),
                Action::GitDiff => self.git("GitDiff", "", cx),
                Action::GitStage => self.git("GitStage", "", cx),
                Action::GitUnstage => self.git("GitUnstage", "", cx),
                _ => {}
            }
        }

        if let Some(request) = request {
            self.request(request, cx);
        }
        if handled || !self.input_enabled() {
            cx.stop_propagation();
            window.prevent_default();
            self.reconcile_editor_state(cx);
        }
    }

    fn mouse(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_popup();
        self.explorer.focused = false;
        self.focus(window, cx);
        if self.prompt || self.manager_ui.open || self.model.editor.mode == Mode::Command {
            return;
        }
        if let Some(at) = self.char_at(event.position) {
            self.model.unmark();

            if event.modifiers.shift {
                if self.model.editor.mode != Mode::Visual {
                    self.model.editor.set_mode(Mode::Visual);
                }
            } else {
                if self.model.editor.mode == Mode::Visual {
                    self.model.editor.set_mode(Mode::Normal);
                }
                self.model.editor.anchor = None;
            }

            self.model.editor.buffer.cursor = at;
            self.model.editor.buffer.snap_cursor();
            self.dragging = true;
            cx.notify();
        }
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.dragging
            && let Some(at) = self.char_at(event.position)
        {
            let old = self.model.editor.buffer.cursor;

            if old != at {
                if self.model.editor.mode != Mode::Visual {
                    self.model.editor.set_mode(Mode::Visual);
                }
                if self.model.editor.anchor.is_none() {
                    self.model.editor.anchor = Some(old);
                }
                self.model.editor.buffer.cursor = at;
                self.model.editor.buffer.snap_cursor();
                cx.notify();
            }
        }
    }

    fn wheel(&mut self, event: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_popup();
        let delta = event.delta.pixel_delta(px(self.line_height()));
        let mut x: f32 = delta.x.into();
        let mut y: f32 = delta.y.into();
        if event.modifiers.shift && x == 0. {
            std::mem::swap(&mut x, &mut y);
        }
        self.scroll_y -= y / self.line_height();
        self.scroll_x -= x / f32::from(self.cell).max(1.);
        let whole_rows = self.scroll_y.trunc() as isize;
        let whole_columns = self.scroll_x.trunc() as isize;
        self.scroll_y -= whole_rows as f32;
        self.scroll_x -= whole_columns as f32;

        if whole_columns != 0 || whole_rows != 0 {
            let editor = &mut self.model.editor;
            editor.top = editor
                .top
                .saturating_add_signed(whole_rows)
                .min(editor.buffer.text.len_lines().saturating_sub(1));
            editor.left = editor
                .left
                .saturating_add_signed(whole_columns)
                .min(10_000_000);
            self.follow_cursor = false;
            cx.notify();
        }
    }

    fn char_at(&self, position: Point<Pixels>) -> Option<usize> {
        let bounds = self.bounds?;
        if !bounds.contains(&position) {
            return None;
        }

        let row = ((position.y - bounds.top()) / px(self.line_height())).floor() as usize;
        let row = self.cache.as_ref()?.lines.get(row)?;
        let byte = row.shape.closest_index_for_x(position.x - row.origin.x);

        Some(row.source.char_for_byte(byte))
    }

    fn prepare(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let line_height = self.line_height();
        let editor = &mut self.model.editor;
        let font = font(FONT_FAMILY);
        let font_id = window.text_system().resolve_font(&font);
        self.cell = window
            .text_system()
            .advance(font_id, px(editor.config.font_size), 'm')
            .map_or(px(10.), |s| s.width);

        let gutter = if editor.config.line_numbers {
            let digits = editor.buffer.text.len_lines().max(1).ilog10() + 1;
            GUTTER.max((digits as f32 + 2.0) * f32::from(self.cell))
        } else {
            PADDING
        };

        self.gutter = gutter;
        let rows = (bounds.size.height / px(line_height)).ceil().max(1.) as usize;
        let columns = ((bounds.size.width - px(gutter + PADDING)) / self.cell)
            .floor()
            .max(1.) as usize;
        editor.page_height = rows.saturating_sub(1).max(1);

        if self.follow_cursor {
            let row = editor.buffer.row();

            if row < editor.top {
                editor.top = row;
            } else if row >= editor.top + editor.page_height {
                editor.top = row + 1 - editor.page_height;
            }

            let column = editor.buffer.column(editor.config.tab_width);

            if column < editor.left {
                editor.left = column;
            } else if column >= editor.left + columns.saturating_sub(2).max(1) {
                editor.left = column.saturating_sub(columns.saturating_sub(3));
            }

            self.follow_cursor = false;
        }

        // Vertical scrolling can reuse overlapping rows if their contents and widths still match.
        let reusable_rows = self.cache.as_ref().is_some_and(|cache| {
            cache.document == editor.document_id
                && cache.epoch == self.services.epoch
                && cache.revision == editor.buffer.revision
                && cache.left == editor.left
                && cache.columns == columns
                && cache.search == editor.last_search
        });
        let same_viewport = reusable_rows
            && self
                .cache
                .as_ref()
                .is_some_and(|cache| cache.top == editor.top && cache.rows == rows);

        if !same_viewport {
            let reusable = self.cache.take().filter(|_| reusable_rows);
            let mut previous = reusable.into_iter().flat_map(|c| c.lines).peekable();
            let mut lines = Vec::with_capacity(rows);

            for row in editor.top..(editor.top + rows).min(editor.buffer.text.len_lines()) {
                while previous.peek().is_some_and(|r| r.source.row < row) {
                    previous.next();
                }
                if previous.peek().is_some_and(|r| r.source.row == row)
                    && let Some(reused) = previous.next()
                {
                    lines.push(reused);
                    self.reused_rows += 1;
                    continue;
                }

                self.shaped_rows += 1;
                let source = VisibleLine::new(
                    &editor.buffer,
                    row,
                    editor.left,
                    columns,
                    editor.config.tab_width,
                );
                let byte_range = editor.buffer.text.char_to_byte(source.start)
                    ..editor.buffer.text.char_to_byte(source.end);
                let spans = self.services.highlights(editor, byte_range);
                let search_bytes = if editor.search_projected_revision == editor.buffer.revision {
                    let first = editor
                        .search_ranges
                        .partition_point(|r| r.end < source.start);
                    editor.search_ranges[first..]
                        .iter()
                        .take_while(|r| r.start <= source.end)
                        .map(|r| {
                            let start = source.byte_for_char(r.start.max(source.start));
                            let end = source.byte_for_char(r.end.min(source.end));
                            start..end
                        })
                        .collect()
                } else {
                    Vec::new()
                };

                let runs = syntax_runs(&source, &editor.buffer, &spans, &search_bytes, &self.theme);
                let shaped = window.text_system().shape_line(
                    source.text.clone().into(),
                    px(editor.config.font_size),
                    &runs,
                    None,
                );
                let line_number = (row + 1).to_string();
                let number = shape(
                    window,
                    &line_number,
                    editor.config.font_size - 2.,
                    self.theme.gutter,
                );
                let active_number = shape(
                    window,
                    &line_number,
                    editor.config.font_size - 2.,
                    self.theme.accent,
                );
                lines.push(Row {
                    search_bytes,
                    source,
                    shape: shaped,
                    number,
                    active_number,
                    origin: point(px(0.), px(0.)),
                });
            }

            self.cache = Some(Cache {
                document: editor.document_id,
                revision: editor.buffer.revision,
                epoch: self.services.epoch,
                top: editor.top,
                left: editor.left,
                columns,
                rows,
                lines,
                end_marker: shape(window, "~", editor.config.font_size - 2., self.theme.muted),
                search: editor.last_search.clone(),
            });
        }

        if let Some(cache) = &mut self.cache {
            for (i, row) in cache.lines.iter_mut().enumerate() {
                row.origin = point(
                    bounds.left()
                        + px(gutter)
                        + (row.source.column as f32 - editor.left as f32) * self.cell,
                    bounds.top() + i as f32 * px(line_height),
                );
            }
        }

        self.bounds = Some(bounds);

        self.prepare_editor_cursor(bounds, window, cx);
    }

    fn prepare_editor_cursor(
        &self,
        bounds: Bounds<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let editor = &self.model.editor;
        // Command input publishes its destination later in this same prepaint.
        if editor.mode == Mode::Command {
            return;
        }

        let target = if !self.explorer.focused
            && !self.manager_ui.open
            && !self.prompt
            && self.confirmation.is_none()
            && self.model.marked.is_none()
            && matches!(editor.mode, Mode::Normal | Mode::Insert | Mode::Visual)
        {
            self.caret_bounds().and_then(|caret| {
                let row = self
                    .cache
                    .as_ref()?
                    .lines
                    .iter()
                    .find(|r| r.source.row == editor.buffer.row())?;
                let x = row
                    .shape
                    .x_for_index(row.source.byte_for_char(editor.buffer.cursor));
                let width = if editor.mode == Mode::Insert {
                    px(2.)
                } else {
                    row.source
                        .boundaries
                        .iter()
                        .find(|p| p.0 > editor.buffer.cursor)
                        .map_or(self.cell, |p| {
                            (row.shape.x_for_index(p.1) - x).max(self.cell)
                        })
                };

                Some(super::cursor::Geometry {
                    x: f32::from(caret.left()),
                    y: f32::from(caret.top()),
                    width: f32::from(width),
                    height: self.line_height(),
                })
            })
        } else {
            None
        };

        let scene = super::cursor_view::Scene {
            document: editor.document_id,
            top: editor.top,
            left: editor.left,
            bounds,
            mode: editor.mode,
            scale: window.scale_factor(),
            font_size: editor.config.font_size,
            cell_width: f32::from(self.cell),
        };
        let clip = Bounds::new(
            point(bounds.left() + px(self.gutter), bounds.top()),
            size(
                (bounds.size.width - px(self.gutter)).max(px(0.)),
                bounds.size.height,
            ),
        );
        self.cursor.update(cx, |cursor, cx| {
            cursor.update_target(
                target,
                scene,
                &editor.config.cursor,
                self.theme.cursor,
                clip,
                cx,
            )
        });
    }

    fn prepare_command(
        &mut self,
        bounds: Bounds<Pixels>,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = &self.model.editor;
        let color = if editor.error {
            self.theme.error
        } else {
            self.theme.secondary
        };

        if self.command_line.as_ref().is_none_or(|c| {
            c.line.text.as_ref() != text.as_str()
                || c.font_size != editor.config.font_size
                || c.color != color
        }) {
            self.command_line = Some(CommandLine {
                line: shape(window, &text, editor.config.font_size, color),
                font_size: editor.config.font_size,
                color,
                origin: bounds.origin,
                bounds,
            });
        }

        let Some(line) = &mut self.command_line else {
            return;
        };

        let overflow = (line.line.width - (bounds.size.width - px(2.)).max(px(0.))).max(px(0.));
        line.origin = point(bounds.left() - overflow, bounds.top());
        line.bounds = bounds;
        let target = if !self.prompt && self.confirmation.is_none() && !self.explorer.focused {
            Some(super::cursor::Geometry {
                x: f32::from(line.origin.x + line.line.width),
                y: f32::from(bounds.top()),
                width: 2.,
                height: self.line_height(),
            })
        } else {
            None
        };

        let Some(editor_bounds) = self.bounds else {
            return;
        };

        let scene = super::cursor_view::Scene {
            document: editor.document_id,
            top: editor.top,
            left: editor.left,
            bounds: editor_bounds,
            mode: editor.mode,
            scale: window.scale_factor(),
            font_size: editor.config.font_size,
            cell_width: f32::from(self.cell),
        };
        self.cursor.update(cx, |cursor, cx| {
            cursor.update_target(
                target,
                scene,
                &editor.config.cursor,
                self.theme.cursor,
                bounds,
                cx,
            )
        });
    }

    fn paint_command(&self, window: &mut Window, cx: &mut App) {
        if let Some(line) = &self.command_line {
            window.with_content_mask(
                Some(ContentMask {
                    bounds: line.bounds,
                }),
                |window| {
                    if let Err(error) =
                        line.line
                            .paint(line.origin, px(self.line_height()), window, cx)
                    {
                        eprintln!("Command paint: {error}");
                    }
                },
            );
        }
    }

    fn caret_bounds(&self) -> Option<Bounds<Pixels>> {
        let editor = &self.model.editor;
        let bounds = self.bounds?;
        let row = self.cache.as_ref()?.lines.iter().find(|r| {
            r.source.row == editor.buffer.row()
                && editor.buffer.cursor >= r.source.start
                && editor.buffer.cursor <= r.source.end
        })?;
        let origin = point(
            row.origin.x
                + row
                    .shape
                    .x_for_index(row.source.byte_for_char(editor.buffer.cursor)),
            row.origin.y,
        );
        let caret = Bounds::new(origin, size(self.cell, px(self.line_height())));
        (caret.left() >= bounds.left() + px(self.gutter)
            && caret.left() < bounds.right()
            && caret.top() < bounds.bottom())
        .then_some(caret)
    }

    fn popup_row(
        &self,
        i: usize,
        row_height: f32,
        request: u64,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let panel = self.services.panel.as_ref()?;
        if panel.request != request {
            return None;
        }

        let row = panel.rows.get(i)?;
        let mut highlights = Vec::new();

        if let super::services::Choice::Completion(value) = &row.choice {
            let end = row.label.rfind("  · ").unwrap_or(row.label.len());
            highlights.extend(
                super::completion::matching_ranges(
                    &row.label[..end],
                    self.services.completion_query(),
                )
                .into_iter()
                .map(|range| {
                    (
                        range,
                        HighlightStyle {
                            color: Some(self.theme.matched),
                            ..Default::default()
                        },
                    )
                }),
            );

            if end < row.label.len() {
                highlights.push((
                    end..row.label.len(),
                    HighlightStyle {
                        color: Some(
                            self.theme
                                .completion_kind(value["kind"].as_u64().unwrap_or(0) as usize),
                        ),
                        ..Default::default()
                    },
                ));
            }
        }

        let label = StyledText::new(row.label.clone()).with_highlights(highlights);

        Some(
            div()
                .id(("popup-row", i))
                .h(px(row_height))
                .px(px(10.))
                .py(px(3.))
                .whitespace_nowrap()
                .text_ellipsis()
                .overflow_hidden()
                .bg(if i == panel.selected {
                    self.theme.popup_selection
                } else {
                    self.theme.overlay.opacity(0.)
                })
                .cursor_pointer()
                .child(label)
                .on_mouse_move(cx.listener(move |v, _, _, cx| {
                    if v.services
                        .panel
                        .as_ref()
                        .is_some_and(|p| p.request == request && p.selected != i)
                    {
                        if let Some(p) = &mut v.services.panel {
                            p.selected = i;
                        }
                        v.documentation_scroll.set_offset(point(px(0.), px(0.)));
                        v.services.selection_changed(&v.model);
                        cx.notify();
                    }
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |v, _, w, cx| {
                        cx.stop_propagation();

                        if v.services
                            .panel
                            .as_ref()
                            .is_none_or(|p| p.request != request)
                        {
                            return;
                        }

                        if let Some(p) = &mut v.services.panel {
                            p.selected = i;
                        }
                        v.services.selection_changed(&v.model);
                        v.accept_popup(w, cx);
                    }),
                )
                .into_any_element(),
        )
    }

    fn workspace_details(&self, decision: &Decision) -> Option<AnyElement> {
        let Decision::Workspace {
            token,
            expanded,
            position,
        } = *decision
        else {
            return None;
        };

        let approval = self
            .services
            .workspace_approval
            .as_ref()
            .filter(|approval| approval.token == token)?;

        if !expanded {
            return Some(
                div()
                    .text_size(px(12.))
                    .child(
                        approval
                            .reasons
                            .iter()
                            .take(3)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join("\n"),
                    )
                    .into_any_element(),
            );
        }

        let entries: std::sync::Arc<Vec<String>> = std::sync::Arc::new(
            approval
                .reasons
                .iter()
                .map(|s| format!("Approval: {s}"))
                .chain(approval.summaries.iter().cloned())
                .collect(),
        );
        let selected = entries.get(position).cloned().unwrap_or_default();
        let background = self.theme.selection;
        let list = uniform_list("workspace-operations", entries.len(), move |range, _, _| {
            range
                .map(|i| {
                    div()
                        .h(px(28.))
                        .text_size(px(12.))
                        .when(i == position, |d| d.bg(background))
                        .overflow_hidden()
                        .child(entries[i].clone())
                        .into_any_element()
                })
                .collect()
        })
        .track_scroll(self.workspace_scroll.clone())
        .flex_1()
        .min_h(px(0.));

        Some(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.))
                .gap(px(8.))
                .child(list)
                .child(
                    div()
                        .id("workspace-operation-details")
                        .max_h(px(88.))
                        .overflow_y_scroll()
                        .text_size(px(12.))
                        .child(selected),
                )
                .into_any_element(),
        )
    }

    fn confirmation_overlay(
        &self,
        confirm: &Confirmation,
        viewport: Size<Pixels>,
        full: super::popup::Rect,
        cx: &Context<Self>,
    ) -> AnyElement {
        let selected = confirm.selected;
        let name = self
            .model
            .get(confirm.document)
            .and_then(|e| e.buffer.path.as_ref())
            .map_or_else(|| "Untitled".into(), |p| p.display().to_string());
        let (title, detail, labels): (&str, &str, &[&str]) = match &confirm.decision {
            Decision::Workspace { .. } => (
                "Apply workspace edit?",
                "Approval can change files on disk. Text edits stay unsaved and undoable. Reject or Escape leaves both unchanged. D shows the ordered changes.",
                &["Approve", "Reject", "Cancel"],
            ),
            Decision::Recovery(_) => (
                "Recover unsaved documents?",
                "Recovery opens local snapshots without overwriting disk. Later keeps the stored copies.",
                &["Recover", "Discard", "Later"],
            ),
            Decision::Close => (
                "Save changes before closing?",
                "Discard loses unsaved changes. Escape cancels.",
                &["Save", "Discard", "Cancel"],
            ),
            Decision::Conflict {
                overwrite: false, ..
            } => (
                "File changed outside FilaVim",
                "Reload discards editor changes. Keep preserves both versions. Saving a copy leaves the original intact.",
                &["Reload", "Keep", "Save copy", "Overwrite…"],
            ),
            Decision::Conflict {
                overwrite: true, ..
            } => (
                "Overwrite external changes?",
                "This replaces the disk version with your editor contents. Further disk changes will stop the save.",
                &["Overwrite", "Cancel"],
            ),
        };
        let name = match &confirm.decision {
            Decision::Conflict { path, actual, .. } => {
                let disk = match actual {
                    crate::files::DiskState::Missing => "disk file is missing".into(),
                    crate::files::DiskState::Present { bytes, .. } => {
                        format!("disk: {bytes} bytes")
                    }
                };
                let editor = self
                    .model
                    .get(confirm.document)
                    .map_or(0, |e| e.buffer.text.len_bytes());
                format!("{} · {disk} · editor: {editor} bytes", path.display())
            }
            Decision::Recovery(entries) => format!(
                "{} documents: {}",
                entries.len(),
                entries
                    .iter()
                    .take(4)
                    .map(|e| e
                        .path
                        .as_ref()
                        .map_or_else(|| "Untitled".into(), |p| p.display().to_string()))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Decision::Workspace { token, .. } => self
                .services
                .workspace_approval
                .as_ref()
                .filter(|a| a.token == *token)
                .map_or_else(
                    || "Expired workspace plan".into(),
                    |a| {
                        format!(
                            "{} ordered changes · {} approval reasons",
                            a.summaries.len(),
                            a.reasons.len()
                        )
                    },
                ),
            Decision::Close => name,
        };
        let expanded = matches!(confirm.decision, Decision::Workspace { expanded: true, .. });
        let area = super::popup::place(
            full,
            None,
            (720., if expanded { 460. } else { 280. }),
            false,
        )
        .menu;

        let buttons = labels
            .iter()
            .copied()
            .enumerate()
            .map(|(i, label)| {
                div()
                    .id(("confirm-choice", i))
                    .px(px(16.))
                    .py(px(8.))
                    .border_1()
                    .border_color(self.theme.border)
                    .bg(if i == selected {
                        self.theme.selection
                    } else {
                        self.theme.overlay
                    })
                    .cursor_pointer()
                    .child(label)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |v, _, _, cx| {
                            cx.stop_propagation();
                            v.answer_confirmation(i, cx);
                        }),
                    )
                    .into_any_element()
            })
            .collect::<Vec<_>>();

        let panel = div()
            .absolute()
            .left(px(area.x))
            .top(px(area.y))
            .w(px(area.width))
            .h(px(area.height))
            .bg(self.theme.overlay)
            .border_1()
            .border_color(self.theme.border)
            .p(px(18.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(title)
            .child(
                div()
                    .text_color(self.theme.secondary)
                    .overflow_hidden()
                    .child(name),
            )
            .child(div().child(detail))
            .children(self.workspace_details(&confirm.decision))
            .child(div().flex().gap(px(10.)).children(buttons));
        div()
            .w(viewport.width)
            .h(viewport.height)
            .font_family(FONT_FAMILY)
            .text_size(px(self.model.editor.config.font_size))
            .text_color(self.theme.text)
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(panel)
            .into_any_element()
    }

    fn popups(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<(AnyElement, Point<Pixels>)> {
        if self.manager_ui.open {
            return self.manager_popup(window, cx);
        }

        use super::popup::{Presentation, Rect, place};
        let viewport = window.viewport_size();
        let full = Rect {
            x: 0.,
            y: 0.,
            width: f32::from(viewport.width),
            height: f32::from(viewport.height),
        };
        self.popup_bounds.clear();

        if let Some(confirmation) = &self.confirmation {
            let backdrop = self.confirmation_overlay(confirmation, viewport, full, cx);
            self.popup_frames += 1;
            return vec![(backdrop, point(px(0.), px(0.)))];
        }

        let popup_timer = crate::perf::Timer::start();
        let Some(panel) = &self.services.panel else {
            self.popup_request = None;
            #[cfg(feature = "perf")]
            if self.popup_is_completion {
                crate::perf::count("completion.popup_unmount", 1);
                self.popup_is_completion = false;
            }

            return Vec::new();
        };

        if self.popup_request != Some(panel.request) {
            self.popup_request = Some(panel.request);
            #[cfg(feature = "perf")]
            {
                if self.popup_is_completion {
                    crate::perf::count("completion.popup_unmount", 1);
                }
                self.popup_is_completion = panel.kind == super::services::Kind::Completion;
                if self.popup_is_completion {
                    crate::perf::count("completion.popup_mount", 1);
                }
            }
            self.documentation_only = false;
            self.popup_scroll.set_offset(point(px(0.), px(0.)));
            self.popup_list_scroll
                .scroll_to_item_strict(0, ScrollStrategy::Top);
            self.documentation_scroll.set_offset(point(px(0.), px(0.)));
        }

        let presentation = panel.presentation;
        let selected = panel.selected;
        let contextual = !matches!(
            presentation,
            Presentation::Picker | Presentation::InformationCentered
        );
        let caret = if contextual {
            let Some(bounds) = self.caret_bounds() else {
                self.services.dismiss();
                return Vec::new();
            };

            Some(Rect {
                x: f32::from(bounds.left()),
                y: f32::from(bounds.top()),
                width: f32::from(bounds.size.width),
                height: f32::from(bounds.size.height),
            })
        } else {
            None
        };

        let bounds = if contextual {
            self.bounds
                .map(|b| Rect {
                    x: f32::from(b.left()),
                    y: f32::from(b.top()),
                    width: f32::from(b.size.width),
                    height: f32::from(b.size.height),
                })
                .unwrap_or(full)
        } else {
            full
        };

        let information = matches!(
            presentation,
            Presentation::Information | Presentation::InformationCentered
        ) || self.documentation_only;
        let minimal = contextual || self.documentation_only;
        let font_size = self.model.editor.config.font_size.min(20.);
        let row_height = (font_size * 1.5).ceil() + 6.;
        let detail = panel
            .rows
            .get(selected)
            .map(|r| r.detail.clone())
            .filter(|s| !s.is_empty());
        let width = if contextual { 450. } else { 720. };

        let height = if information && panel.kind == super::services::Kind::Signature {
            let lines = panel
                .rows
                .iter()
                .map(|row| row.label.lines().count())
                .sum::<usize>();
            lines.clamp(1, 6) as f32 * font_size * 1.5 + 36.
        } else if information {
            260.
        } else if presentation == Presentation::Completion {
            8. * row_height + 14.
        } else {
            panel.rows.len().clamp(1, 8) as f32 * row_height + 64.
        };

        let show_documentation = detail.is_some() && !self.documentation_only;
        let placement = place(bounds, caret, (width, height), show_documentation);
        let title = if self.documentation_only {
            "Documentation · F1/Esc returns to suggestions".into()
        } else {
            panel.title.clone()
        };

        let rows = if self.documentation_only {
            vec![
                div()
                    .child(super::floating::documentation(
                        detail.clone().unwrap_or_else(|| {
                            if self.services.resolving_selected() {
                                "Loading documentation…".into()
                            } else {
                                "No documentation supplied".into()
                            }
                        }),
                        self.theme,
                    ))
                    .into_any_element(),
            ]
        } else if information {
            panel
                .rows
                .iter()
                .take(100)
                .map(|r| {
                    let color = if panel.title == "Diagnostics" {
                        if r.label.starts_with("[Error]") {
                            self.theme.error
                        } else if r.label.starts_with("[Warning]") {
                            self.theme.warning
                        } else if r.label.starts_with("[Information]") {
                            self.theme.info
                        } else if r.label.starts_with("[Hint]") {
                            self.theme.hint
                        } else {
                            self.theme.text
                        }
                    } else {
                        self.theme.text
                    };

                    div()
                        .mb(px(6.))
                        .text_color(color)
                        .child(match &r.choice {
                            super::services::Choice::Signature(ranges) => {
                                super::floating::signature(&r.label, ranges, self.theme)
                            }
                            _ => super::floating::documentation(r.label.clone(), self.theme),
                        })
                        .into_any_element()
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };

        let area = placement.menu;
        let origin = point(px(area.x), px(area.y));
        let dimensions = size(px(area.width), px(area.height));
        self.popup_bounds.push(Bounds::new(origin, dimensions));
        let body = if information {
            div()
                .id("popup-content")
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .track_scroll(&self.popup_scroll)
                .p(px(8.))
                .children(rows)
                .into_any_element()
        } else {
            let entity = cx.entity();
            let request = panel.request;
            let count = panel.rows.len();
            uniform_list("popup-list", count, move |range, _, cx| {
                entity.update(cx, |v, cx| {
                    range
                        .filter_map(|i| v.popup_row(i, row_height, request, cx))
                        .collect()
                })
            })
            .track_scroll(self.popup_list_scroll.clone())
            .flex_1()
            .min_h(px(0.))
            .into_any_element()
        };

        let icon = if presentation == Presentation::Completion && !self.documentation_only {
            "⚡"
        } else if panel.title == "Diagnostics" {
            "!"
        } else {
            "i"
        };

        let surface = super::floating::frame(self.theme, "floating-popup", font_size)
            .w(dimensions.width)
            .h(dimensions.height)
            .flex()
            .flex_col()
            .when(minimal, |d| {
                d.py(px(6.))
                    .child(super::floating::indicator(self.theme, icon))
            })
            .when(!minimal, |d| {
                d.child(
                    div()
                        .h(px(row_height))
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .overflow_hidden()
                        .flex_shrink_0()
                        .px(px(10.))
                        .py(px(4.))
                        .text_color(self.theme.accent)
                        .child(title),
                )
            })
            .child(body)
            .when(
                !information && presentation != Presentation::Completion,
                |d| {
                    let completion = &self.model.editor.config.completion;
                    let accept_hint = if matches!(
                        presentation,
                        Presentation::Picker | Presentation::ContextMenu
                    ) || completion.accept_enter && completion.accept_tab
                    {
                        "Enter/Tab accept"
                    } else if completion.accept_enter {
                        "Enter accepts"
                    } else if completion.accept_tab {
                        "Tab accepts"
                    } else {
                        "click accepts"
                    };

                    let resolve_hint = if self.services.resolving_selected() {
                        " · resolving…"
                    } else {
                        ""
                    };

                    let footer = format!(
                        "{} / {} · ↑↓ select · {accept_hint} · Esc close{resolve_hint}",
                        selected + 1,
                        panel.rows.len()
                    );

                    d.child(
                        div()
                            .h(px(24.))
                            .flex_shrink_0()
                            .px(px(10.))
                            .text_size(px((font_size - 2.).max(12.)))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_color(self.theme.secondary)
                            .child(footer),
                    )
                },
            )
            .into_any_element();

        let mut draws = vec![(surface, origin)];

        if let (Some(detail), Some(area)) = (detail, placement.documentation) {
            let origin = point(px(area.x), px(area.y));
            let dimensions = size(px(area.width), px(area.height));
            self.popup_bounds.push(Bounds::new(origin, dimensions));
            draws.push((
                super::floating::frame(self.theme, "completion-documentation", font_size)
                    .w(dimensions.width)
                    .h(dimensions.height)
                    .child(super::floating::indicator(self.theme, "i"))
                    .child(
                        div()
                            .id("completion-documentation-content")
                            .flex_1()
                            .min_h(px(0.))
                            .overflow_y_scroll()
                            .track_scroll(&self.documentation_scroll)
                            .p(px(10.))
                            .child(super::floating::documentation(detail, self.theme)),
                    )
                    .into_any_element(),
                origin,
            ));
        }

        if let (Some(signature), Some(caret)) = (&self.services.signature, caret) {
            let occupied: Vec<_> = std::iter::once(placement.menu)
                .chain(placement.documentation)
                .collect();
            let lines = signature
                .rows
                .iter()
                .map(|r| r.label.lines().count())
                .sum::<usize>()
                .clamp(1, 4);

            if let Some(area) = super::popup::assistance(
                bounds,
                caret,
                &occupied,
                lines as f32 * font_size * 1.5 + 20.,
            ) {
                let origin = point(px(area.x), px(area.y));
                let dimensions = size(px(area.width), px(area.height));
                self.popup_bounds.push(Bounds::new(origin, dimensions));
                let rows = signature.rows.iter().take(2).map(|row| {
                    let text = match &row.choice {
                        super::services::Choice::Signature(active) => {
                            super::floating::signature(&row.label, active, self.theme)
                        }
                        _ => StyledText::new(row.label.clone()),
                    };
                    div().child(text)
                });
                draws.push((
                    super::floating::frame(self.theme, "signature-assistance", font_size)
                        .w(dimensions.width)
                        .h(dimensions.height)
                        .child(super::floating::indicator(self.theme, "i"))
                        .child(
                            div()
                                .flex_1()
                                .min_h(px(0.))
                                .overflow_hidden()
                                .p(px(10.))
                                .children(rows),
                        )
                        .into_any_element(),
                    origin,
                ));
            }
        }

        self.popup_frames += 1;
        popup_timer.finish("completion.popup_build");
        draws
    }

    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.painted_frames += 1;
        let editor = &self.model.editor;
        let Some(cache) = &self.cache else {
            return;
        };

        let gutter = self.gutter;
        let mask = ContentMask {
            bounds: Bounds::new(
                point(bounds.left() + px(gutter), bounds.top()),
                size(
                    (bounds.size.width - px(gutter)).max(px(0.)),
                    bounds.size.height,
                ),
            ),
        };
        let selection = self.model.selection();
        let cursor = editor.buffer.cursor;
        let active_match = editor.search_revision == editor.buffer.revision
            && editor
                .search_ranges
                .binary_search_by_key(&cursor, |range| range.start)
                .is_ok();

        window.with_content_mask(Some(mask), |window| {
            for row in &cache.lines {
                if editor.buffer.row() == row.source.row {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(bounds.left(), row.origin.y),
                            size(bounds.size.width, px(self.line_height())),
                        ),
                        self.theme.active_line,
                    ));
                }

                let active_match_byte = (active_match
                    && (row.source.start..=row.source.end).contains(&cursor))
                .then(|| row.source.byte_for_char(cursor));

                for range in &row.search_bytes {
                    let left = row.shape.x_for_index(range.start);
                    let right = row.shape.x_for_index(range.end);
                    window.paint_quad(fill(
                        Bounds::new(
                            point(row.origin.x + left, row.origin.y),
                            size((right - left).max(px(1.)), px(self.line_height())),
                        ),
                        if active_match_byte == Some(range.start) {
                            self.theme.selection
                        } else {
                            self.theme.search
                        },
                    ));
                }

                if !selection.is_empty()
                    && selection.end > row.source.start
                    && selection.start <= row.source.end
                {
                    let start = row.shape.x_for_index(
                        row.source
                            .byte_for_char(selection.start.max(row.source.start)),
                    );
                    let end = if selection.end > row.source.end {
                        row.shape.width + self.cell
                    } else {
                        row.shape
                            .x_for_index(row.source.byte_for_char(selection.end))
                    };

                    window.paint_quad(fill(
                        Bounds::new(
                            point(row.origin.x + start, row.origin.y),
                            size((end - start).max(px(1.)), px(self.line_height())),
                        ),
                        self.theme.selection,
                    ));
                }

                if let Some(marked) = &self.model.marked
                    && marked.end > row.source.start
                    && marked.start <= row.source.end
                {
                    let start = row
                        .shape
                        .x_for_index(row.source.byte_for_char(marked.start));
                    let end = row.shape.x_for_index(row.source.byte_for_char(marked.end));
                    window.paint_quad(fill(
                        Bounds::new(
                            point(
                                row.origin.x + start,
                                row.origin.y + px(self.line_height() - 2.),
                            ),
                            size((end - start).max(px(1.)), px(1.)),
                        ),
                        self.theme.accent,
                    ));
                }

                if let Err(error) = row
                    .shape
                    .paint(row.origin, px(self.line_height()), window, cx)
                {
                    eprintln!("Text paint: {error}");
                }
            }
        });

        if editor.config.line_numbers {
            for row in &cache.lines {
                let diagnostic = self
                    .services
                    .current_diagnostics(editor.document_id, editor.buffer.revision)
                    .find_map(|report| {
                        let items = report.items;
                        let i =
                            items.partition_point(|d| d.range.start.line < (row.source.row as u32));
                        items
                            .get(i)
                            .filter(|d| d.range.start.line == row.source.row as u32)
                    });

                if let Some(diagnostic) = diagnostic {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(bounds.left() + px(4.), row.origin.y + px(6.)),
                            size(px(4.), px(10.)),
                        ),
                        self.theme.diagnostic(diagnostic.severity),
                    ));
                }

                let active = editor.buffer.row() == row.source.row;
                let number = if active {
                    &row.active_number
                } else {
                    &row.number
                };

                let origin = point(
                    if active {
                        bounds.left() + px(14.)
                    } else {
                        bounds.left() + px(gutter - 14.) - number.width
                    },
                    row.origin.y,
                );
                if let Err(error) = number.paint(origin, px(self.line_height()), window, cx) {
                    eprintln!("Gutter paint: {error}");
                }
            }

            for index in cache.lines.len()..cache.rows {
                let origin = point(
                    bounds.left() + px(14.),
                    bounds.top() + index as f32 * px(self.line_height()),
                );

                if let Err(error) =
                    cache
                        .end_marker
                        .paint(origin, px(self.line_height()), window, cx)
                {
                    eprintln!("End-of-file gutter paint: {error}");
                }
            }
        }
    }
}

fn syntax_runs(
    source: &VisibleLine,
    buffer: &crate::buffer::Buffer,
    spans: &[crate::syntax::Highlight],
    search_bytes: &[Range<usize>],
    theme: &Theme,
) -> Vec<TextRun> {
    let mut runs: Vec<TextRun> = Vec::new();

    for pair in source.boundaries.windows(2) {
        let (document_char, start) = pair[0];
        let end = pair[1].1;
        if end <= start {
            continue;
        }

        let document_byte = buffer.text.char_to_byte(document_char);
        let token = spans
            .iter()
            .find(|s| s.range.contains(&document_byte))
            .map(|s| s.token);
        let mut color = token.map_or_else(
            || {
                if source.text[start..end]
                    .chars()
                    .all(|ch| ch.is_ascii_punctuation() && ch != '_')
                {
                    theme.punctuation
                } else {
                    theme.text
                }
            },
            |token| theme.token(token),
        );
        if search_bytes.iter().any(|range| range.contains(&start)) {
            color = theme.search_text;
        }
        let mut run_font = font(FONT_FAMILY);
        if theme.italic_comments && token == Some(crate::syntax::Token::Comment) {
            run_font.style = FontStyle::Italic;
        }
        if let Some(last) = runs.last_mut()
            && last.color == color
            && last.font.style == run_font.style
        {
            last.len += end - start;
        } else {
            runs.push(TextRun {
                len: end - start,
                font: run_font,
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            });
        }
    }

    let covered: usize = runs.iter().map(|r| r.len).sum();

    if covered < source.text.len() {
        runs.push(TextRun {
            len: source.text.len() - covered,
            font: font(FONT_FAMILY),
            color: theme.text,
            background_color: None,
            underline: None,
            strikethrough: None,
        });
    }

    runs
}

fn shape(window: &Window, text: &str, font_size: f32, color: Hsla) -> ShapedLine {
    window.text_system().shape_line(
        text.to_owned().into(),
        px(font_size),
        &[TextRun {
            len: text.len(),
            font: font(FONT_FAMILY),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        }],
        None,
    )
}

impl EditorView {
    fn explorer_row(&self, index: usize, cx: &Context<Self>) -> AnyElement {
        let row = &self.explorer.rows[index];
        let marker = match (row.entry.directory, row.expanded) {
            (false, _) => "  ",
            (true, false) => "▸ ",
            (true, true) => "▾ ",
        };
        let name = row.entry.path.file_name().map_or_else(
            || row.entry.label.clone(),
            |name| name.to_string_lossy().into_owned(),
        );
        let label = format!("{marker}{name}");
        let active = self.model.editor.buffer.path.as_ref() == Some(&row.entry.path);
        let selected = self.explorer.focused && self.explorer.selected == index;
        div()
            .id(("file", index))
            .h(px(29.))
            .py(px(3.))
            .pr(px(8.))
            .whitespace_nowrap()
            .text_ellipsis()
            .text_color(if row.entry.directory {
                self.theme.secondary
            } else {
                self.theme.text
            })
            .hover(|d| d.bg(self.theme.selection))
            .pl(px(10. + row.depth as f32 * 14.))
            .overflow_hidden()
            .bg(if active || selected {
                self.theme.selection
            } else {
                self.theme.sidebar.opacity(0.)
            })
            .cursor_pointer()
            .child(label)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, _, w, cx| {
                    v.explorer.focused = true;
                    v.focus(w, cx);

                    if let Some(path) = v.explorer.activate(index) {
                        v.explorer.focused = false;
                        v.request(
                            Request::Open {
                                path,
                                revision: v.model.editor.buffer.revision,
                            },
                            cx,
                        );
                    }

                    cx.notify();
                }),
            )
            .into_any_element()
    }

    fn editor_pane(&self, cx: &Context<Self>) -> Div {
        let pre = cx.entity();
        let paint = cx.entity();
        div()
            .relative()
            .flex_1()
            .min_h(px(0.))
            .overflow_hidden()
            .cursor(CursorStyle::IBeam)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _, _, _| view.dragging = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|view, _, _, _| view.dragging = false),
            )
            .on_scroll_wheel(cx.listener(Self::wheel))
            .child(
                canvas(
                    move |b, w, cx| {
                        pre.update(cx, |view, cx| view.prepare(b, w, cx));
                    },
                    move |b, (), w, cx| {
                        let focus = paint.read(cx).focus.clone();
                        w.handle_input(&focus, ElementInputHandler::new(b, paint.clone()), cx);
                        paint.update(cx, |view, cx| view.paint(b, w, cx));
                    },
                )
                .size_full(),
            )
    }

    fn title_bar(&self, title_height: f32, cx: &Context<Self>) -> Stateful<Div> {
        let tabs = self.document_tabs(title_height, cx);
        div()
            .id("title-bar")
            .flex()
            .h(px(title_height))
            .flex_shrink_0()
            .bg(self.theme.chrome)
            .text_size(px(self.model.editor.config.font_size))
            .line_height(px(title_height))
            .child(
                div()
                    .id("document-tabs")
                    .flex()
                    .flex_shrink()
                    .min_w(px(0.))
                    .max_w_full()
                    .overflow_x_scroll()
                    .children(tabs),
            )
            .child(
                div()
                    .id("title-bar-drag")
                    .flex_1()
                    .min_w(px(32.))
                    .h_full()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|v, event: &MouseDownEvent, _, cx| {
                            v.title_drag = Some(event.position);
                            cx.stop_propagation();
                        }),
                    ),
            )
            .child(
                div()
                    .id("close-application")
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(title_height))
                    .h_full()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .text_color(self.theme.secondary)
                    .hover(|d| d.bg(self.theme.selection).text_color(self.theme.text))
                    .child("×")
                    .on_click(cx.listener(|v, _, w, cx| {
                        cx.stop_propagation();
                        v.close(w, cx);
                    })),
            )
    }

    fn document_tabs(&self, title_height: f32, cx: &Context<Self>) -> Vec<AnyElement> {
        self.model
            .order
            .iter()
            .map(|id| {
                let editor = self.model.get(*id).expect("live document");
                let dirty = editor.buffer.dirty();
                let label = editor
                    .buffer
                    .path
                    .as_ref()
                    .and_then(|p| p.file_name())
                    .map_or_else(|| "Untitled".into(), |n| n.to_string_lossy().into_owned());
                let id = *id;
                let active = id == self.model.id();
                div()
                    .id(("tab", id))
                    .flex()
                    .gap(px(6.))
                    .items_center()
                    .h(px(title_height))
                    .min_w(px(80.))
                    .max_w(px(240.))
                    .flex_shrink_0()
                    .px(px(8.))
                    .border_b_1()
                    .border_color(if active {
                        self.theme.accent
                    } else {
                        self.theme.border
                    })
                    .bg(if active {
                        self.theme.active_tab
                    } else {
                        self.theme.chrome
                    })
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |v, _, w, cx| {
                            v.model.switch(id);
                            v.explorer.focused = false;
                            v.focus(w, cx);
                            v.reconcile_editor_state(cx);
                        }),
                    )
                    .text_color(if active {
                        self.theme.text
                    } else {
                        self.theme.secondary
                    })
                    .hover(|d| d.bg(self.theme.selection))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .overflow_hidden()
                            .child(label),
                    )
                    .when(dirty, |d| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .text_color(self.theme.accent)
                                .child("●"),
                        )
                    })
                    .child(
                        div()
                            .id(("close", id))
                            .w(px(18.))
                            .flex_shrink_0()
                            .text_center()
                            .hover(|d| d.bg(self.theme.border))
                            .child("×")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |v, _, w, cx| {
                                    cx.stop_propagation();
                                    v.close_document(id, w, cx);
                                }),
                            ),
                    )
                    .into_any_element()
            })
            .collect()
    }
}

impl Render for EditorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sidebar_width = self
            .explorer
            .width
            .min((f32::from(window.viewport_size().width) - 240.).max(100.));
        let overlay = cx.entity();
        let command_pre = cx.entity();
        let command_paint = cx.entity();
        let title_height = self.line_height();
        let explorer = if self.explorer.visible {
            let count = self.explorer.rows.len();
            let entity = cx.entity();

            Some(
                div()
                    .w(px(sidebar_width))
                    .h_full()
                    .flex_shrink_0()
                    .bg(self.theme.sidebar)
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .px(px(12.))
                            .py(px(8.))
                            .text_color(self.theme.secondary)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(self.explorer.root.file_name().map_or_else(
                                || "Project".into(),
                                |n| n.to_string_lossy().into_owned(),
                            )),
                    )
                    .child(
                        uniform_list("explorer", count, move |range, _, cx| {
                            entity.update(cx, |v, cx| {
                                range.map(|index| v.explorer_row(index, cx)).collect()
                            })
                        })
                        .track_scroll(self.explorer_scroll.clone())
                        .flex_1(),
                    )
                    .into_any_element(),
            )
        } else {
            None
        };

        let editor = &self.model.editor;
        let path = editor
            .buffer
            .path
            .as_ref()
            .map_or_else(|| "[No Name]".into(), |p| p.display().to_string());
        let diagnostic_count: usize = self
            .services
            .current_diagnostics(editor.document_id, editor.buffer.revision)
            .map(|report| report.items.len())
            .sum();
        let search_status = if editor.last_search.is_empty() {
            String::new()
        } else if editor.search_error {
            " · invalid search".into()
        } else if editor.search_revision != editor.buffer.revision {
            " · updating search…".into()
        } else {
            let position = editor
                .search_ranges
                .binary_search_by_key(&editor.buffer.cursor, |r| r.start)
                .ok()
                .map_or(0, |i| i + 1);
            format!(" · {position}/{} matches", editor.search_ranges.len())
        };

        let location = format!(
            "{}:{}  ·  {} diagnostics{}",
            editor.buffer.row() + 1,
            editor.buffer.column(editor.config.tab_width) + 1,
            diagnostic_count,
            search_status
        );
        let status = format!(
            "{}{}{}",
            path,
            if editor.buffer.dirty() { "  [+]" } else { "" },
            if let Some(status) = self.services.workspace_status() {
                format!("  ·  {status}")
            } else if self.busy || self.tool_busy {
                "  ·  Working…".into()
            } else {
                String::new()
            }
        );

        let command = if editor.mode == Mode::Command {
            format!(
                "{}{}",
                if editor.searching { "/" } else { ":" },
                editor.command
            )
        } else if editor.help {
            "W/A/S/D move · I insert · V visual · U undo · Ctrl-R redo · :e path · :w · :q · Esc close help".into()
        } else {
            editor.message.clone()
        };

        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(self.theme.base)
            .child(
                div().absolute().top(px(0.)).left(px(0.)).size_full().child(
                    AnyView::from(self.wallpaper.clone())
                        .cached(StyleRefinement::default().size_full()),
                ),
            )
            .text_color(self.theme.text)
            .font_family(FONT_FAMILY)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, event: &MouseDownEvent, _, cx| {
                    if v.confirmation.is_none()
                        && v.services.panel.is_some()
                        && !v.popup_bounds.iter().any(|b| b.contains(&event.position))
                    {
                        v.dismiss_popup();
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|v, event: &MouseMoveEvent, window, cx| {
                if let Some(start) = v.title_drag {
                    if event.pressed_button != Some(MouseButton::Left) {
                        v.title_drag = None;
                    } else if (event.position.x - start.x).abs() > px(4.)
                        || (event.position.y - start.y).abs() > px(4.)
                    {
                        v.title_drag = None;
                        super::application::drag_window(window);
                    }
                }

                if v.resizing {
                    v.explorer.width = f32::from(event.position.x).clamp(140., 600.);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|v, _, _, _| {
                    v.resizing = false;
                    v.title_drag = None;
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|v, _, _, _| {
                    v.resizing = false;
                    v.title_drag = None;
                }),
            )
            .child(self.title_bar(title_height, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.))
                    .children(explorer)
                    .when(self.explorer.visible, |d| {
                        d.child(div().w(px(3.)).h_full().flex_shrink_0().on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|v, _, _, _| v.resizing = true),
                        ))
                    })
                    .child(self.editor_pane(cx)),
            )
            .children(self.manager_notice(cx))
            .child(
                div()
                    .h(px(self.line_height()))
                    .overflow_hidden()
                    .flex_shrink_0()
                    .px(px(12.))
                    .bg(self.theme.chrome)
                    .text_size(px(editor.config.font_size))
                    .line_height(px(self.line_height()))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_shrink_0()
                            .px(px(8.))
                            .text_color(self.theme.mode(editor.mode))
                            .child(format!("-- {} --", editor.mode.label())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .overflow_hidden()
                            .child(status),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .max_w(px(f32::from(window.viewport_size().width) * 0.55))
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .overflow_hidden()
                            .text_color(self.theme.secondary)
                            .child(location),
                    ),
            )
            .child(
                div()
                    .h(px(self.line_height()))
                    .overflow_hidden()
                    .flex_shrink_0()
                    .px(px(12.))
                    .text_size(px(editor.config.font_size))
                    .line_height(px(self.line_height()))
                    .bg(self.theme.chrome)
                    .text_color(if editor.error {
                        self.theme.error
                    } else {
                        self.theme.secondary
                    })
                    .when(editor.mode == Mode::Command, |d| {
                        let text = command.clone();
                        d.child(
                            canvas(
                                move |bounds, window, cx| {
                                    command_pre.update(cx, |view, cx| {
                                        view.prepare_command(bounds, text, window, cx)
                                    })
                                },
                                move |_, (), window, cx| {
                                    command_paint
                                        .update(cx, |view, cx| view.paint_command(window, cx))
                                },
                            )
                            .size_full(),
                        )
                    })
                    .when(editor.mode != Mode::Command, |d| d.child(command)),
            )
            .child(
                canvas(
                    move |_, window, cx| {
                        let draws = overlay.update(cx, |view, cx| view.popups(window, cx));

                        for (mut element, origin) in draws {
                            let viewport = window.viewport_size();
                            element.layout_as_root(
                                size(
                                    AvailableSpace::Definite(viewport.width),
                                    AvailableSpace::Definite(viewport.height),
                                ),
                                window,
                                cx,
                            );
                            window.defer_draw(element, origin, 20);
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .size_full()
                .top(px(0.))
                .left(px(0.)),
            )
    }
}

impl EntityInputHandler for EditorView {
    fn text_for_range(
        &mut self,
        r: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        if !self.input_enabled() {
            return None;
        }

        let (adjusted_range, text) = self.model.text_utf16(r);
        *adjusted = Some(adjusted_range);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        self.input_enabled().then(|| UTF16Selection {
            range: self.model.selected_utf16(),
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.model
            .marked
            .as_ref()
            .map(|r| self.model.to_utf16(r.start)..self.model.to_utf16(r.end))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.model.unmark();
        self.reconcile_editor_state(cx);
    }

    fn replace_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.input_enabled() {
            return;
        }

        let typed = self.typed_character.take();
        let inserts_at_cursor = r.as_ref().is_none_or(|r| {
            r.start == r.end && self.model.from_utf16(r.start) == self.model.editor.buffer.cursor
        });

        if inserts_at_cursor
            && self.model.marked.is_none()
            && self.model.editor.mode == Mode::Insert
            && let Some(c) = typed
            && text.len() == c.len_utf8()
            && text.starts_with(c)
        {
            #[cfg(feature = "perf")]
            self.services.note_completion_input(
                self.input_started
                    .take()
                    .unwrap_or_else(std::time::Instant::now),
            );
            if !self.services.commit_character(&mut self.model, c) {
                let token = self.services.pairing_token(&self.model);
                self.model.editor.type_character_with_context(c, token);
            }

            self.services.update(&self.model);
            self.services.typed_trigger(&self.model, c);
        } else {
            self.model.replace_input(r, text, false, None);
        }

        self.reconcile_editor_state(cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.input_enabled() {
            self.typed_character = None;
            self.dismiss_popup();
            self.model.replace_input(r, text, true, selected);
            self.reconcile_editor_state(cx);
        }
    }

    fn bounds_for_range(
        &mut self,
        r: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if self.model.editor.mode == Mode::Command {
            let line = self.command_line.as_ref()?;
            // The shaped command line starts with a one-byte prompt (colon or slash).
            let byte = 1 + self
                .model
                .editor
                .command
                .chars()
                .take(self.model.from_utf16(r.start))
                .map(char::len_utf8)
                .sum::<usize>();
            let x = (line.origin.x + line.line.x_for_index(byte))
                .clamp(line.bounds.left(), line.bounds.right());
            return Some(Bounds::new(
                point(x, line.origin.y),
                size(px(2.), px(self.line_height())),
            ));
        }

        let at = self.model.from_utf16(r.start);
        let row = self
            .cache
            .as_ref()?
            .lines
            .iter()
            .find(|row| at >= row.source.start && at <= row.source.end)?;
        let x = row.shape.x_for_index(row.source.byte_for_char(at));

        Some(Bounds::new(
            point(row.origin.x + x, row.origin.y),
            size(self.cell, px(self.line_height())),
        ))
    }

    fn character_index_for_point(
        &mut self,
        p: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        self.char_at(p).map(|at| self.model.to_utf16(at))
    }
}
