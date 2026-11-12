//! Command-line parsing for imv commands, aliases, and command lists.

use std::str::FromStr;

use thiserror::Error;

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
}

fn scan(command: &str) -> Result<Vec<Token>, CommandError> {
    let unterminated = || CommandError::UnterminatedQuote(command.to_owned());
    let mut tokens = Vec::new();
    let mut current: Option<Token> = None;
    let mut chars = command.char_indices().peekable();
    while let Some((_, c)) = chars.next() {
        if matches!(c, ' ' | '\t') {
            tokens.extend(current.take());
            continue;
        }
        let token = current.get_or_insert_with(|| Token {
            text: String::new(),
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
}

impl FromStr for Command {
    type Err = CommandError;

    /// Parses one command by its full name, without resolving aliases.
    fn from_str(command: &str) -> Result<Self, Self::Err> {
        let tokens = scan(command)?;
        let name = tokens.first().ok_or(CommandError::Empty)?;
        Ok(match name.text.as_str() {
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

/// A command that cannot be run.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum CommandError {
    /// The command text holds no command name.
    #[error("empty command")]
    Empty,
    /// No command or alias has this name.
    #[error("unknown command: '{0}'")]
    Unknown(String),
    /// A quote is opened and never closed.
    #[error("unterminated quote in '{0}'")]
    UnterminatedQuote(String),
}

#[cfg(test)]
mod tests {
    use super::*;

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
