//! Signing the companion window in (CO/AD-8, E01-REQ-12).
//!
//! The companion server's web client stands on `/pair` when it holds no
//! session. The window says where its page stands; at each arrival there
//! keeper asks the companion module once for a one-time code
//! ([`Page::sign_in`]): the module answers one at once the
//! first time after connecting and after the window's 30 days, and otherwise
//! says to ask the person first, which keeper does in its own dialog. The code
//! is loaded only when it is on the window's own origin. Once the page has left
//! `/pair` after a sign-in, the place the person was at is loaded, once: the
//! one they asked for, or where they went from there.
//!
//! [`Pairing`] decides, [`step`] does. No line logs an address, a code or a
//! conversation.

use std::future::Future;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use keeper_companion_api::WindowSignInVm;
use keeper_runtime_api::OpError;
use url::Url;

/// What asking to sign the window in came to.
#[derive(Debug, PartialEq, Eq)]
pub enum SignIn {
    /// Load this address, once.
    At(WindowSignInVm),
    /// The session was taken back or lost: ask the person in keeper's own
    /// dialog, then ask again `confirmed`.
    AskFirst,
}

/// The server's sign-in page.
const PAIR: &str = "/pair";

/// How long the page stands somewhere for that to be where the person is:
/// the client passes through its own pages on the way to `/pair`.
const STAYED: Duration = Duration::from_secs(3);

/// Where the window's page stands. Only the last word of it is kept, with
/// what a sign-in needs of the ones before, so nothing waits in a queue while
/// the person is asked something.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Stands {
    path: String,
    /// Rises on every distinct non-empty path transition so a coalesced A → B → A
    /// bounce cannot be mistaken for still standing on the original visit A.
    visit: u64,
    since: Option<Instant>,
    /// How often it arrived at the sign-in page.
    arrivals: u64,
    /// Where it stood before it arrived there last, when it had stayed.
    from: Option<String>,
    /// The page loaded, and there is something to see.
    pub(crate) drawn: bool,
    /// It ended, hangs or did not load.
    pub(crate) failed: bool,
}

impl Stands {
    /// It stands at `path` of the window's origin from `now` on. A page that
    /// failed says so only once it is there again, a moment before it is drawn.
    pub(crate) fn at(&mut self, path: String, now: Instant) {
        self.failed = false;
        if path == PAIR && self.path != PAIR {
            self.arrivals += 1;
            let stayed = self
                .since
                .is_some_and(|since| now.duration_since(since) >= STAYED);
            self.from = stayed.then(|| self.path.clone());
        }
        if path != self.path {
            if !path.is_empty() {
                self.visit = self.visit.wrapping_add(1);
            }
            self.since = Some(now);
            self.path = path;
        }
    }

    /// Whether it is the sign-in page.
    pub(crate) fn is_pair(&self) -> bool {
        self.path == PAIR
    }

    /// The page loaded.
    pub(crate) fn drew(&mut self) {
        (self.drawn, self.failed) = (true, false);
    }

    /// The page ended, hangs or did not load.
    pub(crate) fn fails(&mut self) {
        (self.drawn, self.failed) = (false, true);
    }
}

/// What the path the page stands on calls for.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Nothing,
    /// Ask the companion module for a code.
    SignIn,
    /// Load the place the person is at.
    Go(Url),
}

/// What keeper knows of the window's sign-in.
#[derive(Debug)]
pub(crate) struct Pairing {
    origin: Url,
    /// Where the person is: the place they asked for last, or where they
    /// went from there.
    place: Url,
    /// The arrival at `/pair` that was looked at last.
    arrival: u64,
    /// keeper asked for a code there.
    asked: bool,
    /// A code was loaded; the place is due once the page leaves `/pair`.
    signed: bool,
    /// When that was.
    loaded: Option<Instant>,
    /// The companion module, or the person, is being asked for one.
    minting: bool,
    /// The page was sent on from this visit after it was signed in.
    leaving: Option<u64>,
    /// The person did not say yes to signing it in: they are not asked again
    /// until they take it somewhere, however often its page comes back.
    unwanted: bool,
}

impl Pairing {
    /// A window on `origin`, sent to `place`.
    pub(crate) fn new(origin: Url, place: Url) -> Self {
        Self {
            origin,
            place,
            arrival: 0,
            asked: false,
            signed: false,
            loaded: None,
            minting: false,
            leaving: None,
            unwanted: false,
        }
    }

    /// Whether the page is where the person is: signed in, and not on its way
    /// from the sign-in to their place.
    pub(crate) fn settled(&self, stands: &Stands) -> bool {
        !stands.path.is_empty()
            && !stands.is_pair()
            && !self.signed
            && self.leaving != Some(stands.visit)
    }

    /// Where the person is, for a page that stands so.
    pub(crate) fn is_at(&self, stands: &Stands) -> Url {
        let there = self.settled(stands).then(|| self.origin.join(&stands.path));
        match there {
            Some(Ok(there)) if there.path() != self.place.path() => there,
            _ => self.place.clone(),
        }
    }

    /// The person asked for `place`: a page still on `/pair` after a sign-in
    /// that came to nothing is tried once more.
    pub(crate) fn want(&mut self, place: Url) {
        self.place = place;
        self.asked = false;
        self.unwanted = false;
    }

    /// Whether a code is on its way to the page, one loaded no longer than
    /// `within` ago: the page is not to be sent anywhere, which would take the
    /// code's place and leave it signed out. Once signed in it goes where the
    /// person asked for last ([`Pairing::wants_after`]).
    pub(crate) fn signs(&self, within: Duration) -> bool {
        let on_its_way = self.loaded.is_some_and(|at| at.elapsed() < within);
        self.minting || (self.signed && on_its_way)
    }

    /// Whether the page is being signed in ([`Pairing::signs`]): then nothing is
    /// asked for again, and it goes to `place` after, if the person named one.
    pub(crate) fn wants_after(&mut self, within: Duration, place: Option<Url>) -> bool {
        let signs = self.signs(within);
        if let Some(place) = place.filter(|_| signs) {
            self.place = place;
        }
        signs
    }

    /// The page stands there.
    pub(crate) fn seen(&mut self, stands: &Stands) -> Step {
        if stands.path.is_empty() {
            // It said something of itself, and not yet where it is.
            return Step::Nothing;
        }
        if stands.is_pair() {
            if stands.arrivals != self.arrival {
                self.arrival = stands.arrivals;
                (self.asked, self.signed) = (false, false);
                self.leaving = None;
                let from = stands.from.as_deref();
                if let Some(from) = from.filter(|from| *from != self.place.path()) {
                    if let Ok(place) = self.origin.join(from) {
                        self.place = place;
                    }
                }
            }
            if self.asked {
                return Step::Nothing;
            }
            self.asked = true;
            return Step::SignIn;
        }
        self.asked = false;
        if self.arrival > stands.arrivals {
            self.arrival = stands.arrivals;
        }
        if std::mem::take(&mut self.signed) {
            let moves = self.place.path() != stands.path;
            self.leaving = moves.then_some(stands.visit);
            return Step::Go(self.place.clone());
        }
        if self.leaving != Some(stands.visit) {
            self.leaving = None;
        }
        Step::Nothing
    }

    /// The address that signs a fresh window in before it opens, when `code`
    /// is on the window's own origin: the first arrival at `/pair` is then
    /// already answered, and leaving `/pair` takes the page to `place`.
    pub(crate) fn pre_sign(&mut self, code: &WindowSignInVm) -> Option<Url> {
        let at = self.code(code)?;
        self.arrival = 1;
        self.asked = true;
        Some(at)
    }

    /// The address that signs the page in with `code`, when it is on the
    /// window's own origin; a foreign one is never loaded.
    pub(crate) fn code(&mut self, code: &WindowSignInVm) -> Option<Url> {
        let at = Url::parse(&code.url).ok()?;
        let said = Url::parse(&code.origin).ok()?;
        if at.origin() != self.origin.origin() || said.origin() != self.origin.origin() {
            tracing::warn!("companion: a sign-in address off the window's origin was not loaded");
            return None;
        }
        self.signed = true;
        self.loaded = Some(Instant::now());
        Some(at)
    }
}

/// The window, as its sign-in sees it.
pub(crate) trait Page: Sync {
    /// Take it to `url`.
    fn load(&self, url: &Url);
    /// Whether its page stands on the sign-in page now, whatever was told
    /// since.
    fn waits(&self) -> bool;
    /// Ask the person whether keeper signs it in again.
    fn ask(&self) -> impl Future<Output = bool> + Send;
    /// Ask the companion module for a one-time code; `confirmed` once the
    /// person said yes.
    fn sign_in(&self, confirmed: bool) -> impl Future<Output = Result<SignIn, OpError>> + Send;
}

/// What keeper's dialog says.
pub const ASK_TITLE: &str = "Sign the companion in again?";
pub const ASK_TEXT: &str = "The T3 Code page in the companion window asks keeper to \
sign it in again. Its earlier sign-in was taken back or lost. Sign it in?";

pub(crate) fn lock(pairing: &Mutex<Pairing>) -> std::sync::MutexGuard<'_, Pairing> {
    pairing.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A code is being asked for, for as long as this is there.
struct Minting<'a>(&'a Mutex<Pairing>);

impl Drop for Minting<'_> {
    fn drop(&mut self) {
        lock(self.0).minting = false;
    }
}

/// What the page standing there calls for, done. `false` when the page is to
/// be signed in and was not.
pub(crate) async fn step(pairing: &Mutex<Pairing>, stands: &Stands, page: &impl Page) -> bool {
    let step = {
        let mut pairing = lock(pairing);
        let step = pairing.seen(stands);
        // Under the same lock: a place asked for from here on waits for the code.
        pairing.minting |= step == Step::SignIn;
        step
    };
    match step {
        Step::Nothing => true,
        Step::Go(place) => {
            tracing::debug!("companion: signed in, going where the person was");
            page.load(&place);
            true
        }
        Step::SignIn => {
            let _minting = Minting(pairing);
            let answer = match page.sign_in(false).await {
                Ok(SignIn::AskFirst) => {
                    let place = {
                        let pairing = lock(pairing);
                        if pairing.unwanted {
                            return false;
                        }
                        pairing.place.clone()
                    };
                    let yes = page.ask().await;
                    if !page.waits() {
                        tracing::debug!("companion: the window was signed in meanwhile");
                        let now = lock(pairing).place.clone();
                        if now != place {
                            // Chosen while the question stood: only noted until now.
                            page.load(&now);
                        }
                        return true;
                    }
                    if !yes {
                        lock(pairing).unwanted = true;
                        tracing::debug!("companion: the person did not sign the window in");
                        return false;
                    }
                    page.sign_in(true).await
                }
                other => other,
            };
            match answer {
                Ok(SignIn::At(code)) => {
                    let url = lock(pairing).code(&code);
                    if let Some(url) = &url {
                        tracing::debug!("companion: signing the window in");
                        page.load(url);
                    }
                    url.is_some()
                }
                Ok(SignIn::AskFirst) => {
                    tracing::debug!("companion: no sign-in after the person's yes");
                    false
                }
                Err(error) => {
                    tracing::warn!(
                        code = %error.code.as_str(),
                        reason = %error.reason,
                        "companion: the window could not be signed in"
                    );
                    false
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "pairing_tests.rs"]
mod tests;
