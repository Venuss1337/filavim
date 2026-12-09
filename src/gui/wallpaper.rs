//! Native backdrop: the procedural aurora or one bounded, frosted wallpaper decode,
//! each kept as one reusable GPUI image ID.
use super::{backdrop, theme::Theme};
use crate::{
    appearance::{BackgroundConfig, Fit},
    config::Config,
};
use gpui::{prelude::*, *};
use std::{
    io::{Cursor, Read},
    path::{Path, PathBuf},
    sync::Arc,
};

/// Longest side of a frosted wallpaper. Blurred content gains nothing from more pixels,
/// and the bound keeps the blur fast and the GPU texture small.
const FROSTED_MAX_SIDE: u32 = 1600;

pub fn decode(path: &Path, blur: f32) -> anyhow::Result<Arc<RenderImage>> {
    use anyhow::{Context, ensure};
    const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
    const MAX_PIXELS: u64 = 32 * 1024 * 1024;
    let file =
        std::fs::File::open(path).with_context(|| format!("Cannot open {}", path.display()))?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file() && metadata.len() <= MAX_FILE_BYTES,
        "Wallpaper must be a regular file no larger than 64 MiB"
    );

    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_FILE_BYTES,
        "Wallpaper exceeds 64 MiB"
    );

    let header = image::ImageReader::new(Cursor::new(&bytes)).with_guessed_format()?;
    let format = header.format().context("Unrecognized wallpaper image")?;
    ensure!(
        matches!(
            format,
            image::ImageFormat::Png | image::ImageFormat::Jpeg | image::ImageFormat::WebP
        ),
        "Use a PNG, JPEG or WebP wallpaper"
    );
    let (width, height) = header.into_dimensions()?;
    ensure!(
        width > 0 && height > 0 && u64::from(width) * u64::from(height) <= MAX_PIXELS,
        "Wallpaper exceeds 32 megapixels"
    );

    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let mut rgba = reader
        .decode()
        .context("Cannot decode wallpaper")?
        .into_rgba8();

    if blur > 0. {
        rgba = frost(rgba, blur);
    }

    // GPUI consumes BGRA pixels; the image decoder yields RGBA.
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }

    Ok(Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])))
}

/// Downscale and blur once so glass reads as frosted and detail never competes with code.
fn frost(image: image::RgbaImage, blur: f32) -> image::RgbaImage {
    let (width, height) = image.dimensions();
    let scale = (FROSTED_MAX_SIDE as f32 / width.max(height) as f32).min(1.);
    let image = if scale < 1. {
        image::imageops::resize(
            &image,
            ((width as f32 * scale).round() as u32).max(1),
            ((height as f32 * scale).round() as u32).max(1),
            image::imageops::FilterType::Triangle,
        )
    } else {
        image
    };

    image::imageops::fast_blur(&image, blur)
}

#[derive(Clone)]
pub struct WallpaperError(pub String);

/// What the current image shows, so only a changed source starts new work.
#[derive(Clone, Debug, PartialEq)]
enum Source {
    File { path: PathBuf, blur: f32 },
    Backdrop(backdrop::Palette),
}

pub struct Wallpaper {
    settings: Option<BackgroundConfig>,
    theme: Theme,
    source: Option<Source>,
    image: Option<Arc<RenderImage>>,
    task: Option<Task<()>>,
    generation: u64,
}

impl EventEmitter<WallpaperError> for Wallpaper {}

impl Wallpaper {
    pub fn new(config: &Config, theme: Theme, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| {
            if let Some(image) = this.image.take() {
                cx.drop_image(image, None);
            }
        })
        .detach();
        let mut this = Self {
            settings: None,
            theme,
            source: None,
            image: None,
            task: None,
            generation: 0,
        };
        this.configure(config, theme, false, cx);
        this
    }

    /// Apply settings or a theme change. Fit, opacity and tint changes reuse the current
    /// image; a different file, blur or backdrop palette (or `force`) loads a new one.
    pub fn configure(
        &mut self,
        config: &Config,
        theme: Theme,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        let next = &config.background;
        let source = next.enabled.then(|| {
            match next
                .image
                .clone()
                .filter(|path| !path.as_os_str().is_empty())
            {
                // Relative wallpapers are anchored to the configuration directory, not a project.
                Some(path) => Source::File {
                    path: if path.is_absolute() {
                        path
                    } else {
                        Config::path().parent().unwrap_or(Path::new(".")).join(path)
                    },
                    blur: next.blur,
                },
                None => Source::Backdrop(backdrop::Palette::new(
                    theme.base,
                    theme.glow,
                    theme.is_light,
                )),
            }
        });
        self.theme = theme;
        self.settings = Some(next.clone());
        if !force && source == self.source {
            cx.notify();
            return;
        }

        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.task = None;
        self.source = source.clone();
        if let Some(old) = self.image.take() {
            cx.drop_image(old, None);
        }
        let Some(source) = source else {
            cx.notify();
            return;
        };

        let work = cx.background_executor().spawn(async move {
            match source {
                Source::File { path, blur } => decode(&path, blur),
                Source::Backdrop(palette) => Ok(backdrop::render(palette)),
            }
        });
        self.task = Some(cx.spawn(async move |view, cx| {
            let result = work.await;
            let _ = view.update(cx, |view, cx| {
                if view.generation != generation {
                    return;
                }
                match result {
                    Ok(image) => view.image = Some(image),
                    Err(error) => {
                        cx.emit(WallpaperError(format!("Wallpaper unavailable: {error:#}")))
                    }
                }

                view.task = None;
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Render for Wallpaper {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let settings = self.settings.as_ref().cloned().unwrap_or_default();
        let wallpaper = matches!(self.source, Some(Source::File { .. }));
        let fit = match settings.fit {
            _ if !wallpaper => ObjectFit::Cover,
            Fit::Cover => ObjectFit::Cover,
            Fit::Contain => ObjectFit::Contain,
            Fit::Stretch => ObjectFit::Fill,
        };
        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(self.theme.base)
            .when_some(self.image.clone(), |d, image| {
                d.child(
                    img(image)
                        .size_full()
                        .object_fit(fit)
                        .opacity(settings.opacity),
                )
                // Arbitrary artwork gets the themed readability overlay; the aurora is
                // already designed for it.
                .when(wallpaper, |d| {
                    d.child(
                        div()
                            .absolute()
                            .size_full()
                            .top(px(0.))
                            .left(px(0.))
                            .bg(self.theme.base.opacity(settings.overlay_opacity)),
                    )
                })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn image_formats_are_decoded_once_to_bgra_and_invalid_files_fail() {
        let temp = tempfile::tempdir().unwrap();

        for (extension, format) in [
            ("png", image::ImageFormat::Png),
            ("jpg", image::ImageFormat::Jpeg),
            ("webp", image::ImageFormat::WebP),
        ] {
            let path = temp.path().join(format!("wall.{extension}"));
            image::RgbImage::from_pixel(4, 2, image::Rgb([10, 20, 220]))
                .save_with_format(&path, format)
                .unwrap();
            let image = decode(&path, 0.).unwrap();
            assert_eq!(image.frame_count(), 1);
            assert_eq!(image.size(0).width.0, 4);
            if extension != "jpg" {
                assert_eq!(&image.as_bytes(0).unwrap()[..4], &[220, 20, 10, 255]);
            }
            let retained = image.clone();
            assert_eq!(image.id, retained.id);
        }

        assert!(decode(&temp.path().join("missing.png"), 0.).is_err());
        let bad = temp.path().join("bad.png");
        std::fs::write(&bad, b"not an image").unwrap();
        assert!(decode(&bad, 0.).is_err());
        let large = temp.path().join("large.png");
        let file = std::fs::File::create(&large).unwrap();
        file.set_len(64 * 1024 * 1024 + 1).unwrap();
        assert!(decode(&large, 0.).is_err());
    }

    #[test]
    fn frosting_bounds_size_softens_detail_and_keeps_bgra_order() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("stripes.png");
        image::RgbImage::from_fn(3200, 40, |x, _| {
            if x % 2 == 0 {
                image::Rgb([200, 0, 40])
            } else {
                image::Rgb([0, 0, 40])
            }
        })
        .save(&path)
        .unwrap();

        let image = decode(&path, 6.).unwrap();
        assert_eq!(image.size(0).width.0 as u32, FROSTED_MAX_SIDE);
        assert_eq!(image.size(0).height.0, 20);
        let bytes = image.as_bytes(0).unwrap();
        let middle = ((10 * FROSTED_MAX_SIDE + 800) * 4) as usize;
        let [blue, green, red, alpha] = [
            bytes[middle],
            bytes[middle + 1],
            bytes[middle + 2],
            bytes[middle + 3],
        ];
        // Alternating columns average out; red stays in the third BGRA byte.
        assert!((80..=120).contains(&red), "red {red}");
        assert!((38..=42).contains(&blue), "blue {blue}");
        assert_eq!((green, alpha), (0, 255));
    }

    #[test]
    fn fitting_is_centered_cropped_or_letterboxed_without_dpi_assumptions() {
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(100.), px(100.)));
        let dimensions = size(DevicePixels(200), DevicePixels(100));
        let cover = ObjectFit::Cover.get_bounds(bounds, dimensions);
        assert_eq!(cover.size, size(px(200.), px(100.)));
        assert_eq!(cover.origin.x, px(-50.));
        let contain = ObjectFit::Contain.get_bounds(bounds, dimensions);
        assert_eq!(contain.size, size(px(100.), px(50.)));
        assert_eq!(contain.origin.y, px(25.));
        assert_eq!(ObjectFit::Fill.get_bounds(bounds, dimensions), bounds);
    }
}
