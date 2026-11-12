//! Key names, bind sequences, and matching key presses to binds.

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

#[cfg(test)]
mod tests {
    use super::*;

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
