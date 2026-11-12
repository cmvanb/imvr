//! Expansion of title and overlay text with imv environment variables.

use std::process::Stdio;

use thiserror::Error;

use crate::types::ScalingMode;

/// imv's default window title template.
pub const DEFAULT_TITLE_TEXT: &str = "imvr - [${imvr_current_index}/${imvr_file_count}] \
     [${imvr_width}x${imvr_height}] [${imvr_scale}%] $imvr_current_file [$imvr_scaling_mode]";

/// imv's default overlay template.
pub const DEFAULT_OVERLAY_TEXT: &str = "[${imvr_current_index}/${imvr_file_count}] \
     [${imvr_width}x${imvr_height}] [${imvr_scale}%] $imvr_current_file [$imvr_scaling_mode]";

/// The text imv shows in place of a template that fails to expand.
pub const EXPAND_ERROR_TEXT: &str = "error expanding text";

/// A title or overlay template, parsed once and expanded on every redraw.
#[derive(Debug, Clone, PartialEq)]
pub struct Template {
    words: Vec<Word>,
}

impl Template {
    /// Parses `text` with the shell word rules imv's wordexp applies.
    pub fn parse(text: &str) -> Result<Self, ExpandError> {
        Ok(Self {
            words: scan(text, Mode::Text)?,
        })
    }

    /// Whether expanding needs `sh`, for command substitution and other
    /// shell syntax. Plain variable references expand in-process.
    pub fn needs_shell(&self) -> bool {
        self.words.iter().any(Word::needs_shell)
    }

    /// Expands the template with `snapshot` and the process environment,
    /// joining the resulting words with single spaces as imv does.
    pub fn expand(&self, snapshot: &Snapshot) -> Result<String, ExpandError> {
        if self.needs_shell() {
            let script = format!(
                "set -f; IFS=''; set -- {}; IFS=' '; printf '%s' \"$*\"",
                render(&self.words, snapshot)
            );
            return run_shell(&script, snapshot);
        }
        let words: Vec<String> = self
            .words
            .iter()
            .filter_map(|word| word.resolve(snapshot))
            .collect();
        Ok(words.join(" "))
    }
}

/// How blanks split words: imv expands text with an empty `IFS`, which
/// makes glibc's wordexp keep everything after an unquoted glob character
/// in one word, blanks included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Text,
    Words,
}

#[derive(Debug, Clone, PartialEq)]
enum Piece {
    Literal { text: String, quoted: bool },
    Var { name: String, quoted: bool },
    Pid,
    Shell { raw: String, quoted: bool },
}

#[derive(Debug, Clone, PartialEq, Default)]
struct Word {
    pieces: Vec<Piece>,
    /// Holds an unquoted `*`, `?`, or `[`.
    globs: bool,
}

impl Word {
    fn needs_shell(&self) -> bool {
        self.pieces.iter().any(|p| matches!(p, Piece::Shell { .. }))
    }

    fn is_quoted(&self) -> bool {
        self.pieces.iter().any(|p| match p {
            Piece::Literal { quoted, .. } | Piece::Var { quoted, .. } => *quoted,
            Piece::Pid | Piece::Shell { .. } => false,
        })
    }

    /// The word's text, or `None` when it expands to nothing and has no
    /// quotes, which removes it as the shell does.
    fn resolve(&self, snapshot: &Snapshot) -> Option<String> {
        let mut text = String::new();
        for piece in &self.pieces {
            match piece {
                Piece::Literal { text: literal, .. } => text.push_str(literal),
                Piece::Var { name, .. } => text.push_str(&snapshot.lookup(name)),
                Piece::Pid => text.push_str(&snapshot.pid.to_string()),
                Piece::Shell { raw, .. } => text.push_str(raw),
            }
        }
        (!text.is_empty() || self.is_quoted()).then_some(text)
    }

    fn push_literal(&mut self, c: char, quoted: bool) {
        if let Some(Piece::Literal { text, quoted: q }) = self.pieces.last_mut()
            && *q == quoted
        {
            text.push(c);
            return;
        }
        self.pieces.push(Piece::Literal {
            text: c.to_string(),
            quoted,
        });
    }

    fn mark_quoted(&mut self) {
        self.pieces.push(Piece::Literal {
            text: String::new(),
            quoted: true,
        });
    }
}

/// Renders parsed words as shell words that expand to the same fields.
fn render(words: &[Word], snapshot: &Snapshot) -> String {
    let mut script = String::new();
    for word in words {
        if !script.is_empty() {
            script.push(' ');
        }
        for piece in &word.pieces {
            match piece {
                Piece::Literal { text, quoted: true } => {
                    script.push('\'');
                    script.push_str(&text.replace('\'', r"'\''"));
                    script.push('\'');
                }
                Piece::Literal {
                    text,
                    quoted: false,
                } => {
                    for c in text.chars() {
                        if !c.is_alphanumeric() && !"*?[]!^-./_,:%@+=".contains(c) {
                            script.push('\\');
                        }
                        script.push(c);
                    }
                }
                Piece::Var { name, quoted } => {
                    let var = format!("${{{name}}}");
                    script.push_str(&if *quoted { format!("\"{var}\"") } else { var });
                }
                Piece::Pid => script.push_str(&snapshot.pid.to_string()),
                Piece::Shell { raw, quoted: true } => {
                    script.push('"');
                    script.push_str(raw);
                    script.push('"');
                }
                Piece::Shell { raw, quoted: false } => script.push_str(raw),
            }
        }
    }
    script
}

/// Runs `script` with `sh -c` as wordexp runs command substitutions:
/// imv's variables in the environment, stdin and stderr closed off.
fn run_shell(script: &str, snapshot: &Snapshot) -> Result<String, ExpandError> {
    let output = std::process::Command::new("sh")
        .arg("-c")
        .arg(script)
        .envs(snapshot.vars())
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| ExpandError::Shell(e.to_string()))?;
    if !output.status.success() {
        return Err(ExpandError::Shell(output.status.to_string()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn is_name_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_name(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

struct Scanner {
    chars: Vec<char>,
    pos: usize,
}

impl Scanner {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += 1;
        Some(c)
    }

    fn raw(&self, start: usize) -> String {
        self.chars[start..self.pos].iter().collect()
    }

    /// Consumes a single-quoted string after its opening quote.
    fn skip_single_quoted(&mut self) -> Result<(), ExpandError> {
        loop {
            match self.next() {
                Some('\'') => return Ok(()),
                Some(_) => {}
                None => return Err(ExpandError::Syntax),
            }
        }
    }

    /// Consumes a double-quoted string after its opening quote.
    fn skip_double_quoted(&mut self) -> Result<(), ExpandError> {
        loop {
            match self.next() {
                Some('"') => return Ok(()),
                Some('\\') => {
                    self.next();
                }
                Some(_) => {}
                None => return Err(ExpandError::Syntax),
            }
        }
    }

    /// Consumes a balanced `( ... )` starting at its opening parenthesis.
    fn skip_parens(&mut self) -> Result<(), ExpandError> {
        let mut depth = 0usize;
        loop {
            match self.next() {
                Some('(') => depth += 1,
                Some(')') => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(());
                    }
                }
                Some('\\') => {
                    self.next();
                }
                Some('\'') => self.skip_single_quoted()?,
                Some('"') => self.skip_double_quoted()?,
                Some(_) => {}
                None => return Err(ExpandError::Syntax),
            }
        }
    }

    /// Consumes a backquoted command after its opening backquote.
    fn skip_backquoted(&mut self) -> Result<(), ExpandError> {
        loop {
            match self.next() {
                Some('`') => return Ok(()),
                Some('\\') => {
                    self.next();
                }
                Some(_) => {}
                None => return Err(ExpandError::Syntax),
            }
        }
    }

    /// Parses what follows a `$`, which is already consumed.
    fn dollar(&mut self, word: &mut Word, quoted: bool) -> Result<(), ExpandError> {
        let start = self.pos - 1;
        match self.peek() {
            Some('(') => {
                self.skip_parens()?;
                word.pieces.push(Piece::Shell {
                    raw: self.raw(start),
                    quoted,
                });
            }
            Some('{') => {
                self.next();
                let inner = self.pos;
                loop {
                    match self.next() {
                        Some('}') => break,
                        Some('\\') => {
                            self.next();
                        }
                        Some('\'') => self.skip_single_quoted()?,
                        Some('"') => self.skip_double_quoted()?,
                        Some(_) => {}
                        None => return Err(ExpandError::Syntax),
                    }
                }
                let name: String = self.chars[inner..self.pos - 1].iter().collect();
                if name.is_empty() {
                    return Err(ExpandError::Syntax);
                }
                if name.starts_with(is_name_start) && name.chars().all(is_name) {
                    word.pieces.push(Piece::Var { name, quoted });
                } else {
                    word.pieces.push(Piece::Shell {
                        raw: self.raw(start),
                        quoted,
                    });
                }
            }
            Some(c) if is_name_start(c) => {
                let name_start = self.pos;
                while self.peek().is_some_and(is_name) {
                    self.pos += 1;
                }
                word.pieces.push(Piece::Var {
                    name: self.raw(name_start),
                    quoted,
                });
            }
            Some('$') => {
                self.next();
                word.pieces.push(Piece::Pid);
            }
            _ => word.push_literal('$', quoted),
        }
        Ok(())
    }

    fn backquote(&mut self, word: &mut Word, quoted: bool) -> Result<(), ExpandError> {
        let start = self.pos - 1;
        self.skip_backquoted()?;
        word.pieces.push(Piece::Shell {
            raw: self.raw(start),
            quoted,
        });
        Ok(())
    }

    fn double_quoted(&mut self, word: &mut Word) -> Result<(), ExpandError> {
        word.mark_quoted();
        loop {
            match self.next() {
                Some('"') => return Ok(()),
                Some('\\') => match self.peek() {
                    Some(c @ ('$' | '`' | '"' | '\\')) => {
                        self.next();
                        word.push_literal(c, true);
                    }
                    Some('\n') => {
                        self.next();
                    }
                    _ => word.push_literal('\\', true),
                },
                Some('$') => self.dollar(word, true)?,
                Some('`') => self.backquote(word, true)?,
                Some(c) => word.push_literal(c, true),
                None => return Err(ExpandError::Syntax),
            }
        }
    }
}

fn scan(text: &str, mode: Mode) -> Result<Vec<Word>, ExpandError> {
    let mut s = Scanner {
        chars: text.chars().collect(),
        pos: 0,
    };
    let mut words = Vec::new();
    let mut word: Option<Word> = None;
    while let Some(c) = s.next() {
        if matches!(c, ' ' | '\t') {
            match &mut word {
                Some(w) if mode == Mode::Text && w.globs => w.push_literal(c, false),
                _ => words.extend(word.take()),
            }
            continue;
        }
        let at_start = word.is_none();
        let w = word.get_or_insert_with(Word::default);
        match c {
            '\n' | '|' | '&' | ';' | '<' | '>' | '(' | ')' | '{' | '}' => {
                return Err(ExpandError::BadChar(c));
            }
            '\\' => w.push_literal(s.next().ok_or(ExpandError::Syntax)?, true),
            '\'' => {
                w.mark_quoted();
                loop {
                    match s.next() {
                        Some('\'') => break,
                        Some(c) => w.push_literal(c, true),
                        None => return Err(ExpandError::Syntax),
                    }
                }
            }
            '"' => s.double_quoted(w)?,
            '$' => s.dollar(w, false)?,
            '`' => s.backquote(w, false)?,
            '~' if at_start => {
                let start = s.pos - 1;
                while s
                    .peek()
                    .is_some_and(|c| is_name(c) || matches!(c, '.' | '-' | '+'))
                {
                    s.pos += 1;
                }
                w.pieces.push(Piece::Shell {
                    raw: s.raw(start),
                    quoted: false,
                });
            }
            '*' | '?' | '[' => {
                w.globs = true;
                w.push_literal(c, false);
            }
            c => w.push_literal(c, false),
        }
    }
    words.extend(word);
    Ok(words)
}

/// Expands `text` into words as imv's `open` does with wordexp: blanks and
/// unquoted expansions split words, and globs match files.
pub fn expand_words(text: &str, snapshot: &Snapshot) -> Result<Vec<String>, ExpandError> {
    let words = scan(text, Mode::Words)?;
    let plain = words.iter().all(|word| {
        !word.globs
            && word
                .pieces
                .iter()
                .all(|p| matches!(p, Piece::Literal { .. }))
    });
    if plain {
        return Ok(words.iter().filter_map(|w| w.resolve(snapshot)).collect());
    }
    let script = format!(
        "set -- {}; for w in \"$@\"; do printf '%s\\000' \"$w\"; done",
        render(&words, snapshot)
    );
    let output = run_shell(&script, snapshot)?;
    Ok(output.split_terminator('\0').map(str::to_owned).collect())
}

/// A template that cannot be expanded. imv shows [`EXPAND_ERROR_TEXT`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ExpandError {
    /// An unquoted character the shell would treat as an operator.
    #[error("illegal unquoted character '{0}'")]
    BadChar(char),
    /// An unterminated quote, substitution, or trailing backslash.
    #[error("shell syntax error")]
    Syntax,
    /// `sh` failed to run or exited with an error.
    #[error("shell expansion failed: {0}")]
    Shell(String),
}

/// The viewer state imv exports as `$imvr_*` variables.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Snapshot<'a> {
    /// Process id of this viewer.
    pub pid: u32,
    /// Path of the selected image, or empty when there is none.
    pub current_file: &'a str,
    /// Scaling mode, exported by its label.
    pub scaling_mode: ScalingMode,
    /// Whether a new image is loading.
    pub loading: bool,
    /// Zero-based index of the selected image.
    pub current_index: usize,
    /// Number of images in the list.
    pub file_count: usize,
    /// Width of the shown image in pixels, or 0 when there is none.
    pub width: u32,
    /// Height of the shown image in pixels, or 0 when there is none.
    pub height: u32,
    /// Current scale, where 1.0 is actual size.
    pub scale: f64,
    /// Seconds each image is shown in a slideshow, 0 when stopped.
    pub slideshow_duration: f64,
    /// Seconds the current image has been shown in a slideshow.
    pub slideshow_elapsed: f64,
}

impl Snapshot<'_> {
    /// The value of variable `name`: an `imvr_*` variable from this snapshot,
    /// else the process environment, else empty.
    fn lookup(&self, name: &str) -> String {
        if name.starts_with("imvr_")
            && let Some((_, value)) = self.vars().into_iter().find(|(var, _)| *var == name)
        {
            return value;
        }
        std::env::var(name).unwrap_or_default()
    }

    /// Every `imvr_*` variable with its value formatted as imv formats it,
    /// ready for [`std::process::Command::envs`].
    pub fn vars(&self) -> [(&'static str, String); 11] {
        let index = if self.file_count == 0 {
            0
        } else {
            self.current_index + 1
        };
        [
            ("imvr_pid", self.pid.to_string()),
            ("imvr_current_file", self.current_file.to_owned()),
            ("imvr_scaling_mode", self.scaling_mode.label().to_owned()),
            ("imvr_loading", u8::from(self.loading).to_string()),
            ("imvr_current_index", index.to_string()),
            ("imvr_file_count", self.file_count.to_string()),
            ("imvr_width", self.width.to_string()),
            ("imvr_height", self.height.to_string()),
            ("imvr_scale", ((self.scale * 100.0) as i32).to_string()),
            (
                "imvr_slideshow_duration",
                format!("{:.6}", self.slideshow_duration),
            ),
            (
                "imvr_slideshow_elapsed",
                format!("{:.6}", self.slideshow_elapsed),
            ),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot() -> Snapshot<'static> {
        Snapshot {
            pid: 4242,
            current_file: "/pics/cat.png",
            scaling_mode: ScalingMode::Full,
            loading: false,
            current_index: 2,
            file_count: 5,
            width: 640,
            height: 480,
            scale: 1.239,
            slideshow_duration: 3.0,
            slideshow_elapsed: 0.5,
        }
    }

    #[test]
    fn vars_format_values_as_imv_does() {
        let vars = snapshot().vars();
        assert_eq!(
            vars.map(|(_, value)| value),
            [
                "4242",
                "/pics/cat.png",
                "scale to fit",
                "0",
                "3",
                "5",
                "640",
                "480",
                "123",
                "3.000000",
                "0.500000",
            ]
        );
    }

    #[test]
    fn vars_report_index_zero_when_no_files_are_open() {
        let empty = Snapshot {
            current_index: 0,
            file_count: 0,
            loading: true,
            ..snapshot()
        };
        let vars = empty.vars();
        assert_eq!([&vars[3].1, &vars[4].1, &vars[5].1], ["1", "0", "0"]);
    }

    fn expand(template: &str) -> String {
        Template::parse(template)
            .unwrap()
            .expand(&snapshot())
            .unwrap()
    }

    #[test]
    fn default_title_expands_without_a_shell() {
        let template = Template::parse(DEFAULT_TITLE_TEXT).unwrap();
        assert!(!template.needs_shell());
        assert_eq!(
            template.expand(&snapshot()).unwrap(),
            "imvr - [3/5] [640x480] [123%] /pics/cat.png [scale to fit]"
        );
    }

    #[test]
    fn default_overlay_expands_imv_variables() {
        assert_eq!(
            expand(DEFAULT_OVERLAY_TEXT),
            "[3/5] [640x480] [123%] /pics/cat.png [scale to fit]"
        );
    }

    #[test]
    fn unquoted_blanks_collapse_to_one_space() {
        assert_eq!(expand("  a \t  b  "), "a b");
    }

    #[test]
    fn quoted_blanks_are_kept() {
        assert_eq!(expand(r#"'a  b' "c  d" e\ \ f"#), "a  b c  d e  f");
    }

    #[test]
    fn blanks_after_unquoted_glob_character_are_kept() {
        assert_eq!(expand("a [b]   c   d"), "a [b]   c   d");
    }

    #[test]
    fn empty_unquoted_expansion_removes_its_word() {
        assert_eq!(expand("a $imvr_unset_var b"), "a b");
    }

    #[test]
    fn empty_quotes_keep_an_empty_word() {
        assert_eq!(expand(r#"a "" b"#), "a  b");
    }

    #[test]
    fn variable_name_ends_at_first_non_name_character() {
        assert_eq!(expand("${imvr_width}px $imvr_height%"), "640px 480%");
    }

    #[test]
    fn single_quotes_and_backslash_suppress_expansion() {
        assert_eq!(
            expand(r#"'$imvr_width' \$imvr_width "\$imvr_width""#),
            "$imvr_width $imvr_width $imvr_width"
        );
    }

    #[test]
    fn backslash_in_double_quotes_is_kept_before_ordinary_characters() {
        assert_eq!(expand(r#""a\nb""#), r"a\nb");
    }

    #[test]
    fn dollar_without_a_name_is_literal() {
        assert_eq!(expand("cost $ $% $1"), "cost $ $% $1");
    }

    #[test]
    fn double_dollar_is_the_viewer_pid() {
        assert_eq!(expand("$$"), "4242");
    }

    #[test]
    fn process_environment_variables_expand() {
        let home = std::env::var("HOME").unwrap();
        assert_eq!(expand("$HOME"), home);
    }

    #[test]
    fn unquoted_operator_is_an_error() {
        let errors: Vec<_> = ["a;b", "a | b", "{a}"]
            .iter()
            .map(|t| Template::parse(t))
            .collect();
        assert_eq!(
            errors,
            [
                Err(ExpandError::BadChar(';')),
                Err(ExpandError::BadChar('|')),
                Err(ExpandError::BadChar('{'))
            ]
        );
    }

    #[test]
    fn command_substitution_runs_in_a_shell() {
        let template = Template::parse("$(echo hi; echo) `echo there`").unwrap();
        assert!(template.needs_shell());
        assert_eq!(template.expand(&snapshot()).unwrap(), "hi there");
    }

    #[test]
    fn shell_sees_imv_variables() {
        assert_eq!(
            expand(r#""$(echo "$imvr_current_file")" [$(echo $imvr_width)]"#),
            "/pics/cat.png [640]"
        );
    }

    #[test]
    fn shell_path_keeps_quoting_glob_joining_and_word_removal() {
        assert_eq!(
            expand(r#""it's"  $(true)  "a  $(echo b)" [z]  $$  ${imvr_nope:-z}"#),
            "it's a  b [z]  4242  z"
        );
    }

    #[test]
    fn arithmetic_and_tilde_expand_in_the_shell() {
        let home = std::env::var("HOME").unwrap();
        assert_eq!(expand("$((2*3)) ~"), format!("6 {home}"));
    }

    #[test]
    fn shell_syntax_error_is_an_error() {
        let template = Template::parse("$(if)").unwrap();
        assert!(matches!(
            template.expand(&snapshot()),
            Err(ExpandError::Shell(_))
        ));
    }

    #[test]
    fn words_split_on_blanks_and_honour_quotes() {
        assert_eq!(
            expand_words(r#"a.png  "b c.png" d\ e.png ''"#, &snapshot()).unwrap(),
            ["a.png", "b c.png", "d e.png", ""]
        );
    }

    #[test]
    fn words_split_unquoted_variables_on_blanks() {
        let spaced = Snapshot {
            current_file: "/pics/my cat.png",
            ..snapshot()
        };
        assert_eq!(
            expand_words(r#"$imvr_current_file "$imvr_current_file""#, &spaced).unwrap(),
            ["/pics/my", "cat.png", "/pics/my cat.png"]
        );
    }

    #[test]
    fn words_expand_globs_and_keep_unmatched_patterns() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["b.png", "a.png", "c.jpg"] {
            std::fs::write(dir.path().join(name), "").unwrap();
        }
        let dir = dir.path().display();
        assert_eq!(
            expand_words(&format!("'{dir}'/*.png '{dir}'/*.gif"), &snapshot()).unwrap(),
            [
                format!("{dir}/a.png"),
                format!("{dir}/b.png"),
                format!("{dir}/*.gif")
            ]
        );
    }

    #[test]
    fn words_expand_tilde() {
        let home = std::env::var("HOME").unwrap();
        assert_eq!(
            expand_words("~/x.png", &snapshot()).unwrap(),
            [format!("{home}/x.png")]
        );
    }

    #[test]
    fn words_reject_unquoted_operator() {
        assert_eq!(
            expand_words("a.png; rm b", &snapshot()),
            Err(ExpandError::BadChar(';'))
        );
    }

    #[test]
    fn unterminated_quote_is_an_error() {
        assert_eq!(Template::parse(r#""a"#), Err(ExpandError::Syntax));
    }
}
