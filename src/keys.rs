//! Key names, bind sequences, and matching key presses to binds.

use std::str::FromStr;

use thiserror::Error;

use crate::command::split_commands;

/// Bind key syntax that does not parse.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum KeyParseError {
    /// The input has no keys.
    #[error("no keys given")]
    Empty,
    /// A `<` has no closing `>`.
    #[error("unclosed '<'")]
    Unclosed,
    /// A `<>` block names no key.
    #[error("empty '<>'")]
    EmptyName,
    /// A key names Shift with a lowercase letter, such as `<Shift+n>`.
    #[error(
        "'<Shift+{0}>' never matches: Shift with a letter arrives uppercase, write <Shift+{upper}>",
        upper = .0.to_ascii_uppercase()
    )]
    LowercaseShift(char),
}

/// A bind that cannot be added.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BindError {
    #[error("invalid key combination '{keys}': {reason}")]
    Invalid { keys: String, reason: KeyParseError },
    #[error("key combination '{keys}' conflicts with an existing bind")]
    Conflict { keys: String },
}

/// Modifier keys held during a key press.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    /// Control is held.
    pub ctrl: bool,
    /// Alt is held. Key descriptions name it `Meta`.
    pub alt: bool,
    /// Shift is held.
    pub shift: bool,
}

/// A key press, decoded through the compositor's keymap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyPress {
    /// The raw evdev keycode; the matching release carries the same value.
    pub keycode: u32,
    /// The xkb keysym name, for example `a`, `A`, `Return`, or `Left`.
    pub keysym: String,
    /// The UTF-8 text the key produces, empty when it produces none.
    pub text: String,
    /// Ctrl, Alt, and Shift as they were when the key went down.
    pub modifiers: Modifiers,
    /// The keymap marks this key as repeating while held.
    pub repeats: bool,
}

/// Describes a key press the way binds name keys, such as `q`,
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

/// A bind's keys in the order they must be pressed, each a key
/// description as produced by [`describe_key`].
#[derive(Debug, Clone, PartialEq, Eq)]
struct KeySequence(Vec<String>);

impl FromStr for KeySequence {
    type Err = KeyParseError;

    /// Parses bind syntax: each plain character is one key, and `<name>`
    /// is one key with a multi-character name, such as `<Ctrl+a>p`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut keys = Vec::new();
        let mut rest = s;
        while let Some(c) = rest.chars().next() {
            if c == '<' {
                let end = rest.find('>').ok_or(KeyParseError::Unclosed)?;
                let name = &rest[1..end];
                if name.is_empty() {
                    return Err(KeyParseError::EmptyName);
                }
                if let Some(&[letter @ b'a'..=b'z']) =
                    name.strip_prefix("Shift+").map(str::as_bytes)
                {
                    return Err(KeyParseError::LowercaseShift(char::from(letter)));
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

/// The built-in binds as (keys, commands) in bind syntax, in the order they
/// are added. Not loaded when `suppress_default_binds` is set.
const DEFAULT_BINDS: &[(&str, &str)] = &[
    ("q", "quit"),
    ("<Left>", "prev"),
    ("<bracketleft>", "prev"),
    ("<Right>", "next"),
    ("<bracketright>", "next"),
    ("gg", "goto 0"),
    ("<Shift+G>", "goto -1"),
    ("j", "pan 0 -50"),
    ("k", "pan 0 50"),
    ("h", "pan 50 0"),
    ("l", "pan -50 0"),
    ("x", "close"),
    ("f", "fullscreen"),
    ("d", "overlay"),
    ("p", "exec echo $imvr_current_file"),
    ("<Up>", "zoom 1"),
    ("<Shift+plus>", "zoom 1"),
    ("i", "zoom 1"),
    ("<Down>", "zoom -1"),
    ("<minus>", "zoom -1"),
    ("o", "zoom -1"),
    ("c", "center"),
    ("s", "scaling next"),
    ("<Shift+S>", "upscaling next"),
    ("a", "zoom actual"),
    ("r", "reset"),
    ("<period>", "next_frame"),
    ("<space>", "toggle_playing"),
    ("t", "slideshow +1"),
    ("<Shift+T>", "slideshow -1"),
];

#[derive(Debug, Default)]
struct Node {
    key: String,
    commands: Option<Vec<String>>,
    children: Vec<Node>,
}

impl Node {
    /// Clears the commands at `keys` below this node and drops every node on
    /// that path left with no commands and no children, so a removed bind
    /// neither matches as a prefix nor blocks a shorter bind.
    fn unbind(&mut self, keys: &[String]) {
        let Some((first, rest)) = keys.split_first() else {
            self.commands = None;
            return;
        };
        let Some(i) = self.children.iter().position(|c| &c.key == first) else {
            return;
        };
        let child = &mut self.children[i];
        child.unbind(rest);
        if child.commands.is_none() && child.children.is_empty() {
            self.children.remove(i);
        }
    }
}

/// The bind table plus the keys typed so far toward a multi-key bind.
#[derive(Debug, Default)]
pub struct Binds {
    root: Node,
    input: Vec<String>,
    aborting_sequence: bool,
}

impl Binds {
    /// A table holding the built-in binds, [`DEFAULT_BINDS`].
    pub fn with_defaults() -> Self {
        let mut binds = Self::default();
        for (keys, commands) in DEFAULT_BINDS {
            // The table is fixed and conflict-free; a test asserts that.
            let _ = binds.bind(keys, commands);
        }
        binds
    }

    /// Binds `keys`, in bind syntax, to `commands`, replacing any commands
    /// already bound to exactly these keys. `commands` may hold several
    /// commands separated by `;`, outside quotes and not escaped with `\`.
    /// Empty `commands` remove the bind.
    pub fn bind(&mut self, keys: &str, commands: &str) -> Result<(), BindError> {
        let sequence: KeySequence = keys.parse().map_err(|reason| BindError::Invalid {
            keys: keys.to_owned(),
            reason,
        })?;
        self.root.unbind(&sequence.0);
        for command in split_commands(commands) {
            if !self.add(&sequence.0, command) {
                return Err(BindError::Conflict {
                    keys: keys.to_owned(),
                });
            }
        }
        Ok(())
    }

    /// Adds `command` to the bind for `keys`. Returns false if `keys` is a
    /// prefix or an extension of another bind.
    fn add(&mut self, keys: &[String], command: &str) -> bool {
        let mut node = &mut self.root;
        for (i, key) in keys.iter().enumerate() {
            let index = match node.children.iter().position(|c| &c.key == key) {
                Some(index) => index,
                None => {
                    node.children.push(Node {
                        key: key.clone(),
                        ..Node::default()
                    });
                    node.children.len() - 1
                }
            };
            node = &mut node.children[index];
            let last = i + 1 == keys.len();
            match &mut node.commands {
                Some(_) if !last => return false,
                Some(commands) => commands.push(command.to_owned()),
                None if last && !node.children.is_empty() => return false,
                None if last => node.commands = Some(vec![command.to_owned()]),
                None => {}
            }
        }
        true
    }

    /// Feeds one key description, as from [`describe_key`], to the
    /// sequence being typed. Returns the commands to run, in order, when
    /// the key completes a bind.
    ///
    /// A second Escape in a row abandons the sequence instead of being
    /// matched.
    pub fn handle_key(&mut self, key: &str) -> Option<&[String]> {
        let escape = key == "Escape";
        if escape && self.aborting_sequence {
            self.aborting_sequence = false;
            self.input.clear();
            return None;
        }
        self.aborting_sequence = escape;
        self.input.push(key.to_owned());
        let mut node = &self.root;
        for key in &self.input {
            match node.children.iter().find(|c| &c.key == key) {
                Some(child) => node = child,
                None => {
                    self.input.clear();
                    return None;
                }
            }
        }
        let commands = node.commands.as_deref()?;
        self.input.clear();
        Some(commands)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binds(table: &[(&str, &str)]) -> Binds {
        let mut binds = Binds::default();
        for (k, c) in table {
            binds.bind(k, c).unwrap();
        }
        binds
    }

    fn press(binds: &mut Binds, key: &str) -> Option<Vec<String>> {
        binds.handle_key(key).map(<[String]>::to_vec)
    }

    fn commands(commands: &[&str]) -> Option<Vec<String>> {
        Some(commands.iter().map(|&c| c.to_owned()).collect())
    }

    #[test]
    fn single_key_bind_returns_its_command() {
        let mut b = binds(&[("q", "quit")]);
        assert_eq!(press(&mut b, "q"), commands(&["quit"]));
    }

    #[test]
    fn sequence_returns_its_command_only_on_its_last_key() {
        let mut b = binds(&[("<Ctrl+a>p", "exec echo hi")]);
        let first = press(&mut b, "Ctrl+a");
        let last = press(&mut b, "p");
        assert_eq!((first, last), (None, commands(&["exec echo hi"])));
    }

    #[test]
    fn unbound_key_runs_nothing_and_resets_the_sequence() {
        let mut b = binds(&[("gg", "goto 0")]);
        b.handle_key("g");
        let unbound = press(&mut b, "x");
        let restart = press(&mut b, "g");
        assert_eq!(
            (unbound, restart, press(&mut b, "g")),
            (None, None, commands(&["goto 0"]))
        );
    }

    #[test]
    fn matched_sequence_starts_a_new_one() {
        let mut b = binds(&[("gg", "goto 0")]);
        b.handle_key("g");
        b.handle_key("g");
        let restart = press(&mut b, "g");
        assert_eq!((restart, press(&mut b, "g")), (None, commands(&["goto 0"])));
    }

    #[test]
    fn bind_splits_commands_on_semicolons() {
        let mut b = binds(&[("x", "close;next")]);
        assert_eq!(press(&mut b, "x"), commands(&["close", "next"]));
    }

    #[test]
    fn bind_keeps_quoted_and_escaped_semicolons() {
        let cmd = r#"exec echo "a;b" 'c;d' e\;f"#;
        let mut b = binds(&[("x", cmd)]);
        assert_eq!(press(&mut b, "x"), commands(&[cmd]));
    }

    #[test]
    fn bind_keeps_whitespace_and_empty_commands_between_semicolons() {
        let mut b = binds(&[("x", "close;; next;")]);
        assert_eq!(press(&mut b, "x"), commands(&["close", "", " next"]));
    }

    #[test]
    fn rebinding_keys_replaces_their_commands() {
        let mut b = binds(&[("x", "close"), ("x", "quit")]);
        assert_eq!(press(&mut b, "x"), commands(&["quit"]));
    }

    #[test]
    fn binding_a_prefix_of_an_existing_bind_conflicts() {
        let mut b = binds(&[("gg", "goto 0")]);
        let err = b.bind("g", "next").unwrap_err();
        assert!(matches!(err, BindError::Conflict { .. }), "{err:?}");
    }

    #[test]
    fn binding_an_extension_of_an_existing_bind_conflicts() {
        let mut b = binds(&[("g", "next")]);
        let err = b.bind("gx", "prev").unwrap_err();
        assert_eq!(
            err.to_string(),
            "key combination 'gx' conflicts with an existing bind"
        );
    }

    #[test]
    fn conflicting_bind_leaves_the_existing_bind() {
        let mut b = binds(&[("g", "next")]);
        let _ = b.bind("gx", "prev");
        assert_eq!(press(&mut b, "g"), commands(&["next"]));
    }

    #[test]
    fn invalid_keys_are_an_error_naming_them() {
        let err = Binds::default().bind("a<b", "next").unwrap_err();
        assert_eq!(
            err.to_string(),
            "invalid key combination 'a<b': unclosed '<'"
        );
    }

    #[test]
    fn second_escape_in_a_row_aborts_instead_of_matching() {
        let mut b = binds(&[("<Escape>", "quit")]);
        let first = press(&mut b, "Escape");
        assert_eq!(
            (first, press(&mut b, "Escape")),
            (commands(&["quit"]), None)
        );
    }

    #[test]
    fn third_escape_in_a_row_matches_again() {
        let mut b = binds(&[("<Escape>", "quit")]);
        b.handle_key("Escape");
        b.handle_key("Escape");
        assert_eq!(press(&mut b, "Escape"), commands(&["quit"]));
    }

    #[test]
    fn escape_after_another_key_does_not_abort() {
        let mut b = binds(&[("<Escape>", "quit")]);
        b.handle_key("Escape");
        b.handle_key("x");
        assert_eq!(press(&mut b, "Escape"), commands(&["quit"]));
    }

    #[test]
    fn unbinding_a_prefix_keeps_longer_binds() {
        let mut b = binds(&[("gg", "goto 0"), ("g", "")]);
        b.handle_key("g");
        assert_eq!(press(&mut b, "g"), commands(&["goto 0"]));
    }

    #[test]
    fn unbound_key_no_longer_starts_a_sequence() {
        let mut b = binds(&[("x", "close"), ("x", "")]);
        assert_eq!(press(&mut b, "x"), None);
    }

    #[test]
    fn unbinding_a_sequence_frees_its_prefix_for_a_new_bind() {
        let mut b = binds(&[("gg", "goto 0"), ("gg", "")]);
        assert_eq!(b.bind("g", "next"), Ok(()));
    }

    #[test]
    fn defaults_all_parse_and_bind_without_conflict() {
        let mut b = Binds::default();
        for (k, c) in DEFAULT_BINDS {
            assert_eq!(b.bind(k, c), Ok(()), "{k}");
        }
    }

    #[test]
    fn fixture_config_binds_load_into_an_empty_table() {
        let config = crate::config::Config::parse(include_str!("../tests/fixtures/config"));
        let mut b = Binds::default();
        for (k, c) in &config.binds {
            assert_eq!(b.bind(k, c), Ok(()), "{k}");
        }
    }

    #[test]
    fn keys_doc_lists_the_defaults_in_order() {
        let rows: Vec<String> = DEFAULT_BINDS
            .iter()
            .map(|(k, c)| format!("| `{k}` | `{c}` |"))
            .collect();
        assert!(include_str!("../docs/keys.md").contains(&rows.join("\n")));
    }

    fn seq(s: &str) -> Vec<String> {
        s.parse::<KeySequence>().unwrap().0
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
            Err(KeyParseError::Unclosed)
        );
    }

    #[test]
    fn key_sequence_rejects_empty_bracket() {
        assert_eq!("<>".parse::<KeySequence>(), Err(KeyParseError::EmptyName));
    }

    #[test]
    fn key_sequence_rejects_shift_with_lowercase_letter_anywhere() {
        for keys in ["<Shift+n>", "g<Shift+n>"] {
            assert_eq!(
                keys.parse::<KeySequence>(),
                Err(KeyParseError::LowercaseShift('n')),
                "{keys}"
            );
        }
    }

    #[test]
    fn lowercase_shift_error_suggests_the_uppercase_letter() {
        assert_eq!(
            KeyParseError::LowercaseShift('n').to_string(),
            "'<Shift+n>' never matches: Shift with a letter arrives uppercase, write <Shift+N>"
        );
    }

    #[test]
    fn key_sequence_accepts_shift_with_uppercase_letter() {
        assert_eq!(seq("<Shift+N>"), ["Shift+N"]);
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
