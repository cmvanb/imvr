//! Image decoding and background loading.

use std::io;
use std::path::Path;
use std::time::Duration;

use ::image::{DynamicImage, ImageDecoder, ImageReader, Limits};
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
    decode_bytes(&std::fs::read(path)?)
}

/// Decodes an image held in memory, such as data read from stdin.
pub fn decode_bytes(bytes: &[u8]) -> Result<Image, ImageError> {
    let mut reader = ImageReader::new(io::Cursor::new(bytes)).with_guessed_format()?;
    reader.limits(Limits::no_limits());
    let mut decoder = reader.into_decoder()?;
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

fn to_bitmap(image: ::image::RgbaImage) -> Result<Bitmap, ImageError> {
    let (width, height) = image.dimensions();
    Bitmap::new(width, height, image.into_raw()).map_err(|e| ImageError::Decode(Box::new(e)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::png::PngEncoder;
    use image::{ImageEncoder, ImageFormat, Rgba, RgbaImage};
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
