//! Popup and confirmation input routing, plus the presentation state popups keep
//! between frames. Services owns the selected candidate; `popup_view` and
//! `dialog_view` draw the surfaces.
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

        let prompt = confirmation.decision.prompt();
        let (choices, cancel_choice) = (prompt.answers.len(), prompt.cancel);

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
}

/// Scroll positions and identity of the mounted popup, reset when a new panel appears.
pub(super) struct PopupPresentation {
    pub(super) popup_scroll: ScrollHandle,
    pub(super) documentation_scroll: ScrollHandle,
    pub(super) documentation_only: bool,
    /// Drawn popup surfaces, for routing pointer presses outside them.
    pub(super) bounds: Vec<Bounds<Pixels>>,
    popup_request: Option<u64>,
    #[cfg(feature = "perf")]
    popup_is_completion: bool,
    pub(super) workspace_scroll: UniformListScrollHandle,
    pub(super) popup_list_scroll: UniformListScrollHandle,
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

    pub(super) fn unmount(&mut self) {
        self.popup_request = None;
        #[cfg(feature = "perf")]
        if self.popup_is_completion {
            crate::perf::count("completion.popup_unmount", 1);
            self.popup_is_completion = false;
        }
    }

    pub(super) fn present(&mut self, panel: &crate::gui::services::Panel) {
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
