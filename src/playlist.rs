//! The ordered list of open image paths and the current selection.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::{self, BufRead, BufReader, Read};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use calloop::channel::Channel;
use thiserror::Error;

/// One image source in the playlist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// A file, stored canonicalized when it exists.
    File(PathBuf),
    /// Image data read from standard input, given as `-`.
    Stdin,
}

impl fmt::Display for Entry {
    /// Prints the path, or `-` for stdin, as `imv -l` and `$imvr_current_file` do.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(path) => write!(f, "{}", path.display()),
            Self::Stdin => f.write_str("-"),
        }
    }
}

/// Whether adding a directory descends into its subdirectories.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Recursion {
    /// Add only the files directly inside the directory.
    #[default]
    Flat,
    /// Add files in all nested subdirectories too.
    Recursive,
}

/// Whether more paths may still be added, which decides if a `-n` start
/// that matches nothing yet is worth retrying.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arrival {
    /// All paths are in the playlist.
    Complete,
    /// Paths are still arriving, as when they are read from stdin.
    Streaming,
}

/// The result of [`Playlist::select_start`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartOutcome {
    /// The starting entry is selected.
    Selected,
    /// Nothing matches yet; retry after more paths arrive.
    Pending,
    /// Nothing matches; imv logs "Invalid starting image".
    Invalid,
}

/// What standard input carries, decided by the path arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StdinRole {
    /// Paths come from the arguments only.
    Unused,
    /// No path arguments: read newline-separated paths from stdin with
    /// [`spawn_path_reader`] and add each one as it arrives.
    PathList,
    /// One argument is `-`: read all of stdin as the image data for
    /// [`Entry::Stdin`].
    ImageData,
}

/// Path arguments that cannot be satisfied.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InputError {
    /// More than one argument is `-`.
    #[error("Can't read image data from stdin twice")]
    StdinDataTwice,
}

/// Decides what stdin carries from the positional path arguments.
pub fn stdin_role<S: AsRef<OsStr>>(args: &[S]) -> Result<StdinRole, InputError> {
    match args.iter().filter(|a| a.as_ref() == "-").count() {
        _ if args.is_empty() => Ok(StdinRole::PathList),
        0 => Ok(StdinRole::Unused),
        1 => Ok(StdinRole::ImageData),
        _ => Err(InputError::StdinDataTwice),
    }
}

/// Reads newline-separated paths, skipping empty lines. Only the newline
/// is stripped; other whitespace is part of the path.
pub fn read_paths<R: BufRead>(reader: R) -> impl Iterator<Item = io::Result<PathBuf>> {
    reader.split(b'\n').filter_map(|line| match line {
        Ok(line) if line.is_empty() => None,
        Ok(line) => Some(Ok(PathBuf::from(OsString::from_vec(line)))),
        Err(e) => Some(Err(e)),
    })
}

/// Reads paths from `reader` on a background thread and sends each one
/// over the returned channel, which closes at end of input or on a read
/// error. Insert the channel into the calloop event loop.
pub fn spawn_path_reader<R: Read + Send + 'static>(reader: R) -> Channel<PathBuf> {
    let (sender, channel) = calloop::channel::channel();
    std::thread::spawn(move || {
        for path in read_paths(BufReader::new(reader)).map_while(Result::ok) {
            if sender.send(path).is_err() {
                break;
            }
        }
    });
    channel
}

/// Parses an optionally signed decimal prefix the way C `strtol` does,
/// ignoring trailing text.
fn leading_integer(s: &str) -> Option<i64> {
    let s = s.trim_start();
    let (sign, rest) = match s.as_bytes().first() {
        Some(b'-') => (-1, &s[1..]),
        Some(b'+') => (1, &s[1..]),
        _ => (1, s),
    };
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    Some(
        rest[..digits]
            .parse::<i64>()
            .unwrap_or(i64::MAX)
            .saturating_mul(sign),
    )
}

/// The ordered list of entries and which one is shown.
#[derive(Debug, Default)]
pub struct Playlist {
    entries: Vec<Entry>,
    current: usize,
    direction: Direction,
    changed: bool,
    wrapped: bool,
    loaded_at: Option<SystemTime>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Direction {
    #[default]
    Forward,
    Backward,
}

impl Playlist {
    /// An empty playlist.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `path`: `-` adds stdin, a directory adds its files, anything else
    /// is added as a file whether or not it exists.
    pub fn add(&mut self, path: impl AsRef<Path>, recursion: Recursion) {
        let path = path.as_ref();
        if path.as_os_str() == "-" {
            self.push(Entry::Stdin);
        } else if path.is_dir() {
            self.add_dir(path, recursion, &mut Vec::new());
        } else {
            self.push_file(path);
        }
    }

    fn add_dir(&mut self, dir: &Path, recursion: Recursion, ancestors: &mut Vec<PathBuf>) {
        let Ok(canonical) = dir.canonicalize() else {
            return;
        };
        // A symlink back to an ancestor would otherwise recurse forever.
        if ancestors.contains(&canonical) {
            return;
        }
        let Ok(read_dir) = std::fs::read_dir(dir) else {
            return;
        };
        let mut names: Vec<_> = read_dir
            .filter_map(|e| e.ok())
            .map(|e| e.file_name())
            .collect();
        names.sort_by(|a, b| a.as_encoded_bytes().cmp(b.as_encoded_bytes()));

        ancestors.push(canonical);
        for name in names {
            let child = dir.join(name);
            let Ok(metadata) = child.metadata() else {
                continue;
            };
            if !metadata.is_dir() {
                self.push_file(&child);
            } else if recursion == Recursion::Recursive {
                self.add_dir(&child, recursion, ancestors);
            }
        }
        ancestors.pop();
    }

    fn push_file(&mut self, path: &Path) {
        let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        self.push(Entry::File(path));
    }

    fn push(&mut self, entry: Entry) {
        self.entries.push(entry);
        if self.entries.len() == 1 {
            self.current = 0;
            self.changed = true;
        }
    }

    /// All entries in order, as `-l` lists them at exit.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The selected entry, or `None` when the playlist is empty.
    pub fn current(&self) -> Option<&Entry> {
        self.entries.get(self.current)
    }

    /// The zero-based index of the selected entry; 0 when empty.
    pub fn index(&self) -> usize {
        self.current
    }

    /// Moves the selection `delta` entries forward, or backward when
    /// negative, wrapping around either end, as `next` and `prev` do.
    pub fn step(&mut self, delta: i64) {
        let len = self.entries.len() as i64;
        if len == 0 || delta == 0 {
            return;
        }
        let delta = if delta.unsigned_abs() > 1 {
            delta % len
        } else {
            delta
        };

        let previous = self.current;
        let mut target = self.current as i64 + delta;
        if target >= len {
            target -= len;
            self.wrapped = true;
        } else if target < 0 {
            target += len;
            self.wrapped = true;
        }
        self.current = target as usize;
        self.direction = if delta < 0 {
            Direction::Backward
        } else {
            Direction::Forward
        };
        self.changed |= previous != self.current;
    }

    /// Selects an entry by the `goto` command's index: 1 is the first entry,
    /// -1 the last, 0 the first. Out-of-range indices clamp to either end.
    pub fn goto(&mut self, index: i64) {
        self.select(if index > 0 { index - 1 } else { index });
    }

    fn select(&mut self, index: i64) {
        let len = self.entries.len() as i64;
        if len == 0 {
            return;
        }
        let index = if index < 0 { index + len } else { index }.clamp(0, len - 1) as usize;
        let previous = self.current;
        self.current = index;
        self.changed |= previous != index;
        self.direction = if index >= previous {
            Direction::Forward
        } else {
            Direction::Backward
        };
    }

    /// Removes the entry at zero-based `index`, as `close` does and as the app
    /// does for an entry that fails to load. When it was selected, the
    /// selection moves on in the direction of the last move.
    pub fn remove(&mut self, index: usize) {
        if index >= self.entries.len() {
            return;
        }
        self.entries.remove(index);

        if index < self.current {
            self.current -= 1;
        } else if index == self.current {
            match self.direction {
                Direction::Backward => self.step(-1),
                Direction::Forward if self.current == self.entries.len() => {
                    self.current = 0;
                    self.wrapped = true;
                }
                Direction::Forward => {}
            }
            self.changed = true;
        }
    }

    /// Removes every entry, as `close all` does.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.current = 0;
        self.changed = true;
    }

    /// The index of the entry `spec` names: first an entry `spec` resolves
    /// to, then an entry whose file name is `spec`.
    pub fn find(&self, spec: &str) -> Option<usize> {
        let files = || {
            self.entries
                .iter()
                .enumerate()
                .filter_map(|(i, e)| match e {
                    Entry::File(path) => Some((i, path)),
                    Entry::Stdin => None,
                })
        };
        if let Ok(resolved) = Path::new(spec).canonicalize()
            && let Some((i, _)) = files().find(|(_, path)| **path == resolved)
        {
            return Some(i);
        }
        files()
            .find(|(_, path)| path.file_name().is_some_and(|name| name == spec))
            .map(|(i, _)| i)
    }

    /// Selects the starting entry given by `-n`: a path as [`Self::find`]
    /// matches it, or a one-based index.
    pub fn select_start(&mut self, spec: &str, arrival: Arrival) -> StartOutcome {
        if let Some(index) = self.find(spec) {
            self.select(index as i64);
            return StartOutcome::Selected;
        }
        match (leading_integer(spec), arrival) {
            (Some(n), _) if n < 1 => StartOutcome::Invalid,
            (Some(_), Arrival::Complete) if self.entries.is_empty() => StartOutcome::Invalid,
            (Some(n), Arrival::Streaming) if n > self.entries.len() as i64 => StartOutcome::Pending,
            (Some(n), _) => {
                self.select(n - 1);
                StartOutcome::Selected
            }
            (None, Arrival::Streaming) => StartOutcome::Pending,
            (None, Arrival::Complete) => StartOutcome::Invalid,
        }
    }

    /// Reports whether navigation ever wrapped past either end, which ends
    /// the app when `loop_input` is off.
    pub fn wrapped(&self) -> bool {
        self.wrapped
    }

    /// Reports whether the selection changed since the last call, so the app
    /// loads the newly selected entry.
    pub fn take_changed(&mut self) -> bool {
        let changed = std::mem::take(&mut self.changed);
        if changed {
            self.loaded_at = Some(SystemTime::now());
        }
        changed
    }

    /// Reports whether the selected file was modified since it was last
    /// selected or reported, so the app reloads it. Call it from a timer;
    /// imv checks once per second.
    pub fn poll_modified(&mut self) -> bool {
        let Some(Entry::File(path)) = self.current() else {
            return false;
        };
        let Ok(modified) = path.metadata().and_then(|m| m.modified()) else {
            return false;
        };
        if self.loaded_at.is_some_and(|loaded| modified <= loaded) {
            return false;
        }
        self.loaded_at = Some(modified);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;
    use std::time::Duration;

    fn touch(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, b"x").unwrap();
        path
    }

    #[test]
    fn adding_a_file_selects_it_by_its_canonical_path() {
        let dir = tempfile::tempdir().unwrap();
        let file = touch(dir.path(), "a.png");
        let mut playlist = Playlist::new();

        playlist.add(dir.path().join(".").join("a.png"), Recursion::Flat);

        assert_eq!(
            playlist.current(),
            Some(&Entry::File(file.canonicalize().unwrap()))
        );
        assert!(playlist.take_changed());
    }

    #[test]
    fn adding_a_missing_path_keeps_it_verbatim() {
        let mut playlist = Playlist::new();

        playlist.add("no/such/file.png", Recursion::Flat);

        assert_eq!(
            playlist.current(),
            Some(&Entry::File(PathBuf::from("no/such/file.png")))
        );
    }

    #[test]
    fn adding_dash_adds_stdin() {
        let mut playlist = Playlist::new();

        playlist.add("-", Recursion::Flat);

        assert_eq!(playlist.current(), Some(&Entry::Stdin));
        assert_eq!(playlist.current().unwrap().to_string(), "-");
    }

    fn names(playlist: &Playlist, root: &Path) -> Vec<String> {
        let root = root.canonicalize().unwrap();
        playlist
            .entries()
            .iter()
            .map(|entry| match entry {
                Entry::File(path) => path.strip_prefix(&root).unwrap().display().to_string(),
                Entry::Stdin => "-".to_owned(),
            })
            .collect()
    }

    #[test]
    fn adding_a_directory_adds_its_files_in_byte_order_including_hidden() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["b.png", "B.png", ".hidden.png", "a.png", "_x.png"] {
            touch(dir.path(), name);
        }
        fs::create_dir(dir.path().join("sub")).unwrap();
        touch(&dir.path().join("sub"), "c.png");
        let mut playlist = Playlist::new();

        playlist.add(dir.path(), Recursion::Flat);

        assert_eq!(
            names(&playlist, dir.path()),
            [".hidden.png", "B.png", "_x.png", "a.png", "b.png"]
        );
    }

    #[test]
    fn recursive_add_descends_depth_first_in_sorted_order() {
        let dir = tempfile::tempdir().unwrap();
        touch(dir.path(), "a.png");
        fs::create_dir_all(dir.path().join("m/n")).unwrap();
        touch(&dir.path().join("m"), "b.png");
        touch(&dir.path().join("m/n"), "c.png");
        touch(dir.path(), "z.png");
        let mut playlist = Playlist::new();

        playlist.add(dir.path(), Recursion::Recursive);

        assert_eq!(
            names(&playlist, dir.path()),
            ["a.png", "m/b.png", "m/n/c.png", "z.png"]
        );
    }

    #[test]
    fn adding_the_same_file_twice_keeps_both_entries() {
        let dir = tempfile::tempdir().unwrap();
        let file = touch(dir.path(), "a.png");
        let mut playlist = Playlist::new();

        playlist.add(&file, Recursion::Flat);
        playlist.add(&file, Recursion::Flat);

        assert_eq!(names(&playlist, dir.path()), ["a.png", "a.png"]);
    }

    #[test]
    fn directory_expansion_skips_broken_symlinks_and_symlink_cycles() {
        let dir = tempfile::tempdir().unwrap();
        touch(dir.path(), "a.png");
        std::os::unix::fs::symlink("missing.png", dir.path().join("broken.png")).unwrap();
        std::os::unix::fs::symlink(".", dir.path().join("loop")).unwrap();
        let mut playlist = Playlist::new();

        playlist.add(dir.path(), Recursion::Recursive);

        assert_eq!(names(&playlist, dir.path()), ["a.png"]);
    }

    fn playlist_of(len: usize) -> Playlist {
        let mut playlist = Playlist::new();
        for i in 0..len {
            playlist.add(format!("missing-{i}"), Recursion::Flat);
        }
        playlist.take_changed();
        playlist
    }

    #[test]
    fn step_forward_moves_to_the_next_entry() {
        let mut playlist = playlist_of(3);

        playlist.step(1);

        assert_eq!(playlist.index(), 1);
        assert!(playlist.take_changed());
        assert!(!playlist.wrapped());
    }

    #[test]
    fn step_back_from_the_first_entry_wraps_to_the_last() {
        let mut playlist = playlist_of(3);

        playlist.step(-1);

        assert_eq!(playlist.index(), 2);
        assert!(playlist.wrapped());
    }

    #[test]
    fn step_past_the_end_wraps_and_flags_it() {
        let mut playlist = playlist_of(3);
        playlist.step(2);

        playlist.step(1);

        assert_eq!(playlist.index(), 0);
        assert!(playlist.wrapped());
    }

    #[test]
    fn large_steps_reduce_modulo_the_length() {
        let mut playlist = playlist_of(3);

        playlist.step(5);
        assert_eq!(playlist.index(), 2);
        assert!(!playlist.wrapped());

        playlist.step(-4);
        assert_eq!(playlist.index(), 1);
    }

    #[test]
    fn step_by_a_multiple_of_the_length_keeps_the_selection_unchanged() {
        let mut playlist = playlist_of(3);

        playlist.step(3);
        playlist.step(0);

        assert_eq!(playlist.index(), 0);
        assert!(!playlist.take_changed());
    }

    #[test]
    fn step_on_a_single_entry_wraps_without_changing() {
        let mut playlist = playlist_of(1);

        playlist.step(1);

        assert!(playlist.wrapped());
        assert!(!playlist.take_changed());
    }

    #[test]
    fn step_on_an_empty_playlist_does_nothing() {
        let mut playlist = Playlist::new();

        playlist.step(1);

        assert_eq!(playlist.current(), None);
        assert!(!playlist.wrapped());
    }

    #[test]
    fn goto_positive_index_is_one_based() {
        let mut playlist = playlist_of(4);

        playlist.goto(2);

        assert_eq!(playlist.index(), 1);
        assert!(playlist.take_changed());
    }

    #[test]
    fn goto_negative_index_selects_from_end() {
        let mut playlist = playlist_of(4);

        playlist.goto(-1);
        assert_eq!(playlist.index(), 3);

        playlist.goto(-3);
        assert_eq!(playlist.index(), 1);
    }

    #[test]
    fn goto_zero_selects_the_first_entry() {
        let mut playlist = playlist_of(4);
        playlist.goto(3);

        playlist.goto(0);

        assert_eq!(playlist.index(), 0);
    }

    #[test]
    fn goto_out_of_range_clamps_to_either_end() {
        let mut playlist = playlist_of(4);

        playlist.goto(99);
        assert_eq!(playlist.index(), 3);

        playlist.goto(-99);
        assert_eq!(playlist.index(), 0);
        assert!(!playlist.wrapped());
    }

    #[test]
    fn goto_the_current_entry_reports_no_change() {
        let mut playlist = playlist_of(4);

        playlist.goto(1);

        assert!(!playlist.take_changed());
    }

    #[test]
    fn selecting_the_current_entry_keeps_a_pending_load() {
        let dir = tempfile::tempdir().unwrap();
        let mut playlist = Playlist::new();
        playlist.add(touch(dir.path(), "a.png"), Recursion::Flat);
        playlist.add(touch(dir.path(), "b.png"), Recursion::Flat);

        playlist.select_start("1", Arrival::Complete);

        assert!(playlist.take_changed());
    }

    #[test]
    fn goto_on_an_empty_playlist_does_nothing() {
        let mut playlist = Playlist::new();

        playlist.goto(-1);

        assert_eq!(playlist.current(), None);
        assert!(!playlist.take_changed());
    }

    fn missing(i: usize) -> Entry {
        Entry::File(PathBuf::from(format!("missing-{i}")))
    }

    #[test]
    fn removing_the_current_entry_selects_the_next_one() {
        let mut playlist = playlist_of(3);

        playlist.remove(0);

        assert_eq!(playlist.current(), Some(&missing(1)));
        assert!(playlist.take_changed());
        assert!(!playlist.wrapped());
    }

    #[test]
    fn removing_the_current_last_entry_wraps_to_the_first() {
        let mut playlist = playlist_of(3);
        playlist.goto(-1);

        playlist.remove(2);

        assert_eq!(playlist.current(), Some(&missing(0)));
        assert!(playlist.wrapped());
    }

    #[test]
    fn removing_the_current_entry_after_moving_back_selects_the_previous_one() {
        let mut playlist = playlist_of(4);
        playlist.goto(3);
        playlist.step(-1);

        playlist.remove(1);

        assert_eq!(playlist.current(), Some(&missing(0)));
        assert!(!playlist.wrapped());
    }

    #[test]
    fn removing_an_earlier_entry_keeps_the_current_one_selected() {
        let mut playlist = playlist_of(3);
        playlist.goto(3);
        playlist.take_changed();

        playlist.remove(0);

        assert_eq!(playlist.current(), Some(&missing(2)));
        assert_eq!(playlist.index(), 1);
        assert!(!playlist.take_changed());
    }

    #[test]
    fn removing_a_later_entry_keeps_the_current_one_selected() {
        let mut playlist = playlist_of(3);

        playlist.remove(2);

        assert_eq!(playlist.current(), Some(&missing(0)));
        assert!(!playlist.take_changed());
    }

    #[test]
    fn removing_the_only_entry_empties_the_playlist_and_flags_a_wrap() {
        let mut playlist = playlist_of(1);

        playlist.remove(0);

        assert_eq!(playlist.current(), None);
        assert!(playlist.take_changed());
        assert!(playlist.wrapped());
    }

    #[test]
    fn removing_an_out_of_range_index_does_nothing() {
        let mut playlist = playlist_of(2);

        playlist.remove(2);

        assert_eq!(playlist.entries().len(), 2);
        assert!(!playlist.take_changed());
    }

    #[test]
    fn clearing_empties_the_playlist() {
        let mut playlist = playlist_of(3);
        playlist.goto(2);

        playlist.clear();

        assert!(playlist.entries().is_empty());
        assert_eq!(playlist.index(), 0);
        assert!(playlist.take_changed());
    }

    #[test]
    fn find_matches_a_path_that_resolves_to_an_entry() {
        let dir = tempfile::tempdir().unwrap();
        touch(dir.path(), "a.png");
        touch(dir.path(), "b.png");
        let mut playlist = Playlist::new();
        playlist.add(dir.path(), Recursion::Flat);

        let spec = dir.path().join(".").join("b.png");

        assert_eq!(playlist.find(spec.to_str().unwrap()), Some(1));
    }

    #[test]
    fn find_falls_back_to_the_file_name() {
        let mut playlist = playlist_of(3);
        playlist.add("some/dir/pic.jpg", Recursion::Flat);

        assert_eq!(playlist.find("pic.jpg"), Some(3));
        assert_eq!(playlist.find("other.jpg"), None);
    }

    #[test]
    fn start_at_a_path_selects_it() {
        let mut playlist = playlist_of(3);

        let outcome = playlist.select_start("missing-2", Arrival::Complete);

        assert_eq!(outcome, StartOutcome::Selected);
        assert_eq!(playlist.index(), 2);
    }

    #[test]
    fn start_at_a_number_selects_by_one_based_index() {
        let mut playlist = playlist_of(3);

        let outcome = playlist.select_start("2", Arrival::Complete);

        assert_eq!(outcome, StartOutcome::Selected);
        assert_eq!(playlist.index(), 1);
    }

    #[test]
    fn start_at_a_number_past_the_end_selects_the_last_entry() {
        let mut playlist = playlist_of(3);

        let outcome = playlist.select_start("9", Arrival::Complete);

        assert_eq!(outcome, StartOutcome::Selected);
        assert_eq!(playlist.index(), 2);
    }

    #[test]
    fn start_waits_while_paths_are_still_streaming_in() {
        let mut playlist = playlist_of(3);

        assert_eq!(
            playlist.select_start("9", Arrival::Streaming),
            StartOutcome::Pending
        );
        assert_eq!(
            playlist.select_start("later.png", Arrival::Streaming),
            StartOutcome::Pending
        );
        assert_eq!(playlist.index(), 0);
    }

    #[test]
    fn start_rejects_an_unknown_path_or_non_positive_number() {
        let mut playlist = playlist_of(3);

        for spec in ["later.png", "0", "-2"] {
            assert_eq!(
                playlist.select_start(spec, Arrival::Complete),
                StartOutcome::Invalid,
                "{spec}"
            );
        }
        assert_eq!(
            playlist.select_start("0", Arrival::Streaming),
            StartOutcome::Invalid
        );
    }

    fn set_mtime(path: &Path, time: SystemTime) {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(time)
            .unwrap();
    }

    #[test]
    fn current_file_counts_as_modified_once_its_mtime_moves_past_the_load() {
        let dir = tempfile::tempdir().unwrap();
        let file = touch(dir.path(), "a.png");
        set_mtime(&file, SystemTime::now() - Duration::from_secs(3600));
        let mut playlist = Playlist::new();
        playlist.add(&file, Recursion::Flat);
        assert!(playlist.take_changed());

        assert!(!playlist.poll_modified());

        set_mtime(&file, SystemTime::now() + Duration::from_secs(3600));
        assert!(playlist.poll_modified());
        assert!(!playlist.poll_modified());
    }

    #[test]
    fn missing_or_stdin_entries_never_count_as_modified() {
        let mut playlist = Playlist::new();
        playlist.add("-", Recursion::Flat);
        playlist.add("missing", Recursion::Flat);
        playlist.take_changed();

        assert!(!playlist.poll_modified());
        playlist.step(1);
        assert!(!playlist.poll_modified());
    }

    #[test]
    fn stdin_supplies_paths_when_no_path_arguments_are_given() {
        assert_eq!(stdin_role::<&str>(&[]), Ok(StdinRole::PathList));
    }

    #[test]
    fn stdin_is_unused_when_paths_are_given() {
        assert_eq!(stdin_role(&["a.png", "dir"]), Ok(StdinRole::Unused));
    }

    #[test]
    fn dash_argument_reads_image_data_from_stdin() {
        assert_eq!(stdin_role(&["a.png", "-"]), Ok(StdinRole::ImageData));
    }

    #[test]
    fn dash_argument_given_twice_is_rejected() {
        assert_eq!(
            stdin_role(&["-", "a.png", "-"]),
            Err(InputError::StdinDataTwice)
        );
    }

    #[test]
    fn path_list_yields_one_path_per_non_empty_line() {
        let input = &b"a.png\n\nsome dir/b c.png\r\nlast.png"[..];

        let paths: Vec<PathBuf> = read_paths(input).map(Result::unwrap).collect();

        assert_eq!(
            paths,
            ["a.png", "some dir/b c.png\r", "last.png"].map(PathBuf::from)
        );
    }

    #[test]
    fn path_reader_delivers_paths_over_a_channel_then_closes() {
        let channel = spawn_path_reader(std::io::Cursor::new(b"a.png\nb.png\n".to_vec()));

        assert_eq!(channel.recv().unwrap(), PathBuf::from("a.png"));
        assert_eq!(channel.recv().unwrap(), PathBuf::from("b.png"));
        assert!(channel.recv().is_err());
    }
}
