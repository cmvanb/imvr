//! Image decoding and background loading.

use std::io;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use ::image::codecs::gif::GifDecoder;
use ::image::codecs::png::PngDecoder;
use ::image::codecs::webp::WebPDecoder;
use ::image::{AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use calloop::channel::{Channel, Sender};
use jxl_oxide::{JxlImage, PixelFormat};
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
    /// A newer [`Loader::request`] replaced this one before it started.
    #[error("load superseded by a newer request")]
    Superseded,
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
    /// The frame's pixels, already oriented.
    pub bitmap: Bitmap,
    /// Display time before the next frame; zero for a still image.
    pub delay: Duration,
}

/// A decoded image: one frame, or several for an animation.
#[derive(Debug, Clone)]
pub struct Image {
    frames: Vec<Frame>,
    vector: Option<Arc<usvg::Tree>>,
}

impl Image {
    fn from_frames(mut frames: Vec<Frame>) -> Result<Self, ImageError> {
        match frames.as_mut_slice() {
            [] => return Err(ImageError::Decode("image has no frames".into())),
            [only] => only.delay = Duration::ZERO,
            _ => {}
        }
        Ok(Self {
            frames,
            vector: None,
        })
    }

    /// The frames in display order; never empty.
    pub fn frames(&self) -> &[Frame] {
        &self.frames
    }

    /// The vector drawing of an SVG, to draw sharp at any zoom. Its only
    /// frame holds the drawing rendered at its own size.
    pub fn vector(&self) -> Option<&usvg::Tree> {
        self.vector.as_deref()
    }
}

/// Where the loader reads an image from.
#[derive(Debug, Clone)]
pub enum Source {
    /// A file on disk.
    File(PathBuf),
    /// Data already in memory, such as the bytes read from stdin.
    Memory(Arc<[u8]>),
}

impl Source {
    fn decode(&self) -> Result<Image, ImageError> {
        match self {
            Self::File(path) => decode_file(path),
            Self::Memory(bytes) => decode_bytes(bytes),
        }
    }
}

/// Identifies one [`Loader::request`]; compare it with the latest request
/// to drop results for images the user already moved past.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RequestId(u64);

/// The outcome of one load request.
#[derive(Debug)]
pub struct Loaded {
    /// The request this answers.
    pub id: RequestId,
    /// The decoded image, or why it could not be loaded.
    pub result: Result<Image, ImageError>,
}

/// Decodes images on a background thread, one at a time.
///
/// Each request yields exactly one [`Loaded`] on the channel returned by
/// [`Loader::spawn`]. A request that is still waiting when a newer one
/// arrives is dropped and yields [`ImageError::Superseded`], so rapid
/// navigation queues at most one decode behind the running one.
pub struct Loader {
    shared: Arc<Shared>,
    results: Sender<Loaded>,
    next_id: u64,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

#[derive(Default)]
struct State {
    pending: Option<(RequestId, Source)>,
    stopped: bool,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Loader {
    /// Starts the worker thread. Poll the returned channel or insert it
    /// into a calloop event loop to receive results.
    pub fn spawn() -> io::Result<(Self, Channel<Loaded>)> {
        let (results, channel) = calloop::channel::channel();
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            wake: Condvar::new(),
        });
        let worker = (Arc::clone(&shared), results.clone());
        std::thread::Builder::new()
            .name("image-loader".to_owned())
            .spawn(move || work(&worker.0, &worker.1))?;
        let loader = Self {
            shared,
            results,
            next_id: 0,
        };
        Ok((loader, channel))
    }

    /// Queues `source` for decoding without blocking, replacing any request
    /// that has not started yet.
    pub fn request(&mut self, source: Source) -> RequestId {
        let id = RequestId(self.next_id);
        self.next_id += 1;
        let replaced = self.shared.lock().pending.replace((id, source));
        self.shared.wake.notify_one();
        if let Some((old, _)) = replaced {
            let _ = self.results.send(Loaded {
                id: old,
                result: Err(ImageError::Superseded),
            });
        }
        id
    }
}

impl Drop for Loader {
    fn drop(&mut self) {
        self.shared.lock().stopped = true;
        self.shared.wake.notify_one();
    }
}

fn work(shared: &Shared, results: &Sender<Loaded>) {
    loop {
        let (id, source) = {
            let mut state = shared.lock();
            loop {
                if state.stopped {
                    return;
                }
                if let Some(job) = state.pending.take() {
                    break job;
                }
                state = shared
                    .wake
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        };
        // A decoder bug must not kill the worker and stall every later load.
        let result = panic::catch_unwind(AssertUnwindSafe(|| source.decode()))
            .unwrap_or_else(|_| Err(ImageError::Decode("decoder panicked".into())));
        if results.send(Loaded { id, result }).is_err() {
            return;
        }
    }
}

/// Reads and decodes the image file at `path`, detecting its format from
/// its content.
pub fn decode_file(path: &Path) -> Result<Image, ImageError> {
    decode(&std::fs::read(path)?, Some(path))
}

/// Decodes an image held in memory, such as data read from stdin.
pub fn decode_bytes(bytes: &[u8]) -> Result<Image, ImageError> {
    decode(bytes, None)
}

/// `path` resolves files an SVG references by relative path, and its
/// extension names formats that carry no signature, such as TGA.
fn decode(bytes: &[u8], path: Option<&Path>) -> Result<Image, ImageError> {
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
        Ok(ImageFormat::Avif) => heif(bytes),
        Ok(format) => {
            let mut reader = ImageReader::with_format(cursor(), format);
            reader.no_limits();
            still(reader.into_decoder()?)
        }
        Err(_) if is_heif(bytes) => heif(bytes),
        Err(_) if is_jpeg_xl(bytes) => jpeg_xl(bytes),
        Err(_) if looks_like_svg(bytes) => svg(bytes, path.and_then(Path::parent)),
        Err(_) if has_extension(path, "tga") => {
            let mut reader = ImageReader::with_format(cursor(), ImageFormat::Tga);
            reader.no_limits();
            still(reader.into_decoder()?)
        }
        Err(_) => Err(ImageError::Unsupported),
    }
}

fn has_extension(path: Option<&Path>, extension: &str) -> bool {
    path.and_then(Path::extension)
        .is_some_and(|e| e.eq_ignore_ascii_case(extension))
}

/// HEIF, HEIC, and AVIF share the HEIF container.
fn is_heif(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && libheif_rs::check_file_type(bytes) == libheif_rs::FileTypeResult::Supported
}

fn heif(bytes: &[u8]) -> Result<Image, ImageError> {
    use libheif_rs::{ColorSpace, HeifContext, LibHeif, RgbChroma};
    let decode_error = |e: libheif_rs::HeifError| ImageError::Decode(Box::new(e));
    let context = HeifContext::read_from_bytes(bytes).map_err(decode_error)?;
    let handle = context.primary_image_handle().map_err(decode_error)?;
    let image = LibHeif::new()
        .decode(&handle, ColorSpace::Rgb(RgbChroma::Rgba), None)
        .map_err(decode_error)?;
    let plane = image
        .planes()
        .interleaved
        .ok_or_else(|| ImageError::Decode("HEIF image has no RGBA plane".into()))?;
    let row = plane.width as usize * 4;
    let pixels = plane
        .data
        .chunks(plane.stride)
        .take(plane.height as usize)
        .flat_map(|line| &line[..row])
        .copied()
        .collect();
    let bitmap = Bitmap::new(plane.width, plane.height, pixels)
        .map_err(|e| ImageError::Decode(Box::new(e)))?;
    Image::from_frames(vec![Frame {
        bitmap,
        delay: Duration::ZERO,
    }])
}

fn is_jpeg_xl(bytes: &[u8]) -> bool {
    const CODESTREAM: &[u8] = &[0xff, 0x0a];
    const CONTAINER: &[u8] = b"\0\0\0\x0cJXL \r\n\x87\n";
    bytes.starts_with(CODESTREAM) || bytes.starts_with(CONTAINER)
}

fn jpeg_xl(bytes: &[u8]) -> Result<Image, ImageError> {
    let image = JxlImage::builder()
        .read(bytes)
        .map_err(ImageError::Decode)?;
    let to_rgba: fn(&[f32]) -> [f32; 4] = match image.pixel_format() {
        PixelFormat::Gray => |p| [p[0], p[0], p[0], 1.0],
        PixelFormat::Graya => |p| [p[0], p[0], p[0], p[1]],
        PixelFormat::Rgb => |p| [p[0], p[1], p[2], 1.0],
        PixelFormat::Rgba => |p| [p[0], p[1], p[2], p[3]],
        PixelFormat::Cmyk | PixelFormat::Cmyka => return Err(ImageError::Unsupported),
    };
    let seconds_per_tick = image
        .image_header()
        .metadata
        .animation
        .as_ref()
        .filter(|a| a.tps_numerator != 0)
        .map(|a| f64::from(a.tps_denominator) / f64::from(a.tps_numerator));

    let frames = (0..image.num_loaded_keyframes())
        .map(|index| {
            let render = image.render_frame(index).map_err(ImageError::Decode)?;
            let mut stream = render.stream();
            let (width, height) = (stream.width(), stream.height());
            let channels = stream.channels() as usize;
            let mut samples = vec![0.0f32; width as usize * height as usize * channels];
            stream.write_to_buffer(&mut samples);
            let pixels = samples
                .chunks_exact(channels)
                .flat_map(to_rgba)
                .map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
                .collect();
            Ok(Frame {
                bitmap: Bitmap::new(width, height, pixels)
                    .map_err(|e| ImageError::Decode(Box::new(e)))?,
                delay: seconds_per_tick.map_or(Duration::ZERO, |s| {
                    Duration::from_secs_f64(s * f64::from(render.duration()))
                }),
            })
        })
        .collect::<Result<Vec<_>, ImageError>>()?;
    Image::from_frames(frames)
}

/// Detects SVG by an `<svg` tag within the first 4 KiB.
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
        vector: Some(Arc::new(tree)),
    })
}

// Large panoramas must load, so decoders get no size limits.
fn unlimited<D: ImageDecoder>(mut decoder: D) -> Result<D, ImageError> {
    decoder.set_limits(Limits::no_limits())?;
    Ok(decoder)
}

fn still(mut decoder: impl ImageDecoder) -> Result<Image, ImageError> {
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Image::from_frames(vec![Frame {
        bitmap: to_bitmap(image.into_rgba8())?,
        delay: Duration::ZERO,
    }])
}

fn animated<'a>(decoder: impl AnimationDecoder<'a>) -> Result<Image, ImageError> {
    let frames = decoder
        .into_frames()
        .map(|frame| {
            let frame = frame?;
            Ok(Frame {
                delay: frame.delay().into(),
                bitmap: to_bitmap(frame.into_buffer())?,
            })
        })
        .collect::<Result<Vec<_>, ImageError>>()?;
    Image::from_frames(frames)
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
    use std::io::Write;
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

    /// A 64x64 image, red on the left half and blue on the right, encoded
    /// in a HEIF container with `format`.
    fn heif_bytes(format: libheif_rs::CompressionFormat) -> Vec<u8> {
        use libheif_rs::{Channel, ColorSpace, EncoderQuality, HeifContext, LibHeif, RgbChroma};
        let size = 64;
        let mut image =
            libheif_rs::Image::new(size, size, ColorSpace::Rgb(RgbChroma::C444)).unwrap();
        for channel in [Channel::R, Channel::G, Channel::B] {
            image.create_plane(channel, size, size, 8).unwrap();
        }
        let planes = image.planes_mut();
        let stride = planes.r.as_ref().unwrap().stride;
        let (r, g, b) = (
            planes.r.unwrap().data,
            planes.g.unwrap().data,
            planes.b.unwrap().data,
        );
        for y in 0..size as usize {
            for x in 0..size as usize {
                let left = x < size as usize / 2;
                r[y * stride + x] = if left { 255 } else { 0 };
                g[y * stride + x] = 0;
                b[y * stride + x] = if left { 0 } else { 255 };
            }
        }
        let lib = LibHeif::new();
        let mut context = HeifContext::new().unwrap();
        let mut encoder = lib.encoder_for_format(format).unwrap();
        encoder.set_quality(EncoderQuality::LossLess).unwrap();
        context.encode_image(&image, &mut encoder, None).unwrap();
        context.write_to_bytes().unwrap()
    }

    fn assert_red_left_blue_right(image: &Image) {
        let bitmap = &image.frames()[0].bitmap;
        assert_eq!((bitmap.width(), bitmap.height()), (64, 64));
        let px = |x: usize| &bitmap.pixels()[(32 * 64 + x) * 4..][..4];
        let near = |p: &[u8], want: [u8; 4]| p.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 24);
        assert!(near(px(8), RED), "left pixel {:?}", px(8));
        assert!(near(px(56), BLUE), "right pixel {:?}", px(56));
    }

    #[test]
    fn heic_decodes() {
        let bytes = heif_bytes(libheif_rs::CompressionFormat::Hevc);
        assert_red_left_blue_right(&decode_bytes(&bytes).unwrap());
    }

    #[test]
    fn avif_decodes() {
        let bytes = heif_bytes(libheif_rs::CompressionFormat::Av1);
        assert_red_left_blue_right(&decode_bytes(&bytes).unwrap());
    }

    #[test]
    fn tga_file_is_recognized_by_its_extension() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), "a.tga", &red_then_blue(), ImageFormat::Tga);

        let image = decode_file(&path).unwrap();

        assert_eq!(image.frames()[0].bitmap.pixels(), [RED, BLUE].concat());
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
    fn svg_keeps_its_vector_drawing() {
        let image = decode_bytes(SVG.as_bytes()).unwrap();
        let size = image.vector().map(|tree| tree.size());
        assert_eq!(size.map(|s| (s.width(), s.height())), Some((4.0, 2.0)));
    }

    #[test]
    fn raster_image_has_no_vector_drawing() {
        let mut bytes = Vec::new();
        red_then_blue()
            .write_with_encoder(PngEncoder::new(&mut bytes))
            .unwrap();
        assert!(decode_bytes(&bytes).unwrap().vector().is_none());
    }

    // `cjxl -d 0` of a 2x1 image, red then blue; no JPEG XL encoder exists
    // in Rust to generate it at test time.
    const RED_THEN_BLUE_JXL: [u8; 25] = [
        0xff, 0x0a, 0x00, 0x70, 0x10, 0x09, 0x08, 0x00, 0x01, 0x00, 0x34, 0x00, 0x4b, 0x18, 0x8b,
        0x15, 0xc2, 0x41, 0xe0, 0x05, 0x02, 0x00, 0x40, 0x00, 0x01,
    ];

    #[test]
    fn jpeg_xl_decodes_to_rgba() {
        let image = decode_bytes(&RED_THEN_BLUE_JXL).unwrap();

        assert_eq!(image.frames().len(), 1);
        let bitmap = &image.frames()[0].bitmap;
        assert_eq!((bitmap.width(), bitmap.height()), (2, 1));
        assert_eq!(bitmap.pixels(), [RED, BLUE].concat());
    }

    fn png_bytes() -> Vec<u8> {
        let mut bytes = Vec::new();
        red_then_blue()
            .write_to(&mut io::Cursor::new(&mut bytes), ImageFormat::Png)
            .unwrap();
        bytes
    }

    #[test]
    fn loader_delivers_one_tagged_result_per_request() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), "a.png", &red_then_blue(), ImageFormat::Png);
        let (mut loader, results) = Loader::spawn().unwrap();

        let image_id = loader.request(Source::File(path));
        let first = results.recv().unwrap();
        let missing_id = loader.request(Source::File(dir.path().join("missing")));
        let second = results.recv().unwrap();

        assert_eq!(first.id, image_id);
        assert_eq!(first.result.unwrap().frames()[0].bitmap.width(), 2);
        assert_eq!(second.id, missing_id);
        assert!(matches!(second.result, Err(ImageError::Io(_))));
        assert_ne!(image_id, missing_id);
    }

    #[test]
    fn loader_decodes_in_memory_data() {
        let (mut loader, results) = Loader::spawn().unwrap();

        let id = loader.request(Source::Memory(Arc::from(png_bytes())));

        let loaded = results.recv().unwrap();
        assert_eq!(loaded.id, id);
        assert!(loaded.result.is_ok());
    }

    #[test]
    fn loader_results_arrive_through_a_calloop_event_loop() {
        let (mut loader, results) = Loader::spawn().unwrap();
        let mut event_loop: calloop::EventLoop<Vec<RequestId>> =
            calloop::EventLoop::try_new().unwrap();
        event_loop
            .handle()
            .insert_source(results, |event, _, received| {
                if let calloop::channel::Event::Msg(loaded) = event {
                    received.push(loaded.id);
                }
            })
            .unwrap();

        let id = loader.request(Source::Memory(Arc::from(png_bytes())));
        let mut received = Vec::new();
        while received.is_empty() {
            event_loop
                .dispatch(Duration::from_secs(5), &mut received)
                .unwrap();
        }

        assert_eq!(received, [id]);
    }

    #[test]
    fn newer_request_supersedes_one_still_waiting() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("slow.png");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(status.success());
        let (mut loader, results) = Loader::spawn().unwrap();

        let busy = loader.request(Source::File(fifo.clone()));
        // Opening the FIFO for writing returns once the worker opened it for
        // reading; the worker then blocks until the writer closes it.
        let mut writer = std::fs::File::create(&fifo).unwrap();
        let waiting = loader.request(Source::Memory(Arc::from(png_bytes())));
        let latest = loader.request(Source::Memory(Arc::from(png_bytes())));
        writer.write_all(&png_bytes()).unwrap();
        drop(writer);

        let mut outcomes: Vec<(RequestId, bool)> = (0..3)
            .map(|_| results.recv().unwrap())
            .map(|l| (l.id, matches!(l.result, Err(ImageError::Superseded))))
            .collect();
        outcomes.sort_by_key(|(id, _)| id.0);
        assert_eq!(outcomes, [(busy, false), (waiting, true), (latest, false)]);
        assert!(results.try_recv().is_err());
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
        let mut bytes = png_bytes();
        bytes.truncate(bytes.len() / 2);

        let result = decode_bytes(&bytes);

        assert!(matches!(result, Err(ImageError::Decode(_))), "{result:?}");
    }
}
