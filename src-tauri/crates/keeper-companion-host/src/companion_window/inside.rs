//! What keeper's own page is told of the companion's page inside keeper's
//! window (AA/AD-7): how it is, where, and which conversation it is at, read
//! from the path it stands on and nothing else.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use keeper_companion_api::{CompanionInsidePlace, CompanionInsideState, CompanionInsideVm};
use tokio::sync::watch;
use url::Url;

use super::pairing::{Pairing, Stands};
use super::Host;

/// How long the page may be on its way, questions to the person not counted.
/// Longer than one document may take to load, which the view itself says.
pub(super) const STARTS_WITHIN: Duration = Duration::from_secs(45);

/// What is told, and which view it is about: one that ended says nothing of
/// the next.
#[derive(Default)]
struct Told {
    vm: CompanionInsideVm,
    view: u64,
}

#[derive(Clone, Default)]
pub(super) struct Board(Arc<Mutex<Told>>, Arc<watch::Sender<CompanionInsideVm>>);

impl Board {
    fn lock(&self) -> std::sync::MutexGuard<'_, Told> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn vm(&self) -> CompanionInsideVm {
        self.lock().vm.clone()
    }

    /// The same, now and at each change.
    pub(super) fn follow(&self) -> watch::Receiver<CompanionInsideVm> {
        self.1.subscribe()
    }

    pub(super) fn failed(&self) -> bool {
        self.lock().vm.state == CompanionInsideState::Failed
    }

    /// Another view begins, or none is there any more: what is said of the
    /// ones before is about nothing from here on. Answers the new one's name.
    pub(super) fn turn(&self, host: &impl Host, vm: CompanionInsideVm) -> u64 {
        let view = {
            let mut told = self.lock();
            told.view += 1;
            told.view
        };
        self.change(host, view, |now| *now = vm);
        view
    }

    /// Change what is told of `view`; keeper's page hears it when it differs.
    pub(super) fn change(
        &self,
        host: &impl Host,
        view: u64,
        change: impl FnOnce(&mut CompanionInsideVm),
    ) {
        let mut told = self.lock();
        if told.view != view {
            return;
        }
        let was = told.vm.clone();
        change(&mut told.vm);
        if told.vm == was {
            return;
        }
        let vm = told.vm.clone();
        // Said under the lock: what is said last is what is so.
        #[cfg(target_os = "linux")]
        crate::companion_process::inside::ready(vm.state == CompanionInsideState::Ready);
        tracing::debug!(state = ?vm.state, place = ?vm.place, "companion: the view inside keeper");
        host.inside(&vm);
        self.1.send_replace(vm);
    }
}

pub(super) fn place(inside: bool) -> CompanionInsidePlace {
    if inside {
        CompanionInsidePlace::Inside
    } else {
        CompanionInsidePlace::Window
    }
}

/// How a page is that stands so and `signed` in when it was to be.
pub(super) fn state(stands: &Stands, pairing: &Pairing, signed: bool) -> CompanionInsideState {
    if stands.failed || !signed {
        CompanionInsideState::Failed
    } else if stands.drawn && pairing.settled(stands) {
        CompanionInsideState::Ready
    } else {
        CompanionInsideState::Starting
    }
}

/// The conversation an address of the companion server's shows, and the
/// environment that holds it.
pub(super) fn conversation(at: &Url) -> (Option<String>, Option<String>) {
    let Some(parts): Option<Vec<String>> = at
        .path_segments()
        .into_iter()
        .flatten()
        .map(|part| {
            percent_encoding::percent_decode_str(part)
                .decode_utf8()
                .ok()
                .map(|part| part.into_owned())
        })
        .collect()
    else {
        return (None, None);
    };
    let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
    let (environment, thread) = match parts[..] {
        ["linked", _, environment, thread] | ["threads", environment, thread] => {
            (environment, thread)
        }
        // Pages of the server's own, whose second part is no conversation.
        ["draft" | "settings" | "projects" | "linked" | "threads", _] => return (None, None),
        [environment, thread] => (environment, thread),
        _ => return (None, None),
    };
    if environment.is_empty() || thread.is_empty() {
        return (None, None);
    }
    (Some(thread.to_owned()), Some(environment.to_owned()))
}

/// The address on `origin` of a conversation [`conversation`] read; `None` when
/// it would be another one's.
pub(super) fn address(origin: &Url, (environment, thread): &(String, String)) -> Option<Url> {
    let mut at = origin.clone();
    at.path_segments_mut()
        .ok()?
        .clear()
        .extend([environment, thread]);
    let same = conversation(&at) == (Some(thread.clone()), Some(environment.clone()));
    same.then_some(at)
}

/// Which conversation is to stand there when the window is opened again as it
/// was, of a page that `stands` where the person took it.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Last {
    Conversation((String, String)),
    /// A new one, that has no id yet: also where the server's page goes from a
    /// conversation that is gone.
    New,
    /// Nothing that changes it: a page of settings, or one passed through; or a
    /// conversation shown through another machine's link, whose two ids alone
    /// would not lead back to it.
    Same,
}

pub(super) fn last(stands: &Stands, pairing: &Pairing) -> Last {
    if !stands.drawn || !pairing.settled(stands) {
        return Last::Same;
    }
    let at = pairing.is_at(stands);
    if at.path().starts_with("/linked/") {
        return Last::Same;
    }
    match conversation(&at) {
        (Some(thread), Some(environment)) => Last::Conversation((environment, thread)),
        _ if at.path().starts_with("/draft/") => Last::New,
        _ => Last::Same,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use keeper_companion_api::WindowSignInVm;

    use super::super::pairing::{SignIn, Step};
    use super::*;

    const ORIGIN: &str = "http://127.0.0.1:3773";

    /// Keeps what keeper's page is told.
    #[derive(Clone, Default)]
    struct Page(Arc<Mutex<Vec<CompanionInsideVm>>>);

    impl Host for Page {
        fn data_dir(&self) -> Option<std::path::PathBuf> {
            None
        }
        fn program(&self) -> std::io::Result<std::path::PathBuf> {
            Err(std::io::Error::other("none"))
        }
        fn browse(&self, _: &Url) {}
        async fn ask(&self) -> bool {
            false
        }
        async fn sign_in(&self, _: bool) -> Result<SignIn, keeper_runtime_api::OpError> {
            Ok(SignIn::AskFirst)
        }
        fn inside(&self, vm: &CompanionInsideVm) {
            self.0.lock().expect("told").push(vm.clone());
        }
    }

    /// Only a change is told, and a view that ended says nothing of the one
    /// after it.
    #[test]
    fn what_is_told_is_about_the_view_that_is_there() {
        let (page, board) = (Page::default(), Board::default());
        let starting = CompanionInsideVm {
            state: CompanionInsideState::Starting,
            ..CompanionInsideVm::default()
        };
        let first = board.turn(&page, starting.clone());
        board.change(&page, first, |vm| vm.state = CompanionInsideState::Starting);
        board.change(&page, first, |vm| vm.state = CompanionInsideState::Failed);
        assert!(board.failed());
        let second = board.turn(&page, starting);
        board.change(&page, first, |vm| *vm = CompanionInsideVm::default());
        assert_eq!(board.vm().state, CompanionInsideState::Starting);
        board.change(&page, second, |vm| vm.state = CompanionInsideState::Ready);
        let told: Vec<_> = page
            .0
            .lock()
            .expect("told")
            .iter()
            .map(|vm| vm.state)
            .collect();
        assert_eq!(
            told,
            [
                CompanionInsideState::Starting,
                CompanionInsideState::Failed,
                CompanionInsideState::Starting,
                CompanionInsideState::Ready,
            ]
        );
    }

    /// It is there to be seen once it loaded, is signed in and stands where
    /// the person goes; the server's own first page on the way is not that.
    #[test]
    fn it_is_ready_where_the_person_goes_and_not_on_the_way() {
        let url = |path: &str| Url::parse(&format!("{ORIGIN}{path}")).expect(path);
        let (now, place) = (Instant::now(), url("/env-1/t1"));
        let mut pairing = Pairing::new(url("/"), place.clone());
        let mut stands = Stands::default();
        let is = |stands: &Stands, pairing: &Pairing| state(stands, pairing, true);
        assert_eq!(is(&stands, &pairing), CompanionInsideState::Starting);
        stands.at("/pair".to_owned(), now);
        stands.drew();
        assert_eq!(pairing.seen(&stands), Step::SignIn);
        assert_eq!(is(&stands, &pairing), CompanionInsideState::Starting);
        assert_eq!(
            state(&stands, &pairing, false),
            CompanionInsideState::Failed
        );
        assert_eq!(pairing.is_at(&stands), place);

        let code = WindowSignInVm {
            url: format!("{ORIGIN}/pair#token=x"),
            origin: ORIGIN.to_owned(),
        };
        pairing.code(&code).expect("on its origin");
        stands.at("/".to_owned(), now);
        assert_eq!(pairing.seen(&stands), Step::Go(place.clone()));
        assert_eq!(is(&stands, &pairing), CompanionInsideState::Starting);
        assert_eq!(pairing.is_at(&stands), place);
        stands.at("/env-1/t1".to_owned(), now);
        assert_eq!(pairing.seen(&stands), Step::Nothing);
        assert_eq!(is(&stands, &pairing), CompanionInsideState::Ready);

        // The person goes elsewhere in it; then its page ends.
        stands.at("/env-1/t2".to_owned(), now);
        assert_eq!(pairing.is_at(&stands), url("/env-1/t2"));
        stands.fails();
        assert_eq!(is(&stands, &pairing), CompanionInsideState::Failed);
        assert_eq!(pairing.is_at(&stands), url("/env-1/t2"), "to come back to");
        // Brought back, where it stands is said before that it is drawn.
        stands.at("/env-1/t2".to_owned(), now);
        assert_eq!(is(&stands, &pairing), CompanionInsideState::Starting);
        stands.drew();
        assert_eq!(is(&stands, &pairing), CompanionInsideState::Ready);
    }

    /// Only where the person took a page that is there counts, and an address is
    /// the conversation's it was made of or none.
    #[test]
    fn the_last_one_is_the_one_the_person_was_at() {
        let origin = Url::parse(ORIGIN).expect("o");
        let ids = |e: &str, t: &str| (e.to_owned(), t.to_owned());
        let at = |ids| address(&origin, &ids).map(|at| at.path().to_owned());
        assert_eq!(at(ids("env-1", "t1")).as_deref(), Some("/env-1/t1"));
        assert_eq!(
            at(ids("env-1", "a b/c")).as_deref(),
            Some("/env-1/a%20b%2Fc")
        );
        for (e, t) in [
            ("..", "t1"),
            ("env-1", "."),
            ("", "t1"),
            ("settings", "x"),
            ("draft", "d"),
        ] {
            assert_eq!(at(ids(e, t)), None, "{e} {t}");
        }

        let now = Instant::now();
        let mut pairing = Pairing::new(origin.clone(), origin.join("/env-1/t1").expect("u"));
        let mut stands = Stands::default();
        stands.at("/env-1/t1".to_owned(), now);
        assert_eq!(last(&stands, &pairing), Last::Same, "it did not load yet");
        stands.drew();
        let first = Last::Conversation(ids("env-1", "t1"));
        assert_eq!(last(&stands, &pairing), first);
        for (path, then) in [
            ("/settings/general", Last::Same),
            ("/linked/env-1/env-2/t2", Last::Same),
            ("/", Last::Same),
            ("/draft/d1", Last::New),
            ("/pair", Last::Same),
        ] {
            stands.at(path.to_owned(), now);
            assert_eq!(last(&stands, &pairing), then, "{path}");
        }
        // Signed in again it passes through a page of its own.
        assert_eq!(pairing.seen(&stands), Step::SignIn);
        let code = WindowSignInVm {
            url: format!("{ORIGIN}/pair#token=x"),
            origin: ORIGIN.to_owned(),
        };
        pairing.code(&code).expect("on its origin");
        stands.at("/draft/d2".to_owned(), now);
        assert_eq!(last(&stands, &pairing), Last::Same);
    }

    #[test]
    fn a_conversation_is_read_from_the_path_alone() {
        let some = |t: &str, e: &str| (Some(t.to_owned()), Some(e.to_owned()));
        for (path, shows) in [
            ("/env-1/t1", some("t1", "env-1")),
            ("/env-1/t1?prompt=secret#code", some("t1", "env-1")),
            ("/env-1/a%20b%2Fc", some("a b/c", "env-1")),
            ("/linked/env-1/env-2/t2?connect=true", some("t2", "env-2")),
            ("/threads/env-1/t1", some("t1", "env-1")),
            ("/", (None, None)),
            ("/new", (None, None)),
            ("/pair", (None, None)),
            ("/draft/d1", (None, None)),
            ("/settings/general", (None, None)),
            ("/projects/p1", (None, None)),
            ("/env-1/", (None, None)),
            ("//t1", (None, None)),
            ("/a/b/c/d/e", (None, None)),
            ("/env-1/%ff/t1", (None, None)),
            ("/%ff/env-1/t1", (None, None)),
        ] {
            let at = Url::parse(&format!("http://127.0.0.1:3773{path}")).expect(path);
            assert_eq!(conversation(&at), shows, "{path}");
        }
    }
}
