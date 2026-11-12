//! The imv config file: lookup paths, options, aliases, and binds.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::{fs, io};

use thiserror::Error;

use crate::types::{Background, ParseError, Rgb, ScalingMode, Upscaling, parse_alpha, parse_bool};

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
        const STATUS: &str = "[${imvr_current_index}/${imvr_file_count}] \
             [${imvr_width}x${imvr_height}] [${imvr_scale}%] \
             $imvr_current_file [$imvr_scaling_mode]";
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
            title_text: format!("imvr - {STATUS}"),
            suppress_default_binds: false,
        }
    }
}

/// How imv reacts to a config [`Problem`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    /// imv logs it and starts normally.
    Warning,
    /// imv logs it, finishes reading the file, then refuses to start.
    Error,
}

/// Something wrong in a config file.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum Problem {
    /// An `[options]` name imv does not know.
    #[error("ignoring unknown option: {0}")]
    UnknownOption(String),
    /// An `[options]` value that does not parse; the option keeps its
    /// previous value.
    #[error("invalid value for {option}: {source}")]
    InvalidValue {
        /// The option name.
        option: String,
        /// Why the value was rejected.
        source: ParseError,
    },
    /// An entry before any section, or in a section other than
    /// `[options]`, `[aliases]`, or `[binds]`.
    #[error("'{name}' is in unknown section '[{section}]'")]
    OutsideSection {
        /// The section name, empty before the first header.
        section: String,
        /// The entry name.
        name: String,
    },
    /// A `[` header without a closing `]`.
    #[error("section header has no closing ']'")]
    UnclosedSection,
    /// A line that is neither a header, a comment, nor `name = value`.
    #[error("line has no '=' or ':'")]
    MissingSeparator,
}

/// A [`Problem`] and the 1-based line it is on.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("line {line}: {problem}")]
pub struct Diagnostic {
    /// The 1-based line number.
    pub line: usize,
    /// What is wrong.
    pub problem: Problem,
}

impl Diagnostic {
    /// Whether imv would still start with this problem in its config.
    pub fn severity(&self) -> Severity {
        match self.problem {
            Problem::UnknownOption(_) => Severity::Warning,
            _ => Severity::Error,
        }
    }
}

/// A parsed config file. Binds and aliases are kept as raw strings in
/// file order for the bind table and command layer to apply.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Config {
    /// Problems found while parsing, in file order. Parsing continues past
    /// each one, as imv does.
    pub diagnostics: Vec<Diagnostic>,
    /// The `[options]` settings.
    pub options: Options,
    /// `[aliases]` entries as (alias, command), in file order.
    pub aliases: Vec<(String, String)>,
    /// `[binds]` entries as (keys, commands), in file order. Apply them
    /// after the default binds, unless `options.suppress_default_binds`.
    pub binds: Vec<(String, String)>,
}

/// A config file that cannot be read.
#[derive(Debug, Error)]
#[error("unable to open config file: {}", path.display())]
pub struct LoadError {
    /// The path that failed.
    pub path: PathBuf,
    /// Why it failed.
    pub source: io::Error,
}

impl Config {
    /// Reads and parses the config file at `path`. Bytes that are not
    /// UTF-8 become U+FFFD.
    pub fn load(path: &Path) -> Result<Self, LoadError> {
        let bytes = fs::read(path).map_err(|source| LoadError {
            path: path.to_owned(),
            source,
        })?;
        Ok(Self::parse(&String::from_utf8_lossy(&bytes)))
    }

    /// Parses config text with imv's ini dialect (inih defaults): `;` and
    /// `#` start comment lines, ` ;` starts an inline comment, `=` or `:`
    /// separates name and value, and an indented line continues the
    /// previous entry with a new value.
    pub fn parse(text: &str) -> Self {
        let mut parser = Parser::default();
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        for (index, line) in text.split('\n').enumerate() {
            if let Err(problem) = parser.line(line) {
                parser.config.diagnostics.push(Diagnostic {
                    line: index + 1,
                    problem,
                });
            }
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
    fn line(&mut self, raw: &str) -> Result<(), Problem> {
        let start = raw.trim_start_matches(is_c_space);
        let indented = start.len() < raw.len();
        let start = start.trim_end_matches(is_c_space);
        if start.is_empty() || start.starts_with([';', '#']) {
            Ok(())
        } else if indented && !self.prev_name.is_empty() {
            let value = start[..find_chars_or_comment(start, "")].trim_end_matches(is_c_space);
            let name = std::mem::take(&mut self.prev_name);
            let result = self.entry(&name, value);
            self.prev_name = name;
            result
        } else if let Some(header) = start.strip_prefix('[') {
            let end = find_chars_or_comment(header, "]");
            if !header[end..].starts_with(']') {
                return Err(Problem::UnclosedSection);
            }
            self.section = header[..end].to_owned();
            self.prev_name.clear();
            Ok(())
        } else {
            let end = find_chars_or_comment(start, "=:");
            if !start[end..].starts_with(['=', ':']) {
                return Err(Problem::MissingSeparator);
            }
            let name = start[..end].trim_end_matches(is_c_space);
            let value = &start[end + 1..];
            let value = value[..find_chars_or_comment(value, "")].trim_matches(is_c_space);
            self.prev_name = name.to_owned();
            self.entry(name, value)
        }
    }

    fn entry(&mut self, name: &str, value: &str) -> Result<(), Problem> {
        let pair = (name.to_owned(), value.to_owned());
        match self.section.as_str() {
            "binds" => self.config.binds.push(pair),
            "aliases" => self.config.aliases.push(pair),
            "options" if name == "suppress_default_binds" => {
                if parse_bool(value) {
                    self.config.options.suppress_default_binds = true;
                    // imv clears the bind table here, which drops binds
                    // read earlier in the file too.
                    self.config.binds.clear();
                }
            }
            "options" => self.config.options.set(name, value)?,
            section => {
                return Err(Problem::OutsideSection {
                    section: section.to_owned(),
                    name: name.to_owned(),
                });
            }
        }
        Ok(())
    }
}

impl Options {
    fn set(&mut self, name: &str, value: &str) -> Result<(), Problem> {
        let invalid = |source| Problem::InvalidValue {
            option: name.to_owned(),
            source,
        };
        match name {
            "fullscreen" => self.fullscreen = parse_bool(value),
            "width" => self.width = leading_int(value).0,
            "height" => self.height = leading_int(value).0,
            "overlay" => self.overlay = parse_bool(value),
            "upscaling_method" => self.upscaling_method = value.parse().map_err(invalid)?,
            "recursive" => self.recursive = parse_bool(value),
            "loop_input" => self.loop_input = parse_bool(value),
            "list_files_at_exit" => self.list_files_at_exit = parse_bool(value),
            "scaling_mode" => self.scaling_mode = value.parse().map_err(invalid)?,
            "initial_pan" => {
                let (x, rest) = leading_int(value);
                let (y, _) = leading_int(rest);
                self.initial_pan = PanFactor {
                    x: f64::from(x) / 100.0,
                    y: f64::from(y) / 100.0,
                };
            }
            "background" => self.background = value.parse().map_err(invalid)?,
            "slideshow_duration" => self.slideshow_duration = leading_float(value),
            "overlay_text_color" => self.overlay_text_color = value.parse().map_err(invalid)?,
            "overlay_text_alpha" => {
                self.overlay_text_alpha = parse_alpha(value).map_err(invalid)?
            }
            "overlay_background_color" => {
                self.overlay_background_color = value.parse().map_err(invalid)?;
            }
            "overlay_background_alpha" => {
                self.overlay_background_alpha = parse_alpha(value).map_err(invalid)?;
            }
            "overlay_position_bottom" => self.overlay_position_bottom = parse_bool(value),
            "overlay_font" => {
                self.overlay_font = match value.split_once(':') {
                    Some((name, size)) => Font {
                        name: name.to_owned(),
                        size: leading_int(size).0,
                    },
                    None => Font {
                        name: value.to_owned(),
                        size: 24,
                    },
                };
            }
            "overlay_text" => self.overlay_text = value.to_owned(),
            "title_text" => self.title_text = value.to_owned(),
            _ => return Err(Problem::UnknownOption(name.to_owned())),
        }
        Ok(())
    }
}

/// Reads a leading base-10 integer the way C `strtol` does, returning it
/// and the text after it, or 0 and the whole input when there is none.
fn leading_int(s: &str) -> (i32, &str) {
    let t = s.trim_start_matches(is_c_space);
    let sign = usize::from(t.starts_with(['+', '-']));
    let digits = t[sign..].bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return (0, s);
    }
    let end = sign + digits;
    let saturated = if t.starts_with('-') {
        i32::MIN
    } else {
        i32::MAX
    };
    (t[..end].parse().unwrap_or(saturated), &t[end..])
}

/// Reads a leading decimal number the way C `strtod` does, or 0.
fn leading_float(s: &str) -> f64 {
    let t = s.trim_start_matches(is_c_space);
    (1..=t.len())
        .rev()
        .filter(|&end| t.is_char_boundary(end))
        .find_map(|end| t[..end].parse().ok())
        .unwrap_or(0.0)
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
/// `$imvr_config`, `$XDG_CONFIG_HOME/imvr/config`, `$HOME/.config/imvr/config`,
/// `$HOME/.imvr_config`, `$HOME/.imvr/config`, `/usr/local/etc/imvr_config`,
/// and `/etc/imvr_config`. `env` reads an environment variable and
/// `readable` reports whether a path can be opened for reading.
pub fn find_config_path(
    env: impl Fn(&str) -> Option<OsString>,
    readable: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    const CANDIDATES: [(Option<&str>, &str); 7] = [
        (Some("imvr_config"), ""),
        (Some("XDG_CONFIG_HOME"), "/imvr/config"),
        (Some("HOME"), "/.config/imvr/config"),
        (Some("HOME"), "/.imvr_config"),
        (Some("HOME"), "/.imvr/config"),
        (None, "/usr/local/etc/imvr_config"),
        (None, "/etc/imvr_config"),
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

    fn options(body: &str) -> Options {
        Config::parse(&format!("[options]\n{body}")).options
    }

    #[test]
    fn boolean_options_use_imv_truthy_words() {
        let o = options(
            "fullscreen = yes\noverlay = on\nrecursive = 1\nloop_input = no\n\
             list_files_at_exit = true\noverlay_position_bottom = TRUE\n",
        );
        let got = (
            o.fullscreen,
            o.overlay,
            o.recursive,
            o.loop_input,
            o.list_files_at_exit,
            o.overlay_position_bottom,
        );
        assert_eq!(got, (true, true, true, false, true, false));
    }

    #[test]
    fn enum_options_parse_imv_names() {
        let o = options("scaling_mode = crop\nupscaling_method = nearest_neighbour\n");
        assert_eq!(
            (o.scaling_mode, o.upscaling_method),
            (ScalingMode::Crop, Upscaling::NearestNeighbour)
        );
    }

    #[test]
    fn color_options_parse_hex() {
        let o = options(
            "background = checks\noverlay_text_color = #102030\noverlay_text_alpha = 80\n\
             overlay_background_color = 0a0b0c\noverlay_background_alpha = #ff\n",
        );
        let got = (
            o.background,
            o.overlay_text_color,
            o.overlay_text_alpha,
            o.overlay_background_color,
            o.overlay_background_alpha,
        );
        let want = (
            Background::Checks,
            Rgb {
                r: 0x10,
                g: 0x20,
                b: 0x30,
            },
            0x80,
            Rgb {
                r: 0x0a,
                g: 0x0b,
                b: 0x0c,
            },
            0xff,
        );
        assert_eq!(got, want);
    }

    #[test]
    fn text_options_are_kept_verbatim() {
        let o = options("overlay_text = $imvr_current_file\ntitle_text = imv: $(date)\n");
        assert_eq!(
            (o.overlay_text.as_str(), o.title_text.as_str()),
            ("$imvr_current_file", "imv: $(date)")
        );
    }

    #[test]
    fn size_options_read_a_leading_integer() {
        let o = options("width = 800px\nheight = abc\n");
        assert_eq!((o.width, o.height), (800, 0));
    }

    #[test]
    fn initial_pan_reads_two_percentages() {
        let o = options("initial_pan = 0 100\n");
        assert_eq!(o.initial_pan, PanFactor { x: 0.0, y: 1.0 });
    }

    #[test]
    fn initial_pan_with_one_value_sets_y_to_zero() {
        let o = options("initial_pan = 25\n");
        assert_eq!(o.initial_pan, PanFactor { x: 0.25, y: 0.0 });
    }

    #[test]
    fn slideshow_duration_reads_a_leading_decimal() {
        let o = options("slideshow_duration = 2.5s\n");
        assert_eq!(o.slideshow_duration, 2.5);
    }

    #[test]
    fn slideshow_duration_without_number_is_zero() {
        let o = options("slideshow_duration = 3\nslideshow_duration = fast\n");
        assert_eq!(o.slideshow_duration, 0.0);
    }

    #[test]
    fn overlay_font_splits_name_and_size() {
        let o = options("overlay_font = DejaVu Sans Mono:14\n");
        assert_eq!(
            o.overlay_font,
            Font {
                name: "DejaVu Sans Mono".to_owned(),
                size: 14
            }
        );
    }

    #[test]
    fn overlay_font_without_size_uses_24() {
        let o = options("overlay_font = Mono:10\noverlay_font = Sans\n");
        assert_eq!(
            o.overlay_font,
            Font {
                name: "Sans".to_owned(),
                size: 24
            }
        );
    }

    #[test]
    fn unknown_option_is_a_warning() {
        let config = Config::parse("[options]\nrecursively = true\n");
        assert_eq!(
            config.diagnostics,
            [Diagnostic {
                line: 2,
                problem: Problem::UnknownOption("recursively".to_owned()),
            }]
        );
    }

    #[test]
    fn unknown_option_has_warning_severity() {
        let config = Config::parse("[options]\nfoo = 1\n");
        assert_eq!(config.diagnostics[0].severity(), Severity::Warning);
    }

    #[test]
    fn invalid_value_is_an_error_and_keeps_the_previous_value() {
        let config = Config::parse("[options]\nscaling_mode = shrink\n\nscaling_mode = fit\n");
        let problem = Problem::InvalidValue {
            option: "scaling_mode".to_owned(),
            source: ParseError {
                kind: "scaling mode",
                value: "fit".to_owned(),
            },
        };
        assert_eq!(
            (config.options.scaling_mode, config.diagnostics),
            (ScalingMode::Shrink, vec![Diagnostic { line: 4, problem }])
        );
    }

    #[test]
    fn invalid_value_has_error_severity() {
        let config = Config::parse("[options]\nbackground = red\n");
        assert_eq!(config.diagnostics[0].severity(), Severity::Error);
    }

    #[test]
    fn entry_outside_known_sections_is_an_error() {
        let config = Config::parse("q = quit\n[keys]\nw = quit\n");
        let lines: Vec<_> = config.diagnostics.iter().map(|d| d.line).collect();
        assert_eq!(
            (lines, config.diagnostics[1].problem.clone()),
            (
                vec![1, 3],
                Problem::OutsideSection {
                    section: "keys".to_owned(),
                    name: "w".to_owned()
                }
            )
        );
    }

    #[test]
    fn unclosed_section_header_is_an_error() {
        let config = Config::parse("[binds\n");
        assert_eq!(config.diagnostics[0].problem, Problem::UnclosedSection);
    }

    #[test]
    fn line_without_separator_is_an_error() {
        let config = Config::parse("[binds]\nquit\n");
        assert_eq!(config.diagnostics[0].problem, Problem::MissingSeparator);
    }

    #[test]
    fn suppress_default_binds_drops_binds_read_before_it() {
        let config = Config::parse(
            "[binds]\nx = close\n[options]\nsuppress_default_binds = true\n[binds]\ny = next\n",
        );
        assert_eq!(
            (config.options.suppress_default_binds, config.binds),
            (true, pairs(&[("y", "next")]))
        );
    }

    #[test]
    fn false_suppress_default_binds_does_not_undo_true() {
        let config = Config::parse(
            "[binds]\nx = close\n[options]\nsuppress_default_binds = true\n\
             suppress_default_binds = false\n",
        );
        assert!(config.options.suppress_default_binds);
    }

    #[test]
    fn load_parses_the_file_at_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config");
        std::fs::write(&path, b"[binds]\nx = close \xff\n").unwrap();
        let config = Config::load(&path).unwrap();
        assert_eq!(config.binds, pairs(&[("x", "close \u{fffd}")]));
    }

    #[test]
    fn load_reports_unreadable_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing");
        assert_eq!(Config::load(&path).unwrap_err().path, path);
    }

    #[test]
    fn user_config_parses_without_diagnostics() {
        let config = Config::parse(include_str!("../tests/fixtures/user_config"));
        assert_eq!(config.diagnostics, []);
    }

    #[test]
    fn user_config_binds_load_into_an_empty_table() {
        let config = Config::parse(include_str!("../tests/fixtures/user_config"));
        let mut binds = crate::keys::Binds::new();
        for (keys, commands) in &config.binds {
            let keys: crate::keys::KeySequence = keys.parse().unwrap();
            binds.bind(&keys, commands).unwrap();
        }
        assert_eq!(
            (config.options.suppress_default_binds, config.binds.len()),
            (true, 25)
        );
    }

    #[test]
    fn default_title_matches_imv() {
        assert_eq!(
            Options::default().title_text,
            "imvr - [${imvr_current_index}/${imvr_file_count}] [${imvr_width}x${imvr_height}] \
             [${imvr_scale}%] $imvr_current_file [$imvr_scaling_mode]"
        );
    }

    #[test]
    fn config_path_prefers_imv_config_variable() {
        let found = lookup(
            &[("imvr_config", "/custom"), ("HOME", "/home/u")],
            &["/custom", "/home/u/.config/imvr/config"],
        );
        assert_eq!(found, Some(PathBuf::from("/custom")));
    }

    #[test]
    fn config_path_skips_unreadable_candidates_in_imv_order() {
        let found = lookup(
            &[("imvr_config", "/missing"), ("HOME", "/home/u")],
            &[
                "/home/u/.imvr/config",
                "/home/u/.imvr_config",
                "/etc/imvr_config",
            ],
        );
        assert_eq!(found, Some(PathBuf::from("/home/u/.imvr_config")));
    }

    #[test]
    fn config_path_uses_xdg_config_home_before_home() {
        let found = lookup(
            &[("XDG_CONFIG_HOME", "/xdg"), ("HOME", "/home/u")],
            &["/xdg/imvr/config", "/home/u/.config/imvr/config"],
        );
        assert_eq!(found, Some(PathBuf::from("/xdg/imvr/config")));
    }

    #[test]
    fn config_path_expands_unset_variable_to_nothing() {
        let found = lookup(&[], &["/imvr/config"]);
        assert_eq!(found, Some(PathBuf::from("/imvr/config")));
    }

    #[test]
    fn config_path_falls_back_to_system_config() {
        let found = lookup(&[], &["/usr/local/etc/imvr_config", "/etc/imvr_config"]);
        assert_eq!(found, Some(PathBuf::from("/usr/local/etc/imvr_config")));
    }

    #[test]
    fn config_path_is_none_without_readable_candidate() {
        assert_eq!(lookup(&[("HOME", "/home/u")], &[]), None);
    }
}
