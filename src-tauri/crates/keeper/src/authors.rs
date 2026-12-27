//! Whose time it is: who writes in keeper's windows now, and who did before.
//!
//! A page never learns who that is. It is given a number, the **turn**, and everything
//! that is typed there carries the turn it began in, to the end: this table alone turns
//! one into a person. So nothing asks "who works here now" about words that are older
//! than the answer.
//!
//! - A turn is one person's for as long as keeper runs, and is never given anybody else.
//! - Until it is known whose domains this device holds, the turn is nobody's. When that
//!   becomes known the turn becomes theirs in one case: they are who this disk remembered
//!   from before this start, by the same credential, which a new sign-in replaces. Then
//!   nobody else can have written meanwhile. In every other case a new turn begins, and
//!   what was typed stays unknown.
//! - [`UNKNOWN`] is the turn of what nobody can vouch for.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

pub(crate) type Turn = u32;

/// Words of whom keeper cannot tell. Always there, and never anybody's.
pub(crate) const UNKNOWN: Turn = 0;

/// Who works here, as the agents server's client says it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Who {
    /// That was not read yet.
    NotYet,
    /// This device holds nobody's domains.
    Nobody,
    Person(Person),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Person {
    pub author: Author,
    /// This device's credential for them: another one after each sign-in.
    pub credential: String,
}

/// A person on a server; `None` is one whom keeper does not know.
pub(crate) type Author = String;

/// What `last-here` remembers from before this start: the credential mark (which proves
/// continuity of the same sign-in) and the stable author mark (which lets confirmed
/// provisional recovery survive credential rotation without leaking while signed out).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Remembered {
    pub credential: String,
    pub author: Option<String>,
}

/// Proof of who owned a given turn, tracked per turn so delayed reports from a confirmed
/// signed-out turn never inherit the startup mark.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TurnProof {
    /// Before the first identity answer, or an early turn that was not proven to belong to
    /// the remembered person.
    Unconfirmed,
    /// Confirmed signed-out turn (`Who::Nobody`).
    Nobody,
    /// Confirmed signed-in person.
    Person(Author),
}

impl TurnProof {
    pub(crate) fn author(&self) -> Option<&Author> {
        match self {
            Self::Person(author) => Some(author),
            Self::Unconfirmed | Self::Nobody => None,
        }
    }
}

pub(crate) fn author(server: &str, actor: &str) -> Author {
    format!("{server}\n{actor}")
}

/// Stable hashed binding for an author, independent of rotatable credentials.
pub(crate) fn author_mark(author: &str) -> String {
    hash(author)
}

/// What the name of a file says of its author: enough to tell two apart, and not who.
pub(crate) fn tag(author: Option<&str>) -> String {
    author.map_or_else(
        || "unknown".to_owned(),
        |author| hash(author)[..16].to_owned(),
    )
}

fn hash(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// What became of the turn when somebody was named.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    Nothing,
    /// The same turn, of which more is known: it is somebody's now, or certainly nobody's.
    Known,
    /// Another turn began.
    Another,
}

#[derive(Clone)]
pub(crate) struct Turns {
    proofs: BTreeMap<Turn, TurnProof>,
    now: Turn,
    who: Who,
    /// The last person who worked here before this start, as [`remembered`] read them.
    remembered: Option<Remembered>,
}

impl Turns {
    pub(crate) fn begin(remembered: Option<Remembered>) -> Self {
        Self {
            proofs: BTreeMap::from([
                (UNKNOWN, TurnProof::Unconfirmed),
                (UNKNOWN + 1, TurnProof::Unconfirmed),
            ]),
            now: UNKNOWN + 1,
            who: Who::NotYet,
            remembered,
        }
    }

    pub(crate) fn now(&self) -> Turn {
        self.now
    }

    /// Per-turn ownership proof. `Err` for a turn this process never gave.
    pub(crate) fn proof_of(&self, turn: Turn) -> Result<&TurnProof, NeverGiven> {
        self.proofs.get(&turn).ok_or(NeverGiven)
    }

    /// Whose the words of `turn` are. `Err` for one this process never gave.
    pub(crate) fn author_of(&self, turn: Turn) -> Result<Option<&Author>, NeverGiven> {
        self.proof_of(turn).map(TurnProof::author)
    }

    /// Who works here now, where that is known.
    pub(crate) fn author(&self) -> Option<&Author> {
        self.proofs.get(&self.now).and_then(TurnProof::author)
    }

    /// Whether it is known who works here, or that nobody does.
    pub(crate) fn is_known(&self) -> bool {
        self.who != Who::NotYet
    }

    /// Provisional mark persisted on early writes before identity confirms: prefers the
    /// stable hashed author mark, falling back to the legacy credential mark when an older
    /// single-line `last-here` file is present.
    pub(crate) fn remembered_provisional_mark(&self) -> Option<&str> {
        self.remembered.as_ref().map(|remembered| {
            remembered
                .author
                .as_deref()
                .unwrap_or(remembered.credential.as_str())
        })
    }

    /// Whoever works here now with both their stable author mark and their current
    /// credential mark (so older credential-bound provisional files also promote cleanly).
    pub(crate) fn current_person_marks(&self) -> Option<(&Author, String, String)> {
        match &self.who {
            Who::Person(person) => {
                Some((&person.author, author_mark(&person.author), mark(person)))
            }
            Who::NotYet | Who::Nobody => None,
        }
    }

    pub(crate) fn works_here(&mut self, who: Who) -> Change {
        // That it is asked for again is no news of who it is.
        if who == Who::NotYet || who == self.who {
            return Change::Nothing;
        }
        let first = self.who == Who::NotYet;
        let change = match &who {
            Who::Person(person)
                if first
                    && self
                        .remembered
                        .as_ref()
                        .is_some_and(|remembered| remembered.credential == mark(person)) =>
            {
                self.proofs
                    .insert(self.now, TurnProof::Person(person.author.clone()));
                Change::Known
            }
            Who::Nobody if first => {
                self.proofs.insert(self.now, TurnProof::Nobody);
                Change::Known
            }
            _ => {
                self.now += 1;
                let proof = match &who {
                    Who::Person(person) => TurnProof::Person(person.author.clone()),
                    Who::Nobody => TurnProof::Nobody,
                    Who::NotYet => TurnProof::Unconfirmed,
                };
                self.proofs.insert(self.now, proof);
                Change::Another
            }
        };
        self.who = who;
        change
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NeverGiven;

/// Who worked here last, for the next start: a hash, since it only has to be compared.
pub(crate) fn mark(person: &Person) -> String {
    hash(&format!("{}\n{}", person.author, person.credential))
}

fn place(folder: &Path) -> PathBuf {
    folder.join("last-here")
}

fn has_sealed_last_here(folder: &Path) -> std::io::Result<bool> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        let os_name = entry.file_name();
        let Some(name) = os_name.to_str() else {
            continue;
        };
        let Some((at, _)) = name.rmatch_indices('.').next() else {
            continue;
        };
        let (stem, end) = name.split_at(at);
        if keeper_paths::names::same_entry_folded(end, keeper_ports::sealed::SEALED_ENDING)
            && keeper_paths::names::same_entry_folded(stem, "last-here")
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Reject a symlinked folder, symlinked `last-here`, or `.kseal` companion before
/// reading, removing or writing.
fn ensure_no_symlink(folder: &Path, path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use keeper_ports::sealed::{open_folder, LinkedFolder};
        if open_folder(folder, LinkedFolder::Refused)?.is_none() {
            return Err(std::io::Error::from(std::io::ErrorKind::NotFound));
        }
    }
    #[cfg(not(unix))]
    {
        let dir_meta = std::fs::symlink_metadata(folder)?;
        if dir_meta.file_type().is_symlink() || !dir_meta.file_type().is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the unsaved-files folder is not a real directory",
            ));
        }
    }
    if has_sealed_last_here(folder)? {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "a sealed last-here file stands here",
        ));
    }
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "last-here must not be a symlink",
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

pub(crate) fn remembered(folder: &Path) -> Option<Remembered> {
    let path = place(folder);
    ensure_no_symlink(folder, &path).ok()?;
    let raw = std::fs::read_to_string(&path).ok()?;
    let mut lines = raw.lines().map(str::trim).filter(|line| !line.is_empty());
    let credential = lines.next()?.to_owned();
    let author = lines.next().map(str::to_owned);
    Some(Remembered { credential, author })
}

/// Remember who works here. Where that fails nobody is remembered: at the next start what
/// is typed before they are named stays unknown, which is the safe side.
pub(crate) fn remember(folder: &Path, who: &Who) -> std::io::Result<()> {
    let path = place(folder);
    ensure_no_symlink(folder, &path)?;
    match std::fs::remove_file(&path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    match who {
        Who::Person(person) => {
            use std::io::Write as _;
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
                std::os::unix::fs::OpenOptionsExt::custom_flags(
                    &mut options,
                    rustix::fs::OFlags::NOFOLLOW.bits() as i32,
                );
            }
            let mut file = options.open(&path)?;
            file.write_all(format!("{}\n{}", mark(person), author_mark(&person.author)).as_bytes())
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(actor: &str, credential: &str) -> Person {
        Person {
            author: author("https://hq.example", actor),
            credential: credential.to_owned(),
        }
    }

    fn named(actor: &str, credential: &str) -> Who {
        Who::Person(person(actor, credential))
    }

    fn remembered_of(actor: &str, credential: &str) -> Option<Remembered> {
        let p = person(actor, credential);
        Some(Remembered {
            credential: mark(&p),
            author: Some(author_mark(&p.author)),
        })
    }

    #[test]
    fn a_turn_becomes_the_remembered_persons_and_nobody_elses() {
        let ana = remembered_of("ana", "1");
        for (what, who, change) in [
            ("she is still here", named("ana", "1"), Change::Known),
            ("she signed in anew", named("ana", "2"), Change::Another),
            ("somebody else is", named("bo", "1"), Change::Another),
            ("nobody is", Who::Nobody, Change::Known),
        ] {
            let mut turns = Turns::begin(ana.clone());
            let first = turns.now();
            assert_eq!(turns.works_here(Who::NotYet), Change::Nothing);
            assert_eq!(turns.works_here(who.clone()), change, "{what}");
            assert_eq!(turns.works_here(who), Change::Nothing, "{what}");
            let theirs = turns.author_of(first).expect("given");
            let hers = author("https://hq.example", "ana");
            let proved = what == "she is still here";
            assert_eq!(theirs, proved.then_some(&hers), "{what}");
            let expected_proof = match what {
                "she is still here" => TurnProof::Person(hers),
                "nobody is" => TurnProof::Nobody,
                _ => TurnProof::Unconfirmed,
            };
            assert_eq!(turns.proof_of(first), Ok(&expected_proof), "{what}");
        }
        let mut turns = Turns::begin(None);
        assert_eq!(turns.works_here(named("ana", "1")), Change::Another);
    }

    /// Proof is of the first answer alone: after a sign-out also the very same credential
    /// begins a turn of its own.
    #[test]
    fn every_change_after_the_first_answer_is_another_turn() {
        let mut turns = Turns::begin(remembered_of("ana", "1"));
        let mut seen = vec![turns.now()];
        for who in [
            Who::Nobody,
            named("ana", "1"),
            Who::Nobody,
            named("bo", "1"),
        ] {
            turns.works_here(who);
            seen.push(turns.now());
        }
        assert_eq!(seen, [1, 1, 2, 3, 4]);
        let authors: Vec<_> = seen
            .iter()
            .map(|turn| turns.author_of(*turn).expect("given").is_some())
            .collect();
        assert_eq!(authors, [false, false, true, false, true]);
        assert_eq!(turns.proof_of(1), Ok(&TurnProof::Nobody));
        assert_eq!(turns.proof_of(3), Ok(&TurnProof::Nobody));
        assert_eq!(turns.author_of(UNKNOWN), Ok(None));
        assert_eq!(turns.author_of(99), Err(NeverGiven));
    }

    #[test]
    fn what_is_remembered_names_nobody() {
        let place = tempfile::tempdir().expect("a place");
        assert_eq!(remembered(place.path()), None);
        remember(place.path(), &named("ana", "1")).expect("written");
        let kept = remembered(place.path()).expect("kept");
        assert!(!kept.credential.contains("ana") && !kept.credential.contains("hq.example"));
        assert_eq!(kept.credential, mark(&person("ana", "1")));
        assert_eq!(kept.author, Some(author_mark(&person("ana", "1").author)));
        remember(place.path(), &Who::Nobody).expect("forgotten");
        assert_eq!(remembered(place.path()), None);
    }

    #[test]
    fn legacy_single_line_last_here_reads_and_confirms() {
        let place = tempfile::tempdir().expect("a place");
        let legacy_mark = mark(&person("ana", "1"));
        std::fs::write(place.path().join("last-here"), &legacy_mark).expect("written");
        let kept = remembered(place.path()).expect("read legacy");
        assert_eq!(kept.credential, legacy_mark);
        assert_eq!(kept.author, None);
        let mut turns = Turns::begin(Some(kept));
        assert_eq!(
            turns.remembered_provisional_mark(),
            Some(legacy_mark.as_str())
        );
        assert_eq!(turns.works_here(named("ana", "1")), Change::Known);
    }
}
