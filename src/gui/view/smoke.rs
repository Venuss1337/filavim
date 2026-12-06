//! Native smoke checks invoked through the same editor handlers as desktop input.
use super::EditorView;
use crate::{editor::Mode, input::Action};
use gpui::{
    App, Context, EntityInputHandler, KeyDownEvent, Keystroke, ScrollDelta, ScrollWheelEvent,
    Window, point, px, size,
};
use std::path::PathBuf;

impl EditorView {
    fn press_smoke_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let event = KeyDownEvent {
            keystroke: Keystroke::parse(key)?,
            is_held: false,
        };
        self.key(&event, window, cx);
        Ok(())
    }

    /// Exercises the same handlers as native events, only in explicit smoke mode.
    pub(in crate::gui) fn smoke_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.files.has_pending_job() && self.model.editor.document_id > 0,
            "fixture has not loaded"
        );
        let initial = self.model.id();
        let second = self.model.add(
            crate::buffer::Buffer::new(
                ropey::Rope::from_str("fn second() { let café = 42; }"),
                Some(PathBuf::from("checkpoint-smoke.rs")),
            ),
            true,
        )?;
        self.model.editor.buffer.insert("// independent\n");
        self.model.act(Action::Undo);
        anyhow::ensure!(
            self.model
                .editor
                .buffer
                .text
                .to_string()
                .starts_with("fn second"),
            "second document undo failed"
        );
        self.model.switch(initial);
        anyhow::ensure!(
            self.model.get(second).is_some(),
            "switch lost second document"
        );
        let original = self.model.editor.buffer.text.clone();
        self.press_smoke_key("i", window, cx)?;
        anyhow::ensure!(
            self.model.editor.mode == Mode::Insert,
            "Insert binding failed"
        );
        self.replace_text_in_range(None, "Checkpoint 😀 e\u{301}\t", window, cx);
        anyhow::ensure!(
            self.model.editor.buffer.text != original,
            "text handler did not edit the real buffer"
        );
        let edited = self.model.editor.buffer.text.clone();
        self.press_smoke_key("escape", window, cx)?;
        self.press_smoke_key("u", window, cx)?;
        anyhow::ensure!(self.model.editor.buffer.text == original, "Undo failed");
        self.press_smoke_key("ctrl-r", window, cx)?;
        anyhow::ensure!(self.model.editor.buffer.text == edited, "Redo failed");
        self.press_smoke_key("u", window, cx)?;
        self.press_smoke_key("v", window, cx)?;
        self.press_smoke_key("d", window, cx)?;
        anyhow::ensure!(
            self.model.editor.selection().is_some_and(|r| !r.is_empty()),
            "Visual binding failed"
        );
        self.press_smoke_key("escape", window, cx)?;
        // The fixture's third row is long, exercising horizontal visibility.
        self.model.editor.execute_command("3");
        self.press_smoke_key("end", window, cx)?;
        window.resize(size(px(920.), px(640.)));
        self.reconcile_editor_state(cx);

        Ok(())
    }

    pub(in crate::gui) fn smoke_geometry(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let e = &self.model.editor;
        let row = self
            .viewport
            .cache
            .as_ref()
            .and_then(|c| c.lines.iter().find(|r| r.source.row == e.buffer.row()))
            .ok_or_else(|| anyhow::anyhow!("cursor row missing from painted cache"))?;
        anyhow::ensure!(
            e.buffer.cursor >= row.source.start && e.buffer.cursor <= row.source.end,
            "cursor outside shaped fragment"
        );
        let x = row
            .shape
            .x_for_index(row.source.byte_for_char(e.buffer.cursor));
        let bounds = self
            .viewport
            .bounds
            .ok_or_else(|| anyhow::anyhow!("missing viewport geometry"))?;
        anyhow::ensure!(
            row.origin.x + x >= bounds.left() && row.origin.x + x <= bounds.right(),
            "shaped cursor outside viewport"
        );
        let at = self
            .char_at(point(row.origin.x + x, row.origin.y + px(2.)))
            .ok_or_else(|| anyhow::anyhow!("hit test failed"))?;
        anyhow::ensure!(at == e.buffer.cursor, "hit test / shaped cursor mismatch");
        let top = self.model.editor.top;
        let before = self.viewport.shaped_rows;
        let reused = self.viewport.reused_rows;
        self.viewport.follow_cursor = false;
        self.model.editor.top = top + 1;
        self.prepare(bounds, window, cx);
        anyhow::ensure!(
            self.viewport.shaped_rows - before <= 1 && self.viewport.reused_rows > reused,
            "scroll failed to reuse viewport shapes"
        );
        self.model.editor.top = top;
        self.prepare(bounds, window, cx);
        self.wheel(
            &ScrollWheelEvent {
                delta: ScrollDelta::Lines(point(0., -20.)),
                ..Default::default()
            },
            window,
            cx,
        );

        Ok(())
    }

    pub(in crate::gui) fn smoke_project(&mut self, cx: &mut Context<Self>) -> anyhow::Result<()> {
        let root = self
            .model
            .editor
            .buffer
            .path
            .as_ref()
            .and_then(|p| p.parent())
            .ok_or_else(|| anyhow::anyhow!("fixture path unavailable"))?
            .to_path_buf();
        self.explorer
            .open(root.clone(), self.model.editor.config.navigation.clone());
        let request = self
            .model
            .editor
            .save(Some(root.join("saved-native.rs")), false)
            .ok_or_else(|| anyhow::anyhow!("save request unavailable"))?;
        self.request(request, cx);

        Ok(())
    }

    pub(in crate::gui) fn smoke_project_ready(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(!self.files.has_pending_job(), "native save still pending");
        anyhow::ensure!(self.model.order.len() == 2, "native tab state lost");
        anyhow::ensure!(
            !self.model.editor.buffer.dirty(),
            "native save did not mark its snapshot saved"
        );
        anyhow::ensure!(
            self.explorer.index.is_some() && !self.explorer.rows.is_empty(),
            "explorer did not index fixture project"
        );
        self.explorer.width = 320.;
        window.resize(size(px(1100.), px(700.)));
        self.reconcile_editor_state(cx);

        Ok(())
    }

    pub(in crate::gui) fn smoke_split_setup(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        self.command("VSplit".into(), window, cx);
        self.command("Split".into(), window, cx);
        self.command("bnext".into(), window, cx);
        anyhow::ensure!(
            self.model.panes.iter().count() == 3,
            "Nested split creation failed"
        );
        anyhow::ensure!(
            self.model
                .panes
                .documents()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                == 2,
            "The active pane did not open a different tab"
        );
        Ok(())
    }

    pub(in crate::gui) fn smoke_split_pointer_targets(
        &self,
    ) -> anyhow::Result<[gpui::Point<gpui::Pixels>; 3]> {
        use crate::gui::panes::Layout;
        let Layout::Split {
            id,
            fraction,
            first,
            ..
        } = self.model.panes.layout()
        else {
            anyhow::bail!("Native split layout missing");
        };
        let Layout::Pane(pane) = first.as_ref() else {
            anyhow::bail!("Native left pane missing");
        };
        let split = self
            .split_bounds
            .get(id)
            .ok_or_else(|| anyhow::anyhow!("Native divider not laid out"))?;
        let left = self
            .parked_viewports
            .get(pane)
            .and_then(|viewport| viewport.bounds)
            .ok_or_else(|| anyhow::anyhow!("Native left pane not painted"))?;
        let divider = point(
            split.left() + split.size.width * *fraction,
            split.top() + px(22.),
        );
        let dragged = point(split.left() + split.size.width * 0.62, divider.y);
        let text = point(left.left() + px(80.), left.top() + px(22.));
        Ok([divider, dragged, text])
    }

    pub(in crate::gui) fn smoke_split_finish(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        use crate::gui::panes::Layout;
        let Layout::Split {
            fraction, first, ..
        } = self.model.panes.layout()
        else {
            anyhow::bail!("Native split layout missing");
        };
        anyhow::ensure!(*fraction > 0.57, "Pointer drag did not resize the divider");
        anyhow::ensure!(
            matches!(first.as_ref(), Layout::Pane(id) if *id == self.model.panes.active()),
            "Pointer click did not focus the intended pane"
        );
        let id = self.model.id();
        let original = self.model.editor.buffer.text.clone();
        self.press_smoke_key("i", window, cx)?;
        self.replace_text_in_range(None, "shared 😀", window, cx);
        self.press_smoke_key("escape", window, cx)?;
        self.command("NextPane".into(), window, cx);
        anyhow::ensure!(
            self.model.id() == id,
            "Keyboard focus moved to the wrong pane"
        );
        anyhow::ensure!(
            self.model.editor.buffer.text != original,
            "Other pane cannot see the edit"
        );
        self.press_smoke_key("u", window, cx)?;
        anyhow::ensure!(
            self.model.editor.buffer.text == original,
            "Undo lost shared text"
        );
        self.command("ClosePane".into(), window, cx);
        self.command("OnlyPane".into(), window, cx);
        anyhow::ensure!(
            self.model.order.len() == 2 && self.model.panes.iter().count() == 1,
            "Closing panes lost tabs"
        );
        Ok(())
    }

    pub(in crate::gui) fn smoke_popup(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let before = self.model.editor.buffer.text.clone();
        self.command("Commands".into(), window, cx);
        window.resize(size(px(640.), px(480.)));
        self.key(
            &KeyDownEvent {
                keystroke: Keystroke::parse("i")?,
                is_held: false,
            },
            window,
            cx,
        );
        anyhow::ensure!(
            self.model.editor.buffer.text == before,
            "picker key edited document"
        );
        anyhow::ensure!(
            self.services.panel.is_some(),
            "picker key escaped modal input policy"
        );
        self.reconcile_editor_state(cx);

        Ok(())
    }

    pub(in crate::gui) fn smoke_popup_ready(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.popup_frames > 0 && !self.popup.bounds.is_empty(),
            "floating popup was not prepainted"
        );
        let viewport = window.viewport_size();

        for bounds in &self.popup.bounds {
            anyhow::ensure!(
                bounds.left() >= px(0.)
                    && bounds.right() <= viewport.width
                    && bounds.top() >= px(0.)
                    && bounds.bottom() <= viewport.height,
                "popup outside viewport"
            );
        }

        self.key(
            &KeyDownEvent {
                keystroke: Keystroke::parse("escape")?,
                is_held: false,
            },
            window,
            cx,
        );
        anyhow::ensure!(
            self.services.panel.is_none(),
            "Escape did not dismiss picker"
        );
        self.model.editor.buffer.insert("temporary popup test");
        let id = self.model.id();
        self.close_document(id, window, cx);
        anyhow::ensure!(
            self.confirmation.is_some(),
            "dirty close did not create floating confirmation"
        );
        cx.notify();

        Ok(())
    }

    pub(in crate::gui) fn smoke_confirmation_ready(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(self.confirmation.is_some(), "confirmation disappeared");
        self.key(
            &KeyDownEvent {
                keystroke: Keystroke::parse("escape")?,
                is_held: false,
            },
            window,
            cx,
        );
        anyhow::ensure!(
            self.confirmation.is_none() && self.model.editor.buffer.dirty(),
            "cancel lost document or failed to close confirmation"
        );
        self.model.act(Action::Undo);
        self.services.diagnostics_at(&self.model);
        self.reconcile_editor_state(cx);

        Ok(())
    }

    pub(in crate::gui) fn smoke_information_ready(
        &mut self,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.popup.bounds.is_empty(),
            "contextual information popup did not prepaint"
        );
        self.dismiss_popup();
        cx.notify();
        Ok(())
    }

    pub(in crate::gui) fn set_lsp_smoke_storage(&mut self, data: PathBuf) {
        self.services.manager = crate::lsp_manager::Manager::at(data, self.services.root.clone());
    }

    /// Explicit bounded real-server smoke mode; trust is stored in temporary test data.
    pub(in crate::gui) fn lsp_smoke_step(
        &mut self,
        stage: u8,
        tick: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<u8> {
        use crate::gui::services::Kind;

        if self
            .model
            .editor
            .buffer
            .path
            .as_deref()
            .and_then(crate::lsp::language)
            == Some("html")
        {
            return self.html_lsp_smoke_step(stage, window, cx);
        }

        match stage {
            0 => {
                let manager = &mut self.services.manager;

                if self.model.editor.buffer.path.is_some()
                    && manager.loaded
                    && !manager.snapshot.trusted
                    && !manager.busy
                {
                    anyhow::ensure!(
                        manager.error.is_none(),
                        "Cannot trust smoke fixture: {:?}",
                        manager.error
                    );
                    manager.submit(crate::lsp_manager::Operation::TrustWorkspace(true));
                }

                if self.files.has_pending_job() || !self.services.completion_ready(&self.model) {
                    return Ok(0);
                }

                let text = self.model.editor.buffer.text.to_string();
                let byte = text
                    .find("widget.com")
                    .ok_or_else(|| anyhow::anyhow!("LSP smoke fixture needs widget.com"))?
                    + "widget.".len();
                let start = text[..byte].chars().count();
                self.model.editor.set_mode(Mode::Insert);
                anyhow::ensure!(
                    self.input_enabled(),
                    "LSP smoke fixture could not accept editor input"
                );
                let range = self.model.to_utf16(start)..self.model.to_utf16(start + 3);
                self.replace_text_in_range(Some(range), "co", window, cx);

                Ok(1)
            }
            1 => {
                if let Some(panel) = &mut self.services.panel
                    && panel.kind == Kind::Completion
                    && let Some(i) = panel
                        .rows
                        .iter()
                        .position(|r| r.label.starts_with("compute"))
                {
                    panel.selected = i;
                    self.services.selection_changed(&self.model);
                    cx.notify();
                    return Ok(2);
                }

                if tick.is_multiple_of(30) {
                    let text = self.model.editor.buffer.text.to_string();

                    if let Some(byte) = text.find("widget.co") {
                        let start = text[..byte + "widget.".len()].chars().count();
                        let end = self.model.editor.buffer.cursor;
                        anyhow::ensure!(
                            (start + 2..=start + 3).contains(&end),
                            "LSP smoke cursor moved outside its completion prefix"
                        );
                        let replacement = if end - start == 2 { "com" } else { "co" };

                        let range = self.model.to_utf16(start)..self.model.to_utf16(end);
                        self.replace_text_in_range(Some(range), replacement, window, cx);
                    }
                }

                Ok(1)
            }
            2 => {
                anyhow::ensure!(
                    !self.popup.bounds.is_empty(),
                    "real completion dropdown did not prepaint"
                );
                window.resize(size(px(620.), px(380.)));
                self.press_smoke_key("f1", window, cx)?;
                Ok(20)
            }
            20 => {
                if self.services.resolving_selected() {
                    return Ok(20);
                }

                anyhow::ensure!(
                    self.popup.documentation_only && !self.popup.bounds.is_empty(),
                    "completion documentation did not prepaint"
                );
                anyhow::ensure!(
                    self.services
                        .panel
                        .as_ref()
                        .is_some_and(|p| p.rows[p.selected].detail.contains("Computes")),
                    "real completion documentation unavailable"
                );
                self.press_smoke_key("f1", window, cx)?;
                self.press_smoke_key("enter", window, cx)?;

                Ok(3)
            }
            3 => {
                let text = self.model.editor.buffer.text.to_string();
                let Some(byte) = text.find("widget.compute(") else {
                    return Ok(3);
                };

                anyhow::ensure!(
                    self.model.editor.mode == Mode::Insert && !text.contains("${"),
                    "completion violated mode or inserted raw snippet syntax"
                );
                self.press_smoke_key("escape", window, cx)?;
                self.model.editor.buffer.cursor = text[..byte + "widget.co".len()].chars().count();
                self.reconcile_editor_state(cx);
                self.command("Hover".into(), window, cx);

                Ok(4)
            }
            4 => {
                if self.services.panel.as_ref().is_some_and(|p| {
                    p.kind == Kind::Hover && p.rows.iter().any(|r| r.label.contains("Computes"))
                }) {
                    return Ok(5);
                }

                // rust-analyzer can reject the first hover while indexing the
                // just-accepted completion. Retry only that transient response.
                if tick.is_multiple_of(5) && self.model.editor.message.contains("-32801") {
                    self.model.editor.message.clear();
                    self.command("Hover".into(), window, cx);
                }

                Ok(4)
            }
            5 => {
                if !self
                    .model
                    .editor
                    .buffer
                    .text
                    .to_string()
                    .contains("_wrong = (")
                {
                    anyhow::ensure!(!self.popup.bounds.is_empty(), "real hover did not prepaint");
                }

                if !self.services.diagnostic_reports().any(|report| {
                    report.revision == self.model.editor.buffer.revision && !report.items.is_empty()
                }) {
                    let text = self.model.editor.buffer.text.to_string();

                    if let Some(byte) = text.find("_wrong = ;") {
                        let at = text[..byte + "_wrong = ".len()].chars().count();
                        self.model.editor.buffer.cursor = at;
                        self.model.editor.set_mode(Mode::Insert);
                        self.replace_text_in_range(None, "(", window, cx);
                        self.press_smoke_key("escape", window, cx)?;
                    }

                    return Ok(5);
                }

                let text = self.model.editor.buffer.text.to_string();
                let byte = text
                    .find("_wrong")
                    .ok_or_else(|| anyhow::anyhow!("fixture needs _wrong diagnostic marker"))?;
                self.model.editor.buffer.cursor = text[..byte].chars().count();
                self.reconcile_editor_state(cx);
                self.services.diagnostics_at(&self.model);
                cx.notify();

                Ok(6)
            }
            6 => {
                anyhow::ensure!(
                    !self.popup.bounds.is_empty()
                        && self
                            .services
                            .panel
                            .as_ref()
                            .is_some_and(|p| p.rows.iter().any(|r| r.label.contains("[Error]"))),
                    "real diagnostic popup missing"
                );
                self.dismiss_popup();
                self.command("Commands".into(), window, cx);

                Ok(7)
            }
            7 => {
                anyhow::ensure!(
                    !self.popup.bounds.is_empty(),
                    "floating command picker missing"
                );
                let before = self.model.editor.buffer.text.clone();
                self.press_smoke_key("down", window, cx)?;
                self.press_smoke_key("escape", window, cx)?;
                anyhow::ensure!(
                    self.model.editor.buffer.text == before && self.services.panel.is_none(),
                    "picker dismissal changed text"
                );
                self.services.shutdown();

                Ok(8)
            }
            8 => Ok(if self.services.stopped() { 9 } else { 8 }),
            _ => Ok(9),
        }
    }

    fn html_lsp_smoke_step(
        &mut self,
        stage: u8,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<u8> {
        use crate::{gui::services::Kind, lsp_manager::Operation};

        match stage {
            0 => {
                let manager = &mut self.services.manager;
                anyhow::ensure!(
                    manager.error.is_none(),
                    "HTML smoke manager: {:?}",
                    manager.error
                );
                if self.files.has_pending_job() || !manager.loaded || manager.busy {
                    return Ok(0);
                }
                if !manager
                    .snapshot
                    .statuses
                    .get("html-language-server")
                    .is_some_and(|status| status.managed)
                {
                    manager.submit(Operation::Install("html-language-server".into()));
                    return Ok(0);
                }
                if !manager.snapshot.trusted {
                    manager.submit(Operation::TrustWorkspace(true));
                    return Ok(0);
                }
                if !self.services.completion_ready(&self.model) {
                    return Ok(0);
                }
                self.command("VSplit".into(), window, cx);
                anyhow::ensure!(
                    self.model.panes.neighbor(false).is_some(),
                    "HTML completion smoke requires two panes"
                );
                let buffer = &mut self.model.editor.buffer;
                anyhow::ensure!(
                    buffer.text == "<but",
                    "HTML smoke fixture must contain <but"
                );
                buffer.cursor = buffer.text.len_chars();
                self.model.editor.set_mode(Mode::Insert);
                anyhow::ensure!(
                    self.input_enabled(),
                    "HTML smoke fixture could not accept input"
                );
                self.reconcile_editor_state(cx);
                self.press_smoke_key("ctrl-space", window, cx)?;
                window.refresh();
                Ok(1)
            }
            1 => {
                if let Some(panel) = &mut self.services.panel
                    && panel.kind == Kind::Completion
                    && let Some(index) = panel
                        .rows
                        .iter()
                        .position(|row| row.label.starts_with("button"))
                {
                    panel.selected = index;
                    self.services.selection_changed(&self.model);
                    cx.notify();
                    return Ok(2);
                }
                Ok(1)
            }
            2 => {
                if self.popup.bounds.is_empty() || self.services.panel.is_none() {
                    window.refresh();
                    return Ok(2);
                }
                let caret = self
                    .caret_bounds()
                    .ok_or_else(|| anyhow::anyhow!("Focused pane has no caret geometry"))?;
                anyhow::ensure!(
                    self.viewport
                        .bounds
                        .is_some_and(|bounds| bounds.contains(&caret.origin)),
                    "Completion caret is outside the focused pane"
                );
                self.press_smoke_key("enter", window, cx)?;
                Ok(3)
            }
            _ if self
                .model
                .editor
                .buffer
                .text
                .to_string()
                .starts_with("<button") =>
            {
                let owner = self.model.id();
                self.command("PreviousPane".into(), window, cx);
                anyhow::ensure!(
                    self.model.id() == owner && self.model.editor.buffer.text == "<button",
                    "The other pane did not receive the accepted real completion"
                );
                Ok(9)
            }
            _ => Ok(3),
        }
    }

    pub(in crate::gui) fn smoke_shutdown(&mut self, cx: &mut Context<Self>) {
        self.finish_quit(cx);
    }

    pub(in crate::gui) fn smoke_cursor_motion(
        &mut self,
        tick: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        self.dismiss_popup();

        if tick == 0 {
            self.model.editor.set_mode(Mode::Normal);
            self.model.editor.buffer.cursor = self
                .model
                .editor
                .buffer
                .text
                .line_to_char(10.min(self.model.editor.buffer.text.len_lines() - 1));
            self.reconcile_editor_state(cx);
            return Ok(());
        }

        self.key(
            &KeyDownEvent {
                keystroke: Keystroke::parse(if tick % 16 < 8 { "right" } else { "left" })?,
                is_held: false,
            },
            window,
            cx,
        );

        Ok(())
    }

    pub(in crate::gui) fn smoke_summary(&self, cx: &App) -> String {
        format!(
            "painted_frames={} document_id={} chars={} lines={} cached_rows={} busy={} error={} message={} shaped_rows={} reused_rows={} cursor_frames={} cursor_active={}\n",
            self.painted_frames,
            self.model.editor.document_id,
            self.model.editor.buffer.text.len_chars(),
            self.model.editor.buffer.text.len_lines(),
            self.viewport.cache.as_ref().map_or(0, |c| c.lines.len()),
            self.files.has_pending_job(),
            self.model.editor.error,
            self.model.editor.message,
            self.viewport.shaped_rows,
            self.viewport.reused_rows,
            self.cursor.read(cx).frames,
            self.cursor.read(cx).active()
        )
    }
}
