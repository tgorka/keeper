//! Which side a key that is down belongs to (AA/AD-8): keeper's page or the view
//! laid over it. A key pressed in one is never heard by the other, however long
//! it is held: the engine gives the first event a page hears of it as a fresh
//! press, so a held Enter would press whatever the view has the focus on
//! (measured).
//!
//! Nor however late it comes back. A press its page did not use the engine hands
//! back to the window, as it was and with the time it had, once that page has
//! answered: the key may be up by then and the focus on the other side, and no
//! release follows. The view it comes from passes on, unheard, the next press it
//! gets; that is to be this one, or a key the person types there is lost (both
//! measured on 2.54.3).
//!
//! Pure, so a table proves it; the ground hears the keys.

use std::time::{Duration, Instant};

/// A key heard of within this is still down: longer than a desktop waits before
/// it repeats one. Its release may have gone to another program.
const DOWN: Duration = Duration::from_secs(2);

/// How long a hold is known after it was last heard of: a press is handed back as
/// late as its page answers.
const KNOWN: Duration = Duration::from_secs(30);

/// How long after the shell brought up a window its first presses are taken for
/// keys held since before: they may have been pressed in any window.
const QUIET: Duration = Duration::from_millis(700);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Side {
    Keeper,
    View,
}

/// A press as the window hears of it.
#[derive(Clone, Copy)]
pub(crate) struct Event {
    pub(crate) key: u16,
    /// Its own time; 0 where it has none.
    pub(crate) time: u32,
    /// Whether no repeat has the time of another event: a modifier does not
    /// repeat, and X11 gives each repeat a time of its own. Wayland gives it that
    /// of the press.
    pub(crate) single: bool,
}

/// What a press is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Press {
    /// The person pressed the key now, for the page that has the focus.
    Fresh,
    /// The key is held, and that page heard it before.
    Repeats,
    /// The engine handed it back: it is to go by the view of this side once
    /// more, wherever the focus is, and by no other.
    Back(Side),
    /// No page is to hear it.
    Other,
}

/// A key from its press to its release, and for a while after.
struct Hold {
    key: u16,
    /// Whose page heard it; no page did when keeper took it.
    side: Option<Side>,
    /// When it was last heard of.
    at: Instant,
    up: bool,
    /// The times its events had, from the first to the last.
    times: (u32, u32),
}

impl Hold {
    /// Whether an event of this time is one of its own. An event without a time
    /// (0) is known by none.
    fn had(&self, time: u32) -> bool {
        let (first, last) = self.times;
        // The clock of these times goes round every 50 days.
        time != 0 && first != 0 && time.wrapping_sub(first) <= last.wrapping_sub(first)
    }

    /// The key repeats where `side` has the focus.
    fn repeats(&mut self, time: u32, side: Side, now: Instant) -> Press {
        self.at = now;
        // Never back: a program that types for the person has times of its own.
        if time != 0 && time.wrapping_sub(self.times.1) < u32::MAX / 2 {
            self.times.1 = time;
        }
        if self.side == Some(side) {
            Press::Repeats
        } else {
            Press::Other
        }
    }
}

#[derive(Default)]
pub(crate) struct Keys {
    holds: Vec<Hold>,
    /// Until then the view hears no key pressed anew.
    quiet: Option<Instant>,
    /// Nor does keeper's page.
    all_quiet: Option<Instant>,
}

impl Keys {
    /// A press comes while `side` has the focus.
    pub(crate) fn pressed(&mut self, event: Event, side: Side, now: Instant) -> Press {
        let Event { key, time, single } = event;
        let since = |hold: &Hold| now.saturating_duration_since(hold.at);
        self.holds.retain(|hold| since(hold) < KNOWN);
        let known = |hold: &&mut Hold| hold.key == key && hold.had(time);
        if let Some(hold) = self.holds.iter_mut().find(known) {
            // Silence alone does not say that it is up: the window may have stood
            // still under a held key, and a repeat is no press handed back.
            if hold.up || single {
                return hold.side.map_or(Press::Other, Press::Back);
            }
            return hold.repeats(time, side, now);
        }
        let of_key = self.holds.iter_mut().filter(|hold| hold.key == key);
        for hold in of_key {
            if !hold.up && since(hold) < DOWN {
                return hold.repeats(time, side, now);
            }
            // It is pressed anew: its release went to another program.
            hold.up = true;
        }
        let within = |until: Option<Instant>| until.is_some_and(|until| now < until);
        let quiet = within(self.all_quiet) || (side == Side::View && within(self.quiet));
        self.holds.push(Hold {
            key,
            side: (!quiet).then_some(side),
            at: now,
            up: false,
            times: (time, time),
        });
        if quiet {
            Press::Other
        } else {
            Press::Fresh
        }
    }

    fn down(&mut self, key: u16) -> Option<&mut Hold> {
        let down = |hold: &&mut Hold| hold.key == key && !hold.up;
        self.holds.iter_mut().find(down)
    }

    /// keeper took `key`: no page hears it until it is pressed anew.
    pub(crate) fn take(&mut self, key: u16) {
        if let Some(hold) = self.down(key) {
            hold.side = None;
        }
    }

    /// `key` is let go where `side` has the focus: whether its page is to hear
    /// it.
    pub(crate) fn released(&mut self, key: u16, side: Side) -> bool {
        self.down(key).is_none_or(|hold| {
            hold.up = true;
            hold.side == Some(side)
        })
    }

    /// The shell brings up the view's own window now.
    pub(crate) fn brought_up(&mut self, now: Instant) {
        self.quiet = Some(now + QUIET);
    }

    /// The view's page is on its way, or came just now: it hears no key that
    /// went down before it was there, one the page before it heard among them.
    pub(crate) fn page_comes(&mut self, now: Instant) {
        self.brought_up(now);
        for hold in &mut self.holds {
            hold.side = hold.side.filter(|side| *side != Side::View);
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
    use super::Press::{Back, Fresh, Other, Repeats};
    use super::Side::{Keeper, View};
    use super::*;

    const ONE: u16 = 10;
    const ENTER: u16 = 36;
    const SHIFT: u16 = 50;
    const F6: u16 = 72;
    const F11: u16 = 95;

    /// The keys, and a clock in milliseconds that gives each event its time.
    struct Table {
        keys: Keys,
        start: Instant,
        /// The events' own clock then: they count from somewhere else.
        from: u32,
        /// As under X11.
        single: bool,
    }

    fn table() -> Table {
        Table {
            keys: Keys::default(),
            start: Instant::now(),
            from: 5_000,
            single: true,
        }
    }

    impl Table {
        fn at(&self, ms: u32) -> Instant {
            self.start + Duration::from_millis(ms.into())
        }

        fn pressed(&mut self, key: u16, side: Side, ms: u32) -> Press {
            self.comes(key, ms, side, ms)
        }

        /// An event of the time `had` comes at `ms`.
        fn comes(&mut self, key: u16, had: u32, side: Side, ms: u32) -> Press {
            let now = self.at(ms);
            let event = Event {
                key,
                time: self.from.wrapping_add(had),
                single: self.single,
            };
            self.keys.pressed(event, side, now)
        }

        fn released(&mut self, key: u16, side: Side) -> bool {
            self.keys.released(key, side)
        }
    }

    /// Enter goes down in keeper, the view gets the focus: however long it is
    /// held the view hears nothing of it, and the next press is the view's.
    #[test]
    fn a_key_held_since_before_is_not_heard_by_the_view() {
        let mut keys = table();
        assert_eq!(keys.pressed(ENTER, Keeper, 0), Fresh);
        for ms in [660, 700, 740, 2_500, 4_400] {
            assert_eq!(keys.pressed(ENTER, View, ms), Other, "{ms}");
        }
        assert!(!keys.released(ENTER, View));
        assert_eq!(keys.pressed(ENTER, View, 4_500), Fresh);
        assert_eq!(
            keys.pressed(ENTER, View, 5_000),
            Repeats,
            "held in the view"
        );
        // And the other way: the view was hidden under a held key.
        assert_eq!(keys.pressed(ENTER, Keeper, 5_040), Other);
        assert!(!keys.released(ENTER, Keeper));
        assert_eq!(keys.pressed(ENTER, Keeper, 5_100), Fresh);
        assert!(keys.released(ENTER, Keeper));
    }

    /// A key keeper took is heard by neither page, repeats and release among
    /// it; pressed anew it is a key again.
    #[test]
    fn a_taken_key_is_heard_by_nobody() {
        let mut keys = table();
        assert_eq!(keys.pressed(F6, View, 0), Fresh);
        keys.keys.take(F6);
        assert_eq!(keys.pressed(F6, View, 500), Other);
        assert_eq!(keys.pressed(F6, Keeper, 540), Other);
        assert!(!keys.released(F6, Keeper));
        assert_eq!(keys.comes(F6, 0, Keeper, 560), Other, "nor handed back");
        assert_eq!(keys.pressed(F6, View, 600), Fresh);
    }

    /// A release that went to another program is not waited for for ever.
    #[test]
    fn a_key_last_heard_of_long_ago_is_up() {
        let mut keys = table();
        assert_eq!(keys.pressed(ENTER, Keeper, 0), Fresh);
        assert_eq!(keys.pressed(ENTER, View, 2_000), Fresh);
        assert!(keys.released(ENTER, View));
        assert!(keys.released(9, View), "one never heard of");
    }

    /// The view's own window comes up under a key held in any window of
    /// keeper's: it is not heard there, and one pressed a while after is.
    #[test]
    fn a_key_held_as_the_window_comes_up_is_not_heard() {
        let mut keys = table();
        keys.keys.brought_up(keys.start);
        for ms in [540, 580, 1_500] {
            assert_eq!(keys.pressed(ENTER, View, ms), Other, "{ms}");
        }
        assert!(!keys.released(ENTER, View));
        assert_eq!(keys.pressed(ENTER, View, 1_600), Fresh);
        assert_eq!(keys.pressed(F6, Keeper, 100), Fresh, "not quiet");
    }

    /// The view's own window is up long before its page: a key that goes down in
    /// it meanwhile, or that the page before heard, is not the page's however
    /// long it is held, and one pressed anew is.
    #[test]
    fn a_key_held_as_the_page_comes_is_not_heard_by_it() {
        let mut keys = table();
        assert_eq!(keys.pressed(SHIFT, View, 0), Fresh);
        assert!(keys.released(SHIFT, View));
        assert_eq!(keys.pressed(ONE, View, 0), Fresh);
        // Each press while the page is on its way says so first.
        for ms in [900, 1_400] {
            keys.keys.page_comes(keys.at(ms));
            assert_eq!(keys.pressed(ENTER, View, ms), Other, "{ms}");
            assert_eq!(keys.pressed(ONE, View, ms), Other, "{ms}");
        }
        keys.keys.page_comes(keys.at(1_500));
        for ms in [1_540, 2_190, 2_600] {
            assert_eq!(keys.pressed(ENTER, View, ms), Other, "{ms}");
            assert_eq!(keys.pressed(ONE, View, ms), Other, "{ms}");
        }
        assert_eq!(keys.comes(SHIFT, 0, View, 2_610), Other, "nor handed back");
        assert!(!keys.released(ENTER, View));
        assert_eq!(keys.pressed(ENTER, View, 2_700), Fresh);
        // What is held in keeper's page stays keeper's.
        assert_eq!(keys.pressed(F6, Keeper, 2_700), Fresh);
        keys.keys.page_comes(keys.at(2_710));
        assert_eq!(keys.pressed(F6, Keeper, 2_720), Repeats);
    }

    /// A notice's press brings keeper's window up while Enter is held in
    /// another program: neither page hears it, however long it is held, and the
    /// next press is heard.
    #[test]
    fn a_key_held_as_the_main_window_comes_up_is_heard_by_neither_page() {
        for (first, then) in [(View, View), (Keeper, View), (Keeper, Keeper)] {
            let mut keys = table();
            keys.keys.raised(keys.start);
            assert_eq!(keys.pressed(ENTER, first, 40), Other);
            for ms in [80, 900, 2_000] {
                assert_eq!(keys.pressed(ENTER, then, ms), Other, "{ms}");
            }
            assert!(!keys.released(ENTER, then));
            assert_eq!(keys.pressed(ENTER, then, 2_100), Fresh);
        }
    }

    /// Shift and F11 in the view, which goes back to the stone: its page is slow
    /// and hands Shift back when both are up and keeper has the keyboard. The
    /// view gets it and keeper hears nothing; a Shift pressed there is a Shift.
    #[test]
    fn a_press_handed_back_late_is_the_views_it_comes_from() {
        let mut keys = table();
        assert_eq!(keys.pressed(SHIFT, View, 0), Fresh);
        assert_eq!(keys.pressed(F11, View, 12), Fresh);
        keys.keys.take(F11);
        assert_eq!(keys.comes(SHIFT, 0, Keeper, 20), Back(View), "still down");
        assert!(!keys.released(SHIFT, Keeper));
        assert!(!keys.released(F11, Keeper));
        for ms in [310, 9_000] {
            assert_eq!(keys.comes(SHIFT, 0, Keeper, ms), Back(View), "{ms}");
        }
        assert_eq!(keys.pressed(SHIFT, Keeper, 9_100), Fresh);
        assert_eq!(
            keys.comes(SHIFT, 0, Keeper, 9_150),
            Back(View),
            "nor that one"
        );
        assert!(keys.released(SHIFT, Keeper));
    }

    /// Two quick presses come back one after the other, the older one first.
    #[test]
    fn each_press_is_handed_back_to_the_side_that_heard_it() {
        let mut keys = table();
        assert_eq!(keys.pressed(SHIFT, View, 0), Fresh);
        assert!(keys.released(SHIFT, View));
        assert_eq!(keys.pressed(SHIFT, Keeper, 40), Fresh);
        assert!(keys.released(SHIFT, Keeper));
        for side in [Keeper, View] {
            assert_eq!(keys.comes(SHIFT, 0, side, 310), Back(View));
            assert_eq!(keys.comes(SHIFT, 40, side, 320), Back(Keeper));
        }
    }

    /// The keyboard stayed where the key was pressed: no key is taken for held
    /// after that, and the other side hears it when it is pressed there.
    #[test]
    fn a_press_handed_back_where_it_was_heard_holds_nothing() {
        let mut keys = table();
        assert_eq!(keys.pressed(ONE, Keeper, 0), Fresh);
        assert!(keys.released(ONE, Keeper));
        assert_eq!(keys.comes(ONE, 0, Keeper, 310), Back(Keeper));
        assert_eq!(keys.pressed(ONE, View, 400), Fresh);
        assert!(keys.released(ONE, View));
    }

    /// Under X11 each repeat has a time of its own and may come back too, the
    /// key still down or not.
    #[test]
    fn a_repeat_is_handed_back_as_the_press_is() {
        let mut keys = table();
        assert_eq!(keys.pressed(ENTER, View, 0), Fresh);
        for ms in [660, 700, 740] {
            assert_eq!(keys.pressed(ENTER, View, ms), Repeats, "{ms}");
        }
        assert_eq!(keys.comes(ENTER, 660, Keeper, 750), Back(View));
        assert_eq!(keys.pressed(ENTER, Keeper, 780), Other, "it repeats");
        assert!(!keys.released(ENTER, Keeper));
        for had in [0, 660, 740, 780] {
            assert_eq!(keys.comes(ENTER, had, Keeper, 1_000), Back(View), "{had}");
        }
    }

    /// Under Wayland a repeat has the time of the press. While the key is down
    /// one that comes back is taken for a repeat, which goes to no other view: it
    /// would press there. Once the key is up it is one handed back.
    #[test]
    fn a_repeat_of_the_same_time_is_a_repeat() {
        let mut keys = table();
        keys.single = false;
        assert_eq!(keys.pressed(ENTER, View, 0), Fresh);
        // The window stood still under it too, for longer than a key is silent.
        for ms in [660, 2_000, 3_900, 6_100, 9_000] {
            assert_eq!(keys.comes(ENTER, 0, Keeper, ms), Other, "{ms}");
            assert_eq!(keys.comes(ENTER, 0, View, ms), Repeats, "{ms}");
        }
        assert!(keys.released(ENTER, View), "it was down all the while");
        assert_eq!(keys.comes(ENTER, 0, Keeper, 9_050), Back(View));
        assert_eq!(keys.pressed(ENTER, Keeper, 9_100), Fresh);
    }

    /// A program that types for the person may give no times: a key of its is
    /// known by nothing once it is up, and each press is one.
    #[test]
    fn an_event_without_a_time_is_never_one_handed_back() {
        let mut keys = table();
        keys.from = 0;
        for ms in [0, 100, 200] {
            assert_eq!(keys.comes(ENTER, 0, View, ms), Fresh, "{ms}");
            assert_eq!(keys.comes(ENTER, 0, View, ms), Repeats, "{ms}");
            assert!(keys.released(ENTER, View));
        }
        assert_eq!(keys.comes(ENTER, 0, Keeper, 300), Fresh);
    }

    /// Or times of its own, from before the press that is down: they make no
    /// hold of every time there is.
    #[test]
    fn a_time_from_before_moves_no_hold() {
        let mut keys = table();
        assert_eq!(keys.pressed(ENTER, View, 1_000), Fresh);
        assert_eq!(keys.comes(ENTER, 200, View, 1_050), Repeats);
        assert!(keys.released(ENTER, View));
        assert_eq!(keys.pressed(ENTER, Keeper, 1_100), Fresh);
    }

    /// The events' clock starts again from nothing every 50 days.
    #[test]
    fn a_hold_goes_over_the_turn_of_the_clock() {
        let mut keys = table();
        keys.from = u32::MAX - 100;
        assert_eq!(keys.pressed(ENTER, View, 0), Fresh);
        assert_eq!(keys.pressed(ENTER, View, 660), Repeats);
        assert!(keys.released(ENTER, View));
        for had in [0, 300, 660] {
            assert_eq!(keys.comes(ENTER, had, Keeper, 900), Back(View), "{had}");
        }
        assert_eq!(keys.pressed(ENTER, Keeper, 1_000), Fresh);
    }
}
