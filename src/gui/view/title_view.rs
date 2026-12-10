//! Title row: project switcher, document tabs, the command pill and window controls.
//!
//! On Windows the empty part of the row and the caption buttons are platform control
//! areas, so dragging, snapping, double-click maximize and caption buttons behave
//! natively; the close button still asks `EditorView::close` through the window's
//! should-close callback. Other platforms start a platform move after a short drag.
use super::*;
use crate::gui::{
    design::{self, GAP, Metrics, radius, space},
    icons::{self, Tone},
    project_state::RecentKind,
};

/// Room for the macOS traffic lights drawn over the transparent title bar.
const CAPTION_INSET: f32 = if cfg!(target_os = "macos") { 72. } else { 0. };

/// Windows caption buttons follow the platform's 46-pixel convention.
#[cfg(not(target_os = "macos"))]
const CAPTION_WIDTH: f32 = 46.;

/// Below this window width the command pill shows only its icon.
const COMPACT_WIDTH: f32 = 760.;

impl EditorView {
    pub(super) fn title_row(
        &self,
        metrics: Metrics,
        sidebar_width: f32,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let controls = self.window_controls(metrics, window, cx);
        let compact = f32::from(window.viewport_size().width) < COMPACT_WIDTH;
        let switcher_width = self
            .explorer
            .visible
            .then_some(sidebar_width - CAPTION_INSET);

        div()
            .id("title-bar")
            .flex()
            .items_center()
            .flex_shrink_0()
            .h(px(metrics.title_bar))
            .pl(px(GAP + CAPTION_INSET))
            .when(controls.is_none(), |row| row.pr(px(GAP)))
            .gap(px(GAP))
            .child(self.project_switcher(metrics, switcher_width, cx))
            .child(
                div()
                    .id("document-tabs")
                    .flex()
                    .items_center()
                    .gap(px(space::XS))
                    .flex_shrink()
                    .min_w(px(0.))
                    .overflow_x_scroll()
                    .children(
                        self.model
                            .order
                            .iter()
                            .map(|id| self.document_tab(*id, metrics, cx)),
                    )
                    .child(
                        design::icon_button(&self.theme, "new-document", icons::ADD, metrics)
                            .on_click(cx.listener(|v, _, window, cx| {
                                v.focus(window, cx);
                                v.command("new".into(), window, cx);
                            })),
                    ),
            )
            .child(self.title_drag_region(cx))
            .child(self.command_pill(metrics, compact, cx))
            .children(controls)
    }

    /// Current project; opens recent projects, or the folder prompt when there are none.
    fn project_switcher(
        &self,
        metrics: Metrics,
        width: Option<f32>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let root = &self.services.root;
        let name = root.file_name().map_or_else(
            || crate::paths::display_path(root),
            |name| name.to_string_lossy().into_owned(),
        );
        let hover = self.theme.hover;

        div()
            .id("project-switcher")
            .flex_shrink_0()
            .h(px(metrics.title_bar - 2. * space::SM))
            .map(|switcher| match width {
                Some(width) => switcher.w(px(width.max(48.))),
                None => switcher.max_w(px(240.)),
            })
            .flex()
            .items_center()
            .gap(px(space::SM))
            .pl(px(space::XS))
            .pr(px(space::SM))
            .rounded(px(radius::MD))
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .child(brand_mark(&self.theme, metrics))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(name),
            )
            .child(design::icon(
                icons::CHEVRON_DOWN,
                metrics.icon - 3.,
                self.theme.muted,
            ))
            .on_click(cx.listener(|v, _, window, cx| {
                v.close_reference(window, cx);
                if v.has_recents(RecentKind::Project) {
                    v.show_recents(RecentKind::Project, String::new(), cx);
                } else {
                    v.project_picker(cx);
                }
            }))
    }

    fn document_tab(&self, id: u64, metrics: Metrics, cx: &Context<Self>) -> AnyElement {
        let editor = self.model.get(id).expect("live document");
        let active = id == self.model.id();
        let dirty = editor.buffer.dirty();
        let path = editor.buffer.path.as_deref();
        let label = path.and_then(|path| path.file_name()).map_or_else(
            || "Untitled".into(),
            |name| name.to_string_lossy().into_owned(),
        );
        let (glyph, tone) = path.map_or((icons::FILE, Tone::Muted), icons::file);
        let group = SharedString::from(format!("tab-{id}"));
        let theme = self.theme;
        let (hover, text) = (theme.hover, theme.text);
        let tint = tone.color(&theme);

        div()
            .id(("tab", id))
            .group(group.clone())
            .relative()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(space::SM))
            .h(px(metrics.title_bar - 2. * space::SM))
            .min_w(px(92.))
            .max_w(px(220.))
            .pl(px(space::MD + 2.))
            .pr(px(space::XS))
            .rounded(px(radius::MD))
            .border_1()
            .cursor_pointer()
            .map(|tab| {
                if active {
                    tab.bg(theme.editor)
                        .border_color(theme.edge)
                        .text_color(theme.text)
                        .shadow(vec![BoxShadow {
                            color: theme.shadow.opacity(0.4),
                            offset: point(px(0.), px(1.)),
                            blur_radius: px(4.),
                            spread_radius: px(0.),
                        }])
                } else {
                    tab.border_color(transparent_black())
                        .text_color(theme.secondary)
                        .hover(move |style| style.bg(hover).text_color(text))
                }
            })
            .child(design::icon(
                glyph,
                metrics.icon - 1.,
                if active { tint } else { tint.opacity(0.7) },
            ))
            .child(div().flex_1().min_w_0().truncate().child(label))
            .child(self.tab_close(id, active, dirty, group, metrics, cx))
            .when(active, |tab| {
                tab.child(
                    div()
                        .absolute()
                        .bottom(px(-1.))
                        .left(px(space::MD))
                        .right(px(space::MD))
                        .h(px(2.))
                        .rounded(px(1.))
                        .bg(theme.accent),
                )
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, _, window, cx| {
                    v.model.switch(id);
                    v.explorer.focused = false;
                    v.close_reference(window, cx);
                    v.reconcile_editor_state(cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |v, _, window, cx| {
                    cx.stop_propagation();
                    v.close_document(id, window, cx);
                }),
            )
            .into_any_element()
    }

    /// Close button that shares its slot with the unsaved-changes dot. Inactive or
    /// unsaved tabs reveal it on hover; hidden buttons register no mouse listeners.
    fn tab_close(
        &self,
        id: u64,
        active: bool,
        dirty: bool,
        group: SharedString,
        metrics: Metrics,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let side = metrics.icon + 4.;
        let tint = self.theme.hover.alpha(self.theme.hover.a * 2.);
        let always_visible = active && !dirty;

        div()
            .relative()
            .flex_shrink_0()
            .w(px(side))
            .h(px(side))
            .when(dirty, |slot| {
                slot.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .group_hover(group.clone(), |style| style.invisible())
                        .child(
                            div()
                                .w(px(8.))
                                .h(px(8.))
                                .rounded_full()
                                .bg(self.theme.accent),
                        ),
                )
            })
            .child(
                div()
                    .id(("close", id))
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(radius::SM))
                    .hover(move |style| style.bg(tint))
                    .when(!always_visible, |button| {
                        button
                            .invisible()
                            .group_hover(group, |style| style.visible())
                    })
                    .child(design::icon(
                        icons::CLOSE,
                        metrics.icon - 3.,
                        self.theme.secondary,
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |v, _, window, cx| {
                            cx.stop_propagation();
                            v.close_document(id, window, cx);
                        }),
                    ),
            )
    }

    #[cfg(windows)]
    fn title_drag_region(&self, _cx: &Context<Self>) -> impl IntoElement {
        // No mouse listener may stop this event, or Windows never starts its move loop.
        div()
            .id("title-bar-drag")
            .flex_1()
            .min_w(px(48.))
            .h_full()
            .window_control_area(WindowControlArea::Drag)
    }

    /// Windows moves the window through the caption area; there is nothing to track.
    #[cfg(windows)]
    pub(super) fn continue_title_drag(&mut self, _event: &MouseMoveEvent, _window: &Window) {}

    /// Turns a title-row press into a platform window move once the pointer travels,
    /// so a plain click on the row stays a click.
    #[cfg(not(windows))]
    pub(super) fn continue_title_drag(&mut self, event: &MouseMoveEvent, window: &Window) {
        let Some(start) = self.title_drag else {
            return;
        };

        if event.pressed_button != Some(MouseButton::Left) {
            self.title_drag = None;
        } else if (event.position.x - start.x).abs() > px(4.)
            || (event.position.y - start.y).abs() > px(4.)
        {
            self.title_drag = None;
            crate::gui::application::drag_window(window);
        }
    }

    #[cfg(not(windows))]
    fn title_drag_region(&self, cx: &Context<Self>) -> impl IntoElement {
        div()
            .id("title-bar-drag")
            .flex_1()
            .min_w(px(48.))
            .h_full()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, event: &MouseDownEvent, window, cx| {
                    if event.click_count == 2 {
                        if cfg!(target_os = "macos") {
                            window.titlebar_double_click();
                        } else {
                            window.zoom_window();
                        }
                    } else {
                        v.title_drag = Some(event.position);
                    }
                    cx.stop_propagation();
                }),
            )
    }

    /// Opens the command list and shows the shortcut that does the same.
    fn command_pill(
        &self,
        metrics: Metrics,
        compact: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let keys = self
            .model
            .keymap
            .sequence(Mode::Normal, Action::Palette)
            .map(design::keycap_labels)
            .unwrap_or_default();
        let hover = self.theme.hover.alpha(self.theme.hover.a * 2.);

        div()
            .id("command-pill")
            .flex_shrink_0()
            .h(px(metrics.title_bar - 2. * space::SM))
            .flex()
            .items_center()
            .gap(px(space::SM))
            .px(px(space::MD))
            .rounded(px(radius::MD))
            .bg(self.theme.hover)
            .border_1()
            .border_color(self.theme.border)
            .text_color(self.theme.secondary)
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .child(design::icon(
                icons::COMMAND,
                metrics.icon - 1.,
                self.theme.accent,
            ))
            .when(!compact, |pill| {
                pill.child("Commands").children(
                    keys.iter()
                        .map(|key| design::keycap(&self.theme, key, metrics)),
                )
            })
            .on_click(cx.listener(|v, _, window, cx| {
                v.focus(window, cx);
                v.command("Commands".into(), window, cx);
            }))
    }

    #[cfg(windows)]
    fn window_controls(
        &self,
        metrics: Metrics,
        window: &Window,
        _cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let maximize = if window.is_maximized() {
            icons::WINDOW_RESTORE
        } else {
            icons::WINDOW_MAXIMIZE
        };

        Some(
            div()
                .flex()
                .flex_shrink_0()
                .h_full()
                .child(
                    self.caption_button("window-minimize", icons::WINDOW_MINIMIZE, false, metrics)
                        .window_control_area(WindowControlArea::Min),
                )
                .child(
                    self.caption_button("window-maximize", maximize, false, metrics)
                        .window_control_area(WindowControlArea::Max),
                )
                .child(
                    self.caption_button("window-close", icons::WINDOW_CLOSE, true, metrics)
                        .window_control_area(WindowControlArea::Close),
                )
                .into_any_element(),
        )
    }

    /// Linux draws its own controls only when the compositor asks for client decorations.
    #[cfg(not(any(windows, target_os = "macos")))]
    fn window_controls(
        &self,
        metrics: Metrics,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if !matches!(window.window_decorations(), Decorations::Client { .. }) {
            return None;
        }

        let maximize = if window.is_maximized() {
            icons::WINDOW_RESTORE
        } else {
            icons::WINDOW_MAXIMIZE
        };

        Some(
            div()
                .flex()
                .flex_shrink_0()
                .h_full()
                .child(
                    self.caption_button("window-minimize", icons::WINDOW_MINIMIZE, false, metrics)
                        .on_click(|_, window, _| window.minimize_window()),
                )
                .child(
                    self.caption_button("window-maximize", maximize, false, metrics)
                        .on_click(|_, window, _| window.zoom_window()),
                )
                .child(
                    self.caption_button("window-close", icons::WINDOW_CLOSE, true, metrics)
                        .on_click(cx.listener(|v, _, window, cx| {
                            v.close(window, cx);
                        })),
                )
                .into_any_element(),
        )
    }

    /// macOS keeps its traffic lights.
    #[cfg(target_os = "macos")]
    fn window_controls(
        &self,
        _metrics: Metrics,
        _window: &Window,
        _cx: &Context<Self>,
    ) -> Option<AnyElement> {
        None
    }

    #[cfg(not(target_os = "macos"))]
    fn caption_button(
        &self,
        id: &'static str,
        glyph: char,
        close: bool,
        metrics: Metrics,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let (fill, bright) = if close {
            (theme.error, theme.on_accent)
        } else {
            (theme.hover.alpha(theme.hover.a * 2.), theme.text)
        };

        div()
            .id(id)
            .group(id)
            .w(px(CAPTION_WIDTH))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .hover(move |style| style.bg(fill))
            .child(
                design::icon(glyph, metrics.icon - 2., theme.secondary)
                    .group_hover(id, move |style| style.text_color(bright)),
            )
    }
}

/// The application mark: a small teal-to-violet tile.
fn brand_mark(theme: &crate::gui::theme::Theme, metrics: Metrics) -> Div {
    let side = metrics.icon + 6.;
    div()
        .flex_shrink_0()
        .w(px(side))
        .h(px(side))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(radius::SM + 2.))
        .bg(linear_gradient(
            135.,
            linear_color_stop(theme.accent, 0.),
            linear_color_stop(theme.token(crate::syntax::Token::Keyword), 1.),
        ))
        .text_color(theme.on_accent)
        .text_size(px(metrics.small + 1.))
        .font_weight(FontWeight::BOLD)
        .child("f")
}
