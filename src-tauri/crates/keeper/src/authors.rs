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

pub(crate) fn author(server: &str, actor: &str) -> Author {
    format!("{server}\n{actor}")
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
    authors: BTreeMap<Turn, Option<Author>>,
    now: Turn,
    who: Who,
    /// The last person who worked here before this start, as [`mark`] has them.
    remembered: Option<String>,
}

impl Turns {
    pub(crate) fn begin(remembered: Option<String>) -> Self {
        Self {
            authors: BTreeMap::from([(UNKNOWN, None), (UNKNOWN + 1, None)]),
            now: UNKNOWN + 1,
            who: Who::NotYet,
            remembered,
        }
    }

    pub(crate) fn now(&self) -> Turn {
        self.now
    }

    /// Whose the words of `turn` are. `Err` for one this process never gave.
    pub(crate) fn author_of(&self, turn: Turn) -> Result<Option<&Author>, NeverGiven> {
        self.authors
            .get(&turn)
            .map(Option::as_ref)
            .ok_or(NeverGiven)
    }

    /// Who works here now, where that is known.
    pub(crate) fn author(&self) -> Option<&Author> {
        self.authors.get(&self.now).and_then(Option::as_ref)
    }

    /// Whether it is known who works here, or that nobody does.
    pub(crate) fn is_known(&self) -> bool {
        self.who != Who::NotYet
    }

    /// The remembered-person mark read from disk at startup, if any.
    pub(crate) fn remembered(&self) -> Option<&str> {
        self.remembered.as_deref()
    }

    /// Whoever works here now and their mark, when a signed-in person is confirmed.
    pub(crate) fn current_person_mark(&self) -> Option<(&Author, String)> {
        match &self.who {
            Who::Person(person) => Some((&person.author, mark(person))),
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
            Who::Person(person) if first && self.remembered.as_ref() == Some(&mark(person)) => {
                self.authors.insert(self.now, Some(person.author.clone()));
                Change::Known
            }
            Who::Nobody if first => Change::Known,
            _ => {
                self.now += 1;
                let author = match &who {
                    Who::Person(person) => Some(person.author.clone()),
                    _ => None,
                };
                self.authors.insert(self.now, author);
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
fn mark(person: &Person) -> String {
    hash(&format!("{}\n{}", person.author, person.credential))
}

fn place(folder: &Path) -> PathBuf {
    folder.join("last-here")
}

pub(crate) fn remembered(folder: &Path) -> Option<String> {
    std::fs::read_to_string(place(folder)).ok()
}

/// Remember who works here. Where that fails nobody is remembered: at the next start what
/// is typed before they are named stays unknown, which is the safe side.
pub(crate) fn remember(folder: &Path, who: &Who) -> std::io::Result<()> {
    match std::fs::remove_file(place(folder)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    match who {
        Who::Person(person) => std::fs::write(place(folder), mark(person)),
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

    #[test]
    fn a_turn_becomes_the_remembered_persons_and_nobody_elses() {
        let ana = Some(mark(&person("ana", "1")));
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
        }
        let mut turns = Turns::begin(None);
        assert_eq!(turns.works_here(named("ana", "1")), Change::Another);
    }

    /// Proof is of the first answer alone: after a sign-out also the very same credential
    /// begins a turn of its own.
    #[test]
    fn every_change_after_the_first_answer_is_another_turn() {
        let mut turns = Turns::begin(Some(mark(&person("ana", "1"))));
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
        assert_eq!(turns.author_of(UNKNOWN), Ok(None));
        assert_eq!(turns.author_of(99), Err(NeverGiven));
    }

    #[test]
    fn what_is_remembered_names_nobody() {
        let place = tempfile::tempdir().expect("a place");
        assert_eq!(remembered(place.path()), None);
        remember(place.path(), &named("ana", "1")).expect("written");
        let kept = remembered(place.path()).expect("kept");
        assert!(!kept.contains("ana") && !kept.contains("hq.example"));
        assert_eq!(kept, mark(&person("ana", "1")));
        remember(place.path(), &Who::Nobody).expect("forgotten");
        assert_eq!(remembered(place.path()), None);
    }
}
