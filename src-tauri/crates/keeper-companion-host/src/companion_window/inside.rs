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
    let parts: Vec<String> = at
        .path_segments()
        .into_iter()
        .flatten()
        .filter_map(|part| {
            let part = percent_encoding::percent_decode_str(part).decode_utf8();
            part.ok().map(|part| part.into_owned())
        })
        .collect();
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
        stands.drew();
        assert_eq!(is(&stands, &pairing), CompanionInsideState::Ready);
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
        ] {
            let at = Url::parse(&format!("http://127.0.0.1:3773{path}")).expect(path);
            assert_eq!(conversation(&at), shows, "{path}");
        }
    }
}
