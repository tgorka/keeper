//! Paragraph 62, with 66: a machine that only crashed is never refused, and
//! halves of different sessions always are.

use std::collections::BTreeSet;

use super::disk::Trouble;
use super::{protected, refused, Dice, World};
use crate::folder::write_beside;
use crate::pair::{
    begin, in_use, start, stop, Directory, Found, Marker, PairOf, PairRefused, PairWrite, Phase,
    PAIR_NAME,
};
use crate::{FileName, Folder, FolderId, Name, Purpose, Reading, RootId, SealedFiles, Vault};

const FOLDER: FolderId = FolderId([7; 16]);
const PAIR: PairOf = PairOf {
    root: RootId([1; 16]),
    folder: FOLDER,
};

/// Both halves as they stand on the disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Halves {
    directory: Directory,
    marker: Marker,
}

impl Halves {
    /// After the first writes of paragraph 59.
    fn begun() -> Self {
        let begun = begin(PAIR, &Found::Missing, &Found::Missing, None).unwrap();
        let [PairWrite::Directory(directory), PairWrite::Marker(day)] = begun else {
            panic!("the directory's half comes first");
        };
        Self {
            directory,
            marker: Marker {
                folder: FOLDER,
                day,
            },
        }
    }

    fn write(&mut self, write: PairWrite) {
        match write {
            PairWrite::Directory(directory) => self.directory = directory,
            PairWrite::Marker(day) => self.marker.day = day,
        }
    }

    fn start(&self) -> Vec<PairWrite> {
        start(&self.directory, &self.marker)
            .unwrap_or_else(|refusal| panic!("{refusal}: {self:?}"))
            .writes
    }

    fn stop(&self) -> [PairWrite; 3] {
        stop(&self.directory, &self.marker).unwrap()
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

/// Ends at every point of start, recovery and stop, ten in a row.
#[test]
fn ten_crashes_in_a_row_are_never_refused() {
    let mut standing = vec![Halves::begun()];
    let mut shapes = BTreeSet::new();
    for _ in 0..10 {
        let mut left = Vec::new();
        for halves in &standing {
            let starting = halves.after_each(&halves.start());
            let open = *starting.last().unwrap();
            assert!(in_use(&open.directory, &open.marker).is_ok());
            // While the start goes on, nothing may be written yet.
            for before in &starting[..starting.len() - 1] {
                let untouched = before == halves;
                assert!(untouched || in_use(&before.directory, &before.marker).is_err());
            }
            left.extend(starting);
            left.extend(open.after_each(&open.stop()));
        }
        shapes.extend(left.iter().map(Halves::shape));
        left.sort_by_key(|halves| (halves.shape(), halves.marker.day));
        left.dedup();
        standing = left;
    }
    // sealed, open, and advancing with the marker on either side of the step.
    assert_eq!(shapes, BTreeSet::from([(0, 0), (1, 0), (1, 1), (2, 0)]));
}

/// The halves that stood while a session was open, and after its stop.
fn sessions(mut choose: impl FnMut(usize) -> usize, count: usize) -> Vec<Vec<Halves>> {
    let mut now = Halves::begun();
    (0..count)
        .map(|_| {
            // Up to one start that ends early, and then one that does not.
            let writes = now.start();
            let crash = choose(writes.len() + 1);
            now = now.after_each(&writes)[crash];
            if crash != writes.len() {
                now = *now.after_each(&now.start()).last().unwrap();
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
    let mut mixes = 0;
    for (at, one) in sessions.iter().enumerate() {
        for halves in one {
            assert!(start(&halves.directory, &halves.marker).is_ok());
        }
        for (other_at, other) in sessions.iter().enumerate() {
            if at == other_at {
                continue;
            }
            for (directory, marker) in one
                .iter()
                .flat_map(|one| other.iter().map(move |other| (one.directory, other.marker)))
            {
                mixes += 1;
                let older = match at < other_at {
                    true => PairRefused::DirectoryOlder,
                    false => PairRefused::FolderOlder,
                };
                assert_eq!(start(&directory, &marker), Err(older));
                assert!(in_use(&directory, &marker).is_err());
                assert!(stop(&directory, &marker).is_err());
            }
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

#[test]
fn a_start_says_whether_the_last_stop_was_clean() {
    let day = |phase| Directory {
        folder: FOLDER,
        phase,
    };
    let marker = |day| Marker {
        folder: FOLDER,
        day,
    };
    let half = |phase| PairWrite::Directory(day(phase));
    let on = |from| {
        vec![
            half(Phase::Advancing { from }),
            PairWrite::Marker(from + 1),
            half(Phase::Open { day: from + 1 }),
        ]
    };
    let from_advancing = |first: Vec<PairWrite>| [first, on(6)].concat();
    let rows = [
        (Phase::Sealed { day: 5 }, 5, true, on(5)),
        (Phase::Open { day: 5 }, 5, false, on(5)),
        (
            Phase::Advancing { from: 5 },
            5,
            false,
            from_advancing(vec![PairWrite::Marker(6), half(Phase::Sealed { day: 6 })]),
        ),
        (
            Phase::Advancing { from: 5 },
            6,
            false,
            from_advancing(vec![half(Phase::Sealed { day: 6 })]),
        ),
    ];
    for (phase, number, clean, writes) in rows {
        let answer = start(&day(phase), &marker(number)).unwrap();
        assert_eq!((answer.clean, answer.writes), (clean, writes));
    }
    for (phase, number, refusal) in [
        (Phase::Sealed { day: 5 }, 4, PairRefused::FolderOlder),
        (Phase::Sealed { day: 5 }, 6, PairRefused::DirectoryOlder),
        (Phase::Open { day: 5 }, 4, PairRefused::FolderOlder),
        (Phase::Open { day: 5 }, 6, PairRefused::DirectoryOlder),
        (Phase::Advancing { from: 5 }, 4, PairRefused::FolderOlder),
        (Phase::Advancing { from: 5 }, 7, PairRefused::DirectoryOlder),
    ] {
        assert_eq!(start(&day(phase), &marker(number)), Err(refusal));
    }
    let elsewhere = Marker {
        folder: FolderId([8; 16]),
        day: 5,
    };
    let open = day(Phase::Open { day: 5 });
    assert_eq!(start(&open, &elsewhere), Err(PairRefused::OtherFolder));
    assert_eq!(in_use(&open, &elsewhere), Err(PairRefused::OtherFolder));
    assert_eq!(in_use(&open, &marker(5)), Ok(5));
    for phase in [Phase::Sealed { day: 5 }, Phase::Advancing { from: 5 }] {
        assert_eq!(in_use(&day(phase), &marker(5)), Err(PairRefused::NotOpen));
    }
}

/// Paragraph 63.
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
    assert!(Directory::read(&bytes(0, 1, 1)).is_ok());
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
        assert!(Directory::read(&bytes(phase, from, to)).is_err());
    }
    // A start that could not be followed by a stop does not begin.
    let last = Halves {
        directory: Directory {
            folder: FOLDER,
            phase: Phase::Sealed { day: u64::MAX - 2 },
        },
        marker: Marker {
            folder: FOLDER,
            day: u64::MAX - 2,
        },
    };
    let refusal = refused(start(&last.directory, &last.marker));
    assert_eq!(refusal, PairRefused::Limit);
}

/// The same with the bytes of both halves, on a disk that ends at every step.
#[test]
fn a_start_on_a_real_disk_ends_anywhere_and_goes_on() {
    let vault = protected().2.vault;
    let world = World::default();
    begin_on(&world, &vault, None).unwrap();
    let (directory, marker) = halves(&world, &vault);
    let base = world.snapshot();
    world.no_trouble();
    let run = |world: &World| -> std::io::Result<()> {
        for write in start(&directory, &marker).unwrap().writes {
            carry_out(world, &vault, None, write)?;
        }
        Ok(())
    };
    run(&world).unwrap();
    let steps = world.steps();
    let mut left = 0;
    for step in 0..steps {
        let world = World::of(&base);
        world.trouble(step, Trouble::Kill);
        let _ = run(&world);
        for ending in world.endings() {
            left += 1;
            let world = World::of(&ending);
            let (directory, marker) = halves(&world, &vault);
            for write in start(&directory, &marker).unwrap().writes {
                carry_out(&world, &vault, None, write).unwrap();
            }
            let (directory, marker) = halves(&world, &vault);
            assert!(in_use(&directory, &marker).is_ok());
        }
    }
    assert!(left > steps, "{left}");
}

/// Paragraph 58: another folder id or root is refused.
#[test]
fn a_marker_of_another_root_or_folder_is_refused() {
    let vault = protected().2.vault;
    let marker = vault.pair_key(FOLDER).unwrap().marker(5).unwrap();
    let elsewhere = vault.pair_key(FolderId([8; 16])).unwrap();
    assert_eq!(elsewhere.read(&marker), Err(PairRefused::OtherFolder));

    let world = World::default();
    let mut other = super::protection(&world, crate::Platform::Linux, 77);
    let other = other
        .create(&super::entry(4), &super::recovery(5), false)
        .unwrap()
        .vault;
    let other = other.pair_key(FOLDER).unwrap();
    assert_eq!(other.read(&marker), Err(PairRefused::OtherFolder));
}

/// The states of paragraph 72, each half by itself.
#[test]
fn a_pair_begins_where_nothing_or_its_own_beginning_stands() {
    let old = PairOf {
        root: RootId([2; 16]),
        folder: FolderId([8; 16]),
    };
    let other_folder = PairOf {
        folder: FolderId([8; 16]),
        ..PAIR
    };
    let stranger = PairOf {
        root: RootId([3; 16]),
        folder: FOLDER,
    };
    let directory = |of: PairOf, phase| Found::Opens {
        root: of.root,
        half: Directory {
            folder: of.folder,
            phase,
        },
    };
    let marker = |of: PairOf, day| Found::Opens {
        root: of.root,
        half: Marker {
            folder: of.folder,
            day,
        },
    };
    let (sealed, open) = (|day| Phase::Sealed { day }, |day| Phase::Open { day });

    // The one state of each half that its own beginning leaves.
    let begun = directory(PAIR, sealed(1));
    let marked = marker(PAIR, 1);
    let own = [
        (Found::Missing, Found::Missing),
        (begun, Found::Missing),
        (begun, marked),
    ];
    let mut directories = vec![
        Found::Missing,
        begun,
        directory(PAIR, sealed(2)),
        directory(PAIR, open(1)),
        directory(PAIR, Phase::Advancing { from: 1 }),
        Found::Closed,
    ];
    let mut markers = vec![Found::Missing, marked, marker(PAIR, 2), Found::Closed];
    for of in [old, other_folder, stranger] {
        directories.extend([directory(of, sealed(1)), directory(of, open(9))]);
        markers.extend([marker(of, 1), marker(of, 9)]);
    }
    let named = [
        None,
        Some(old),
        Some(other_folder),
        Some(stranger),
        Some(PAIR),
    ];
    let mut allowed = 0;
    for replaces in named {
        // Naming itself replaces nothing: that would set its count back.
        let named = replaces.filter(|named| *named != PAIR);
        let of_named = |root, folder| named == Some(PairOf { root, folder });
        for directory in &directories {
            for marker in &markers {
                let from_named = match (directory, marker) {
                    (Found::Closed, _) | (_, Found::Closed) => false,
                    (directory, marker) => {
                        let directory_fits = match directory {
                            Found::Opens { root, half } => {
                                *directory == begun || of_named(*root, half.folder)
                            }
                            _ => true,
                        };
                        let marker_fits = match marker {
                            Found::Opens { root, half } => {
                                (*directory, *marker) == (begun, marked)
                                    || of_named(*root, half.folder)
                            }
                            _ => true,
                        };
                        named.is_some() && directory_fits && marker_fits
                    }
                };
                let expected = own.contains(&(*directory, *marker)) || from_named;
                let answer = begin(PAIR, directory, marker, replaces);
                let state = format!("{directory:?} {marker:?} {replaces:?}");
                match answer {
                    Ok(writes) => {
                        assert!(expected, "{state}");
                        let first = Halves::begun().directory;
                        assert_eq!(writes, [PairWrite::Directory(first), PairWrite::Marker(1)]);
                        allowed += 1;
                    }
                    Err(refusal) => {
                        assert!(!expected, "{state}");
                        let closed = Found::Closed == *directory || Found::Closed == *marker;
                        let why = match closed {
                            true => PairRefused::Damaged,
                            false => PairRefused::Stands,
                        };
                        assert_eq!(refusal, why, "{state}");
                    }
                }
            }
        }
    }
    // Three of its own with and without a name, and for each of three named
    // pairs: its directory (2) by nothing or its marker (3), and nothing or the
    // beginning by its marker (2 * 2).
    assert_eq!(allowed, 5 * 3 + 3 * (2 * 3 + 2 * 2));
}

/// Begun where nothing stands and in the place of another root's pair, ended at
/// every step: it can begin again, and then a session starts.
#[test]
fn a_beginning_that_ended_anywhere_begins_again() {
    let old = protected().2.vault;
    let new = new_root(&old);
    let empty = World::default();
    let taken = World::default();
    begin_on(&taken, &old, None).unwrap();
    let (directory, marker) = halves(&taken, &old);
    for write in start(&directory, &marker).unwrap().writes {
        carry_out(&taken, &old, None, write).unwrap();
    }
    // Without the name of what it replaces it changes nothing.
    let before = taken.snapshot();
    let refusal = begin_on(&taken, &new, None);
    assert!(refusal.is_err() && taken.snapshot() == before);

    for (base, replaces) in [(empty, None), (taken, Some(&old))] {
        let base = base.snapshot();
        let whole = World::of(&base);
        begin_on(&whole, &new, replaces).unwrap();
        assert!(whole.is_kept());
        let steps = whole.steps();
        for step in 0..steps {
            for trouble in [Trouble::Kill, Trouble::NoSpace] {
                let world = World::of(&base);
                world.trouble(step, trouble);
                assert!(begin_on(&world, &new, replaces).is_err());
                for ending in world.endings() {
                    let world = World::of(&ending);
                    begin_on(&world, &new, replaces).unwrap();
                    let (directory, marker) = halves(&world, &new);
                    assert!(start(&directory, &marker).unwrap().clean);
                    for folder in world.snapshot() {
                        assert_eq!(folder.len(), 1);
                    }
                }
            }
        }
    }
}

/// A half that is damaged is replaced by nobody, named or not.
#[test]
fn a_beginning_leaves_a_damaged_half_alone() {
    let old = protected().2.vault;
    let new = new_root(&old);
    for (at, name) in [(0, "pair.kseal"), (1, "marker")] {
        let world = World::default();
        begin_on(&world, &old, None).unwrap();
        let mut damaged = world.snapshot()[at][name].clone();
        *damaged.last_mut().unwrap() ^= 1;
        world.put(at, name, &damaged);
        let before = world.snapshot();
        for (vault, replaces) in [(&old, None), (&new, Some(&old))] {
            assert!(begin_on(&world, vault, replaces).is_err());
            assert_eq!(world.snapshot(), before);
        }
    }
}

fn new_root(old: &Vault) -> Vault {
    let (entry, recovery) = (super::entry(6), super::recovery(7));
    crate::NewRoot::after(old, &entry, &recovery, &mut Dice(8))
        .unwrap()
        .vault
}

/// Begins as the migration does: looks at both halves with the keys of the new
/// root and of the one it replaces, asks, and carries the writes out.
fn begin_on(world: &World, vault: &Vault, replaces: Option<&Vault>) -> std::io::Result<()> {
    let [inside, closed] = world.folders();
    let bytes = closed.read("marker", 200)?;
    let look = |vault: &Vault| {
        let key = vault.sealing_key(Purpose::Pair).unwrap();
        let files = SealedFiles::new(&inside);
        let name = Name::new(PAIR_NAME).unwrap();
        let reading = files.read(FileName::new("pair").unwrap(), &key, name);
        let marker = vault.pair_key(FOLDER).unwrap().found(bytes.as_deref());
        (Directory::found(&reading, &key), marker)
    };
    let (mut directory, mut marker) = look(vault);
    if let Some(old) = replaces {
        let before = look(old);
        (directory, marker) = (directory.or(before.0), marker.or(before.1));
    }
    let pair = |vault: &Vault| vault.pair_key(FOLDER).unwrap().pair();
    let writes = begin(pair(vault), &directory, &marker, replaces.map(pair));
    for write in writes.map_err(std::io::Error::other)? {
        carry_out(world, vault, replaces, write)?;
    }
    Ok(())
}

/// One write, whole. `replaces` is the root before, whose half may stand there.
fn carry_out(
    world: &World,
    vault: &Vault,
    replaces: Option<&Vault>,
    write: PairWrite,
) -> std::io::Result<()> {
    let [inside, closed] = world.folders();
    match write {
        PairWrite::Directory(directory) => {
            let mut files = SealedFiles::with_random(inside, Dice(world.steps() as u64 + 1));
            let key = |vault: &Vault| vault.sealing_key(Purpose::Pair).unwrap();
            let name = Name::new(PAIR_NAME).unwrap();
            let file = FileName::new("pair").unwrap();
            let old = key(replaces.unwrap_or(vault));
            files
                .write_over(file, &old, &key(vault), name, &directory.bytes().unwrap())
                .map_err(std::io::Error::other)
        }
        PairWrite::Marker(day) => {
            let bytes = vault.pair_key(FOLDER).unwrap().marker(day).unwrap();
            write_beside(&closed, "marker.new", &bytes)?;
            closed.rename("marker.new", "marker")?;
            closed.sync_folder()
        }
    }
}

fn halves(world: &World, vault: &Vault) -> (Directory, Marker) {
    let [inside, closed] = world.folders();
    let files = SealedFiles::new(inside);
    let key = vault.sealing_key(Purpose::Pair).unwrap();
    let name = Name::new(PAIR_NAME).unwrap();
    let Reading::Open(half) = files.read(FileName::new("pair").unwrap(), &key, name) else {
        panic!("the directory's half does not open");
    };
    let marker = closed.read("marker", 200).unwrap().unwrap();
    let marker = vault.pair_key(FOLDER).unwrap().read(&marker).unwrap();
    (Directory::read(&half).unwrap(), marker)
}
