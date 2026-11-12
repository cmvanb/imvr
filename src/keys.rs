//! Key names, bind sequences, and matching key presses to binds.

use std::str::FromStr;

use thiserror::Error;

/// Bind key syntax that does not parse.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum KeyParseError {
    /// The input has no keys.
    #[error("no keys given")]
    Empty,
    /// A `<` has no closing `>`.
    #[error("unclosed '<' in keys: '{0}'")]
    Unclosed(String),
    /// A `<>` block names no key.
    #[error("empty '<>' in keys: '{0}'")]
    EmptyName(String),
}

/// Modifier keys held during a key press.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    /// Control is held.
    pub ctrl: bool,
    /// Alt is held. Key descriptions name it `Meta`, as imv does.
    pub alt: bool,
    /// Shift is held.
    pub shift: bool,
}

/// Describes a key press the way imv names keys in binds, such as `q`,
/// `Shift+G`, or `Ctrl+Meta+Shift+x`, from the held modifiers and the xkb
/// keysym name. Returns `None` for a modifier key pressed on its own.
pub fn describe_key(modifiers: Modifiers, keysym_name: &str) -> Option<String> {
    const MODIFIER_KEYS: [&str; 10] = [
        "Control_L",
        "Control_R",
        "Alt_L",
        "Alt_R",
        "Shift_L",
        "Shift_R",
        "Meta_L",
        "Meta_R",
        "Super_L",
        "Super_R",
    ];
    if MODIFIER_KEYS.contains(&keysym_name) {
        return None;
    }
    let mut description = String::new();
    for (held, prefix) in [
        (modifiers.ctrl, "Ctrl+"),
        (modifiers.alt, "Meta+"),
        (modifiers.shift, "Shift+"),
    ] {
        if held {
            description.push_str(prefix);
        }
    }
    description.push_str(keysym_name);
    Some(description)
}

/// A bind's keys in the order they must be pressed, each an imv key
/// description as produced by [`describe_key`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeySequence(Vec<String>);

impl KeySequence {
    /// The key descriptions in press order.
    pub fn keys(&self) -> &[String] {
        &self.0
    }
}

impl FromStr for KeySequence {
    type Err = KeyParseError;

    /// Parses bind syntax: each plain character is one key, and `<name>`
    /// is one key with a multi-character name, such as `<Ctrl+a>p`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut keys = Vec::new();
        let mut rest = s;
        while let Some(c) = rest.chars().next() {
            if c == '<' {
                let end = rest
                    .find('>')
                    .ok_or_else(|| KeyParseError::Unclosed(s.to_owned()))?;
                let name = &rest[1..end];
                if name.is_empty() {
                    return Err(KeyParseError::EmptyName(s.to_owned()));
                }
                keys.push(name.to_owned());
                rest = &rest[end + 1..];
            } else {
                keys.push(c.to_string());
                rest = &rest[c.len_utf8()..];
            }
        }
        if keys.is_empty() {
            return Err(KeyParseError::Empty);
        }
        Ok(Self(keys))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seq(s: &str) -> Vec<String> {
        s.parse::<KeySequence>().unwrap().keys().to_vec()
    }

    #[test]
    fn key_sequence_splits_plain_characters_into_keys() {
        assert_eq!(seq("gg"), ["g", "g"]);
    }

    #[test]
    fn key_sequence_reads_bracketed_names_as_one_key() {
        assert_eq!(seq("<Ctrl+a>p<Left>"), ["Ctrl+a", "p", "Left"]);
    }

    #[test]
    fn key_sequence_treats_lone_closing_bracket_as_a_key() {
        assert_eq!(seq(">"), [">"]);
    }

    #[test]
    fn key_sequence_rejects_unclosed_bracket() {
        assert_eq!(
            "a<Shift+G".parse::<KeySequence>(),
            Err(KeyParseError::Unclosed("a<Shift+G".to_owned()))
        );
    }

    #[test]
    fn key_sequence_rejects_empty_bracket() {
        assert_eq!(
            "<>".parse::<KeySequence>(),
            Err(KeyParseError::EmptyName("<>".to_owned()))
        );
    }

    #[test]
    fn key_sequence_rejects_empty_input() {
        assert_eq!("".parse::<KeySequence>(), Err(KeyParseError::Empty));
    }

    #[test]
    fn describe_key_without_modifiers_is_the_keysym_name() {
        assert_eq!(
            describe_key(Modifiers::default(), "Left").as_deref(),
            Some("Left")
        );
    }

    #[test]
    fn describe_key_prefixes_modifiers_in_ctrl_meta_shift_order() {
        let all = Modifiers {
            ctrl: true,
            alt: true,
            shift: true,
        };
        assert_eq!(describe_key(all, "x").as_deref(), Some("Ctrl+Meta+Shift+x"));
    }

    #[test]
    fn describe_key_names_alt_as_meta() {
        let alt = Modifiers {
            alt: true,
            ..Modifiers::default()
        };
        assert_eq!(describe_key(alt, "f").as_deref(), Some("Meta+f"));
    }

    #[test]
    fn describe_key_ignores_modifier_keys_on_their_own() {
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        assert_eq!(describe_key(shift, "Shift_L"), None);
    }
}
