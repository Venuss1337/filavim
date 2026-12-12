//! GPUI integration point for input, documents, asynchronous services and presentation.
//!
//! `reconcile_editor_state` reconciles logical state with services; `request` dispatches effects;
//! `prepare` caches visible shaped rows and `paint` draws the editor. Worker wakes
//! are coalesced through a bounded async channel. Cursor animation is a sibling
//! entity, not another editing authority or a reason to reshape document text.
//!
//! Presentation is split by surface: `layout` composes the window from the title row
//! (`title_view`), the explorer (`sidebar_view`), panes (`pane_view`), the status island
//! and command capsule (`status_view`) and the empty state (`welcome_view`). Floating
//! surfaces live in `popup_view` and `dialog_view`; `overlays` routes their keys.
mod command_palette;
mod commands;
mod dialog_view;
mod explorer_view;
mod files;
mod git_view;
mod interaction;
mod layout;
mod navigation_view;
mod overlays;
mod pane_view;
mod popup_view;
mod project_state_view;
mod reference;
mod rendering;
mod replacement_view;
mod sidebar_view;
mod smoke;
mod snippet_view;
mod status_view;
mod terminal_view;
mod title_view;
mod welcome_view;

#[cfg(all(test, feature = "gpui-tests"))]
#[path = "integration_tests.rs"]
mod integration_tests;
#[path = "manager_view.rs"]
mod manager_ui;
#[path = "search_refresh.rs"]
mod search_refresh;

use super::{FONT_FAMILY, input, io, model::Model, theme::Theme, viewport::VisibleLine};
use crate::{
    editor::{Mode, Request},
    input::Action,
};
use files::FileLifecycle;
use gpui::{prelude::*, *};
use manager_ui::ManagerUi;
use overlays::PopupPresentation;
use rendering::TextViewport;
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
    TerminalQuit,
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

/// UI-thread owner of documents, focus, popups, viewport cache and service adapters.
/// Keep blocking work behind executor jobs or the existing service workers.
pub struct EditorView {
    pub model: super::documents::Documents,
    manager_ui: ManagerUi,
    terminal: terminal_view::TerminalDock,
    reference: Option<reference::ReferenceView>,
    pub(super) cursor: Entity<super::cursor_view::CursorView>,
    pub(super) toasts: Entity<super::toast_view::ToastView>,
    focus: FocusHandle,
    theme: Theme,
    wallpaper: Entity<super::wallpaper::Wallpaper>,

    viewport: TextViewport,
    parked_viewports: std::collections::BTreeMap<super::panes::PaneId, TextViewport>,
    split_bounds: std::collections::BTreeMap<u64, Bounds<Pixels>>,
    dragging_split: Option<(u64, super::panes::Axis)>,

    files: FileLifecycle,
    prompt: bool,
    dragging: bool,
    pub painted_frames: u64,

    confirmation: Option<Confirmation>,

    recovery: Option<crate::recovery::Recovery>,
    project_state: project_state_view::ProjectStateView,
    replacement: replacement_view::ReplacementView,
    navigation: navigation_view::NavigationView,
    snippet_request: u64,
    recovered_sources: std::collections::BTreeMap<u64, PathBuf>,

    search_key: Option<search_refresh::Key>,
    search_generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    search_task: Option<Task<()>>,

    popup: PopupPresentation,
    pub popup_frames: u64,

    services: super::services::Services,
    explorer: super::explorer::Explorer,
    _wake: crate::background::WakeGuard,

    destination: Option<NavigationTarget>,

    tool_busy: bool,
    settings_path: PathBuf,
    typed_character: Option<char>,
    #[cfg(feature = "perf")]
    input_started: Option<std::time::Instant>,
    completion_identity: Option<CompletionPosition>,

    resizing: bool,
    /// Where a title-row press started, until it becomes a platform window move.
    /// Windows needs none: the title row is a native caption area there.
    #[cfg(not(windows))]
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
            popup: PopupPresentation::new(),
            popup_frames: 0,
            manager_ui: ManagerUi::default(),
            terminal: Default::default(),
            reference: None,
            toasts,
            cursor,
            services: super::services::Services::new(root.clone()),
            explorer: super::explorer::Explorer::new(root),
            _wake: wake,
            destination: None,
            tool_busy: false,
            settings_path: crate::config::Config::path(),
            typed_character: None,
            #[cfg(feature = "perf")]
            input_started: None,
            completion_identity: None,
            resizing: false,
            #[cfg(not(windows))]
            title_drag: None,
            explorer_scroll: UniformListScrollHandle::new(),
            model: super::documents::Documents::new(model),
            theme,
            wallpaper,
            focus,
            viewport: TextViewport::new(),
            parked_viewports: Default::default(),
            split_bounds: Default::default(),
            dragging_split: None,
            files: Default::default(),
            prompt: false,
            dragging: false,
            painted_frames: 0,
            confirmation: None,
            recovery: if cfg!(test) {
                None
            } else {
                Some(crate::recovery::Recovery::new(
                    crate::config::Config::path().with_file_name("recovery"),
                ))
            },
            project_state: Default::default(),
            replacement: Default::default(),
            navigation: Default::default(),
            snippet_request: 0,
            recovered_sources: Default::default(),
            search_key: None,
            search_generation: Default::default(),
            search_task: None,
        }
    }

    fn poll_workers(&mut self, cx: &mut Context<Self>) {
        self.services.file_busy = self.workspace_file_busy();
        let services_changed = self.services.poll(&mut self.model);
        let explorer_changed = self.explorer.poll();

        if self.services.workspace_changed {
            self.services.workspace_changed = false;
            for (from, to) in self.services.renamed_paths.drain(..) {
                self.explorer.rename_path(&from, &to);
            }
            self.explorer
                .refresh(self.model.editor.config.navigation.clone());
        }

        self.workspace_confirmation(cx);
        self.service_notifications(cx);
        self.poll_recovery(cx);
        if explorer_changed && self.explorer.focused && !self.explorer.rows.is_empty() {
            self.explorer_scroll
                .scroll_to_item(self.explorer.selected, ScrollStrategy::Top);
        }

        if services_changed || explorer_changed {
            self.reconcile_editor_state(cx);
        }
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

    /// Reconcile after input or an applied result; completion follows logical identity.
    fn reconcile_editor_state(&mut self, cx: &mut Context<Self>) {
        self.services.file_busy = self.workspace_file_busy();
        self.workspace_confirmation(cx);
        self.refresh_search(cx);

        self.synchronize_recovery();
        self.poll_recovery(cx);

        self.apply_pending_navigation();

        self.viewport.follow_cursor = true;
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
}
