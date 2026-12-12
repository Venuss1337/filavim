//! Dock and focus for interactive terminals. No child entity exists until requested.

mod screen;

use super::*;
use crate::{
    gui::{
        design::{self, ButtonKind, Metrics, radius, space},
        icons,
    },
    terminal::{Frame, Session, ShellRequest, Size as GridSize, Status},
};

use alacritty_terminal::term::TermMode;
use std::time::Duration;

const SESSION_LIMIT: usize = 6;
const INITIAL_HEIGHT: f32 = 250.;

#[derive(Default)]
pub(super) struct TerminalDock {
    view: Option<Entity<TerminalView>>,
    visible: bool,
    expanded: bool,
    height: Option<f32>,
    grip: Option<(Pixels, f32)>,
}

struct Tab {
    id: u64,
    label: String,
    directory: PathBuf,
    session: Session,
    requested_size: GridSize,
}

pub(super) struct TerminalView {
    editor: WeakEntity<EditorView>,
    focus: FocusHandle,
    tabs: Vec<Tab>,
    selected: usize,
    next_id: u64,
    closing: Vec<async_channel::Receiver<()>>,
    confirm: Option<u64>,
    choose_shell: bool,
    frame: Option<Frame>,
    metrics: Metrics,
    theme: Theme,
    /// Mirrors [`TerminalDock::expanded`] for the header's expand/restore glyph.
    expanded: bool,
    message: Option<String>,
    grid: screen::Geometry,
    dragging: bool,
    marked: Option<String>,
}

impl EditorView {
    pub(super) fn terminal_command(
        &mut self,
        name: &str,
        arg: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match name {
            "Terminal" | "terminal" => {
                if self.terminal.visible {
                    self.hide_terminal(window, cx);
                } else {
                    self.open_terminal(false, "", window, cx);
                }
            }
            "TerminalNew" => self.open_terminal(true, arg, window, cx),
            "TerminalFocus" => self.open_terminal(false, "", window, cx),
            "TerminalNext" => {
                if let Some(view) = &self.terminal.view
                    && !view.read(cx).tabs.is_empty()
                {
                    self.terminal.visible = true;
                    view.update(cx, |view, cx| view.cycle(window, cx));
                }
            }
            "TerminalClose" => {
                if let Some(view) = &self.terminal.view {
                    self.terminal.visible = true;
                    view.update(cx, |view, cx| view.request_close(window, cx));
                }
            }
            "TerminalExpand" => {
                if self.terminal.visible {
                    self.set_terminal_expanded(!self.terminal.expanded, cx);
                }
            }
            "TerminalRename" => {
                if let (false, Some(view)) = (arg.is_empty(), &self.terminal.view) {
                    view.update(cx, |view, cx| {
                        if let Some(tab) = view.tabs.get_mut(view.selected) {
                            tab.label =
                                arg.chars().filter(|ch| !ch.is_control()).take(32).collect();
                            cx.notify();
                        }
                    });
                } else if arg.is_empty() {
                    self.model
                        .editor
                        .notify("Use :TerminalRename followed by a name", true);
                }
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    fn open_terminal(
        &mut self,
        create: bool,
        shell: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.files.quitting || self.confirmation.is_some() {
            return;
        }

        self.dismiss_popup();
        self.explorer.focused = false;
        let editor = cx.weak_entity();
        let metrics = self.metrics();
        let theme = self.theme;
        let expanded = self.terminal.expanded;
        let view = self.terminal.view.get_or_insert_with(|| {
            cx.new(|cx| TerminalView {
                editor,
                focus: cx.focus_handle(),
                tabs: Vec::new(),
                selected: 0,
                next_id: 0,
                closing: Vec::new(),
                confirm: None,
                choose_shell: false,
                frame: None,
                metrics,
                theme,
                expanded,
                message: None,
                grid: Default::default(),
                dragging: false,
                marked: None,
            })
        });
        let config = self.model.editor.config.terminal.clone();
        let workspace = &self.services.root;
        let directory = self
            .model
            .editor
            .buffer
            .path
            .as_deref()
            .filter(|path| crate::lsp::workspace::relative_path(path, workspace).is_none())
            .and_then(std::path::Path::parent)
            .filter(|path| !path.as_os_str().is_empty())
            .map_or_else(|| workspace.clone(), std::path::Path::to_path_buf);
        let request = ShellRequest {
            config,
            directory,
            choice: shell.into(),
        };

        self.terminal.visible = true;
        view.update(cx, |view, cx| {
            if create || view.tabs.is_empty() {
                view.open(request, cx);
            }
            window.focus(&view.focus);
        });
    }

    fn hide_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.terminal.visible = false;
        self.terminal.grip = None;
        window.focus(&self.focus);
        cx.notify();
    }

    pub(super) fn terminal_dock(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement> {
        let view = self
            .terminal
            .view
            .as_ref()
            .filter(|_| self.terminal.visible)?;
        let maximum = (f32::from(window.viewport_size().height) - 190.).max(60.);
        let height = if self.terminal.expanded {
            maximum
        } else {
            self.terminal
                .height
                .unwrap_or(INITIAL_HEIGHT)
                .clamp(60., maximum)
        };
        let color = self.theme.accent.opacity(0.55);
        let grip = div()
            .id("terminal-divider")
            .group("terminal-divider")
            .w_full()
            .h(px(design::GAP))
            .flex()
            .items_center()
            .justify_center()
            .cursor(CursorStyle::ResizeUpDown)
            .child(
                div()
                    .w(px(32.))
                    .h(px(2.))
                    .rounded(px(1.))
                    .when(self.terminal.grip.is_some(), |line| line.bg(color))
                    .group_hover("terminal-divider", move |line| line.bg(color)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |editor, event: &MouseDownEvent, _, cx| {
                    editor.terminal.grip = Some((event.position.y, height));
                    cx.stop_propagation();
                    cx.notify();
                }),
            );

        Some(
            div()
                .w_full()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .px(px(design::GAP))
                .child(grip)
                .child(
                    AnyView::from(view.clone())
                        .cached(StyleRefinement::default().h(px(height)).w_full()),
                ),
        )
    }

    pub(super) fn drag_terminal(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some((origin, start)) = self.terminal.grip else {
            return;
        };
        if event.pressed_button == Some(MouseButton::Left) {
            self.set_terminal_expanded(false, cx);
            self.terminal.height = Some(start + f32::from(origin - event.position.y));
            cx.notify();
        } else {
            self.terminal.grip = None;
        }
    }

    /// The dock owns the expanded state; the view only mirrors it for its glyph.
    fn set_terminal_expanded(&mut self, expanded: bool, cx: &mut Context<Self>) {
        if self.terminal.expanded == expanded {
            return;
        }

        self.terminal.expanded = expanded;
        if let Some(view) = &self.terminal.view {
            view.update(cx, |view, cx| {
                view.expanded = expanded;
                cx.notify();
            });
        }
    }

    pub(super) fn stop_terminal_drag(&mut self) {
        self.terminal.grip = None;
    }

    pub(super) fn terminal_focused(&self, window: &Window, cx: &App) -> bool {
        self.terminal.visible
            && self
                .terminal
                .view
                .as_ref()
                .is_some_and(|view| view.read(cx).focus.is_focused(window))
    }

    pub(super) fn terminal_live_count(&self, cx: &App) -> usize {
        self.terminal.view.as_ref().map_or(0, |view| {
            view.read(cx)
                .tabs
                .iter()
                .filter(|tab| tab.session.status().live())
                .count()
        })
    }

    pub(super) fn terminal_shutdown(
        &self,
        cx: &mut Context<Self>,
    ) -> Vec<async_channel::Receiver<()>> {
        self.terminal.view.as_ref().map_or_else(Vec::new, |view| {
            view.update(cx, |view, cx| {
                view.closing
                    .extend(view.tabs.drain(..).map(|tab| tab.session.close()));
                view.frame = None;
                cx.notify();
                std::mem::take(&mut view.closing)
            })
        })
    }

    pub(super) fn configure_terminal(&self, cx: &mut Context<Self>) {
        if let Some(view) = &self.terminal.view {
            view.update(cx, |view, cx| {
                view.theme = self.theme;
                view.metrics = self.metrics();
                cx.notify();
            });
        }
    }

    #[cfg(windows)]
    pub(in crate::gui) fn smoke_terminal_text(&self, cx: &App) -> Option<String> {
        let view = self.terminal.view.as_ref()?.read(cx);
        let frame = view.tabs.get(view.selected)?.session.frame()?;
        let mut text = String::new();
        let mut row = 0;
        for cell in frame.cells {
            while row < cell.row {
                row += 1;
                text.push('\n');
            }
            text.push(cell.symbol);
        }
        Some(text)
    }

    #[cfg(windows)]
    pub(in crate::gui) fn smoke_terminal_key(
        &self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = &self.terminal.view {
            view.update(cx, |terminal, cx| terminal.key(event, window, cx));
        }
    }

    #[cfg(windows)]
    pub(in crate::gui) fn smoke_terminal_type(
        &self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = &self.terminal.view {
            view.update(cx, |terminal, cx| {
                terminal.replace_text_in_range(None, text, window, cx)
            });
        }
    }
}

impl TerminalView {
    fn open(&mut self, request: ShellRequest, cx: &mut Context<Self>) {
        self.closing.retain(|closed| !closed.is_closed());
        if self.tabs.len() + self.closing.len() >= SESSION_LIMIT {
            self.message = Some(format!(
                "Up to {SESSION_LIMIT} terminals can be open at once"
            ));
            cx.notify();
            return;
        }
        // The configured choice is the default shell; name both the same way.
        let label = match request.choice.as_str() {
            "" | "configured" => "Shell",
            choice => choice,
        };
        self.next_id += 1;
        let id = self.next_id;
        let label = format!("{label} {id}");
        let directory = request.directory.clone();
        let size = self.grid.size;
        let (session, updates) = match Session::open(request, size) {
            Ok(session) => session,
            Err(error) => {
                self.message = Some(format!("Could not open terminal: {error:#}"));
                cx.notify();
                return;
            }
        };
        self.tabs.push(Tab {
            id,
            label,
            directory,
            session,
            requested_size: size,
        });
        self.select(self.tabs.len() - 1, cx);

        // A capacity-one wake and one scheduled publication allow the PTY to drain
        // continuously without repainting the editor or retaining every output chunk.
        let executor = cx.background_executor().clone();
        cx.spawn(async move |view, cx| {
            while updates.recv().await.is_ok() {
                executor.timer(Duration::from_millis(16)).await;
                while updates.try_recv().is_ok() {}
                if view
                    .update(cx, |view, cx| {
                        let active = view.tabs.get(view.selected).is_some_and(|tab| tab.id == id);
                        if active {
                            view.refresh(cx);
                        }
                        view.tabs.iter().any(|tab| tab.id == id)
                    })
                    .ok()
                    != Some(true)
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if let Some(frame) = self
            .tabs
            .get(self.selected)
            .and_then(|tab| tab.session.frame())
        {
            self.frame = Some(frame);
        }
        cx.notify();
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = index;
        self.confirm = None;
        self.choose_shell = false;
        self.frame = None;
        self.marked = None;
        self.message = None;
        self.refresh(cx);
    }

    fn cycle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.tabs.is_empty() {
            self.select((self.selected + 1) % self.tabs.len(), cx);
            window.focus(&self.focus);
        }
    }

    fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(self.selected) {
            let id = tab.id;
            if tab.session.status().live() {
                self.confirm = Some(id);
                window.focus(&self.focus);
            } else {
                self.close_tab(id, cx);
            }
            cx.notify();
        }
    }

    fn close_tab(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(index) = self.tabs.iter().position(|tab| tab.id == id) {
            let tab = self.tabs.remove(index);
            self.closing.push(tab.session.close());
            let next = if index < self.selected {
                self.selected - 1
            } else {
                self.selected
            };
            self.select(next.min(self.tabs.len().saturating_sub(1)), cx);
        }
    }

    /// A tab's close control shows the session first, so any confirmation
    /// refers to the output the user is looking at.
    fn close_from_tab(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.tabs.iter().position(|tab| tab.id == id) {
            if index != self.selected {
                self.select(index, cx);
            }
            self.request_close(window, cx);
        }
    }

    fn request_editor(&self, name: &str, arg: &str, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.editor.clone();
        let name = name.to_owned();
        let arg = arg.to_owned();
        // Buttons and keyboard handlers belong to the child. Defer changes that also
        // reconfigure the child so its parent can update without recursive entity borrows.
        window.defer(cx, move |window, cx| {
            let _ = editor.update(cx, |editor, cx| {
                if name == "editor-focus" {
                    window.focus(&editor.focus);
                } else {
                    editor.terminal_command(&name, &arg, window, cx);
                }
            });
        });
    }

    fn write(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if let Some(tab) = self
            .tabs
            .get(self.selected)
            .filter(|tab| tab.session.status().live())
        {
            self.message = tab
                .session
                .write(bytes)
                .err()
                .map(|error| error.to_string());
            tab.session.scroll_to_bottom();
            self.refresh(cx);
        }
    }

    fn scroll(&mut self, amount: i32, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(self.selected) {
            tab.session.scroll(amount);
            self.refresh(cx);
        }
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let modifiers = key.modifiers;

        if modifiers.control && modifiers.shift && key.key == "e" {
            self.marked = None;
            self.request_editor("editor-focus", "", window, cx);
        } else if let Some(id) = self.confirm {
            match key.key.as_str() {
                "enter" => self.close_tab(id, cx),
                "escape" => self.confirm = None,
                _ => {}
            }
            cx.notify();
        } else if (modifiers.control && modifiers.shift || modifiers.platform) && key.key == "c" {
            if let Some(text) = self
                .tabs
                .get(self.selected)
                .and_then(|tab| tab.session.copy_selection())
            {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        } else if (modifiers.control && modifiers.shift || modifiers.platform) && key.key == "v" {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                let bracketed = self
                    .frame
                    .as_ref()
                    .is_some_and(|frame| frame.mode.contains(TermMode::BRACKETED_PASTE));
                self.write(screen::paste(&text, bracketed), cx);
            }
        } else if modifiers.shift && matches!(key.key.as_str(), "pageup" | "pagedown") {
            let lines = i32::from(self.grid.size.rows).saturating_sub(1).max(1);
            self.scroll(if key.key == "pageup" { lines } else { -lines }, cx);
        } else if self.marked.is_some() {
            // Let the IME handle navigation and Escape while composing.
            return;
        } else {
            let mode = self
                .frame
                .as_ref()
                .map_or(TermMode::empty(), |frame| frame.mode);
            if let Some(bytes) = screen::encode_key(key, mode) {
                self.write(bytes, cx);
            } else {
                // Leave printable input to GPUI's text handler. On Windows,
                // stopping propagation would also suppress TranslateMessage.
                return;
            }
        }
        cx.stop_propagation();
        window.prevent_default();
    }

    fn select_cell(&mut self, point: Point<Pixels>, extend: bool, cx: &mut Context<Self>) {
        if let (Some(tab), Some((row, column, right))) =
            (self.tabs.get(self.selected), self.grid.cell_at(point))
        {
            tab.session.select(row, column, right, extend);
            self.refresh(cx);
        }
    }

    /// A text button that keeps keyboard focus in the terminal.
    fn button(
        &self,
        id: &'static str,
        text: &'static str,
        kind: ButtonKind,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        design::button(&self.theme, id, text, kind, false, self.metrics).on_mouse_down(
            MouseButton::Left,
            cx.listener(|view, _, window, _| {
                window.focus(&view.focus);
            }),
        )
    }

    /// A header icon control; `pressed` marks a panel it has opened.
    fn control(
        &self,
        id: &'static str,
        glyph: char,
        pressed: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let tint = self.theme.hover.alpha(self.theme.hover.a * 2.);
        design::icon_button(&self.theme, id, glyph, self.metrics)
            .when(pressed, |control| control.bg(tint))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, window, _| {
                    window.focus(&view.focus);
                }),
            )
    }

    /// The explorer header's grammar: title, session tabs, the active session's
    /// directory or status, then quiet icon controls.
    fn header(&self, focused: bool, cx: &Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let metrics = self.metrics;
        let resize = if self.expanded {
            icons::SCREEN_NORMAL
        } else {
            icons::SCREEN_FULL
        };

        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(px(metrics.row + space::MD))
            .pl(px(space::MD + 2.))
            .pr(px(space::XS))
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_shrink_0()
                    .mr(px(space::MD))
                    .text_size(px(metrics.small))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if focused { theme.accent } else { theme.muted })
                    .child("TERMINAL"),
            )
            .child(
                div()
                    .id("terminal-tabs")
                    .flex()
                    .flex_shrink()
                    .min_w_0()
                    .items_center()
                    .gap(px(space::XXS))
                    .overflow_x_scroll()
                    .children(
                        self.tabs
                            .iter()
                            .enumerate()
                            .map(|(index, tab)| self.tab(index, tab, cx)),
                    ),
            )
            .child(self.summary())
            .child(
                self.control("terminal-new", icons::ADD, false, cx)
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.request_editor("TerminalNew", "", window, cx);
                    })),
            )
            .child(
                self.control(
                    "terminal-shells",
                    icons::CHEVRON_DOWN,
                    self.choose_shell,
                    cx,
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    view.choose_shell = !view.choose_shell;
                    view.confirm = None;
                    cx.notify();
                })),
            )
            .child(
                self.control("terminal-expand", resize, false, cx)
                    .ml(px(space::SM))
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.request_editor("TerminalExpand", "", window, cx);
                    })),
            )
            .child(
                self.control("terminal-hide", icons::CLOSE, false, cx)
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.request_editor("Terminal", "", window, cx);
                    })),
            )
    }

    /// A session tab in the document tabs' grammar: quiet until hovered, the active
    /// one filled and underlined. Sessions whose shell has exited recede.
    fn tab(&self, index: usize, tab: &Tab, cx: &Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let metrics = self.metrics;
        let id = tab.id;
        let active = index == self.selected;
        let live = tab.session.status().live();
        let group = SharedString::from(format!("terminal-tab-{id}"));
        let (hover, bright) = (theme.hover, theme.text);
        let text = match (active, live) {
            (true, true) => theme.text,
            (false, false) => theme.muted,
            _ => theme.secondary,
        };

        div()
            .id(("terminal-tab", id))
            .group(group.clone())
            .relative()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(space::XS))
            .h(px(metrics.row))
            .max_w(px(180.))
            .pl(px(space::MD))
            .pr(px(space::XXS))
            .rounded(px(radius::SM + 1.))
            .text_size(px(metrics.small + 0.5))
            .text_color(text)
            .cursor_pointer()
            .map(|element| {
                if active {
                    element.bg(hover)
                } else {
                    element.hover(move |style| style.bg(hover).text_color(bright))
                }
            })
            .child(div().min_w_0().truncate().child(tab.label.clone()))
            .child(self.tab_close(id, active, group, cx))
            .when(active, |element| {
                element.child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left(px(space::MD))
                        .right(px(space::MD))
                        .h(px(2.))
                        .rounded(px(1.))
                        .bg(theme.accent),
                )
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _, window, cx| {
                    view.select(index, cx);
                    window.focus(&view.focus);
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |view, _, window, cx| {
                    cx.stop_propagation();
                    view.close_from_tab(id, window, cx);
                }),
            )
    }

    /// Follows the document tabs: shown on the active tab, revealed on hover elsewhere.
    fn tab_close(
        &self,
        id: u64,
        active: bool,
        group: SharedString,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let side = self.metrics.icon + 2.;
        let tint = theme.hover.alpha(theme.hover.a * 2.);

        div()
            .id(("terminal-tab-close", id))
            .flex_shrink_0()
            .w(px(side))
            .h(px(side))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(radius::SM))
            .hover(move |style| style.bg(tint))
            .when(!active, |button| {
                button
                    .invisible()
                    .group_hover(group, |style| style.visible())
            })
            .child(design::icon(
                icons::CLOSE,
                self.metrics.icon - 4.,
                theme.secondary,
            ))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _, window, cx| {
                    cx.stop_propagation();
                    view.close_from_tab(id, window, cx);
                }),
            )
    }

    /// The active session's starting directory, or its status when that matters more.
    fn summary(&self) -> impl IntoElement {
        let theme = self.theme;
        let (text, color) = match (&self.message, self.tabs.get(self.selected)) {
            (Some(message), _) => (message.clone(), theme.warning),
            (None, Some(tab)) => match tab.session.status() {
                Status::Starting => ("Starting shell…".into(), theme.muted),
                Status::Running => (crate::paths::display_path(&tab.directory), theme.muted),
                Status::Exited(status) => (status, theme.secondary),
                Status::Failed(status) => (status, theme.error),
            },
            (None, None) => (String::new(), theme.muted),
        };

        div()
            .flex()
            .flex_1()
            .min_w_0()
            .justify_end()
            .mx(px(space::MD))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(self.metrics.small))
                    .text_color(color)
                    .child(text),
            )
    }

    /// Decisions requested from the header or a command: confirming that a live
    /// shell may close, or choosing which shell to start.
    fn strip(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let theme = self.theme;
        let metrics = self.metrics;
        if let Some(id) = self.confirm {
            let label = self
                .tabs
                .iter()
                .find(|tab| tab.id == id)
                .map_or("this shell", |tab| tab.label.as_str());
            let message = div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(metrics.small + 0.5))
                .child(format!("Close {label}? Processes attached to it will end."));
            let close = self
                .button("terminal-confirm", "Close shell", ButtonKind::Danger, cx)
                .on_click(cx.listener(move |view, _, _, cx| view.close_tab(id, cx)));
            let cancel = self
                .button("terminal-cancel", "Cancel", ButtonKind::Secondary, cx)
                .on_click(cx.listener(|view, _, _, cx| {
                    view.confirm = None;
                    cx.notify();
                }));

            return Some(
                div()
                    .flex_shrink_0()
                    .px(px(space::SM))
                    .pt(px(space::SM))
                    .pb(px(space::XS))
                    .child(
                        design::callout(icons::WARNING, theme.warning, metrics)
                            .child(message)
                            .child(close)
                            .child(cancel),
                    )
                    .into_any_element(),
            );
        }

        if !self.choose_shell {
            return None;
        }

        let choices: &[(&str, &str, &str)] = if cfg!(windows) {
            &[
                ("default-shell", "Default", "configured"),
                ("pwsh", "PowerShell", "pwsh"),
                ("powershell", "Windows PowerShell", "powershell"),
                ("cmd", "Command Prompt", "cmd"),
            ]
        } else {
            &[
                ("default-shell", "Default", "configured"),
                ("shell", "System shell", "shell"),
            ]
        };
        Some(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(space::SM))
                .pl(px(space::MD + 2.))
                .pr(px(space::SM))
                .py(px(space::SM))
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .flex_shrink_0()
                        .mr(px(space::XS))
                        .text_size(px(metrics.small))
                        .text_color(theme.muted)
                        .child("New shell"),
                )
                .children(choices.iter().map(|&(id, label, shell)| {
                    self.button(id, label, ButtonKind::Secondary, cx)
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.request_editor("TerminalNew", shell, window, cx);
                        }))
                }))
                .into_any_element(),
        )
    }

    /// Shown over the grid once every session has closed, as the explorer does when
    /// it has nothing to list.
    fn empty_state(&self) -> Option<impl IntoElement> {
        if !self.tabs.is_empty() {
            return None;
        }

        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(space::SM))
                .text_color(self.theme.muted)
                .child(design::icon(
                    icons::TERMINAL,
                    self.metrics.icon + 4.,
                    self.theme.faint,
                ))
                .child("No open shells"),
        )
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let prepare = cx.entity();
        let paint = cx.entity();
        let focused = self.focus.is_focused(window);
        let frame = canvas(
            move |bounds, window, cx| {
                prepare.update(cx, |view, _| view.prepare_grid(bounds, window))
            },
            move |bounds, (), window, cx| {
                let focus = paint.read(cx).focus.clone();
                window.handle_input(&focus, ElementInputHandler::new(bounds, paint.clone()), cx);
                paint.update(cx, |view, cx| view.paint_grid(window, cx));
            },
        )
        .size_full();

        // Shell output is content like code, so the dock shares the editor's glass;
        // the raised material belongs to floating surfaces.
        design::island(&self.theme, self.theme.editor)
            .size_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .when(focused, |v| v.border_color(self.theme.accent.opacity(0.45)))
            .on_key_down(cx.listener(Self::key))
            .child(self.header(focused, cx))
            .children(self.strip(cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .cursor(CursorStyle::IBeam)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, event: &MouseDownEvent, window, cx| {
                            window.focus(&view.focus);
                            view.dragging = true;
                            view.select_cell(event.position, event.modifiers.shift, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, _, cx| {
                        if view.dragging && event.pressed_button == Some(MouseButton::Left) {
                            view.select_cell(event.position, true, cx);
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|view, _, _, _| view.dragging = false),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|view, _, _, _| view.dragging = false),
                    )
                    .on_scroll_wheel(cx.listener(|view, event: &ScrollWheelEvent, _, cx| {
                        let delta = event.delta.pixel_delta(view.grid.cell_height);
                        let lines = (f32::from(delta.y) / f32::from(view.grid.cell_height)).round();
                        view.scroll(lines as i32, cx);
                        cx.stop_propagation();
                    }))
                    .child(frame)
                    .children(self.empty_state()),
            )
    }
}

impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        self.marked.as_ref().map(|text| {
            *adjusted = Some(0..text.encode_utf16().count());
            text.clone()
        })
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self
            .marked
            .as_deref()
            .map_or(0, |text| text.encode_utf16().count());
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked
            .as_deref()
            .map(|text| 0..text.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.confirm.is_none() && self.focus.is_focused(window) {
            self.marked = None;
            if text.len() <= 64 * 1024 {
                self.write(text.as_bytes().to_vec(), cx);
            }
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.confirm.is_none() {
            self.marked = Some(text.chars().take(256).collect());
            cx.notify();
        }
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        self.frame
            .as_ref()?
            .cursor
            .map(|(row, col, _)| self.grid.cell_bounds(row, col))
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}
