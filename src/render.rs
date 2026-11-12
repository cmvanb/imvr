//! CPU rendering of the image, background, and overlay into a pixel buffer.

use rayon::prelude::*;
use thiserror::Error;

use crate::types::{Background, Bitmap, Rgb, Upscaling};
use crate::viewport::{Size, Viewport};

/// A pixel buffer that cannot hold the frame it claims to.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CanvasError {
    #[error("stride {stride} is less than width {width} times 4")]
    StrideTooSmall { width: u32, stride: usize },
    #[error("buffer of {len} bytes is too small for {height} rows of stride {stride}")]
    BufferTooSmall {
        len: usize,
        height: u32,
        stride: usize,
    },
}

/// A writable `XRGB8888` frame: 4 bytes per pixel in memory order B, G, R, X,
/// rows `stride` bytes apart, as a Wayland `wl_shm` buffer holds it.
pub struct Canvas<'a> {
    data: &'a mut [u8],
    width: u32,
    height: u32,
    stride: usize,
}

impl<'a> Canvas<'a> {
    /// Wraps `data` as a `width` by `height` frame whose rows start `stride`
    /// bytes apart.
    pub fn new(
        data: &'a mut [u8],
        width: u32,
        height: u32,
        stride: usize,
    ) -> Result<Self, CanvasError> {
        let row_len = width as usize * 4;
        if stride < row_len || stride == 0 {
            return Err(CanvasError::StrideTooSmall { width, stride });
        }
        let needed = match height as usize {
            0 => 0,
            h => stride * (h - 1) + row_len,
        };
        if data.len() < needed {
            return Err(CanvasError::BufferTooSmall {
                len: data.len(),
                height,
                stride,
            });
        }
        Ok(Self {
            data,
            width,
            height,
            stride,
        })
    }

    /// Width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// The color of the pixel at `x`, `y`.
    pub fn pixel(&self, x: u32, y: u32) -> Rgb {
        let i = y as usize * self.stride + x as usize * 4;
        let p = &self.data[i..i + 4];
        Rgb {
            r: p[2],
            g: p[1],
            b: p[0],
        }
    }

    /// Paints every pixel `color`.
    pub fn fill(&mut self, color: Rgb) {
        let px = pack(color);
        self.rows_mut().for_each(|(_, row)| {
            row.chunks_exact_mut(4).for_each(|p| p.copy_from_slice(&px));
        });
    }

    /// Rows as `(y, pixel bytes)` in parallel, without the stride padding.
    fn rows_mut(&mut self) -> impl IndexedParallelIterator<Item = (usize, &mut [u8])> {
        let row_len = self.width as usize * 4;
        self.data
            .par_chunks_mut(self.stride)
            .take(self.height as usize)
            .map(move |row| &mut row[..row_len])
            .enumerate()
    }
}

/// A decoded image prepared for drawing at any scale: premultiplied texels
/// plus a mip pyramid for smooth downscaling.
pub struct Texture {
    levels: Vec<Level>,
}

struct Level {
    width: usize,
    height: usize,
    texels: Vec<[u8; 4]>,
}

impl Level {
    fn texel(&self, x: usize, y: usize) -> [f32; 4] {
        self.texels[y * self.width + x].map(f32::from)
    }

    /// The next mip level, each texel the average of a 2x2 block, or `None`
    /// at 1x1 or empty.
    fn halve(&self) -> Option<Self> {
        if self.width * self.height <= 1 {
            return None;
        }
        let width = (self.width / 2).max(1);
        let height = (self.height / 2).max(1);
        let mut texels = vec![[0u8; 4]; width * height];
        texels
            .par_chunks_mut(width)
            .enumerate()
            .for_each(|(y, row)| {
                let y0 = (2 * y).min(self.height - 1);
                let y1 = (2 * y + 1).min(self.height - 1);
                for (x, out) in row.iter_mut().enumerate() {
                    let x0 = (2 * x).min(self.width - 1);
                    let x1 = (2 * x + 1).min(self.width - 1);
                    let block = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)]
                        .map(|(x, y)| self.texels[y * self.width + x]);
                    *out = std::array::from_fn(|i| {
                        let sum: u32 = block.iter().map(|t| u32::from(t[i])).sum();
                        ((sum + 2) / 4) as u8
                    });
                }
            });
        Some(Self {
            width,
            height,
            texels,
        })
    }
}

impl Texture {
    /// Prepares `bitmap` for drawing.
    pub fn new(bitmap: &Bitmap) -> Self {
        let texels = bitmap
            .pixels()
            .par_chunks_exact(4)
            .map(|p| {
                let a = u32::from(p[3]);
                let mul = |c: u8| ((u32::from(c) * a + 127) / 255) as u8;
                [mul(p[0]), mul(p[1]), mul(p[2]), p[3]]
            })
            .collect();
        let base = Level {
            width: bitmap.width() as usize,
            height: bitmap.height() as usize,
            texels,
        };
        let mut levels = vec![base];
        while let Some(next) = levels.last().and_then(Level::halve) {
            levels.push(next);
        }
        Self { levels }
    }

    /// The image size in pixels.
    pub fn size(&self) -> Size {
        let base = &self.levels[0];
        Size::new(base.width as u32, base.height as u32)
    }
}

/// Maps window pixels back into the image: where the scaled, rotated, and
/// mirrored image rectangle covers them, and which texel they show.
///
/// Follows imv's GL transform: the quad spans `floor(size * scale)` pixels
/// from the offset and turns about the integer-truncated center of the
/// scaled image, rotating clockwise first and mirroring second.
struct Placement {
    quad_width: f64,
    quad_height: f64,
    texels_per_pixel: (f64, f64),
    /// Quad coordinates `(lx, ly)` change by `dx` per window pixel right and
    /// by `dy` per window pixel down, and equal `origin` at window `(0, 0)`.
    origin: (f64, f64),
    dx: (f64, f64),
    dy: (f64, f64),
}

impl Placement {
    fn new(view: &Viewport, image: Size) -> Option<Self> {
        let scale = view.scale();
        let (iw, ih) = (image.width as f64, image.height as f64);
        let quad_width = (iw * scale).floor();
        let quad_height = (ih * scale).floor();
        if !(quad_width >= 1.0 && quad_height >= 1.0 && quad_width.is_finite()) {
            return None;
        }
        let (x, y) = view.offset();
        let (left, top) = (x as f64, y as f64);
        let cx = (left + iw * scale / 2.0).trunc();
        let cy = (top + ih * scale / 2.0).trunc();
        let (sin, cos) = sin_cos_degrees(view.rotation());
        let m = if view.mirrored() { -1.0 } else { 1.0 };
        let dx = (m * cos, -m * sin);
        let dy = (sin, cos);
        let origin = (
            cx - left - dx.0 * cx - dy.0 * cy,
            cy - top - dx.1 * cx - dy.1 * cy,
        );
        Some(Self {
            quad_width,
            quad_height,
            texels_per_pixel: (iw / quad_width, ih / quad_height),
            origin,
            dx,
            dy,
        })
    }

    /// Quad coordinates of the window point `px`, `py`.
    fn local(&self, px: f64, py: f64) -> (f64, f64) {
        (
            self.origin.0 + self.dx.0 * px + self.dy.0 * py,
            self.origin.1 + self.dx.1 * px + self.dy.1 * py,
        )
    }

    fn covers(&self, (lx, ly): (f64, f64)) -> bool {
        (0.0..self.quad_width).contains(&lx) && (0.0..self.quad_height).contains(&ly)
    }

    /// Columns of row `y` that may be covered, a pixel wider on each side
    /// than the exact solution to absorb rounding.
    fn span(&self, y: usize, width: usize) -> std::ops::Range<usize> {
        let py = y as f64 + 0.5;
        let (lx0, ly0) = self.local(0.0, py);
        let (lo_x, hi_x) = solve_range(lx0, self.dx.0, self.quad_width);
        let (lo_y, hi_y) = solve_range(ly0, self.dx.1, self.quad_height);
        let lo = lo_x.max(lo_y) - 1.5;
        let hi = hi_x.min(hi_y) + 0.5;
        if lo >= hi {
            return 0..0;
        }
        let start = lo.max(0.0).min(width as f64) as usize;
        let end = hi.max(0.0).ceil().min(width as f64) as usize;
        start..end
    }
}

/// The `px` range where `0 <= start + slope * px < len`.
fn solve_range(start: f64, slope: f64, len: f64) -> (f64, f64) {
    if slope == 0.0 {
        return if (0.0..len).contains(&start) {
            (f64::NEG_INFINITY, f64::INFINITY)
        } else {
            (0.0, 0.0)
        };
    }
    let a = -start / slope;
    let b = (len - start) / slope;
    (a.min(b), a.max(b))
}

/// Sine and cosine of a clockwise angle, exact for quarter turns so that
/// they map pixels onto pixels.
fn sin_cos_degrees(degrees: f64) -> (f64, f64) {
    let turn = degrees.rem_euclid(360.0);
    match turn {
        0.0 => (0.0, 1.0),
        90.0 => (1.0, 0.0),
        180.0 => (0.0, -1.0),
        270.0 => (-1.0, 0.0),
        _ => turn.to_radians().sin_cos(),
    }
}

/// How texels are fetched for one frame, chosen from the mip level of detail.
enum Sampler<'a> {
    Nearest(&'a Level),
    Bilinear(&'a Level),
    /// Blends bilinear samples from two mip levels by `t`.
    Trilinear {
        fine: MipLevel<'a>,
        coarse: MipLevel<'a>,
        t: f32,
    },
}

/// A mip level with the factors that convert base-level texel coordinates
/// into its own.
#[derive(Clone, Copy)]
struct MipLevel<'a> {
    level: &'a Level,
    scale_x: f64,
    scale_y: f64,
}

impl MipLevel<'_> {
    fn sample(&self, u: f64, v: f64) -> [f32; 4] {
        sample_bilinear(self.level, u * self.scale_x, v * self.scale_y)
    }
}

impl<'a> Sampler<'a> {
    fn new(texture: &'a Texture, texels_per_pixel: f64, upscaling: Upscaling) -> Self {
        let lod = texels_per_pixel.log2();
        let base = &texture.levels[0];
        if lod <= 0.0 {
            return match upscaling {
                Upscaling::Linear => Self::Bilinear(base),
                Upscaling::NearestNeighbour => Self::Nearest(base),
            };
        }
        let last = texture.levels.len() - 1;
        let index = (lod.floor() as usize).min(last);
        let level = |i: usize| {
            let level = &texture.levels[i];
            MipLevel {
                level,
                scale_x: level.width as f64 / base.width as f64,
                scale_y: level.height as f64 / base.height as f64,
            }
        };
        Self::Trilinear {
            fine: level(index),
            coarse: level((index + 1).min(last)),
            t: (lod - lod.floor()).min(1.0) as f32,
        }
    }

    fn sample(&self, u: f64, v: f64) -> [f32; 4] {
        match *self {
            Self::Nearest(level) => sample_nearest(level, u, v),
            Self::Bilinear(level) => sample_bilinear(level, u, v),
            Self::Trilinear { fine, coarse, t } => lerp(fine.sample(u, v), coarse.sample(u, v), t),
        }
    }
}

fn lerp(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

fn sample_nearest(level: &Level, u: f64, v: f64) -> [f32; 4] {
    let x = (u.floor().max(0.0) as usize).min(level.width - 1);
    let y = (v.floor().max(0.0) as usize).min(level.height - 1);
    level.texel(x, y)
}

fn sample_bilinear(level: &Level, u: f64, v: f64) -> [f32; 4] {
    let (x0, x1, fx) = taps(u - 0.5, level.width);
    let (y0, y1, fy) = taps(v - 0.5, level.height);
    let top = lerp(level.texel(x0, y0), level.texel(x1, y0), fx);
    let bottom = lerp(level.texel(x0, y1), level.texel(x1, y1), fx);
    lerp(top, bottom, fy)
}

/// The two texel indices around `t`, clamped to the edge, and the weight of
/// the second.
fn taps(t: f64, len: usize) -> (usize, usize, f32) {
    let floor = t.floor();
    let frac = (t - floor) as f32;
    let last = len as f64 - 1.0;
    let first = floor.clamp(0.0, last) as usize;
    let second = (floor + 1.0).clamp(0.0, last) as usize;
    (first, second, frac)
}

fn blend(dst: &mut [u8], src: [f32; 4]) {
    let keep = 1.0 - src[3] / 255.0;
    for (d, s) in dst[..3].iter_mut().zip([src[2], src[1], src[0]]) {
        *d = (s + *d as f32 * keep + 0.5) as u8;
    }
}

/// Draws a frame: the background, then `image` placed by `view`, filtered
/// with `upscaling` where it is enlarged.
pub fn draw(
    canvas: &mut Canvas,
    view: &Viewport,
    image: Option<&Texture>,
    background: Background,
    upscaling: Upscaling,
) {
    match background {
        Background::Solid(color) => canvas.fill(color),
        Background::Checks => canvas.fill(Rgb::default()),
    }
    let Some(texture) = image else {
        return;
    };
    let Some(placement) = Placement::new(view, texture.size()) else {
        return;
    };
    let (su, sv) = placement.texels_per_pixel;
    let sampler = Sampler::new(texture, su.max(sv), upscaling);
    let checks = background == Background::Checks;
    let width = canvas.width as usize;
    canvas.rows_mut().for_each(|(y, row)| {
        let py = y as f64 + 0.5;
        for x in placement.span(y, width) {
            let local = placement.local(x as f64 + 0.5, py);
            if !placement.covers(local) {
                continue;
            }
            let (lx, ly) = local;
            let px = &mut row[x * 4..x * 4 + 4];
            if checks {
                px.copy_from_slice(&checker(lx, ly));
            }
            blend(px, sampler.sample(lx * su, ly * sv));
        }
    });
}

/// The chequerboard texel under quad point `lx`, `ly`: 8 pixel squares of
/// imv's light and dark grey, light at the image's top-left corner.
fn checker(lx: f64, ly: f64) -> [u8; 4] {
    let odd = ((lx as u32 / 8) + (ly as u32 / 8)) % 2 == 1;
    let v = if odd { 0x80 } else { 0xcc };
    [v, v, v, 255]
}

fn pack(color: Rgb) -> [u8; 4] {
    [color.b, color.g, color.r, 255]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ScalingMode;
    use crate::viewport::{Flip, ZoomAnchor};

    #[test]
    fn fill_writes_bgrx_bytes_and_leaves_row_padding() {
        let mut buf = vec![0u8; 2 * 12];
        let mut canvas = Canvas::new(&mut buf, 2, 2, 12).unwrap();
        canvas.fill(Rgb { r: 1, g: 2, b: 3 });
        let row = [3, 2, 1, 255, 3, 2, 1, 255, 0, 0, 0, 0];
        assert_eq!(buf, [row, row].concat());
    }

    #[test]
    fn canvas_rejects_stride_narrower_than_a_row() {
        let mut buf = vec![0u8; 64];
        assert_eq!(
            Canvas::new(&mut buf, 4, 2, 12).err(),
            Some(CanvasError::StrideTooSmall {
                width: 4,
                stride: 12
            })
        );
    }

    #[test]
    fn canvas_rejects_buffer_shorter_than_its_rows() {
        let mut buf = vec![0u8; 19];
        assert!(matches!(
            Canvas::new(&mut buf, 2, 2, 12),
            Err(CanvasError::BufferTooSmall { .. })
        ));
    }

    #[test]
    fn canvas_accepts_last_row_without_padding() {
        let mut buf = vec![0u8; 20];
        assert!(Canvas::new(&mut buf, 2, 2, 12).is_ok());
    }

    const GREY: Rgb = Rgb { r: 9, g: 9, b: 9 };

    fn pixels(canvas: &Canvas) -> Vec<Rgb> {
        (0..canvas.height())
            .flat_map(|y| (0..canvas.width()).map(move |x| (x, y)))
            .map(|(x, y)| canvas.pixel(x, y))
            .collect()
    }

    #[test]
    fn solid_background_fills_frame_without_image() {
        let mut buf = vec![0u8; 4 * 4 * 4];
        let mut canvas = Canvas::new(&mut buf, 4, 4, 16).unwrap();
        let view = Viewport::new(Size::new(4, 4));
        draw(
            &mut canvas,
            &view,
            None,
            Background::Solid(GREY),
            Upscaling::Linear,
        );
        assert_eq!(pixels(&canvas), vec![GREY; 16]);
    }

    #[test]
    fn checks_background_is_black_without_image() {
        let mut buf = vec![255u8; 4 * 4 * 4];
        let mut canvas = Canvas::new(&mut buf, 4, 4, 16).unwrap();
        let view = Viewport::new(Size::new(4, 4));
        draw(
            &mut canvas,
            &view,
            None,
            Background::Checks,
            Upscaling::Linear,
        );
        assert_eq!(pixels(&canvas), vec![Rgb::default(); 16]);
    }

    const RED: Rgb = Rgb { r: 255, g: 0, b: 0 };
    const GREEN: Rgb = Rgb { r: 0, g: 255, b: 0 };
    const BLUE: Rgb = Rgb { r: 0, g: 0, b: 255 };
    const WHITE: Rgb = Rgb {
        r: 255,
        g: 255,
        b: 255,
    };

    fn bitmap(width: u32, colors: &[Rgb]) -> Bitmap {
        let pixels = colors.iter().flat_map(|c| [c.r, c.g, c.b, 255]).collect();
        Bitmap::new(width, colors.len() as u32 / width, pixels).unwrap()
    }

    /// Draws a 2x2 image of red, green / blue, white at actual size,
    /// centered in a 4x4 frame, after `adjust` changes the view.
    fn draw_quad(adjust: impl Fn(&mut Viewport)) -> Vec<Rgb> {
        let texture = Texture::new(&bitmap(2, &[RED, GREEN, BLUE, WHITE]));
        let mut view = Viewport::new(Size::new(4, 4));
        view.scale_to_actual(texture.size());
        adjust(&mut view);
        let mut buf = vec![0u8; 4 * 4 * 4];
        let mut canvas = Canvas::new(&mut buf, 4, 4, 16).unwrap();
        draw(
            &mut canvas,
            &view,
            Some(&texture),
            Background::Solid(GREY),
            Upscaling::NearestNeighbour,
        );
        pixels(&canvas)
    }

    #[test]
    fn image_is_drawn_at_viewport_offset() {
        let g = GREY;
        #[rustfmt::skip]
        let expected = [
            g, g, g, g,
            g, RED, GREEN, g,
            g, BLUE, WHITE, g,
            g, g, g, g,
        ];
        assert_eq!(draw_quad(|_| {}), expected);
    }

    /// The inner 2x2 of a `draw_quad` frame.
    fn inner(frame: &[Rgb]) -> [Rgb; 4] {
        [frame[5], frame[6], frame[9], frame[10]]
    }

    #[test]
    fn horizontal_flip_mirrors_left_and_right() {
        let frame = draw_quad(|v| v.flip(Flip::Horizontal));
        assert_eq!(inner(&frame), [GREEN, RED, WHITE, BLUE]);
    }

    #[test]
    fn vertical_flip_mirrors_top_and_bottom() {
        let frame = draw_quad(|v| v.flip(Flip::Vertical));
        assert_eq!(inner(&frame), [BLUE, WHITE, RED, GREEN]);
    }

    #[test]
    fn rotation_by_90_degrees_turns_clockwise() {
        let frame = draw_quad(|v| v.rotate_by(90.0));
        assert_eq!(inner(&frame), [BLUE, RED, WHITE, GREEN]);
    }

    #[test]
    fn rotation_by_minus_270_degrees_equals_90() {
        let frame = draw_quad(|v| v.rotate_by(-270.0));
        assert_eq!(inner(&frame), [BLUE, RED, WHITE, GREEN]);
    }

    fn render(
        window: Size,
        texture: &Texture,
        adjust: impl Fn(&mut Viewport),
        background: Background,
        upscaling: Upscaling,
    ) -> (Vec<u8>, usize) {
        let mut view = Viewport::new(window);
        view.scale_to_actual(texture.size());
        adjust(&mut view);
        let stride = window.width as usize * 4;
        let mut buf = vec![0u8; stride * window.height as usize];
        let mut canvas = Canvas::new(&mut buf, window.width, window.height, stride).unwrap();
        draw(&mut canvas, &view, Some(texture), background, upscaling);
        (buf, stride)
    }

    fn at((buf, stride): &(Vec<u8>, usize), x: usize, y: usize) -> Rgb {
        let i = y * stride + x * 4;
        Rgb {
            r: buf[i + 2],
            g: buf[i + 1],
            b: buf[i],
        }
    }

    #[test]
    fn arbitrary_rotation_covers_a_turned_square() {
        let texture = Texture::new(&bitmap(10, &[RED; 100]));
        let frame = render(
            Size::new(20, 20),
            &texture,
            |v| v.rotate_to(45.0),
            Background::Solid(GREY),
            Upscaling::Linear,
        );
        let probes = [(10, 10), (10, 3), (3, 10), (16, 10), (5, 5), (15, 15)];
        let seen = probes.map(|(x, y)| at(&frame, x, y));
        assert_eq!(seen, [RED, RED, RED, RED, GREY, GREY]);
    }

    #[test]
    fn checks_background_draws_8_pixel_squares_under_image_only() {
        let clear = Bitmap::new(16, 16, vec![0; 16 * 16 * 4]).unwrap();
        let frame = render(
            Size::new(20, 16),
            &Texture::new(&clear),
            |_| {},
            Background::Checks,
            Upscaling::Linear,
        );
        let light = Rgb {
            r: 0xcc,
            g: 0xcc,
            b: 0xcc,
        };
        let dark = Rgb {
            r: 0x80,
            g: 0x80,
            b: 0x80,
        };
        let probes = [(1, 0), (2, 0), (9, 7), (10, 0), (2, 8), (17, 15), (18, 0)];
        let seen = probes.map(|(x, y)| at(&frame, x, y));
        let black = Rgb::default();
        assert_eq!(seen, [black, light, light, dark, dark, light, black]);
    }

    fn close(a: u8, b: u8) -> bool {
        a.abs_diff(b) <= 1
    }

    #[test]
    fn translucent_image_blends_over_background() {
        let half_red = Bitmap::new(1, 1, vec![255, 0, 0, 128]).unwrap();
        let frame = render(
            Size::new(1, 1),
            &Texture::new(&half_red),
            |_| {},
            Background::Solid(GREY),
            Upscaling::Linear,
        );
        let p = at(&frame, 0, 0);
        assert!(close(p.r, 132) && close(p.g, 4) && close(p.b, 4), "{p:?}");
    }

    fn upscaled_ramp(upscaling: Upscaling) -> [u8; 4] {
        let ramp = bitmap(2, &[Rgb::default(), WHITE]);
        let frame = render(
            Size::new(4, 2),
            &Texture::new(&ramp),
            |v| v.scale_by(Size::new(2, 1), ZoomAnchor::ImageCenter, 2.0),
            Background::Solid(GREY),
            upscaling,
        );
        [0, 1, 2, 3].map(|x| at(&frame, x, 0).r)
    }

    #[test]
    fn linear_upscaling_interpolates_between_texels() {
        let ramp = upscaled_ramp(Upscaling::Linear);
        let expected = [0, 64, 191, 255];
        assert!(
            ramp.iter().zip(expected).all(|(&a, b)| close(a, b)),
            "{ramp:?}"
        );
    }

    #[test]
    fn nearest_neighbour_upscaling_repeats_texels() {
        assert_eq!(upscaled_ramp(Upscaling::NearestNeighbour), [0, 0, 255, 255]);
    }

    fn downscaled_stripes(upscaling: Upscaling) -> Vec<u8> {
        let stripes: Vec<Rgb> = (0..48 * 48)
            .map(|i| {
                if (i % 48 + i / 48) % 2 == 0 {
                    WHITE
                } else {
                    Rgb::default()
                }
            })
            .collect();
        let frame = render(
            Size::new(16, 16),
            &Texture::new(&bitmap(48, &stripes)),
            |v| v.rescale(Size::new(48, 48), ScalingMode::Full),
            Background::Solid(GREY),
            upscaling,
        );
        (0..16 * 16).map(|i| at(&frame, i % 16, i / 16).r).collect()
    }

    #[test]
    fn downscaling_averages_fine_detail_instead_of_aliasing() {
        let reds = downscaled_stripes(Upscaling::Linear);
        assert!(reds.iter().all(|r| r.abs_diff(128) <= 8), "{reds:?}");
    }

    #[test]
    fn downscaling_is_smooth_with_nearest_neighbour_upscaling() {
        let reds = downscaled_stripes(Upscaling::NearestNeighbour);
        assert!(reds.iter().all(|r| r.abs_diff(128) <= 8), "{reds:?}");
    }

    #[test]
    fn empty_image_draws_only_background() {
        let empty = Bitmap::new(0, 0, Vec::new()).unwrap();
        let frame = render(
            Size::new(2, 2),
            &Texture::new(&empty),
            |_| {},
            Background::Solid(GREY),
            Upscaling::Linear,
        );
        assert_eq!(at(&frame, 1, 1), GREY);
    }
}
