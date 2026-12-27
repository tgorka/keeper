//! The calendar module of keeper's runtime: its operations, bound to one [`Drive`]
//! per domain the composition root holds. A domain with no binding is not held:
//! asking for it is `NOT_FOUND`, and the answer does not name it.

use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};

use chrono::{Local, Utc};
use keeper_calendar_api::{
    CalendarDaysInput, CalendarEventInput, CalendarMeetingsInput, CalendarPageInput,
    CalendarTarget, CalendarTieInput, CalendarTieVm, CalendarUntieInput, DAYS, EVENT, MEETINGS,
    MODULE, OPERATIONS, PAGE, TIE, TIE_BY_TIME, UNTIE, WRITE_DAY,
};
use keeper_runtime_api::{
    Bindings, CallContext, Contributions, Decide, ErrorCode, Manifest, Module, OpError, Read,
};

use crate::{journal, line, ties, Drive};

/// One domain of one server, as the composition root holds it.
pub struct CalendarBinding {
    /// The server's base URL, as the device was paired with it.
    pub server: String,
    /// The domain's name.
    pub domain: String,
    pub drive: Arc<dyn Drive>,
}

/// The calendar module.
pub struct CalendarModule {
    held: Arc<Held>,
    /// The same domains for whoever is not the person.
    lesser: Arc<Held>,
}

struct Held {
    bindings: Vec<One>,
}

/// One domain, and who may do something in it now: no domain waits for another.
struct One {
    binding: CalendarBinding,
    /// Taken by a person's operation: a page is made once, however often it is asked for.
    hand: Mutex<()>,
    /// Taken while the rule is asked, which reads the document of each new recording: a
    /// person does not wait for that, and what they tie or take away at the same time the
    /// graph tells the rule.
    rule: Mutex<()>,
}

impl CalendarModule {
    #[must_use]
    pub fn new(bindings: Vec<CalendarBinding>) -> Self {
        Self {
            held: Arc::new(Held::new(bindings)),
            lesser: Arc::new(Held::new(Vec::new())),
        }
    }

    /// The module that reads for whoever is not the person from `bindings`: the
    /// same domains without what is marked private. Without them it holds nothing
    /// for anybody else.
    #[must_use]
    pub fn for_others(mut self, bindings: Vec<CalendarBinding>) -> Self {
        self.lesser = Arc::new(Held::new(bindings));
        self
    }
}

/// The sentence a domain this device does not hold is refused with: it never
/// names the domain.
pub const NOT_HELD: &str = "This device holds no such domain.";

impl Held {
    fn new(bindings: Vec<CalendarBinding>) -> Self {
        let each = bindings.into_iter().map(|binding| One {
            binding,
            hand: Mutex::new(()),
            rule: Mutex::new(()),
        });
        Self {
            bindings: each.collect(),
        }
    }

    fn of(&self, target: &CalendarTarget) -> Result<&One, OpError> {
        self.bindings
            .iter()
            .find(|one| one.binding.server == target.server && one.binding.domain == target.domain)
            .ok_or_else(|| OpError::new(ErrorCode::NotFound, "not_held", NOT_HELD))
    }
}

/// `answer`, where blocking hurts nobody: the replica's rows and a file that is
/// fetched do.
fn blocking<T: Send + 'static>(
    answer: impl FnOnce() -> Result<T, OpError> + Send + 'static,
) -> impl Future<Output = Result<T, OpError>> + Send {
    let answered = tokio::task::spawn_blocking(answer);
    async move {
        answered
            .await
            .map_err(|e| OpError::new(ErrorCode::Internal, "client.error", e.to_string()))?
    }
}

/// Bind `$id`, which reads one drive, or changes one with the person's hand while it
/// holds `$once` of the domain.
macro_rules! bind {
    ($bindings:expr, $held:expr, read $id:expr, |$drive:ident, $input:ident: $of:ty| $answer:expr) => {{
        let (own, lesser) = $held;
        let (own, lesser) = (Arc::clone(own), Arc::clone(lesser));
        $bindings.read($id, move |context: CallContext<Read>, $input: $of| {
            let held = Arc::clone(if context.caller().is_local() {
                &own
            } else {
                &lesser
            });
            blocking(move || {
                let $drive = held.of(&$input.target)?.binding.drive.as_ref();
                $answer
            })
        });
    }};
    ($bindings:expr, $held:expr, $once:ident decides $id:expr, |$drive:ident, $hand:ident, $input:ident: $of:ty| $answer:expr) => {{
        let held = Arc::clone($held);
        $bindings.decide($id, move |context: CallContext<Decide>, $input: $of| {
            let held = Arc::clone(&held);
            blocking(move || {
                let one = held.of(&$input.target)?;
                let $drive = one.binding.drive.as_ref();
                let _once = one.$once.lock().unwrap_or_else(PoisonError::into_inner);
                let hand = $drive.hand(context.witness());
                let $hand = hand.as_ref();
                $answer
            })
        });
    }};
}

impl Module for CalendarModule {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: MODULE,
            requires: &[],
            operations: OPERATIONS,
            // What it says on a node is declared with a node's slots, by the app
            // module (`keeper-app-api`).
            contributions: &Contributions::NONE,
        }
    }

    // Every day and clock is this device's.
    fn bind(&self, bindings: &mut Bindings) {
        let held = &self.held;
        let read = (&self.held, &self.lesser);
        bind!(bindings, read, read DAYS, |drive, input: CalendarDaysInput| {
            crate::days(drive, &input, &Local, Utc::now())
        });
        bind!(bindings, read, read EVENT, |drive, input: CalendarEventInput| {
            ties::event(drive, &input, &Local)
        });
        bind!(bindings, read, read PAGE, |drive, input: CalendarPageInput| {
            journal::page(drive, &input)
        });
        bind!(bindings, read, read MEETINGS, |drive, input: CalendarMeetingsInput| {
            ties::meetings(drive, &input.target, &Local, Utc::now())
        });
        bind!(bindings, held, rule decides TIE_BY_TIME, |drive, hand, input: CalendarMeetingsInput| {
            ties::tie_by_time(drive, hand, &input.target, &Local, Utc::now())
        });
        bind!(bindings, held, hand decides TIE, |drive, hand, input: CalendarTieInput| {
            ties::tie(drive, hand, &input, &Local)
        });
        bind!(bindings, held, hand decides UNTIE, |_drive, hand, input: CalendarUntieInput| {
            let (ok, sentence) = hand.untie(&input.edge);
            Ok(CalendarTieVm {
                ok,
                sentence: line(&sentence),
            })
        });
        bind!(bindings, held, hand decides WRITE_DAY, |drive, hand, input: CalendarPageInput| {
            journal::write_day(drive, hand, &input)
        });
    }
}
