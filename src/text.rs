//! Font loading and text rasterization for the overlay.

use std::str::FromStr;

use crate::types::ParseError;

const DEFAULT_SIZE: u32 = 24;

/// A font family and point size, as the `overlay_font` option gives them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontSpec {
    /// A family name such as `DejaVu Sans Mono`, or a generic family such as
    /// `Monospace`.
    pub family: String,
    /// Size in points.
    pub size: u32,
}

impl FromStr for FontSpec {
    type Err = ParseError;

    /// Parses `family:size`, such as `Monospace:24`. Without `:size` the
    /// size is 24 points, as in imv.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (family, size) = match s.split_once(':') {
            Some((family, size)) => {
                let size = size.trim().parse().map_err(|_| ParseError {
                    kind: "font size",
                    value: s.to_owned(),
                })?;
                (family, size)
            }
            None => (s, DEFAULT_SIZE),
        };
        Ok(Self {
            family: family.to_owned(),
            size,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_spec_parses_family_and_size() {
        let spec: FontSpec = "DejaVu Sans Mono:14".parse().unwrap();
        assert_eq!(
            spec,
            FontSpec {
                family: "DejaVu Sans Mono".into(),
                size: 14
            }
        );
    }

    #[test]
    fn font_spec_without_size_defaults_to_24_points() {
        let spec: FontSpec = "Monospace".parse().unwrap();
        assert_eq!(spec.size, 24);
    }

    #[test]
    fn font_spec_rejects_non_numeric_size() {
        assert!("Monospace:big".parse::<FontSpec>().is_err());
    }
}
