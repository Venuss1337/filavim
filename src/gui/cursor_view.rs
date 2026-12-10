//! Native-only cursor scene. Animation invalidates this child entity, not editor layouts.
use super::{
    cursor::{Cursor, Geometry, Point as CursorPoint},
    panes::PaneId,
};
use crate::{config::CursorConfig, editor::Mode};
use gpui::{prelude::*, *};
use std::time::{Duration, Instant};

#[derive(Clone, PartialEq)]
pub struct Scene {
    pub document: u64,
    pub pane: PaneId,
    pub top: usize,
    pub left: usize,
    pub bounds: Bounds<Pixels>,
    pub mode: Mode,
    pub scale: f32,
    pub font_size: f32,
    pub cell_width: f32,
}

impl Scene {
    fn can_animate_from(&self, previous: &Self) -> bool {
        self.document == previous.document
            && self.pane == previous.pane
            && self.bounds == previous.bounds
            && self.scale == previous.scale
            && self.font_size == previous.font_size
            && self.cell_width == previous.cell_width
    }
}

pub struct CursorView {
    simulation: Cursor,
    target: Option<Geometry>,
    scene: Option<Scene>,
    config: CursorConfig,
    color: Hsla,
    clip: Bounds<Pixels>,
    bridge_clip: Option<Bounds<Pixels>>,
    focus: FocusHandle,
    last: Option<Instant>,
    snap: bool,
    next_frame_at: Option<Instant>,
    frame_pending: bool,
    activation: Option<Subscription>,
    slow_frames: u8,
    suspended_until: Option<Instant>,
    pub frames: u64,
}

impl CursorView {
    pub fn new(focus: FocusHandle) -> Self {
        Self {
            simulation: Cursor::default(),
            target: None,
            scene: None,
            config: CursorConfig::default(),
            color: Hsla::default(),
            clip: Bounds::default(),
            bridge_clip: None,
            focus,
            last: None,
            snap: true,
            next_frame_at: None,
            frame_pending: false,
            activation: None,
            slow_frames: 0,
            suspended_until: None,
            frames: 0,
        }
    }

    pub fn update_target(
        &mut self,
        target: Option<Geometry>,
        scene: Scene,
        c: &CursorConfig,
        color: Hsla,
        clip: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let changed = self.target != target
            || self.scene.as_ref() != Some(&scene)
            || self.config != *c
            || self.color != color
            || self.clip != clip;
        if !changed {
            return;
        }

        let compatible = self
            .scene
            .as_ref()
            .is_some_and(|previous| scene.can_animate_from(previous));

        self.snap |= !compatible || self.config != *c;
        if let Some(previous) = self.scene.as_ref().filter(|_| !self.snap) {
            let was_in_command = previous.mode == Mode::Command;
            let in_command = scene.mode == Mode::Command;

            if was_in_command != in_command && self.target.is_some() && target.is_some() {
                self.bridge_clip = Some(self.clip.union(&clip));
            } else if !in_command
                && !was_in_command
                && let Some(target) = target
            {
                let dy = (previous.top as f64 - scene.top as f64) as f32 * target.height;
                // A vertical viewport step shifts the old trajectory along with its rows.
                // Horizontal fragments can be reshaped, so those origin changes snap.
                if previous.left != scene.left || dy.abs() >= f32::from(clip.size.height) {
                    self.snap = true;
                } else if dy != 0.0 {
                    self.simulation.translate(CursorPoint { x: 0.0, y: dy });
                }
            }
        }

        if self.snap {
            self.pause();
            self.bridge_clip = None;
        }
        self.target = target;
        self.scene = Some(scene);
        self.config = c.clone();
        self.color = color;
        self.clip = clip;
        if !c.active() || target.is_none() {
            self.stop();
        }
        cx.notify();
    }

    fn pause(&mut self) {
        self.next_frame_at = None;
        self.last = None;
    }

    fn stop(&mut self) {
        self.pause();
        self.simulation.clear();
        self.bridge_clip = None;
        self.snap = true;
    }

    pub fn active(&self) -> bool {
        self.target.is_some() && (self.simulation.active() || self.next_frame_at.is_some())
    }

    fn paint(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.frames += 1;
        let started = Instant::now();
        if !window.is_window_active() || !self.focus.is_focused(window) {
            self.stop();
            return;
        }

        let Some(target) = self.target else {
            self.stop();
            return;
        };

        let interval = Duration::from_secs_f64(1.0 / f64::from(self.config.fps));
        // Like Neovide, sample one presentation interval ahead of the first paint.
        // GPUI does not expose a display period, so use the cursor's intended cadence.
        // Subsequent samples stay on that time line and use elapsed wall time.
        let dt = self
            .last
            .map_or(interval, |last| started - last)
            .as_secs_f32();
        let suspended = self.suspended_until.is_some_and(|until| started < until);
        let mut config = self.config.clone();
        let inserting = self
            .scene
            .as_ref()
            .is_some_and(|scene| scene.mode == Mode::Insert);
        if suspended || (inserting && !config.animate_in_insert_mode) {
            config.enabled = false;
        }
        let cell_width = self.scene.as_ref().map_or(target.width, |s| s.cell_width);
        self.simulation
            .step(target, dt, self.snap, &config, cell_width);

        self.snap = false;
        let mut color = self.color;
        match self.scene.as_ref().map(|scene| scene.mode) {
            Some(Mode::Normal) => color.a = 0.60,
            Some(Mode::Visual) => color.a = 0.42,
            _ => {}
        }
        window.with_content_mask(
            Some(ContentMask {
                bounds: self.bridge_clip.unwrap_or(self.clip),
            }),
            |window| {
                let corners = self.simulation.corners();
                if corners[0].y == corners[1].y
                    && corners[1].x == corners[2].x
                    && corners[2].y == corners[3].y
                    && corners[3].x == corners[0].x
                    && corners[0].x < corners[1].x
                    && corners[0].y < corners[3].y
                {
                    // Static and axis-aligned movement use the allocation-free quad path.
                    window.paint_quad(fill(
                        Bounds::new(
                            point(px(corners[0].x), px(corners[0].y)),
                            size(
                                px(corners[1].x - corners[0].x),
                                px(corners[3].y - corners[0].y),
                            ),
                        ),
                        color,
                    ));
                } else {
                    let corners = path_order(corners);
                    let mut path = Path::new(point(px(corners[0].x), px(corners[0].y)));
                    for p in &corners[1..] {
                        path.line_to(point(px(p.x), px(p.y)));
                    }
                    window.paint_path(path, color);
                }
            },
        );
        if !self.simulation.active() {
            self.bridge_clip = None;
        }

        // Guard CPU submission cost, not GPU time. A long stall also snaps in step().
        if started.elapsed() > Duration::from_millis(3) {
            self.slow_frames += 1;
        } else {
            self.slow_frames = 0;
        }

        let suspend_animation = self.slow_frames >= 3;

        if suspend_animation {
            self.suspended_until = Some(started + Duration::from_secs(1));
            self.simulation.clear();
            self.snap = true;
            self.slow_frames = 0;
        }

        if suspend_animation || self.simulation.active() {
            self.last = Some(started);
            self.next_frame_at = Some(match self.next_frame_at {
                Some(deadline) if deadline <= started => (deadline + interval).max(started),
                Some(deadline) => deadline,
                None => started + interval,
            });
            self.request_frame(window, cx);
        } else {
            self.pause();
        }
    }

    fn request_frame(&mut self, window: &Window, cx: &Context<Self>) {
        if self.frame_pending {
            return;
        }

        self.frame_pending = true;
        let view = cx.entity().downgrade();
        window.on_next_frame(move |window, cx| {
            let _ = view.update(cx, |view, cx| {
                view.frame_pending = false;
                if let Some(deadline) = view.next_frame_at {
                    if Instant::now() >= deadline {
                        cx.notify();
                    } else {
                        view.request_frame(window, cx);
                    }
                }
            });
        });
    }
}

fn path_order(corners: [CursorPoint; 4]) -> [CursorPoint; 4] {
    let turn = |a: CursorPoint, b: CursorPoint, c: CursorPoint| {
        (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
    };

    // GPUI fills a triangle fan. Choose the interior diagonal for a concave
    // outline. If the corners cross during a reversal, uncross just the fill;
    // preserving the actual spring state keeps the next retarget continuous.
    for order in [[0, 1, 2, 3], [1, 2, 3, 0], [0, 1, 3, 2], [0, 2, 1, 3]] {
        let [a, b, c, d] = order.map(|index| corners[index]);
        if turn(a, b, c) * turn(a, c, d) >= 0.0 {
            return [a, b, c, d];
        }
    }

    corners
}

impl Render for CursorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.activation.is_none() {
            self.activation = Some(cx.observe_window_activation(window, |v, _, cx| {
                v.stop();
                cx.notify();
            }));
        }

        let entity = cx.entity();
        canvas(
            |_, _, _| {},
            move |_, (), window, cx| {
                entity.update(cx, |v, cx| v.paint(window, cx));
            },
        )
        .size_full()
    }
}

#[cfg(test)]
mod tests {
    use super::{CursorPoint, Scene, path_order};
    use crate::editor::Mode;
    use gpui::{Bounds, point, px, size};

    #[test]
    fn commands_and_navigation_keep_animation_but_document_and_layout_changes_snap() {
        let original = Scene {
            document: 1,
            pane: 1,
            top: 0,
            left: 0,
            bounds: Bounds::new(point(px(0.), px(0.)), size(px(800.), px(600.))),
            mode: Mode::Normal,
            scale: 1.,
            font_size: 18.,
            cell_width: 9.,
        };
        let mut next = original.clone();
        next.mode = Mode::Command;
        assert!(next.can_animate_from(&original));
        next.mode = Mode::Normal;
        next.top = 100;
        next.left = 30;
        assert!(next.can_animate_from(&original));
        next.document = 2;
        assert!(!next.can_animate_from(&original));
        next.document = 1;
        next.pane = 2;
        assert!(!next.can_animate_from(&original));
        next.pane = 1;
        next.bounds.size.width = px(700.);
        assert!(!next.can_animate_from(&original));
    }

    #[test]
    fn crossed_corners_paint_as_one_connected_polygon() {
        let [a, b, c, d] =
            [(0.0, 0.0), (8.0, 0.0), (8.0, 8.0), (0.0, 8.0)].map(|(x, y)| CursorPoint { x, y });
        assert_eq!(path_order([a, b, c, d]), [a, b, c, d]);
        assert_eq!(path_order([a, b, d, c]), [a, b, c, d]);
        assert_eq!(path_order([a, c, b, d]), [a, b, c, d]);
    }
}
