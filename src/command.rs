//! Command-line parsing for imv commands, aliases, and command lists.

use std::str::FromStr;

use thiserror::Error;

use crate::types::{Background, ParseError, ScalingMode, Upscaling};

/// Splits a command list on each `;` outside quotes, as imv does for bind
/// values. Pieces keep their raw text, quotes and surrounding spaces
/// included. A trailing `;` adds no empty piece.
pub fn split_commands(list: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut single = false;
    let mut double = false;
    let mut start = 0;
    let mut chars = list.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' if !single => double = !double,
            '\'' if !double => single = !single,
            // imv skips any escaped character, even inside single quotes.
            '\\' => {
                chars.next();
            }
            ';' if !single && !double => {
                pieces.push(&list[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if start < list.len() {
        pieces.push(&list[start..]);
    }
    pieces
}

/// Splits one command into its name and arguments on unquoted blanks,
/// removing quotes and backslash escapes as a POSIX shell does.
pub fn tokenize(command: &str) -> Result<Vec<String>, CommandError> {
    Ok(scan(command)?.into_iter().map(|t| t.text).collect())
}

struct Token {
    text: String,
    /// Byte offset of the token's first raw character in the command.
    start: usize,
}

fn scan(command: &str) -> Result<Vec<Token>, CommandError> {
    let unterminated = || CommandError::UnterminatedQuote(command.to_owned());
    let mut tokens = Vec::new();
    let mut current: Option<Token> = None;
    let mut chars = command.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if matches!(c, ' ' | '\t') {
            tokens.extend(current.take());
            continue;
        }
        let token = current.get_or_insert_with(|| Token {
            text: String::new(),
            start: i,
        });
        match c {
            '\'' => loop {
                match chars.next() {
                    Some((_, '\'')) => break,
                    Some((_, c)) => token.text.push(c),
                    None => return Err(unterminated()),
                }
            },
            '"' => loop {
                match chars.next() {
                    Some((_, '"')) => break,
                    Some((_, '\\')) => {
                        match chars.next_if(|&(_, c)| matches!(c, '$' | '`' | '"' | '\\')) {
                            Some((_, c)) => token.text.push(c),
                            None => token.text.push('\\'),
                        }
                    }
                    Some((_, c)) => token.text.push(c),
                    None => return Err(unterminated()),
                }
            },
            '\\' => token.text.push(chars.next().map_or('\\', |(_, c)| c)),
            c => token.text.push(c),
        }
    }
    tokens.extend(current);
    Ok(tokens)
}

/// One imv command with its arguments checked and typed.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Quit imv.
    Quit,
    /// Toggle fullscreen.
    Fullscreen,
    /// Toggle the overlay.
    Overlay,
    /// Recenter the image.
    Center,
    /// Reset the view: center, and rescale with the current scaling mode.
    Reset,
    /// Load the next frame of an animated image.
    NextFrame,
    /// Toggle playback of an animated image.
    TogglePlaying,
    /// Move forward by this many images; negative moves back.
    Next(i64),
    /// Move back by this many images; negative moves forward.
    Prev(i64),
    /// Select an image by zero-based index; negative counts from the end,
    /// so -1 is the last image. Out-of-range indexes clamp to the ends.
    Goto(i64),
    /// Pan the view by these amounts in pixels.
    Pan {
        /// Pixels to move the image right; negative moves it left.
        x: i32,
        /// Pixels to move the image down; negative moves it up.
        y: i32,
    },
    /// Change the zoom.
    Zoom(Zoom),
    /// Rotate the image clockwise.
    Rotate(Rotate),
    /// Mirror the image across an axis.
    Flip(Axis),
    /// Change the scaling mode and rescale the image.
    Scaling(Setting<ScalingMode>),
    /// Change the upscaling method.
    Upscaling(Setting<Upscaling>),
    /// Change the slideshow duration.
    Slideshow(Slideshow),
    /// Set what is drawn behind the image.
    Background(Background),
    /// Remove images from the list.
    Close(Close),
    /// Add images to the list.
    Open {
        /// Load directories recursively, from `-r`.
        recursive: bool,
        /// The raw path arguments; shell-expand them with
        /// [`crate::expand::expand_words`] to get the paths.
        paths: String,
    },
    /// Run this text with `sh -c`, with imv's variables from
    /// [`crate::expand::Snapshot::vars`] in the environment.
    Exec(String),
    /// Bind a key sequence to a command list.
    Bind {
        /// The key sequence, in imv(5) bind syntax.
        keys: String,
        /// The raw command list; split it with [`split_commands`].
        commands: String,
    },
}

/// Which images `close` removes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Close {
    /// The selected image.
    Current,
    /// The image at this zero-based index.
    Index(usize),
    /// Every image.
    All,
}

/// A new value for a setting that `next` can cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setting<T> {
    /// Advance to the value after the current one.
    Next,
    /// Use this value.
    To(T),
}

/// How `slideshow` changes the duration each image is shown, in seconds.
/// A duration of 0 stops the slideshow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slideshow {
    /// Add this many seconds, from `+n` or `-n`.
    Adjust(i64),
    /// Use this many seconds.
    Set(u32),
}

impl Slideshow {
    /// The duration that results from applying this change to `current`.
    /// Like imv, an adjustment drops the fraction of `current` first and
    /// never goes below zero.
    pub fn apply(self, current: f64) -> f64 {
        match self {
            Self::Adjust(seconds) => (current as i64).saturating_add(seconds).max(0) as f64,
            Self::Set(seconds) => f64::from(seconds),
        }
    }
}

/// How `zoom` changes the scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Zoom {
    /// Show the image at 100%.
    Actual,
    /// Multiply the current scale by this factor, keeping the window center
    /// fixed. `zoom N` is 1.04^N and `zoom N%` is N/100.
    By(f64),
}

/// How `rotate` changes the rotation, in degrees clockwise.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Rotate {
    /// Set the rotation to this angle.
    To(f64),
    /// Add this angle to the rotation.
    By(f64),
}

/// The axis `flip` mirrors across, named as imv names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    /// Mirror left to right.
    Horizontal,
    /// Mirror top to bottom.
    Vertical,
}

impl FromStr for Command {
    type Err = CommandError;

    /// Parses one command by its full name, without resolving aliases.
    fn from_str(command: &str) -> Result<Self, Self::Err> {
        Self::from_tokens(command, &scan(command)?)
    }
}

impl Command {
    fn from_tokens(command: &str, tokens: &[Token]) -> Result<Self, CommandError> {
        let name = tokens.first().ok_or(CommandError::Empty)?;
        let args: Vec<&str> = tokens[1..].iter().map(|t| t.text.as_str()).collect();
        let raw_from = |i: usize| tokens.get(i).map_or("", |t| &command[t.start..]);
        Ok(match name.text.as_str() {
            "next" => Self::Next(offset(&args, "next [offset]")?),
            "prev" => Self::Prev(offset(&args, "prev [offset]")?),
            "goto" => match args[..] {
                [index] => {
                    let index: i64 = number(index, "goto <index>")?;
                    Self::Goto(if index > 0 { index - 1 } else { index })
                }
                _ => return Err(CommandError::Usage("goto <index>")),
            },
            "pan" => {
                const USAGE: &str = "pan <x> <y>";
                match args[..] {
                    [x, y] => Self::Pan {
                        x: number(x, USAGE)?,
                        y: number(y, USAGE)?,
                    },
                    _ => return Err(CommandError::Usage(USAGE)),
                }
            }
            "zoom" => {
                const USAGE: &str = "zoom <amount|actual>";
                Self::Zoom(match args[..] {
                    ["actual"] => Zoom::Actual,
                    [amount] => match amount.strip_suffix('%') {
                        Some(percent) => Zoom::By(number::<i64>(percent, USAGE)? as f64 / 100.0),
                        None => Zoom::By(1.04f64.powi(number(amount, USAGE)?)),
                    },
                    _ => return Err(CommandError::Usage(USAGE)),
                })
            }
            "rotate" => {
                const USAGE: &str = "rotate <to|by> <angle>";
                Self::Rotate(match args[..] {
                    ["to", angle] => Rotate::To(number(angle, USAGE)?),
                    ["by", angle] => Rotate::By(number(angle, USAGE)?),
                    _ => return Err(CommandError::Usage(USAGE)),
                })
            }
            "flip" => Self::Flip(match args[..] {
                ["horizontal"] => Axis::Horizontal,
                ["vertical"] => Axis::Vertical,
                _ => return Err(CommandError::Usage("flip <horizontal|vertical>")),
            }),
            "scaling" => Self::Scaling(setting(&args, "scaling <none|shrink|full|crop|next>")?),
            "upscaling" => {
                Self::Upscaling(setting(&args, "upscaling <linear|nearest_neighbour|next>")?)
            }
            "slideshow" => {
                const USAGE: &str = "slideshow <+amount|-amount|duration>";
                Self::Slideshow(match args[..] {
                    [amount] if amount.starts_with(['+', '-']) => {
                        Slideshow::Adjust(number(amount, USAGE)?)
                    }
                    [amount] => Slideshow::Set(number(amount, USAGE)?),
                    _ => return Err(CommandError::Usage(USAGE)),
                })
            }
            "background" => match args[..] {
                [background] => Self::Background(background.parse()?),
                _ => return Err(CommandError::Usage("background <checks|hex-color>")),
            },
            "close" => Self::Close(match args[..] {
                ["all"] => Close::All,
                [index] => match number::<usize>(index, "close [index|all]")? {
                    0 => return Err(CommandError::Usage("close [index|all]")),
                    index => Close::Index(index - 1),
                },
                _ => Close::Current,
            }),
            "open" => {
                let raw = raw_from(1);
                let (recursive, paths) = match raw.strip_prefix("-r") {
                    Some(paths) => (true, paths.trim_start_matches([' ', '\t'])),
                    None => (false, raw),
                };
                if paths.trim().is_empty() {
                    return Err(CommandError::Usage("open [-r] <paths ...>"));
                }
                Self::Open {
                    recursive,
                    paths: paths.to_owned(),
                }
            }
            "exec" => match raw_from(1) {
                "" => return Err(CommandError::Usage("exec <command>")),
                shell => Self::Exec(shell.to_owned()),
            },
            "bind" => match args[..] {
                [keys, _, ..] => Self::Bind {
                    keys: keys.to_owned(),
                    commands: raw_from(2).to_owned(),
                },
                _ => return Err(CommandError::Usage("bind <keys> <commands>")),
            },
            "quit" => Self::Quit,
            "fullscreen" => Self::Fullscreen,
            "overlay" => Self::Overlay,
            "center" => Self::Center,
            "reset" => Self::Reset,
            "next_frame" => Self::NextFrame,
            "toggle_playing" => Self::TogglePlaying,
            other => return Err(CommandError::Unknown(other.to_owned())),
        })
    }
}

const BUILTIN_ALIASES: [(&str, &str); 11] = [
    ("q", "quit"),
    ("n", "next"),
    ("p", "prev"),
    ("g", "goto"),
    ("z", "zoom"),
    ("o", "open"),
    ("bg", "background"),
    ("ss", "slideshow"),
    ("select_rel", "next"),
    ("select_abs", "goto"),
    ("scaling_method", "scaling"),
];

/// Parses commands, resolving imv's built-in aliases and user aliases.
#[derive(Debug, Clone)]
pub struct Parser {
    aliases: Vec<(String, String)>,
}

impl Default for Parser {
    fn default() -> Self {
        Self::new()
    }
}

impl Parser {
    /// A parser that knows imv's built-in aliases.
    pub fn new() -> Self {
        let aliases = BUILTIN_ALIASES
            .iter()
            .map(|&(name, target)| (name.to_owned(), target.to_owned()))
            .collect();
        Self { aliases }
    }

    /// Adds an alias from the config's `[aliases]` section. Running `name`
    /// runs `target` with any extra arguments appended. Command names and
    /// earlier aliases take precedence over a later alias with the same name.
    pub fn add_alias(&mut self, name: &str, target: &str) {
        self.aliases.push((name.to_owned(), target.to_owned()));
    }

    /// Parses one command, resolving aliases.
    pub fn parse(&self, command: &str) -> Result<Command, CommandError> {
        let mut command = command.to_owned();
        let mut seen: Vec<&str> = Vec::new();
        loop {
            let tokens = scan(&command)?;
            let name = match Command::from_tokens(&command, &tokens) {
                Err(CommandError::Unknown(name)) => name,
                parsed => return parsed,
            };
            let Some((alias, target)) = self.aliases.iter().find(|(alias, _)| *alias == name)
            else {
                return Err(CommandError::Unknown(name));
            };
            if seen.contains(&alias.as_str()) {
                return Err(CommandError::AliasCycle(name));
            }
            seen.push(alias);
            command = match tokens.get(1) {
                Some(arg) => format!("{target} {}", &command[arg.start..]),
                None => target.clone(),
            };
        }
    }
}

fn number<T: FromStr>(arg: &str, usage: &'static str) -> Result<T, CommandError> {
    arg.parse().map_err(|_| CommandError::Usage(usage))
}

fn offset(args: &[&str], usage: &'static str) -> Result<i64, CommandError> {
    args.first().map_or(Ok(1), |arg| number(arg, usage))
}

fn setting<T>(args: &[&str], usage: &'static str) -> Result<Setting<T>, CommandError>
where
    T: FromStr<Err = ParseError>,
{
    match args {
        ["next"] => Ok(Setting::Next),
        [value] => Ok(Setting::To(value.parse()?)),
        _ => Err(CommandError::Usage(usage)),
    }
}

/// A command that cannot be run.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CommandError {
    /// The command text holds no command name.
    #[error("empty command")]
    Empty,
    /// No command or alias has this name.
    #[error("unknown command: '{0}'")]
    Unknown(String),
    /// Resolving this alias leads back to it.
    #[error("alias '{0}' refers to itself")]
    AliasCycle(String),
    /// The arguments do not fit the command; holds its usage line.
    #[error("usage: {0}")]
    Usage(&'static str),
    /// An argument names no valid mode, method, or color.
    #[error(transparent)]
    Invalid(#[from] ParseError),
    /// A quote is opened and never closed.
    #[error("unterminated quote in '{0}'")]
    UnterminatedQuote(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Rgb;

    #[test]
    fn split_commands_separates_on_semicolons() {
        assert_eq!(split_commands("next; zoom 1"), ["next", " zoom 1"]);
    }

    #[test]
    fn split_commands_keeps_quoted_and_escaped_semicolons() {
        assert_eq!(
            split_commands(r#"exec echo 'a;b' "c;d" e\;f;next"#),
            [r#"exec echo 'a;b' "c;d" e\;f"#, "next"]
        );
    }

    #[test]
    fn split_commands_keeps_inner_empty_pieces_and_drops_trailing_one() {
        assert_eq!(split_commands(";next;;prev;"), ["", "next", "", "prev"]);
    }

    #[test]
    fn tokenize_splits_on_blanks_and_removes_quoting() {
        assert_eq!(
            tokenize(r#"  open 'my pic.png'  "a \"b\" \x" c\ d "#).unwrap(),
            ["open", "my pic.png", r#"a "b" \x"#, "c d"]
        );
    }

    #[test]
    fn tokenize_keeps_empty_quoted_argument() {
        assert_eq!(tokenize("bg ''").unwrap(), ["bg", ""]);
    }

    #[test]
    fn tokenize_rejects_unterminated_quote() {
        assert_eq!(
            tokenize("exec echo 'hi"),
            Err(CommandError::UnterminatedQuote("exec echo 'hi".into()))
        );
    }

    fn parse(command: &str) -> Result<Command, CommandError> {
        command.parse()
    }

    #[test]
    fn argumentless_commands_parse_and_ignore_extra_arguments() {
        let parsed: Vec<Command> = [
            "quit",
            " fullscreen ",
            "overlay now",
            "center",
            "reset",
            "next_frame",
            "toggle_playing",
        ]
        .iter()
        .map(|c| parse(c).unwrap())
        .collect();
        assert_eq!(
            parsed,
            [
                Command::Quit,
                Command::Fullscreen,
                Command::Overlay,
                Command::Center,
                Command::Reset,
                Command::NextFrame,
                Command::TogglePlaying,
            ]
        );
    }

    #[test]
    fn next_and_prev_default_to_one_image_and_ignore_extra_arguments() {
        let parsed: Vec<Command> = ["next", "next -2", "prev", "prev 3 9"]
            .iter()
            .map(|c| parse(c).unwrap())
            .collect();
        assert_eq!(
            parsed,
            [
                Command::Next(1),
                Command::Next(-2),
                Command::Prev(1),
                Command::Prev(3)
            ]
        );
    }

    #[test]
    fn next_rejects_non_numeric_offset() {
        assert_eq!(parse("next two"), Err(CommandError::Usage("next [offset]")));
    }

    #[test]
    fn goto_converts_one_based_index_to_zero_based() {
        assert_eq!(parse("goto 1").unwrap(), Command::Goto(0));
    }

    #[test]
    fn goto_negative_index_selects_from_end() {
        assert_eq!(parse("goto -1").unwrap(), Command::Goto(-1));
    }

    #[test]
    fn goto_zero_selects_first_image() {
        assert_eq!(parse("goto 0").unwrap(), Command::Goto(0));
    }

    #[test]
    fn goto_requires_exactly_one_index() {
        let errors: Vec<_> = ["goto", "goto 1 2"].iter().map(|c| parse(c)).collect();
        let usage = Err(CommandError::Usage("goto <index>"));
        assert_eq!(errors, [usage.clone(), usage]);
    }

    #[test]
    fn pan_takes_two_integer_amounts() {
        assert_eq!(parse("pan -50 20").unwrap(), Command::Pan { x: -50, y: 20 });
    }

    #[test]
    fn pan_requires_both_amounts() {
        assert_eq!(parse("pan 5"), Err(CommandError::Usage("pan <x> <y>")));
    }

    #[test]
    fn zoom_actual_resets_to_actual_size() {
        assert_eq!(parse("zoom actual").unwrap(), Command::Zoom(Zoom::Actual));
    }

    #[test]
    fn zoom_amount_scales_by_four_percent_steps() {
        assert_eq!(
            parse("zoom -2").unwrap(),
            Command::Zoom(Zoom::By(1.04f64.powi(-2)))
        );
    }

    #[test]
    fn zoom_percentage_scales_by_that_fraction() {
        assert_eq!(parse("zoom 50%").unwrap(), Command::Zoom(Zoom::By(0.5)));
    }

    #[test]
    fn zoom_requires_one_amount() {
        let errors: Vec<_> = ["zoom", "zoom big", "zoom 5%%"]
            .iter()
            .map(|c| parse(c))
            .collect();
        let usage = Err(CommandError::Usage("zoom <amount|actual>"));
        assert_eq!(errors, [usage.clone(), usage.clone(), usage]);
    }

    #[test]
    fn rotate_takes_to_or_by_and_degrees() {
        let parsed: Vec<Command> = ["rotate to 90", "rotate by -22.5"]
            .iter()
            .map(|c| parse(c).unwrap())
            .collect();
        assert_eq!(
            parsed,
            [
                Command::Rotate(Rotate::To(90.0)),
                Command::Rotate(Rotate::By(-22.5))
            ]
        );
    }

    #[test]
    fn rotate_rejects_unknown_mode() {
        assert_eq!(
            parse("rotate 90"),
            Err(CommandError::Usage("rotate <to|by> <angle>"))
        );
    }

    #[test]
    fn flip_takes_an_axis() {
        let parsed: Vec<Command> = ["flip horizontal", "flip vertical"]
            .iter()
            .map(|c| parse(c).unwrap())
            .collect();
        assert_eq!(
            parsed,
            [
                Command::Flip(Axis::Horizontal),
                Command::Flip(Axis::Vertical)
            ]
        );
    }

    #[test]
    fn flip_rejects_missing_axis() {
        assert_eq!(
            parse("flip"),
            Err(CommandError::Usage("flip <horizontal|vertical>"))
        );
    }

    #[test]
    fn scaling_takes_a_mode_or_next() {
        let parsed: Vec<Command> = ["scaling crop", "scaling next"]
            .iter()
            .map(|c| parse(c).unwrap())
            .collect();
        assert_eq!(
            parsed,
            [
                Command::Scaling(Setting::To(ScalingMode::Crop)),
                Command::Scaling(Setting::Next)
            ]
        );
    }

    #[test]
    fn scaling_rejects_unknown_mode() {
        assert!(matches!(
            parse("scaling fit"),
            Err(CommandError::Invalid(ParseError { .. }))
        ));
    }

    #[test]
    fn upscaling_takes_a_method_or_next() {
        let parsed: Vec<Command> = ["upscaling nearest_neighbour", "upscaling next"]
            .iter()
            .map(|c| parse(c).unwrap())
            .collect();
        assert_eq!(
            parsed,
            [
                Command::Upscaling(Setting::To(Upscaling::NearestNeighbour)),
                Command::Upscaling(Setting::Next)
            ]
        );
    }

    #[test]
    fn upscaling_requires_one_argument() {
        assert_eq!(
            parse("upscaling"),
            Err(CommandError::Usage(
                "upscaling <linear|nearest_neighbour|next>"
            ))
        );
    }

    #[test]
    fn background_takes_checks_or_hex_color() {
        let parsed: Vec<Command> = ["background checks", "background #ff8000"]
            .iter()
            .map(|c| parse(c).unwrap())
            .collect();
        assert_eq!(
            parsed,
            [
                Command::Background(Background::Checks),
                Command::Background(Background::Solid(Rgb {
                    r: 0xff,
                    g: 0x80,
                    b: 0
                }))
            ]
        );
    }

    #[test]
    fn background_rejects_bad_color() {
        assert!(matches!(
            parse("background red"),
            Err(CommandError::Invalid(_))
        ));
    }

    #[test]
    fn slideshow_signed_amount_adjusts_and_plain_amount_sets() {
        let parsed: Vec<Command> = ["slideshow +2", "slideshow -1", "slideshow 5"]
            .iter()
            .map(|c| parse(c).unwrap())
            .collect();
        assert_eq!(
            parsed,
            [
                Command::Slideshow(Slideshow::Adjust(2)),
                Command::Slideshow(Slideshow::Adjust(-1)),
                Command::Slideshow(Slideshow::Set(5))
            ]
        );
    }

    #[test]
    fn slideshow_adjust_truncates_current_duration_and_clamps_at_zero() {
        let durations = [
            Slideshow::Adjust(1).apply(2.7),
            Slideshow::Adjust(-5).apply(3.0),
            Slideshow::Set(4).apply(9.5),
        ];
        assert_eq!(durations, [3.0, 0.0, 4.0]);
    }

    #[test]
    fn slideshow_rejects_non_numeric_duration() {
        assert_eq!(
            parse("slideshow fast"),
            Err(CommandError::Usage("slideshow <+amount|-amount|duration>"))
        );
    }

    #[test]
    fn close_defaults_to_current_image() {
        assert_eq!(parse("close").unwrap(), Command::Close(Close::Current));
    }

    #[test]
    fn close_takes_one_based_index_or_all() {
        let parsed: Vec<Command> = ["close 3", "close all"]
            .iter()
            .map(|c| parse(c).unwrap())
            .collect();
        assert_eq!(
            parsed,
            [Command::Close(Close::Index(2)), Command::Close(Close::All)]
        );
    }

    #[test]
    fn close_rejects_index_below_one() {
        assert_eq!(
            parse("close 0"),
            Err(CommandError::Usage("close [index|all]"))
        );
    }

    #[test]
    fn open_keeps_raw_paths_for_shell_expansion() {
        assert_eq!(
            parse(r#"open  ~/a.png "b c.png""#).unwrap(),
            Command::Open {
                recursive: false,
                paths: r#"~/a.png "b c.png""#.into()
            }
        );
    }

    #[test]
    fn open_dash_r_loads_recursively() {
        assert_eq!(
            parse("open -r dir").unwrap(),
            Command::Open {
                recursive: true,
                paths: "dir".into()
            }
        );
    }

    #[test]
    fn open_requires_paths() {
        assert_eq!(
            parse("open -r"),
            Err(CommandError::Usage("open [-r] <paths ...>"))
        );
    }

    #[test]
    fn exec_keeps_shell_command_text_verbatim() {
        assert_eq!(
            parse(r#"exec  echo "$imvr_current_file" | wl-copy  "#).unwrap(),
            Command::Exec(r#"echo "$imvr_current_file" | wl-copy  "#.into())
        );
    }

    #[test]
    fn exec_requires_a_shell_command() {
        assert_eq!(parse("exec "), Err(CommandError::Usage("exec <command>")));
    }

    #[test]
    fn bind_takes_keys_and_raw_command_list() {
        assert_eq!(
            parse("bind <Ctrl+x> exec rm 'a b'; next").unwrap(),
            Command::Bind {
                keys: "<Ctrl+x>".into(),
                commands: "exec rm 'a b'; next".into()
            }
        );
    }

    #[test]
    fn bind_requires_keys_and_commands() {
        assert_eq!(
            parse("bind x"),
            Err(CommandError::Usage("bind <keys> <commands>"))
        );
    }

    #[test]
    fn builtin_aliases_resolve_to_imv_commands() {
        let parser = Parser::new();
        let parsed: Vec<Command> = [
            "q",
            "n 2",
            "p",
            "g 3",
            "z actual",
            "o a.png",
            "bg checks",
            "ss +1",
            "select_rel -1",
            "select_abs -1",
            "scaling_method next",
        ]
        .iter()
        .map(|c| parser.parse(c).unwrap())
        .collect();
        assert_eq!(
            parsed,
            [
                Command::Quit,
                Command::Next(2),
                Command::Prev(1),
                Command::Goto(2),
                Command::Zoom(Zoom::Actual),
                Command::Open {
                    recursive: false,
                    paths: "a.png".into()
                },
                Command::Background(Background::Checks),
                Command::Slideshow(Slideshow::Adjust(1)),
                Command::Next(-1),
                Command::Goto(-1),
                Command::Scaling(Setting::Next),
            ]
        );
    }

    #[test]
    fn user_alias_appends_arguments_to_its_target() {
        let mut parser = Parser::new();
        parser.add_alias("r", "rotate by");
        assert_eq!(
            parser.parse("r 90").unwrap(),
            Command::Rotate(Rotate::By(90.0))
        );
    }

    #[test]
    fn user_alias_keeps_raw_arguments_for_exec() {
        let mut parser = Parser::new();
        parser.add_alias("say", "exec echo");
        assert_eq!(
            parser.parse("say 'a  b'").unwrap(),
            Command::Exec("echo 'a  b'".into())
        );
    }

    #[test]
    fn user_alias_can_target_another_alias() {
        let mut parser = Parser::new();
        parser.add_alias("first", "g 1");
        parser.add_alias("home", "first");
        assert_eq!(parser.parse("home").unwrap(), Command::Goto(0));
    }

    #[test]
    fn user_alias_cannot_shadow_builtin_names() {
        let mut parser = Parser::new();
        parser.add_alias("next", "prev");
        parser.add_alias("q", "next");
        let parsed: Vec<Command> = ["next", "q"]
            .iter()
            .map(|c| parser.parse(c).unwrap())
            .collect();
        assert_eq!(parsed, [Command::Next(1), Command::Quit]);
    }

    #[test]
    fn alias_cycle_is_an_error() {
        let mut parser = Parser::new();
        parser.add_alias("ping", "pong");
        parser.add_alias("pong", "ping 1");
        assert_eq!(
            parser.parse("ping"),
            Err(CommandError::AliasCycle("ping".into()))
        );
    }

    #[test]
    fn parser_reports_unknown_command() {
        assert_eq!(
            Parser::new().parse("x"),
            Err(CommandError::Unknown("x".into()))
        );
    }

    #[test]
    fn unknown_command_is_an_error() {
        assert_eq!(
            parse("frobnicate 1"),
            Err(CommandError::Unknown("frobnicate".into()))
        );
    }

    #[test]
    fn blank_command_is_an_error() {
        assert_eq!(parse("  "), Err(CommandError::Empty));
    }
}
