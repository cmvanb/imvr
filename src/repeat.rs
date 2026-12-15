//! Key repeat, driven by key press, key release, and focus events.
//!
//! Wayland leaves key repeat to the client. The held key is the only state:
//! release and focus loss clear it, and a repeat is due only while it
//! exists. A released key therefore never repeats, whatever order events
//! arrive in, even when the viewer lags behind the compositor.
//!
//! The event loop feeds events in, arms one timer for [`KeyRepeat::deadline`],
//! and calls [`KeyRepeat::poll`] when it fires.

use std::time::{Duration, Instant};

use crate::window::KeyPress;

/// The compositor's key repeat setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepeatRate {
    /// Keys never repeat.
    Disabled,
    /// Held keys repeat.
    Enabled {
        /// Time from the press to the first repeat.
        delay: Duration,
        /// Time between repeats after the first.
        interval: Duration,
    },
}

/// Repeat state for one keyboard.
#[derive(Debug)]
pub struct KeyRepeat {
    rate: RepeatRate,
    held: Option<Held>,
}

#[derive(Debug)]
struct Held {
    press: KeyPress,
    due: Instant,
}

impl KeyRepeat {
    /// Creates repeat state with no key held.
    pub fn new(rate: RepeatRate) -> Self {
        Self { rate, held: None }
    }

    /// Records a key press at `now`. A key the keymap marks as repeating
    /// becomes the repeating key. A press of a non-repeating key, such as a
    /// modifier, leaves the held key alone.
    pub fn press(&mut self, press: KeyPress, now: Instant) {
        if !press.repeats {
            return;
        }
        if let RepeatRate::Enabled { delay, .. } = self.rate {
            self.held = Some(Held {
                press,
                due: now + delay,
            });
        }
    }

    /// Records a key release. Releasing the repeating key stops the repeat.
    pub fn release(&mut self, keycode: u32) {
        if self
            .held
            .as_ref()
            .is_some_and(|h| h.press.keycode == keycode)
        {
            self.held = None;
        }
    }

    /// Applies a new compositor setting. Disabling repeat stops the held key.
    pub fn set_rate(&mut self, rate: RepeatRate) {
        self.rate = rate;
        if rate == RepeatRate::Disabled {
            self.held = None;
        }
    }

    /// Records keyboard focus loss. The release goes to another surface, so
    /// the repeat stops here.
    pub fn leave(&mut self) {
        self.held = None;
    }

    /// When the next repeat is due, or `None` if no key is repeating.
    pub fn deadline(&self) -> Option<Instant> {
        self.held.as_ref().map(|h| h.due)
    }

    /// Returns the repeating key press if a repeat is due at `now`, and
    /// schedules the next one an interval after `now`. A late call yields
    /// one repeat, not a burst for every missed interval, so lag never
    /// queues extra key presses.
    pub fn poll(&mut self, now: Instant) -> Option<&KeyPress> {
        let RepeatRate::Enabled { interval, .. } = self.rate else {
            return None;
        };
        let held = self.held.as_mut()?;
        if now < held.due {
            return None;
        }
        held.due = now + interval;
        Some(&held.press)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::Modifiers;
    use std::time::{Duration, Instant};

    const DELAY: Duration = Duration::from_millis(600);
    const INTERVAL: Duration = Duration::from_millis(40);

    fn repeat() -> KeyRepeat {
        KeyRepeat::new(RepeatRate::Enabled {
            delay: DELAY,
            interval: INTERVAL,
        })
    }

    fn key(keycode: u32, repeats: bool) -> KeyPress {
        KeyPress {
            keycode,
            keysym: format!("key{keycode}"),
            text: String::new(),
            modifiers: Modifiers::default(),
            repeats,
        }
    }

    fn polled(r: &mut KeyRepeat, now: Instant) -> Option<u32> {
        r.poll(now).map(|press| press.keycode)
    }

    #[test]
    fn held_key_repeats_once_delay_has_passed() {
        let t0 = Instant::now();
        let mut r = repeat();
        r.press(key(36, true), t0);
        assert_eq!(r.poll(t0 + DELAY), Some(&key(36, true)));
    }

    #[test]
    fn repeat_waits_one_interval_after_previous_repeat() {
        let t0 = Instant::now();
        let mut r = repeat();
        r.press(key(36, true), t0);
        polled(&mut r, t0 + DELAY);
        let early = polled(&mut r, t0 + DELAY + INTERVAL - Duration::from_millis(1));
        let on_time = polled(&mut r, t0 + DELAY + INTERVAL);
        assert_eq!((early, on_time), (None, Some(36)));
    }

    #[test]
    fn tap_handled_in_one_batch_never_repeats() {
        let t0 = Instant::now();
        let mut r = repeat();
        r.press(key(36, true), t0);
        r.release(36);
        assert_eq!(polled(&mut r, t0 + Duration::from_secs(60)), None);
    }

    #[test]
    fn losing_focus_while_key_is_held_stops_repeat() {
        let t0 = Instant::now();
        let mut r = repeat();
        r.press(key(36, true), t0);
        r.leave();
        assert_eq!(polled(&mut r, t0 + Duration::from_secs(60)), None);
    }

    #[test]
    fn key_the_keymap_marks_non_repeating_never_repeats() {
        let t0 = Instant::now();
        let mut r = repeat();
        r.press(key(50, false), t0);
        assert_eq!(polled(&mut r, t0 + DELAY), None);
    }

    #[test]
    fn pressing_non_repeating_key_keeps_held_key_repeating() {
        let t0 = Instant::now();
        let mut r = repeat();
        r.press(key(36, true), t0);
        r.press(key(50, false), t0);
        assert_eq!(polled(&mut r, t0 + DELAY), Some(36));
    }

    #[test]
    fn late_poll_yields_one_repeat_instead_of_a_burst() {
        let t0 = Instant::now();
        let mut r = repeat();
        r.press(key(36, true), t0);
        let stalled = t0 + Duration::from_secs(5);
        let first = polled(&mut r, stalled);
        let second = polled(&mut r, stalled);
        assert_eq!((first, second), (Some(36), None));
    }

    #[test]
    fn releasing_another_key_keeps_held_key_repeating() {
        let t0 = Instant::now();
        let mut r = repeat();
        r.press(key(36, true), t0);
        r.release(50);
        assert_eq!(polled(&mut r, t0 + DELAY), Some(36));
    }

    #[test]
    fn disabling_repeat_stops_held_key() {
        let t0 = Instant::now();
        let mut r = repeat();
        r.press(key(36, true), t0);
        r.set_rate(RepeatRate::Disabled);
        assert_eq!(polled(&mut r, t0 + DELAY), None);
    }

    #[test]
    fn deadline_tracks_next_repeat_and_clears_on_release() {
        let t0 = Instant::now();
        let mut r = repeat();
        let idle = r.deadline();
        r.press(key(36, true), t0);
        let held = r.deadline();
        r.release(36);
        assert_eq!((idle, held, r.deadline()), (None, Some(t0 + DELAY), None));
    }
}
