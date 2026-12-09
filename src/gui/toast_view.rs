//! Window overlay with one owned frame timer; notification frames never notify EditorView.
use super::{
    design::{self, GAP, Metrics, space},
    icons,
    theme::Theme,
    toast::{Category, Manager, Notification},
};
use crate::config::Config;
use gpui::{prelude::*, *};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Widest a notification card grows.
const CARD_WIDTH: f32 = 360.;

pub struct ToastView {
    pub(super) manager: Manager,
    theme: Theme,
    metrics: Metrics,
    clock: Instant,
    frame: Option<Task<()>>,
}

impl ToastView {
    pub fn new(config: &Config) -> Self {
        Self {
            manager: Manager::new(config.cursor.reduced_motion),
            theme: Theme::new(config),
            metrics: Metrics::new(config.font_size),
            clock: Instant::now(),
            frame: None,
        }
    }

    pub fn configure(&mut self, config: &Config, cx: &mut Context<Self>) {
        self.theme = Theme::new(config);
        self.metrics = Metrics::new(config.font_size);
        self.manager.reduced_motion = config.cursor.reduced_motion;
        cx.notify();
    }

    /// Call on the UI thread, including from a GPUI entity update after async work.
    /// Returns None only when every visible slot is reserved by a persistent toast.
    pub fn show(&mut self, notification: Notification, cx: &mut Context<Self>) -> Option<u64> {
        let seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            % 86400;
        let timestamp = format!(
            "{:02}:{:02}:{:02} UTC",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        );
        let id = self
            .manager
            .push(notification, self.clock.elapsed(), timestamp.into());
        cx.notify();
        id
    }

    pub fn dismiss(&mut self, id: u64, cx: &mut Context<Self>) {
        self.manager.dismiss(id, self.clock.elapsed());
        self.schedule(cx);
        cx.notify();
    }

    fn schedule(&mut self, cx: &mut Context<Self>) {
        if !self.manager.animating(self.clock.elapsed()) {
            self.frame = None;
        } else if self.frame.is_none() {
            let executor = cx.background_executor().clone();
            let delay = Duration::from_millis(if self.manager.reduced_motion { 33 } else { 16 });

            self.frame = Some(cx.spawn(async move |view, cx| {
                executor.timer(delay).await;
                let _ = view.update(cx, |v, cx| {
                    v.frame = None;
                    cx.notify();
                });
            }));
        }
    }
}

impl Render for ToastView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = self.clock.elapsed();
        self.manager.tick(now);
        self.schedule(cx);
        let theme = self.theme;
        let metrics = self.metrics;
        let viewport = window.viewport_size();
        // Cards sit just below the title row, at the editor island's right edge.
        let top = metrics.title_bar + GAP;
        let width = (f32::from(viewport.width) - 4. * GAP).clamp(0., CARD_WIDTH);
        let height = (f32::from(viewport.height) - top - GAP).max(0.);
        let mut stack = div()
            .absolute()
            .top(px(top))
            .right(px(2. * GAP))
            .w(px(width))
            .max_h(px(height))
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap(px(space::MD))
            .font_family(design::UI_FONT)
            .text_size(px(metrics.ui));

        for toast in &self.manager.entries {
            let id = toast.id;
            let visual = toast.frame(now, self.manager.reduced_motion);
            let (glyph, color) = match toast.notification.category {
                Category::Information => (icons::INFO, theme.info),
                Category::Success => (icons::PASS, theme.success),
                Category::Warning => (icons::WARNING, theme.warning),
                Category::Error => (icons::ERROR, theme.error),
            };

            let header = div()
                .flex()
                .items_center()
                .gap(px(space::SM))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(SharedString::new(toast.notification.title.clone())),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(metrics.small - 1.))
                        .text_color(theme.muted)
                        .child(SharedString::new(toast.timestamp.clone())),
                )
                .child(
                    design::icon_button(&theme, ("toast-dismiss", id), icons::CLOSE, metrics)
                        .on_click(cx.listener(move |v, _, _, cx| {
                            cx.stop_propagation();
                            v.dismiss(id, cx);
                        })),
                );

            // Time left before the card leaves; persistent cards have no deadline.
            let deadline = toast.notification.duration.is_some().then(|| {
                div()
                    .mt(px(space::SM))
                    .h(px(2.))
                    .rounded_full()
                    .bg(color.opacity(0.16))
                    .child(
                        div()
                            .h_full()
                            .w(relative(visual.progress))
                            .rounded_full()
                            .bg(color.opacity(0.75)),
                    )
            });

            stack = stack.child(
                design::floating(&theme)
                    .id(("toast", id))
                    .left(px(visual.offset))
                    .w_full()
                    .flex_shrink_0()
                    .opacity(visual.opacity)
                    .flex()
                    .gap(px(space::LG))
                    .pl(px(space::LG))
                    .pr(px(space::SM))
                    .py(px(space::MD + 2.))
                    .text_color(theme.text)
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                    .on_hover(cx.listener(move |v, hovering, _, cx| {
                        v.manager.hover(id, *hovering, v.clock.elapsed());
                        v.schedule(cx);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .pt(px(2.))
                            .child(design::tile(glyph, color, metrics.icon + 12.)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .gap(px(space::XXS))
                            .child(header)
                            .child(
                                div()
                                    .pr(px(space::SM))
                                    .text_color(theme.secondary)
                                    .line_clamp(4)
                                    .child(SharedString::new(toast.notification.message.clone())),
                            )
                            .children(deadline),
                    ),
            );
        }

        // Above deferred language popups, without a full-window mouse hitbox.
        deferred(stack).with_priority(30)
    }
}
