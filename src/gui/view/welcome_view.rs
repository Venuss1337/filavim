//! Starting points shown over the editor while the only document is empty and untitled.
use super::*;
use crate::gui::{
    design::{self, Metrics, radius, space},
    icons,
    panes::Layout,
    project_state::RecentKind,
};

#[derive(Clone, Copy)]
enum Start {
    FindFiles,
    Recent,
    Project,
    Commands,
    Explorer,
    Keys,
}

impl EditorView {
    fn blank_workspace(&self) -> bool {
        let editor = &self.model.editor;
        !self.prompt
            && self.model.order.len() == 1
            && editor.buffer.path.is_none()
            && editor.buffer.text.len_bytes() == 0
            && editor.mode == Mode::Normal
            && !editor.help
            && matches!(self.model.panes.layout(), Layout::Pane(_))
    }

    pub(super) fn empty_state(
        &self,
        metrics: Metrics,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement> {
        if !self.blank_workspace() {
            return None;
        }

        let theme = self.theme;
        let starts = [
            (
                Start::FindFiles,
                icons::GO_TO_FILE,
                "Find files",
                Some(Action::FindFiles),
            ),
            (
                Start::Recent,
                icons::HISTORY,
                "Recent files",
                Some(Action::RecentFiles),
            ),
            (
                Start::Project,
                icons::FOLDER_OPEN,
                "Open project…",
                Some(Action::Projects),
            ),
            (
                Start::Commands,
                icons::COMMAND,
                "All commands",
                Some(Action::Palette),
            ),
            (
                Start::Explorer,
                icons::LIST_TREE,
                "Toggle explorer",
                Some(Action::Explorer),
            ),
            (Start::Keys, icons::KEYBOARD, "Keys", Some(Action::Help)),
        ];
        let hover = theme.hover.alpha(theme.hover.a * 1.6);
        let rows = starts
            .into_iter()
            .enumerate()
            .map(|(index, (start, glyph, label, action))| {
                let keys = action
                    .and_then(|action| self.model.keymap.sequence(Mode::Normal, action))
                    .map(design::keycap_labels)
                    .unwrap_or_default();
                div()
                    .id(("start", index))
                    .h(px(metrics.row + space::XS))
                    .px(px(space::MD))
                    .flex()
                    .items_center()
                    .gap(px(space::MD))
                    .rounded(px(radius::MD))
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .child(design::icon(glyph, metrics.icon, theme.accent))
                    .child(div().flex_1().text_color(theme.secondary).child(label))
                    .children(keys.iter().map(|key| design::keycap(&theme, key, metrics)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |v, _, window, cx| {
                            cx.stop_propagation();
                            v.focus(window, cx);
                            v.start(start, window, cx);
                        }),
                    )
            });

        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .w(px(340.))
                        .flex()
                        .flex_col()
                        .gap(px(space::XXS))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(space::LG))
                                .px(px(space::MD))
                                .mb(px(space::LG))
                                .child(
                                    div()
                                        .w(px(40.))
                                        .h(px(40.))
                                        .rounded(px(radius::LG))
                                        .bg(linear_gradient(
                                            135.,
                                            linear_color_stop(theme.accent, 0.),
                                            linear_color_stop(
                                                theme.token(crate::syntax::Token::Keyword),
                                                1.,
                                            ),
                                        ))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_color(theme.on_accent)
                                        .text_size(px(metrics.title + 6.))
                                        .font_weight(FontWeight::BOLD)
                                        .child("f"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .child(
                                            div()
                                                .text_size(px(metrics.title + 2.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child("FilaVim"),
                                        )
                                        .child(
                                            div()
                                                .text_color(theme.muted)
                                                .child("Start with a file or a project"),
                                        ),
                                ),
                        )
                        .children(rows),
                ),
        )
    }

    fn start(&mut self, start: Start, window: &mut Window, cx: &mut Context<Self>) {
        match start {
            Start::FindFiles => {
                self.model.editor.set_mode(Mode::Command);
                self.model.editor.command = "Files ".into();
                self.reconcile_editor_state(cx);
            }
            Start::Recent => self.show_recents(RecentKind::File, String::new(), cx),
            Start::Project => self.project_picker(cx),
            Start::Commands => self.command("Commands".into(), window, cx),
            Start::Explorer => self.command("Explorer".into(), window, cx),
            Start::Keys => {
                self.model.editor.help = true;
                cx.notify();
            }
        }
    }
}
