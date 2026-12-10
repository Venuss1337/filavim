//! Four independent springs for the visual caret. The editor owns the logical cursor.
//!
//! The spring and directional timing adapt Neovide's MIT-licensed cursor renderer.
//! See THIRD_PARTY_NOTICES.md for the pinned revision and retained license.

use crate::config::CursorConfig;

const SETTLED_DISTANCE_PX: f32 = 0.01;
const MAX_FRAME_GAP_SECONDS: f32 = 0.18;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    fn difference(self, origin: Self) -> Self {
        Self {
            x: self.x - origin.x,
            y: self.y - origin.y,
        }
    }

    fn normalized(self) -> Self {
        let length = self.x.hypot(self.y);
        if length > 0.0 && length.is_finite() {
            Self {
                x: self.x / length,
                y: self.y / length,
            }
        } else {
            Self::default()
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Geometry {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Geometry {
    pub fn corners(self) -> [Point; 4] {
        let right = self.x + self.width;
        let bottom = self.y + self.height;

        [
            Point {
                x: self.x,
                y: self.y,
            },
            Point {
                x: right,
                y: self.y,
            },
            Point {
                x: right,
                y: bottom,
            },
            Point {
                x: self.x,
                y: bottom,
            },
        ]
    }

    fn valid(self) -> bool {
        self.width > 0.0
            && self.height > 0.0
            && self
                .corners()
                .iter()
                .all(|p| p.x.is_finite() && p.y.is_finite())
    }
}

#[derive(Default)]
struct Spring {
    // Signed distance from the current position to the destination.
    displacement: f32,
    velocity: f32,
}

impl Spring {
    fn advance(&mut self, dt: f32, omega: f32, decay: f32) -> bool {
        if self.displacement == 0.0 {
            *self = Self::default();
            return false;
        }

        // The critically damped solution is (a + b*t) * exp(-omega*t).
        // These initial conditions preserve both displacement and its derivative.
        let a = self.displacement;
        let b = a * omega + self.velocity;

        self.displacement = (a + b * dt) * decay;
        self.velocity = (b - omega * (a + b * dt)) * decay;

        if !self.displacement.is_finite() || self.displacement.abs() < SETTLED_DISTANCE_PX {
            *self = Self::default();
            false
        } else {
            true
        }
    }
}

#[derive(Default)]
struct Corner {
    destination: Point,
    x: Spring,
    y: Spring,
    animation_length: f32,
}

impl Corner {
    fn position(&self) -> Point {
        Point {
            x: self.destination.x - self.x.displacement,
            y: self.destination.y - self.y.displacement,
        }
    }

    fn retarget(&mut self, destination: Point, animation_length: f32) {
        if destination != self.destination {
            let displacement = destination.difference(self.position());
            self.destination = destination;
            self.x.displacement = displacement.x;
            self.y.displacement = displacement.y;
        }
        self.animation_length = animation_length;
    }

    fn advance(&mut self, dt: f32) -> bool {
        if self.animation_length <= dt {
            self.x = Spring::default();
            self.y = Spring::default();
            return false;
        }

        // Neovide's duration gives the exponential envelope four time constants.
        // Settlement still depends on the remaining pixel distance.
        let omega = 4.0 / self.animation_length;
        let decay = (-omega * dt).exp();
        self.x.advance(dt, omega, decay) | self.y.advance(dt, omega, decay)
    }
}

#[derive(Default)]
pub struct Cursor {
    corners: [Corner; 4],
    target: Option<Geometry>,
    animating: bool,
}

impl Cursor {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn active(&self) -> bool {
        self.animating
    }

    pub fn corners(&self) -> [Point; 4] {
        std::array::from_fn(|index| self.corners[index].position())
    }

    /// Move the entire trajectory with a scrolling viewport without changing spring energy.
    pub fn translate(&mut self, offset: Point) {
        if let Some(target) = &mut self.target {
            target.x += offset.x;
            target.y += offset.y;
            for corner in &mut self.corners {
                corner.destination.x += offset.x;
                corner.destination.y += offset.y;
            }
        }
    }

    fn snap(&mut self, target: Geometry) {
        self.corners = target.corners().map(|destination| Corner {
            destination,
            ..Corner::default()
        });
        self.target = Some(target);
        self.animating = false;
    }

    pub fn step(
        &mut self,
        target: Geometry,
        dt: f32,
        snap: bool,
        config: &CursorConfig,
        cell_width: f32,
    ) {
        if !target.valid() {
            self.clear();
            return;
        }

        if !config.active() || snap || !(0.0..=MAX_FRAME_GAP_SECONDS).contains(&dt) {
            self.snap(target);
            return;
        }

        let Some(previous) = self.target else {
            self.snap(target);
            return;
        };
        if previous != target {
            let moved = (target.x - previous.x).abs() > SETTLED_DISTANCE_PX
                || (target.y - previous.y).abs() > SETTLED_DISTANCE_PX;
            if !moved && target.width != previous.width {
                // In-place shape changes put the new modal caret at the edit position.
                self.snap(target);
                return;
            }

            self.retarget(target, cell_width, config);
        }

        if self.animating {
            self.animating = false;
            for corner in &mut self.corners {
                self.animating |= corner.advance(dt);
            }
        }
    }

    fn retarget(&mut self, target: Geometry, cell_width: f32, config: &CursorConfig) {
        let destinations = target.corners();
        // Neovide measures a bar relative to its full cell, whose center can be
        // outside the actual caret. A wide block can occupy more than one cell.
        let cell_width = if cell_width.is_finite() {
            cell_width.max(target.width)
        } else {
            target.width
        };
        let right = target.width / cell_width - 0.5;
        let relative = [
            Point { x: -0.5, y: -0.5 },
            Point { x: right, y: -0.5 },
            Point { x: right, y: 0.5 },
            Point { x: -0.5, y: 0.5 },
        ];
        let movement: [Point; 4] = std::array::from_fn(|index| {
            destinations[index].difference(self.corners[index].destination)
        });
        let alignments: [f32; 4] = std::array::from_fn(|index| {
            let direction = movement[index].normalized();
            let corner = relative[index].normalized();
            direction.x * corner.x + direction.y * corner.y
        });
        let slowest = alignments.into_iter().fold(f32::INFINITY, f32::min);
        let fastest = alignments.into_iter().fold(f32::NEG_INFINITY, f32::max);
        let range = fastest - slowest;

        let standard = config.duration_ms as f32 / 1000.0;
        let short = config.short_duration_ms.min(config.duration_ms) as f32 / 1000.0;
        let trail = if config.smear && config.trail_size.is_finite() {
            config.trail_size.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let leading = standard * (1.0 - trail);

        for (index, corner) in self.corners.iter_mut().enumerate() {
            let jump = movement[index];
            let duration = if (jump.x / cell_width).abs() <= 2.001
                && (jump.y / target.height).abs() <= 0.001
            {
                short
            } else {
                let alignment = if range > 0.0 {
                    ((alignments[index] - slowest) / range).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                standard + (leading - standard) * alignment
            };

            corner.retarget(destinations[index], duration);
        }

        self.target = Some(target);
        self.animating = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f32, y: f32) -> Geometry {
        Geometry {
            x,
            y,
            width: 10.0,
            height: 26.0,
        }
    }

    fn equal_px(actual: f32, expected: f32) {
        assert!((actual - expected).abs() < 0.001, "{actual} != {expected}");
    }

    #[test]
    fn first_frame_matches_pinned_neovide_reference() {
        let config = CursorConfig::default();
        let frame = 1.0 / 120.0;
        let mut cursor = Cursor::default();
        cursor.step(at(0.0, 0.0), 0.0, false, &config, 10.0);
        cursor.step(at(60.0, 52.0), frame, false, &config, 10.0);

        // Upstream Corner::jump/update at 71bac116: diagonal movement gives
        // 150, 69.64, 0 and 80.36 ms to these four corners respectively.
        for (corner, (x, y)) in cursor.corners().into_iter().zip([
            (1.27926, 1.10869),
            (15.02768, 4.35732),
            (70.0, 78.0),
            (3.93407, 29.40952),
        ]) {
            equal_px(corner.x, x);
            equal_px(corner.y, y);
        }

        for width in [2.0, 10.0] {
            let initial = Geometry {
                width,
                ..at(0.0, 0.0)
            };
            let target = Geometry { x: 10.0, ..initial };
            cursor.step(initial, 0.0, true, &config, 10.0);
            cursor.step(target, frame, false, &config, 10.0);
            for (corner, start) in cursor.corners().into_iter().zip(initial.corners()) {
                equal_px(corner.x - start.x, 2.03237);
                equal_px(corner.y, start.y);
            }
        }
    }

    #[test]
    fn retarget_keeps_momentum_and_reversals_settle_at_each_refresh_rate() {
        let config = CursorConfig::default();
        for hz in [60.0, 120.0, 165.0] {
            let frame = 1.0 / hz;
            let mut cursor = Cursor::default();
            cursor.step(at(0.0, 0.0), frame, false, &config, 10.0);
            cursor.step(at(10.0, 0.0), frame, false, &config, 10.0);
            let before = cursor.corners[0].x.velocity;
            let position = cursor.corners()[0];

            cursor.step(at(0.0, 0.0), 0.0, false, &config, 10.0);
            equal_px(cursor.corners[0].x.velocity, before);
            equal_px(cursor.corners()[0].x, position.x);

            for (x, y) in [(0.0, 26.0), (-70.0, 26.0), (40.0, -26.0), (20.0, 52.0)] {
                cursor.step(at(x, y), frame, false, &config, 10.0);
                assert!(
                    cursor
                        .corners()
                        .iter()
                        .all(|p| p.x.is_finite() && p.y.is_finite())
                );
            }

            let target = at(20.0, 52.0);
            assert!(cursor.active());
            for _ in 0..165 {
                cursor.step(target, frame, false, &config, 10.0);
            }
            assert_eq!(cursor.corners(), target.corners());
            assert!(!cursor.active());
        }
    }

    #[test]
    fn exact_leading_edge_and_rigid_motion_are_independent_of_refresh_rate() {
        for (target, leaders) in [
            (at(40.0, 0.0), [1, 2]),
            (at(-40.0, 0.0), [0, 3]),
            (at(0.0, 26.0), [2, 3]),
            (at(0.0, -26.0), [0, 1]),
        ] {
            let initial = at(0.0, 0.0);
            let config = CursorConfig::default();
            let mut cursor = Cursor::default();
            cursor.step(initial, 0.0, false, &config, 10.0);
            cursor.step(target, 0.0, false, &config, 10.0);

            for (index, corner) in cursor.corners().into_iter().enumerate() {
                let expected = if leaders.contains(&index) {
                    target
                } else {
                    initial
                };
                assert_eq!(corner, expected.corners()[index]);
            }

            let rigid = CursorConfig {
                smear: false,
                ..config
            };
            cursor.step(initial, 0.0, true, &rigid, 10.0);
            cursor.step(target, 1.0 / 165.0, false, &rigid, 10.0);

            let corners = cursor.corners();
            equal_px(corners[1].x - corners[0].x, initial.width);
            equal_px(corners[3].y - corners[0].y, initial.height);
            assert_ne!(corners, target.corners());
        }
    }

    #[test]
    fn short_moves_use_the_cell_width_and_cap_the_duration() {
        let config = CursorConfig {
            duration_ms: 30,
            ..CursorConfig::default()
        };
        let initial = Geometry {
            width: 2.0,
            ..at(0.0, 0.0)
        };
        let mut cursor = Cursor::default();

        for x in [-20.0, 20.0] {
            let target = Geometry { x, ..initial };
            cursor.step(initial, 0.0, true, &config, 10.0);
            cursor.step(target, 0.0, false, &config, 10.0);
            assert_eq!(cursor.corners(), initial.corners());
            assert!(cursor.corners.iter().all(|c| c.animation_length == 0.030));
        }

        let target = Geometry { x: 21.0, ..initial };
        cursor.step(initial, 0.0, true, &config, 10.0);
        cursor.step(target, 0.0, false, &config, 10.0);
        assert_eq!(cursor.corners()[1], target.corners()[1]);
        assert_ne!(cursor.corners()[0], target.corners()[0]);
    }

    #[test]
    fn fixed_target_uses_elapsed_time_and_moves_with_viewport() {
        let config = CursorConfig::default();
        let initial = at(0.0, 26.0);
        let target = at(80.0, 26.0);
        let mut cursor = Cursor::default();
        let mut fast = Cursor::default();
        cursor.step(initial, 0.0, false, &config, 10.0);
        fast.step(initial, 0.0, false, &config, 10.0);
        cursor.step(target, 1.0 / 60.0, false, &config, 10.0);

        for _ in 0..2 {
            fast.step(target, 1.0 / 120.0, false, &config, 10.0);
        }
        fast.translate(Point { x: 0.0, y: -26.0 });
        fast.step(at(80.0, 0.0), 0.0, false, &config, 10.0);
        assert!(fast.active());

        for (normal, scrolled) in cursor.corners().into_iter().zip(fast.corners()) {
            equal_px(normal.x, scrolled.x);
            equal_px(normal.y - 26.0, scrolled.y);
        }
    }

    #[test]
    fn invalid_timing_disabled_and_shape_only_changes_snap_cleanly() {
        let mut cursor = Cursor::default();
        let config = CursorConfig::default();
        let target = at(80.0, 26.0);

        for dt in [0.2, f32::NAN, f32::INFINITY, -0.01] {
            cursor.step(at(0.0, 0.0), 0.0, false, &config, 10.0);
            cursor.step(target, dt, false, &config, 10.0);
            assert_eq!(cursor.corners(), target.corners());
            assert!(!cursor.active());
        }

        for config in [
            CursorConfig {
                enabled: false,
                ..config.clone()
            },
            CursorConfig {
                reduced_motion: true,
                ..config.clone()
            },
            CursorConfig {
                duration_ms: 0,
                ..config.clone()
            },
        ] {
            cursor.step(at(100.0, 0.0), 0.0, true, &config, 10.0);
            cursor.step(target, 0.0, false, &config, 10.0);
            assert_eq!(cursor.corners(), target.corners());
            assert!(!cursor.active());
        }

        let bar = Geometry {
            width: 2.0,
            ..target
        };
        cursor.step(bar, 0.0, false, &config, 10.0);
        assert_eq!(cursor.corners(), bar.corners());
        cursor.step(bar, 0.0, false, &config, 10.0);
        assert!(!cursor.active());

        cursor.step(Geometry { x: f32::NAN, ..bar }, 0.0, false, &config, 10.0);
        assert!(!cursor.active());
        assert!(
            cursor
                .corners()
                .iter()
                .all(|p| p.x.is_finite() && p.y.is_finite())
        );
    }

    #[test]
    fn obsolete_settings_load_and_other_preferences_survive_persistence() {
        let text = "font_size=23\n[completion]\nauto_trigger=false\n[cursor]\npixiedust=true\nintensity=2.5\nduration_ms=70\nsmear=true\n";
        let c = crate::config::Config::parse(text).unwrap();
        assert_eq!(c.font_size, 23.);
        assert!(!c.completion.auto_trigger);
        assert_eq!(c.cursor.duration_ms, 70);
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config.toml");
        std::fs::write(&path, text).unwrap();
        let c = crate::setup::save_setting(&path, "cursor.trail_size", "0.8").unwrap();
        assert_eq!(c.cursor.trail_size, 0.8);
        assert_eq!(c.font_size, 23.);
        assert!(!c.completion.auto_trigger);
        let before = std::fs::read_to_string(&path).unwrap();
        assert!(crate::setup::save_setting(&path, "cursor.pixiedust", "true").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        assert!(crate::config::Config::parse("[cursor]\ntrail_size=1.1").is_err());
        assert!(crate::config::Config::parse("[cursor]\ntrail_szie=0.5").is_err());
    }
}
