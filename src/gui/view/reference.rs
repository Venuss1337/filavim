//! Native handbook presentation and input. Its lifetime follows the open surface,
//! so reference search never enters the document, recovery, or language-service models.
mod content;
mod movement;

use super::*;
use crate::{
    gui::design::{self, Metrics, radius, space},
    gui::icons,
    input::Keymap,
};
use content::{Entry, TOPICS};
use unicode_segmentation::UnicodeSegmentation;

const MAX_QUERY_BYTES: usize = 256;
const COMPACT_WIDTH: f32 = 560.;

pub(super) struct ReferenceView {
    focus: FocusHandle,
    query: String,
    matches: Vec<usize>,
    selection: usize,
    navigation_scroll: ScrollHandle,
    reading_scroll: ScrollHandle,
    movement: Option<movement::Movement>,
}

impl ReferenceView {
    fn new(focus: FocusHandle) -> Self {
        Self {
            focus,
            query: String::new(),
            matches: (0..TOPICS.len()).collect(),
            selection: 0,
            navigation_scroll: ScrollHandle::new(),
            reading_scroll: ScrollHandle::new(),
            movement: None,
        }
    }

    pub(super) fn reading_is_laid_out(&self, window: &Window) -> bool {
        let bounds = self.reading_scroll.bounds();
        bounds.size.width > px(0.) && bounds.size.height > px(0.) && self.focus.is_focused(window)
    }

    pub(super) fn selected_title(&self) -> Option<&'static str> {
        self.matches
            .get(self.selection)
            .map(|&index| TOPICS[index].title)
    }

    fn offers_movement(&self) -> bool {
        self.matches.get(self.selection).is_some_and(|&index| {
            TOPICS[index]
                .entries
                .iter()
                .any(|entry| entry.command == ":Movement")
        })
    }

    fn select(&mut self, index: usize) {
        self.selection = index.min(self.matches.len().saturating_sub(1));
        self.navigation_scroll.scroll_to_item(self.selection);
        self.reading_scroll.set_offset(Point::default());
    }

    fn filter(&mut self, keymap: &Keymap) {
        self.matches = match_topics(&self.query, keymap);
        self.select(0);
    }

    fn insert(&mut self, text: &str, keymap: &Keymap) {
        for character in text.chars().filter(|ch| !ch.is_control()) {
            if self.query.len() + character.len_utf8() > MAX_QUERY_BYTES {
                break;
            }
            self.query.push(character);
        }
        self.filter(keymap);
    }

    fn scroll_page(&self, forward: bool) {
        let scroll = &self.reading_scroll;
        let mut offset = scroll.offset();
        let delta = scroll.bounds().size.height * 0.85;
        offset.y = (offset.y + if forward { -delta } else { delta })
            .clamp(-scroll.max_offset().height, px(0.));
        scroll.set_offset(offset);
    }
}

fn search_words(text: &str) -> String {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && !matches!(c, '/' | '?' | '$'))
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// A match may span a topic heading and one task. Tie order is handbook order,
/// and an exact command or shortcut takes precedence over mentions in prose.
fn match_topics(query: &str, keymap: &Keymap) -> Vec<usize> {
    let query = search_words(query);
    if query.is_empty() {
        return (0..TOPICS.len()).collect();
    }
    let contains_terms = |text: &str| {
        query.split_whitespace().all(|term| {
            if term.len() == 1 && term != query {
                // In a sequence like "Space S V", the last two pieces are
                // distinct keys rather than letters inside arbitrary words.
                text.split_whitespace().any(|word| word == term)
            } else {
                text.contains(term)
            }
        })
    };
    let mut ranked = Vec::new();

    for (index, topic) in TOPICS.iter().enumerate() {
        let title = search_words(topic.title);
        let topic_words = search_words(&format!(
            "{} {} {}",
            topic.title, topic.aliases, topic.intro
        ));
        let mut best = contains_terms(&topic_words).then_some(1);
        if title == query {
            best = Some(5);
        }

        for entry in topic.entries {
            let keys = entry.keys(keymap).unwrap_or_default();
            let displayed_keys = design::keycap_labels(keys).join(" ");
            let entry_words = search_words(&format!(
                "{topic_words} {} {} {} {keys} {displayed_keys}",
                entry.title, entry.command, entry.detail
            ));
            if !contains_terms(&entry_words) {
                continue;
            }

            let command = entry.command.split_whitespace().next().unwrap_or_default();
            let score = if query == search_words(command) || query == search_words(keys) {
                6
            } else if search_words(entry.title).contains(&query) {
                4
            } else if entry_words.contains(&query) {
                3
            } else {
                2
            };
            best = Some(best.unwrap_or(0).max(score));
        }

        if let Some(score) = best {
            ranked.push((std::cmp::Reverse(score), index));
        }
    }

    ranked.sort_unstable();
    ranked.into_iter().map(|(_, index)| index).collect()
}

impl EditorView {
    pub(super) fn open_reference(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_popup();
        self.model.editor.help = false;
        self.model.keymap.clear();
        let reference = self
            .reference
            .get_or_insert_with(|| ReferenceView::new(cx.focus_handle()));
        window.focus(&reference.focus);
        cx.notify();
    }

    pub(super) fn close_reference(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reference = None;
        self.focus(window, cx);
        cx.notify();
    }

    pub(super) fn route_reference_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(reference) = self.reference.as_mut() else {
            return false;
        };
        if reference.movement.is_some() {
            window.prevent_default();
            cx.stop_propagation();
            if !event.is_held {
                self.movement_key(&event.keystroke, window, cx);
                cx.notify();
            }
            return true;
        }
        let keystroke = &event.keystroke;
        let key = keystroke.key.as_str();
        let modifiers = &keystroke.modifiers;
        let primary = (modifiers.control || modifiers.platform) && !modifiers.alt;
        let keymap = &self.model.keymap;

        match key {
            "escape" => self.close_reference(window, cx),
            "enter" if reference.offers_movement() => self.open_movement(window, cx),
            "w" if primary => self.close_reference(window, cx),
            "up" => reference.select(reference.selection.saturating_sub(1)),
            "down" => reference.select(reference.selection + 1),
            "tab" if modifiers.shift => reference.select(reference.selection.saturating_sub(1)),
            "tab" => reference.select(reference.selection + 1),
            "pageup" => reference.scroll_page(false),
            "pagedown" => reference.scroll_page(true),
            "backspace" => {
                if let Some((start, _)) = reference.query.grapheme_indices(true).next_back() {
                    reference.query.truncate(start);
                    reference.filter(keymap);
                }
            }
            "a" | "u" if primary => {
                reference.query.clear();
                reference.filter(keymap);
            }
            "v" if primary => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    reference.insert(&text, keymap);
                }
            }
            _ if !primary && !modifiers.platform => {
                if let Some(text) = &keystroke.key_char {
                    reference.insert(text, keymap);
                } else if key == "space" && !modifiers.alt {
                    reference.insert(" ", keymap);
                } else if !modifiers.alt && key.chars().count() == 1 {
                    // Some platforms supply only the physical printable key.
                    if modifiers.shift {
                        reference.insert(&key.to_uppercase(), keymap);
                    } else {
                        reference.insert(key, keymap);
                    }
                }
            }
            _ => {}
        }

        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
        true
    }

    pub(super) fn reference_surface(
        &self,
        metrics: Metrics,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let reference = self.reference.as_ref()?;
        if let Some(movement) = &reference.movement {
            return Some(
                self.movement_surface(movement, metrics, window, cx)
                    .track_focus(&reference.focus),
            );
        }
        let compact = window.viewport_size().width < px(COMPACT_WIDTH);
        let theme = self.theme;

        Some(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .track_focus(&reference.focus)
                .child(self.reference_toolbar(reference, metrics, compact, window, cx))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_h_0()
                        .when(compact, |content| content.flex_col())
                        .when(!reference.matches.is_empty(), |content| {
                            content
                                .child(self.reference_navigation(reference, metrics, compact, cx))
                        })
                        .child(self.reference_reading(reference, metrics, compact, cx)),
                )
                .when(!compact, |surface| {
                    surface.child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(space::XL))
                            .px(px(space::LG))
                            .py(px(space::SM))
                            .border_t_1()
                            .border_color(theme.edge)
                            .child(design::hint(&theme, &["↑", "↓"], "Choose topic", metrics))
                            .child(design::hint(&theme, &["PgUp", "PgDn"], "Read", metrics)),
                    )
                }),
        )
    }

    fn reference_toolbar(
        &self,
        reference: &ReferenceView,
        metrics: Metrics,
        compact: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let theme = self.theme;
        div()
            .flex()
            .items_center()
            .gap(px(space::LG))
            .p(px(space::LG))
            .border_b_1()
            .border_color(theme.edge)
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(metrics.title))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Reference"),
            )
            .child(
                div()
                    .id("reference-search")
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .min_h(px(metrics.row + 4.))
                    .gap(px(space::SM))
                    .px(px(space::MD))
                    .rounded(px(radius::MD))
                    .border_1()
                    .border_color(if reference.focus.is_focused(window) {
                        theme.accent.opacity(0.55)
                    } else {
                        theme.edge
                    })
                    .bg(theme.base.opacity(0.35))
                    .cursor(CursorStyle::IBeam)
                    .child(design::icon(icons::SEARCH, metrics.icon, theme.accent))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(if reference.query.is_empty() {
                                theme.secondary
                            } else {
                                theme.text
                            })
                            .child(if reference.query.is_empty() {
                                "Search commands, topics, or keys".into()
                            } else {
                                reference.query.clone()
                            }),
                    )
                    .when(!reference.query.is_empty(), |search| {
                        search.child(
                            div()
                                .id("reference-clear")
                                .flex_shrink_0()
                                .h(px(metrics.icon + space::SM))
                                .w(px(metrics.icon + space::SM))
                                .flex()
                                .justify_center()
                                .items_center()
                                .cursor_pointer()
                                .hover(move |button| button.bg(theme.hover))
                                .rounded(px(radius::SM))
                                .child(design::icon(
                                    icons::CLOSE,
                                    metrics.icon - 2.,
                                    theme.secondary,
                                ))
                                .on_click(cx.listener(|view, _, window, cx| {
                                    if let Some(reference) = &mut view.reference {
                                        reference.query.clear();
                                        reference.filter(&view.model.keymap);
                                        window.focus(&reference.focus);
                                        cx.stop_propagation();
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                    .on_click(cx.listener(|view, _, window, _| {
                        if let Some(reference) = &view.reference {
                            window.focus(&reference.focus);
                        }
                    })),
            )
            .child(self.reference_close(metrics, compact, true, cx))
    }

    fn reference_close(
        &self,
        metrics: Metrics,
        compact: bool,
        show_key: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let theme = self.theme;
        div()
            .id("reference-close")
            .flex_shrink_0()
            .min_h(px(metrics.row + 4.))
            .px(px(space::MD))
            .flex()
            .items_center()
            .gap(px(space::SM))
            .rounded(px(radius::MD))
            .text_color(theme.secondary)
            .hover(move |button| button.bg(theme.hover).text_color(theme.text))
            .cursor_pointer()
            .child(if compact { "Close" } else { "Back to editor" })
            .when(!compact && show_key, |button| {
                button.child(design::keycap(&theme, "Esc", metrics))
            })
            .on_click(cx.listener(|view, _, window, cx| {
                view.close_reference(window, cx);
            }))
    }

    fn reference_navigation(
        &self,
        reference: &ReferenceView,
        metrics: Metrics,
        compact: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        div()
            .id("reference-topics")
            .track_scroll(&reference.navigation_scroll)
            .bg(theme.sidebar)
            .border_color(theme.edge)
            .flex()
            .gap(px(space::XS))
            .flex_shrink_0()
            .p(px(space::MD))
            .when(compact, |list| list.border_b_1().overflow_x_scroll())
            .when(!compact, |list| {
                list.w(px(180.))
                    .min_h_0()
                    .flex_col()
                    .border_r_1()
                    .overflow_y_scroll()
            })
            .children(reference.matches.iter().enumerate().map(|(index, &topic)| {
                let topic = &TOPICS[topic];
                let selected = reference.selection == index;

                div()
                    .id(("reference-topic", index))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(space::SM))
                    .min_h(px(metrics.row))
                    .px(px(space::MD))
                    .rounded(px(radius::MD))
                    .text_color(if selected {
                        theme.text
                    } else {
                        theme.secondary
                    })
                    .when(selected, |row| row.bg(theme.accent.opacity(0.15)))
                    .hover(move |row| row.bg(theme.hover))
                    .cursor_pointer()
                    .child(design::icon(
                        topic.icon,
                        metrics.icon - 2.,
                        if selected {
                            theme.accent
                        } else {
                            theme.secondary
                        },
                    ))
                    .child(div().whitespace_nowrap().child(topic.title))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        if let Some(reference) = &mut view.reference {
                            reference.select(index);
                            window.focus(&reference.focus);
                            cx.notify();
                        }
                    }))
            }))
    }

    fn reference_reading(
        &self,
        reference: &ReferenceView,
        metrics: Metrics,
        compact: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let topic = reference
            .matches
            .get(reference.selection)
            .map(|&index| &TOPICS[index]);

        div()
            .id("reference-reading")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&reference.reading_scroll)
            .child(
                div()
                    .w_full()
                    .max_w(px(730.))
                    .mx_auto()
                    .px(px(space::XL * if compact { 1. } else { 1.5 }))
                    .py(px(space::XL))
                    .flex()
                    .flex_col()
                    .gap(px(space::LG))
                    .when_some(topic, |body, topic| {
                        body.child(
                            div()
                                .text_size(px(metrics.title + 6.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(topic.title),
                        )
                        .child(
                            div()
                                .text_color(theme.secondary)
                                .line_height(px(metrics.ui * 1.5))
                                .child(topic.intro),
                        )
                        .children(topic.entries.iter().map(|entry| {
                            reference_entry(entry, &self.model.keymap, &theme, metrics, cx)
                        }))
                    })
                    .when(topic.is_none(), |body| {
                        body.child(
                            div()
                                .text_size(px(metrics.title))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("No matching topics"),
                        )
                        .child(
                            div()
                                .text_color(theme.secondary)
                                .child("Try a command, a shortcut, or a shorter search."),
                        )
                    }),
            )
    }
}

fn reference_entry(
    entry: &Entry,
    keymap: &Keymap,
    theme: &Theme,
    metrics: Metrics,
    cx: &Context<EditorView>,
) -> Div {
    let mut heading = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(space::SM))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(metrics.ui + 1.))
                .child(entry.title),
        );

    if entry.command == ":Movement" {
        heading = heading.child(
            design::button(
                theme,
                "open-movement",
                "Customize",
                design::ButtonKind::Secondary,
                false,
                metrics,
            )
            .gap(px(space::SM))
            .child(design::keycap(theme, "Enter", metrics))
            .on_click(cx.listener(|view, _, window, cx| view.open_movement(window, cx))),
        );
    } else if let Some(keys) = entry.keys(keymap) {
        heading = heading.children(
            design::keycap_labels(keys)
                .iter()
                .map(|key| design::keycap(theme, key, metrics)),
        );
    } else if entry.command.is_empty() && entry.configured_binding().is_some() {
        heading = heading.child(
            div()
                .text_size(px(metrics.small))
                .text_color(theme.secondary)
                .child("No shortcut assigned"),
        );
    }

    div()
        .flex()
        .flex_col()
        .gap(px(space::XS))
        .pt(px(space::MD))
        .border_t_1()
        .border_color(theme.edge)
        .child(heading)
        .when(!entry.command.is_empty(), |row| {
            row.child(
                div()
                    .font_family(FONT_FAMILY)
                    .text_color(theme.accent)
                    .child(entry.command),
            )
        })
        .child(
            div()
                .max_w(px(650.))
                .text_color(theme.secondary)
                .line_height(px(metrics.ui * 1.5))
                .child(entry.detail),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn first_match(query: &str, keymap: &Keymap) -> Option<&'static str> {
        match_topics(query, keymap)
            .first()
            .map(|&index| TOPICS[index].title)
    }

    #[test]
    fn search_ranks_commands_topics_and_workflow_terms() {
        let keymap = Keymap::new(&crate::config::Config::default()).unwrap();

        assert_eq!(first_match(":VSplit", &keymap), Some("Tabs and splits"));
        assert_eq!(
            first_match("replace across files", &keymap),
            Some("Replacement")
        );
        assert_eq!(first_match("terminal", &keymap), Some("Terminal"));
        assert_eq!(
            first_match("rename", &keymap),
            Some("Language intelligence")
        );
        assert_eq!(first_match("find-file-that-does-not-exist", &keymap), None);
    }

    #[test]
    fn displayed_and_searchable_palette_shortcuts_follow_user_overrides() {
        let mut config = crate::config::Config::default();
        config
            .keybindings
            .entry("normal".into())
            .or_default()
            .extend([
                ("space s v".into(), "noop".into()),
                ("ctrl-shift-b".into(), "split_vertical".into()),
            ]);
        let keymap = Keymap::new(&config).unwrap();
        let split = TOPICS
            .iter()
            .flat_map(|topic| topic.entries)
            .find(|entry| entry.command == ":VSplit")
            .unwrap();

        assert_eq!(split.keys(&keymap), Some("ctrl-shift-b"));
        assert_eq!(
            first_match("Ctrl+Shift+B", &keymap),
            Some("Tabs and splits")
        );
        assert_ne!(first_match("space s v", &keymap), Some("Tabs and splits"));
    }
}
