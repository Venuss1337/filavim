//! Native popup surfaces and confirmation input. Services owns the selected candidate.
use super::*;

impl EditorView {
    pub(super) fn dismiss_popup(&mut self) {
        self.popup.documentation_only = false;
        self.services.dismiss();
        self.popup.bounds.clear();
    }

    pub(super) fn accept_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.accept_popup_target(false, window, cx);
    }

    fn accept_popup_target(
        &mut self,
        other_pane: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .services
            .panel
            .as_ref()
            .is_some_and(|p| self.popup.popup_request != Some(p.request))
        {
            return;
        }

        self.popup.documentation_only = false;
        let accepting_completion = self
            .services
            .panel
            .as_ref()
            .is_some_and(|p| p.kind == crate::gui::services::Kind::Completion);
        let revision = self.model.editor.buffer.revision;

        if let Some(choice) = self.services.accept(&mut self.model) {
            match choice {
                crate::gui::services::Choice::Location {
                    path,
                    position,
                    encoding,
                } => self.navigate_to(
                    NavigationTarget {
                        path,
                        position,
                        encoding,
                    },
                    other_pane,
                    cx,
                ),
                crate::gui::services::Choice::Buffer(id) => {
                    self.navigate_buffer(id, other_pane, cx)
                }
                crate::gui::services::Choice::Recent { kind, path } => {
                    self.open_recent(kind, path, cx)
                }
                crate::gui::services::Choice::Replacement(index) => {
                    self.toggle_replacement(index, false, cx)
                }
                crate::gui::services::Choice::ApplyReplacements => self.apply_replacements(cx),
                crate::gui::services::Choice::Snippet(body) => self.insert_snippet(&body, cx),
                crate::gui::services::Choice::Git(choice) => self.git_selection(choice, cx),
                crate::gui::services::Choice::Command(command) => self.command(command, window, cx),
                _ => {}
            }
        }

        if accepting_completion && revision != self.model.editor.buffer.revision {
            // Acceptance is a programmatic edit, not another typed prefix.
            self.completion_identity = Some(self.completion_position());
        }

        self.reconcile_editor_state(cx);
    }

    pub(super) fn route_confirmation_key(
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
                .workspace_approval()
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
            self.popup
                .workspace_scroll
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

    pub(super) fn route_popup_key(
        &mut self,
        k: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(panel) = &self.services.panel else {
            return false;
        };

        let presentation = panel.presentation;
        let selected_has_detail = panel
            .rows
            .get(panel.selected)
            .is_some_and(|row| !row.detail.is_empty());
        if presentation == crate::gui::popup::Presentation::Completion
            || self.popup.documentation_only
            || k.key == "f1" && selected_has_detail
        {
            if k.key == "f1" || self.popup.documentation_only && k.key == "escape" {
                self.popup.documentation_only = !self.popup.documentation_only;
                self.popup.popup_scroll.set_offset(point(px(0.), px(0.)));
                cx.stop_propagation();
                window.prevent_default();
                cx.notify();
                return true;
            }

            if self.popup.documentation_only && matches!(k.key.as_str(), "pagedown" | "pageup") {
                let offset = self.popup.popup_scroll.offset();
                self.popup.popup_scroll.set_offset(point(
                    offset.x,
                    offset.y + px(if k.key == "pagedown" { -120. } else { 120. }),
                ));
                cx.stop_propagation();
                window.prevent_default();
                cx.notify();
                return true;
            }
        }

        if k.key == "delete"
            && let Some(crate::gui::services::Choice::Recent { kind, path }) =
                panel.rows.get(panel.selected).map(|row| row.choice.clone())
        {
            self.remove_recent(kind, &path, cx);
            window.prevent_default();
            cx.stop_propagation();
            return true;
        }

        if k.key == "enter"
            && k.modifiers.control
            && panel.rows.get(panel.selected).is_some_and(|row| {
                matches!(
                    row.choice,
                    crate::gui::services::Choice::Location { .. }
                        | crate::gui::services::Choice::Buffer(_)
                        | crate::gui::services::Choice::Position(_, _)
                )
            })
        {
            self.accept_popup_target(true, window, cx);
            window.prevent_default();
            cx.stop_propagation();
            return true;
        }

        if let Some(crate::gui::services::Choice::Replacement(index)) =
            panel.rows.get(panel.selected).map(|row| &row.choice)
        {
            let index = *index;
            let handled = match k.key.as_str() {
                "space" => {
                    self.toggle_replacement(index, false, cx);
                    true
                }
                "f2" => {
                    self.toggle_replacement(index, true, cx);
                    true
                }
                "enter" if k.modifiers.control => {
                    self.apply_replacements(cx);
                    true
                }
                _ => false,
            };
            if handled {
                window.prevent_default();
                cx.stop_propagation();
                return true;
            }
        }

        use crate::gui::popup::Route;
        let config = &self.model.editor.config.completion;
        let route = crate::gui::popup::route(
            presentation,
            &k.key,
            k.modifiers.control,
            k.modifiers.control || k.modifiers.alt || k.modifiers.platform,
            k.modifiers.shift,
            config.accept_enter,
            config.accept_tab,
        );

        match route {
            Route::Dismiss => self.dismiss_popup(),
            Route::Next | Route::Previous => {
                if let Some(panel) = &mut self.services.panel {
                    panel.selected = if route == Route::Next {
                        (panel.selected + 1).min(panel.rows.len().saturating_sub(1))
                    } else {
                        panel.selected.saturating_sub(1)
                    };
                }
            }
            Route::Accept => self.accept_popup(window, cx),
            Route::Scroll(direction) => {
                let offset = self.popup.popup_scroll.offset();
                self.popup
                    .popup_scroll
                    .set_offset(point(offset.x, offset.y - px(direction as f32 * 120.)));
            }
            Route::Block => {}
            Route::Pass => {}
        }

        if matches!(route, Route::Next | Route::Previous) {
            if let Some(p) = &self.services.panel {
                self.popup
                    .popup_list_scroll
                    .scroll_to_item(p.selected, ScrollStrategy::Top);
            }

            self.popup
                .documentation_scroll
                .set_offset(point(px(0.), px(0.)));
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

        if let crate::gui::services::Choice::Completion(value) = &row.choice {
            let end = row.label.rfind("  · ").unwrap_or(row.label.len());
            highlights.extend(
                crate::gui::completion::matching_ranges(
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
                        v.services.select_panel_row(request, i);
                        v.popup
                            .documentation_scroll
                            .set_offset(point(px(0.), px(0.)));
                        v.services.selection_changed(&v.model);
                        cx.notify();
                    }
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |v, _, w, cx| {
                        cx.stop_propagation();

                        if !v.services.select_panel_row(request, i) {
                            return;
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
            .workspace_approval()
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
        .track_scroll(self.popup.workspace_scroll.clone())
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
        full: crate::gui::popup::Rect,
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
                .workspace_approval()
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
        let area = crate::gui::popup::place(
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

    pub(super) fn popups(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<(AnyElement, Point<Pixels>)> {
        if self.manager_ui.open {
            return self.manager_popup(window, cx);
        }

        use crate::gui::popup::{Presentation, Rect, place};
        let viewport = window.viewport_size();
        let full = Rect {
            x: 0.,
            y: 0.,
            width: f32::from(viewport.width),
            height: f32::from(viewport.height),
        };
        self.popup.bounds.clear();

        if let Some(confirmation) = &self.confirmation {
            let backdrop = self.confirmation_overlay(confirmation, viewport, full, cx);
            self.popup_frames += 1;
            return vec![(backdrop, point(px(0.), px(0.)))];
        }

        let popup_timer = crate::perf::Timer::start();
        let Some(panel) = &self.services.panel else {
            self.popup.unmount();
            return Vec::new();
        };

        self.popup.present(panel);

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
            self.viewport
                .bounds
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
        ) || self.popup.documentation_only;
        let minimal = contextual || self.popup.documentation_only;
        let font_size = self.model.editor.config.font_size.min(20.);
        let row_height = (font_size * 1.5).ceil() + 6.;
        let detail = panel
            .rows
            .get(selected)
            .map(|r| r.detail.clone())
            .filter(|s| !s.is_empty());
        let width = if contextual { 450. } else { 720. };

        let height = if information && panel.kind == crate::gui::services::Kind::Signature {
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

        let show_documentation = detail.is_some() && !self.popup.documentation_only;
        let placement = place(bounds, caret, (width, height), show_documentation);
        let title = if self.popup.documentation_only {
            if presentation == Presentation::Completion {
                "Documentation · F1/Esc returns to suggestions".into()
            } else {
                "Preview · F1/Esc returns to results".into()
            }
        } else {
            panel.title.clone()
        };

        let rows = if self.popup.documentation_only {
            vec![
                div()
                    .child(crate::gui::floating::documentation(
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
                            crate::gui::services::Choice::Signature(ranges) => {
                                crate::gui::floating::signature(&r.label, ranges, self.theme)
                            }
                            _ => crate::gui::floating::documentation(r.label.clone(), self.theme),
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
        self.popup.bounds.push(Bounds::new(origin, dimensions));
        let body = if information {
            div()
                .id("popup-content")
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .track_scroll(&self.popup.popup_scroll)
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
            .track_scroll(self.popup.popup_list_scroll.clone())
            .flex_1()
            .min_h(px(0.))
            .into_any_element()
        };

        let icon = if presentation == Presentation::Completion && !self.popup.documentation_only {
            "⚡"
        } else if panel.title == "Diagnostics" {
            "!"
        } else {
            "i"
        };

        let surface = crate::gui::floating::frame(self.theme, "floating-popup", font_size)
            .w(dimensions.width)
            .h(dimensions.height)
            .flex()
            .flex_col()
            .when(minimal, |d| {
                d.py(px(6.))
                    .child(crate::gui::floating::indicator(self.theme, icon))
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
            self.popup.bounds.push(Bounds::new(origin, dimensions));
            draws.push((
                crate::gui::floating::frame(self.theme, "completion-documentation", font_size)
                    .w(dimensions.width)
                    .h(dimensions.height)
                    .child(crate::gui::floating::indicator(self.theme, "i"))
                    .child(
                        div()
                            .id("completion-documentation-content")
                            .flex_1()
                            .min_h(px(0.))
                            .overflow_y_scroll()
                            .track_scroll(&self.popup.documentation_scroll)
                            .p(px(10.))
                            .child(crate::gui::floating::documentation(detail, self.theme)),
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

            if let Some(area) = crate::gui::popup::assistance(
                bounds,
                caret,
                &occupied,
                lines as f32 * font_size * 1.5 + 20.,
            ) {
                let origin = point(px(area.x), px(area.y));
                let dimensions = size(px(area.width), px(area.height));
                self.popup.bounds.push(Bounds::new(origin, dimensions));
                let rows = signature.rows.iter().take(2).map(|row| {
                    let text = match &row.choice {
                        crate::gui::services::Choice::Signature(active) => {
                            crate::gui::floating::signature(&row.label, active, self.theme)
                        }
                        _ => StyledText::new(row.label.clone()),
                    };
                    div().child(text)
                });
                draws.push((
                    crate::gui::floating::frame(self.theme, "signature-assistance", font_size)
                        .w(dimensions.width)
                        .h(dimensions.height)
                        .child(crate::gui::floating::indicator(self.theme, "i"))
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
}

pub(super) struct PopupPresentation {
    popup_scroll: ScrollHandle,
    documentation_scroll: ScrollHandle,
    pub(super) documentation_only: bool,
    pub(super) bounds: Vec<Bounds<Pixels>>,
    popup_request: Option<u64>,
    #[cfg(feature = "perf")]
    popup_is_completion: bool,
    workspace_scroll: UniformListScrollHandle,
    popup_list_scroll: UniformListScrollHandle,
}

impl PopupPresentation {
    pub(super) fn new() -> Self {
        Self {
            popup_scroll: ScrollHandle::new(),
            documentation_scroll: ScrollHandle::new(),
            documentation_only: false,
            bounds: Vec::new(),
            popup_request: None,
            #[cfg(feature = "perf")]
            popup_is_completion: false,
            workspace_scroll: UniformListScrollHandle::new(),
            popup_list_scroll: UniformListScrollHandle::new(),
        }
    }

    fn unmount(&mut self) {
        self.popup_request = None;
        #[cfg(feature = "perf")]
        if self.popup_is_completion {
            crate::perf::count("completion.popup_unmount", 1);
            self.popup_is_completion = false;
        }
    }

    fn present(&mut self, panel: &crate::gui::services::Panel) {
        if self.popup_request != Some(panel.request) {
            self.popup_request = Some(panel.request);
            #[cfg(feature = "perf")]
            {
                if self.popup_is_completion {
                    crate::perf::count("completion.popup_unmount", 1);
                }
                self.popup_is_completion = panel.kind == crate::gui::services::Kind::Completion;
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
    }
}
