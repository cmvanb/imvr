//! The imv config file: lookup paths, options, aliases, and binds.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::types::{Background, Rgb, ScalingMode, Upscaling};

/// Where the view centres an image when it is shown, as fractions of the
/// image size: 0.5 is the middle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanFactor {
    /// Horizontal position, 0.0 at the left edge.
    pub x: f64,
    /// Vertical position, 0.0 at the top edge.
    pub y: f64,
}

/// The overlay typeface and its size in points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Font {
    /// Typeface name, such as `Monospace`.
    pub name: String,
    /// Size in points.
    pub size: i32,
}

/// Every `[options]` setting, holding imv's defaults until set.
#[derive(Debug, Clone, PartialEq)]
pub struct Options {
    /// Start fullscreen.
    pub fullscreen: bool,
    /// Initial window width.
    pub width: i32,
    /// Initial window height.
    pub height: i32,
    /// Start with the overlay visible.
    pub overlay: bool,
    /// Filter used when drawing images larger than actual size.
    pub upscaling_method: Upscaling,
    /// Load input directories recursively. imv reads this from the
    /// `recursive` key; the man page's `recursively` is ignored by imv.
    pub recursive: bool,
    /// Wrap around after the last image.
    pub loop_input: bool,
    /// Print the open files to stdout at exit.
    pub list_files_at_exit: bool,
    /// How images are sized to the window.
    pub scaling_mode: ScalingMode,
    /// Where images are centred when shown.
    pub initial_pan: PanFactor,
    /// What is drawn behind the image.
    pub background: Background,
    /// Seconds per image in slideshow mode; 0 disables the slideshow.
    pub slideshow_duration: f64,
    /// Overlay text color.
    pub overlay_text_color: Rgb,
    /// Overlay text alpha.
    pub overlay_text_alpha: u8,
    /// Overlay background color.
    pub overlay_background_color: Rgb,
    /// Overlay background alpha.
    pub overlay_background_alpha: u8,
    /// Draw the overlay at the bottom of the window instead of the top.
    pub overlay_position_bottom: bool,
    /// Overlay typeface and size.
    pub overlay_font: Font,
    /// Overlay text template, shell expanded before display.
    pub overlay_text: String,
    /// Window title template, shell expanded before display.
    pub title_text: String,
    /// Skip loading imv's default binds.
    pub suppress_default_binds: bool,
}

impl Default for Options {
    fn default() -> Self {
        const STATUS: &str = "[${imv_current_index}/${imv_file_count}] \
             [${imv_width}x${imv_height}] [${imv_scale}%] \
             $imv_current_file [$imv_scaling_mode]";
        Self {
            fullscreen: false,
            width: 1280,
            height: 720,
            overlay: false,
            upscaling_method: Upscaling::Linear,
            recursive: false,
            loop_input: true,
            list_files_at_exit: false,
            scaling_mode: ScalingMode::Full,
            initial_pan: PanFactor { x: 0.5, y: 0.5 },
            background: Background::default(),
            slideshow_duration: 0.0,
            overlay_text_color: Rgb {
                r: 255,
                g: 255,
                b: 255,
            },
            overlay_text_alpha: 255,
            overlay_background_color: Rgb::default(),
            overlay_background_alpha: 195,
            overlay_position_bottom: false,
            overlay_font: Font {
                name: "Monospace".to_owned(),
                size: 24,
            },
            overlay_text: STATUS.to_owned(),
            title_text: format!("imv - {STATUS}"),
            suppress_default_binds: false,
        }
    }
}

/// A parsed config file. Binds and aliases are kept as raw strings in
/// file order for the bind table and command layer to apply.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Config {
    /// The `[options]` settings.
    pub options: Options,
    /// `[aliases]` entries as (alias, command), in file order.
    pub aliases: Vec<(String, String)>,
    /// `[binds]` entries as (keys, commands), in file order. Apply them
    /// after the default binds, unless `options.suppress_default_binds`.
    pub binds: Vec<(String, String)>,
}

impl Config {
    /// Parses config text with imv's ini dialect (inih defaults): `;` and
    /// `#` start comment lines, ` ;` starts an inline comment, `=` or `:`
    /// separates name and value, and an indented line continues the
    /// previous entry with a new value.
    pub fn parse(text: &str) -> Self {
        let mut parser = Parser::default();
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        for line in text.split('\n') {
            parser.line(line);
        }
        parser.config
    }
}

#[derive(Default)]
struct Parser {
    config: Config,
    section: String,
    prev_name: String,
}

impl Parser {
    fn line(&mut self, raw: &str) {
        let start = raw.trim_start_matches(is_c_space);
        let indented = start.len() < raw.len();
        let start = start.trim_end_matches(is_c_space);
        if start.is_empty() || start.starts_with([';', '#']) {
        } else if indented && !self.prev_name.is_empty() {
            let value = start[..find_chars_or_comment(start, "")].trim_end_matches(is_c_space);
            let name = std::mem::take(&mut self.prev_name);
            self.entry(&name, value);
            self.prev_name = name;
        } else if let Some(header) = start.strip_prefix('[') {
            let end = find_chars_or_comment(header, "]");
            if header[end..].starts_with(']') {
                self.section = header[..end].to_owned();
                self.prev_name.clear();
            }
        } else {
            let end = find_chars_or_comment(start, "=:");
            if end < start.len() && start[end..].starts_with(['=', ':']) {
                let name = start[..end].trim_end_matches(is_c_space);
                let value = &start[end + 1..];
                let value = value[..find_chars_or_comment(value, "")].trim_matches(is_c_space);
                self.prev_name = name.to_owned();
                self.entry(name, value);
            }
        }
    }

    fn entry(&mut self, name: &str, value: &str) {
        let pair = (name.to_owned(), value.to_owned());
        match self.section.as_str() {
            "binds" => self.config.binds.push(pair),
            "aliases" => self.config.aliases.push(pair),
            _ => {}
        }
    }
}

fn is_c_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r')
}

/// The index of the first of `chars`, or of a `;` comment that follows
/// whitespace, or the length of `s` when neither occurs.
fn find_chars_or_comment(s: &str, chars: &str) -> usize {
    let mut was_space = false;
    for (i, c) in s.char_indices() {
        if chars.contains(c) || (was_space && c == ';') {
            return i;
        }
        was_space = is_c_space(c);
    }
    s.len()
}

/// Finds the config file the way imv does: the first readable path among
/// `$imv_config`, `$XDG_CONFIG_HOME/imv/config`, `$HOME/.config/imv/config`,
/// `$HOME/.imv_config`, `$HOME/.imv/config`, `/usr/local/etc/imv_config`,
/// and `/etc/imv_config`. `env` reads an environment variable and
/// `readable` reports whether a path can be opened for reading.
pub fn find_config_path(
    env: impl Fn(&str) -> Option<OsString>,
    readable: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    const CANDIDATES: [(Option<&str>, &str); 7] = [
        (Some("imv_config"), ""),
        (Some("XDG_CONFIG_HOME"), "/imv/config"),
        (Some("HOME"), "/.config/imv/config"),
        (Some("HOME"), "/.imv_config"),
        (Some("HOME"), "/.imv/config"),
        (None, "/usr/local/etc/imv_config"),
        (None, "/etc/imv_config"),
    ];
    CANDIDATES.iter().find_map(|&(var, suffix)| {
        // Like shell expansion in imv, an unset variable expands to nothing.
        let mut path = var.and_then(&env).unwrap_or_default();
        path.push(suffix);
        let path = PathBuf::from(path);
        (!path.as_os_str().is_empty() && readable(&path)).then_some(path)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn lookup(vars: &[(&str, &str)], files: &[&str]) -> Option<PathBuf> {
        let vars: HashMap<&str, &str> = vars.iter().copied().collect();
        find_config_path(
            |name| vars.get(name).map(OsString::from),
            |path| files.iter().any(|f| Path::new(f) == path),
        )
    }

    #[test]
    fn empty_config_has_imv_defaults() {
        let o = Config::parse("").options;
        let got = (
            o.width,
            o.height,
            o.loop_input,
            o.scaling_mode,
            o.initial_pan,
            o.overlay_text_color,
            o.overlay_background_alpha,
            o.overlay_font,
        );
        let want = (
            1280,
            720,
            true,
            ScalingMode::Full,
            PanFactor { x: 0.5, y: 0.5 },
            Rgb {
                r: 255,
                g: 255,
                b: 255,
            },
            0xc3,
            Font {
                name: "Monospace".to_owned(),
                size: 24,
            },
        );
        assert_eq!(got, want);
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    #[test]
    fn binds_are_kept_raw_and_trimmed_in_file_order() {
        let config = Config::parse("[binds]\n  q =  quit \n<Ctrl+r>=rotate by 90\n");
        assert_eq!(
            config.binds,
            pairs(&[("q", "quit"), ("<Ctrl+r>", "rotate by 90")])
        );
    }

    #[test]
    fn aliases_are_kept_in_file_order() {
        let config = Config::parse("[aliases]\nx = close\nn2 = next 2\n");
        assert_eq!(config.aliases, pairs(&[("x", "close"), ("n2", "next 2")]));
    }

    #[test]
    fn comment_lines_are_skipped() {
        let config = Config::parse("[binds]\n# q = quit\n  ; w = quit\n");
        assert_eq!(config.binds, []);
    }

    #[test]
    fn semicolon_after_whitespace_starts_an_inline_comment() {
        let config = Config::parse("[binds]\nx = close ; next\ny = close;next\n");
        assert_eq!(config.binds, pairs(&[("x", "close"), ("y", "close;next")]));
    }

    #[test]
    fn hash_inside_a_value_is_kept() {
        let config = Config::parse("[binds]\nx = exec echo # hi\n");
        assert_eq!(config.binds, pairs(&[("x", "exec echo # hi")]));
    }

    #[test]
    fn colon_separates_name_and_value() {
        let config = Config::parse("[binds]\nx: close\n");
        assert_eq!(config.binds, pairs(&[("x", "close")]));
    }

    #[test]
    fn first_separator_splits_name_from_value() {
        let config = Config::parse("[binds]\nx = exec a=b:c\n");
        assert_eq!(config.binds, pairs(&[("x", "exec a=b:c")]));
    }

    #[test]
    fn indented_line_repeats_previous_name_with_new_value() {
        let config = Config::parse("[binds]\nx = close\n  next ; comment\n");
        assert_eq!(config.binds, pairs(&[("x", "close"), ("x", "next")]));
    }

    #[test]
    fn indented_entry_after_section_header_is_a_new_entry() {
        let config = Config::parse("[binds]\n  x = close\n");
        assert_eq!(config.binds, pairs(&[("x", "close")]));
    }

    #[test]
    fn repeated_sections_accumulate() {
        let config = Config::parse("[binds]\nx = close\n[aliases]\na = b\n[binds]\ny = next\n");
        assert_eq!(config.binds, pairs(&[("x", "close"), ("y", "next")]));
    }

    #[test]
    fn crlf_line_endings_and_bom_are_accepted() {
        let config = Config::parse("\u{feff}[binds]\r\nx = close\r\n");
        assert_eq!(config.binds, pairs(&[("x", "close")]));
    }

    #[test]
    fn default_title_matches_imv() {
        assert_eq!(
            Options::default().title_text,
            "imv - [${imv_current_index}/${imv_file_count}] [${imv_width}x${imv_height}] \
             [${imv_scale}%] $imv_current_file [$imv_scaling_mode]"
        );
    }

    #[test]
    fn config_path_prefers_imv_config_variable() {
        let found = lookup(
            &[("imv_config", "/custom"), ("HOME", "/home/u")],
            &["/custom", "/home/u/.config/imv/config"],
        );
        assert_eq!(found, Some(PathBuf::from("/custom")));
    }

    #[test]
    fn config_path_skips_unreadable_candidates_in_imv_order() {
        let found = lookup(
            &[("imv_config", "/missing"), ("HOME", "/home/u")],
            &[
                "/home/u/.imv/config",
                "/home/u/.imv_config",
                "/etc/imv_config",
            ],
        );
        assert_eq!(found, Some(PathBuf::from("/home/u/.imv_config")));
    }

    #[test]
    fn config_path_uses_xdg_config_home_before_home() {
        let found = lookup(
            &[("XDG_CONFIG_HOME", "/xdg"), ("HOME", "/home/u")],
            &["/xdg/imv/config", "/home/u/.config/imv/config"],
        );
        assert_eq!(found, Some(PathBuf::from("/xdg/imv/config")));
    }

    #[test]
    fn config_path_expands_unset_variable_to_nothing() {
        let found = lookup(&[], &["/imv/config"]);
        assert_eq!(found, Some(PathBuf::from("/imv/config")));
    }

    #[test]
    fn config_path_falls_back_to_system_config() {
        let found = lookup(&[], &["/usr/local/etc/imv_config", "/etc/imv_config"]);
        assert_eq!(found, Some(PathBuf::from("/usr/local/etc/imv_config")));
    }

    #[test]
    fn config_path_is_none_without_readable_candidate() {
        assert_eq!(lookup(&[("HOME", "/home/u")], &[]), None);
    }
}
