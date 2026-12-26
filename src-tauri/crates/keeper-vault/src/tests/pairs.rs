//! Paragraph 62, with 66 and 77: a machine that only crashed is never refused
//! and never called cleanly stopped, and halves of different sessions always
//! are refused.

use std::collections::BTreeSet;
use std::io;

use super::disk::{Sim, Snapshot, Trouble};
use super::sealed_files::Failing;
use super::{protected, Dice, World};
use crate::envelope::Header;
use crate::pair::{
    self, Directory, Found, Marker, PairKey, PairOf, PairPlace, PairRefused, PairStart, PairSteps,
    PairWrite, Phase,
};
use crate::secret::Secret;
use crate::{FileName, FolderId, Purpose, SealError, SealedFiles, SealingKey, Vault};

const FOLDER: FolderId = FolderId([7; 16]);
const OTHER_FOLDER: FolderId = FolderId([8; 16]);

const fn header(installation: u8, root: u8, generation: u64) -> Header {
    Header {
        installation: [installation; 16],
        root: [root; 16],
        generation,
    }
}

const HEADER: Header = header(1, 2, 5);

/// The keys of a pair, for tests that look at no byte.
fn keys(header: Header, folder: FolderId) -> PairKey {
    PairKey {
        key: Secret::copied(&[1; 32]),
        directory: SealingKey {
            key: Secret::copied(&[2; 32]),
            header,
            purpose: Purpose::Pair,
        },
        folder,
    }
}

fn directory(phase: Phase) -> Directory {
    Directory {
        header: HEADER,
        folder: FOLDER,
        phase,
    }
}

fn marker(day: u64) -> Marker {
    Marker {
        header: HEADER,
        folder: FOLDER,
        day,
    }
}

fn start(directory: &Directory, marker: &Marker) -> Result<PairStart, PairRefused> {
    pair::start(&Found::opens(*directory), &Found::opens(*marker))
}

fn stop(directory: &Directory, marker: &Marker) -> Result<PairSteps, PairRefused> {
    pair::stop(&Found::opens(*directory), &Found::opens(*marker))
}

fn in_use(directory: &Directory, marker: &Marker) -> Result<u64, PairRefused> {
    pair::in_use(&Found::opens(*directory), &Found::opens(*marker))
}

/// Both halves as they stand on the disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Halves {
    directory: Directory,
    marker: Marker,
}

impl Halves {
    /// After the first writes of paragraph 59.
    fn begun() -> Self {
        let none = (Found::missing(), Found::missing());
        let steps = pair::begin(&keys(HEADER, FOLDER), &none.0, &none.1, None).unwrap();
        let [PairWrite::Settle, PairWrite::Directory(directory), PairWrite::Marker(day)] =
            steps.0[..]
        else {
            panic!("the directory's half comes first");
        };
        Self {
            directory,
            marker: marker(day),
        }
    }

    fn write(&mut self, write: PairWrite) {
        match write {
            PairWrite::Settle => {}
            PairWrite::Directory(directory) => self.directory = directory,
            PairWrite::Marker(day) => self.marker.day = day,
        }
    }

    fn start(&self) -> PairStart {
        start(&self.directory, &self.marker).unwrap_or_else(|refusal| panic!("{refusal}: {self:?}"))
    }

    fn stop(&self) -> Vec<PairWrite> {
        stop(&self.directory, &self.marker).unwrap().0
    }

    /// What stands after each of `writes`, and before the first.
    fn after_each(self, writes: &[PairWrite]) -> Vec<Self> {
        let mut now = self;
        let mut all = vec![now];
        for write in writes {
            now.write(*write);
            all.push(now);
        }
        all
    }

    /// Without the numbers' size, so that a state seen before is known again.
    fn shape(&self) -> (u8, u64) {
        let (phase, day) = match self.directory.phase {
            Phase::Sealed { day } => (0, day),
            Phase::Advancing { from } => (1, from),
            Phase::Open { day } => (2, day),
        };
        (phase, self.marker.day - day)
    }
}

/// Ends at every point of start, recovery and stop, ten in a row. Beside each
/// state goes the truth about it: whether the last thing that happened was a
/// stop that finished.
#[test]
fn ten_crashes_in_a_row_are_never_refused_and_never_called_clean() {
    let mut standing = vec![(Halves::begun(), true)];
    let mut shapes = BTreeSet::new();
    let mut unclean = 0;
    for _ in 0..10 {
        let mut left = Vec::new();
        for (halves, stopped) in &standing {
            let answer = halves.start();
            assert_eq!(answer.clean, *stopped, "{halves:?}");
            unclean += usize::from(!answer.clean);
            let starting = halves.after_each(&answer.steps.0);
            let open = *starting.last().unwrap();
            assert!(in_use(&open.directory, &open.marker).is_ok());
            // While the start goes on, nothing may be written yet.
            for before in &starting[..starting.len() - 1] {
                let untouched = before == halves;
                assert!(untouched || in_use(&before.directory, &before.marker).is_err());
                left.push((*before, untouched && *stopped));
            }
            let stopping = open.after_each(&open.stop());
            let last = stopping.len() - 1;
            left.extend((0..).zip(stopping).map(|(at, halves)| (halves, at == last)));
        }
        shapes.extend(left.iter().map(|(halves, _)| halves.shape()));
        left.sort_by_key(|(halves, stopped)| (halves.shape(), halves.marker.day, *stopped));
        left.dedup();
        standing = left;
    }
    assert!(unclean > 100, "{unclean}");
    // sealed, open, and advancing with the marker on either side of the step.
    assert_eq!(shapes, BTreeSet::from([(0, 0), (1, 0), (1, 1), (2, 0)]));
}

/// The halves that stood while a session was open, and after its stop.
fn sessions(mut choose: impl FnMut(usize) -> usize, count: usize) -> Vec<Vec<Halves>> {
    let mut now = Halves::begun();
    (0..count)
        .map(|_| {
            // Up to one start that ends early, and then one that does not.
            let writes = now.start().steps.0;
            let crash = choose(writes.len() + 1);
            now = now.after_each(&writes)[crash];
            if crash != writes.len() {
                now = *now.after_each(&now.start().steps.0).last().unwrap();
            }
            let mut stood = vec![now];
            let stopping = now.after_each(&now.stop());
            let end = choose(stopping.len());
            now = stopping[end];
            if end == stopping.len() - 1 {
                stood.push(now);
            }
            stood
        })
        .collect()
}

fn check_mixes(sessions: &[Vec<Halves>]) -> usize {
    // Every snapshot by itself, the ones of one session among each other too.
    let stood: Vec<_> = sessions.iter().flatten().collect();
    let mut mixes = 0;
    for (at, one) in stood.iter().enumerate() {
        assert!(start(&one.directory, &one.marker).is_ok());
        for (other_at, other) in stood.iter().enumerate() {
            if at == other_at {
                continue;
            }
            mixes += 1;
            let older = match at < other_at {
                true => PairRefused::DirectoryOlder,
                false => PairRefused::FolderOlder,
            };
            assert_eq!(start(&one.directory, &other.marker), Err(older));
            assert!(in_use(&one.directory, &other.marker).is_err());
            assert!(stop(&one.directory, &other.marker).is_err());
        }
    }
    mixes
}

#[test]
fn halves_of_different_sessions_are_always_refused() {
    // Every choice of every one of three sessions.
    let mut mixes = 0;
    let mut choices = [0; 6];
    loop {
        let (mut at, mut limits) = (0, vec![0; choices.len()]);
        let sessions = sessions(
            |limit| {
                limits[at] = limit;
                at += 1;
                choices[at - 1]
            },
            3,
        );
        mixes += check_mixes(&sessions);
        // Counts on, each place up to its own limit.
        let Some(place) = (0..choices.len())
            .rev()
            .find(|place| choices[*place] + 1 < limits[*place])
        else {
            break;
        };
        choices[place] += 1;
        choices[place + 1..].fill(0);
    }
    assert!(mixes > 10_000, "{mixes}");

    for seed in 0..500 {
        let mut dice = Dice(seed);
        check_mixes(&sessions(|limit| dice.below(limit), 12));
    }
}

/// The table of paragraph 59, with 77.
#[test]
fn a_start_says_whether_the_last_stop_was_clean() {
    let half = |phase| PairWrite::Directory(directory(phase));
    let on = |first: &[PairWrite], from| {
        let writes = [
            half(Phase::Advancing { from }),
            PairWrite::Marker(from + 1),
            half(Phase::Open { day: from + 1 }),
        ];
        [&[PairWrite::Settle][..], first, &writes[..]].concat()
    };
    let rows = [
        (Phase::Sealed { day: 5 }, 5, true, on(&[], 5)),
        (Phase::Open { day: 5 }, 5, false, on(&[], 5)),
        (
            Phase::Advancing { from: 5 },
            5,
            false,
            on(&[PairWrite::Marker(6)], 6),
        ),
        (Phase::Advancing { from: 5 }, 6, false, on(&[], 6)),
    ];
    for (phase, number, clean, writes) in rows {
        let answer = start(&directory(phase), &marker(number)).unwrap();
        assert_eq!((answer.clean, answer.steps.0), (clean, writes));
    }
    for (phase, number, refusal) in [
        (Phase::Sealed { day: 5 }, 4, PairRefused::FolderOlder),
        (Phase::Sealed { day: 5 }, 6, PairRefused::DirectoryOlder),
        (Phase::Open { day: 5 }, 4, PairRefused::FolderOlder),
        (Phase::Open { day: 5 }, 6, PairRefused::DirectoryOlder),
        (Phase::Advancing { from: 5 }, 4, PairRefused::FolderOlder),
        (Phase::Advancing { from: 5 }, 7, PairRefused::DirectoryOlder),
    ] {
        assert_eq!(start(&directory(phase), &marker(number)), Err(refusal));
    }
    let open = directory(Phase::Open { day: 5 });
    assert_eq!(in_use(&open, &marker(5)), Ok(5));
    for phase in [Phase::Sealed { day: 5 }, Phase::Advancing { from: 5 }] {
        let refusal = in_use(&directory(phase), &marker(5));
        assert_eq!(refusal, Err(PairRefused::NotOpen));
    }
}

/// Paragraph 58: both open, of one root and one folder, or nothing goes on.
#[test]
fn halves_of_two_roots_or_folders_are_no_pair() {
    let open = directory(Phase::Open { day: 5 });
    let elsewhere = [
        Marker {
            folder: OTHER_FOLDER,
            ..marker(5)
        },
        Marker {
            header: header(1, 3, 5),
            ..marker(5)
        },
        Marker {
            header: header(1, 2, 6),
            ..marker(5)
        },
        Marker {
            header: header(9, 2, 5),
            ..marker(5)
        },
    ];
    for marker in elsewhere {
        assert_eq!(start(&open, &marker), Err(PairRefused::OtherPair));
        assert_eq!(in_use(&open, &marker), Err(PairRefused::OtherPair));
        assert_eq!(stop(&open, &marker), Err(PairRefused::OtherPair));
    }
    let (directory, marker) = (Found::opens(open), Found::opens(marker(5)));
    for why in [PairRefused::Damaged, PairRefused::Unreadable] {
        assert_eq!(pair::start(&Found::closed(why), &marker), Err(why));
        assert_eq!(pair::start(&directory, &Found::closed(why)), Err(why));
    }
    let missing = Err(PairRefused::Missing);
    assert_eq!(pair::start(&directory, &Found::missing()), missing);
    assert_eq!(pair::start(&Found::missing(), &marker), missing);
}

/// Paragraph 63, when read and when written.
#[test]
fn a_number_at_its_limits_is_refused() {
    let vault = protected().2.vault;
    let key = vault.pair_key(FOLDER).unwrap();
    for day in [0, u64::MAX] {
        assert!(key.marker(day).is_err());
    }
    let bytes = |phase: u8, from: u64, to: u64| {
        let mut bytes = FOLDER.0.to_vec();
        bytes.push(phase);
        bytes.extend_from_slice(&from.to_be_bytes());
        bytes.extend_from_slice(&to.to_be_bytes());
        bytes
    };
    assert!(Directory::read(HEADER, &bytes(0, 1, 1)).is_ok());
    for (phase, from, to) in [
        (0, 0, 0),
        (0, u64::MAX, u64::MAX),
        (0, 1, 2),
        (1, 0, 1),
        (1, 1, 1),
        (1, 2, 1),
        (1, 1, 3),
        (1, u64::MAX - 1, u64::MAX),
        (2, 1, 2),
        (3, 1, 1),
        (255, 1, 1),
    ] {
        assert!(Directory::read(HEADER, &bytes(phase, from, to)).is_err());
    }
    // Whatever is refused when read is not written either, nor counted on from.
    for (phase, number) in [
        (Phase::Sealed { day: 0 }, 0),
        (Phase::Open { day: 0 }, 0),
        (Phase::Advancing { from: 0 }, 0),
        (Phase::Advancing { from: 0 }, 1),
        (Phase::Sealed { day: u64::MAX }, u64::MAX),
        (Phase::Open { day: u64::MAX }, u64::MAX),
        (Phase::Advancing { from: u64::MAX }, u64::MAX),
        (Phase::Advancing { from: u64::MAX - 1 }, u64::MAX - 1),
    ] {
        let half = directory(phase);
        assert!(half.bytes().is_err(), "{phase:?}");
        let limit = PairRefused::Limit;
        assert_eq!(start(&half, &marker(number)), Err(limit), "{phase:?}");
        assert_eq!(in_use(&half, &marker(number)), Err(limit), "{phase:?}");
        assert_eq!(stop(&half, &marker(number)), Err(limit), "{phase:?}");
    }
    // A start that could not be followed by a stop does not begin.
    let last = u64::MAX - 2;
    let refusal = start(&directory(Phase::Sealed { day: last }), &marker(last));
    assert_eq!(refusal, Err(PairRefused::Limit));
}

/// What stands there never turns into "missing": only a half that opens under
/// the root before takes the place of one that this root cannot open.
#[test]
fn a_closed_half_is_never_taken_for_a_missing_one() {
    let closed = || Found::closed(PairRefused::Damaged);
    let (one, other) = (Found::opens(marker(1)), Found::opens(marker(2)));
    assert_eq!(closed().or(Found::missing()), closed());
    assert_eq!(closed().or(Found::closed(PairRefused::OtherPair)), closed());
    assert_eq!(closed().or(one), one);
    assert_eq!(one.or(other), one);
    assert_eq!(one.or(closed()), one);
    assert_eq!(Found::missing().or(one), Found::missing());
}

#[test]
fn a_reading_that_fails_is_not_a_missing_half() {
    let vault = protected().2.vault;
    let key = vault.pair_key(FOLDER).unwrap();
    for kind in [
        io::ErrorKind::NotFound,
        io::ErrorKind::PermissionDenied,
        io::ErrorKind::NotConnected,
    ] {
        let unreadable = PairRefused::Unreadable;
        let marker = key.find_marker(&Failing(kind), "marker");
        assert_eq!(marker, Found::closed(unreadable));
        let files = SealedFiles::new(Failing(kind));
        let directory = key.find_directory(&files, file());
        assert_eq!(directory, Found::closed(unreadable));
        assert!(!marker.is_missing() && directory.half().is_none());
        assert_eq!(
            pair::begin(&key, &directory, &marker, None),
            Err(unreadable)
        );
    }
}

/// The states of paragraph 72, each half by itself.
#[test]
fn a_pair_begins_where_nothing_or_its_own_beginning_stands() {
    let new = (HEADER, FOLDER);
    let key = keys(new.0, new.1);
    let before = header(1, 3, 4);
    // These may be named: another folder of this root, and the root before.
    let named = [
        (HEADER, OTHER_FOLDER),
        (before, FOLDER),
        (before, OTHER_FOLDER),
    ];
    // These are replaced by nobody: two roots back, a later one, another
    // installation.
    let strangers = [
        (header(1, 4, 3), FOLDER),
        (header(1, 5, 6), FOLDER),
        (header(9, 6, 4), FOLDER),
    ];
    let half = |(header, folder), phase| {
        Found::opens(Directory {
            header,
            folder,
            phase,
        })
    };
    let mark = |(header, folder), day| {
        Found::opens(Marker {
            header,
            folder,
            day,
        })
    };
    let begun = half(new, Phase::Sealed { day: 1 });
    let marked = mark(new, 1);
    let mut directories = vec![
        Found::missing(),
        begun,
        half(new, Phase::Sealed { day: 2 }),
        half(new, Phase::Open { day: 1 }),
        half(new, Phase::Advancing { from: 1 }),
        Found::closed(PairRefused::Damaged),
    ];
    let mut markers = vec![
        Found::missing(),
        marked,
        mark(new, 2),
        Found::closed(PairRefused::OtherPair),
    ];
    for of in named.iter().chain(&strangers) {
        directories.extend([1, 9].map(|day| half(*of, Phase::Sealed { day })));
        markers.extend([1, 9].map(|day| mark(*of, day)));
    }

    let all = named.iter().chain(&strangers).chain([&new]);
    let choices = [None].into_iter().chain(all.map(Some));
    let mut allowed = 0;
    for replaces in choices {
        // What naming allows: nothing for a stranger, and nothing for the new
        // pair itself, whose count would be set back.
        let may = replaces.filter(|of| named.contains(of));
        for directory in &directories {
            for marker in &markers {
                let directory_fits = directory.is_missing()
                    || *directory == begun
                    || directory
                        .half()
                        .is_some_and(|half| may == Some(&(half.header, half.folder)));
                let marker_fits = marker.is_missing()
                    || (*directory, *marker) == (begun, marked)
                    || marker
                        .half()
                        .is_some_and(|half| may == Some(&(half.header, half.folder)));
                let replaces = replaces.map(|(header, folder)| PairOf {
                    root: header.root(),
                    folder: *folder,
                });
                let answer = pair::begin(&key, directory, marker, replaces);
                let state = format!("{directory:?} {marker:?} {replaces:?}");
                if directory_fits && marker_fits {
                    let first = Halves::begun().directory;
                    let steps = PairSteps(vec![
                        PairWrite::Settle,
                        PairWrite::Directory(first),
                        PairWrite::Marker(1),
                    ]);
                    assert_eq!(answer, Ok(steps), "{state}");
                    allowed += 1;
                } else {
                    let why = if *directory == Found::closed(PairRefused::Damaged) {
                        PairRefused::Damaged
                    } else if *marker == Found::closed(PairRefused::OtherPair) {
                        PairRefused::OtherPair
                    } else {
                        PairRefused::Stands
                    };
                    assert_eq!(answer, Err(why), "{state}");
                }
            }
        }
    }
    // Three states of its own under each of eight choices, and for each of the
    // three that may be named: its directory (2) by nothing or its marker (3),
    // and nothing or the beginning by its marker (2 * 2).
    assert_eq!(allowed, 8 * 3 + 3 * (2 * 3 + 2 * 2));
}

// ---- the same with the bytes of both halves, on a disk ----

fn file() -> FileName<'static> {
    FileName::new("pair").unwrap()
}

type Pair = (Found<Directory>, Found<Marker>);

fn pair_key(vault: &Vault) -> PairKey {
    vault.pair_key(FOLDER).unwrap()
}

fn find(world: &World, key: &PairKey) -> Pair {
    let [inside, closed] = world.folders();
    let files = SealedFiles::new(inside);
    (
        key.find_directory(&files, file()),
        key.find_marker(&closed, "marker"),
    )
}

fn carry_out(
    world: &World,
    key: &PairKey,
    steps: PairSteps,
    before: Option<&PairKey>,
) -> Result<(), SealError> {
    let [inside, closed] = world.folders();
    let mut files: SealedFiles<Sim, Dice> =
        SealedFiles::with_random(inside, Dice(world.steps() as u64 + 1));
    let place = PairPlace {
        files: &mut files,
        file: file(),
        closed: &closed,
        marker: "marker",
    };
    key.carry_out(steps, place, before)
}

/// Whether the last stop was clean.
fn start_on(world: &World, key: &PairKey) -> io::Result<bool> {
    let (directory, marker) = find(world, key);
    let start = pair::start(&directory, &marker).map_err(io::Error::other)?;
    carry_out(world, key, start.steps, None).map_err(io::Error::other)?;
    Ok(start.clean)
}

fn stop_on(world: &World, key: &PairKey) -> io::Result<()> {
    let (directory, marker) = find(world, key);
    let steps = pair::stop(&directory, &marker).map_err(io::Error::other)?;
    carry_out(world, key, steps, None).map_err(io::Error::other)
}

/// Begins as the migration does: looks at both halves with the key of the new
/// pair and of the one it replaces, asks, and carries the steps out.
fn begin_on(world: &World, key: &PairKey, replaces: Option<&PairKey>) -> io::Result<()> {
    let (mut directory, mut marker) = find(world, key);
    if let Some(old) = replaces {
        let before = find(world, old);
        (directory, marker) = (directory.or(before.0), marker.or(before.1));
    }
    let steps = pair::begin(key, &directory, &marker, replaces.map(PairKey::pair));
    let steps = steps.map_err(io::Error::other)?;
    carry_out(world, key, steps, replaces).map_err(io::Error::other)
}

fn new_root(old: &Vault) -> Vault {
    let (entry, recovery) = (super::entry(6), super::recovery(7));
    crate::NewRoot::after(old, &entry, &recovery, &mut Dice(8))
        .unwrap()
        .vault
}

/// A pair in use, and its key.
fn in_session() -> (Snapshot, PairKey) {
    let key = pair_key(&protected().2.vault);
    let world = World::default();
    begin_on(&world, &key, None).unwrap();
    assert!(start_on(&world, &key).unwrap());
    (world.snapshot(), key)
}

/// `act` ends anywhere, a start after it ends anywhere too, over what it sees
/// and no disk has yet, and then the power goes. What is left is a pair, and
/// `clean` says what may be said of it.
fn ends_twice(
    base: &Snapshot,
    key: &PairKey,
    act: impl Fn(&World) -> io::Result<()>,
    clean: impl Fn(bool),
) {
    let whole = World::of(base);
    act(&whole).unwrap();
    assert!(whole.is_kept());
    let accepted = |ending: &Snapshot| {
        let (directory, marker) = find(&World::of(ending), key);
        let start = pair::start(&directory, &marker);
        clean(start.unwrap_or_else(|refusal| panic!("{refusal}")).clean);
    };
    for step in 0..whole.steps() {
        for trouble in [Trouble::Kill, Trouble::NoSpace] {
            let second = |end| {
                let world = World::of(base);
                world.trouble(step, trouble);
                assert!(act(&world).is_err());
                world.endings().iter().for_each(accepted);
                world.restart();
                world.trouble(end, Trouble::Kill);
                let finished = start_on(&world, key).is_ok();
                (world, finished)
            };
            let (world, finished) = second(usize::MAX);
            assert!(finished && world.is_kept(), "{step}");
            for end in 0..world.steps() {
                let (world, finished) = second(end);
                assert!(!finished);
                world.endings().iter().for_each(accepted);
            }
        }
    }
}

/// Without the first step of a start the second process would build on a half
/// that the power cut takes back.
#[test]
fn two_starts_that_end_anywhere_and_a_power_cut_leave_a_pair() {
    let (base, key) = in_session();
    let start = |world: &World| start_on(world, &key).map(|clean| assert!(!clean));
    ends_twice(&base, &key, start, |clean| assert!(!clean));
}

#[test]
fn a_stop_that_ends_anywhere_and_a_power_cut_leave_a_pair() {
    let (base, key) = in_session();
    // Both answers are honest here: every store was closed before the stop.
    ends_twice(&base, &key, |world| stop_on(world, &key), |_| ());
    // A stop that finished is clean, whatever comes after it.
    let world = World::of(&base);
    stop_on(&world, &key).unwrap();
    for ending in world.endings() {
        assert!(start_on(&World::of(&ending), &key).unwrap());
    }
}

/// A beginning is ended at every step, the next one on the machine that stayed
/// up too, and then the power goes. It can begin again, and a session starts.
fn begins_again(base: &Snapshot, new: &PairKey, replaces: Option<&PairKey>) {
    let whole = World::of(base);
    begin_on(&whole, new, replaces).unwrap();
    assert!(whole.is_kept());
    let goes_on = |world: &World| {
        begin_on(world, new, replaces).unwrap();
        assert!(world.is_kept());
        for folder in world.snapshot() {
            assert_eq!(folder.len(), 1);
        }
        assert!(start_on(world, new).unwrap());
    };
    let mut seen = BTreeSet::new();
    let mut each_goes_on = |endings: BTreeSet<Snapshot>| {
        for ending in endings {
            if seen.insert(ending.clone()) {
                goes_on(&World::of(&ending));
            }
        }
    };
    for step in 0..whole.steps() {
        for trouble in [Trouble::Kill, Trouble::NoSpace] {
            let first = || {
                let world = World::of(base);
                world.trouble(step, trouble);
                assert!(begin_on(&world, new, replaces).is_err());
                world
            };
            each_goes_on(first().endings());
            let second = first();
            second.restart();
            begin_on(&second, new, replaces).unwrap();
            assert!(second.is_kept());
            for end in 0..second.steps() {
                let world = first();
                world.restart();
                world.trouble(end, Trouble::Kill);
                assert!(begin_on(&world, new, replaces).is_err());
                each_goes_on(world.endings());
            }
        }
    }
}

#[test]
fn a_beginning_that_ended_anywhere_begins_again() {
    let new = pair_key(&protected().2.vault);
    begins_again(&Snapshot::default(), &new, None);
}

#[test]
fn a_beginning_over_the_root_before_begins_again() {
    let old = protected().2.vault;
    let (base, old_key) = in_session();
    let new = pair_key(&new_root(&old));
    // Without the name of what it replaces it changes nothing.
    let world = World::of(&base);
    assert!(begin_on(&world, &new, None).is_err());
    assert_eq!(world.snapshot(), base);
    begins_again(&base, &new, Some(&old_key));
    // And the root before does not come back over the new one.
    begin_on(&world, &new, Some(&old_key)).unwrap();
    let after = world.snapshot();
    assert!(begin_on(&world, &old_key, Some(&new)).is_err());
    assert_eq!(world.snapshot(), after);
}

/// Another folder id under the same root: the directory's half is sealed with
/// the very same key.
#[test]
fn a_beginning_over_another_folder_begins_again() {
    let (base, old_key) = in_session();
    let new = protected().2.vault.pair_key(OTHER_FOLDER).unwrap();
    let world = World::of(&base);
    assert!(begin_on(&world, &new, None).is_err());
    assert_eq!(world.snapshot(), base);
    begins_again(&base, &new, Some(&old_key));
}

/// The steps of one pair are carried out with its own key, or not at all.
#[test]
fn the_steps_of_another_pair_are_not_carried_out() {
    let (base, key) = in_session();
    let vault = protected().2.vault;
    let world = World::of(&base);
    let (directory, marker) = find(&world, &key);
    let others = [
        vault.pair_key(OTHER_FOLDER).unwrap(),
        pair_key(&new_root(&vault)),
    ];
    for other in others {
        let steps = pair::stop(&directory, &marker).unwrap();
        let refusal = super::refused(carry_out(&world, &other, steps, Some(&key)));
        assert!(matches!(refusal, SealError::Keys));
        assert_eq!(world.snapshot(), base);
    }
}

/// A half that is damaged is replaced by nobody, named or not.
#[test]
fn a_beginning_leaves_a_damaged_half_alone() {
    let vault = protected().2.vault;
    let (old, new) = (pair_key(&vault), pair_key(&new_root(&vault)));
    for (at, name) in [(0, "pair.kseal"), (1, "marker")] {
        let world = World::default();
        begin_on(&world, &old, None).unwrap();
        let mut damaged = world.snapshot()[at][name].clone();
        *damaged.last_mut().unwrap() ^= 1;
        world.put(at, name, &damaged);
        let before = world.snapshot();
        for (key, replaces) in [(&old, None), (&new, Some(&old))] {
            assert!(begin_on(&world, key, replaces).is_err());
            assert_eq!(world.snapshot(), before);
        }
    }
}

/// Paragraph 58 with bytes: the halves of another folder id or root are found
/// as what they are.
#[test]
fn a_half_of_another_root_or_folder_is_no_missing_one() {
    let old = protected().2.vault;
    let world = World::default();
    begin_on(&world, &pair_key(&old), None).unwrap();
    let other = (
        Found::closed(PairRefused::OtherPair),
        Found::closed(PairRefused::OtherPair),
    );
    assert_eq!(find(&world, &pair_key(&new_root(&old))), other);

    let elsewhere = old.pair_key(OTHER_FOLDER).unwrap();
    let (directory, marker) = find(&world, &elsewhere);
    assert_eq!(marker, other.1);
    // The directory's half opens, for it is sealed under the root alone, and
    // says which folder it is of.
    assert_eq!(directory.half().unwrap().folder(), FOLDER);
    assert_eq!(
        pair::begin(&elsewhere, &directory, &Found::missing(), None),
        Err(PairRefused::Stands)
    );
}
