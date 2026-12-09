//! Explorer island: header with project file actions and the virtualized project tree.
use super::*;
use crate::gui::{
    design::{self, Metrics, radius, space},
    icons::{self, Tone},
};

/// Horizontal step per tree depth.
const INDENT: f32 = 12.;

impl EditorView {
    pub(super) fn explorer_island(
        &self,
        width: f32,
        metrics: Metrics,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if !self.explorer.visible {
            return None;
        }

        let theme = self.theme;
        let count = self.explorer.rows.len();
        let body = if count > 0 {
            let entity = cx.entity();
            uniform_list("explorer", count, move |range, _, cx| {
                entity.update(cx, |view, cx| {
                    range
                        .map(|index| view.explorer_row(index, metrics, cx))
                        .collect()
                })
            })
            .track_scroll(self.explorer_scroll.clone())
            .flex_1()
            .pb(px(space::XS))
            .into_any_element()
        } else {
            let (glyph, label) = if self.explorer.index.is_none() {
                (icons::LOADING, "Indexing project…")
            } else {
                (icons::FOLDER, "No files to show")
            };
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(space::SM))
                .text_color(theme.muted)
                .child(design::icon(glyph, metrics.icon + 4., theme.faint))
                .child(label)
                .into_any_element()
        };

        Some(
            design::island(&theme, theme.sidebar)
                .w(px(width))
                .h_full()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .when(self.explorer.focused, |island| {
                    island.border_color(theme.accent.opacity(0.45))
                })
                .child(self.explorer_header(metrics, cx))
                .child(body)
                .into_any_element(),
        )
    }

    fn explorer_header(&self, metrics: Metrics, cx: &Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(px(metrics.row + space::MD))
            .pl(px(space::MD + 2.))
            .pr(px(space::XS))
            .gap(px(space::XXS))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(metrics.small))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if self.explorer.focused {
                        theme.accent
                    } else {
                        theme.muted
                    })
                    .child("EXPLORER"),
            )
            .child(
                design::icon_button(&theme, "explorer-new-file", icons::NEW_FILE, metrics)
                    .on_click(cx.listener(|v, _, window, cx| {
                        v.focus(window, cx);
                        v.explorer_operation("NewFile", "", cx);
                    })),
            )
            .child(
                design::icon_button(&theme, "explorer-new-folder", icons::NEW_FOLDER, metrics)
                    .on_click(cx.listener(|v, _, window, cx| {
                        v.focus(window, cx);
                        v.explorer_operation("NewDirectory", "", cx);
                    })),
            )
            .child(
                design::icon_button(&theme, "explorer-reveal", icons::GO_TO_FILE, metrics)
                    .on_click(cx.listener(|v, _, window, cx| {
                        v.focus(window, cx);
                        v.reveal_document();
                        cx.notify();
                    })),
            )
            .child(
                design::icon_button(&theme, "explorer-refresh", icons::REFRESH, metrics).on_click(
                    cx.listener(|v, _, window, cx| {
                        v.focus(window, cx);
                        v.refresh_explorer();
                        cx.notify();
                    }),
                ),
            )
    }

    fn explorer_row(&self, index: usize, metrics: Metrics, cx: &Context<Self>) -> AnyElement {
        let theme = self.theme;
        let row = &self.explorer.rows[index];
        let directory = row.entry.directory;
        let name = row.entry.path.file_name().map_or_else(
            || row.entry.label.clone(),
            |name| name.to_string_lossy().into_owned(),
        );
        let active = !directory && self.model.editor.buffer.path.as_ref() == Some(&row.entry.path);
        let selected = self.explorer.focused && self.explorer.selected == index;
        let (glyph, tint) = if directory {
            let glyph = if row.expanded {
                icons::FOLDER_OPEN
            } else {
                icons::FOLDER
            };
            (glyph, Tone::Type.color(&theme).opacity(0.85))
        } else {
            let (glyph, tone) = icons::file(&row.entry.path);
            (glyph, tone.color(&theme))
        };
        let chevron = metrics.icon - 3.;
        let hover = theme.hover;
        let guides = (0..row.depth).map(|level| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(space::SM + level as f32 * INDENT + chevron / 2.))
                .w(px(1.))
                .bg(theme.border)
        });

        div()
            .id(("file", index))
            .relative()
            .h(px(metrics.row))
            .mx(px(space::XS))
            .pl(px(space::SM + row.depth as f32 * INDENT))
            .pr(px(space::SM))
            .flex()
            .items_center()
            .gap(px(space::XS + 1.))
            .rounded(px(radius::SM + 1.))
            .border_1()
            .border_color(transparent_black())
            .text_color(if directory {
                theme.secondary
            } else {
                theme.text
            })
            .cursor_pointer()
            .map(|entry| {
                if selected {
                    entry
                        .bg(theme.popup_selection)
                        .border_color(theme.accent.opacity(0.45))
                } else if active {
                    entry.bg(theme.hover.alpha(theme.hover.a * 1.6))
                } else {
                    entry.hover(move |style| style.bg(hover))
                }
            })
            .children(guides)
            .child(if directory {
                design::icon(
                    if row.expanded {
                        icons::CHEVRON_DOWN
                    } else {
                        icons::CHEVRON_RIGHT
                    },
                    chevron,
                    theme.muted,
                )
            } else {
                div().flex_shrink_0().w(px(chevron))
            })
            .child(design::icon(glyph, metrics.icon - 1., tint))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(active, |label| label.font_weight(FontWeight::MEDIUM))
                    .child(name),
            )
            .when(active, |entry| {
                entry.child(
                    div()
                        .absolute()
                        .left(px(-1.))
                        .top(px(metrics.row * 0.25))
                        .bottom(px(metrics.row * 0.25))
                        .w(px(2.))
                        .rounded(px(1.))
                        .bg(theme.accent),
                )
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, _, window, cx| {
                    v.focus(window, cx);
                    v.open_explorer_entry(index, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |v, _, window, cx| {
                    v.focus(window, cx);
                    v.explorer.focused = true;
                    v.explorer.selected = index;
                    v.explorer_actions(cx);
                }),
            )
            .into_any_element()
    }
}
