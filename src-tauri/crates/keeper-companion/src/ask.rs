//! The only way to the server (CO/AD-2): the switch is read before a call,
//! watched while it runs and read again before its answer is used.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;

use keeper_companion_api::CompanionReason;
use keeper_ports::companion::{BoxFuture, CompanionError, CompanionServer, ServerFacts};

use crate::status::{reason_of, PROTOCOL};
use crate::{lock, Companion, Fault};

impl Companion {
    /// The server, when one is composed and the switch is on: else why not,
    /// no server first. Read what it says through [`Companion::ask`]; only a
    /// watch, whose stream the run drops when it stops, is made from here.
    pub fn server(&self) -> Result<&Arc<dyn CompanionServer>, CompanionReason> {
        let Some(server) = self.lent.server.as_ref() else {
            return Err(CompanionReason::Unavailable);
        };
        if !self.switched_on() {
            return Err(CompanionReason::Off);
        }
        Ok(server)
    }

    /// Ask the server one thing. The moment the switch goes off the call is
    /// dropped, so nothing more is read or sent for it, and the answer is
    /// [`CompanionReason::Off`], even when the server's own had just come.
    pub async fn ask<'a, T>(
        &'a self,
        call: impl FnOnce(&'a dyn CompanionServer) -> BoxFuture<'a, Result<T, CompanionError>>,
    ) -> Result<T, Fault> {
        let server = self.server().map_err(Fault::Unavailable)?;
        self.until_off(call(server.as_ref()))
            .await
            .map_err(Fault::Unavailable)?
            .map_err(|error| self.fault(error))
    }

    /// Read the device switch off the async worker thread through the bounded
    /// coalesced switch probe so a slow settings reader can never stall an
    /// async deadline or pile up unbounded blocking tasks (Story 3.4).
    pub(crate) async fn switched_on_async(&self) -> bool {
        let Ok((on, gen_before, gen_after)) = self
            .probe_switch_once(None, Fault::Unavailable(CompanionReason::Off))
            .await
        else {
            return false;
        };
        if !on {
            return false;
        }
        if gen_after != gen_before || self.switch_generation() != gen_after {
            let Ok((on2, _, _)) = self
                .probe_switch_once(None, Fault::Unavailable(CompanionReason::Off))
                .await
            else {
                return false;
            };
            return on2;
        }
        true
    }

    /// `work`, dropped unfinished the moment the switch goes off.
    pub async fn until_off<T>(&self, work: impl Future<Output = T>) -> Result<T, CompanionReason> {
        let mut work = pin!(work);
        loop {
            // Asked for before the switch is read: a write between the two
            // wakes this.
            let changed = self.lent.switch.changed();
            if !self.switched_on_async().await {
                self.bump_switch_generation();
                return Err(CompanionReason::Off);
            }
            tokio::select! {
                biased;
                () = changed => {}
                done = &mut work => {
                    return if self.switched_on_async().await {
                        Ok(done)
                    } else {
                        self.bump_switch_generation();
                        Err(CompanionReason::Off)
                    };
                }
            }
        }
    }

    /// What the server says of itself, remembered for
    /// [`Companion::environment`]. One that speaks a protocol keeper does not
    /// read is remembered by nobody.
    pub async fn probe(&self) -> Result<ServerFacts, Fault> {
        let facts = self.ask(|server| server.probe()).await?;
        let next = (facts.protocol == PROTOCOL).then(|| facts.clone());
        let switched = {
            let mut slot = lock(self.facts.as_ref());
            let switched = match (&*slot, &next) {
                (Some(prev), Some(curr)) => prev.environment_id != curr.environment_id,
                (Some(_), None) => true,
                (None, _) => false,
            };
            *slot = next;
            switched
        };
        if switched {
            self.bump_connection_generation();
        }
        Ok(facts)
    }

    /// A port error as a call answers it. The server's own words pass the
    /// redactor first.
    #[must_use]
    pub fn fault(&self, error: CompanionError) -> Fault {
        match error {
            CompanionError::Refused(refusal) => Fault::Refused(self.clean(refusal.sentence())),
            CompanionError::ThreadNotFound => Fault::UnknownThread,
            CompanionError::LinkNotPaired => Fault::LinkNotPaired,
            CompanionError::PeerUnreachable => Fault::PeerUnreachable,
            CompanionError::LinkExpired => Fault::LinkExpired,
            CompanionError::LinkRefused => Fault::LinkRefused,
            CompanionError::LinkTooOld => Fault::LinkTooOld,
            other => Fault::Unavailable(reason_of(&other)),
        }
    }
}
