//! Movement settings share the Reference focus and lifetime. A draft belongs
//! only to this surface. Documents keep using their live keymaps until save succeeds.
mod controls;

use super::*;
use crate::{
    config::{Config, Keybindings},
    input::{
        key_name,
        movement::{Change, actions},
    },
    key::KeyCode,
};

const MODES: [(Mode, &str); 4] = [
    (Mode::Normal, "Normal"),
    (Mode::Visual, "Visual"),
    (Mode::Insert, "Insert"),
    (Mode::Explorer, "Explorer"),
];
const MAX_STROKES: usize = 4;

pub(super) struct Movement {
    mode: Mode,
    row: usize,
    slot: usize,
    scroll: ScrollHandle,
    defaults: Keymap,
    draft: Option<Change>,
    error: Option<String>,
    _activation: Subscription,
}

impl Movement {
    fn select_mode(&mut self, mode: Mode) {
        self.cancel();
        self.mode = mode;
        self.row = 0;
        self.slot = 0;
        self.scroll.set_offset(Point::default());
    }

    fn cancel(&mut self) {
        self.draft = None;
        self.error = None;
    }

    fn selected(&self) -> (Action, &'static str) {
        actions(self.mode)[self.row]
    }

    fn record(&mut self, keys: &Keymap, row: usize, slot: usize) {
        self.row = row;
        self.slot = slot;
        let sequences = keys.sequences(self.mode, self.selected().0);
        self.draft = Some(Change::Assign {
            previous: sequences.get(slot).map(|key| (*key).into()),
            sequence: String::new(),
        });
        self.error = None;
        self.reveal_draft();
    }

    fn reveal_draft(&self) {
        // GPUI scrolls against the previous frame's bounds. A row at the
        // bottom of the list would disappear behind the new capture strip.
        let bounds = self.scroll.bounds();
        if self
            .scroll
            .bounds_for_item(self.row)
            .is_some_and(|item| item.bottom() + self.scroll.offset().y > bounds.bottom() - px(100.))
        {
            self.scroll.scroll_to_top_of_item(self.row);
        } else {
            self.scroll.scroll_to_item(self.row);
        }
    }

    fn ready(&self) -> bool {
        self.error.is_none()
            && match &self.draft {
                Some(Change::Assign { sequence, .. }) => !sequence.is_empty(),
                Some(_) => true,
                None => false,
            }
    }

    fn prepare(&self, model: &Model, change: &Change) -> anyhow::Result<Keybindings> {
        model.keymap.movement_change(
            &self.defaults,
            &model.editor.config.keybindings,
            self.mode,
            self.selected().0,
            change,
        )
    }

    fn reset(&mut self, model: &Model, row: usize) {
        self.row = row;
        self.slot = 0;
        self.draft = Some(Change::Reset);
        self.error = self
            .prepare(model, &Change::Reset)
            .err()
            .map(|error| error.to_string());
        self.reveal_draft();
    }

    fn remove(&mut self, keys: &Keymap) {
        if let Some(key) = keys.sequences(self.mode, self.selected().0).get(self.slot) {
            self.draft = Some(Change::Remove((*key).into()));
            self.error = None;
            self.reveal_draft();
        }
    }

    fn capture(&mut self, stroke: &Keystroke, model: &Model) {
        let Some(Change::Assign { sequence, .. }) = &mut self.draft else {
            return;
        };
        if stroke.key == "backspace" && stroke.modifiers == Modifiers::none() {
            sequence.truncate(sequence.rfind(' ').unwrap_or(0));
        } else {
            let key = match captured_key(stroke, self.mode, &model.editor.config) {
                Ok(key) => key,
                Err(reason) => {
                    self.error = Some(reason.into());
                    return;
                }
            };
            if sequence.split_whitespace().count() >= MAX_STROKES {
                self.error = Some("Up to four keys. Use Backspace to shorten the sequence.".into());
                return;
            }
            if !sequence.is_empty() {
                sequence.push(' ');
            }
            sequence.push_str(&key);
        }
        self.error = if sequence.is_empty() {
            None
        } else {
            model
                .keymap
                .check_assignment(&self.defaults, self.mode, sequence)
                .err()
                .map(|error| error.to_string())
        };
    }
}

/// Keep native accelerators and the platform text path out of every stroke,
/// including later keys of a sequence. Use the same translation as modal input.
fn captured_key(k: &Keystroke, mode: Mode, config: &Config) -> Result<String, &'static str> {
    let m = k.modifiers;
    if m.platform || m.function || (m.control && m.alt) {
        return Err("System and AltGr combinations are unavailable.");
    }
    if matches!(
        k.key.as_str(),
        "escape" | "enter" | "tab" | "backspace" | "f1" | "f3"
    ) || m.control
        && matches!(
            k.key.as_str(),
            "f" | "h" | "e" | "w" | "space" | "o" | "s" | "c" | "x" | "v"
        )
        || m.alt && k.key == "space"
    {
        return Err("This shortcut is reserved. Try another key.");
    }
    let key = input::translate(k).ok_or("Unsupported key. Try a letter or a navigation key.")?;
    if let KeyCode::Char(c) = key.code {
        if c.is_control() || (m.shift && c == ' ') {
            return Err("This combination has no distinct binding.");
        }
        if !m.control && !m.alt {
            if mode == Mode::Insert {
                return Err("Insert needs this key for typing. Try Ctrl with an arrow.");
            }
            let pairs = &config.pairs;
            if mode == Mode::Visual
                && pairs.enabled
                && pairs.surround
                && (matches!(c, '(' | '[' | '{' | '"' | '\'' | '`')
                    || pairs
                        .languages
                        .values()
                        .flatten()
                        .any(|pair| pair.starts_with(c)))
            {
                return Err("This key surrounds selected text in Visual mode.");
            }
        }
    }
    Ok(key_name(key))
}

impl EditorView {
    pub(in crate::gui::view) fn open_movement(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_reference(window, cx);
        let activation = cx.observe_window_activation(window, |view, window, cx| {
            if !window.is_window_active()
                && let Some(settings) = view.movement_mut()
            {
                settings.cancel();
                cx.notify();
            }
        });
        if let Some(reference) = &mut self.reference {
            reference.movement = Some(Movement {
                mode: Mode::Normal,
                row: 0,
                slot: 0,
                scroll: ScrollHandle::new(),
                defaults: Keymap::defaults(),
                draft: None,
                error: None,
                _activation: activation,
            });
        }
    }

    fn movement_mut(&mut self) -> Option<&mut Movement> {
        self.reference.as_mut()?.movement.as_mut()
    }

    /// A click may still belong to a row from the previously displayed mode.
    fn movement_row_context(&mut self, mode: Mode) -> Option<(&mut Movement, &Model)> {
        let settings = self.reference.as_mut()?.movement.as_mut()?;
        (settings.mode == mode && !self.tool_busy).then_some((settings, &self.model))
    }

    pub(super) fn movement_key(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(settings) = self.reference.as_mut().and_then(|r| r.movement.as_mut()) else {
            return;
        };
        let plain = key.modifiers == Modifiers::none();
        let name = key.key.as_str();
        if settings.draft.is_some() {
            match name {
                "escape" => settings.cancel(),
                "enter" if plain => self.save_movement(cx),
                _ => settings.capture(key, &self.model),
            }
            return;
        }

        let rows = actions(settings.mode);
        let keys = &self.model.keymap;
        let current = keys.sequences(settings.mode, settings.selected().0);
        match name {
            "escape" => self.close_reference(window, cx),
            "w" if key.modifiers.control || key.modifiers.platform => {
                self.close_reference(window, cx)
            }
            "tab" => {
                let mode = MODES.iter().position(|&(m, _)| m == settings.mode).unwrap();
                let step = if key.modifiers.shift {
                    MODES.len() - 1
                } else {
                    1
                };
                settings.select_mode(MODES[(mode + step) % MODES.len()].0);
            }
            "up" | "down" | "home" | "end" => {
                settings.row = match name {
                    "up" => settings.row.saturating_sub(1),
                    "down" => (settings.row + 1).min(rows.len() - 1),
                    "home" => 0,
                    _ => rows.len() - 1,
                };
                settings.slot = 0;
                settings.scroll.scroll_to_item(settings.row);
            }
            "left" => settings.slot = settings.slot.saturating_sub(1),
            "right" => settings.slot = (settings.slot + 1).min(current.len()),
            _ if self.tool_busy => {}
            "enter" if plain => settings.record(keys, settings.row, settings.slot),
            "delete" if plain => settings.remove(keys),
            "r" if plain
                && current
                    != settings
                        .defaults
                        .sequences(settings.mode, settings.selected().0) =>
            {
                settings.reset(&self.model, settings.row);
            }
            _ => {}
        }
    }

    fn save_movement(&mut self, cx: &mut Context<Self>) {
        let Some(settings) = self.reference.as_mut().and_then(|r| r.movement.as_mut()) else {
            return;
        };
        let Some(change) = &settings.draft else {
            return;
        };
        if self.tool_busy || !settings.ready() {
            return;
        }
        let updated = match settings.prepare(&self.model, change) {
            Ok(updated) => updated,
            Err(error) => {
                settings.error = Some(error.to_string());
                cx.notify();
                return;
            }
        };
        let expected = self.model.editor.config.keybindings.clone();
        let path = self.settings_path.clone();
        let label = settings.selected().1;
        settings.cancel();
        settings.slot = 0;
        self.tool_busy = true;
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { crate::setup::save_keybindings(&path, &expected, &updated) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                view.tool_busy = false;
                let result = result.and_then(|saved| {
                    // External changes outside the keymap still follow the normal
                    // restart policy. Never restart services for a shortcut edit.
                    let mut config = view.model.editor.config.clone();
                    config.keybindings = saved.keybindings;
                    view.model.configure(config)
                });
                match result {
                    Ok(()) => view
                        .model
                        .editor
                        .notify(format!("Saved shortcuts for {label}"), false),
                    Err(error) => view.toast(
                        crate::gui::toast::Category::Error,
                        "Shortcut not saved",
                        &error.to_string(),
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn movement_capture_respects_native_shortcuts_typing_and_visual_surround() {
        let mut config = Config::default();
        config
            .pairs
            .languages
            .insert("txt".into(), vec!["<>".into()]);
        let capture = |key, mode| captured_key(&Keystroke::parse(key).unwrap(), mode, &config);
        for key in [
            "ctrl-w",
            "ctrl-shift-s",
            "ctrl-f",
            "ctrl-tab",
            "ctrl-e",
            "ctrl-o",
            "ctrl-space",
            "ctrl-v",
            "ctrl-alt-k",
            "f1",
            "f3",
            "f9",
            "escape",
            "tab",
        ] {
            assert!(capture(key, Mode::Normal).is_err(), "{key}");
        }
        for key in ["a", "shift-a", "space", "."] {
            assert!(capture(key, Mode::Insert).is_err(), "{key}");
        }
        for key in ["(", "[", "<"] {
            assert!(capture(key, Mode::Visual).is_err(), "{key}");
            assert!(capture(key, Mode::Normal).is_ok(), "{key}");
        }
        assert_eq!(capture("ctrl-left", Mode::Insert).unwrap(), "ctrl-left");
        assert_eq!(capture("shift-j", Mode::Visual).unwrap(), "shift-j");
    }
}
