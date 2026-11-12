//! Image decoding and background loading.

use std::io;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use ::image::codecs::gif::GifDecoder;
use ::image::codecs::png::PngDecoder;
use ::image::codecs::webp::WebPDecoder;
use ::image::{AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use resvg::tiny_skia;
use resvg::usvg::{self, fontdb};
use thiserror::Error;

use crate::types::Bitmap;

/// Why an image could not be loaded.
#[derive(Debug, Error)]
pub enum ImageError {
    /// The data is in no supported format.
    #[error("unsupported image format")]
    Unsupported,
    /// The file could not be read.
    #[error("cannot read image: {0}")]
    Io(#[from] io::Error),
    /// The data looks like a supported format but is malformed.
    #[error("cannot decode image: {0}")]
    Decode(Box<dyn std::error::Error + Send + Sync>),
}

impl From<::image::ImageError> for ImageError {
    // Decoders read from memory, so their IO errors mean malformed data.
    fn from(error: ::image::ImageError) -> Self {
        match error {
            ::image::ImageError::Unsupported(_) => Self::Unsupported,
            e => Self::Decode(Box::new(e)),
        }
    }
}

/// One frame of an image and how long it stays on screen.
#[derive(Debug, Clone)]
pub struct Frame {
    pub bitmap: Bitmap,
    /// Display time before the next frame; zero for a still image.
    pub delay: Duration,
}

/// A decoded image: one frame, or several for an animation.
#[derive(Debug, Clone)]
pub struct Image {
    frames: Vec<Frame>,
}

impl Image {
    /// The frames in display order; never empty.
    pub fn frames(&self) -> &[Frame] {
        &self.frames
    }
}

/// Reads and decodes the image file at `path`, detecting its format from
/// its content.
pub fn decode_file(path: &Path) -> Result<Image, ImageError> {
    decode(&std::fs::read(path)?, path.parent())
}

/// Decodes an image held in memory, such as data read from stdin.
pub fn decode_bytes(bytes: &[u8]) -> Result<Image, ImageError> {
    decode(bytes, None)
}

/// `base_dir` resolves files an SVG references by relative path.
fn decode(bytes: &[u8], base_dir: Option<&Path>) -> Result<Image, ImageError> {
    let cursor = || io::Cursor::new(bytes);
    match ::image::guess_format(bytes) {
        Ok(ImageFormat::Gif) => animated(unlimited(GifDecoder::new(cursor())?)?),
        Ok(ImageFormat::Png) => {
            let decoder = unlimited(PngDecoder::new(cursor())?)?;
            if decoder.is_apng()? {
                animated(decoder.apng()?)
            } else {
                still(decoder)
            }
        }
        Ok(ImageFormat::WebP) => {
            let decoder = unlimited(WebPDecoder::new(cursor())?)?;
            if decoder.has_animation() {
                animated(decoder)
            } else {
                still(decoder)
            }
        }
        Ok(format) => {
            let mut reader = ImageReader::with_format(cursor(), format);
            reader.no_limits();
            still(reader.into_decoder()?)
        }
        Err(_) if looks_like_svg(bytes) => svg(bytes, base_dir),
        Err(_) => Err(ImageError::Unsupported),
    }
}

/// Matches imv's SVG sniffing: an `<svg` tag within the first 4 KiB.
fn looks_like_svg(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(4096)];
    head.windows(4).any(|w| w == b"<svg" || w == b"<SVG")
}

fn svg(bytes: &[u8], base_dir: Option<&Path>) -> Result<Image, ImageError> {
    let mut options = usvg::Options {
        resources_dir: base_dir.map(Path::to_path_buf),
        ..usvg::Options::default()
    };
    // Scanning system fonts takes seconds, so only SVGs with text pay for it.
    if bytes.windows(5).any(|w| w == b"<text") {
        static FONTS: OnceLock<Arc<fontdb::Database>> = OnceLock::new();
        options.fontdb = Arc::clone(FONTS.get_or_init(|| {
            let mut db = fontdb::Database::new();
            db.load_system_fonts();
            Arc::new(db)
        }));
    }
    let tree =
        usvg::Tree::from_data(bytes, &options).map_err(|e| ImageError::Decode(Box::new(e)))?;
    let size = tree.size().to_int_size();
    let mut pixmap = tiny_skia::Pixmap::new(size.width(), size.height())
        .ok_or_else(|| ImageError::Decode("SVG has an empty size".into()))?;
    resvg::render(&tree, tiny_skia::Transform::default(), &mut pixmap.as_mut());
    let bitmap = Bitmap::new(size.width(), size.height(), pixmap.take_demultiplied())
        .map_err(|e| ImageError::Decode(Box::new(e)))?;
    Ok(Image {
        frames: vec![Frame {
            bitmap,
            delay: Duration::ZERO,
        }],
    })
}

// imv imposes no size limits, so large panoramas must load too.
fn unlimited<D: ImageDecoder>(mut decoder: D) -> Result<D, ImageError> {
    decoder.set_limits(Limits::no_limits())?;
    Ok(decoder)
}

fn still(mut decoder: impl ImageDecoder) -> Result<Image, ImageError> {
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(Image {
        frames: vec![Frame {
            bitmap: to_bitmap(image.into_rgba8())?,
            delay: Duration::ZERO,
        }],
    })
}

fn animated<'a>(decoder: impl AnimationDecoder<'a>) -> Result<Image, ImageError> {
    let mut frames = decoder
        .into_frames()
        .map(|frame| {
            let frame = frame?;
            Ok(Frame {
                delay: frame.delay().into(),
                bitmap: to_bitmap(frame.into_buffer())?,
            })
        })
        .collect::<Result<Vec<_>, ImageError>>()?;
    match frames.as_mut_slice() {
        [] => Err(ImageError::Decode("animation has no frames".into())),
        [only] => {
            only.delay = Duration::ZERO;
            Ok(Image { frames })
        }
        _ => Ok(Image { frames }),
    }
}

fn to_bitmap(image: ::image::RgbaImage) -> Result<Bitmap, ImageError> {
    let (width, height) = image.dimensions();
    Bitmap::new(width, height, image.into_raw()).map_err(|e| ImageError::Decode(Box::new(e)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::GifEncoder;
    use image::codecs::png::PngEncoder;
    use image::{Delay, ImageEncoder, ImageFormat, Rgba, RgbaImage};
    use std::path::PathBuf;

    const RED: [u8; 4] = [255, 0, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];

    fn red_then_blue() -> RgbaImage {
        RgbaImage::from_fn(2, 1, |x, _| Rgba(if x == 0 { RED } else { BLUE }))
    }

    fn write(dir: &Path, name: &str, image: &RgbaImage, format: ImageFormat) -> PathBuf {
        let path = dir.join(name);
        image.save_with_format(&path, format).unwrap();
        path
    }

    #[test]
    fn png_file_decodes_to_one_still_frame() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), "a.png", &red_then_blue(), ImageFormat::Png);

        let image = decode_file(&path).unwrap();

        assert_eq!(image.frames().len(), 1);
        let frame = &image.frames()[0];
        assert_eq!(frame.delay, Duration::ZERO);
        assert_eq!((frame.bitmap.width(), frame.bitmap.height()), (2, 1));
        assert_eq!(frame.bitmap.pixels(), [RED, BLUE].concat());
    }

    #[test]
    fn format_is_detected_by_content_not_extension() {
        let dir = tempfile::tempdir().unwrap();
        let gray = RgbaImage::from_pixel(8, 4, Rgba([128, 128, 128, 255]));
        let rgb = DynamicImage::from(gray).into_rgb8();
        let path = dir.path().join("photo.png");
        rgb.save_with_format(&path, ImageFormat::Jpeg).unwrap();

        let image = decode_file(&path).unwrap();

        let bitmap = &image.frames()[0].bitmap;
        assert_eq!((bitmap.width(), bitmap.height()), (8, 4));
        assert!(bitmap.pixels()[0].abs_diff(128) <= 2);
    }

    #[test]
    fn exif_orientation_is_applied() {
        // Little-endian TIFF with one IFD entry: Orientation (0x0112) = 6,
        // which means rotate 90 degrees clockwise.
        let exif = vec![
            b'I', b'I', 42, 0, 8, 0, 0, 0, 1, 0, 0x12, 0x01, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0,
            0,
        ];
        let mut bytes = Vec::new();
        let mut encoder = PngEncoder::new(&mut bytes);
        encoder.set_exif_metadata(exif).unwrap();
        red_then_blue().write_with_encoder(encoder).unwrap();

        let image = decode_bytes(&bytes).unwrap();

        let bitmap = &image.frames()[0].bitmap;
        assert_eq!((bitmap.width(), bitmap.height()), (1, 2));
        assert_eq!(bitmap.pixels(), [RED, BLUE].concat());
    }

    fn two_frame_gif() -> Vec<u8> {
        let frames = [(RED, 100), (BLUE, 250)].map(|(color, ms)| {
            ::image::Frame::from_parts(
                RgbaImage::from_pixel(2, 2, Rgba(color)),
                0,
                0,
                Delay::from_numer_denom_ms(ms, 1),
            )
        });
        let mut bytes = Vec::new();
        GifEncoder::new(&mut bytes).encode_frames(frames).unwrap();
        bytes
    }

    #[test]
    fn animated_gif_decodes_every_frame_with_its_delay() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("anim.gif");
        std::fs::write(&path, two_frame_gif()).unwrap();

        let image = decode_file(&path).unwrap();

        let delays: Vec<Duration> = image.frames().iter().map(|f| f.delay).collect();
        assert_eq!(
            delays,
            [Duration::from_millis(100), Duration::from_millis(250)]
        );
        assert_eq!(&image.frames()[0].bitmap.pixels()[..4], RED);
        assert_eq!(&image.frames()[1].bitmap.pixels()[..4], BLUE);
    }

    #[test]
    fn single_frame_gif_is_a_still_image() {
        let mut bytes = Vec::new();
        let frame =
            ::image::Frame::from_parts(red_then_blue(), 0, 0, Delay::from_numer_denom_ms(500, 1));
        GifEncoder::new(&mut bytes).encode_frame(frame).unwrap();

        let image = decode_bytes(&bytes).unwrap();

        assert_eq!(image.frames().len(), 1);
        assert_eq!(image.frames()[0].delay, Duration::ZERO);
    }

    const SVG: &str = r##"<?xml version="1.0"?>
<svg xmlns="http://www.w3.org/2000/svg" width="4" height="2">
  <rect width="2" height="2" fill="#f00"/>
  <rect x="2" width="2" height="2" fill="#00f"/>
</svg>"##;

    #[test]
    fn svg_renders_at_its_intrinsic_size() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("drawing");
        std::fs::write(&path, SVG).unwrap();

        let image = decode_file(&path).unwrap();

        let bitmap = &image.frames()[0].bitmap;
        assert_eq!((bitmap.width(), bitmap.height()), (4, 2));
        assert_eq!(&bitmap.pixels()[..4], RED);
        assert_eq!(&bitmap.pixels()[12..16], BLUE);
    }

    #[test]
    fn unknown_data_is_unsupported() {
        let result = decode_bytes(b"just some text, not an image");

        assert!(matches!(result, Err(ImageError::Unsupported)));
    }

    #[test]
    fn missing_file_is_an_io_error() {
        let dir = tempfile::tempdir().unwrap();

        let result = decode_file(&dir.path().join("missing.png"));

        assert!(matches!(result, Err(ImageError::Io(_))));
    }

    #[test]
    fn truncated_png_is_a_decode_error() {
        let mut bytes = Vec::new();
        red_then_blue()
            .write_to(&mut io::Cursor::new(&mut bytes), ImageFormat::Png)
            .unwrap();
        bytes.truncate(bytes.len() / 2);

        let result = decode_bytes(&bytes);

        assert!(matches!(result, Err(ImageError::Decode(_))), "{result:?}");
    }
}
