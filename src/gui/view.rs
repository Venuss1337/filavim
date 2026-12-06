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
use rendering::{CommandLine, TextViewport};
mod files;
mod layout;
mod rendering;
#[path = "search_refresh.rs"]
mod search_refresh;
use files::FileLifecycle;
mod overlays;
use overlays::PopupPresentation;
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

    viewport: TextViewport,
    command_line: Option<CommandLine>,

    files: FileLifecycle,
    prompt: bool,
    dragging: bool,
    // Wheel events can move less than one row or column. Carry the remainder to the next event.
    scroll_y: f32,
    scroll_x: f32,

    pub painted_frames: u64,

    confirmation: Option<Confirmation>,

    recovery: Option<crate::recovery::Recovery>,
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
            popup: PopupPresentation::new(),
            popup_frames: 0,
            manager_ui: ManagerUi::default(),
            toasts,
            cursor,
            services: super::services::Services::new(root.clone()),
            explorer: super::explorer::Explorer::new(root),
            _wake: wake,
            destination: None,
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
            viewport: TextViewport::new(),
            command_line: None,
            files: Default::default(),
            prompt: false,
            dragging: false,
            scroll_y: 0.,
            scroll_x: 0.,
            painted_frames: 0,
            confirmation: None,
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

    fn input_enabled(&self) -> bool {
        !self.services.workspace_executing()
            && !self.explorer.focused
            && !self.manager_ui.open
            && !self.prompt
            && !self.files.quitting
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
                            v.viewport.cache = None;
                            v.command_line = None;
                            v.wallpaper.update(cx, |wallpaper, cx| {
                                wallpaper.configure(&config, v.theme, false, cx)
                            });
                        }

                        if !keeps_language_services {
                            v.viewport.cache = None;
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

        if self.files.has_pending_job() && matches!(name, "q!" | "bd!") {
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
                self.viewport.cache = None;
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
                    self.files.reload = Some(ReloadTarget {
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

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.services.file_busy = self.workspace_file_busy();

        if self.services.workspace_executing()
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
        self.scroll_x -= x / f32::from(self.viewport.cell).max(1.);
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
            self.viewport.follow_cursor = false;
            cx.notify();
        }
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
        self.platform_range_bounds(r)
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
