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
    /// Keys start with the pre-v4 `<Shift+n>` form, which imv ignores with
    /// a warning. The current form is `<Shift+N>`.
    #[error("'{0}' is the legacy bind syntax; <Shift+n> would now be <Shift+N>")]
    LegacyShift(String),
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
        let legacy = s
            .strip_prefix("<Shift+")
            .is_some_and(|rest| matches!(rest.as_bytes(), [b'a'..=b'z', b'>', ..]));
        if legacy {
            return Err(KeyParseError::LegacyShift(s.to_owned()));
        }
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

/// imv's built-in binds as (keys, commands) in bind syntax, in the order
/// imv adds them. Not loaded when `suppress_default_binds` is set.
pub const DEFAULT_BINDS: &[(&str, &str)] = &[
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
    ("p", "exec echo $imv_current_file"),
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

/// A bind that cannot be added because it overlaps an existing one.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("key combination conflicts with existing bind")]
pub struct BindConflict;

/// What a key press did to the sequence being typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyMatch<'a> {
    /// No bind starts with the keys typed so far; the input was reset.
    NoMatch,
    /// The keys typed so far start one or more binds.
    Partial,
    /// The keys typed so far complete a bind; run these commands in order.
    Commands(&'a [String]),
}

#[derive(Debug, Default)]
struct Node {
    key: String,
    commands: Option<Vec<String>>,
    children: Vec<Node>,
}

/// The bind table plus the keys typed so far toward a multi-key bind.
#[derive(Debug, Default)]
pub struct Binds {
    root: Node,
    input: Vec<String>,
    aborting_sequence: bool,
}

impl Binds {
    /// An empty table with no binds.
    pub fn new() -> Self {
        Self::default()
    }

    /// A table holding imv's built-in binds, [`DEFAULT_BINDS`].
    pub fn with_defaults() -> Self {
        let mut binds = Self::new();
        for (keys, commands) in DEFAULT_BINDS {
            // The table is fixed and conflict-free; a test asserts that.
            if let Ok(keys) = keys.parse() {
                let _ = binds.bind(&keys, commands);
            }
        }
        binds
    }

    /// Binds `keys` to `commands`, replacing any commands already bound to
    /// exactly these keys. `commands` may hold several commands separated
    /// by `;`, outside quotes and not escaped with `\`.
    pub fn bind(&mut self, keys: &KeySequence, commands: &str) -> Result<(), BindConflict> {
        self.unbind(keys);
        let mut rest = commands;
        while !rest.is_empty() {
            let (command, next) = split_command(rest);
            self.add(keys.keys(), command)?;
            rest = next;
        }
        Ok(())
    }

    /// Removes the commands bound to exactly `keys`. Longer binds that
    /// start with `keys` stay bound.
    pub fn unbind(&mut self, keys: &KeySequence) {
        let mut node = &mut self.root;
        for key in keys.keys() {
            match node.children.iter_mut().find(|c| &c.key == key) {
                Some(child) => node = child,
                None => return,
            }
        }
        node.commands = None;
    }

    /// Removes every bind.
    pub fn clear(&mut self) {
        self.root = Node::default();
    }

    fn add(&mut self, keys: &[String], command: &str) -> Result<(), BindConflict> {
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
                Some(_) if !last => return Err(BindConflict),
                Some(commands) => commands.push(command.to_owned()),
                None if last && !node.children.is_empty() => return Err(BindConflict),
                None if last => node.commands = Some(vec![command.to_owned()]),
                None => {}
            }
        }
        Ok(())
    }

    /// Feeds one key description, as from [`describe_key`], to the
    /// sequence being typed.
    ///
    /// A second Escape in a row abandons the sequence instead of being
    /// matched, as imv does.
    pub fn handle_key(&mut self, key: &str) -> KeyMatch<'_> {
        let escape = key == "Escape";
        if escape && self.aborting_sequence {
            self.aborting_sequence = false;
            self.input.clear();
            return KeyMatch::NoMatch;
        }
        self.aborting_sequence = escape;
        self.input.push(key.to_owned());
        let mut node = &self.root;
        for key in &self.input {
            match node.children.iter().find(|c| &c.key == key) {
                Some(child) => node = child,
                None => {
                    self.input.clear();
                    return KeyMatch::NoMatch;
                }
            }
        }
        match &node.commands {
            Some(commands) => {
                self.input.clear();
                KeyMatch::Commands(commands)
            }
            None => KeyMatch::Partial,
        }
    }
}

/// Splits off the first command at a `;` that is outside quotes and not
/// escaped, returning it and the text after the `;`.
fn split_command(s: &str) -> (&str, &str) {
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = s.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' if !in_single => in_double = !in_double,
            '\'' if !in_double => in_single = !in_single,
            '\\' => {
                chars.next();
            }
            ';' if !in_single && !in_double => return (&s[..i], &s[i + 1..]),
            _ => {}
        }
    }
    (s, "")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(s: &str) -> KeySequence {
        s.parse().unwrap()
    }

    fn binds(table: &[(&str, &str)]) -> Binds {
        let mut binds = Binds::new();
        for (k, c) in table {
            binds.bind(&keys(k), c).unwrap();
        }
        binds
    }

    fn press(binds: &mut Binds, key: &str) -> Option<Vec<String>> {
        match binds.handle_key(key) {
            KeyMatch::Commands(c) => Some(c.to_vec()),
            KeyMatch::Partial | KeyMatch::NoMatch => None,
        }
    }

    #[test]
    fn single_key_bind_returns_its_command() {
        let mut b = binds(&[("q", "quit")]);
        assert_eq!(press(&mut b, "q"), Some(vec!["quit".to_owned()]));
    }

    #[test]
    fn first_key_of_sequence_is_a_partial_match() {
        let mut b = binds(&[("gg", "goto 0")]);
        assert_eq!(b.handle_key("g"), KeyMatch::Partial);
    }

    #[test]
    fn completed_sequence_returns_its_command() {
        let mut b = binds(&[("<Ctrl+a>p", "exec echo hi")]);
        b.handle_key("Ctrl+a");
        assert_eq!(press(&mut b, "p"), Some(vec!["exec echo hi".to_owned()]));
    }

    #[test]
    fn unbound_key_resets_the_sequence() {
        let mut b = binds(&[("gg", "goto 0")]);
        b.handle_key("g");
        b.handle_key("x");
        assert_eq!(b.handle_key("g"), KeyMatch::Partial);
    }

    #[test]
    fn unbound_key_is_no_match() {
        let mut b = binds(&[("gg", "goto 0")]);
        assert_eq!(b.handle_key("x"), KeyMatch::NoMatch);
    }

    #[test]
    fn matched_sequence_starts_a_new_one() {
        let mut b = binds(&[("gg", "goto 0")]);
        b.handle_key("g");
        b.handle_key("g");
        assert_eq!(b.handle_key("g"), KeyMatch::Partial);
    }

    #[test]
    fn bind_splits_commands_on_semicolons() {
        let mut b = binds(&[("x", "close;next")]);
        assert_eq!(
            press(&mut b, "x"),
            Some(vec!["close".into(), "next".into()])
        );
    }

    #[test]
    fn bind_keeps_quoted_and_escaped_semicolons() {
        let cmd = r#"exec echo "a;b" 'c;d' e\;f"#;
        let mut b = binds(&[("x", cmd)]);
        assert_eq!(press(&mut b, "x"), Some(vec![cmd.to_owned()]));
    }

    #[test]
    fn bind_keeps_whitespace_and_empty_commands_between_semicolons() {
        let mut b = binds(&[("x", "close;; next;")]);
        assert_eq!(
            press(&mut b, "x"),
            Some(vec!["close".into(), "".into(), " next".into()])
        );
    }

    #[test]
    fn rebinding_keys_replaces_their_commands() {
        let mut b = binds(&[("x", "close"), ("x", "quit")]);
        assert_eq!(press(&mut b, "x"), Some(vec!["quit".to_owned()]));
    }

    #[test]
    fn binding_a_prefix_of_an_existing_bind_conflicts() {
        let mut b = binds(&[("gg", "goto 0")]);
        assert_eq!(b.bind(&keys("g"), "next"), Err(BindConflict));
    }

    #[test]
    fn binding_an_extension_of_an_existing_bind_conflicts() {
        let mut b = binds(&[("g", "next")]);
        assert_eq!(b.bind(&keys("gx"), "prev"), Err(BindConflict));
    }

    #[test]
    fn conflicting_bind_leaves_the_existing_bind() {
        let mut b = binds(&[("g", "next")]);
        let _ = b.bind(&keys("gx"), "prev");
        assert_eq!(press(&mut b, "g"), Some(vec!["next".to_owned()]));
    }

    #[test]
    fn second_escape_in_a_row_aborts_instead_of_matching() {
        let mut b = binds(&[("<Escape>", "quit")]);
        b.handle_key("Escape");
        assert_eq!(b.handle_key("Escape"), KeyMatch::NoMatch);
    }

    #[test]
    fn third_escape_in_a_row_matches_again() {
        let mut b = binds(&[("<Escape>", "quit")]);
        b.handle_key("Escape");
        b.handle_key("Escape");
        assert_eq!(press(&mut b, "Escape"), Some(vec!["quit".to_owned()]));
    }

    #[test]
    fn escape_after_another_key_does_not_abort() {
        let mut b = binds(&[("<Escape>", "quit")]);
        b.handle_key("Escape");
        b.handle_key("x");
        assert_eq!(press(&mut b, "Escape"), Some(vec!["quit".to_owned()]));
    }

    #[test]
    fn unbinding_a_prefix_keeps_longer_binds() {
        let mut b = binds(&[("gg", "goto 0")]);
        b.unbind(&keys("g"));
        b.handle_key("g");
        assert_eq!(press(&mut b, "g"), Some(vec!["goto 0".to_owned()]));
    }

    #[test]
    fn clear_removes_every_bind() {
        let mut b = binds(&[("q", "quit"), ("gg", "goto 0")]);
        b.clear();
        assert_eq!(b.handle_key("q"), KeyMatch::NoMatch);
    }

    #[test]
    fn defaults_all_parse_and_bind_without_conflict() {
        let mut b = Binds::new();
        for (k, c) in DEFAULT_BINDS {
            assert_eq!(b.bind(&keys(k), c), Ok(()), "{k}");
        }
    }

    #[test]
    fn defaults_bind_shift_g_to_last_image() {
        let mut b = Binds::with_defaults();
        assert_eq!(press(&mut b, "Shift+G"), Some(vec!["goto -1".to_owned()]));
    }

    #[test]
    fn defaults_bind_gg_to_first_image() {
        let mut b = Binds::with_defaults();
        b.handle_key("g");
        assert_eq!(press(&mut b, "g"), Some(vec!["goto 0".to_owned()]));
    }

    #[test]
    fn defaults_match_imv_bind_table() {
        let mut b = Binds::with_defaults();
        let got: Vec<_> = ["q", "Left", "bracketright", "Shift+plus", "minus", "space"]
            .iter()
            .map(|k| press(&mut b, k))
            .collect();
        let want = [
            "quit",
            "prev",
            "next",
            "zoom 1",
            "zoom -1",
            "toggle_playing",
        ]
        .map(|c| Some(vec![c.to_owned()]));
        assert_eq!(got, want);
    }

    #[test]
    fn binding_empty_commands_unbinds_the_keys() {
        let mut b = binds(&[("x", "close"), ("x", "")]);
        assert_eq!(b.handle_key("x"), KeyMatch::Partial);
    }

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
    fn key_sequence_rejects_legacy_shift_with_lowercase_letter() {
        assert_eq!(
            "<Shift+n>".parse::<KeySequence>(),
            Err(KeyParseError::LegacyShift("<Shift+n>".to_owned()))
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
