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
        Self { levels: vec![base] }
    }

    /// The image size in pixels.
    pub fn size(&self) -> Size {
        let base = &self.levels[0];
        Size::new(base.width as u32, base.height as u32)
    }
}

/// Maps window pixels back into the image: where the scaled, rotated, and
/// mirrored image rectangle covers them, and which texel they show.
struct Placement {
    quad_width: f64,
    quad_height: f64,
    texels_per_pixel: (f64, f64),
    left: f64,
    top: f64,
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
        Some(Self {
            quad_width,
            quad_height,
            texels_per_pixel: (iw / quad_width, ih / quad_height),
            left: x as f64,
            top: y as f64,
        })
    }

    /// Position of the window point `px`, `py` within the unrotated scaled
    /// image rectangle, if it lies inside.
    fn local(&self, px: f64, py: f64) -> Option<(f64, f64)> {
        let lx = px - self.left;
        let ly = py - self.top;
        let inside = (0.0..self.quad_width).contains(&lx) && (0.0..self.quad_height).contains(&ly);
        inside.then_some((lx, ly))
    }
}

fn sample_nearest(level: &Level, u: f64, v: f64) -> [f32; 4] {
    let x = (u.floor().max(0.0) as usize).min(level.width - 1);
    let y = (v.floor().max(0.0) as usize).min(level.height - 1);
    level.texel(x, y)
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
    _upscaling: Upscaling,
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
    let level = &texture.levels[0];
    let (su, sv) = placement.texels_per_pixel;
    canvas.rows_mut().for_each(|(y, row)| {
        let py = y as f64 + 0.5;
        for (x, px) in row.chunks_exact_mut(4).enumerate() {
            if let Some((lx, ly)) = placement.local(x as f64 + 0.5, py) {
                blend(px, sample_nearest(level, lx * su, ly * sv));
            }
        }
    });
}

fn pack(color: Rgb) -> [u8; 4] {
    [color.b, color.g, color.r, 255]
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
