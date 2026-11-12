//! Expansion of title and overlay text with imv environment variables.

use crate::types::ScalingMode;

/// The viewer state imv exports as `$imv_*` variables.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Snapshot<'a> {
    /// Process id of this viewer.
    pub pid: u32,
    /// Path of the selected image, or empty when there is none.
    pub current_file: &'a str,
    /// Scaling mode, exported by its label.
    pub scaling_mode: ScalingMode,
    /// Whether a new image is loading.
    pub loading: bool,
    /// Zero-based index of the selected image.
    pub current_index: usize,
    /// Number of images in the list.
    pub file_count: usize,
    /// Width of the shown image in pixels, or 0 when there is none.
    pub width: u32,
    /// Height of the shown image in pixels, or 0 when there is none.
    pub height: u32,
    /// Current scale, where 1.0 is actual size.
    pub scale: f64,
    /// Seconds each image is shown in a slideshow, 0 when stopped.
    pub slideshow_duration: f64,
    /// Seconds the current image has been shown in a slideshow.
    pub slideshow_elapsed: f64,
}

impl Snapshot<'_> {
    /// Every `imv_*` variable with its value formatted as imv formats it,
    /// ready for [`std::process::Command::envs`].
    pub fn vars(&self) -> [(&'static str, String); 11] {
        let index = if self.file_count == 0 {
            0
        } else {
            self.current_index + 1
        };
        [
            ("imv_pid", self.pid.to_string()),
            ("imv_current_file", self.current_file.to_owned()),
            ("imv_scaling_mode", self.scaling_mode.label().to_owned()),
            ("imv_loading", u8::from(self.loading).to_string()),
            ("imv_current_index", index.to_string()),
            ("imv_file_count", self.file_count.to_string()),
            ("imv_width", self.width.to_string()),
            ("imv_height", self.height.to_string()),
            ("imv_scale", ((self.scale * 100.0) as i32).to_string()),
            (
                "imv_slideshow_duration",
                format!("{:.6}", self.slideshow_duration),
            ),
            (
                "imv_slideshow_elapsed",
                format!("{:.6}", self.slideshow_elapsed),
            ),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot() -> Snapshot<'static> {
        Snapshot {
            pid: 4242,
            current_file: "/pics/cat.png",
            scaling_mode: ScalingMode::Full,
            loading: false,
            current_index: 2,
            file_count: 5,
            width: 640,
            height: 480,
            scale: 1.239,
            slideshow_duration: 3.0,
            slideshow_elapsed: 0.5,
        }
    }

    #[test]
    fn vars_format_values_as_imv_does() {
        let vars = snapshot().vars();
        assert_eq!(
            vars.map(|(_, value)| value),
            [
                "4242",
                "/pics/cat.png",
                "scale to fit",
                "0",
                "3",
                "5",
                "640",
                "480",
                "123",
                "3.000000",
                "0.500000",
            ]
        );
    }

    #[test]
    fn vars_report_index_zero_when_no_files_are_open() {
        let empty = Snapshot {
            current_index: 0,
            file_count: 0,
            loading: true,
            ..snapshot()
        };
        let vars = empty.vars();
        assert_eq!([&vars[3].1, &vars[4].1, &vars[5].1], ["1", "0", "0"]);
    }
}
