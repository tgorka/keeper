//! Signing the window in, through the companion module of a real core beside
//! a stand-in companion server: how many one-time codes keeper asks the server
//! for in each case (1, 0, 0, 1), and that a code is loaded only once and only
//! on the window's origin.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use keeper_companion_api::{WindowSignInVm, ASK_FIRST, WINDOW_SIGN_IN};
use keeper_daemon::test_support::core_beside;
use keeper_daemon::Core;
use keeper_ports::companion::{GrantState, WindowSession};
use keeper_runtime_api::ErrorCode;
use keeper_testkit::companion::{Command, FakeCompanionServer, Script, WINDOW_CODE};
use url::Url;

use super::*;

const ORIGIN: &str = "http://127.0.0.1:1";

fn at(path: &str) -> Url {
    Url::parse(&format!("{ORIGIN}{path}")).expect("an address")
}

/// The window: where its page stands, every address keeper loaded in it, and
/// the person's answers, in order.
#[derive(Default)]
struct FakePage {
    core: Option<Arc<Core>>,
    now: Mutex<Stands>,
    loaded: Mutex<Vec<Url>>,
    answers: Mutex<VecDeque<bool>>,
    asked: AtomicUsize,
    /// Where the page goes while the person is asked.
    meanwhile: Mutex<Option<String>>,
}

impl FakePage {
    fn with_core(core: Arc<Core>) -> Self {
        Self {
            core: Some(core),
            ..Self::default()
        }
    }
    fn loaded(&self) -> Vec<String> {
        let loaded = self.loaded.lock().expect("page");
        loaded.iter().map(|url| url.path().to_owned()).collect()
    }
    fn codes_loaded(&self) -> usize {
        let loaded = self.loaded.lock().expect("page");
        loaded
            .iter()
            .filter(|url| url.as_str().contains(WINDOW_CODE))
            .count()
    }
    fn will(&self, yes: bool) {
        self.answers.lock().expect("person").push_back(yes);
    }
    fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }
}

impl Page for FakePage {
    fn load(&self, url: &Url) {
        self.loaded.lock().expect("page").push(url.clone());
    }
    fn waits(&self) -> bool {
        self.now.lock().expect("page").is_pair()
    }
    async fn ask(&self) -> bool {
        self.asked.fetch_add(1, Ordering::SeqCst);
        if let Some(path) = self.meanwhile.lock().expect("page").take() {
            self.now.lock().expect("page").at(path, Instant::now());
        }
        self.answers
            .lock()
            .expect("person")
            .pop_front()
            .expect("the test said what the person answers")
    }
    async fn sign_in(&self, confirmed: bool) -> Result<SignIn, OpError> {
        let core = self.core.as_ref().expect("a core");
        let input = serde_json::json!({ "confirmed": confirmed });
        match core.local().call(WINDOW_SIGN_IN, input).await {
            Ok(answer) => serde_json::from_value(answer)
                .map(SignIn::At)
                .map_err(|_| OpError::new(ErrorCode::Internal, "native_answer", "bad answer")),
            Err(refused) if refused.reason == ASK_FIRST => Ok(SignIn::AskFirst),
            Err(refused) => Err(refused),
        }
    }
}

fn codes(server: &FakeCompanionServer) -> usize {
    server
        .commands()
        .iter()
        .filter(|command| **command == Command::WindowCode)
        .count()
}

/// The page went through `paths`.
async fn through(pairing: &Mutex<Pairing>, page: &FakePage, paths: &[&str]) {
    for path in paths {
        let now = {
            let mut now = page.now.lock().expect("page");
            now.at((*path).to_owned(), Instant::now());
            now.clone()
        };
        step(pairing, &now, page).await;
    }
}

fn window(place: &str) -> Mutex<Pairing> {
    Mutex::new(Pairing::new(Url::parse(ORIGIN).expect("o"), at(place)))
}

/// The first time, a second open with the session held, a restart, and a
/// session taken back in the server, answered yes and then no.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_window_is_signed_in_once_and_asks_only_when_taken_back() {
    let dir = tempfile::tempdir().expect("dir");
    let server = FakeCompanionServer::new(Script::connected());
    let core = Arc::new(core_beside(dir.path(), Arc::new(server.clone())));

    // The first time after connecting: signed in without asking, once.
    let (page, pairing) = (FakePage::with_core(Arc::clone(&core)), window("/thread/t1"));
    through(&pairing, &page, &["/thread/t1", "/pair"]).await;
    assert_eq!(
        (codes(&server), page.codes_loaded(), page.asked()),
        (1, 1, 0)
    );
    through(&pairing, &page, &["/", "/thread/t1", "/thread/t3"]).await;
    assert_eq!(page.loaded(), ["/pair", "/thread/t1"], "the place, once");

    // A second open while the window's session holds: nothing is issued.
    lock(&pairing).want(at("/thread/t2"));
    through(&pairing, &page, &["/thread/t2"]).await;
    assert_eq!((codes(&server), page.asked()), (1, 0));

    // keeper restarts; the window's web data kept its session.
    let (page, pairing) = (FakePage::with_core(Arc::clone(&core)), window("/thread/t1"));
    through(&pairing, &page, &["/thread/t1"]).await;
    assert_eq!((codes(&server), page.asked()), (1, 0));
    assert!(page.loaded().is_empty());

    // The person took the window's session back in the server: keeper asks,
    // and the yes signs it in.
    page.will(true);
    through(&pairing, &page, &["/pair"]).await;
    assert_eq!(
        (codes(&server), page.asked(), page.codes_loaded()),
        (2, 1, 1)
    );
    through(&pairing, &page, &["/", "/thread/t1"]).await;
    assert_eq!(page.loaded(), ["/pair", "/thread/t1"]);

    // Taken back again, and this time the person says no: nothing is issued,
    // and nobody is asked again however often the page comes back by itself,
    // until the person takes it somewhere.
    page.will(false);
    through(&pairing, &page, &["/pair", "/pair"]).await;
    assert_eq!((codes(&server), page.asked()), (2, 2));
    through(&pairing, &page, &["/", "/pair", "/", "/pair", "/", "/pair"]).await;
    assert_eq!((codes(&server), page.asked()), (2, 2));
    lock(&pairing).want(at("/thread/t1"));
    page.will(false);
    through(&pairing, &page, &["/", "/pair"]).await;
    assert_eq!((codes(&server), page.asked()), (2, 3));
    lock(&pairing).want(at("/thread/t1"));

    // Signed in by hand while the person was being asked: their yes then
    // issues nothing and takes the page nowhere.
    page.will(true);
    *page.meanwhile.lock().expect("page") = Some("/".to_owned());
    through(&pairing, &page, &["/", "/pair"]).await;
    assert_eq!((codes(&server), page.asked()), (2, 4));
    assert_eq!(page.codes_loaded(), 1);
}

/// The person chooses a conversation while keeper asks them whether to sign the
/// page in, and the page signs itself in meanwhile: it goes to what they chose,
/// whatever they answer then, and nowhere when they chose nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_place_chosen_while_the_person_is_asked_is_gone_to() {
    /// Chooses, and signs in elsewhere, while the question stands.
    struct Meanwhile<'a> {
        pairing: &'a Mutex<Pairing>,
        chosen: Option<Url>,
        yes: bool,
        loaded: Mutex<Vec<Url>>,
    }
    impl Page for Meanwhile<'_> {
        fn load(&self, url: &Url) {
            self.loaded.lock().expect("page").push(url.clone());
        }
        fn waits(&self) -> bool {
            false
        }
        async fn ask(&self) -> bool {
            let within = Duration::from_secs(60);
            assert!(lock(self.pairing).wants_after(within, self.chosen.clone()));
            self.yes
        }
        async fn sign_in(&self, confirmed: bool) -> Result<SignIn, OpError> {
            assert!(!confirmed, "no code is asked for");
            Ok(SignIn::AskFirst)
        }
    }
    for (chosen, yes) in [
        (Some("/env/t2"), true),
        (Some("/env/t2"), false),
        (None, true),
    ] {
        let pairing = window("/env/t1");
        let page = Meanwhile {
            pairing: &pairing,
            chosen: chosen.map(at),
            yes,
            loaded: Mutex::default(),
        };
        let mut stands = Stands::default();
        stands.at(PAIR.to_owned(), Instant::now());
        assert!(step(&pairing, &stands, &page).await, "it is signed in");
        let went: Vec<_> = chosen.map(at).into_iter().collect();
        assert_eq!(*page.loaded.lock().expect("page"), went, "{chosen:?} {yes}");
        assert!(!lock(&pairing).unwanted);
    }
}

/// keeper is not connected: no code, no dialog, and nothing loaded.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_disconnected_companion_signs_nothing_in() {
    let dir = tempfile::tempdir().expect("dir");
    let server = FakeCompanionServer::new(Script {
        grant: GrantState::None,
        window: WindowSession::Never,
        ..Script::connected()
    });
    let core = Arc::new(core_beside(dir.path(), Arc::new(server.clone())));
    let (page, pairing) = (FakePage::with_core(core), window("/"));
    through(&pairing, &page, &["/pair", "/pair"]).await;
    assert_eq!((codes(&server), page.asked()), (0, 0));
    assert!(page.loaded().is_empty());
}

/// One sign-in per arrival at `/pair`, and a code off the window's origin is
/// never loaded.
#[test]
fn the_machine_asks_once_per_arrival_and_loads_only_its_origin() {
    let now = Instant::now();
    let mut pairing = Pairing::new(Url::parse(ORIGIN).expect("o"), at("/thread/t1"));
    let mut stands = Stands::default();
    let mut seen = |pairing: &mut Pairing, path: &str| {
        stands.at(path.to_owned(), now);
        pairing.seen(&stands)
    };
    assert_eq!(seen(&mut pairing, "/pair"), Step::SignIn);
    assert_eq!(seen(&mut pairing, "/pair"), Step::Nothing);

    let foreign = WindowSignInVm {
        url: format!("http://127.0.0.1:2/pair#token={WINDOW_CODE}"),
        origin: ORIGIN.to_owned(),
    };
    assert_eq!(pairing.code(&foreign), None);
    let lying = WindowSignInVm {
        url: format!("{ORIGIN}/pair#token={WINDOW_CODE}"),
        origin: "http://127.0.0.1:2".to_owned(),
    };
    assert_eq!(pairing.code(&lying), None);
    assert_eq!(seen(&mut pairing, "/"), Step::Nothing, "no sign-in");

    assert_eq!(seen(&mut pairing, "/pair"), Step::SignIn, "a new arrival");
    let good = WindowSignInVm {
        url: format!("{ORIGIN}/pair#token={WINDOW_CODE}"),
        origin: ORIGIN.to_owned(),
    };
    assert!(pairing.code(&good).is_some());
    assert_eq!(seen(&mut pairing, "/pair"), Step::Nothing);
    pairing.want(at("/thread/t9?x=1"));
    assert_eq!(seen(&mut pairing, "/"), Step::Go(at("/thread/t9?x=1")));
    assert_eq!(seen(&mut pairing, "/"), Step::Nothing, "once");

    // A sign-in that came to nothing (keeper not yet connected): the page
    // stays on `/pair` and nothing retries until the person opens it again.
    assert_eq!(seen(&mut pairing, "/pair"), Step::SignIn);
    assert_eq!(seen(&mut pairing, "/pair"), Step::Nothing);
    pairing.want(at("/thread/t1"));
    assert_eq!(seen(&mut pairing, "/pair"), Step::SignIn, "the next open");
}

/// Signed in again, the window is where the person was: the conversation
/// they had gone to, and not one the client only passed through.
#[test]
fn a_later_sign_in_goes_back_to_where_the_person_was() {
    let start = Instant::now();
    let after = |ms| start + Duration::from_millis(ms);
    let good = WindowSignInVm {
        url: format!("{ORIGIN}/pair#token={WINDOW_CODE}"),
        origin: ORIGIN.to_owned(),
    };
    let mut pairing = Pairing::new(Url::parse(ORIGIN).expect("o"), at("/new?prompt=hi"));
    let mut stands = Stands::default();
    let mut seen = |pairing: &mut Pairing, path: &str, now| {
        stands.at(path.to_owned(), now);
        pairing.seen(&stands)
    };
    assert_eq!(seen(&mut pairing, "/new", start), Step::Nothing);
    assert_eq!(seen(&mut pairing, "/", after(200)), Step::Nothing, "passed");
    assert_eq!(seen(&mut pairing, "/pair", after(400)), Step::SignIn);
    assert!(pairing.code(&good).is_some());
    let asked = Step::Go(at("/new?prompt=hi"));
    assert_eq!(seen(&mut pairing, "/", after(900)), asked);

    assert_eq!(
        seen(&mut pairing, "/thread/t7", after(1_000)),
        Step::Nothing
    );
    assert_eq!(seen(&mut pairing, "/pair", after(60_000)), Step::SignIn);
    assert!(pairing.code(&good).is_some());
    assert_eq!(
        seen(&mut pairing, "/", after(61_000)),
        Step::Go(at("/thread/t7"))
    );
}

/// What the page did while the person was asked something is not lost for its
/// last word being all that is kept: an arrival it made meanwhile is a new
/// one, and one it did not make is not.
#[test]
fn an_arrival_is_counted_however_late_it_is_looked_at() {
    let now = Instant::now();
    let mut pairing = Pairing::new(Url::parse(ORIGIN).expect("o"), at("/thread/t1"));
    let mut stands = Stands::default();
    stands.at(PAIR.to_owned(), now);
    assert_eq!(pairing.seen(&stands), Step::SignIn);
    stands.at(PAIR.to_owned(), now);
    assert_eq!(pairing.seen(&stands), Step::Nothing);
    stands.at("/".to_owned(), now);
    stands.at(PAIR.to_owned(), now);
    assert_eq!(pairing.seen(&stands), Step::SignIn);
}

/// A fresh window pre-mints its `/pair` code while booting: the initial `/pair`
/// arrival asks for no second code, leaving `/pair` goes once to the target
/// place, a foreign code is refused, and a later session revocation still signs
/// in again (even if the initial `/pair` redirected before its path was observed).
#[test]
fn pre_signed_first_open_skips_second_code_and_navigates_to_target() {
    let start = Instant::now();
    let after = |ms| start + Duration::from_millis(ms);
    let foreign = WindowSignInVm {
        url: format!("http://127.0.0.1:2/pair#token={WINDOW_CODE}"),
        origin: ORIGIN.to_owned(),
    };
    let good = WindowSignInVm {
        url: format!("{ORIGIN}/pair#token={WINDOW_CODE}"),
        origin: ORIGIN.to_owned(),
    };

    let mut pairing = Pairing::new(Url::parse(ORIGIN).expect("o"), at("/thread/t1"));
    assert_eq!(pairing.pre_sign(&foreign), None);

    let pair_url = pairing.pre_sign(&good).expect("same origin");
    assert_eq!(pair_url.as_str(), good.url);

    let mut stands = Stands::default();
    stands.at(PAIR.to_owned(), start);
    assert_eq!(
        pairing.seen(&stands),
        Step::Nothing,
        "initial pre-signed /pair arrival must not mint a second code"
    );
    stands.at("/".to_owned(), after(100));
    assert_eq!(pairing.seen(&stands), Step::Go(at("/thread/t1")));
    assert_eq!(pairing.seen(&stands), Step::Nothing);

    // Later revocation after staying on another conversation: signs in and returns there.
    stands.at("/thread/t9".to_owned(), after(200));
    assert_eq!(pairing.seen(&stands), Step::Nothing);
    stands.at(PAIR.to_owned(), after(10_000));
    assert_eq!(pairing.seen(&stands), Step::SignIn);
    assert!(pairing.code(&good).is_some());
    stands.at("/".to_owned(), after(10_200));
    assert_eq!(pairing.seen(&stands), Step::Go(at("/thread/t9")));

    // Fast sign-in where "/" is the first observed path before any "/pair" observation.
    let mut fast = Pairing::new(Url::parse(ORIGIN).expect("o"), at("/new?prompt=hi"));
    assert!(fast.pre_sign(&good).is_some());
    let mut fast_stands = Stands::default();
    fast_stands.at("/".to_owned(), start);
    assert_eq!(fast.seen(&fast_stands), Step::Go(at("/new?prompt=hi")));
    fast_stands.at("/thread/t4".to_owned(), after(100));
    assert_eq!(fast.seen(&fast_stands), Step::Nothing);
    fast_stands.at(PAIR.to_owned(), after(10_000));
    assert_eq!(fast.seen(&fast_stands), Step::SignIn);
    assert!(fast.code(&good).is_some());
    fast_stands.at("/".to_owned(), after(10_200));
    assert_eq!(fast.seen(&fast_stands), Step::Go(at("/thread/t4")));
}

/// The person chooses a conversation while the page is being signed in: it is
/// not sent away from the code, no second code is asked for, and it ends at
/// what was chosen last.
#[test]
fn a_place_chosen_while_signing_in_waits_for_it() {
    let start = Instant::now();
    let good = WindowSignInVm {
        url: format!("{ORIGIN}/pair#token={WINDOW_CODE}"),
        origin: ORIGIN.to_owned(),
    };
    let long = Duration::from_secs(60);
    let mut pairing = Pairing::new(Url::parse(ORIGIN).expect("o"), at("/"));
    assert!(!pairing.signs(long), "nothing is on its way");
    assert!(pairing.pre_sign(&good).is_some());
    assert!(pairing.signs(long));
    assert!(pairing.wants_after(long, Some(at("/thread/t1"))));
    assert!(pairing.wants_after(long, Some(at("/thread/t2"))));
    assert!(pairing.wants_after(long, None), "as it was");
    let mut stands = Stands::default();
    stands.at(PAIR.to_owned(), start);
    assert_eq!(pairing.seen(&stands), Step::Nothing, "no second code");
    assert!(pairing.signs(long), "still on its way");
    stands.at("/".to_owned(), start);
    assert_eq!(pairing.seen(&stands), Step::Go(at("/thread/t2")));
    assert!(
        !pairing.wants_after(long, Some(at("/thread/t3"))),
        "signed in"
    );
    assert_eq!(
        pairing.is_at(&stands),
        at("/thread/t2"),
        "and nothing noted"
    );

    // One that came to nothing does not hold the page for ever.
    assert!(pairing.code(&good).is_some());
    assert!(!pairing.signs(Duration::ZERO));
}

/// A page that is there and did not say where has not left the sign-in page: it
/// is not taken off its code.
#[test]
fn a_page_that_stands_nowhere_yet_is_let_be() {
    let good = WindowSignInVm {
        url: format!("{ORIGIN}/pair#token={WINDOW_CODE}"),
        origin: ORIGIN.to_owned(),
    };
    let mut pairing = Pairing::new(Url::parse(ORIGIN).expect("o"), at("/thread/t1"));
    assert!(pairing.pre_sign(&good).is_some());
    let mut stands = Stands::default();
    stands.drew();
    assert_eq!(pairing.seen(&stands), Step::Nothing);
    stands.at(PAIR.to_owned(), Instant::now());
    assert_eq!(pairing.seen(&stands), Step::Nothing, "no second code");
    stands.at("/".to_owned(), Instant::now());
    assert_eq!(pairing.seen(&stands), Step::Go(at("/thread/t1")));
}

/// So it is while the companion module is still asked for the code.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_place_chosen_while_a_code_is_asked_for_waits_for_it() {
    struct Slow<'a>(&'a Mutex<Pairing>, Mutex<Vec<bool>>);
    impl Page for Slow<'_> {
        fn load(&self, _: &Url) {}
        fn waits(&self) -> bool {
            true
        }
        async fn ask(&self) -> bool {
            false
        }
        async fn sign_in(&self, _: bool) -> Result<SignIn, OpError> {
            let signs = lock(self.0).signs(Duration::from_secs(60));
            self.1.lock().expect("noted").push(signs);
            Ok(SignIn::AskFirst)
        }
    }
    let pairing = Mutex::new(Pairing::new(Url::parse(ORIGIN).expect("o"), at("/")));
    let page = Slow(&pairing, Mutex::default());
    let mut stands = Stands::default();
    stands.at(PAIR.to_owned(), Instant::now());
    assert!(!step(&pairing, &stands, &page).await);
    assert_eq!(*page.1.lock().expect("noted"), [true]);
    let after = lock(&pairing).signs(Duration::from_secs(60));
    assert!(!after, "the person said no: the next open tries again");
}

/// After sign-in passes briefly through `A` on its way to `B`, reaching `B`
/// clears the transition marker so a later return to `A` settles normally.
#[test]
fn leaving_marker_clears_once_another_path_is_reached() {
    let good = WindowSignInVm {
        url: format!("{ORIGIN}/pair#token={WINDOW_CODE}"),
        origin: ORIGIN.to_owned(),
    };
    for first in ["/draft/d1", "/env-1/t1"] {
        let mut pairing = Pairing::new(Url::parse(ORIGIN).expect("o"), at("/env-1/t2"));
        assert!(pairing.pre_sign(&good).is_some());
        let mut stands = Stands::default();
        stands.at(first.to_owned(), Instant::now());
        stands.drew();
        assert_eq!(pairing.seen(&stands), Step::Go(at("/env-1/t2")));
        assert!(!pairing.settled(&stands), "{first}: still leaving");

        stands.at("/env-1/t2".to_owned(), Instant::now());
        assert_eq!(pairing.seen(&stands), Step::Nothing);
        assert!(pairing.settled(&stands), "{first}: reached target");

        stands.at(first.to_owned(), Instant::now());
        assert_eq!(pairing.seen(&stands), Step::Nothing);
        assert!(pairing.settled(&stands), "{first}: genuine return settles");
        assert_eq!(pairing.is_at(&stands), at(first));
    }
}

/// Core-S6: when a watch channel coalesces `B` and a genuine return to `A`
/// before the worker samples again, the visit counter clears `leaving` on the
/// single `seen(A)` call (including when `A` is a draft).
#[test]
fn coalesced_round_trip_clears_leaving_marker() {
    let good = WindowSignInVm {
        url: format!("{ORIGIN}/pair#token={WINDOW_CODE}"),
        origin: ORIGIN.to_owned(),
    };
    for first in ["/draft/d1", "/env-1/t1"] {
        let mut pairing = Pairing::new(Url::parse(ORIGIN).expect("o"), at("/env-1/t2"));
        assert!(pairing.pre_sign(&good).is_some());
        let mut stands = Stands::default();
        stands.at(first.to_owned(), Instant::now());
        stands.drew();
        assert_eq!(pairing.seen(&stands), Step::Go(at("/env-1/t2")));
        assert!(!pairing.settled(&stands), "{first}: still leaving");

        // Coalesced A -> B -> A before `seen` runs again.
        stands.at("/env-1/t2".to_owned(), Instant::now());
        stands.at(first.to_owned(), Instant::now());
        assert_eq!(pairing.seen(&stands), Step::Nothing);
        assert!(
            pairing.settled(&stands),
            "{first}: coalesced round-trip must settle"
        );
        assert_eq!(pairing.is_at(&stands), at(first));
    }
}
