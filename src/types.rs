//! Values parsed from the config file, the command line, and commands.

use std::fmt;
use std::str::FromStr;

use thiserror::Error;

/// A value in a config file, command argument, or CLI flag that does not parse.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid {kind}: '{value}'")]
pub struct ParseError {
    /// What was being parsed, such as "scaling mode".
    pub kind: &'static str,
    /// The rejected input.
    pub value: String,
}

impl ParseError {
    pub fn new(kind: &'static str, value: &str) -> Self {
        Self {
            kind,
            value: value.to_owned(),
        }
    }
}

/// How an image is sized to the window when it is shown or the view is reset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScalingMode {
    /// Show the image at its actual size.
    None,
    /// Scale the image down to fit the window, never up.
    Shrink,
    /// Scale the image up or down to fit the window.
    #[default]
    Full,
    /// Scale the image to fill the window, cropping the overflow.
    Crop,
}

impl ScalingMode {
    const CYCLE: [Self; 4] = [Self::None, Self::Shrink, Self::Full, Self::Crop];

    /// The mode after this one, wrapping around.
    pub fn next(self) -> Self {
        let i = Self::CYCLE.iter().position(|&m| m == self).unwrap_or(0);
        Self::CYCLE[(i + 1) % Self::CYCLE.len()]
    }

    /// The human-readable label exported as `$imvr_scaling_mode`.
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "actual size",
            Self::Shrink => "shrink to fit",
            Self::Full => "scale to fit",
            Self::Crop => "crop",
        }
    }
}

impl FromStr for ScalingMode {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "none" => Ok(Self::None),
            "shrink" => Ok(Self::Shrink),
            "full" => Ok(Self::Full),
            "crop" => Ok(Self::Crop),
            _ => Err(ParseError::new("scaling mode", s)),
        }
    }
}

/// The filter used when an image is drawn larger than its actual size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Upscaling {
    /// Bilinear filtering.
    #[default]
    Linear,
    /// Nearest-neighbour sampling, which keeps pixel edges sharp.
    NearestNeighbour,
}

impl Upscaling {
    /// The method after this one, wrapping around.
    pub fn next(self) -> Self {
        match self {
            Self::Linear => Self::NearestNeighbour,
            Self::NearestNeighbour => Self::Linear,
        }
    }
}

impl FromStr for Upscaling {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "linear" => Ok(Self::Linear),
            "nearest_neighbour" => Ok(Self::NearestNeighbour),
            _ => Err(ParseError::new("upscaling method", s)),
        }
    }
}

/// An opaque 24-bit color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl FromStr for Rgb {
    type Err = ParseError;

    /// Parses six hex digits, with an optional leading `#`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let hex = s.strip_prefix('#').unwrap_or(s);
        let n = parse_hex(hex, 6).ok_or_else(|| ParseError::new("hex color", s))?;
        Ok(Self {
            r: (n >> 16) as u8,
            g: (n >> 8) as u8,
            b: n as u8,
        })
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }
}

/// Parses two hex digits, with an optional leading `#`, as an alpha value.
pub fn parse_alpha(s: &str) -> Result<u8, ParseError> {
    let hex = s.strip_prefix('#').unwrap_or(s);
    parse_hex(hex, 2)
        .map(|n| n as u8)
        .ok_or_else(|| ParseError::new("hex alpha", s))
}

fn parse_hex(hex: &str, digits: usize) -> Option<u32> {
    if hex.len() != digits || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok()
}

/// Reads an optionally signed decimal integer after any leading whitespace
/// and returns it with the text that follows, or `None` when no digit
/// comes first. A value beyond the `i64` range saturates.
pub fn leading_int(s: &str) -> Option<(i64, &str)> {
    let s = s.trim_start();
    let sign = usize::from(s.starts_with(['+', '-']));
    let digits = s[sign..].bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let end = sign + digits;
    let saturated = if s.starts_with('-') {
        i64::MIN
    } else {
        i64::MAX
    };
    Some((s[..end].parse().unwrap_or(saturated), &s[end..]))
}

/// What is drawn behind the image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Background {
    Solid(Rgb),
    /// A chequerboard, which makes transparency visible.
    Checks,
}

impl Default for Background {
    fn default() -> Self {
        Self::Solid(Rgb::default())
    }
}

impl FromStr for Background {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s == "checks" {
            return Ok(Self::Checks);
        }
        Rgb::from_str(s).map(Self::Solid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaling_mode_parses_names() {
        let parsed: Vec<ScalingMode> = ["none", "shrink", "full", "crop"]
            .iter()
            .map(|s| ScalingMode::from_str(s).unwrap())
            .collect();
        assert_eq!(
            parsed,
            [
                ScalingMode::None,
                ScalingMode::Shrink,
                ScalingMode::Full,
                ScalingMode::Crop
            ]
        );
    }

    #[test]
    fn scaling_mode_rejects_unknown_name() {
        assert!(ScalingMode::from_str("fit").is_err());
    }

    #[test]
    fn scaling_mode_next_cycles_in_order() {
        assert_eq!(ScalingMode::Crop.next(), ScalingMode::None);
    }

    #[test]
    fn scaling_mode_label_matches_env_text() {
        assert_eq!(ScalingMode::Full.label(), "scale to fit");
    }

    #[test]
    fn upscaling_parses_and_cycles() {
        let method = Upscaling::from_str("nearest_neighbour").unwrap();
        assert_eq!(method.next(), Upscaling::Linear);
    }

    #[test]
    fn rgb_parses_six_hex_digits_with_optional_hash() {
        assert_eq!(
            Rgb::from_str("#1a2B3c").unwrap(),
            Rgb {
                r: 0x1a,
                g: 0x2b,
                b: 0x3c
            }
        );
    }

    #[test]
    fn rgb_rejects_wrong_length() {
        assert!(Rgb::from_str("fff").is_err());
    }

    #[test]
    fn alpha_parses_two_hex_digits() {
        assert_eq!(parse_alpha("c3").unwrap(), 0xc3);
    }

    #[test]
    fn leading_int_reads_a_signed_prefix_and_returns_the_rest() {
        assert_eq!(leading_int(" -12px 3"), Some((-12, "px 3")));
        assert_eq!(leading_int("+7"), Some((7, "")));
    }

    #[test]
    fn leading_int_needs_a_digit_first() {
        assert_eq!(leading_int("px12"), None);
        assert_eq!(leading_int("-"), None);
    }

    #[test]
    fn leading_int_saturates_out_of_range_values() {
        assert_eq!(leading_int("99999999999999999999"), Some((i64::MAX, "")));
        assert_eq!(leading_int("-99999999999999999999"), Some((i64::MIN, "")));
    }

    #[test]
    fn background_parses_checks_keyword() {
        assert_eq!(Background::from_str("checks").unwrap(), Background::Checks);
    }

    #[test]
    fn background_parses_hex_color() {
        assert_eq!(
            Background::from_str("ff0000").unwrap(),
            Background::Solid(Rgb { r: 255, g: 0, b: 0 })
        );
    }
}
