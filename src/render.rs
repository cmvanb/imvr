//! CPU rendering of the image, background, and overlay into a pixel buffer.

use rayon::prelude::*;
use thiserror::Error;

use crate::types::Rgb;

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
}
