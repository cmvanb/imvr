//! Zoom, pan, rotation, and flip of the image within the window.

use crate::types::ScalingMode;

/// A width and height in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Size {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

impl Size {
    /// A size of `width` by `height` pixels.
    pub fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }
}

const MIN_SCALE: f64 = 0.1;
const MAX_SCALE: f64 = 100.0;

/// The fixed point of a zoom.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ZoomAnchor {
    /// The center of the image, as keyboard and command zooms use.
    ImageCenter,
    /// A window position in buffer pixels, such as the mouse pointer.
    Point { x: f64, y: f64 },
}

/// The axis a flip mirrors across.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flip {
    /// Swap left and right.
    Horizontal,
    /// Swap top and bottom.
    Vertical,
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
    locked: bool,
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
            locked: false,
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
        self.locked = false;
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
        self.locked = true;
    }

    /// Zooms by `amount` steps of 4%, negative to zoom out, as the `zoom`
    /// command and the scroll wheel do.
    pub fn zoom(&mut self, image: Size, anchor: ZoomAnchor, amount: i32) {
        self.scale_by(image, anchor, 1.04f64.powf(amount as f64));
    }

    /// Multiplies the scale by `factor`, limited to 0.1 through 100, as
    /// `zoom <percent>%` and pinch gestures do. An image narrower or shorter
    /// than the window is pulled toward the window center on that axis.
    pub fn scale_by(&mut self, image: Size, anchor: ZoomAnchor, factor: f64) {
        let prev_scale = self.scale;
        let (iw, ih) = (image.width as f64, image.height as f64);
        let (ww, wh) = (self.window.width as i32, self.window.height as i32);

        let (mut x, mut y) = match anchor {
            ZoomAnchor::Point { x, y } => (x as i32 - self.x, y as i32 - self.y),
            ZoomAnchor::ImageCenter => (
                (prev_scale * iw / 2.0) as i32,
                (prev_scale * ih / 2.0) as i32,
            ),
        };

        let scaled_width = (iw * prev_scale) as i32;
        let scaled_height = (ih * prev_scale) as i32;
        let ic_x = self.x + scaled_width / 2;
        let ic_y = self.y + scaled_height / 2;
        let wc_x = ww / 2;
        let wc_y = wh / 2;

        self.scale = (self.scale * factor).clamp(MIN_SCALE, MAX_SCALE);

        let zooming_out = self.scale < prev_scale;
        if scaled_width < ww {
            x = if zooming_out {
                scaled_width / 2 - (ic_x - wc_x) * 2
            } else {
                scaled_width / 2
            };
        }
        if scaled_height < wh {
            y = if zooming_out {
                scaled_height / 2 - (ic_y - wc_y) * 2
            } else {
                scaled_height / 2
            };
        }

        let ratio = self.scale / prev_scale;
        self.x = (self.x as f64 + (x as f64 - x as f64 * ratio)) as i32;
        self.y = (self.y as f64 + (y as f64 - y as f64 * ratio)) as i32;
        self.locked = true;
    }

    /// The scale as a whole percentage, truncated, as imv exports it in
    /// `$imvr_scale`.
    pub fn scale_percent(&self) -> i32 {
        (self.scale * 100.0) as i32
    }

    /// Clockwise rotation in degrees, applied before mirroring.
    pub fn rotation(&self) -> f64 {
        self.rotation
    }

    /// Whether the image is mirrored left to right after rotation.
    pub fn mirrored(&self) -> bool {
        self.mirrored
    }

    /// Rotates clockwise by `degrees`.
    pub fn rotate_by(&mut self, degrees: f64) {
        self.rotation += degrees;
    }

    /// Sets the clockwise rotation to `degrees`.
    pub fn rotate_to(&mut self, degrees: f64) {
        self.rotation = degrees;
    }

    /// Mirrors the image across `axis`.
    pub fn flip(&mut self, axis: Flip) {
        self.mirrored = !self.mirrored;
        if axis == Flip::Vertical {
            self.rotation -= 180.0;
        }
    }

    /// Clears rotation and mirroring, as imv does on `reset` and when
    /// switching images.
    pub fn reset_transform(&mut self) {
        self.mirrored = false;
        self.rotation = 0.0;
    }

    /// Adapts to a new window size, as imv does on every resize. Unless the
    /// user has zoomed, panned, centered, or chosen actual size since the last
    /// fit, the image is refitted with `mode`.
    pub fn resize(&mut self, window: Size, image: Option<Size>, mode: ScalingMode) {
        self.window = window;
        if self.locked {
            return;
        }
        if let Some(image) = image {
            self.center(image);
            self.rescale(image, mode);
        }
    }

    /// Sets where an image larger than the window is placed when centered, as
    /// the `initial_pan` option does: 0 shows the left or top edge, 1 the
    /// right or bottom edge. Defaults to 0.5 on both axes.
    pub fn set_pan_factor(&mut self, x: f64, y: f64) {
        self.pan_factor = (x, y);
    }

    /// Centers the image on each axis where it is smaller than the window and
    /// places it by the pan factor where it is larger, as the `center`
    /// command does.
    pub fn center(&mut self, image: Size) {
        let x = self.window.width as f64 - image.width as f64 * self.scale;
        let y = self.window.height as f64 - image.height as f64 * self.scale;
        self.x = center_axis(x as i32, self.pan_factor.0);
        self.y = center_axis(y as i32, self.pan_factor.1);
        self.locked = true;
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
        self.locked = false;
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

    fn actual(window: u32, image: Size) -> Viewport {
        let mut v = view(window, window);
        v.scale_to_actual(image);
        v
    }

    #[test]
    fn zoom_in_about_image_center_keeps_small_image_centered() {
        let image = Size::new(100, 100);
        let mut v = actual(400, image);
        v.scale_by(image, ZoomAnchor::ImageCenter, 2.0);
        assert_eq!((v.scale(), v.offset()), (2.0, (100, 100)));
    }

    #[test]
    fn zoom_amount_scales_by_four_percent_steps() {
        let image = Size::new(100, 100);
        let mut v = actual(400, image);
        v.zoom(image, ZoomAnchor::ImageCenter, 3);
        assert_eq!((v.scale(), v.offset()), (1.04f64.powf(3.0), (143, 143)));
    }

    #[test]
    fn zoom_is_limited_to_ten_percent_and_ten_thousand_percent() {
        let image = Size::new(100, 100);
        let mut v = actual(400, image);
        v.scale_by(image, ZoomAnchor::ImageCenter, 1000.0);
        let max = v.scale();
        v.scale_by(image, ZoomAnchor::ImageCenter, 0.00001);
        assert_eq!((max, v.scale()), (100.0, 0.1));
    }

    #[test]
    fn zoom_about_point_keeps_image_pixel_under_point() {
        let image = Size::new(1000, 1000);
        let mut v = actual(400, image);
        v.scale_by(image, ZoomAnchor::Point { x: 0.0, y: 0.0 }, 2.0);
        assert_eq!(v.offset(), (-600, -600));
    }

    #[test]
    fn zoom_out_pulls_small_image_back_to_window_center() {
        let image = Size::new(100, 100);
        let mut v = actual(400, image);
        v.pan(-100, 0, image);
        v.scale_by(image, ZoomAnchor::ImageCenter, 0.5);
        assert_eq!(v.offset(), (175, 175));
    }

    #[test]
    fn rotate_by_accumulates_degrees() {
        let mut v = view(400, 400);
        v.rotate_by(90.0);
        v.rotate_by(45.0);
        assert_eq!(v.rotation(), 135.0);
    }

    #[test]
    fn rotate_to_sets_degrees() {
        let mut v = view(400, 400);
        v.rotate_by(90.0);
        v.rotate_to(30.0);
        assert_eq!(v.rotation(), 30.0);
    }

    #[test]
    fn flip_horizontal_toggles_mirroring() {
        let mut v = view(400, 400);
        v.flip(Flip::Horizontal);
        assert_eq!((v.mirrored(), v.rotation()), (true, 0.0));
    }

    #[test]
    fn flip_vertical_is_mirroring_plus_half_turn() {
        let mut v = view(400, 400);
        v.rotate_to(10.0);
        v.flip(Flip::Vertical);
        assert_eq!((v.mirrored(), v.rotation()), (true, -170.0));
    }

    #[test]
    fn reset_transform_clears_rotation_and_mirroring() {
        let mut v = view(400, 400);
        v.rotate_to(10.0);
        v.flip(Flip::Horizontal);
        v.reset_transform();
        assert_eq!((v.mirrored(), v.rotation()), (false, 0.0));
    }

    #[test]
    fn resize_refits_image_scaled_to_window() {
        let image = Size::new(200, 100);
        let mut v = view(400, 400);
        v.scale_to_window(image);
        v.resize(Size::new(600, 400), Some(image), ScalingMode::Full);
        assert_eq!((v.scale(), v.offset()), (3.0, (0, 50)));
    }

    #[test]
    fn resize_keeps_view_after_user_pans() {
        let image = Size::new(200, 100);
        let mut v = view(400, 400);
        v.scale_to_window(image);
        v.pan(10, 0, image);
        v.resize(Size::new(600, 400), Some(image), ScalingMode::Full);
        assert_eq!((v.scale(), v.offset()), (2.0, (10, 100)));
    }

    #[test]
    fn resize_keeps_view_after_scale_to_actual() {
        let image = Size::new(200, 100);
        let mut v = view(400, 400);
        v.rescale(image, ScalingMode::None);
        v.resize(Size::new(600, 400), Some(image), ScalingMode::None);
        assert_eq!(v.offset(), (100, 150));
    }

    #[test]
    fn resize_changes_bounds_used_by_later_fits() {
        let image = Size::new(200, 100);
        let mut v = view(400, 400);
        v.pan(1, 0, image);
        v.resize(Size::new(100, 100), None, ScalingMode::Full);
        v.scale_to_window(image);
        assert_eq!(v.scale(), 0.5);
    }

    #[test]
    fn scale_percent_truncates_like_imv_scale() {
        let image = Size::new(100, 100);
        let mut v = actual(400, image);
        v.zoom(image, ZoomAnchor::ImageCenter, 3);
        assert_eq!(v.scale_percent(), 112);
    }
}
