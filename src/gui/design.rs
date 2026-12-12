//! Fathom design system: spacing, radii, type scale and shared surface recipes.
//!
//! Views compose these primitives instead of repeating literals; colors always come
//! from [`Theme`] roles. *Islands* are the docked glass surfaces of the shell (editor,
//! explorer, status). *Floating* surfaces (popups, pickers, dialogs, notifications)
//! are raised above them with a rim, a shadow and a nearly opaque fill. Neither fades
//! its text, and none of these helpers schedule frames except [`enter`] while it runs.
use super::{FONT_FAMILY, theme::Theme};
use gpui::{prelude::*, *};
use std::time::Duration;

/// Proportional system font for chrome; code and icons keep [`FONT_FAMILY`].
pub const UI_FONT: &str = ".SystemUIFont";

/// Gap between islands, where the backdrop shows through.
pub const GAP: f32 = 6.;

/// Spacing scale in logical pixels.
pub mod space {
    pub const XXS: f32 = 2.;
    pub const XS: f32 = 4.;
    pub const SM: f32 = 6.;
    pub const MD: f32 = 8.;
    pub const LG: f32 = 12.;
    pub const XL: f32 = 16.;
}

/// Corner radii in logical pixels.
pub mod radius {
    /// Keycaps, badges and selection pills inside rows.
    pub const SM: f32 = 4.;
    /// Buttons, rows and tabs.
    pub const MD: f32 = 7.;
    /// Islands and floating surfaces.
    pub const LG: f32 = 10.;
}

/// Type and shell sizes derived from the configured editor font size, so chrome
/// scales with the accessibility setting users already have.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    /// Editor font size; code-bearing lists use it as well.
    pub code: f32,
    /// Chrome labels.
    pub ui: f32,
    /// Hints, badges, counters and keycaps.
    pub small: f32,
    /// Dialog and section titles.
    pub title: f32,
    pub title_bar: f32,
    pub status_bar: f32,
    /// Explorer and menu rows.
    pub row: f32,
    /// Icon box beside chrome text.
    pub icon: f32,
}

impl Metrics {
    pub fn new(font_size: f32) -> Self {
        let ui = (font_size * 0.75).clamp(12., 18.);
        Self {
            code: font_size,
            ui,
            small: (ui - 1.5).max(11.),
            title: ui + 2.5,
            title_bar: (ui * 3.).floor(),
            status_bar: (ui * 2.2).round(),
            row: (ui * 1.95).round(),
            icon: (ui * 1.15).round(),
        }
    }
}

/// A glyph centered in a `size` square.
///
/// Agave Nerd Font Mono draws icons as 0.5em squares between the baseline and half the
/// em height, with 0.75em ascent and 0.25em descent. Rendering at twice the box size
/// with a line height equal to the box therefore fills the box exactly.
pub fn icon(glyph: char, size: f32, color: Hsla) -> Div {
    div()
        .flex_shrink_0()
        .w(px(size))
        .h(px(size))
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .font_family(FONT_FAMILY)
        .text_size(px(size * 2.))
        .line_height(px(size))
        .text_color(color)
        .child(glyph.to_string())
}

/// Light catching the top rim of glass, strongest at the top-left.
fn shine(theme: &Theme) -> Div {
    div()
        .absolute()
        .top(px(-1.))
        .left(px(radius::LG))
        .right(px(radius::LG))
        .h(px(1.))
        .bg(linear_gradient(
            90.,
            linear_color_stop(theme.shine, 0.),
            linear_color_stop(theme.shine.opacity(0.), 1.),
        ))
}

/// A docked glass surface of the shell. `material` is one of the theme's glass roles.
pub fn island(theme: &Theme, material: Hsla) -> Div {
    div()
        .relative()
        .bg(material)
        .rounded(px(radius::LG))
        .border_1()
        .border_color(theme.edge)
        .child(shine(theme))
}

/// A raised surface above the shell: nearly opaque fill, rim and soft shadow.
pub fn floating(theme: &Theme) -> Div {
    div()
        .relative()
        .bg(theme.overlay)
        .rounded(px(radius::LG))
        .border_1()
        .border_color(theme.popup_border)
        .shadow(vec![
            BoxShadow {
                color: theme.shadow,
                offset: point(px(0.), px(18.)),
                blur_radius: px(44.),
                spread_radius: px(-8.),
            },
            BoxShadow {
                color: theme.shadow.opacity(0.5),
                offset: point(px(0.), px(2.)),
                blur_radius: px(6.),
                spread_radius: px(0.),
            },
        ])
        .child(shine(theme))
}

/// One key of a shortcut, such as `Esc` or `Ctrl`.
pub fn keycap(theme: &Theme, label: &str, metrics: Metrics) -> Div {
    div()
        .flex_shrink_0()
        .px(px(space::XS + 1.))
        .h(px(metrics.small + 7.))
        .min_w(px(metrics.small + 7.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(radius::SM))
        .border_1()
        .border_color(theme.border)
        .bg(theme.hover)
        .font_family(UI_FONT)
        .text_size(px(metrics.small - 0.5))
        .line_height(px(metrics.small + 5.))
        .text_color(theme.secondary)
        .child(label.to_string())
}

/// Keycap labels for a keymap sequence: `"space f f"` becomes `Space F F` and
/// `"ctrl-shift-k"` becomes `Ctrl+Shift+K`, one cap per chord.
pub fn keycap_labels(sequence: &str) -> Vec<String> {
    sequence
        .split(' ')
        .filter(|chord| !chord.is_empty())
        .map(|chord| {
            let mut rest = chord;
            let mut parts = Vec::new();
            for (prefix, label) in [("ctrl-", "Ctrl"), ("alt-", "Alt"), ("shift-", "Shift")] {
                if let Some(stripped) = rest.strip_prefix(prefix)
                    && !stripped.is_empty()
                {
                    parts.push(label.to_string());
                    rest = stripped;
                }
            }
            parts.push(match rest {
                "space" => "Space".into(),
                "esc" => "Esc".into(),
                "enter" => "Enter".into(),
                "tab" => "Tab".into(),
                "backspace" => "Backspace".into(),
                "delete" => "Del".into(),
                "pageup" => "PgUp".into(),
                "pagedown" => "PgDn".into(),
                "home" => "Home".into(),
                "end" => "End".into(),
                "up" => "↑".into(),
                "down" => "↓".into(),
                "left" => "←".into(),
                "right" => "→".into(),
                key => key.to_uppercase(),
            });
            parts.join("+")
        })
        .collect()
}

/// A shortcut followed by what it does, for footers and empty states.
pub fn hint(theme: &Theme, keys: &[&str], label: &str, metrics: Metrics) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(space::XS))
        .children(keys.iter().map(|key| keycap(theme, key, metrics)))
        .child(
            div()
                .ml(px(space::XXS))
                .text_size(px(metrics.small))
                .text_color(theme.muted)
                .whitespace_nowrap()
                .child(label.to_string()),
        )
}

/// A small tinted pill carrying a count or status.
pub fn badge(text: impl Into<SharedString>, color: Hsla, metrics: Metrics) -> Div {
    div()
        .flex_shrink_0()
        .px(px(space::SM))
        .h(px(metrics.small + 6.))
        .flex()
        .items_center()
        .rounded(px(metrics.small))
        .bg(color.opacity(0.16))
        .text_color(color)
        .text_size(px(metrics.small - 0.5))
        .font_weight(FontWeight::MEDIUM)
        .child(text.into())
}

/// Visual weight of a [`button`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonKind {
    /// The recommended action: accent fill.
    Primary,
    /// Neutral alternatives.
    Secondary,
    /// Actions that discard work or replace files.
    Danger,
}

/// A text button. `focused` marks the keyboard selection with an accent ring.
pub fn button(
    theme: &Theme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    focused: bool,
    metrics: Metrics,
) -> Stateful<Div> {
    let hover = match kind {
        ButtonKind::Primary => theme.accent.opacity(0.85),
        ButtonKind::Secondary => theme.hover.alpha(theme.hover.a * 2.),
        ButtonKind::Danger => theme.error.alpha(0.22),
    };
    button_face(theme, id, label, kind, focused, metrics)
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
}

/// A [`button`] that cannot be pressed now: dimmed, without hover feedback.
pub fn disabled_button(
    theme: &Theme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    metrics: Metrics,
) -> Stateful<Div> {
    button_face(theme, id, label, kind, false, metrics).opacity(0.42)
}

fn button_face(
    theme: &Theme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    focused: bool,
    metrics: Metrics,
) -> Stateful<Div> {
    let (fill, text) = match kind {
        ButtonKind::Primary => (theme.accent, theme.on_accent),
        ButtonKind::Secondary => (theme.hover, theme.text),
        ButtonKind::Danger => (theme.error.alpha(0.14), theme.error),
    };
    // The keyboard ring sits outside the border; a filled button needs a wider one.
    let (ring, spread) = if kind == ButtonKind::Primary {
        (0.4, 3.)
    } else {
        (0.35, 2.)
    };
    div()
        .id(id)
        .flex_shrink_0()
        .h(px(metrics.ui * 2.3))
        .px(px(space::LG + 2.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(radius::MD))
        .border_1()
        .border_color(if focused || kind == ButtonKind::Primary {
            theme.accent
        } else {
            theme.border
        })
        .when(focused, |button| {
            button.shadow(vec![BoxShadow {
                color: theme.accent.opacity(ring),
                offset: point(px(0.), px(0.)),
                blur_radius: px(0.),
                spread_radius: px(spread),
            }])
        })
        .bg(fill)
        .text_color(text)
        .font_family(UI_FONT)
        .text_size(px(metrics.ui))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .child(label.into())
}

/// Group shared by every [`icon_button`]; GPUI resolves a group name to the nearest
/// ancestor that declared it, so sibling buttons do not light each other up.
const ICON_BUTTON: &str = "icon-button";

/// An icon-only button whose glyph brightens over a tint on hover.
pub fn icon_button(
    theme: &Theme,
    id: impl Into<ElementId>,
    glyph: char,
    metrics: Metrics,
) -> Stateful<Div> {
    let tint = theme.hover.alpha(theme.hover.a * 2.);
    let bright = theme.text;
    let side = metrics.icon + space::MD + 2.;
    div()
        .id(id)
        .group(ICON_BUTTON)
        .flex_shrink_0()
        .w(px(side))
        .h(px(side))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(radius::SM + 1.))
        .cursor_pointer()
        .hover(move |style| style.bg(tint))
        .child(
            icon(glyph, metrics.icon - 1., theme.muted)
                .group_hover(ICON_BUTTON, move |style| style.text_color(bright)),
        )
}

/// A glyph on a tinted square that names what a dialog, picker or notice is about.
pub fn tile(glyph: char, color: Hsla, side: f32) -> Div {
    div()
        .flex_shrink_0()
        .w(px(side))
        .h(px(side))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(radius::MD))
        .bg(color.opacity(0.14))
        .border_1()
        .border_color(color.opacity(0.24))
        .child(icon(glyph, (side * 0.56).round(), color))
}

/// A one-pixel separator inside a surface.
pub fn divider(theme: &Theme) -> Div {
    div().flex_shrink_0().h(px(1.)).w_full().bg(theme.border)
}

/// A tinted notice row led by `glyph`; callers add the message and any actions.
pub fn callout(glyph: char, color: Hsla, metrics: Metrics) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(space::MD))
        .px(px(space::MD + 2.))
        .py(px(space::SM + 1.))
        .rounded(px(radius::MD))
        .bg(color.opacity(0.1))
        .border_1()
        .border_color(color.opacity(0.3))
        .child(icon(glyph, metrics.icon, color))
}

/// Fade a floating surface in once when it first appears. Element state keyed by `id`
/// keeps a persisting surface from replaying; frames stop when the fade completes.
pub fn enter<E>(element: E, id: impl Into<ElementId>, reduced_motion: bool) -> AnyElement
where
    E: IntoElement + Styled + 'static,
{
    if reduced_motion {
        return element.into_any_element();
    }

    element
        .with_animation(
            id,
            Animation::new(Duration::from_millis(140)).with_easing(ease_out_quint()),
            |surface, delta| surface.opacity(delta),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI's glob exports its own `test` attribute.
    use std::prelude::v1::test;

    #[test]
    fn metrics_scale_with_the_editor_font_and_stay_bounded() {
        let default = Metrics::new(18.);
        assert_eq!(default.ui, 13.5);
        assert_eq!(default.title_bar, 40.);
        assert!(default.row >= 24. && default.status_bar >= 28.);

        assert_eq!(Metrics::new(8.).ui, 12.);
        assert_eq!(Metrics::new(48.).ui, 18.);
        assert!(Metrics::new(48.).title_bar <= 54.);
    }

    #[test]
    fn keymap_sequences_become_one_keycap_per_chord() {
        assert_eq!(keycap_labels("space f f"), ["Space", "F", "F"]);
        assert_eq!(keycap_labels("ctrl-space"), ["Ctrl+Space"]);
        assert_eq!(keycap_labels("shift-k"), ["Shift+K"]);
        assert_eq!(keycap_labels("ctrl-shift-tab"), ["Ctrl+Shift+Tab"]);
        assert_eq!(keycap_labels(":"), [":"]);
        assert_eq!(keycap_labels("ctrl--"), ["Ctrl+-"]);
        assert!(keycap_labels("").is_empty());
    }
}
