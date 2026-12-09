//! Procedural aurora backdrop: a few soft glows and one faint ribbon over the theme ink.
//!
//! The image is generated once per palette on the background executor and drawn as one
//! cached GPU image with cover fitting, so resizing, typing and scrolling never
//! regenerate it. Its content is deliberately low-frequency: glass islands sit on top,
//! and the backdrop must read as atmosphere, never as detail behind code.
use gpui::{Hsla, RenderImage, Rgba};
use std::sync::Arc;

/// Generated pixel size. Cover fitting scales it to the window; the smooth content
/// cannot reveal upscaling, and the size bounds GPU memory to 4 MiB.
pub const WIDTH: u32 = 1280;
pub const HEIGHT: u32 = 800;

/// Colors that determine the generated image; a change requires regeneration.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub ink: [f32; 3],
    pub glow: [[f32; 3]; 3],
    pub is_light: bool,
}

impl Palette {
    pub fn new(ink: Hsla, glow: [Hsla; 3], is_light: bool) -> Self {
        let channels = |color: Hsla| {
            let color = Rgba::from(color);
            [color.r, color.g, color.b]
        };
        Self {
            ink: channels(ink),
            glow: glow.map(channels),
            is_light,
        }
    }
}

/// One elliptical glow in normalized coordinates (x across width, y across height).
struct Glow {
    center: (f32, f32),
    radius: (f32, f32),
    strength: f32,
}

/// Glow placement: the brightest sits behind the explorer and title row, the others
/// frame the editor's right and lower edges where little code is drawn.
const GLOWS: [Glow; 3] = [
    Glow {
        center: (0.12, 0.06),
        radius: (0.62, 0.5),
        strength: 0.55,
    },
    Glow {
        center: (0.96, 0.4),
        radius: (0.42, 0.6),
        strength: 0.4,
    },
    Glow {
        center: (0.6, 1.08),
        radius: (0.62, 0.42),
        strength: 0.42,
    },
];

fn linear(channel: f32) -> f32 {
    if channel <= 0.04045 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

fn encode(channel: f32) -> f32 {
    let channel = channel.clamp(0., 1.);
    if channel <= 0.003_130_8 {
        channel * 12.92
    } else {
        1.055 * channel.powf(1. / 2.4) - 0.055
    }
}

/// Deterministic per-pixel noise in [-0.5, 0.5), used to dither gradients.
fn noise(x: u32, y: u32) -> f32 {
    let mut hash = x.wrapping_mul(0x9e37_79b1) ^ y.wrapping_mul(0x85eb_ca77);
    hash ^= hash >> 15;
    hash = hash.wrapping_mul(0x2c1b_3c6d);
    hash ^= hash >> 12;
    (hash & 0xffff) as f32 / 65536. - 0.5
}

/// Renders the backdrop as BGRA pixels for GPUI.
pub fn render(palette: Palette) -> Arc<RenderImage> {
    let ink = palette.ink.map(linear);
    let glow = palette.glow.map(|color| color.map(linear));
    let aspect = WIDTH as f32 / HEIGHT as f32;
    let mut pixels = image::RgbaImage::new(WIDTH, HEIGHT);

    for (x, y, pixel) in pixels.enumerate_pixels_mut() {
        let u = (x as f32 + 0.5) / WIDTH as f32;
        let v = (y as f32 + 0.5) / HEIGHT as f32;
        let mut color = ink;

        for (index, spot) in GLOWS.iter().enumerate() {
            let dx = (u - spot.center.0) / spot.radius.0;
            let dy = (v - spot.center.1) / spot.radius.1;
            let weight = spot.strength * (-(dx * dx + dy * dy) * 2.2).exp();
            for channel in 0..3 {
                color[channel] += (glow[index][channel] - color[channel]) * weight;
            }
        }

        // A faint ribbon rising to the right, blending the first two glow colors.
        let ribbon_center = 0.78 - 0.42 * u + 0.05 * (u * std::f32::consts::TAU * 1.2).sin();
        let distance = (v - ribbon_center) * aspect.recip() * 1.6;
        let ribbon = 0.16 * (-(distance / 0.06).powi(2)).exp() * (1. - (u - 0.55).abs());
        for channel in 0..3 {
            let tint = glow[0][channel] + (glow[1][channel] - glow[0][channel]) * u;
            color[channel] += (tint - color[channel]) * ribbon.max(0.);
        }

        // A gentle vignette keeps the window edges calm on dark palettes.
        if !palette.is_light {
            let edge = ((u - 0.5).powi(2) + (v - 0.5).powi(2)) * 0.55;
            for value in &mut color {
                *value *= 1. - edge;
            }
        }

        let dither = noise(x, y) / 255.;
        let [red, green, blue] = color.map(|value| (encode(value) + dither) * 255.);
        // GPUI consumes BGRA.
        *pixel = image::Rgba([
            blue.round().clamp(0., 255.) as u8,
            green.round().clamp(0., 255.) as u8,
            red.round().clamp(0., 255.) as u8,
            255,
        ]);
    }

    Arc::new(RenderImage::new(vec![image::Frame::new(pixels)]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::rgb;

    fn palette() -> Palette {
        Palette::new(
            rgb(0x040814).into(),
            [
                rgb(0x008e84).into(),
                rgb(0x2864a8).into(),
                rgb(0x5f3c91).into(),
            ],
            false,
        )
    }

    #[test]
    fn backdrop_is_deterministic_bounded_bgra_and_brightest_near_the_first_glow() {
        let first = render(palette());
        let second = render(palette());
        let bytes = first.as_bytes(0).unwrap();
        assert_eq!(bytes, second.as_bytes(0).unwrap());
        assert_eq!(first.size(0).width.0 as u32, WIDTH);
        assert_eq!(first.size(0).height.0 as u32, HEIGHT);
        assert_eq!(bytes.len(), (WIDTH * HEIGHT * 4) as usize);

        let pixel = |x: u32, y: u32| {
            let at = ((y * WIDTH + x) * 4) as usize;
            [bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]
        };
        // The teal glow raises green and blue far above the ink near its center.
        let glow = pixel(WIDTH / 8, HEIGHT / 16);
        assert_eq!(glow[3], 255);
        assert!(glow[1] > 0x30 && glow[0] > 0x30, "{glow:?}");
        assert!(glow[2] < glow[1], "BGRA order keeps red lowest: {glow:?}");

        // Away from every glow the backdrop stays close to the ink.
        let calm = pixel(WIDTH * 2 / 5, HEIGHT / 2);
        assert!(
            calm[0] < 0x40 && calm[1] < 0x40 && calm[2] < 0x30,
            "{calm:?}"
        );
    }

    #[test]
    fn light_palettes_stay_light() {
        let light = render(Palette::new(
            rgb(0xeaf1f8).into(),
            [
                rgb(0x97e2d8).into(),
                rgb(0xcbc3f5).into(),
                rgb(0xfdd5b8).into(),
            ],
            true,
        ));
        let bytes = light.as_bytes(0).unwrap();
        let (pixels, remainder) = bytes.as_chunks::<4>();
        assert!(remainder.is_empty());
        let minimum = pixels
            .iter()
            .map(|[blue, green, red, _]| (*blue).min(*green).min(*red))
            .min()
            .unwrap();
        assert!(minimum > 0x90, "darkest channel {minimum:#x}");
    }
}
