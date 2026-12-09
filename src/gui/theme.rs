//! GPUI semantic colors resolved from shared palettes and appearance settings.
//!
//! [`crate::palette`] owns palette RGB values; [`crate::appearance`] owns portable
//! settings. Every palette is first reduced to one [`Swatch`], so materials, states and
//! transparency are derived by a single rule set. Resolve [`Theme`] when settings change,
//! not while painting each row; rendering code reads roles, never hex literals.
use crate::{
    appearance::ThemeName,
    config::Config,
    palette::{Cyber, Fathom, Moon, blend},
    syntax::Token,
};
use gpui::{Hsla, black, rgb, white};

/// Resolved once on settings changes; the renderer uses semantic roles only.
///
/// Material roles (`editor`, `sidebar`, `overlay`) carry their glass alpha. Text roles
/// are always opaque so translucency never fades content.
#[derive(Clone, Copy)]
pub struct Theme {
    /// Light palettes use soft slate shadows and a lighter scrim.
    pub is_light: bool,

    /// Primary content and focused labels.
    pub text: Hsla,
    /// Labels of inactive but available items.
    pub secondary: Hsla,
    /// Hints and metadata.
    pub muted: Hsla,
    /// Disabled items and line numbers.
    pub faint: Hsla,
    /// Focus, active indicators and primary actions.
    pub accent: Hsla,
    /// Foreground on an accent fill.
    pub on_accent: Hsla,

    /// Opaque window base beneath the backdrop.
    pub base: Hsla,
    /// Editor island glass; the active tab and pane headers share it.
    pub editor: Hsla,
    /// Explorer and status island glass.
    pub sidebar: Hsla,
    /// Floating surfaces: completion, pickers, dialogs and notifications.
    pub overlay: Hsla,
    /// Dims the workspace behind modal dialogs.
    pub scrim: Hsla,
    /// One-pixel rim around islands and floating surfaces.
    pub edge: Hsla,
    /// Light catching the top edge of glass.
    pub shine: Hsla,
    /// Hairline separators inside a surface.
    pub border: Hsla,
    /// Outline of floating surfaces.
    pub popup_border: Hsla,
    pub shadow: Hsla,

    pub hover: Hsla,
    /// Text selection in the editor.
    pub selection: Hsla,
    /// Selected row of a list or picker.
    pub popup_selection: Hsla,
    pub active_line: Hsla,
    /// Veil drawn over panes without focus.
    pub inactive_pane: Hsla,
    pub search: Hsla,
    pub search_active: Hsla,
    pub search_text: Hsla,
    /// Query matches inside completion and picker labels.
    pub matched: Hsla,
    pub cursor: Hsla,
    /// Line numbers outside the cursor row.
    pub gutter: Hsla,
    pub punctuation: Hsla,

    pub error: Hsla,
    pub warning: Hsla,
    pub info: Hsla,
    pub hint: Hsla,
    pub success: Hsla,

    /// Backdrop glow colors, brightest first; the backdrop owns their placement.
    pub glow: [Hsla; 3],
    pub italic_comments: bool,

    comment: Hsla,
    string: Hsla,
    number: Hsla,
    function: Hsla,
    keyword: Hsla,
    type_name: Hsla,
    constant: Hsla,
    boolean: Hsla,
    operator: Hsla,
    statement: Hsla,
    preprocessor: Hsla,
    // Indexed by the protocol's one-based CompletionItemKind number.
    kinds: [Hsla; 26],
    modes: [Hsla; 4],
}

/// Palette colors before materials and transparency are applied.
struct Swatch {
    is_light: bool,
    ink: u32,
    glass: u32,
    raised: u32,
    glow: [u32; 3],
    text: u32,
    secondary: u32,
    muted: u32,
    faint: u32,
    accent: u32,
    comment: u32,
    punctuation: u32,
    string: u32,
    number: u32,
    function: u32,
    keyword: u32,
    type_name: u32,
    constant: u32,
    boolean: u32,
    operator: u32,
    statement: u32,
    preprocessor: u32,
    error: u32,
    warning: u32,
    info: u32,
    hint: u32,
    success: u32,
    /// Normal, Insert, Visual and the remaining modes.
    modes: [u32; 4],
    /// Upstream completion-kind colors, when the palette defines its own.
    kinds: Option<[u32; 26]>,
}

impl Swatch {
    fn fathom(palette: Fathom, is_light: bool) -> Self {
        Self {
            is_light,
            ink: palette.ink,
            glass: palette.glass,
            raised: palette.raised,
            glow: palette.glow,
            text: palette.text,
            secondary: palette.secondary,
            muted: palette.muted,
            faint: palette.faint,
            accent: palette.accent,
            comment: palette.comment,
            punctuation: palette.punctuation,
            string: palette.string,
            number: palette.number,
            function: palette.function,
            keyword: palette.keyword,
            type_name: palette.type_name,
            constant: palette.constant,
            boolean: palette.boolean,
            operator: palette.operator,
            statement: palette.statement,
            preprocessor: palette.preprocessor,
            error: palette.error,
            warning: palette.warning,
            info: palette.info,
            hint: palette.hint,
            success: palette.success,
            modes: [
                palette.accent,
                palette.string,
                palette.keyword,
                palette.type_name,
            ],
            kinds: None,
        }
    }

    fn cyberdream(palette: Cyber, is_light: bool) -> Self {
        let mut kinds = [palette.fg; 26];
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
            kinds[kind] = value;
        }

        Self {
            is_light,
            ink: palette.bg,
            glass: palette.bg,
            raised: palette.bg_alt,
            glow: [palette.cyan, palette.blue, palette.purple],
            text: palette.fg,
            secondary: blend(palette.fg, palette.grey, 0.35),
            muted: palette.grey,
            faint: blend(palette.bg_highlight, palette.grey, 0.5),
            accent: palette.cyan,
            comment: palette.grey,
            punctuation: palette.fg,
            string: palette.green,
            number: palette.orange,
            function: palette.blue,
            keyword: palette.orange,
            type_name: palette.purple,
            constant: palette.pink,
            boolean: palette.cyan,
            operator: palette.purple,
            statement: palette.magenta,
            preprocessor: palette.cyan,
            error: palette.red,
            warning: palette.yellow,
            info: palette.blue,
            hint: palette.cyan,
            success: palette.green,
            modes: [palette.blue, palette.green, palette.purple, palette.cyan],
            kinds: Some(kinds),
        }
    }

    fn moon(overrides: &std::collections::BTreeMap<String, String>) -> Self {
        let moon = |role: Moon| role.resolve(overrides);
        Self {
            is_light: false,
            ink: moon(Moon::Base),
            glass: moon(Moon::Base),
            raised: moon(Moon::Surface),
            glow: [moon(Moon::Iris), moon(Moon::Pine), moon(Moon::Love)],
            text: moon(Moon::Text),
            secondary: moon(Moon::Subtle),
            muted: moon(Moon::Muted),
            faint: moon(Moon::HighlightHigh),
            accent: moon(Moon::Iris),
            comment: moon(Moon::Muted),
            punctuation: moon(Moon::Subtle),
            string: moon(Moon::Gold),
            number: moon(Moon::Rose),
            function: moon(Moon::Pine),
            keyword: moon(Moon::Iris),
            type_name: moon(Moon::Foam),
            constant: moon(Moon::Rose),
            boolean: moon(Moon::Rose),
            operator: moon(Moon::Subtle),
            statement: moon(Moon::Iris),
            preprocessor: moon(Moon::Love),
            error: moon(Moon::Love),
            warning: moon(Moon::Gold),
            info: moon(Moon::Foam),
            hint: moon(Moon::Iris),
            success: moon(Moon::Foam),
            modes: [
                moon(Moon::Pine),
                moon(Moon::Foam),
                moon(Moon::Iris),
                moon(Moon::Foam),
            ],
            kinds: None,
        }
    }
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
            Token::Comment => self.comment,
            Token::String => self.string,
            Token::Number => self.number,
            Token::Constant => self.constant,
            Token::Boolean => self.boolean,
            Token::Keyword => self.keyword,
            Token::Type => self.type_name,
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
        let swatch = match config.theme_name() {
            ThemeName::Fathom => Swatch::fathom(
                Fathom::variant(options.variant),
                options.variant == crate::appearance::Variant::Light,
            ),
            ThemeName::Cyberdream => Swatch::cyberdream(
                Cyber::variant(options.variant),
                options.variant == crate::appearance::Variant::Light,
            ),
            ThemeName::RosePineMoon => Swatch::moon(&config.theme),
        };
        Self::derive(&swatch, options)
    }

    fn derive(swatch: &Swatch, options: &crate::appearance::ThemeConfig) -> Self {
        let color = |value: u32| -> Hsla {
            let mut color: Hsla = rgb(value).into();
            color.s *= options.saturation;
            color
        };
        let text = color(swatch.text);
        let ink = color(swatch.ink);
        let glass = color(swatch.glass);
        let raised = color(swatch.raised);
        let (editor, sidebar, overlay) = if options.transparent {
            let surfaces = &options.surfaces;
            (
                glass.opacity(surfaces.editor_opacity),
                glass.opacity(surfaces.sidebar_opacity),
                raised.opacity(surfaces.popup_opacity),
            )
        } else {
            (glass, glass, raised)
        };
        let warning = color(swatch.warning);
        // Light glass reads through slate rims and shadows; dark glass through light rims.
        let (rim, shade) = if swatch.is_light {
            (text, text)
        } else {
            (white(), black())
        };

        let kind_colors = swatch.kinds.unwrap_or_else(|| {
            let mut kinds = [swatch.secondary; 26];
            for (kind, value) in [
                (1, swatch.muted),
                (2, swatch.function),
                (3, swatch.function),
                (4, swatch.function),
                (5, swatch.preprocessor),
                (6, swatch.secondary),
                (7, swatch.type_name),
                (8, swatch.type_name),
                (9, swatch.keyword),
                (10, swatch.preprocessor),
                (11, swatch.number),
                (12, swatch.number),
                (13, swatch.type_name),
                (14, swatch.keyword),
                (15, swatch.statement),
                (16, swatch.statement),
                (17, swatch.secondary),
                (18, swatch.secondary),
                (19, swatch.secondary),
                (20, swatch.constant),
                (21, swatch.constant),
                (22, swatch.type_name),
                (23, swatch.warning),
                (24, swatch.operator),
                (25, swatch.type_name),
            ] {
                kinds[kind] = value;
            }
            kinds
        });

        Self {
            is_light: swatch.is_light,
            text,
            secondary: color(swatch.secondary),
            muted: color(swatch.muted),
            faint: color(swatch.faint),
            accent: color(swatch.accent),
            on_accent: ink,
            base: ink,
            editor,
            sidebar,
            overlay,
            scrim: if swatch.is_light {
                text.opacity(0.22)
            } else {
                ink.opacity(0.58)
            },
            edge: rim.opacity(if swatch.is_light { 0.12 } else { 0.08 }),
            shine: if swatch.is_light {
                white().opacity(0.9)
            } else {
                white().opacity(0.16)
            },
            border: rim.opacity(if swatch.is_light { 0.10 } else { 0.07 }),
            popup_border: rim.opacity(if swatch.is_light { 0.16 } else { 0.12 }),
            shadow: shade.opacity(if swatch.is_light { 0.16 } else { 0.5 }),
            hover: text.opacity(if swatch.is_light { 0.05 } else { 0.06 }),
            selection: color(swatch.function).opacity(if swatch.is_light { 0.2 } else { 0.3 }),
            popup_selection: color(swatch.accent).opacity(if swatch.is_light {
                0.13
            } else {
                0.16
            }),
            active_line: text.opacity(0.045),
            inactive_pane: ink.opacity(if swatch.is_light { 0.32 } else { 0.3 }),
            search: warning.opacity(if swatch.is_light { 0.2 } else { 0.24 }),
            search_active: warning.opacity(if swatch.is_light { 0.4 } else { 0.5 }),
            search_text: text,
            matched: color(swatch.accent),
            cursor: text,
            gutter: color(swatch.faint),
            punctuation: color(swatch.punctuation),
            error: color(swatch.error),
            warning,
            info: color(swatch.info),
            hint: color(swatch.hint),
            success: color(swatch.success),
            glow: swatch.glow.map(color),
            italic_comments: options.italic_comments,
            comment: color(swatch.comment),
            string: color(swatch.string),
            number: color(swatch.number),
            function: color(swatch.function),
            keyword: color(swatch.keyword),
            type_name: color(swatch.type_name),
            constant: color(swatch.constant),
            boolean: color(swatch.boolean),
            operator: color(swatch.operator),
            statement: color(swatch.statement),
            preprocessor: color(swatch.preprocessor),
            kinds: kind_colors.map(color),
            modes: swatch.modes.map(color),
        }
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
    fn fathom_default_roles_materials_and_modes() {
        let t = Theme::new(&Config::default());
        let palette = Fathom::DARK;
        assert!(!t.is_light);
        assert_eq!(hex(t.base), palette.ink);
        assert_eq!(hex(t.text), palette.text);

        for (token, expected) in [
            (Token::Comment, palette.comment),
            (Token::String, palette.string),
            (Token::Function, palette.function),
            (Token::Type, palette.type_name),
            (Token::Keyword, palette.keyword),
            (Token::Statement, palette.statement),
            (Token::Constant, palette.constant),
            (Token::Parameter, palette.text),
        ] {
            assert_eq!(hex(t.token(token)), expected);
        }

        assert_eq!(hex(t.diagnostic(1)), palette.error);
        assert_eq!(hex(t.diagnostic(2)), palette.warning);
        assert_eq!(hex(t.diagnostic(3)), palette.info);
        assert_eq!(hex(t.diagnostic(4)), palette.hint);
        assert_eq!(hex(t.completion_kind(3)), palette.function);
        assert_eq!(hex(t.completion_kind(7)), palette.type_name);
        assert_eq!(hex(t.completion_kind(99)), palette.secondary);

        // Glass alpha lives in material roles; content stays opaque.
        assert_eq!(t.text.a, 1.);
        assert_eq!(t.base.a, 1.);
        assert_eq!(t.editor.a, 0.82);
        assert_eq!(t.sidebar.a, 0.68);
        assert_eq!(t.overlay.a, 0.94);
        assert_eq!(hex(t.overlay), palette.raised);

        for (mode, expected) in [
            (crate::editor::Mode::Normal, palette.accent),
            (crate::editor::Mode::Insert, palette.string),
            (crate::editor::Mode::Visual, palette.keyword),
            (crate::editor::Mode::Command, palette.type_name),
        ] {
            assert_eq!(hex(t.mode(mode)), expected);
        }
    }

    #[test]
    fn variants_opaque_mode_and_legacy_palettes() {
        for (variant, expected) in [("light", Fathom::LIGHT), ("muted", Fathom::MUTED)] {
            let config =
                Config::parse(&format!("[theme]\nvariant='{variant}'\ntransparent=false")).unwrap();
            let t = Theme::new(&config);
            assert_eq!(t.is_light, variant == "light");
            assert_eq!(hex(t.base), expected.ink);
            assert_eq!(hex(t.token(Token::String)), expected.string);
            assert_eq!(t.editor.a, 1.);
            assert_eq!(t.sidebar.a, 1.);
            assert_eq!(t.overlay.a, 1.);
        }

        let t = Theme::new(&Config::parse("[theme]\nname='cyberdream'").unwrap());
        assert_eq!(hex(t.base), Cyber::DARK.bg);
        assert_eq!(hex(t.token(Token::Keyword)), Cyber::DARK.orange);
        assert_eq!(hex(t.completion_kind(10)), Cyber::DARK.red);
        assert_eq!(hex(t.mode(crate::editor::Mode::Normal)), Cyber::DARK.blue);

        let t = Theme::new(&Config::parse("[theme]\nname='rose-pine-moon'").unwrap());
        assert_eq!(hex(t.base), Moon::Base.rgb());
        assert_eq!(hex(t.text), Moon::Text.rgb());

        let t = Theme::new(&Config::parse("[theme]\nsaturation=0").unwrap());
        assert_eq!(t.accent.s, 0.);
    }
}
