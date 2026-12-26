//! An agent that needs the person says so (AA A4-REQ-01, A4-REQ-02): one
//! notice of the desktop's for each request, whose press opens the
//! conversation.
//!
//! - **Once for a request.** What was told is remembered across restarts
//!   ([`told`]). More than [`APART`] at once, as after a start, are one notice.
//! - **Not of what the person saw**: a request that came, or still waits,
//!   while its conversation is before them ([`Front`]) counts as told, and a
//!   notice of it goes. While they may only be passing it, it is held back.
//! - **Not while the person wants quiet** ([`Rules::tell`]). What waits still
//!   when that ends is told then.
//! - **It goes** once the request is answered, wherever that was. Of several
//!   requests in one conversation each has its own.
//! - **Disconnected, all of it is forgotten** ([`forget`]).
//! - **It answers nothing.** It says that something is asked and of which
//!   conversation, never what, and it has no button: what an agent asks is
//!   answered in the companion alone.
//!
//! [`run`] is all of it: over the [`Desk`] keeper is, and the [`Notifier`]
//! that shows the notices ([`desktop`] on Linux). No line logs a title.

#[cfg(target_os = "linux")]
pub mod desktop;
mod told;

use std::collections::BTreeSet;
use std::future::Future;
use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::Duration;

use keeper_companion_api::{CompanionNeedVm, CompanionNeedsVm, CompanionReason, ThreadNeeds};
use keeper_runtime_api::OpError;
use tokio::sync::watch;

pub use crate::companion_window::{Conversation, Front};
use told::Told;

/// Said when the person disconnected the companion.
static FORGOTTEN: LazyLock<watch::Sender<()>> = LazyLock::new(watch::Sender::default);

/// The person disconnected the companion: nothing of which requests they were
/// told stays, in `data_dir` or in the teller that runs.
pub(crate) async fn forget(data_dir: PathBuf) {
    let removed = tokio::task::spawn_blocking(move || told::remove(&data_dir)).await;
    if let Err(error) = removed.unwrap_or_else(|error| Err(std::io::Error::other(error))) {
        tracing::warn!(%error, "companion: which requests were told could not be removed");
    }
    // After: what the teller was writing meanwhile it removes itself.
    FORGOTTEN.send_replace(());
}

/// The most notices at once: more requests than this are told in one.
const APART: usize = 3;
/// The most characters of a conversation's title in a notice.
const TITLE_MOST: usize = 120;
/// The pause after keeper's core did not answer: it doubles up to the last.
const FIRST_PAUSE: Duration = Duration::from_secs(1);
const LAST_PAUSE: Duration = Duration::from_secs(30);

/// How the person wants to be told now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rules {
    /// Whether at all: their setting is on and do-not-disturb is off.
    pub tell: bool,
    /// Whether a notice may name the conversation (keeper's previews).
    pub titles: bool,
}

/// keeper, as the notices need it.
pub trait Desk: Clone + Send + Sync + 'static {
    /// `companion.needs` after `seen`.
    fn needs(
        &self,
        seen: Option<String>,
    ) -> impl Future<Output = Result<CompanionNeedsVm, OpError>> + Send;
    fn rules(&self) -> Rules;
    /// keeper's data directory.
    fn data_dir(&self) -> Option<PathBuf>;
    /// The person pressed a notice: of this conversation, or of several.
    /// `token` is the desktop's leave to bring a window up for it, where it
    /// gave one.
    fn pressed(&self, to: Option<Conversation>, token: Option<String>);
}

/// What a notice says.
#[derive(Clone, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub body: String,
}

impl std::fmt::Debug for Notice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The body names a conversation.
        f.debug_struct("Notice").finish_non_exhaustive()
    }
}

/// What became of a notice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Heard {
    /// The person pressed it.
    Pressed {
        ticket: u32,
        /// The desktop's leave to bring a window up (Wayland).
        token: Option<String>,
    },
    /// It was not shown after all.
    Lost(u32),
}

/// Shows notices on the desktop. Each is called by a ticket of the teller's.
pub trait Notifier: Send {
    /// Show one without taking the focus. `false`: it is not shown, and will
    /// not be. A desktop that was asked and does not answer yet may show it
    /// later: that is `true`, and [`Heard::Lost`] if it does not.
    fn show(&mut self, ticket: u32, notice: &Notice) -> impl Future<Output = bool> + Send;
    /// Take one back, when that can be done.
    fn withdraw(&mut self, ticket: u32) -> impl Future<Output = ()> + Send;
    /// What becomes of a notice next. Dropped unfinished it loses nothing;
    /// where nothing is heard it never resolves.
    fn heard(&mut self) -> impl Future<Output = Heard> + Send;
}

/// A notice that is there, as far as keeper knows.
struct Shown {
    ticket: u32,
    /// The requests it is of that still wait and were not seen.
    keys: Vec<String>,
    to: Option<Conversation>,
}

struct Teller<D, N> {
    desk: D,
    notifier: N,
    before: watch::Receiver<Option<Front>>,
    needs: CompanionNeedsVm,
    told: Told,
    shown: Vec<Shown>,
    last_ticket: u32,
}

/// Tell the person which agents need them, for as long as keeper runs.
/// `before` is the conversation before them
/// ([`crate::companion_window::before_the_person`]).
pub async fn run<D: Desk>(
    desk: D,
    notifier: impl Notifier,
    before: watch::Receiver<Option<Front>>,
) {
    let mut forgotten = FORGOTTEN.subscribe();
    let data_dir = desk.data_dir();
    let told = tokio::task::spawn_blocking(move || Told::read(data_dir)).await;
    let mut teller = Teller {
        desk: desk.clone(),
        notifier,
        before,
        needs: CompanionNeedsVm::default(),
        told: told.unwrap_or_default(),
        shown: Vec::new(),
        last_ticket: 0,
    };
    let ask = |seen: Option<String>, after: Duration| {
        let desk = desk.clone();
        Box::pin(async move {
            tokio::time::sleep(after).await;
            desk.needs(seen).await
        })
    };
    let mut pause = FIRST_PAUSE;
    let mut asked = ask(None, Duration::ZERO);
    loop {
        tokio::select! {
            answer = &mut asked => asked = match answer {
                Ok(needs) => {
                    pause = FIRST_PAUSE;
                    let seen = needs.seen.clone();
                    teller.needs = needs;
                    teller.look().await;
                    ask(Some(seen), Duration::ZERO)
                }
                Err(error) => {
                    // Switched off nobody waits as far as keeper may know;
                    // anything else says nothing of who does.
                    teller.needs = CompanionNeedsVm {
                        live: error.reason == CompanionReason::Off.as_str(),
                        ..CompanionNeedsVm::default()
                    };
                    teller.look().await;
                    let after = pause;
                    pause = (pause * 2).min(LAST_PAUSE);
                    ask(None, after)
                }
            },
            Ok(()) = teller.before.changed() => teller.look().await,
            Ok(()) = forgotten.changed() => teller.forget().await,
            heard = teller.notifier.heard() => teller.hear(heard).await,
        }
    }
}

impl<D: Desk, N: Notifier> Teller<D, N> {
    /// Tell what is new, and take back what is over.
    async fn look(&mut self) {
        let front = self.before.borrow_and_update().clone();
        let faced = |need: &CompanionNeedVm| {
            front.as_ref().is_some_and(|front| {
                front.at.thread_id == need.thread_id
                    && front.at.environment_id == need.environment_id
            })
        };
        let saw = front.as_ref().is_some_and(|front| front.seen);
        let needs = &self.needs.needs;
        let waiting: BTreeSet<String> = needs.iter().map(|need| need.key.clone()).collect();
        let seen = needs.iter().filter(|need| saw && faced(need));
        let seen: Vec<String> = seen.map(|need| need.key.clone()).collect();
        let mut news = self.told.add(&seen, &waiting);

        let live = self.needs.live;
        let opened = front.as_ref().filter(|front| front.seen);
        let opened = opened.map(|front| &front.at);
        for shown in &mut self.shown {
            let gone = |key: &String| seen.contains(key) || (live && !waiting.contains(key));
            shown.keys.retain(|key| !gone(key));
            if opened.is_some() && shown.to.as_ref() == opened {
                shown.keys.clear();
            }
        }
        let over: Vec<u32> = self
            .shown
            .iter()
            .filter(|shown| shown.keys.is_empty())
            .map(|shown| shown.ticket)
            .collect();
        self.shown.retain(|shown| !shown.keys.is_empty());

        // What waited when the server was last heard may be answered by now;
        // what they may be passing is looked at again when they saw it or left.
        let untold: Vec<CompanionNeedVm> = needs
            .iter()
            .filter(|need| live && !faced(need) && !self.told.has(&need.key))
            .cloned()
            .collect();
        for ticket in over {
            self.notifier.withdraw(ticket).await;
        }
        if !untold.is_empty() {
            let rules = self.rules().await;
            if rules.tell {
                news |= self.tell(&untold, &waiting, rules.titles).await;
            }
        }
        if news {
            self.told.keep().await;
        }
    }

    async fn rules(&self) -> Rules {
        let desk = self.desk.clone();
        // They are read from this device's store. Unread, nobody is disturbed.
        let read = tokio::task::spawn_blocking(move || desk.rules()).await;
        read.unwrap_or(Rules {
            tell: false,
            titles: false,
        })
    }

    /// Show `untold`: whether any was.
    async fn tell(
        &mut self,
        untold: &[CompanionNeedVm],
        waiting: &BTreeSet<String>,
        titles: bool,
    ) -> bool {
        let notices: Vec<(Notice, &[CompanionNeedVm])> = if untold.len() > APART {
            vec![(several(untold.len()), untold)]
        } else {
            let one = |need: &CompanionNeedVm| of(need, titles);
            untold.chunks(1).map(|need| (one(&need[0]), need)).collect()
        };
        let mut news = false;
        for (notice, needs) in notices {
            self.last_ticket = self.last_ticket.wrapping_add(1);
            let ticket = self.last_ticket;
            if !self.notifier.show(ticket, &notice).await {
                // Nor would the next one be: all are tried again later.
                tracing::debug!("companion: a notice could not be shown");
                break;
            }
            let keys: Vec<String> = needs.iter().map(|need| need.key.clone()).collect();
            news |= self.told.add(&keys, waiting);
            let to = match needs {
                [need] => Some(Conversation {
                    environment_id: need.environment_id.clone(),
                    thread_id: need.thread_id.clone(),
                }),
                _ => None,
            };
            tracing::debug!(requests = keys.len(), "companion: the person was told");
            self.shown.push(Shown { ticket, keys, to });
        }
        news
    }

    async fn hear(&mut self, heard: Heard) {
        let (ticket, pressed) = match heard {
            Heard::Pressed { ticket, token } => (ticket, Some(token)),
            Heard::Lost(ticket) => (ticket, None),
        };
        let Some(at) = self.shown.iter().position(|shown| shown.ticket == ticket) else {
            return;
        };
        let shown = self.shown.remove(at);
        if let Some(token) = pressed {
            self.desk.pressed(shown.to, token);
            // Some desktops leave one there that was pressed.
            self.notifier.withdraw(ticket).await;
        } else {
            // It is told with the next look, not at once: that one may be lost
            // as well.
            self.told.take_back(&shown.keys);
            self.told.keep().await;
        }
    }

    /// The person disconnected the companion. Who waits is asked anew, so
    /// nothing is told of what was known until now.
    async fn forget(&mut self) {
        self.told.clear();
        self.told.keep().await;
        self.needs = CompanionNeedsVm::default();
        for shown in std::mem::take(&mut self.shown) {
            self.notifier.withdraw(shown.ticket).await;
        }
    }
}

/// The notice of one request.
fn of(need: &CompanionNeedVm, titles: bool) -> Notice {
    let asks = match need.needs {
        ThreadNeeds::Question => "asks a question",
        ThreadNeeds::Approval => "asks for approval",
    };
    let title = if titles {
        line(&need.title)
    } else {
        String::new()
    };
    Notice {
        title: "An agent needs you".to_owned(),
        body: if title.is_empty() {
            format!("A conversation {asks}")
        } else {
            format!("“{title}” {asks}")
        },
    }
}

/// The one notice of `many` requests.
fn several(many: usize) -> Notice {
    Notice {
        title: format!("{many} agents need you"),
        body: "The companion shows which conversations wait".to_owned(),
    }
}

/// A title as one short line, with nothing in it that is drawn as nothing or
/// turns the text around it.
fn line(title: &str) -> String {
    // Those of `keeper_calendar_api::agenda::is_hidden`, and what joins letters.
    let hidden = |c: char| {
        matches!(
            c,
            '\u{ad}'
                | '\u{61c}'
                | '\u{180e}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{feff}'
                | '\u{fff9}'..='\u{fffb}'
                | '\u{e0000}'..='\u{e0fff}'
        )
    };
    let plain: String = title
        .chars()
        .filter(|c| !hidden(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    if plain.chars().count() <= TITLE_MOST {
        return plain;
    }
    let cut: String = plain.chars().take(TITLE_MOST - 1).collect();
    format!("{}…", cut.trim_end())
}

#[cfg(test)]
mod tests;
