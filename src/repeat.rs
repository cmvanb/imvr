//! Key repeat, driven by key press, key release, and focus events.
//!
//! Wayland leaves key repeat to the client. imv armed a repeat timer after
//! a display roundtrip that could already have dispatched the key's release,
//! so a quick tap while the viewer lagged repeated forever. It also ignored
//! focus loss. Here the held key is the only state: release and focus loss
//! clear it, and a repeat is due only while it exists, so a released key
//! cannot repeat whatever order events arrive in.
//!
//! The event loop feeds events in, arms one timer for [`KeyRepeat::deadline`],
//! and calls [`KeyRepeat::poll`] when it fires.

use std::time::{Duration, Instant};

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

impl RepeatRate {
    /// Converts `wl_keyboard.repeat_info`: `rate` repeats per second after
    /// `delay` milliseconds. A rate of zero or less disables repeat.
    pub fn from_wayland(rate: i32, delay: i32) -> Self {
        match u32::try_from(rate) {
            Ok(rate) if rate > 0 => Self::Enabled {
                delay: Duration::from_millis(u64::try_from(delay).unwrap_or(0)),
                interval: Duration::from_secs(1) / rate,
            },
            _ => Self::Disabled,
        }
    }
}

/// Repeat state for one keyboard. `K` identifies a key, such as its keycode.
#[derive(Debug)]
pub struct KeyRepeat<K> {
    rate: RepeatRate,
    held: Option<Held<K>>,
}

#[derive(Debug)]
struct Held<K> {
    key: K,
    due: Instant,
}

impl<K: Copy + Eq> KeyRepeat<K> {
    /// Creates repeat state with no key held.
    pub fn new(rate: RepeatRate) -> Self {
        Self { rate, held: None }
    }

    /// Records a key press at `now`. If `repeats` is true, as the keymap
    /// decides per key, this key becomes the repeating key. A press of a
    /// non-repeating key, such as a modifier, leaves the held key alone.
    pub fn press(&mut self, key: K, repeats: bool, now: Instant) {
        if !repeats {
            return;
        }
        if let RepeatRate::Enabled { delay, .. } = self.rate {
            self.held = Some(Held {
                key,
                due: now + delay,
            });
        }
    }

    /// Records a key release. Releasing the repeating key stops the repeat.
    pub fn release(&mut self, key: K) {
        if self.held.as_ref().is_some_and(|h| h.key == key) {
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

    /// Returns the repeating key if a repeat is due at `now`, and schedules
    /// the next one an interval after `now`. A late call yields one repeat,
    /// not a burst for every missed interval, so lag never queues extra
    /// key presses.
    pub fn poll(&mut self, now: Instant) -> Option<K> {
        let RepeatRate::Enabled { interval, .. } = self.rate else {
            return None;
        };
        let held = self.held.as_mut()?;
        if now < held.due {
            return None;
        }
        held.due = now + interval;
        Some(held.key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    const DELAY: Duration = Duration::from_millis(600);
    const INTERVAL: Duration = Duration::from_millis(40);

    fn repeat() -> KeyRepeat<u32> {
        KeyRepeat::new(RepeatRate::Enabled {
            delay: DELAY,
            interval: INTERVAL,
        })
    }

    #[test]
    fn held_key_repeats_once_delay_has_passed() {
        let t0 = Instant::now();
        let mut r = repeat();
        r.press(36, true, t0);
        assert_eq!(r.poll(t0 + DELAY), Some(36));
    }

    #[test]
    fn repeat_waits_one_interval_after_previous_repeat() {
        let t0 = Instant::now();
        let mut r = repeat();
        r.press(36, true, t0);
        r.poll(t0 + DELAY);
        let early = r.poll(t0 + DELAY + INTERVAL - Duration::from_millis(1));
        let on_time = r.poll(t0 + DELAY + INTERVAL);
        assert_eq!((early, on_time), (None, Some(36)));
    }

    #[test]
    fn tap_handled_in_one_batch_never_repeats() {
        let t0 = Instant::now();
        let mut r = repeat();
        r.press(36, true, t0);
        r.release(36);
        assert_eq!(r.poll(t0 + Duration::from_secs(60)), None);
    }

    #[test]
    fn losing_focus_while_key_is_held_stops_repeat() {
        let t0 = Instant::now();
        let mut r = repeat();
        r.press(36, true, t0);
        r.leave();
        assert_eq!(r.poll(t0 + Duration::from_secs(60)), None);
    }

    #[test]
    fn key_the_keymap_marks_non_repeating_never_repeats() {
        let t0 = Instant::now();
        let mut r = repeat();
        r.press(50, false, t0);
        assert_eq!(r.poll(t0 + DELAY), None);
    }

    #[test]
    fn pressing_non_repeating_key_keeps_held_key_repeating() {
        let t0 = Instant::now();
        let mut r = repeat();
        r.press(36, true, t0);
        r.press(50, false, t0);
        assert_eq!(r.poll(t0 + DELAY), Some(36));
    }

    #[test]
    fn late_poll_yields_one_repeat_instead_of_a_burst() {
        let t0 = Instant::now();
        let mut r = repeat();
        r.press(36, true, t0);
        let stalled = t0 + Duration::from_secs(5);
        let first = r.poll(stalled);
        let second = r.poll(stalled);
        assert_eq!((first, second), (Some(36), None));
    }

    #[test]
    fn releasing_another_key_keeps_held_key_repeating() {
        let t0 = Instant::now();
        let mut r = repeat();
        r.press(36, true, t0);
        r.release(50);
        assert_eq!(r.poll(t0 + DELAY), Some(36));
    }

    #[test]
    fn wayland_rate_zero_disables_repeat() {
        assert_eq!(RepeatRate::from_wayland(0, 600), RepeatRate::Disabled);
    }

    #[test]
    fn wayland_rate_converts_to_delay_and_interval() {
        assert_eq!(
            RepeatRate::from_wayland(25, 600),
            RepeatRate::Enabled {
                delay: DELAY,
                interval: INTERVAL
            }
        );
    }

    #[test]
    fn disabling_repeat_stops_held_key() {
        let t0 = Instant::now();
        let mut r = repeat();
        r.press(36, true, t0);
        r.set_rate(RepeatRate::Disabled);
        assert_eq!(r.poll(t0 + DELAY), None);
    }

    #[test]
    fn deadline_tracks_next_repeat_and_clears_on_release() {
        let t0 = Instant::now();
        let mut r = repeat();
        let idle = r.deadline();
        r.press(36, true, t0);
        let held = r.deadline();
        r.release(36);
        assert_eq!((idle, held, r.deadline()), (None, Some(t0 + DELAY), None));
    }
}
