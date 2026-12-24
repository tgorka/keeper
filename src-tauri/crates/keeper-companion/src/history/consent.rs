//! The person's yes (CO/AD-13, E01-REQ-23): `companion.keep`, which choice
//! covers a conversation, and whether the drive's readers are still those the
//! person saw.
//!
//! A yes needs the server it is for. Taking one back needs nothing but
//! keeper's own memory, so it works whether the server runs or not and with
//! the switch off ([`take_back`]).

use std::collections::{BTreeMap, BTreeSet};

use keeper_companion_api::{CompanionStatusVm, KeepInput, KeepScope};
use keeper_ports::companion::{
    Consent, ConsentScope, DriveFacts, History, StoreError, ThreadRecord, Written,
};

use crate::health::Stopped;
use crate::{Companion, Fault, Notice};

/// The choice that covers `project`'s conversations: its own, else `All`.
#[must_use]
pub fn covering<'a>(choices: &'a [Consent], project: &str) -> Option<&'a Consent> {
    let own =
        |choice: &&Consent| matches!(&choice.scope, ConsentScope::Project(id) if id == project);
    choices.iter().find(own).or_else(|| {
        choices
            .iter()
            .find(|choice| choice.scope == ConsentScope::All)
    })
}

/// Whether `thread` is kept under `choice` without being asked for: it began
/// after that yes, or was `written` in that drive under it since, which only
/// the person's asking did. What was written elsewhere, or under a yes before
/// this one, says nothing: this one is for these readers, from then on.
#[must_use]
pub fn by_itself(choice: &Consent, written: Option<&Written>, thread: &ThreadRecord) -> bool {
    thread.created_at_ms >= choice.since_ms
        || written.is_some_and(|written| {
            written.drive == choice.drive && written.yes_ms == choice.since_ms
        })
}

/// Whether a choice of `choices` for `drive` saw other readers than it has.
#[must_use]
pub fn stale(choices: &[Consent], drive: &DriveFacts) -> bool {
    choices
        .iter()
        .any(|choice| choice.drive == drive.id && !same_readers(drive, &choice.readers))
}

/// Whether `drive`'s readers are the ones the person saw: readers keeper does
/// not know now are not.
#[must_use]
pub fn same_readers(drive: &DriveFacts, seen: &[String]) -> bool {
    let Some(readers) = &drive.readers else {
        return false;
    };
    let now: BTreeSet<&str> = readers.iter().map(|reader| reader.id.as_str()).collect();
    let seen: BTreeSet<&str> = seen.iter().map(String::as_str).collect();
    now == seen
}

fn refused(sentence: &str) -> Fault {
    Fault::Refused(sentence.to_owned())
}

/// The homes whose choices are told and taken back: the one the server found
/// since the switch went on has, else every one a choice stands for. The
/// person is shown no home, so what they take back then is taken back in each.
fn homes(history: &dyn History, found: Option<String>) -> Result<Vec<String>, StoreError> {
    found.map_or_else(|| history.homes(), |home| Ok(vec![home]))
}

/// What the person chose, as keeper remembers it while the server says
/// nothing of itself: of two homes' choices of one scope the newer, `All`
/// last.
pub(crate) async fn remembered(companion: &Companion) -> Vec<Consent> {
    let (history, found) = (companion.remembered(), companion.environment());
    let read = super::blocking(move || {
        let mut newest: BTreeMap<ConsentScope, Consent> = BTreeMap::new();
        for home in homes(history.as_ref(), found)? {
            for choice in history.consents(&home)? {
                let had = newest.get(&choice.scope);
                if had.is_none_or(|had| had.since_ms < choice.since_ms) {
                    newest.insert(choice.scope.clone(), choice);
                }
            }
        }
        Ok(newest.into_values().collect())
    });
    // What does not read is logged there, and claimed by nobody.
    read.await.unwrap_or_default()
}

/// What the server calls the project `id` now, clean; `None` while it lists
/// none of that id, or gives it no name.
fn title_of(companion: &Companion, id: &str) -> Option<String> {
    let title = companion.listing(|listing| listing.project(id).map(|p| p.title.clone()))?;
    Some(companion.clean(title.trim())).filter(|title| !title.is_empty())
}

/// Remember what the server calls each project chosen by itself, so that its
/// choice is named while the server says nothing: one chosen by an earlier
/// keeper, or called something else since.
pub(crate) async fn name_choices(companion: &Companion) {
    let Ok(environment) = super::environment(companion).await else {
        return;
    };
    let (history, home) = (companion.remembered(), environment.clone());
    let Ok(choices) = super::blocking(move || history.consents(&home)).await else {
        return;
    };
    let called: Vec<(String, String)> = choices
        .into_iter()
        .filter_map(|choice| {
            let ConsentScope::Project(id) = choice.scope else {
                return None;
            };
            let title = title_of(companion, &id)?;
            (choice.project_title.as_ref() != Some(&title)).then_some((id, title))
        })
        .collect();
    if called.is_empty() {
        return;
    }
    let history = companion.remembered();
    // One that is not remembered was logged there, and is tried again.
    let _ = super::blocking(move || {
        called
            .iter()
            .try_for_each(|(id, title)| history.name_project(&environment, id, title))
    })
    .await;
}

/// Forget the choice of `scope`, whatever the server does and with the switch
/// off too.
async fn take_back(companion: &Companion, scope: ConsentScope) -> Result<CompanionStatusVm, Fault> {
    let (history, found) = (companion.remembered(), companion.environment());
    let removed = super::blocking(move || {
        let mut removed = Vec::new();
        for home in homes(history.as_ref(), found)? {
            if history.remove_consent(&home, &scope)? {
                removed.push(home);
            }
        }
        Ok(removed)
    })
    .await?;
    let any = !removed.is_empty();
    for home in removed {
        mend(companion, home).await;
    }
    if any {
        companion.notices().say(Notice::HistoryChanged);
        companion.notices().moved();
    }
    Ok(crate::status::status(companion).await)
}

/// `companion.keep`.
pub async fn keep(companion: &Companion, input: KeepInput) -> Result<CompanionStatusVm, Fault> {
    let scope = match (input.scope, input.project_id) {
        (KeepScope::Project, Some(id)) if !id.trim().is_empty() => ConsentScope::Project(id),
        (KeepScope::Project, _) => {
            return Err(Fault::Invalid {
                field: "projectId",
                detail: "a project's choice names the project".to_owned(),
            })
        }
        (KeepScope::All, None) => ConsentScope::All,
        (KeepScope::All, Some(_)) => {
            return Err(Fault::Invalid {
                field: "projectId",
                detail: "a choice for every project names none".to_owned(),
            })
        }
    };
    let Some(id) = input.drive else {
        return take_back(companion, scope).await;
    };
    let environment = super::environment(companion).await?;
    let remembered = companion.remembered();
    let drives = companion.drives();
    let wanted = id.clone();
    let drive = tokio::task::spawn_blocking(move || drives.drive(&wanted))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| refused("keeper holds no such drive on this device."))?;
    if drive.readers.is_none() {
        return Err(refused(
            "keeper does not know who reads this drive yet, so it cannot be chosen.",
        ));
    }
    if !same_readers(&drive, &input.readers_seen) {
        return Err(refused(
            "The drive's readers are not the ones you were shown; look at them again.",
        ));
    }
    let project_title = match &scope {
        ConsentScope::Project(project) => title_of(companion, project),
        ConsentScope::All => None,
    };
    let consent = Consent {
        scope,
        project_title,
        drive: id.clone(),
        readers: input.readers_seen,
        since_ms: companion.now_ms(),
    };
    let env = environment.clone();
    super::blocking(move || {
        // Said again with nothing changed it is the yes that stands, and what
        // is kept under it goes on being kept.
        let standing = remembered.consents(&env)?.into_iter().any(|standing| {
            standing.scope == consent.scope
                && standing.drive == consent.drive
                && same_readers(&drive, &standing.readers)
        });
        if standing {
            return Ok(());
        }
        remembered.set_consent(&env, &consent)
    })
    .await?;
    mend(companion, environment).await;
    companion.notices().say(Notice::HistoryChanged);
    companion.notices().moved();
    Ok(crate::status::status(companion).await)
}

/// Mend each drive that stopped for its readers, once every choice that
/// stands for it saw them as they are. When that cannot be read a drive stays
/// stopped until its next write says otherwise: the choice itself is made.
async fn mend(companion: &Companion, environment: String) {
    let stopped = companion.health().stopped_for(Stopped::ReadersChanged);
    if stopped.is_empty() {
        return;
    }
    let (remembered, drives) = (companion.remembered(), companion.drives());
    let mended = super::blocking(move || {
        let choices = remembered.consents(&environment)?;
        let chosen = |id: &String| choices.iter().any(|choice| choice.drive == *id);
        let seen = |id: &String| {
            drives
                .drive(id)
                .is_some_and(|drive| !stale(&choices, &drive))
        };
        Ok(stopped
            .into_iter()
            .filter(|id| !chosen(id) || seen(id))
            .collect::<Vec<_>>())
    });
    for id in mended.await.unwrap_or_default() {
        companion.health().well(&id);
    }
}

#[cfg(test)]
mod tests {
    use keeper_ports::companion::Reader;

    use super::*;

    fn choice(scope: ConsentScope) -> Consent {
        Consent {
            scope,
            project_title: None,
            drive: "d".to_owned(),
            readers: Vec::new(),
            since_ms: 0,
        }
    }

    #[test]
    fn a_projects_own_choice_comes_before_all() {
        let all = choice(ConsentScope::All);
        let own = choice(ConsentScope::Project("p1".to_owned()));
        let choices = [all.clone(), own.clone()];
        assert_eq!(covering(&choices, "p1"), Some(&own));
        assert_eq!(covering(&choices, "p2"), Some(&all));
        assert_eq!(covering(&[own], "p2"), None);
    }

    #[test]
    fn readers_are_compared_as_a_set_and_unknown_is_not_the_same() {
        let reader = |id: &str| Reader {
            id: id.to_owned(),
            name: id.to_owned(),
            agent: false,
        };
        let mut drive = DriveFacts {
            id: "d".to_owned(),
            domain: "work".to_owned(),
            name: "files".to_owned(),
            root: None,
            readers: Some(vec![reader("b"), reader("a")]),
            sessions: None,
        };
        assert!(same_readers(&drive, &["a".to_owned(), "b".to_owned()]));
        assert!(!same_readers(&drive, &["a".to_owned()]));
        drive.readers = None;
        assert!(!same_readers(&drive, &[]));
    }
}
