//! CPU rendering of the image, background, and overlay into a pixel buffer.

use rayon::prelude::*;
use thiserror::Error;

use crate::image::Bitmap;
use crate::types::{Background, Rgb, Upscaling};
use crate::viewport::{Size, Viewport};

/// A pixel buffer that cannot hold the frame it claims to.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CanvasError {
    /// Rows would overlap: `stride` is below `width * 4`, or zero.
    #[error("stride {stride} is less than width {width} times 4")]
    StrideTooSmall { width: u32, stride: usize },
    /// The buffer ends before the last row does.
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
    #[cfg(test)]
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

    /// Blends `color` at `alpha` over the `width` by `height` rectangle at
    /// `x`, `y`, clipped to the frame.
    pub(crate) fn blend_rect(
        &mut self,
        x: i64,
        y: i64,
        width: i64,
        height: i64,
        color: Rgb,
        alpha: u8,
    ) {
        let x0 = x.clamp(0, i64::from(self.width)) as usize;
        let x1 = (x + width).clamp(0, i64::from(self.width)) as usize;
        let y0 = y.clamp(0, i64::from(self.height)) as usize;
        let y1 = (y + height).clamp(0, i64::from(self.height)) as usize;
        let alpha = f32::from(alpha) / 255.0;
        for row in self.data.chunks_mut(self.stride).take(y1).skip(y0) {
            for px in row[x0 * 4..x1 * 4].chunks_exact_mut(4) {
                mix(px, color, alpha);
            }
        }
    }

    /// Blends `color` at `alpha`, from 0 to 1, over the pixel at `x`, `y` if
    /// it lies in the frame.
    pub(crate) fn blend_pixel(&mut self, x: i64, y: i64, color: Rgb, alpha: f32) {
        if !(0..i64::from(self.width)).contains(&x) || !(0..i64::from(self.height)).contains(&y) {
            return;
        }
        let i = y as usize * self.stride + x as usize * 4;
        mix(&mut self.data[i..i + 4], color, alpha);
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

    /// Bands of up to `rows` rows as `(first y, rows)` in parallel, without
    /// the stride padding.
    fn bands_mut(&mut self, rows: usize) -> impl ParallelIterator<Item = (usize, Vec<&mut [u8]>)> {
        let row_len = self.width as usize * 4;
        let height = self.height as usize;
        let stride = self.stride;
        self.data
            .par_chunks_mut(stride * rows)
            .enumerate()
            .map(move |(i, band)| {
                let y = i * rows;
                let rows = band
                    .chunks_mut(stride)
                    .take(rows.min(height.saturating_sub(y)))
                    .map(|row| &mut row[..row_len])
                    .collect();
                (y, rows)
            })
    }
}

/// A decoded image prepared for drawing at any scale: premultiplied texels
/// plus a mip pyramid for smooth downscaling, about 1.33 times the bitmap's
/// memory. Build it once per image or frame and reuse it across redraws.
pub struct Texture {
    levels: Vec<Level>,
}

/// One mip level. Texels are premultiplied and packed as `u32` with bytes
/// B, G, R, A from low to high, the canvas byte order.
struct Level {
    width: usize,
    height: usize,
    texels: Vec<u32>,
}

impl Level {
    fn texel(&self, x: usize, y: usize) -> u64 {
        widen(self.texels[y * self.width + x])
    }

    /// The next mip level, each texel the average of a 2x2 block, or `None`
    /// at 1x1 or empty.
    fn halve(&self) -> Option<Self> {
        if self.width * self.height <= 1 {
            return None;
        }
        let width = (self.width / 2).max(1);
        let height = (self.height / 2).max(1);
        let mut texels = vec![0u32; width * height];
        texels
            .par_chunks_mut(width)
            .enumerate()
            .for_each(|(y, row)| {
                let y0 = (2 * y).min(self.height - 1);
                let y1 = (2 * y + 1).min(self.height - 1);
                for (x, out) in row.iter_mut().enumerate() {
                    let x0 = (2 * x).min(self.width - 1);
                    let x1 = (2 * x + 1).min(self.width - 1);
                    let sum: u64 = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)]
                        .iter()
                        .map(|&(x, y)| self.texel(x, y))
                        .sum();
                    *out = narrow(((sum + LANE_ROUND_QUARTER) >> 2) & LANE_MASK);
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
                let mul = |c: u8| (u32::from(c) * a + 127) / 255;
                mul(p[2]) | mul(p[1]) << 8 | mul(p[0]) << 16 | a << 24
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
/// The quad spans `floor(size * scale)` pixels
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

// Pixels in flight are "wide": four 16-bit lanes holding B, R, G, A from
// low to high, so that one u64 multiply weights all channels at once.
const LANE_MASK: u64 = 0x00ff_00ff_00ff_00ff;
const LANE_ROUND: u64 = 0x0080_0080_0080_0080;
const LANE_ROUND_QUARTER: u64 = 0x0002_0002_0002_0002;

fn widen(p: u32) -> u64 {
    let p = u64::from(p);
    (p & 0x00ff_00ff) | ((p >> 8) & 0x00ff_00ff) << 32
}

fn narrow(w: u64) -> u32 {
    ((w & 0x00ff_00ff) | ((w >> 32) & 0x00ff_00ff) << 8) as u32
}

/// Mixes wide pixels `a` and `b`, taking `w`/256 of `b`.
fn lerp(a: u64, b: u64, w: u64) -> u64 {
    ((a * (256 - w) + b * w + LANE_ROUND) >> 8) & LANE_MASK
}

/// The weight of `frac` in 1/256ths.
fn weight(frac: f64) -> u64 {
    // Casting through i64 maps to one instruction; f64 to u64 does not.
    (frac * 256.0 + 0.5) as i64 as u64
}

/// A texture axis: `U` runs along image rows, `V` down image columns.
#[derive(Clone, Copy)]
enum Axis {
    U,
    V,
}

/// The texels one coordinate reads along one axis: up to two mip levels,
/// each two neighbours and the weight of the second.
type Taps = [Tap; 2];

#[derive(Clone, Copy, Default)]
struct Tap {
    first: usize,
    second: usize,
    weight: u64,
}

/// A texture filter, split into a per-axis tap lookup and a fetch so that
/// axis-aligned frames compute taps once per row and column.
trait Filter: Sync {
    /// Taps for base-level texel coordinate `t` along `axis`.
    fn taps(&self, t: f64, axis: Axis) -> Taps;
    /// The wide pixel at the crossing of `u` and `v`.
    fn fetch(&self, u: &Taps, v: &Taps) -> u64;
}

struct Nearest<'a>(&'a Level);

impl Filter for Nearest<'_> {
    fn taps(&self, t: f64, axis: Axis) -> Taps {
        let len = match axis {
            Axis::U => self.0.width,
            Axis::V => self.0.height,
        };
        let first = (t as i64).clamp(0, len as i64 - 1) as usize;
        [
            Tap {
                first,
                ..Tap::default()
            },
            Tap::default(),
        ]
    }

    fn fetch(&self, u: &Taps, v: &Taps) -> u64 {
        self.0.texel(u[0].first, v[0].first)
    }
}

/// Bilinear filtering of one mip level, with the factors that convert
/// base-level texel coordinates into its own.
struct Bilinear<'a> {
    level: &'a Level,
    scale_u: f64,
    scale_v: f64,
}

impl<'a> Bilinear<'a> {
    fn new(texture: &'a Texture, index: usize) -> Self {
        let base = &texture.levels[0];
        let level = &texture.levels[index];
        Self {
            level,
            scale_u: level.width as f64 / base.width as f64,
            scale_v: level.height as f64 / base.height as f64,
        }
    }

    fn tap(&self, t: f64, axis: Axis) -> Tap {
        match axis {
            Axis::U => tap(t * self.scale_u - 0.5, self.level.width),
            Axis::V => tap(t * self.scale_v - 0.5, self.level.height),
        }
    }

    fn fetch_one(&self, u: Tap, v: Tap) -> u64 {
        let level = self.level;
        let top = lerp(
            level.texel(u.first, v.first),
            level.texel(u.second, v.first),
            u.weight,
        );
        let bottom = lerp(
            level.texel(u.first, v.second),
            level.texel(u.second, v.second),
            u.weight,
        );
        lerp(top, bottom, v.weight)
    }
}

impl Filter for Bilinear<'_> {
    fn taps(&self, t: f64, axis: Axis) -> Taps {
        [self.tap(t, axis), Tap::default()]
    }

    fn fetch(&self, u: &Taps, v: &Taps) -> u64 {
        self.fetch_one(u[0], v[0])
    }
}

/// Blends bilinear samples from two adjacent mip levels.
struct Trilinear<'a> {
    fine: Bilinear<'a>,
    coarse: Bilinear<'a>,
    weight: u64,
}

impl Filter for Trilinear<'_> {
    fn taps(&self, t: f64, axis: Axis) -> Taps {
        [self.fine.tap(t, axis), self.coarse.tap(t, axis)]
    }

    fn fetch(&self, u: &Taps, v: &Taps) -> u64 {
        let fine = self.fine.fetch_one(u[0], v[0]);
        let coarse = self.coarse.fetch_one(u[1], v[1]);
        lerp(fine, coarse, self.weight)
    }
}

/// The two texel indices around `t`, clamped to the edge, and the weight of
/// the second.
fn tap(t: f64, len: usize) -> Tap {
    // One float-to-int conversion yields both the floor and the weight in
    // 1/256ths; `floor` itself is a libm call on baseline x86-64.
    let fixed = (t * 256.0 + 0.5) as i64;
    let floor = fixed >> 8;
    let last = len as i64 - 1;
    Tap {
        first: floor.max(0).min(last) as usize,
        second: (floor + 1).max(0).min(last) as usize,
        weight: (fixed & 0xff) as u64,
    }
}

/// Composites premultiplied wide pixel `src` over the canvas pixel `dst`.
fn blend(dst: &mut [u8], src: u64) {
    let alpha = src >> 48;
    let out = match alpha {
        255 => src,
        0 if src == 0 => return,
        _ => {
            let d = widen(u32::from_le_bytes([dst[0], dst[1], dst[2], 0]));
            let x = d * (255 - alpha) + LANE_ROUND;
            src + (((x + ((x >> 8) & LANE_MASK)) >> 8) & LANE_MASK)
        }
    };
    let [b, g, r, _] = narrow(out).to_le_bytes();
    dst.copy_from_slice(&[b, g, r, 255]);
}

const TILE: usize = 32;

/// Draws an arbitrarily rotated image, computing taps per pixel.
fn draw_rotated(canvas: &mut Canvas, placement: &Placement, checks: bool, filter: &impl Filter) {
    let (su, sv) = placement.texels_per_pixel;
    let width = canvas.width as usize;
    let (dlx, dly) = placement.dx;
    // Walking a rotated image row by row strides across texture rows, so
    // work in tiles to keep the texels each one reads in cache.
    canvas.bands_mut(TILE).for_each(|(y0, mut rows)| {
        let spans: Vec<_> = (0..rows.len())
            .map(|i| placement.span(y0 + i, width))
            .collect();
        for tile_x in (0..width).step_by(TILE) {
            for (i, row) in rows.iter_mut().enumerate() {
                let span = &spans[i];
                let start = span.start.max(tile_x);
                let end = span.end.min(tile_x + TILE);
                if start >= end {
                    continue;
                }
                let (mut lx, mut ly) = placement.local(start as f64 + 0.5, (y0 + i) as f64 + 0.5);
                for px in row[start * 4..end * 4].chunks_exact_mut(4) {
                    if placement.covers((lx, ly)) {
                        if checks {
                            px.copy_from_slice(&checker(lx, ly));
                        }
                        let u = filter.taps(lx * su, Axis::U);
                        let v = filter.taps(ly * sv, Axis::V);
                        blend(px, filter.fetch(&u, &v));
                    }
                    lx += dlx;
                    ly += dly;
                }
            }
        }
    });
}

/// Taps and chequerboard parity for each window column or row of an
/// axis-aligned frame, and the covered range of them.
struct Lookup {
    covered: std::ops::Range<usize>,
    entries: Vec<(Taps, u32)>,
}

impl Lookup {
    /// Window positions `0..count` map to quad coordinate `start + step *
    /// (i + 0.5)` along `axis`.
    fn new(
        filter: &impl Filter,
        placement: &Placement,
        axis: Axis,
        (start, step): (f64, f64),
        count: usize,
    ) -> Self {
        let (len, texels_per_pixel) = match axis {
            Axis::U => (placement.quad_width, placement.texels_per_pixel.0),
            Axis::V => (placement.quad_height, placement.texels_per_pixel.1),
        };
        let local = |i: usize| start + step * (i as f64 + 0.5);
        let inside = |i: usize| (0.0..len).contains(&local(i));
        let first = (0..count).position(inside).unwrap_or(count);
        let end = first + (first..count).take_while(|&i| inside(i)).count();
        let entries = (0..count)
            .map(|i| {
                let l = local(i);
                (filter.taps(l * texels_per_pixel, axis), l as u32 / 8)
            })
            .collect();
        Self {
            covered: first..end,
            entries,
        }
    }
}

/// Draws an image turned by a multiple of 90 degrees, where each texture
/// axis follows one window axis, with taps looked up per row and column.
fn draw_aligned(canvas: &mut Canvas, placement: &Placement, checks: bool, filter: &impl Filter) {
    let (width, height) = (canvas.width as usize, canvas.height as usize);
    let (ox, oy) = placement.origin;
    let (dx, dy) = (placement.dx, placement.dy);
    // With a quarter turn, window x walks the image's V axis.
    let x_is_u = dx.1 == 0.0;
    let (col_axis, row_axis, col_line, row_line) = if x_is_u {
        (Axis::U, Axis::V, (ox, dx.0), (oy, dy.1))
    } else {
        (Axis::V, Axis::U, (oy, dx.1), (ox, dy.0))
    };
    let cols = Lookup::new(filter, placement, col_axis, col_line, width);
    let rows = Lookup::new(filter, placement, row_axis, row_line, height);
    canvas.rows_mut().for_each(|(y, row)| {
        if !rows.covered.contains(&y) {
            return;
        }
        let (row_taps, row_check) = &rows.entries[y];
        let span = cols.covered.clone();
        let pixels = row[span.start * 4..span.end * 4].chunks_exact_mut(4);
        for (px, (col_taps, col_check)) in pixels.zip(&cols.entries[span]) {
            if checks {
                px.copy_from_slice(&check_color(row_check + col_check));
            }
            let color = if x_is_u {
                filter.fetch(col_taps, row_taps)
            } else {
                filter.fetch(row_taps, col_taps)
            };
            blend(px, color);
        }
    });
}

fn draw_image(canvas: &mut Canvas, placement: &Placement, checks: bool, filter: &impl Filter) {
    let (dx, dy) = (placement.dx, placement.dy);
    let aligned = (dx.1 == 0.0 && dy.0 == 0.0) || (dx.0 == 0.0 && dy.1 == 0.0);
    if aligned {
        draw_aligned(canvas, placement, checks, filter);
    } else {
        draw_rotated(canvas, placement, checks, filter);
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
    fill_background(canvas, background);
    let Some(texture) = image else {
        return;
    };
    let Some(placement) = Placement::new(view, texture.size()) else {
        return;
    };
    let checks = background == Background::Checks;
    let (su, sv) = placement.texels_per_pixel;
    let lod = su.max(sv).log2();
    let base = &texture.levels[0];
    if lod <= 0.0 {
        match upscaling {
            Upscaling::Linear => draw_image(canvas, &placement, checks, &Bilinear::new(texture, 0)),
            Upscaling::NearestNeighbour => draw_image(canvas, &placement, checks, &Nearest(base)),
        }
        return;
    }
    let last = texture.levels.len() - 1;
    let index = (lod as usize).min(last);
    let sampler = Trilinear {
        fine: Bilinear::new(texture, index),
        coarse: Bilinear::new(texture, (index + 1).min(last)),
        weight: weight((lod - lod.trunc()).min(1.0)),
    };
    draw_image(canvas, &placement, checks, &sampler);
}

/// Draws a frame with a vector image: the background, then `tree` rendered
/// straight into the window under the same placement [`draw`] uses, so
/// edges stay sharp at any zoom.
pub fn draw_vector(
    canvas: &mut Canvas,
    view: &Viewport,
    tree: &resvg::usvg::Tree,
    background: Background,
) {
    use resvg::tiny_skia::{Pixmap, Transform};

    fill_background(canvas, background);
    let size = tree.size().to_int_size();
    let image = Size::new(size.width(), size.height());
    let Some(placement) = Placement::new(view, image) else {
        return;
    };
    if background == Background::Checks {
        canvas.rows_mut().for_each(|(y, row)| {
            for (x, px) in row.chunks_exact_mut(4).enumerate() {
                let local = placement.local(x as f64 + 0.5, y as f64 + 0.5);
                if placement.covers(local) {
                    px.copy_from_slice(&checker(local.0, local.1));
                }
            }
        });
    }
    let Some(mut pixmap) = Pixmap::new(canvas.width, canvas.height) else {
        return;
    };
    // Placement maps window pixels to texels; resvg needs the inverse.
    let (su, sv) = placement.texels_per_pixel;
    let (a, b) = (placement.dx.0 * su, placement.dy.0 * su);
    let (c, d) = (placement.dx.1 * sv, placement.dy.1 * sv);
    let (tu, tv) = (placement.origin.0 * su, placement.origin.1 * sv);
    let det = a * d - b * c;
    if det == 0.0 {
        return;
    }
    let (ia, ib, ic, id) = (d / det, -b / det, -c / det, a / det);
    let transform = Transform::from_row(
        ia as f32,
        ic as f32,
        ib as f32,
        id as f32,
        (-ia * tu - ib * tv) as f32,
        (-ic * tu - id * tv) as f32,
    );
    resvg::render(tree, transform, &mut pixmap.as_mut());
    let row_len = canvas.width as usize * 4;
    canvas.rows_mut().for_each(|(y, row)| {
        let src = &pixmap.data()[y * row_len..][..row_len];
        for (dst, src) in row.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
            let keep = 255 - u16::from(src[3]);
            for (d, s) in dst[..3].iter_mut().zip([src[2], src[1], src[0]]) {
                *d = s + ((u16::from(*d) * keep + 127) / 255) as u8;
            }
        }
    });
}

/// Fills the frame with the color behind the image; the chequerboard is
/// drawn with the image, under its pixels only.
fn fill_background(canvas: &mut Canvas, background: Background) {
    match background {
        Background::Solid(color) => canvas.fill(color),
        Background::Checks => canvas.fill(Rgb::default()),
    }
}

/// The chequerboard texel under quad point `lx`, `ly`: 8 pixel squares of
/// light and dark grey, light at the image's top-left corner.
fn checker(lx: f64, ly: f64) -> [u8; 4] {
    check_color(lx as u32 / 8 + ly as u32 / 8)
}

/// The chequerboard color of square `index`, counted in squares from the
/// image's top-left corner along both axes.
fn check_color(index: u32) -> [u8; 4] {
    let v = if index % 2 == 1 { 0x80 } else { 0xcc };
    [v, v, v, 255]
}

fn mix(px: &mut [u8], color: Rgb, alpha: f32) {
    for (d, c) in px[..3].iter_mut().zip([color.b, color.g, color.r]) {
        let (d0, c) = (f32::from(*d), f32::from(c));
        *d = (d0 + (c - d0) * alpha + 0.5) as u8;
    }
    px[3] = 255;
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

    /// A 4x4 SVG: red on the left half, `right` on the right half.
    fn split_svg(right: &str) -> resvg::usvg::Tree {
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4">
                <rect width="2" height="4" fill="red"/>
                <rect x="2" width="2" height="4" fill="{right}"/>
            </svg>"#
        );
        resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default()).unwrap()
    }

    fn fitted(size: u32) -> Viewport {
        let mut view = Viewport::new(Size::new(size, size));
        view.rescale(Size::new(4, 4), ScalingMode::Full);
        view
    }

    #[test]
    fn vector_edge_stays_one_pixel_sharp_when_enlarged() {
        let mut buf = vec![0u8; 200 * 200 * 4];
        let mut canvas = Canvas::new(&mut buf, 200, 200, 800).unwrap();
        draw_vector(
            &mut canvas,
            &fitted(200),
            &split_svg("blue"),
            Background::Solid(GREY),
        );
        let blended = (0..200)
            .map(|x| canvas.pixel(x, 100))
            .filter(|&p| p != RED && p != BLUE)
            .count();
        assert!(blended <= 1, "{blended} blended pixels across the edge");
    }

    #[test]
    fn vector_lands_where_raster_does_when_turned_and_flipped() {
        let tree = split_svg("blue");
        let mut view = fitted(40);
        view.rotate_by(90.0);
        view.flip(Flip::Horizontal);
        let sample = |vector: bool| {
            let mut buf = vec![0u8; 40 * 40 * 4];
            let mut canvas = Canvas::new(&mut buf, 40, 40, 160).unwrap();
            if vector {
                draw_vector(&mut canvas, &view, &tree, Background::Solid(GREY));
            } else {
                let bitmap = Bitmap::new(
                    4,
                    4,
                    (0..16)
                        .flat_map(|i| {
                            if i % 4 < 2 {
                                [255, 0, 0, 255]
                            } else {
                                [0, 0, 255, 255]
                            }
                        })
                        .collect(),
                )
                .unwrap();
                let texture = Texture::new(&bitmap);
                draw(
                    &mut canvas,
                    &view,
                    Some(&texture),
                    Background::Solid(GREY),
                    Upscaling::NearestNeighbour,
                );
            }
            [(5, 5), (35, 5), (5, 35), (35, 35)].map(|(x, y)| canvas.pixel(x, y))
        };
        assert_eq!(sample(true), sample(false));
    }

    #[test]
    fn transparent_vector_area_shows_checks() {
        let mut buf = vec![0u8; 40 * 40 * 4];
        let mut canvas = Canvas::new(&mut buf, 40, 40, 160).unwrap();
        draw_vector(
            &mut canvas,
            &fitted(40),
            &split_svg("none"),
            Background::Checks,
        );
        let p = canvas.pixel(30, 20);
        assert!(
            p == Rgb {
                r: 0xcc,
                g: 0xcc,
                b: 0xcc
            } || p
                == Rgb {
                    r: 0x80,
                    g: 0x80,
                    b: 0x80
                },
            "{p:?}"
        );
    }

    #[test]
    fn vector_checks_match_raster_checks_when_flipped() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"/>"#;
        let tree = resvg::usvg::Tree::from_str(svg, &resvg::usvg::Options::default()).unwrap();
        let clear = Bitmap::new(16, 16, vec![0; 16 * 16 * 4]).unwrap();
        let window = Size::new(20, 16);
        let flip = |v: &mut Viewport| v.flip(Flip::Horizontal);
        let raster = render(
            window,
            &Texture::new(&clear),
            flip,
            Background::Checks,
            Upscaling::Linear,
        );

        let mut view = Viewport::new(window);
        view.scale_to_actual(Size::new(16, 16));
        flip(&mut view);
        let mut buf = vec![0u8; 20 * 16 * 4];
        let mut canvas = Canvas::new(&mut buf, 20, 16, 80).unwrap();
        draw_vector(&mut canvas, &view, &tree, Background::Checks);

        assert_eq!(pixels(&canvas), raster);
    }

    /// The frame's rows of pixels.
    fn pixels(canvas: &Canvas) -> Vec<Vec<Rgb>> {
        (0..canvas.height())
            .map(|y| (0..canvas.width()).map(|x| canvas.pixel(x, y)).collect())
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
        assert_eq!(pixels(&canvas).concat(), vec![GREY; 16]);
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
        assert_eq!(pixels(&canvas).concat(), vec![Rgb::default(); 16]);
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
        render(
            Size::new(4, 4),
            &Texture::new(&bitmap(2, &[RED, GREEN, BLUE, WHITE])),
            adjust,
            Background::Solid(GREY),
            Upscaling::NearestNeighbour,
        )
        .concat()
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

    /// Draws `texture` at actual size, centered in `window`, after `adjust`
    /// changes the view, and returns the frame's rows.
    fn render(
        window: Size,
        texture: &Texture,
        adjust: impl Fn(&mut Viewport),
        background: Background,
        upscaling: Upscaling,
    ) -> Vec<Vec<Rgb>> {
        let mut view = Viewport::new(window);
        view.scale_to_actual(texture.size());
        adjust(&mut view);
        let stride = window.width as usize * 4;
        let mut buf = vec![0u8; stride * window.height as usize];
        let mut canvas = Canvas::new(&mut buf, window.width, window.height, stride).unwrap();
        draw(&mut canvas, &view, Some(texture), background, upscaling);
        pixels(&canvas)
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
        let seen = probes.map(|(x, y)| frame[y][x]);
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
        let seen = probes.map(|(x, y)| frame[y][x]);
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
        let p = frame[0][0];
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
        [0, 1, 2, 3].map(|x| frame[0][x].r)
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
        frame.concat().iter().map(|p| p.r).collect()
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
        assert_eq!(frame[1][1], GREY);
    }

    #[test]
    fn quarter_turn_at_actual_size_keeps_linear_pixels_exact() {
        let texture = Texture::new(&bitmap(2, &[RED, GREEN, BLUE, WHITE]));
        let frame = render(
            Size::new(4, 4),
            &texture,
            |v| v.rotate_to(270.0),
            Background::Solid(GREY),
            Upscaling::Linear,
        );
        let seen = [(1, 1), (2, 1), (1, 2), (2, 2)].map(|(x, y)| frame[y][x]);
        assert_eq!(seen, [GREEN, WHITE, RED, BLUE]);
    }

    #[test]
    fn scaled_to_window_nearest_neighbour_draws_texel_blocks() {
        let frame = draw_quad(|v| v.rescale(Size::new(2, 2), ScalingMode::Full));
        let (r, g, b, w) = (RED, GREEN, BLUE, WHITE);
        #[rustfmt::skip]
        let expected = [
            r, r, g, g,
            r, r, g, g,
            b, b, w, w,
            b, b, w, w,
        ];
        assert_eq!(frame, expected);
    }

    #[test]
    fn cropped_image_shows_its_center() {
        let wide = bitmap(4, &[RED, GREEN, BLUE, WHITE]);
        let frame = render(
            Size::new(2, 2),
            &Texture::new(&wide),
            |v| v.rescale(Size::new(4, 1), ScalingMode::Crop),
            Background::Solid(GREY),
            Upscaling::NearestNeighbour,
        );
        let seen = [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(x, y)| frame[y][x]);
        assert_eq!(seen, [GREEN, BLUE, GREEN, BLUE]);
    }
}
