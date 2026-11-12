//! Command-line parsing for imv commands, aliases, and command lists.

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
}
