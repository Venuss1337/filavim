//! Window composition: backdrop, title row, docked islands, status and floating layers.
//!
//! The shell is a set of glass *islands* separated by [`GAP`], through which the
//! backdrop shows. Each region has its own module: `title_view` (title row and tabs),
//! `sidebar_view` (explorer), `pane_view` (editor panes), `status_view` (status island,
//! command capsule and key help) and `popup_view`/`dialog_view` (floating layers).
use super::*;
use crate::gui::design::{self, GAP, Metrics, UI_FONT, space};

/// Narrowest editor island left beside the explorer.
const MIN_EDITOR_WIDTH: f32 = 240.;

impl EditorView {
    /// Chrome sizes derived from the editor font size.
    pub(super) fn metrics(&self) -> Metrics {
        Metrics::new(self.model.editor.config.font_size)
    }

    /// Explorer island width, narrowed so the editor island stays usable.
    fn sidebar_width(&self, window: &Window) -> f32 {
        self.explorer
            .width
            .min((f32::from(window.viewport_size().width) - MIN_EDITOR_WIDTH).max(100.))
    }

    /// Path shown for a document: project-relative inside the project, otherwise as
    /// written by the platform without verbatim prefixes.
    pub(super) fn display_path(&self, path: &std::path::Path) -> String {
        crate::lsp::workspace::relative_path(path, &self.services.root)
            .filter(|relative| !relative.as_os_str().is_empty())
            .map_or_else(
                || crate::paths::display_path(path),
                |relative| relative.to_string_lossy().replace('\\', "/"),
            )
    }

    /// The gap between explorer and editor doubles as the resize handle.
    fn resize_handle(&self, cx: &Context<Self>) -> impl IntoElement {
        let line = self.theme.accent.opacity(0.55);
        div()
            .id("explorer-resize")
            .group("explorer-resize")
            .w(px(GAP))
            .h_full()
            .flex_shrink_0()
            .flex()
            .justify_center()
            .py(px(space::LG))
            .cursor(CursorStyle::ResizeLeftRight)
            .child(
                div()
                    .w(px(2.))
                    .h_full()
                    .rounded(px(1.))
                    .when(self.resizing, |handle| handle.bg(line))
                    .group_hover("explorer-resize", move |handle| handle.bg(line)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, _, _, cx| {
                    v.resizing = true;
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
    }

    fn editor_island(
        &self,
        metrics: Metrics,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let island = design::island(&self.theme, self.theme.editor)
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col();
        if let Some(reference) = self.reference_surface(metrics, window, cx) {
            return island.child(reference);
        }

        island
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    // Keep code clear of the rounded corners.
                    .py(px(space::XS))
                    .px(px(1.))
                    .child(self.pane_layout(self.model.panes.layout(), cx)),
            )
            .children(self.empty_state(metrics, cx))
            .children(self.command_capsule(metrics, cx))
            .children(self.key_help(metrics, cx))
    }

    fn overlay_layer(&self, cx: &Context<Self>) -> impl IntoElement {
        let overlay = cx.entity();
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
        .left(px(0.))
    }

    fn stop_pointer_drags(&mut self) {
        self.resizing = false;
        self.dragging_split = None;
        self.stop_terminal_drag();
        #[cfg(not(windows))]
        {
            self.title_drag = None;
        }
    }
}

impl Render for EditorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let metrics = self.metrics();
        let sidebar_width = self.sidebar_width(window);
        if (self.confirmation.is_some()
            || self.manager_ui.open
            || self.services.workspace_executing())
            && self.terminal_focused(window, cx)
        {
            window.focus(&self.focus);
        }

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
            .font_family(UI_FONT)
            .text_size(px(metrics.ui))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, event: &MouseDownEvent, _, cx| {
                    if v.confirmation.is_none()
                        && v.services.panel.is_some()
                        && !v.popup.bounds.iter().any(|b| b.contains(&event.position))
                    {
                        v.dismiss_popup();
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|v, event: &MouseMoveEvent, window, cx| {
                v.continue_title_drag(event, window);
                v.drag_terminal(event, cx);

                if let Some((id, axis)) = v.dragging_split {
                    if event.pressed_button == Some(MouseButton::Left) {
                        v.resize_split(id, axis, event.position, cx);
                    } else {
                        v.dragging_split = None;
                    }
                }

                if v.resizing {
                    // The pointer sits in the middle of the gap after the island.
                    v.explorer.width = (f32::from(event.position.x) - GAP * 1.5).clamp(140., 600.);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|v, _, _, cx| {
                    v.stop_pointer_drags();
                    cx.notify();
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|v, _, _, cx| {
                    v.stop_pointer_drags();
                    cx.notify();
                }),
            )
            .child(self.title_row(metrics, sidebar_width, window, cx))
            .child(
                // Focus tracking stays below the title row: its focus transfer prevents
                // default handling, which would cancel Windows caption-area clicks.
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.))
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(Self::key))
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_h(px(0.))
                            .px(px(GAP))
                            .when(self.reference.is_none() && self.explorer.visible, |row| {
                                row.children(self.explorer_island(sidebar_width, metrics, cx))
                                    .child(self.resize_handle(cx))
                            })
                            .child(self.editor_island(metrics, window, cx)),
                    )
                    .when(self.reference.is_none(), |body| {
                        body.children(self.terminal_dock(window, cx))
                    })
                    .child(self.status_island(metrics, cx)),
            )
            .child(self.overlay_layer(cx))
    }
}
