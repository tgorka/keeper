//! Which side a key that is down belongs to (AA/AD-8): keeper's page or the view
//! laid over it. A key pressed in one is never heard by the other, however long
//! it is held: the engine gives the first event a page hears of it as a fresh
//! press, so a held Enter would press whatever the view has the focus on
//! (measured).
//!
//! Pure, so a table proves it; the ground hears the keys.

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// A key heard of within this is still down: longer than a desktop waits before
/// it repeats one. Its release may have gone to another program.
const DOWN: Duration = Duration::from_secs(2);

/// How long after the shell brought up a window its first presses are taken for
/// keys held since before: they may have been pressed in any window.
const QUIET: Duration = Duration::from_millis(700);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Side {
    Keeper,
    View,
}

#[derive(Clone, Copy)]
struct Key {
    /// Whose page heard it; no page did when keeper took it.
    side: Option<Side>,
    at: Instant,
}

#[derive(Default)]
pub(crate) struct Keys {
    down: HashMap<u16, Key>,
    /// Until then the view hears no key pressed anew.
    quiet: Option<Instant>,
    /// Nor does keeper's page.
    all_quiet: Option<Instant>,
}

impl Keys {
    /// `key` is pressed, or repeats, where `side` has the focus: whether its
    /// page is to hear it.
    pub(crate) fn pressed(&mut self, key: u16, side: Side, now: Instant) -> bool {
        self.down
            .retain(|_, key| now.saturating_duration_since(key.at) < DOWN);
        if let Some(key) = self.down.get_mut(&key) {
            key.at = now;
            return key.side == Some(side);
        }
        let within = |until: Option<Instant>| until.is_some_and(|until| now < until);
        let quiet = within(self.all_quiet) || (side == Side::View && within(self.quiet));
        let side = (!quiet).then_some(side);
        self.down.insert(key, Key { side, at: now });
        !quiet
    }

    /// keeper took `key`: no page hears it until it is pressed anew.
    pub(crate) fn take(&mut self, key: u16) {
        if let Some(key) = self.down.get_mut(&key) {
            key.side = None;
        }
    }

    /// `key` is let go where `side` has the focus: whether its page is to hear
    /// it.
    pub(crate) fn released(&mut self, key: u16, side: Side) -> bool {
        self.down
            .remove(&key)
            .is_none_or(|key| key.side == Some(side))
    }

    /// The shell brings up the view's own window now.
    pub(crate) fn brought_up(&mut self, now: Instant) {
        self.quiet = Some(now + QUIET);
    }

    /// The view's page is on its way, or came just now: it hears no key that
    /// went down before it was there, one the page before it heard among them.
    pub(crate) fn page_comes(&mut self, now: Instant) {
        self.brought_up(now);
        for key in self.down.values_mut() {
            key.side = key.side.filter(|side| *side != Side::View);
        }
    }

    /// keeper's own window comes up now, over whatever program the person was
    /// in: what is held or typed there is for neither page.
    pub(crate) fn raised(&mut self, now: Instant) {
        self.all_quiet = Some(now + QUIET);
    }
}

#[cfg(test)]
mod tests {
    use super::Side::{Keeper, View};
    use super::*;

    const ENTER: u16 = 36;
    const F6: u16 = 72;

    /// A clock in milliseconds.
    fn clock() -> impl Fn(u64) -> Instant {
        let start = Instant::now();
        move |ms| start + Duration::from_millis(ms)
    }

    /// Enter goes down in keeper, the view gets the focus: however long it is
    /// held the view hears nothing of it, and the next press is the view's.
    #[test]
    fn a_key_held_since_before_is_not_heard_by_the_view() {
        let (at, mut keys) = (clock(), Keys::default());
        assert!(keys.pressed(ENTER, Keeper, at(0)));
        for ms in [660, 700, 740, 2_500, 4_400] {
            assert!(!keys.pressed(ENTER, View, at(ms)), "{ms}");
        }
        assert!(!keys.released(ENTER, View));
        assert!(keys.pressed(ENTER, View, at(4_500)));
        assert!(keys.pressed(ENTER, View, at(5_000)), "held in the view");
        // And the other way: the view was hidden under a held key.
        assert!(!keys.pressed(ENTER, Keeper, at(5_040)));
        assert!(!keys.released(ENTER, Keeper));
        assert!(keys.pressed(ENTER, Keeper, at(5_100)));
        assert!(keys.released(ENTER, Keeper));
    }

    /// A key keeper took is heard by neither page, repeats and release among
    /// it; pressed anew it is a key again.
    #[test]
    fn a_taken_key_is_heard_by_nobody() {
        let (at, mut keys) = (clock(), Keys::default());
        assert!(keys.pressed(F6, View, at(0)));
        keys.take(F6);
        assert!(!keys.pressed(F6, View, at(500)));
        assert!(!keys.pressed(F6, Keeper, at(540)));
        assert!(!keys.released(F6, Keeper));
        assert!(keys.pressed(F6, View, at(600)));
    }

    /// A release that went to another program is not waited for for ever.
    #[test]
    fn a_key_last_heard_of_long_ago_is_up() {
        let (at, mut keys) = (clock(), Keys::default());
        assert!(keys.pressed(ENTER, Keeper, at(0)));
        assert!(keys.pressed(ENTER, View, at(2_000)));
        assert!(keys.released(9, View), "one never heard of");
    }

    /// The view's own window comes up under a key held in any window of
    /// keeper's: it is not heard there, and one pressed a while after is.
    #[test]
    fn a_key_held_as_the_window_comes_up_is_not_heard() {
        let (at, mut keys) = (clock(), Keys::default());
        keys.brought_up(at(0));
        for ms in [540, 580, 1_500] {
            assert!(!keys.pressed(ENTER, View, at(ms)), "{ms}");
        }
        assert!(!keys.released(ENTER, View));
        assert!(keys.pressed(ENTER, View, at(1_600)));
        assert!(
            keys.pressed(F6, Keeper, at(100)),
            "keeper's page is not quiet"
        );
    }

    /// The view's own window is up long before its page: a key that goes down in
    /// it meanwhile, or that the page before heard, is not the page's however
    /// long it is held, and one pressed anew is.
    #[test]
    fn a_key_held_as_the_page_comes_is_not_heard_by_it() {
        const ONE: u16 = 10;
        let (at, mut keys) = (clock(), Keys::default());
        assert!(keys.pressed(ONE, View, at(0)));
        // Each press while the page is on its way says so first.
        for ms in [900, 1_400] {
            keys.page_comes(at(ms));
            assert!(!keys.pressed(ENTER, View, at(ms)), "{ms}");
            assert!(!keys.pressed(ONE, View, at(ms)), "{ms}");
        }
        keys.page_comes(at(1_500));
        for ms in [1_540, 2_190, 2_600] {
            assert!(!keys.pressed(ENTER, View, at(ms)), "{ms}");
            assert!(!keys.pressed(ONE, View, at(ms)), "{ms}");
        }
        assert!(!keys.released(ENTER, View));
        assert!(keys.pressed(ENTER, View, at(2_700)));
        // What is held in keeper's page stays keeper's.
        assert!(keys.pressed(F6, Keeper, at(2_700)));
        keys.page_comes(at(2_710));
        assert!(keys.pressed(F6, Keeper, at(2_720)));
    }

    /// A notice's press brings keeper's window up while Enter is held in
    /// another program: neither page hears it, however long it is held, and the
    /// next press is heard.
    #[test]
    fn a_key_held_as_the_main_window_comes_up_is_heard_by_neither_page() {
        for (first, then) in [(View, View), (Keeper, View), (Keeper, Keeper)] {
            let (at, mut keys) = (clock(), Keys::default());
            keys.raised(at(0));
            assert!(!keys.pressed(ENTER, first, at(40)));
            for ms in [80, 900, 2_000] {
                assert!(!keys.pressed(ENTER, then, at(ms)), "{ms}");
            }
            assert!(!keys.released(ENTER, then));
            assert!(keys.pressed(ENTER, then, at(2_100)));
        }
    }
}
