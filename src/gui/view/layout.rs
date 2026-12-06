//! Window chrome, tabs, explorer and native element composition.
use super::*;

impl EditorView {
    fn explorer_sidebar(&self, sidebar_width: f32, cx: &Context<Self>) -> Option<AnyElement> {
        if self.explorer.visible {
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
        }
    }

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
        let explorer = self.explorer_sidebar(sidebar_width, cx);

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
            } else if self.files.has_pending_job() || self.tool_busy {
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
                        && !v.popup.bounds.iter().any(|b| b.contains(&event.position))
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
                        crate::gui::application::drag_window(window);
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
