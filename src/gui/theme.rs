//! GPUI semantic colors resolved from shared palettes and appearance settings.
//!
//! [`crate::palette`] owns palette RGB values; [`crate::appearance`] owns portable
//! settings. Resolve [`Theme`] when settings change, not while painting each row.
use crate::{
    config::Config,
    palette::{Cyber, Moon, blend},
    syntax::Token,
};
use gpui::{Hsla, rgb};

/// Resolved once on settings changes; the renderer uses semantic roles only.
#[derive(Clone, Copy)]
pub struct Theme {
    pub base: Hsla,
    pub surface: Hsla,
    pub chrome: Hsla,
    pub active_tab: Hsla,
    pub sidebar: Hsla,
    pub overlay: Hsla,
    pub editor: Hsla,
    pub muted: Hsla,
    pub text: Hsla,
    pub accent: Hsla,
    pub selection: Hsla,
    pub popup_selection: Hsla,
    pub error: Hsla,
    pub success: Hsla,
    pub secondary: Hsla,
    pub border: Hsla,
    pub popup_border: Hsla,
    pub warning: Hsla,
    pub info: Hsla,
    pub hint: Hsla,
    pub active_line: Hsla,
    pub gutter: Hsla,
    pub cursor: Hsla,
    pub matched: Hsla,
    pub punctuation: Hsla,
    pub search: Hsla,
    pub search_text: Hsla,
    pub italic_comments: bool,
    string: Hsla,
    number: Hsla,
    function: Hsla,
    keyword: Hsla,
    type_color: Hsla,
    constant: Hsla,
    boolean: Hsla,
    operator: Hsla,
    statement: Hsla,
    preprocessor: Hsla,
    // Indexed by the protocol's one-based CompletionItemKind number.
    kinds: [Hsla; 26],
    modes: [Hsla; 4],
}

impl Theme {
    pub fn mode(&self, mode: crate::editor::Mode) -> Hsla {
        use crate::editor::Mode;
        self.modes[match mode {
            Mode::Normal => 0,
            Mode::Insert => 1,
            Mode::Visual => 2,
            _ => 3,
        }]
    }

    pub fn token(&self, token: Token) -> Hsla {
        match token {
            Token::Comment => self.muted,
            Token::String => self.string,
            Token::Number => self.number,
            Token::Constant => self.constant,
            Token::Boolean => self.boolean,
            Token::Keyword => self.keyword,
            Token::Type => self.type_color,
            Token::Function => self.function,
            Token::Operator => self.operator,
            Token::Statement => self.statement,
            Token::Preprocessor => self.preprocessor,
            Token::Parameter | Token::Property => self.text,
        }
    }

    pub fn completion_kind(&self, kind: usize) -> Hsla {
        self.kinds.get(kind).copied().unwrap_or(self.secondary)
    }

    pub fn diagnostic(&self, severity: u32) -> Hsla {
        match severity {
            1 => self.error,
            2 => self.warning,
            4 => self.hint,
            _ => self.info,
        }
    }

    pub fn new(config: &Config) -> Self {
        let options = &config.appearance;
        let color = |value: u32| -> Hsla {
            let mut color: Hsla = rgb(value).into();
            color.s *= options.saturation;
            color
        };
        let moon = |role: Moon| color(role.resolve(&config.theme));
        let cyber = options
            .name
            .map_or(config.theme_name == "cyberdream", |name| {
                name == crate::appearance::ThemeName::Cyberdream
            });
        let palette = Cyber::variant(options.variant);
        let mut theme = if cyber {
            Self {
                base: color(palette.bg),
                surface: color(palette.bg_alt),
                chrome: color(palette.bg_alt),
                active_tab: color(palette.bg_highlight),
                sidebar: color(palette.bg_alt),
                overlay: color(palette.bg),
                editor: color(palette.bg),
                muted: color(palette.grey),
                text: color(palette.fg),
                accent: color(palette.cyan),
                selection: color(palette.bg_highlight),
                popup_selection: color(palette.bg_highlight),
                error: color(palette.red),
                success: color(palette.green),
                secondary: color(palette.grey),
                border: color(palette.bg_highlight),
                popup_border: color(blend(palette.bg_highlight, palette.grey, 0.7)),
                warning: color(palette.yellow),
                info: color(palette.blue),
                hint: color(palette.cyan),
                active_line: color(palette.bg_highlight),
                gutter: color(blend(palette.bg_highlight, palette.fg, 0.9)),
                cursor: color(palette.fg),
                matched: color(palette.cyan),
                punctuation: color(palette.fg),
                search: color(palette.fg),
                search_text: color(palette.bg_alt),
                italic_comments: options.italic_comments,
                string: color(palette.green),
                number: color(palette.orange),
                function: color(palette.blue),
                keyword: color(palette.orange),
                type_color: color(palette.purple),
                constant: color(palette.pink),
                boolean: color(palette.cyan),
                operator: color(palette.purple),
                statement: color(palette.magenta),
                preprocessor: color(palette.cyan),
                kinds: [color(palette.fg); 26],
                modes: [
                    color(palette.blue),
                    color(palette.green),
                    color(palette.purple),
                    color(palette.cyan),
                ],
            }
        } else {
            Self {
                base: moon(Moon::Base),
                surface: moon(Moon::Surface),
                chrome: moon(Moon::Surface),
                active_tab: moon(Moon::HighlightMed),
                sidebar: moon(Moon::Surface),
                overlay: moon(Moon::Overlay),
                editor: moon(Moon::Base),
                muted: moon(Moon::Muted),
                text: moon(Moon::Text),
                accent: moon(Moon::Iris),
                selection: moon(Moon::HighlightMed),
                popup_selection: moon(Moon::HighlightMed),
                error: moon(Moon::Love),
                success: moon(Moon::Foam),
                secondary: moon(Moon::Subtle),
                border: moon(Moon::HighlightHigh),
                popup_border: moon(Moon::HighlightHigh),
                warning: moon(Moon::Gold),
                info: moon(Moon::Foam),
                hint: moon(Moon::Iris),
                active_line: moon(Moon::HighlightLow),
                gutter: moon(Moon::Muted),
                cursor: moon(Moon::Text),
                matched: moon(Moon::Foam),
                punctuation: moon(Moon::Subtle),
                search: moon(Moon::HighlightMed),
                search_text: moon(Moon::Text),
                italic_comments: options.italic_comments,
                string: moon(Moon::Gold),
                number: moon(Moon::Rose),
                function: moon(Moon::Pine),
                keyword: moon(Moon::Iris),
                type_color: moon(Moon::Foam),
                constant: moon(Moon::Rose),
                boolean: moon(Moon::Rose),
                operator: moon(Moon::Subtle),
                statement: moon(Moon::Iris),
                preprocessor: moon(Moon::Love),
                kinds: [moon(Moon::Foam); 26],
                modes: [
                    moon(Moon::Pine),
                    moon(Moon::Foam),
                    moon(Moon::Iris),
                    moon(Moon::Foam),
                ],
            }
        };

        if cyber {
            for (kind, value) in [
                (1, palette.green),
                (2, palette.blue),
                (3, palette.blue),
                (4, palette.purple),
                (5, palette.green),
                (6, palette.orange),
                (7, palette.blue),
                (8, palette.blue),
                (9, palette.blue),
                (10, palette.red),
                (11, palette.orange),
                (12, palette.orange),
                (13, palette.orange),
                (14, palette.magenta),
                (15, palette.green),
                (16, palette.green),
                (17, palette.green),
                (18, palette.green),
                (19, palette.green),
                (20, palette.orange),
                (21, palette.pink),
                (22, palette.blue),
                (23, palette.green),
                (24, palette.magenta),
                (25, palette.pink),
            ] {
                theme.kinds[kind] = color(value);
            }
        }

        if options.transparent {
            // The root wallpaper already supplies the shared readability tint.
            theme.chrome = theme.chrome.opacity(0.);
            theme.active_tab = theme.active_tab.opacity(0.45);
            theme.editor = theme.base.opacity(options.surfaces.editor_opacity);
            theme.overlay = theme.overlay.opacity(options.surfaces.popup_opacity);
            theme.popup_selection = theme.popup_selection.opacity(0.35);
            theme.sidebar = theme.sidebar.opacity(options.surfaces.sidebar_opacity);
            // Keep large chrome quieter, but never fade its text or children.
            theme.surface = theme.surface.opacity(options.surfaces.popup_opacity);
            theme.active_line = theme.active_line.opacity(0.35);
        }

        theme
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(color: Hsla) -> u32 {
        let c: gpui::Rgba = color.into();
        ((c.r * 255.).round() as u32) << 16
            | ((c.g * 255.).round() as u32) << 8
            | (c.b * 255.).round() as u32
    }

    #[test]
    fn official_palettes_semantic_roles_and_transparency() {
        let t = Theme::new(&Config::default());
        assert_eq!(hex(t.base), Cyber::DARK.bg);
        assert_eq!(hex(t.text), Cyber::DARK.fg);

        for (token, expected) in [
            (Token::String, Cyber::DARK.green),
            (Token::Function, Cyber::DARK.blue),
            (Token::Type, Cyber::DARK.purple),
            (Token::Boolean, Cyber::DARK.cyan),
            (Token::Operator, Cyber::DARK.purple),
            (Token::Keyword, Cyber::DARK.orange),
            (Token::Constant, Cyber::DARK.pink),
            (Token::Statement, Cyber::DARK.magenta),
        ] {
            assert_eq!(hex(t.token(token)), expected);
        }

        assert_eq!(hex(t.diagnostic(1)), Cyber::DARK.red);
        assert_eq!(hex(t.diagnostic(2)), Cyber::DARK.yellow);
        assert_eq!(hex(t.diagnostic(3)), Cyber::DARK.blue);
        assert_eq!(hex(t.diagnostic(4)), Cyber::DARK.cyan);
        assert_eq!(hex(t.completion_kind(10)), Cyber::DARK.red);
        assert_eq!(
            hex(t.popup_border),
            blend(Cyber::DARK.bg_highlight, Cyber::DARK.grey, 0.7)
        );
        assert_eq!(t.text.a, 1.);
        assert_eq!(t.editor.a, 0.);
        assert_eq!(t.chrome.a, 0.);
        assert_eq!(t.sidebar.a, 0.);
        assert_eq!(t.active_tab.a, 0.45);
        assert_eq!(t.overlay.a, 0.30);
        assert_eq!(t.popup_selection.a, 0.35);

        for (mode, expected) in [
            (crate::editor::Mode::Normal, Cyber::DARK.blue),
            (crate::editor::Mode::Insert, Cyber::DARK.green),
            (crate::editor::Mode::Visual, Cyber::DARK.purple),
            (crate::editor::Mode::Command, Cyber::DARK.cyan),
        ] {
            assert_eq!(hex(t.mode(mode)), expected);
        }

        for (variant, expected) in [("light", Cyber::LIGHT), ("muted", Cyber::MUTED)] {
            let config =
                Config::parse(&format!("[theme]\nvariant='{variant}'\ntransparent=false")).unwrap();
            let t = Theme::new(&config);
            assert_eq!(hex(t.base), expected.bg);
            assert_eq!(hex(t.token(Token::String)), expected.green);
            assert_eq!(t.editor.a, 1.);
            assert_eq!(t.chrome.a, 1.);
            assert_eq!(t.active_tab.a, 1.);
            assert_eq!(t.overlay.a, 1.);
        }

        let t = Theme::new(&Config::parse("[theme]\nname='rose-pine-moon'").unwrap());
        assert_eq!(hex(t.base), Moon::Base.rgb());
        assert_eq!(hex(t.text), Moon::Text.rgb());
    }
}
