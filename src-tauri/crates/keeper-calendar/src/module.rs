//! The calendar module of keeper's runtime: `calendar.days`, bound to one
//! [`Drive`] per domain the composition root holds. A domain with no binding is
//! not held: asking for it is `NOT_FOUND`, and the answer does not name it.

use std::sync::Arc;

use chrono::{Local, Utc};
use keeper_calendar_api::{CalendarDaysInput, CalendarDaysVm, DAYS, MODULE, OPERATIONS};
use keeper_runtime_api::{
    Bindings, CallContext, Contributions, ErrorCode, Manifest, Module, OpError, Read,
};

use crate::Drive;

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
    bindings: Arc<Vec<CalendarBinding>>,
}

impl CalendarModule {
    #[must_use]
    pub fn new(bindings: Vec<CalendarBinding>) -> Self {
        Self {
            bindings: Arc::new(bindings),
        }
    }
}

/// The sentence a domain this device does not hold is refused with: it never
/// names the domain.
pub const NOT_HELD: &str = "This device holds no such domain.";

/// `calendar.days`, in this device's time zone.
///
/// # Errors
/// The domain is not held, or as [`crate::days`].
pub fn answer(
    bindings: &[CalendarBinding],
    input: &CalendarDaysInput,
) -> Result<CalendarDaysVm, OpError> {
    let target = &input.target;
    let binding = bindings
        .iter()
        .find(|b| b.server == target.server && b.domain == target.domain)
        .ok_or_else(|| OpError::new(ErrorCode::NotFound, "not_held", NOT_HELD))?;
    crate::days(binding.drive.as_ref(), input, &Local, Utc::now())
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

    fn bind(&self, bindings: &mut Bindings) {
        let held = Arc::clone(&self.bindings);
        bindings.read(
            DAYS,
            move |_: CallContext<Read>, input: CalendarDaysInput| {
                let held = Arc::clone(&held);
                async move {
                    // The replica's rows and a file that is fetched block.
                    tokio::task::spawn_blocking(move || answer(&held, &input))
                        .await
                        .map_err(|e| {
                            OpError::new(ErrorCode::Internal, "client.error", e.to_string())
                        })?
                }
            },
        );
    }
}
