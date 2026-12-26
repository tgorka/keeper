//! An agent that needs the person says so (AA A4-REQ-01, A4-REQ-02): one
//! notice of the desktop's for each request, whose press opens the
//! conversation.
//!
//! - **Once for a request.** What was told is remembered across restarts
//!   ([`told`]). More than [`APART`] at once, as after a start, are one notice.
//! - **Not of what is before the person**: a request that came, or still
//!   waits, while its conversation is on the screen in the window with the
//!   focus counts as told, and a notice of it goes.
//! - **Not while the person wants quiet** ([`Rules::tell`]). What waits still
//!   when that ends is told then.
//! - **It goes** once the request is answered, wherever that was.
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
use std::time::Duration;

use keeper_companion_api::{CompanionNeedVm, CompanionNeedsVm, CompanionReason, ThreadNeeds};
use keeper_runtime_api::OpError;
use tokio::sync::watch;

pub use crate::companion_window::Conversation;
use told::Told;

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
    fn pressed(&self, to: Option<Conversation>);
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

/// Shows notices on the desktop.
pub trait Notifier: Send {
    /// Show one without taking the focus: what it is called from then on, or
    /// `None` when it was not shown.
    fn show(&mut self, notice: &Notice) -> impl Future<Output = Option<u32>> + Send;
    /// Take one back, when that can be done.
    fn withdraw(&mut self, id: u32) -> impl Future<Output = ()> + Send;
    /// The next one the person presses. Dropped unfinished it loses none that
    /// come later; where no press is heard it never resolves.
    fn pressed(&mut self) -> impl Future<Output = u32> + Send;
}

/// A notice that is there, as far as keeper knows.
struct Shown {
    id: u32,
    keys: Vec<String>,
    to: Option<Conversation>,
}

struct Teller<D, N> {
    desk: D,
    notifier: N,
    before: watch::Receiver<Option<Conversation>>,
    needs: CompanionNeedsVm,
    told: Told,
    shown: Vec<Shown>,
}

/// Tell the person which agents need them, for as long as keeper runs.
/// `before` is the conversation before them ([`crate::companion_window::eyes`]).
pub async fn run<D: Desk>(
    desk: D,
    notifier: impl Notifier,
    before: watch::Receiver<Option<Conversation>>,
) {
    let data_dir = desk.data_dir();
    let told = tokio::task::spawn_blocking(move || Told::read(data_dir)).await;
    let mut teller = Teller {
        desk: desk.clone(),
        notifier,
        before,
        needs: CompanionNeedsVm::default(),
        told: told.unwrap_or_default(),
        shown: Vec::new(),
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
            id = teller.notifier.pressed() => teller.press(id),
        }
    }
}

impl<D: Desk, N: Notifier> Teller<D, N> {
    /// Tell what is new, and take back what is over.
    async fn look(&mut self) {
        let before = self.before.borrow_and_update().clone();
        let faced = |need: &CompanionNeedVm| {
            before.as_ref().is_some_and(|before| {
                before.thread_id == need.thread_id && before.environment_id == need.environment_id
            })
        };
        let waiting: BTreeSet<String> = self.needs.needs.iter().map(|n| n.key.clone()).collect();
        let seen: Vec<String> = self
            .needs
            .needs
            .iter()
            .filter(|need| faced(need))
            .map(|need| need.key.clone())
            .collect();
        let mut news = self.told.add(&seen, &waiting);

        let live = self.needs.live;
        let over = |shown: &Shown| {
            let opened = shown.to.is_some() && shown.to == before;
            let gone = |key: &String| seen.contains(key) || (live && !waiting.contains(key));
            opened || shown.keys.iter().all(gone)
        };
        let shown = std::mem::take(&mut self.shown);
        let (over, stays): (Vec<Shown>, Vec<Shown>) = shown.into_iter().partition(over);
        self.shown = stays;
        for shown in over {
            self.notifier.withdraw(shown.id).await;
        }

        // What waited when the server was last heard may be answered by now.
        let untold: Vec<CompanionNeedVm> = if live {
            let needs = self.needs.needs.iter();
            needs.filter(|n| !self.told.has(&n.key)).cloned().collect()
        } else {
            Vec::new()
        };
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
            let Some(id) = self.notifier.show(&notice).await else {
                tracing::debug!("companion: a notice could not be shown");
                continue;
            };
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
            self.shown.push(Shown { id, keys, to });
        }
        news
    }

    fn press(&mut self, id: u32) {
        // The desktop takes a notice away that was pressed.
        let at = self.shown.iter().position(|shown| shown.id == id);
        if let Some(at) = at {
            self.desk.pressed(self.shown.remove(at).to);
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
    let hidden = |c: char| matches!(c, '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}');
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
