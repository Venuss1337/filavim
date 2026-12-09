//! Palette RGB values with no rendering dependency: FilaVim's own Fathom palettes,
//! the official Cyberdream palettes and the 15 official Rosé Pine Moon colors
//! (<https://rosepinetheme.com/palette/>).

/// FilaVim's default "Fathom" palettes: deep-water ink, frosted glass and a soft aurora.
///
/// Values were derived from OKLCH targets. Code roles share a narrow lightness band so no
/// token dominates, and each variant keeps code text at or above 4.4:1 against its own
/// glass composited over the brightest default backdrop glow.
#[derive(Clone, Copy, Debug)]
pub struct Fathom {
    /// Opaque window base beneath the backdrop.
    pub ink: u32,
    /// Island glass tint (editor, explorer and status surfaces).
    pub glass: u32,
    /// Raised tint for floating surfaces.
    pub raised: u32,
    /// Backdrop glow colors, brightest first.
    pub glow: [u32; 3],
    pub text: u32,
    pub secondary: u32,
    pub muted: u32,
    pub faint: u32,
    pub accent: u32,
    pub keyword: u32,
    pub statement: u32,
    pub function: u32,
    pub type_name: u32,
    pub string: u32,
    pub number: u32,
    pub constant: u32,
    pub boolean: u32,
    pub operator: u32,
    pub preprocessor: u32,
    pub punctuation: u32,
    pub comment: u32,
    pub error: u32,
    pub warning: u32,
    pub info: u32,
    pub hint: u32,
    pub success: u32,
}

impl Fathom {
    pub const DARK: Self = Self {
        ink: 0x040814,
        glass: 0x0d131e,
        raised: 0x151c29,
        glow: [0x008e84, 0x2864a8, 0x5f3c91],
        text: 0xe1e7ee,
        secondary: 0xacb5c3,
        muted: 0x818b9c,
        faint: 0x5c6471,
        accent: 0x5bd9c6,
        keyword: 0xc3a1f7,
        statement: 0xee88b7,
        function: 0x7fc3ff,
        type_name: 0xe9cc86,
        string: 0x8edfa4,
        number: 0xfaad7d,
        constant: 0xfd9993,
        boolean: 0x72d6e2,
        operator: 0xaaadd7,
        preprocessor: 0x6cd1cd,
        punctuation: 0x8e99ab,
        comment: 0x808c9d,
        error: 0xf97373,
        warning: 0xf6c869,
        info: 0x7bbcf9,
        hint: 0x6cd6ca,
        success: 0x82db9c,
    };
    /// Lower chroma and a lifted base for long sessions in bright rooms.
    pub const MUTED: Self = Self {
        ink: 0x111722,
        glass: 0x1a212c,
        raised: 0x222936,
        glow: [0x307672, 0x415e8a, 0x60497b],
        text: 0xd6dbe3,
        secondary: 0xa9b2be,
        muted: 0x8a93a1,
        faint: 0x686f7c,
        accent: 0x74c9bd,
        keyword: 0xbba4e1,
        statement: 0xdd95b4,
        function: 0x8dbde8,
        type_name: 0xdac593,
        string: 0x98d1a6,
        number: 0xe5ad8b,
        constant: 0xe69f9a,
        boolean: 0x87cbd4,
        operator: 0xa9abca,
        preprocessor: 0x81c6c3,
        punctuation: 0x939cab,
        comment: 0x8993a1,
        error: 0xe88381,
        warning: 0xe5c37e,
        info: 0x89b9e8,
        hint: 0x81cbc2,
        success: 0x92cfa1,
    };
    pub const LIGHT: Self = Self {
        ink: 0xeaf1f8,
        glass: 0xf7fafe,
        raised: 0xfbfeff,
        glow: [0x97e2d8, 0xcbc3f5, 0xfdd5b8],
        text: 0x1d2534,
        secondary: 0x475061,
        muted: 0x5d6777,
        faint: 0x8b939f,
        accent: 0x007b74,
        keyword: 0x713dab,
        statement: 0xaf316c,
        function: 0x0a64b2,
        type_name: 0x935a0f,
        string: 0x1b763a,
        number: 0xb04d0f,
        constant: 0xb83835,
        boolean: 0x007286,
        operator: 0x626396,
        preprocessor: 0x007374,
        punctuation: 0x525b6c,
        comment: 0x64707f,
        error: 0xc92f30,
        warning: 0xa06108,
        info: 0x1b6ab6,
        hint: 0x00746d,
        success: 0x137738,
    };

    pub fn variant(variant: crate::appearance::Variant) -> Self {
        match variant {
            crate::appearance::Variant::Dark => Self::DARK,
            crate::appearance::Variant::Muted => Self::MUTED,
            crate::appearance::Variant::Light => Self::LIGHT,
        }
    }
}

/// The 15 official Rosé Pine Moon roles.
#[derive(Clone, Copy)]
#[repr(usize)]
pub enum Moon {
    Base,
    Surface,
    Overlay,
    Muted,
    Subtle,
    Text,
    Love,
    Gold,
    Rose,
    Pine,
    Foam,
    Iris,
    HighlightLow,
    HighlightMed,
    HighlightHigh,
}

/// Entries follow the discriminant order of `Moon` for direct role lookup.
pub const MOON: [(&str, u32); 15] = [
    ("base", 0x232136),
    ("surface", 0x2a273f),
    ("overlay", 0x393552),
    ("muted", 0x6e6a86),
    ("subtle", 0x908caa),
    ("text", 0xe0def4),
    ("love", 0xeb6f92),
    ("gold", 0xf6c177),
    ("rose", 0xea9a97),
    ("pine", 0x3e8fb0),
    ("foam", 0x9ccfd8),
    ("iris", 0xc4a7e7),
    ("highlight_low", 0x2a283e),
    ("highlight_med", 0x44415a),
    ("highlight_high", 0x56526e),
];

impl Moon {
    pub fn name(self) -> &'static str {
        MOON[self as usize].0
    }

    pub fn rgb(self) -> u32 {
        MOON[self as usize].1
    }

    pub fn resolve(self, overrides: &std::collections::BTreeMap<String, String>) -> u32 {
        overrides
            .get(self.name())
            .and_then(|value| u32::from_str_radix(value.trim_start_matches('#'), 16).ok())
            .filter(|value| MOON.iter().any(|(_, official)| official == value))
            .unwrap_or_else(|| self.rgb())
    }
}

/// Official Cyberdream palettes, upstream colors.lua (MIT, Scott McKendry).
#[derive(Clone, Copy, Debug)]
pub struct Cyber {
    pub bg: u32,
    pub bg_alt: u32,
    pub bg_highlight: u32,
    pub fg: u32,
    pub grey: u32,
    pub blue: u32,
    pub green: u32,
    pub cyan: u32,
    pub red: u32,
    pub yellow: u32,
    pub magenta: u32,
    pub pink: u32,
    pub orange: u32,
    pub purple: u32,
}

impl Cyber {
    pub const DARK: Self = Self {
        bg: 0x16181a,
        bg_alt: 0x1e2124,
        bg_highlight: 0x3c4048,
        fg: 0xffffff,
        grey: 0x7b8496,
        blue: 0x5ea1ff,
        green: 0x5eff6c,
        cyan: 0x5ef1ff,
        red: 0xff6e5e,
        yellow: 0xf1ff5e,
        magenta: 0xff5ef1,
        pink: 0xff5ea0,
        orange: 0xffbd5e,
        purple: 0xbd5eff,
    };
    pub const MUTED: Self = Self {
        blue: 0x78a8e8,
        green: 0x7ee088,
        cyan: 0x7ed8e8,
        red: 0xe8796f,
        yellow: 0xe3c875,
        magenta: 0xe878d8,
        pink: 0xe878a8,
        orange: 0xe3a875,
        purple: 0xb07ee8,
        ..Self::DARK
    };
    pub const LIGHT: Self = Self {
        bg: 0xffffff,
        bg_alt: 0xeaeaea,
        bg_highlight: 0xacacac,
        fg: 0x16181a,
        grey: 0x7b8496,
        blue: 0x0057d1,
        green: 0x008b0c,
        cyan: 0x008c99,
        red: 0xd11500,
        yellow: 0x997b00,
        magenta: 0xd100bf,
        pink: 0xf40064,
        orange: 0xd17c00,
        purple: 0xa018ff,
    };

    pub fn variant(variant: crate::appearance::Variant) -> Self {
        match variant {
            crate::appearance::Variant::Dark => Self::DARK,
            crate::appearance::Variant::Muted => Self::MUTED,
            crate::appearance::Variant::Light => Self::LIGHT,
        }
    }
}

/// Cyberdream util.blend: weight belongs to the first color; channels floor.
pub fn blend(first: u32, second: u32, weight: f32) -> u32 {
    let mut rgb = 0;

    for shift in [16, 8, 0] {
        let first_channel = ((first >> shift) & 255) as f32;
        let second_channel = ((second >> shift) & 255) as f32;
        let channel = first_channel * weight + second_channel * (1. - weight);
        rgb |= (channel.floor() as u32) << shift;
    }

    rgb
}

/// WCAG 2 contrast ratio between two opaque sRGB colors.
pub fn contrast(first: u32, second: u32) -> f32 {
    fn luminance(rgb: u32) -> f32 {
        let channel = |shift: u32| {
            let value = ((rgb >> shift) & 255) as f32 / 255.;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    }

    let (first, second) = (luminance(first), luminance(second));
    (first.max(second) + 0.05) / (first.min(second) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fathom_code_text_stays_readable_on_glass_over_the_brightest_glow() {
        for (name, palette, glass_alpha) in [
            ("dark", Fathom::DARK, 0.82),
            ("muted", Fathom::MUTED, 0.82),
            ("light", Fathom::LIGHT, 0.82),
        ] {
            // Worst default case: island glass over the brightest backdrop glow at full strength.
            let glass = blend(palette.glass, palette.glow[0], glass_alpha);

            for (role, color) in [
                ("text", palette.text),
                ("comment", palette.comment),
                ("keyword", palette.keyword),
                ("statement", palette.statement),
                ("function", palette.function),
                ("type", palette.type_name),
                ("string", palette.string),
                ("number", palette.number),
                ("constant", palette.constant),
                ("boolean", palette.boolean),
                ("operator", palette.operator),
                ("preprocessor", palette.preprocessor),
                ("error", palette.error),
                ("accent", palette.accent),
            ] {
                let ratio = contrast(color, glass);
                assert!(ratio >= 4.4, "{name} {role} contrast {ratio:.2}");
            }

            assert!(contrast(palette.text, glass) >= 9., "{name} body text");
        }
    }

    #[test]
    fn contrast_matches_wcag_reference_values() {
        assert!((contrast(0xffffff, 0x000000) - 21.).abs() < 0.01);
        assert!((contrast(0x777777, 0xffffff) - 4.48).abs() < 0.01);
        assert_eq!(contrast(0x123456, 0x123456), 1.);
    }
}
