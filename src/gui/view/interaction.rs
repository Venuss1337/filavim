//! GPUI event precedence, modal shortcuts, pointer input and platform text composition.
use super::*;

impl EditorView {
    pub(super) fn key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
            self.explorer_key(k, window, cx);
            return;
        }
        if self.route_shortcut(k, window, cx) {
            return;
        }
        self.modal_key(k, window, cx);
    }

    fn explorer_key(&mut self, k: &Keystroke, window: &mut Window, cx: &mut Context<Self>) {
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
    }

    fn route_shortcut(
        &mut self,
        k: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if k.modifiers.control {
            match k.key.as_str() {
                "e" => {
                    if !self.explorer.visible {
                        self.command("Explorer".into(), window, cx);
                    }
                    self.explorer.focused = !self.explorer.focused;
                    cx.notify();
                    window.prevent_default();
                    return true;
                }
                "tab" => {
                    self.model.cycle(k.modifiers.shift);
                    self.reconcile_editor_state(cx);
                    window.prevent_default();
                    return true;
                }
                "w" => {
                    self.close_document(self.model.id(), window, cx);
                    window.prevent_default();
                    return true;
                }
                "space" => {
                    self.services.request(
                        &self.model,
                        crate::gui::services::Kind::Completion,
                        None,
                    );
                    self.reconcile_editor_state(cx);
                    window.prevent_default();
                    return true;
                }
                "o" if k.modifiers.shift => {
                    self.project_picker(cx);
                    window.prevent_default();
                    return true;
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
                    return true;
                }
                "s" => {
                    self.save(false, k.modifiers.shift, cx);
                    cx.stop_propagation();
                    window.prevent_default();
                    return true;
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
                    return true;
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
                    return true;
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
                    return true;
                }
                _ => {}
            }
        }

        false
    }

    fn modal_key(&mut self, k: &Keystroke, window: &mut Window, cx: &mut Context<Self>) {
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
            use crate::gui::services::Kind;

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

    pub(super) fn mouse(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    pub(super) fn mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    pub(super) fn wheel(
        &mut self,
        event: &ScrollWheelEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    pub(super) fn input_enabled(&self) -> bool {
        !self.services.workspace_executing()
            && !self.explorer.focused
            && !self.manager_ui.open
            && !self.prompt
            && !self.files.quitting
            && self.confirmation.is_none()
            && self.services.panel.as_ref().is_none_or(|p| {
                !matches!(
                    p.presentation,
                    crate::gui::popup::Presentation::Picker
                        | crate::gui::popup::Presentation::ContextMenu
                )
            })
            && self.model.input_enabled()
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
