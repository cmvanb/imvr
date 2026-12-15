//! The `:` command prompt: line editing and history.

/// What a key press did to the console.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyOutcome {
    /// The console is closed or does not use this key; its text, if any,
    /// goes to [`Console::input`].
    Ignored,
    /// The console used the key.
    Handled,
    /// Return closed the prompt; run this line as a command.
    Submit(String),
}

/// The command prompt opened with `:`, with the history of submitted lines.
#[derive(Debug, Default)]
pub struct Console {
    line: Option<Line>,
    history: Vec<String>,
}

#[derive(Debug, Default)]
struct Line {
    text: String,
    /// Byte offset, always on a character boundary.
    cursor: usize,
    browsing: Option<Browse>,
}

#[derive(Debug)]
struct Browse {
    item: usize,
    typed: String,
}

impl Console {
    /// Opens an empty prompt, unless one is already open.
    pub fn activate(&mut self) {
        self.line.get_or_insert_with(Line::default);
    }

    /// The open prompt's text and cursor byte offset, or `None` when closed.
    pub fn prompt(&self) -> Option<(&str, usize)> {
        self.line.as_ref().map(|l| (l.text.as_str(), l.cursor))
    }

    /// Inserts typed text at the cursor. Control characters are dropped.
    pub fn input(&mut self, text: &str) {
        let Some(line) = &mut self.line else { return };
        if text.chars().next().is_none_or(char::is_control) {
            return;
        }
        line.text.insert_str(line.cursor, text);
        line.cursor += text.len();
    }

    /// Handles an editing key, named as [`crate::keys::describe_key`] names it.
    pub fn key(&mut self, key: &str) -> KeyOutcome {
        let Some(line) = &mut self.line else {
            return KeyOutcome::Ignored;
        };
        match key {
            "Escape" => self.line = None,
            "Return" => {
                let text = std::mem::take(&mut line.text);
                self.line = None;
                if !text.is_empty() && self.history.last() != Some(&text) {
                    self.history.push(text.clone());
                }
                return KeyOutcome::Submit(text);
            }
            "Left" | "Ctrl+b" => line.cursor = prev_boundary(&line.text, line.cursor),
            "Right" | "Ctrl+f" => line.cursor = next_boundary(&line.text, line.cursor),
            "Ctrl+a" => line.cursor = 0,
            "Ctrl+e" => line.cursor = line.text.len(),
            "BackSpace" => {
                let start = prev_boundary(&line.text, line.cursor);
                line.text.replace_range(start..line.cursor, "");
                line.cursor = start;
            }
            "Up" | "Ctrl+p" => history_back(line, &self.history),
            "Down" | "Ctrl+n" => history_forward(line, &self.history),
            _ => return KeyOutcome::Ignored,
        }
        KeyOutcome::Handled
    }
}

fn history_back(line: &mut Line, history: &[String]) {
    let item = match &mut line.browsing {
        Some(browse) if browse.item == 0 => return,
        Some(browse) => {
            browse.item -= 1;
            browse.item
        }
        None if history.is_empty() => return,
        None => {
            let item = history.len() - 1;
            line.browsing = Some(Browse {
                item,
                typed: line.text.clone(),
            });
            item
        }
    };
    line.text.clone_from(&history[item]);
    line.cursor = line.text.len();
}

fn history_forward(line: &mut Line, history: &[String]) {
    let Some(browse) = line.browsing.take() else {
        return;
    };
    let item = browse.item + 1;
    match history.get(item) {
        Some(text) => {
            line.text.clone_from(text);
            line.browsing = Some(Browse { item, ..browse });
        }
        None => line.text = browse.typed,
    }
    line.cursor = line.text.len();
}

fn prev_boundary(text: &str, cursor: usize) -> usize {
    text[..cursor]
        .char_indices()
        .next_back()
        .map_or(0, |(i, _)| i)
}

fn next_boundary(text: &str, cursor: usize) -> usize {
    text[cursor..]
        .chars()
        .next()
        .map_or(cursor, |c| cursor + c.len_utf8())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(text: &str) -> Console {
        let mut c = Console::default();
        c.activate();
        c.input(text);
        c
    }

    #[test]
    fn inactive_console_ignores_keys_and_text() {
        let mut c = Console::default();
        c.input("next");
        assert_eq!((c.key("Return"), c.prompt()), (KeyOutcome::Ignored, None));
    }

    #[test]
    fn typed_text_shows_in_prompt_with_cursor_at_end() {
        assert_eq!(typed("next").prompt(), Some(("next", 4)));
    }

    #[test]
    fn return_submits_line_and_closes_prompt() {
        let mut c = typed("goto 3");
        assert_eq!(c.key("Return"), KeyOutcome::Submit("goto 3".into()));
        assert_eq!(c.prompt(), None);
    }

    #[test]
    fn escape_closes_prompt_without_submitting() {
        let mut c = typed("quit");
        assert_eq!((c.key("Escape"), c.prompt()), (KeyOutcome::Handled, None));
    }

    #[test]
    fn control_characters_are_not_inserted() {
        let mut c = typed("a");
        c.input("\r");
        c.input("\u{8}");
        assert_eq!(c.prompt(), Some(("a", 1)));
    }

    #[test]
    fn text_inserts_at_cursor_after_moving_left() {
        let mut c = typed("nxt");
        c.key("Left");
        c.key("Ctrl+b");
        c.input("e");
        assert_eq!(c.prompt(), Some(("next", 2)));
    }

    #[test]
    fn line_start_end_and_right_move_cursor() {
        let mut c = typed("zoom");
        c.key("Ctrl+a");
        c.key("Right");
        let after_right = c.prompt().map(|p| p.1);
        c.key("Ctrl+e");
        assert_eq!((after_right, c.prompt().map(|p| p.1)), (Some(1), Some(4)));
    }

    #[test]
    fn backspace_deletes_whole_character_before_cursor() {
        let mut c = typed("aé");
        c.key("BackSpace");
        assert_eq!(c.prompt(), Some(("a", 1)));
    }

    #[test]
    fn unknown_key_is_ignored_so_its_text_can_be_inserted() {
        assert_eq!(typed("").key("x"), KeyOutcome::Ignored);
    }

    #[test]
    fn up_recalls_previous_lines_newest_first() {
        let mut c = Console::default();
        for line in ["next", "zoom 1"] {
            c.activate();
            c.input(line);
            c.key("Return");
        }
        c.activate();
        c.key("Up");
        let newest = c.prompt().map(|p| p.0.to_owned());
        c.key("Ctrl+p");
        assert_eq!(
            (newest.as_deref(), c.prompt()),
            (Some("zoom 1"), Some(("next", 4)))
        );
    }

    #[test]
    fn down_after_up_shows_the_newer_line() {
        let mut c = Console::default();
        for line in ["next", "zoom 1"] {
            c.activate();
            c.input(line);
            c.key("Return");
        }
        c.activate();
        c.key("Up");
        c.key("Up");
        c.key("Ctrl+n");
        assert_eq!(c.prompt(), Some(("zoom 1", 6)));
    }

    #[test]
    fn down_past_newest_restores_line_being_typed() {
        let mut c = Console::default();
        c.activate();
        c.input("next");
        c.key("Return");
        c.activate();
        c.input("dra");
        c.key("Up");
        c.key("Down");
        assert_eq!(c.prompt(), Some(("dra", 3)));
    }

    #[test]
    fn history_skips_blank_lines_and_consecutive_repeats() {
        let mut c = Console::default();
        for line in ["next", "next", ""] {
            c.activate();
            c.input(line);
            c.key("Return");
        }
        c.activate();
        c.key("Up");
        c.key("Up");
        assert_eq!(c.prompt(), Some(("next", 4)));
    }
}
