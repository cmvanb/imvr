//! Zoom, pan, rotation, and flip of the image within the window.

use crate::types::ScalingMode;

/// A width and height in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

impl Size {
    /// A size of `width` by `height` pixels.
    pub fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }
}

/// Where the image sits in the window and how it is transformed.
///
/// The image's unrotated top-left corner is at `offset`, drawn `scale` times
/// its actual size. Rotation and mirroring turn it about the center of that
/// scaled rectangle.
#[derive(Debug, Clone, PartialEq)]
pub struct Viewport {
    window: Size,
    scale: f64,
    rotation: f64,
    mirrored: bool,
    x: i32,
    y: i32,
    pan_factor: (f64, f64),
}

impl Viewport {
    /// A viewport for a window of `window` pixels, at scale 1 and no transform.
    pub fn new(window: Size) -> Self {
        Self {
            window,
            scale: 1.0,
            rotation: 0.0,
            mirrored: false,
            x: 0,
            y: 0,
            pan_factor: (0.5, 0.5),
        }
    }

    /// Screen position of the image's unrotated top-left corner.
    pub fn offset(&self) -> (i32, i32) {
        (self.x, self.y)
    }

    /// Screen pixels per image pixel.
    pub fn scale(&self) -> f64 {
        self.scale
    }

    /// Sizes and centers the image as `mode` asks, as imv does when an image
    /// is shown, the scaling mode changes, or the view is reset.
    pub fn rescale(&mut self, image: Size, mode: ScalingMode) {
        let fits = self.window.width > image.width && self.window.height > image.height;
        match mode {
            ScalingMode::None => self.scale_to_actual(image),
            ScalingMode::Shrink if fits => self.scale_to_actual(image),
            ScalingMode::Crop => self.crop_to_window(image),
            ScalingMode::Shrink | ScalingMode::Full => self.scale_to_window(image),
        }
    }

    /// Shows the image at its actual size, centered.
    pub fn scale_to_actual(&mut self, image: Size) {
        self.scale = 1.0;
        self.center(image);
    }

    /// Scales the image to fill the window, cropping the overflow, and
    /// centers it.
    pub fn crop_to_window(&mut self, image: Size) {
        let (width_ratio, height_ratio) = self.fit_ratios(image);
        self.scale = if self.window_is_wider(image) {
            width_ratio
        } else {
            height_ratio
        };
        self.center(image);
    }

    /// Moves the image by `dx`, `dy` screen pixels, as the `pan` command and
    /// mouse drag do, stopping once it would leave the window entirely.
    pub fn pan(&mut self, dx: i32, dy: i32, image: Size) {
        let w = (image.width as f64 * self.scale) as i32;
        let h = (image.height as f64 * self.scale) as i32;
        self.x = self
            .x
            .saturating_add(dx)
            .max(-w)
            .min(self.window.width as i32);
        self.y = self
            .y
            .saturating_add(dy)
            .max(-h)
            .min(self.window.height as i32);
    }

    /// Sets where an image larger than the window is placed when centered, as
    /// the `initial_pan` option does: 0 shows the left or top edge, 1 the
    /// right or bottom edge. Defaults to 0.5 on both axes.
    pub fn set_pan_factor(&mut self, x: f64, y: f64) {
        self.pan_factor = (x, y);
    }

    /// Places the image in the middle of the window.
    pub fn center(&mut self, image: Size) {
        let x = self.window.width as f64 - image.width as f64 * self.scale;
        let y = self.window.height as f64 - image.height as f64 * self.scale;
        self.x = center_axis(x as i32, self.pan_factor.0);
        self.y = center_axis(y as i32, self.pan_factor.1);
    }

    /// Scales the image to fit inside the window and centers it.
    pub fn scale_to_window(&mut self, image: Size) {
        let (width_ratio, height_ratio) = self.fit_ratios(image);
        self.scale = if self.window_is_wider(image) {
            height_ratio
        } else {
            width_ratio
        };
        self.center(image);
    }

    fn window_is_wider(&self, image: Size) -> bool {
        let window_aspect = self.window.width as f64 / self.window.height as f64;
        let image_aspect = image.width as f64 / image.height as f64;
        window_aspect > image_aspect
    }

    fn fit_ratios(&self, image: Size) -> (f64, f64) {
        (
            self.window.width as f64 / image.width as f64,
            self.window.height as f64 / image.height as f64,
        )
    }
}

/// Positions one axis given the free space, `window - scaled image`: an image
/// smaller than the window is centered, a larger one placed by the pan factor.
fn center_axis(free: i32, pan_factor: f64) -> i32 {
    let factor = if free > 0 { 0.5 } else { pan_factor };
    (free as f64 * factor) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(w: u32, h: u32) -> Viewport {
        Viewport::new(Size::new(w, h))
    }

    #[test]
    fn scale_to_window_fits_wide_image_and_centers_it() {
        let mut v = view(400, 400);
        v.scale_to_window(Size::new(200, 100));
        assert_eq!((v.scale(), v.offset()), (2.0, (0, 100)));
    }

    #[test]
    fn center_applies_pan_factor_only_on_overflowing_axis() {
        let mut v = view(400, 400);
        v.set_pan_factor(0.0, 1.0);
        v.center(Size::new(800, 100));
        assert_eq!(v.offset(), (0, 150));
    }

    #[test]
    fn center_uses_pan_factor_on_both_overflowing_axes() {
        let mut v = view(400, 400);
        v.set_pan_factor(0.25, 1.0);
        v.center(Size::new(800, 600));
        assert_eq!(v.offset(), (-100, -200));
    }

    #[test]
    fn crop_to_window_fills_window_and_centers_overflow() {
        let mut v = view(400, 400);
        v.crop_to_window(Size::new(200, 100));
        assert_eq!((v.scale(), v.offset()), (4.0, (-200, 0)));
    }

    #[test]
    fn rescale_none_shows_actual_size_centered() {
        let mut v = view(400, 400);
        v.rescale(Size::new(800, 100), ScalingMode::None);
        assert_eq!((v.scale(), v.offset()), (1.0, (-200, 150)));
    }

    #[test]
    fn rescale_shrink_keeps_small_image_at_actual_size() {
        let mut v = view(400, 400);
        v.rescale(Size::new(100, 50), ScalingMode::Shrink);
        assert_eq!((v.scale(), v.offset()), (1.0, (150, 175)));
    }

    #[test]
    fn rescale_shrink_fits_large_image() {
        let mut v = view(400, 400);
        v.rescale(Size::new(800, 400), ScalingMode::Shrink);
        assert_eq!((v.scale(), v.offset()), (0.5, (0, 100)));
    }

    #[test]
    fn rescale_full_enlarges_small_image() {
        let mut v = view(400, 400);
        v.rescale(Size::new(100, 50), ScalingMode::Full);
        assert_eq!((v.scale(), v.offset()), (4.0, (0, 100)));
    }

    #[test]
    fn rescale_crop_fills_window() {
        let mut v = view(400, 400);
        v.rescale(Size::new(100, 50), ScalingMode::Crop);
        assert_eq!((v.scale(), v.offset()), (8.0, (-200, 0)));
    }

    #[test]
    fn pan_moves_offset() {
        let mut v = view(400, 400);
        let image = Size::new(100, 100);
        v.scale_to_actual(image);
        v.pan(10, -20, image);
        assert_eq!(v.offset(), (160, 130));
    }

    #[test]
    fn pan_stops_with_image_just_off_screen() {
        let mut v = view(400, 400);
        let image = Size::new(100, 50);
        v.scale_to_actual(image);
        v.pan(1000, -1000, image);
        assert_eq!(v.offset(), (400, -50));
    }
}
