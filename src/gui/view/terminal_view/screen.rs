//! Fixed-cell terminal painting and VT input mapping.

use super::*;
use crate::terminal::Cell;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor};

#[derive(Clone, Copy)]
pub(super) struct Geometry {
    pub bounds: Bounds<Pixels>,
    pub size: GridSize,
    pub cell_width: Pixels,
    pub cell_height: Pixels,
}

impl Default for Geometry {
    fn default() -> Self {
        Self {
            bounds: Bounds::default(),
            size: GridSize::default(),
            cell_width: px(9.),
            cell_height: px(20.),
        }
    }
}

impl Geometry {
    pub fn cell_bounds(self, row: usize, column: usize) -> Bounds<Pixels> {
        Bounds {
            origin: self.bounds.origin
                + point(
                    self.cell_width * column as f32,
                    self.cell_height * row as f32,
                ),
            size: size(self.cell_width, self.cell_height),
        }
    }

    pub fn cell_at(self, location: Point<Pixels>) -> Option<(usize, usize, bool)> {
        if self.bounds.size.width <= px(0.) || self.bounds.size.height <= px(0.) {
            return None;
        }
        let x = f32::from(location.x - self.bounds.origin.x) / f32::from(self.cell_width);
        let y = f32::from(location.y - self.bounds.origin.y) / f32::from(self.cell_height);
        let row = (y as usize).min(usize::from(self.size.rows) - 1);
        let column = (x as usize).min(usize::from(self.size.columns) - 1);
        Some((row, column, x.fract() >= 0.5))
    }
}

impl TerminalView {
    pub(super) fn prepare_grid(&mut self, bounds: Bounds<Pixels>, window: &Window) {
        let font_size = self.metrics.code;
        let width = shape(
            "M".into(),
            font_size,
            self.theme.text,
            Flags::empty(),
            window,
        )
        .width;
        let cell_width = width.max(px(1.));
        let cell_height = px((font_size * 1.25).ceil());
        let width = (bounds.size.width - px(space::MD * 2.)).max(px(0.));
        let height = (bounds.size.height - px(space::XS * 2.)).max(px(0.));
        let size = GridSize::new(
            (f32::from(width) / f32::from(cell_width)) as u16,
            (f32::from(height) / f32::from(cell_height)) as u16,
            f32::from(cell_width).round() as u16,
            f32::from(cell_height).round() as u16,
        );
        self.grid = Geometry {
            bounds: Bounds {
                origin: bounds.origin + point(px(space::MD), px(space::XS)),
                size: gpui::size(width, height),
            },
            cell_width,
            cell_height,
            size,
        };

        if let Some(tab) = self.tabs.get_mut(self.selected)
            && tab.requested_size != size
            && tab.session.status().live()
        {
            tab.requested_size = size;
            tab.session.resize(size);
        }
    }

    pub(super) fn paint_grid(&self, window: &mut Window, cx: &mut App) {
        let Some(frame) = &self.frame else { return };
        let grid = self.grid;
        let font_size = self.metrics.code;
        let theme = self.theme;
        window.with_content_mask(
            Some(ContentMask {
                bounds: grid.bounds,
            }),
            |window| {
                let mut cells = frame.cells.iter().peekable();
                while let Some(cell) = cells.next() {
                    let mut bounds = grid.cell_bounds(cell.row, cell.column);
                    let mut symbol = cell.symbol;
                    if cell.flags.intersects(
                        Flags::HIDDEN | Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER,
                    ) {
                        symbol = ' ';
                    }
                    let paint = CellPaint::new(cell, theme);
                    let mut text = String::new();
                    text.push(symbol);
                    if symbol != ' ' {
                        text.extend(cell.combining.iter());
                    }

                    // Runs of ASCII keep the normal output path close to one shape per line.
                    // Unicode clusters and wide cells start from their own grid coordinates.
                    if symbol.is_ascii()
                        && cell.combining.is_empty()
                        && !cell.flags.intersects(
                            Flags::WIDE_CHAR
                                | Flags::WIDE_CHAR_SPACER
                                | Flags::LEADING_WIDE_CHAR_SPACER,
                        )
                    {
                        let mut next_column = cell.column + 1;
                        while let Some(next) = cells.peek() {
                            if next.row != cell.row
                                || next.column != next_column
                                || !next.symbol.is_ascii()
                                || !next.combining.is_empty()
                                || next.flags.intersects(
                                    Flags::WIDE_CHAR
                                        | Flags::WIDE_CHAR_SPACER
                                        | Flags::LEADING_WIDE_CHAR_SPACER,
                                )
                                || CellPaint::new(next, theme) != paint
                            {
                                break;
                            }
                            text.push(if next.flags.contains(Flags::HIDDEN) {
                                ' '
                            } else {
                                next.symbol
                            });
                            next_column += 1;
                            cells.next();
                        }
                        bounds.size.width *= (next_column - cell.column) as f32;
                    }

                    if paint.background.a > 0. {
                        window.paint_quad(fill(bounds, paint.background));
                    }
                    if cell.flags.contains(Flags::WIDE_CHAR)
                        && let Some(spacer) = cells.peek()
                        && spacer.row == cell.row
                        && spacer.column == cell.column + 1
                        && spacer.flags.contains(Flags::WIDE_CHAR_SPACER)
                    {
                        // Lay down both cell backgrounds before painting the wide glyph.
                        let spacer_paint = CellPaint::new(spacer, theme);
                        if spacer_paint.background.a > 0. {
                            window.paint_quad(fill(
                                grid.cell_bounds(spacer.row, spacer.column),
                                spacer_paint.background,
                            ));
                        }
                        cells.next();
                    }
                    if !text.trim().is_empty()
                        || paint
                            .flags
                            .intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT)
                    {
                        let line = shape(
                            text.into(),
                            font_size,
                            paint.foreground,
                            paint.flags,
                            window,
                        );
                        let _ = line.paint(bounds.origin, grid.cell_height, window, cx);
                    }
                }

                if self.focus.is_focused(window)
                    && let Some((row, column, cursor)) = frame.cursor
                {
                    let mut geometry = grid.cell_bounds(row, column);
                    if let Some(marked) = &self.marked {
                        let line = shape(
                            marked.clone().into(),
                            font_size,
                            theme.text,
                            Flags::UNDERLINE,
                            window,
                        );
                        geometry.size.width = line.width;
                        window.paint_quad(fill(geometry, theme.base));
                        let _ = line.paint(geometry.origin, grid.cell_height, window, cx);
                    } else {
                        if cursor == CursorShape::Underline {
                            geometry.origin.y += geometry.size.height - px(2.);
                            geometry.size.height = px(2.);
                        } else if cursor == CursorShape::Beam {
                            geometry.size.width = px(2.);
                        }
                        window.paint_quad(fill(geometry, theme.cursor.opacity(0.62)));
                    }
                }
            },
        );
    }
}

#[derive(Clone, Copy, PartialEq)]
struct CellPaint {
    foreground: Hsla,
    background: Hsla,
    flags: Flags,
}

impl CellPaint {
    /// Colors for one cell. The neutral inks (ANSI black and white, and the
    /// default foreground) follow the theme's luminance so that they stay visible
    /// on its background. The theme also remaps fills, so on an opaque fill (badges,
    /// prompt segments) a neutral ink takes whichever of the theme's text and
    /// on-fill ink reads better, as accent-filled controls do. Hued foregrounds are
    /// the program's explicit choice and keep their color.
    fn new(cell: &Cell, theme: Theme) -> Self {
        let inverse = cell.flags.contains(Flags::INVERSE);
        let neutral = matches!(
            cell.foreground,
            Color::Named(
                NamedColor::Foreground
                    | NamedColor::BrightForeground
                    | NamedColor::Black
                    | NamedColor::BrightBlack
                    | NamedColor::White
                    | NamedColor::BrightWhite
            ) | Color::Indexed(0 | 7 | 8 | 15)
        );
        let mut foreground = ansi(cell.foreground, theme, false);
        let mut background = ansi(cell.background, theme, true);
        if inverse {
            std::mem::swap(&mut foreground, &mut background);
        }
        if cell.selected {
            background = theme.selection;
        }

        if foreground.a == 0. {
            // Inverse video of the default background. The selection is a
            // translucent wash, so selected text keeps the normal text color.
            foreground = if cell.selected {
                theme.text
            } else {
                theme.on_accent
            };
        } else if neutral
            && !inverse
            && !cell.selected
            && background.a > 0.
            && contrast(theme.on_accent, background) > contrast(foreground, background)
        {
            foreground = theme.on_accent;
        }
        if cell.flags.contains(Flags::DIM) {
            foreground = foreground.opacity(0.68);
        }
        let flags =
            cell.flags & (Flags::BOLD | Flags::ITALIC | Flags::ALL_UNDERLINES | Flags::STRIKEOUT);
        Self {
            foreground,
            background,
            flags,
        }
    }
}

/// WCAG contrast ratio between two opaque colors.
fn contrast(first: Hsla, second: Hsla) -> f32 {
    let luminance = |color: Hsla| {
        let color = Rgba::from(color);
        let linear = |channel: f32| {
            if channel <= 0.04045 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
    };
    let (first, second) = (luminance(first), luminance(second));
    (first.max(second) + 0.05) / (first.min(second) + 0.05)
}

fn shape(
    text: SharedString,
    font_size: f32,
    color: Hsla,
    flags: Flags,
    window: &Window,
) -> ShapedLine {
    let mut font = font(FONT_FAMILY);
    if flags.contains(Flags::BOLD) {
        font.weight = FontWeight::BOLD;
    }
    if flags.contains(Flags::ITALIC) {
        font.style = FontStyle::Italic;
    }
    let run = TextRun {
        len: text.len(),
        font,
        color,
        background_color: None,
        underline: flags
            .intersects(Flags::ALL_UNDERLINES)
            .then_some(UnderlineStyle {
                thickness: px(1.),
                color: Some(color),
                wavy: flags.contains(Flags::UNDERCURL),
            }),
        strikethrough: flags
            .contains(Flags::STRIKEOUT)
            .then_some(StrikethroughStyle {
                thickness: px(1.),
                color: Some(color),
            }),
    };
    window
        .text_system()
        .shape_line(text, px(font_size), &[run], None)
}

fn ansi(color: Color, theme: Theme, background: bool) -> Hsla {
    let index = match color {
        Color::Spec(value) => {
            return rgb((u32::from(value.r) << 16)
                | (u32::from(value.g) << 8)
                | u32::from(value.b))
            .into();
        }
        Color::Indexed(index) => usize::from(index),
        Color::Named(NamedColor::Background) if background => return theme.base.opacity(0.),
        Color::Named(NamedColor::Background) => return theme.base,
        Color::Named(NamedColor::Cursor) => return theme.cursor,
        Color::Named(NamedColor::BrightForeground | NamedColor::Foreground) => return theme.text,
        Color::Named(NamedColor::DimForeground) => return theme.muted,
        Color::Named(color) if (color as usize) >= (NamedColor::DimBlack as usize) => {
            (color as usize).saturating_sub(NamedColor::DimBlack as usize)
        }
        Color::Named(color) => color as usize,
    };
    match index {
        0..=15 => {
            let first = if background { theme.base } else { theme.muted };
            let last = if background {
                theme.secondary
            } else {
                theme.text
            };
            let accent = [
                first,
                theme.error,
                theme.success,
                theme.warning,
                theme.info,
                theme.token(crate::syntax::Token::Keyword),
                theme.accent,
                last,
            ][index % 8];
            if index < 8 || background {
                accent
            } else {
                accent.opacity(0.95)
            }
        }
        16..=231 => {
            let step = |coordinate| {
                if coordinate == 0 {
                    0
                } else {
                    55 + 40 * coordinate
                }
            };
            let value = (index - 16) as u32;
            rgb((step(value / 36) << 16) | (step(value / 6 % 6) << 8) | step(value % 6)).into()
        }
        _ => {
            let value = 8 + 10 * (index.min(255) as u32 - 232);
            rgb((value << 16) | (value << 8) | value).into()
        }
    }
}

pub(super) fn paste(text: &str, bracketed: bool) -> Vec<u8> {
    let mut bytes = Vec::new();
    if bracketed {
        bytes.extend(b"\x1b[200~");
    }
    let mut previous_cr = false;
    for ch in text.chars() {
        if ch == '\n' && previous_cr {
            previous_cr = false;
            continue;
        }
        previous_cr = ch == '\r';

        // Clipboard text should not be able to end bracketed paste or inject a
        // terminal escape sequence. Treat CR/LF as one logical newline.
        if matches!(ch, '\r' | '\n') {
            bytes.push(if bracketed { b'\n' } else { b'\r' });
        } else if ch == '\t' || !ch.is_control() {
            bytes.extend(ch.encode_utf8(&mut [0; 4]).as_bytes());
        }
        if bytes.len() > 64 * 1024 {
            break; // Let Session reject the entire oversized operation.
        }
    }
    if bracketed {
        bytes.extend(b"\x1b[201~");
    }
    bytes
}

pub(super) fn encode_key(key: &Keystroke, mode: TermMode) -> Option<Vec<u8>> {
    let modifiers = key.modifiers;
    if modifiers.platform || modifiers.control && modifiers.alt && key.key_char.is_some() {
        return None;
    }
    let modifier = 1
        + u8::from(modifiers.shift)
        + 2 * u8::from(modifiers.alt)
        + 4 * u8::from(modifiers.control);

    let movement = match key.key.as_str() {
        "up" => Some('A'),
        "down" => Some('B'),
        "right" => Some('C'),
        "left" => Some('D'),
        "home" => Some('H'),
        "end" => Some('F'),
        _ => None,
    };
    if let Some(letter) = movement {
        let sequence = if modifier > 1 {
            format!("\x1b[1;{modifier}{letter}")
        } else if mode.contains(TermMode::APP_CURSOR) {
            format!("\x1bO{letter}")
        } else {
            format!("\x1b[{letter}")
        };
        return Some(sequence.into_bytes());
    }

    let number = match key.key.as_str() {
        "insert" => Some(2),
        "delete" => Some(3),
        "pageup" => Some(5),
        "pagedown" => Some(6),
        "f5" => Some(15),
        "f6" => Some(17),
        "f7" => Some(18),
        "f8" => Some(19),
        "f9" => Some(20),
        "f10" => Some(21),
        "f11" => Some(23),
        "f12" => Some(24),
        _ => None,
    };
    if let Some(number) = number {
        let sequence = if modifier == 1 {
            format!("\x1b[{number}~")
        } else {
            format!("\x1b[{number};{modifier}~")
        };
        return Some(sequence.into_bytes());
    }

    if let Some(letter) = match key.key.as_str() {
        "f1" => Some('P'),
        "f2" => Some('Q'),
        "f3" => Some('R'),
        "f4" => Some('S'),
        _ => None,
    } {
        return Some(
            if modifier == 1 {
                format!("\x1bO{letter}")
            } else {
                format!("\x1b[1;{modifier}{letter}")
            }
            .into_bytes(),
        );
    }

    let mut result = Vec::new();
    if modifiers.alt {
        result.push(0x1b);
    }
    let byte = match key.key.as_str() {
        "enter" => b'\r',
        "backspace" if modifiers.control => 0x08,
        "backspace" => 0x7f,
        "tab" if modifiers.shift => return Some(b"\x1b[Z".to_vec()),
        "tab" => b'\t',
        "escape" => 0x1b,
        "space" if modifiers.control => 0,
        name if modifiers.control => {
            let bytes = name.as_bytes();
            match bytes {
                [letter @ (b'a'..=b'z' | b'A'..=b'Z' | b'['..=b'_')] => letter & 0x1f,
                _ => return None,
            }
        }
        _ if modifiers.alt => {
            let text = key.key_char.as_deref().unwrap_or(&key.key);
            if text.chars().count() != 1 {
                return None;
            }
            result.extend(text.as_bytes());
            return Some(result);
        }
        _ => return None,
    };
    result.push(byte);
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn terminal_keys_follow_application_mode_and_leave_printable_input_to_ime() {
        let key = |sequence| Keystroke::parse(sequence).unwrap();
        assert_eq!(
            encode_key(&key("up"), TermMode::APP_CURSOR).as_deref(),
            Some(&b"\x1bOA"[..])
        );
        assert_eq!(
            encode_key(&key("ctrl-left"), TermMode::empty()).as_deref(),
            Some(&b"\x1b[1;5D"[..])
        );
        assert_eq!(
            encode_key(&key("ctrl-c"), TermMode::empty()).as_deref(),
            Some(&b"\x03"[..])
        );
        assert_eq!(encode_key(&key("a"), TermMode::empty()), None);
    }

    fn cell(foreground: Color, background: Color, flags: Flags, selected: bool) -> Cell {
        Cell {
            row: 0,
            column: 0,
            symbol: 'x',
            combining: Vec::new(),
            foreground,
            background,
            flags,
            selected,
        }
    }

    #[test]
    fn text_on_fills_uses_the_theme_ink_and_selection_keeps_it_readable() {
        let theme = Theme::new(&crate::config::Config::default());
        let default_foreground = Color::Named(NamedColor::Foreground);
        let default_background = Color::Named(NamedColor::Background);
        let black = Color::Named(NamedColor::Black);
        let green = Color::Named(NamedColor::Green);
        let paint = |foreground, background, flags, selected| {
            CellPaint::new(&cell(foreground, background, flags, selected), theme)
        };

        // ANSI black on the default background, or on ANSI black, stays a visible
        // low-emphasis gray.
        let plain = paint(black, default_background, Flags::empty(), false);
        assert_eq!(plain.foreground, theme.muted);
        let hidden = paint(black, black, Flags::empty(), false);
        assert_eq!(hidden.background, theme.base);
        assert_eq!(hidden.foreground, theme.muted);

        // Prompt segments and test badges put black text on a colored fill.
        for black in [black, Color::Indexed(0)] {
            let badge = paint(black, green, Flags::empty(), false);
            assert_eq!(badge.background, theme.success);
            assert_eq!(badge.foreground, theme.on_accent);
        }

        // White and default text on a fill read in either theme: the dark theme's
        // pastel red takes the dark ink and the light theme's deep red light ink.
        let mut light = crate::config::Config::default();
        light.appearance.variant = crate::appearance::Variant::Light;
        let light = Theme::new(&light);
        let red = Color::Named(NamedColor::Red);
        for theme in [theme, light] {
            for white in [
                Color::Named(NamedColor::BrightWhite),
                Color::Indexed(15),
                default_foreground,
            ] {
                let badge = CellPaint::new(&cell(white, red, Flags::empty(), false), theme);
                assert_eq!(badge.background, theme.error);
                assert_eq!(badge.foreground, theme.on_accent);
            }
        }
        let plain_white = paint(
            Color::Named(NamedColor::White),
            default_background,
            Flags::empty(),
            false,
        );
        assert_eq!(plain_white.foreground, theme.text);

        // A hued foreground is the program's explicit choice.
        let hued = paint(red, green, Flags::empty(), false);
        assert_eq!(hued.foreground, theme.error);

        // Inverse video puts ink on the text color, and selection uses the editor's
        // selection role with text that stays legible on it.
        let inverse = paint(
            default_foreground,
            default_background,
            Flags::INVERSE,
            false,
        );
        assert_eq!(inverse.background, theme.text);
        assert_eq!(inverse.foreground, theme.on_accent);

        let selected = paint(default_foreground, default_background, Flags::INVERSE, true);
        assert_eq!(selected.background, theme.selection);
        assert_eq!(selected.foreground, theme.text);

        let selected_badge = paint(black, green, Flags::empty(), true);
        assert_eq!(selected_badge.background, theme.selection);
        assert_eq!(selected_badge.foreground, theme.muted);
    }

    #[test]
    fn paste_cannot_inject_bracket_terminators() {
        assert_eq!(
            paste("a\r\nb\x1b[201~", true),
            b"\x1b[200~a\nb[201~\x1b[201~"
        );
        assert_eq!(paste("a\r\nb\nc", false), b"a\rb\rc");
    }
}
