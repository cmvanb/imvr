//! Font loading and text rasterization for the overlay and command console.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::str::FromStr;

use ab_glyph::{Font as _, FontVec, PxScale, ScaleFont, point};
use fontdb::{Database, FaceInfo, Family, ID, Query, Style, Weight};
use thiserror::Error;

use crate::render::Canvas;
use crate::types::{ParseError, Rgb};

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

impl Default for FontSpec {
    fn default() -> Self {
        Self {
            family: "Monospace".to_owned(),
            size: DEFAULT_SIZE,
        }
    }
}

impl FromStr for FontSpec {
    type Err = ParseError;

    /// Parses `family:size`, such as `Monospace:24`. Without `:size` the
    /// size is 24 points.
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

/// Where the overlay sits in the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OverlayPosition {
    #[default]
    Top,
    /// Along the bottom edge, as `overlay_position_bottom` asks.
    Bottom,
}

/// The overlay's text and look, from the `overlay_*` options.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Overlay<'a> {
    /// Already expanded text; `\n` starts a new line.
    pub text: &'a str,
    /// Which window edge the box sits on.
    pub position: OverlayPosition,
    /// `overlay_text_color`.
    pub text_color: Rgb,
    /// `overlay_text_alpha`, 255 for opaque.
    pub text_alpha: u8,
    /// `overlay_background_color`.
    pub background_color: Rgb,
    /// `overlay_background_alpha`, 255 for opaque.
    pub background_alpha: u8,
}

/// Draws the overlay: a box across the window at the top or bottom, holding
/// `overlay.text`. `ui_scale` is the output's integer scale factor.
pub fn draw_overlay(canvas: &mut Canvas, font: &Font, overlay: &Overlay, ui_scale: u32) {
    let face = font.at_scale(ui_scale);
    let lines: Vec<&str> = overlay.text.lines().collect();
    let y = draw_bar(
        canvas,
        &face,
        ui_scale,
        lines.len().max(1),
        overlay.position,
        overlay.background_color,
        overlay.background_alpha,
    );
    for (i, line) in lines.iter().enumerate() {
        let top = y + (i * face.line_height) as i64;
        face.draw_line(
            canvas,
            0.0,
            top,
            line,
            overlay.text_color,
            overlay.text_alpha,
        );
    }
}

/// Draws the `:` command console: a bar along the bottom of the window
/// showing `:` and `input`, with a block cursor before byte `cursor`.
pub fn draw_console(canvas: &mut Canvas, font: &Font, input: &str, cursor: usize, ui_scale: u32) {
    let face = font.at_scale(ui_scale);
    let black = Rgb::default();
    let white = Rgb {
        r: 255,
        g: 255,
        b: 255,
    };
    let top = draw_bar(
        canvas,
        &face,
        ui_scale,
        1,
        OverlayPosition::Bottom,
        black,
        191,
    );

    let cursor = (0..=cursor.min(input.len()))
        .rev()
        .find(|&i| input.is_char_boundary(i))
        .unwrap_or(0);
    let (before, after) = input.split_at(cursor);
    let mut x = face.draw_line(canvas, 0.0, top, ":", white, 255);
    x += face.draw_line(canvas, x, top, before, white, 255);
    let cell = face.advance(CURSOR);
    canvas.blend_rect(
        x.round() as i64,
        top,
        cell.round() as i64,
        face.line_height as i64,
        white,
        128,
    );
    face.draw_line(canvas, x, top, after, white, 255);
}

/// Blends a bar across the window at `edge`, tall enough for `lines` lines
/// of `face` and the padding below them, and returns the top of its first
/// line.
fn draw_bar(
    canvas: &mut Canvas,
    face: &Face,
    ui_scale: u32,
    lines: usize,
    edge: OverlayPosition,
    color: Rgb,
    alpha: u8,
) -> i64 {
    let height = (face.line_height * lines) as i64 + i64::from(PADDING * ui_scale);
    let top = match edge {
        OverlayPosition::Top => 0,
        OverlayPosition::Bottom => i64::from(canvas.height()) - height,
    };
    canvas.blend_rect(0, top, i64::from(canvas.width()), height, color, alpha);
    top
}

/// The block character drawn as the console cursor.
const CURSOR: char = '\u{2588}';

/// Space below the text of a bar, in pixels at scale 1.
const PADDING: u32 = 5;

/// A font that cannot be loaded.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FontError {
    /// Neither fontconfig nor a scan of the font directories yielded a
    /// readable font.
    #[error("no usable fonts are installed")]
    NoFonts,
}

/// A loaded system font at the point size the overlay and console use.
pub struct Font {
    font: FontVec,
    size: u32,
}

impl Font {
    /// Loads the installed font that best matches `spec`. Generic families
    /// such as `Monospace` resolve as fontconfig configures them; when
    /// nothing matches, any installed font is used. This runs `fc-match` and
    /// reads font files, so load once and reuse the font.
    pub fn load(spec: &FontSpec) -> Result<Self, FontError> {
        let font = fontconfig_match(&spec.family)
            .and_then(|(path, index)| load_file(&path, index))
            .or_else(|| load_installed(&spec.family))
            .ok_or(FontError::NoFonts)?;
        Ok(Self {
            font,
            size: spec.size,
        })
    }

    /// This font sized for an output with integer scale `ui_scale`.
    fn at_scale(&self, ui_scale: u32) -> Face<'_> {
        let points = (self.size * ui_scale) as f32;
        let scale = self
            .font
            .pt_to_px_scale(points)
            .unwrap_or(PxScale::from(points * 96.0 / 72.0));
        let scaled = self.font.as_scaled(scale);
        Face {
            font: &self.font,
            scale,
            ascent: scaled.ascent(),
            line_height: (scaled.ascent() - scaled.descent()).ceil() as usize,
        }
    }
}

/// The font file and face index fontconfig picks for `family`, or `None`
/// when `fc-match` is missing, fails, or prints no usable answer.
fn fontconfig_match(family: &str) -> Option<(PathBuf, u32)> {
    let mut pattern = String::new();
    for c in family.chars() {
        if matches!(c, '\\' | '-' | ':' | ',') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    let output = Command::new("fc-match")
        .args(["--format=%{file}\n%{index}", "--", &pattern])
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    let text = String::from_utf8(output.stdout).ok()?;
    let (file, index) = text.split_once('\n')?;
    Some((PathBuf::from(file), index.trim().parse().ok()?))
}

fn load_file(path: &Path, index: u32) -> Option<FontVec> {
    let mut db = Database::new();
    db.load_font_file(path).ok()?;
    let id = db.faces().find(|face| face.index == index)?.id;
    face_font(&db, id)
}

/// Scans the installed fonts for the best match to `family`.
fn load_installed(family: &str) -> Option<FontVec> {
    let mut db = Database::new();
    db.load_system_fonts();
    let mut candidates = find_faces(&db, family);
    candidates.find_map(|id| face_font(&db, id))
}

fn face_font(db: &Database, id: ID) -> Option<FontVec> {
    db.with_face_data(id, |data, index| {
        FontVec::try_from_vec_and_index(data.to_vec(), index).ok()
    })
    .flatten()
}

/// A font at one pixel size.
struct Face<'a> {
    font: &'a FontVec,
    scale: PxScale,
    ascent: f32,
    line_height: usize,
}

impl Face<'_> {
    /// Advance width of `c` in pixels.
    fn advance(&self, c: char) -> f32 {
        let scaled = self.font.as_scaled(self.scale);
        scaled.h_advance(scaled.glyph_id(c))
    }

    /// Draws one line of `text` with its top-left corner at `x`, `top` and
    /// returns its advance width.
    fn draw_line(
        &self,
        canvas: &mut Canvas,
        x: f32,
        top: i64,
        text: &str,
        color: Rgb,
        alpha: u8,
    ) -> f32 {
        let scaled = self.font.as_scaled(self.scale);
        let baseline = top as f32 + self.ascent;
        let alpha = f32::from(alpha) / 255.0;
        let mut pen = x;
        let mut previous = None;
        for c in text.chars().filter(|c| !c.is_control()) {
            let id = scaled.glyph_id(c);
            if let Some(previous) = previous {
                pen += scaled.kern(previous, id);
            }
            let glyph = id.with_scale_and_position(self.scale, point(pen, baseline));
            if let Some(outline) = self.font.outline_glyph(glyph) {
                let bounds = outline.px_bounds();
                outline.draw(|gx, gy, coverage| {
                    canvas.blend_pixel(
                        bounds.min.x as i64 + i64::from(gx),
                        bounds.min.y as i64 + i64::from(gy),
                        color,
                        coverage.min(1.0) * alpha,
                    );
                });
            }
            pen += scaled.h_advance(id);
            previous = Some(id);
        }
        pen - x
    }
}

/// Faces to try for `family`, best first: the family itself matched without
/// regard to case, then the generic family as fontconfig resolves it, then
/// every installed face, preferring regular upright faces that are
/// monospaced exactly when a monospace family was asked for.
fn find_faces<'a>(db: &'a Database, family: &str) -> impl Iterator<Item = ID> + 'a {
    let generic = generic_family(family);
    let want_mono = matches!(generic, Some(Family::Monospace));
    let named = db
        .faces()
        .flat_map(|face| &face.families)
        .find(|(name, _)| name.eq_ignore_ascii_case(family))
        .map(|(name, _)| name.as_str());
    let query = move |family: Family| {
        db.query(&Query {
            families: &[family],
            ..Query::default()
        })
    };
    let preferred = named
        .and_then(|name| query(Family::Name(name)))
        .or_else(|| generic.and_then(query));
    let mut rest: Vec<&FaceInfo> = db.faces().collect();
    rest.sort_by_key(|face| {
        (
            face.monospaced != want_mono,
            face.style != Style::Normal,
            face.weight.0.abs_diff(Weight::NORMAL.0),
        )
    });
    preferred
        .into_iter()
        .chain(rest.into_iter().map(|face| face.id))
}

/// The CSS generic family that a fontconfig-style name such as `Monospace`
/// or `sans` stands for.
fn generic_family(name: &str) -> Option<Family<'static>> {
    match name.to_ascii_lowercase().as_str() {
        "monospace" | "mono" => Some(Family::Monospace),
        "sans-serif" | "sans serif" | "sans" => Some(Family::SansSerif),
        "serif" => Some(Family::Serif),
        "cursive" => Some(Family::Cursive),
        "fantasy" => Some(Family::Fantasy),
        _ => None,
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

    fn load(family: &str) -> Font {
        Font::load(&FontSpec {
            family: family.into(),
            ..FontSpec::default()
        })
        .unwrap()
    }

    fn advance(font: &Font, ui_scale: u32, c: char) -> f32 {
        font.at_scale(ui_scale).advance(c)
    }

    fn line_height(font: &Font, ui_scale: u32) -> usize {
        font.at_scale(ui_scale).line_height
    }

    #[test]
    fn generic_monospace_family_loads_a_monospaced_font() {
        let font = load("monospace");
        assert_eq!(advance(&font, 1, 'i'), advance(&font, 1, 'M'));
    }

    #[test]
    fn unknown_family_still_loads_a_font() {
        let font = load("No Such Family 7f3a");
        assert!(advance(&font, 1, 'M') > 0.0);
    }

    const WHITE: Rgb = Rgb {
        r: 255,
        g: 255,
        b: 255,
    };
    const NAVY: Rgb = Rgb {
        r: 10,
        g: 20,
        b: 30,
    };

    fn overlay(text: &str, position: OverlayPosition) -> Overlay<'_> {
        Overlay {
            text,
            position,
            text_color: WHITE,
            text_alpha: 255,
            background_color: NAVY,
            background_alpha: 255,
        }
    }

    /// Draws with `paint` on a white 200x100 frame and returns its rows.
    fn paint(paint: impl FnOnce(&mut Canvas)) -> Vec<Vec<Rgb>> {
        let mut buf = vec![255u8; 200 * 100 * 4];
        let mut canvas = Canvas::new(&mut buf, 200, 100, 800).unwrap();
        paint(&mut canvas);
        (0..100)
            .map(|y| (0..200).map(|x| canvas.pixel(x, y)).collect())
            .collect()
    }

    fn column(frame: &[Vec<Rgb>], x: usize) -> Vec<Rgb> {
        frame.iter().map(|row| row[x]).collect()
    }

    /// Colors of the right-most column, where short text never reaches.
    fn right_edge(frame: &[Vec<Rgb>]) -> Vec<Rgb> {
        column(frame, 199)
    }

    #[test]
    fn overlay_box_spans_width_at_top_with_padding_below_text() {
        let font = load("monospace");
        let frame = paint(|c| draw_overlay(c, &font, &overlay("a", OverlayPosition::Top), 1));
        let box_height = line_height(&font, 1) + 5;
        let mut expected = vec![NAVY; box_height];
        expected.resize(100, WHITE);
        assert_eq!(right_edge(&frame), expected);
    }

    #[test]
    fn overlay_at_bottom_reaches_window_bottom() {
        let font = load("monospace");
        let frame = paint(|c| draw_overlay(c, &font, &overlay("a", OverlayPosition::Bottom), 1));
        let box_height = line_height(&font, 1) + 5;
        let mut expected = vec![WHITE; 100 - box_height];
        expected.resize(100, NAVY);
        assert_eq!(right_edge(&frame), expected);
    }

    #[test]
    fn overlay_background_alpha_blends_over_frame() {
        let font = load("monospace");
        let mut look = overlay("a", OverlayPosition::Top);
        look.background_color = Rgb::default();
        look.background_alpha = 195;
        let frame = paint(|c| draw_overlay(c, &font, &look, 1));
        assert_eq!(
            frame[0][199],
            Rgb {
                r: 60,
                g: 60,
                b: 60
            }
        );
    }

    #[test]
    fn overlay_box_grows_by_a_line_per_text_line() {
        let font = load("monospace");
        let frame = paint(|c| draw_overlay(c, &font, &overlay("a\nb", OverlayPosition::Top), 1));
        let navy_rows = right_edge(&frame).iter().filter(|&&p| p == NAVY).count();
        assert_eq!(navy_rows, 2 * line_height(&font, 1) + 5);
    }

    #[test]
    fn overlay_padding_and_text_follow_ui_scale() {
        let font = load("monospace");
        let frame = paint(|c| draw_overlay(c, &font, &overlay("a", OverlayPosition::Top), 2));
        let navy_rows = right_edge(&frame).iter().filter(|&&p| p == NAVY).count();
        assert_eq!(navy_rows, line_height(&font, 2) + 10);
    }

    /// The brightest red channel in the box, which only text can raise.
    fn brightest(frame: &[Vec<Rgb>], rows: std::ops::Range<usize>) -> u8 {
        frame[rows].iter().flatten().map(|p| p.r).max().unwrap()
    }

    #[test]
    fn overlay_text_is_drawn_in_text_color() {
        let font = load("monospace");
        let mut look = overlay("MW", OverlayPosition::Top);
        look.background_color = Rgb::default();
        let frame = paint(|c| draw_overlay(c, &font, &look, 1));
        assert_eq!(brightest(&frame, 0..line_height(&font, 1)), 255);
    }

    #[test]
    fn overlay_text_alpha_fades_text() {
        let font = load("monospace");
        let mut look = overlay("MW", OverlayPosition::Top);
        look.background_color = Rgb::default();
        look.text_alpha = 128;
        let frame = paint(|c| draw_overlay(c, &font, &look, 1));
        assert_eq!(brightest(&frame, 0..line_height(&font, 1)), 128);
    }

    #[test]
    fn second_overlay_line_is_drawn_below_the_first() {
        let font = load("monospace");
        let mut look = overlay("\nMW", OverlayPosition::Top);
        look.background_color = Rgb::default();
        let frame = paint(|c| draw_overlay(c, &font, &look, 1));
        let lh = line_height(&font, 1);
        let lines = [brightest(&frame, 0..lh), brightest(&frame, lh..2 * lh)];
        assert_eq!(lines, [0, 255]);
    }

    const BAR: Rgb = Rgb {
        r: 64,
        g: 64,
        b: 64,
    };

    #[test]
    fn console_bar_spans_width_at_bottom_with_padding_below_text() {
        let font = load("monospace");
        let frame = paint(|c| draw_console(c, &font, "", 0, 1));
        let mut expected = vec![WHITE; 100 - line_height(&font, 1) - 5];
        expected.resize(100, BAR);
        assert_eq!(right_edge(&frame), expected);
    }

    #[test]
    fn console_line_fits_inside_the_bar() {
        let font = load("monospace");
        let frame = paint(|c| draw_console(c, &font, "", 0, 1));
        let cursor_middle = advance(&font, 1, ':') + advance(&font, 1, CURSOR) / 2.0;
        let cursor = Rgb {
            r: 160,
            g: 160,
            b: 160,
        };
        let mut expected = vec![WHITE; 100 - line_height(&font, 1) - 5];
        expected.resize(100 - 5, cursor);
        expected.resize(100, BAR);
        assert_eq!(column(&frame, cursor_middle as usize), expected);
    }

    #[test]
    fn console_cursor_is_half_white_after_text_before_it() {
        let font = load("monospace");
        let frame = paint(|c| draw_console(c, &font, "aa", 1, 1));
        let cell = advance(&font, 1, 'a');
        let cursor_x = advance(&font, 1, ':') + cell;
        // Above the x-height, where `a` leaves the bar bare.
        let top_of_line = 100 - line_height(&font, 1) - 5 + 1;
        let probe = |x: f32| frame[top_of_line][(x + cell / 2.0) as usize].r;
        assert_eq!([probe(cursor_x - cell), probe(cursor_x)], [64, 160]);
    }
}
