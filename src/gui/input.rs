use crate::key::{KeyCode, KeyEvent, KeyModifiers};
use gpui::Keystroke;

/// Text arrives through GPUI's native input handler. This translates bindings only.
pub fn translate(keystroke: &Keystroke) -> Option<KeyEvent> {
    if keystroke.modifiers.platform {
        return None;
    }

    let mut modifiers = KeyModifiers::NONE;
    if keystroke.modifiers.control {
        modifiers |= KeyModifiers::CONTROL;
    }
    if keystroke.modifiers.alt {
        modifiers |= KeyModifiers::ALT;
    }
    if keystroke.modifiers.shift {
        modifiers |= KeyModifiers::SHIFT;
    }
    let code = match keystroke.key.as_str() {
        "escape" => KeyCode::Esc,
        "enter" => KeyCode::Enter,
        "tab" => KeyCode::Tab,
        "backspace" => KeyCode::Backspace,
        "delete" => KeyCode::Delete,
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "pageup" => KeyCode::PageUp,
        "pagedown" => KeyCode::PageDown,
        "space" => KeyCode::Char(' '),
        "f1" => KeyCode::F(1),
        key_name => {
            let layout_text = keystroke
                .key_char
                .as_deref()
                .filter(|s| s.chars().count() == 1)
                .unwrap_or(key_name);
            let mut chars = layout_text.chars();
            let c = chars.next()?;
            if chars.next().is_some() {
                return None;
            }

            let binding_char = if modifiers.contains(KeyModifiers::SHIFT) && c.is_ascii_lowercase()
            {
                c.to_ascii_uppercase()
            } else {
                c
            };
            KeyCode::Char(binding_char)
        }
    };

    Some(KeyEvent::new(code, modifiers))
}
