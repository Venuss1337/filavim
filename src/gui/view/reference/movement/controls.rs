//! Native movement rows and the fixed capture strip.
use super::*;
use design::ButtonKind;

impl EditorView {
    pub(in crate::gui::view::reference) fn movement_surface(
        &self,
        settings: &Movement,
        metrics: Metrics,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let size = window.viewport_size();
        let compact = size.width < px(metrics.ui * 49.);
        let short = size.height < px(metrics.ui * 26.);
        if short && settings.draft.is_some() {
            // At the minimum window height the draft needs the available body.
            return div().flex_1().min_h_0().child(
                div()
                    .id("movement-capture")
                    .size_full()
                    .overflow_y_scroll()
                    .child(self.movement_footer(settings, metrics, compact, cx)),
            );
        }
        let rows = actions(settings.mode);
        let mode_hint = match settings.mode {
            Mode::Visual => "Movement extends the selection.",
            Mode::Insert => "Printable keys stay available for typing.",
            Mode::Explorer => "Applies when the file tree has focus.",
            _ => "Select a shortcut to change it, or + to add one.",
        };

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .when(!short, |page| {
                page.child(
                    div()
                        .flex()
                        .items_center()
                        .flex_shrink_0()
                        .gap(px(space::MD))
                        .p(px(space::LG))
                        .border_b_1()
                        .border_color(theme.edge)
                        .child(design::icon(icons::GEAR, metrics.icon, theme.accent))
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(metrics.title))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Movement settings"),
                        )
                        .child(self.reference_close(
                            metrics,
                            compact,
                            settings.draft.is_none(),
                            cx,
                        )),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .max_w(px(730.))
                    .mx_auto()
                    .px(px(if compact { space::MD } else { space::XL }))
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(space::XS))
                            .pt(px(if short { space::XS } else { space::LG }))
                            .pb(px(space::XS))
                            .children(MODES.iter().enumerate().map(|(index, &(mode, label))| {
                                let active = mode == settings.mode;
                                div()
                                    .id(("movement-mode", index))
                                    .px(px(if compact { space::MD } else { space::LG }))
                                    .h(px(metrics.row + 4.))
                                    .flex()
                                    .items_center()
                                    .rounded(px(radius::MD))
                                    .text_color(if active {
                                        theme.accent
                                    } else {
                                        theme.secondary
                                    })
                                    .when(active, |tab| {
                                        tab.bg(theme.accent.opacity(0.13))
                                            .font_weight(FontWeight::SEMIBOLD)
                                    })
                                    .cursor_pointer()
                                    .hover(move |tab| tab.bg(theme.hover))
                                    .child(label)
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        if let Some(settings) = view.movement_mut() {
                                            settings.select_mode(mode);
                                            cx.notify();
                                        }
                                    }))
                            }))
                            .when(short, |bar| {
                                bar.child(self.reference_close(metrics, true, false, cx).ml_auto())
                            })
                            .when(!short && !compact, |bar| {
                                bar.child(
                                    div()
                                        .ml_auto()
                                        .text_color(theme.secondary)
                                        .text_size(px(metrics.small))
                                        .child(mode_hint),
                                )
                            }),
                    )
                    .child(
                        div()
                            .id("movement-rows")
                            .track_scroll(&settings.scroll)
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .pb(px(space::LG))
                            .children(rows.iter().enumerate().map(|(index, &(action, label))| {
                                let section = match action {
                                    Action::Up if settings.mode == Mode::Explorer => {
                                        Some("File tree")
                                    }
                                    Action::Up => Some("Direction"),
                                    Action::WordBack => Some("Words and lines"),
                                    Action::Top => Some("Document"),
                                    _ => None,
                                };
                                div()
                                    .when_some(section.filter(|_| !short), |row, title| {
                                        row.child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(space::LG))
                                                .pt(px(space::LG))
                                                .pb(px(space::SM))
                                                .px(px(space::MD))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.secondary)
                                                .child(title)
                                                .child(div().flex_1().h(px(1.)).bg(theme.edge)),
                                        )
                                    })
                                    .child(self.movement_row(settings, index, label, metrics, cx))
                            })),
                    ),
            )
            .when(!short, |page| {
                page.child(self.movement_footer(settings, metrics, compact, cx))
            })
    }

    fn movement_row(
        &self,
        settings: &Movement,
        row: usize,
        label: &'static str,
        metrics: Metrics,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let mode = settings.mode;
        let action = actions(mode)[row].0;
        let keys = self.model.keymap.sequences(mode, action);
        let changed = keys != settings.defaults.sequences(mode, action);
        let selected = settings.row == row;

        div()
            .id(("movement-row", row))
            .flex()
            .items_center()
            .gap(px(space::MD))
            .min_h(px(metrics.row + 5.))
            .px(px(space::MD))
            .rounded(px(radius::MD))
            .when(selected, |line| line.bg(theme.accent.opacity(0.085)))
            .hover(move |line| line.bg(theme.hover))
            .child(div().flex_shrink_0().child(label))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .flex_wrap()
                    .justify_end()
                    .items_center()
                    .gap(px(space::XS))
                    .when(changed, |line| {
                        line.child(
                            div()
                                .id("reset")
                                .px(px(space::SM))
                                .py(px(space::XS))
                                .text_size(px(metrics.small))
                                .text_color(theme.accent)
                                .rounded(px(radius::SM))
                                .cursor_pointer()
                                .hover(move |button| button.bg(theme.hover))
                                .child("Reset")
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    if let Some((settings, model)) = view.movement_row_context(mode)
                                    {
                                        settings.reset(model, row);
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                    .children((0..=keys.len()).map(|slot| {
                        let selected = selected && settings.slot == slot;
                        let mut button = div()
                            .id(("movement-key", slot))
                            .flex()
                            .items_center()
                            .gap(px(if slot == keys.len() {
                                space::SM
                            } else {
                                space::XXS
                            }))
                            .flex_wrap()
                            .p(px(space::XS))
                            .rounded(px(radius::SM))
                            .cursor_pointer()
                            .when(selected, |button| button.bg(theme.accent.opacity(0.2)))
                            .hover(move |button| button.bg(theme.accent.opacity(0.2)))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if let Some((settings, model)) = view.movement_row_context(mode) {
                                    settings.record(&model.keymap, row, slot);
                                    cx.notify();
                                }
                            }));
                        if let Some(key) = keys.get(slot) {
                            button = button.children(keycaps(&theme, key, metrics));
                        } else {
                            button = button
                                .child(design::icon(icons::ADD, metrics.icon - 2., theme.secondary))
                                .when(keys.is_empty(), |add| {
                                    add.text_size(px(metrics.small))
                                        .text_color(theme.secondary)
                                        .child("Add key")
                                });
                        }
                        button
                    })),
            )
    }

    fn movement_footer(
        &self,
        settings: &Movement,
        metrics: Metrics,
        compact: bool,
        cx: &Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let footer = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(space::LG))
            .border_t_1()
            .border_color(theme.edge)
            .px(px(space::LG))
            .py(px(space::MD));
        let Some(change) = &settings.draft else {
            return footer
                .flex_wrap()
                .child(design::hint(&theme, &["↑", "↓"], "Action", metrics))
                .child(design::hint(&theme, &["←", "→"], "Key", metrics))
                .child(design::hint(&theme, &["Enter"], "Edit", metrics))
                .child(design::hint(&theme, &["Tab"], "Mode", metrics))
                .when(!compact, |bar| {
                    bar.child(design::hint(&theme, &["Del"], "Remove", metrics))
                        .child(design::hint(&theme, &["R"], "Reset action", metrics))
                });
        };

        let (action, label) = settings.selected();
        let mode = settings.mode;
        let mut preview = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(space::SM))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(label));
        let (confirm, hint) = match change {
            Change::Assign { previous, sequence } => {
                if let Some(old) = previous {
                    preview = preview
                        .children(keycaps(&theme, old, metrics))
                        .child(design::icon(icons::ARROW_RIGHT, metrics.icon, theme.muted));
                }
                if sequence.is_empty() {
                    preview = preview.child(
                        div()
                            .text_color(theme.accent)
                            .child("Press a key or sequence…"),
                    );
                } else {
                    preview = preview.children(keycaps(&theme, sequence, metrics));
                }
                ("Save", "Enter saves · Backspace undoes a key · Esc cancels")
            }
            Change::Remove(key) => {
                preview = preview.children(keycaps(&theme, key, metrics));
                (
                    "Remove",
                    "Remove this shortcut only? Other keys stay assigned.",
                )
            }
            Change::Reset => {
                let keys = settings.defaults.sequences(settings.mode, action);
                preview = preview
                    .child(design::icon(icons::ARROW_RIGHT, metrics.icon, theme.muted))
                    .when(keys.is_empty(), |line| line.child("No shortcuts"));
                for (i, key) in keys.iter().enumerate() {
                    if i > 0 {
                        preview = preview.child(div().text_color(theme.secondary).child("or"));
                    }
                    preview = preview.children(keycaps(&theme, key, metrics));
                }
                ("Reset", "Restore this action in the selected mode only?")
            }
        };
        let buttons = div()
            .flex()
            .items_center()
            .gap(px(space::MD))
            .when(
                matches!(
                    change,
                    Change::Assign {
                        previous: Some(_),
                        ..
                    }
                ),
                |bar| {
                    bar.child(
                        design::button(
                            &theme,
                            "movement-remove",
                            "Remove",
                            ButtonKind::Secondary,
                            false,
                            metrics,
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if let Some((settings, model)) = view.movement_row_context(mode) {
                                settings.remove(&model.keymap);
                                cx.notify();
                            }
                        })),
                    )
                },
            )
            .child(
                design::button(
                    &theme,
                    "movement-cancel",
                    "Cancel",
                    ButtonKind::Secondary,
                    false,
                    metrics,
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    if let Some(settings) = view.movement_mut() {
                        settings.cancel();
                        cx.notify();
                    }
                })),
            )
            .child(if settings.ready() && !self.tool_busy {
                design::button(
                    &theme,
                    "movement-confirm",
                    confirm,
                    ButtonKind::Primary,
                    false,
                    metrics,
                )
                .on_click(cx.listener(|view, _, _, cx| view.save_movement(cx)))
            } else {
                design::disabled_button(
                    &theme,
                    "movement-confirm",
                    confirm,
                    ButtonKind::Primary,
                    metrics,
                )
            });

        footer
            .bg(theme.sidebar)
            .when(compact, |bar| bar.flex_col().gap(px(space::SM)))
            .child(
                div()
                    .min_w_0()
                    .when(!compact, |text| text.flex_1())
                    .child(preview)
                    .child(
                        div()
                            .mt(px(space::XS))
                            .text_size(px(metrics.small))
                            .text_color(if settings.error.is_some() {
                                theme.error
                            } else {
                                theme.secondary
                            })
                            .child(settings.error.clone().unwrap_or_else(|| hint.to_string())),
                    ),
            )
            .child(buttons)
    }
}

fn keycaps(theme: &Theme, key: &str, metrics: Metrics) -> Vec<Div> {
    design::keycap_labels(key)
        .iter()
        .map(|label| design::keycap(theme, label, metrics))
        .collect()
}
