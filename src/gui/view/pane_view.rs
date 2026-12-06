//! Pane rendering and focus route through the editor's existing input and viewport.
use super::*;
use crate::gui::panes::{Axis, Layout, PaneId, ViewPosition};

impl EditorView {
    fn pane_switch_allowed(&self) -> bool {
        !self.prompt
            && self.confirmation.is_none()
            && !self.manager_ui.open
            && !self.files.has_pending_job()
            && !self.services.workspace_active()
            && !self.files.quitting
    }

    pub(super) fn activate_pane(&mut self, pane: PaneId, cx: &mut Context<Self>) -> bool {
        if pane == self.model.panes.active() {
            return true;
        }
        if !self.pane_switch_allowed() {
            return false;
        }

        let old = self.model.panes.active();
        if self.model.focus_pane(pane) {
            self.changed_pane(old, cx);
            true
        } else {
            false
        }
    }

    fn changed_pane(&mut self, old: PaneId, cx: &mut Context<Self>) {
        self.dismiss_popup();
        self.completion_identity = None;
        self.dragging = false;
        let destination = self.model.panes.active();
        let viewport = self
            .parked_viewports
            .remove(&destination)
            .unwrap_or_else(TextViewport::new);
        let outgoing = std::mem::replace(&mut self.viewport, viewport);
        if self.model.panes.get(old).is_some() {
            self.parked_viewports.insert(old, outgoing);
        }
        self.reconcile_editor_state(cx);
        self.viewport.follow_cursor = false;
    }

    pub(super) fn pane_action(&mut self, action: Action, cx: &mut Context<Self>) {
        if !self.pane_switch_allowed() {
            return;
        }

        let old = self.model.panes.active();
        match action {
            Action::SplitHorizontal | Action::SplitVertical => {
                let axis = if action == Action::SplitHorizontal {
                    Axis::Rows
                } else {
                    Axis::Columns
                };
                if self.model.split_pane(axis) {
                    self.changed_pane(old, cx);
                } else {
                    self.model
                        .editor
                        .notify("The editor supports up to eight panes", true);
                }
            }
            Action::FocusNext | Action::FocusPrevious => {
                if let Some(next) = self.model.panes.neighbor(action == Action::FocusPrevious) {
                    self.activate_pane(next, cx);
                }
            }
            Action::GrowSplit | Action::ShrinkSplit => {
                let amount = if action == Action::GrowSplit {
                    0.05
                } else {
                    -0.05
                };
                self.model.panes.grow(amount);
            }
            Action::CloseView => {
                if self.model.close_pane() {
                    self.split_bounds.clear();
                    self.dragging_split = None;
                    self.changed_pane(old, cx);
                }
            }
            _ => {}
        }
        cx.notify();
    }

    pub(super) fn keep_active_pane(&mut self, cx: &mut Context<Self>) {
        if self.pane_switch_allowed() {
            self.model.panes.single();
            self.parked_viewports.clear();
            self.split_bounds.clear();
            self.dragging_split = None;
            cx.notify();
        }
    }

    pub(super) fn pane_layout(&self, layout: &Layout, cx: &Context<Self>) -> AnyElement {
        match layout {
            Layout::Pane(id) => self.editor_pane(*id, cx).into_any_element(),
            Layout::Split {
                id,
                axis,
                fraction,
                first,
                second,
            } => {
                let first = self.pane_layout(first, cx);
                let second = self.pane_layout(second, cx);
                let (id, axis, fraction) = (*id, *axis, *fraction);
                let entity = cx.entity();
                let measured = canvas(
                    move |bounds, _, cx| {
                        entity.update(cx, |view, _| {
                            view.split_bounds.insert(id, bounds);
                        })
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full();
                let divider = div()
                    .absolute()
                    .bg(self.theme.gutter.opacity(0.35))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, _, cx| {
                            if view.pane_switch_allowed() {
                                view.dragging_split = Some((id, axis));
                                cx.stop_propagation();
                            }
                        }),
                    );
                let container = div().relative().size_full().flex();
                let first = div()
                    .relative()
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(first);
                let second = div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .overflow_hidden()
                    .child(second);
                match axis {
                    Axis::Rows => container
                        .flex_col()
                        .child(first.h(relative(fraction)).w_full())
                        .child(second.w_full())
                        .child(measured)
                        .child(
                            divider
                                .top(relative(fraction))
                                .mt(px(-2.))
                                .h(px(4.))
                                .w_full()
                                .cursor(CursorStyle::ResizeUpDown),
                        ),
                    Axis::Columns => container
                        .flex_row()
                        .child(first.w(relative(fraction)).h_full())
                        .child(second.h_full())
                        .child(measured)
                        .child(
                            divider
                                .left(relative(fraction))
                                .ml(px(-2.))
                                .w(px(4.))
                                .h_full()
                                .cursor(CursorStyle::ResizeLeftRight),
                        ),
                }
                .into_any_element()
            }
        }
    }

    pub(super) fn resize_split(
        &mut self,
        split: u64,
        axis: Axis,
        pointer: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(bounds) = self.split_bounds.get(&split) else {
            return;
        };
        let fraction = match axis {
            Axis::Rows => (pointer.y - bounds.top()) / bounds.size.height.max(px(1.)),
            Axis::Columns => (pointer.x - bounds.left()) / bounds.size.width.max(px(1.)),
        };
        self.model.panes.resize(split, fraction);
        cx.notify();
    }

    pub(super) fn scroll_pane(
        &mut self,
        pane: PaneId,
        event: &ScrollWheelEvent,
        cx: &mut Context<Self>,
    ) {
        let line_height = self.line_height();
        let scroll =
            |position: &mut ViewPosition, viewport: &mut TextViewport, line_count: usize| {
                let (rows, columns) = viewport.scroll_delta(event, line_height);
                position.top = position
                    .top
                    .saturating_add_signed(rows)
                    .min(line_count.saturating_sub(1));
                position.left = position.left.saturating_add_signed(columns).min(10_000_000);
            };

        if pane == self.model.panes.active() {
            self.dismiss_popup();
            let editor = &mut self.model.editor;
            let mut position = ViewPosition::capture(editor);
            scroll(
                &mut position,
                &mut self.viewport,
                editor.buffer.text.len_lines(),
            );
            editor.top = position.top;
            editor.left = position.left;
        } else if let Some((document, position)) = self.model.parked_view(pane)
            && let Some(editor) = self.model.get(document)
            && let Some(viewport) = self.parked_viewports.get_mut(&pane)
        {
            let mut position = position.unwrap_or_else(|| ViewPosition::capture(editor));
            position.rebase(&editor.buffer);
            scroll(&mut position, viewport, editor.buffer.text.len_lines());
            self.model.panes.get_mut(pane).unwrap().position = Some(position);
        }
        cx.notify();
    }

    fn editor_pane(&self, id: PaneId, cx: &Context<Self>) -> Div {
        let pre = cx.entity();
        let paint = cx.entity();
        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .cursor(CursorStyle::IBeam)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event, window, cx| {
                    if view.activate_pane(id, cx) {
                        view.mouse(event, window, cx);
                    }
                }),
            )
            .on_mouse_move(cx.listener(move |view, event, window, cx| {
                if view.model.panes.active() == id {
                    view.mouse_move(event, window, cx);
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
            .on_scroll_wheel(cx.listener(move |view, event, window, cx| {
                if view.model.panes.active() == id {
                    view.wheel(event, window, cx);
                } else {
                    view.scroll_pane(id, event, cx);
                }
            }))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        pre.update(cx, |view, cx| view.prepare_pane(id, bounds, window, cx));
                    },
                    move |bounds, (), window, cx| {
                        let view = paint.read(cx);
                        if view.model.panes.active() == id {
                            let focus = view.focus.clone();
                            window.handle_input(
                                &focus,
                                ElementInputHandler::new(bounds, paint.clone()),
                                cx,
                            );
                        }
                        paint.update(cx, |view, cx| view.paint_pane(id, bounds, window, cx));
                    },
                )
                .size_full(),
            )
    }
}
