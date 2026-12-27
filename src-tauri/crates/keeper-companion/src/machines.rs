//! `companion.other_machines` (`decide`, AA/AD-11, D-124): the person switches
//! the list of their other machines on or off. On takes keeper's second
//! credential, for reading alone; off gives it back, and forgets every row. There
//! is no setting beside it: what keeper holds is what the person said.
//!
//! And what follows from keeper speaking to this device's server alone: a
//! conversation of another machine is changed by nothing of keeper's
//! ([`Companion::only_here`]).

use keeper_companion_api::{
    others_sentence, OtherMachinesAccess, OtherMachinesInput, OtherMachinesVm,
};
use keeper_ports::companion::ListAccess;

use crate::{Companion, Fault};

/// `companion.other_machines`.
pub async fn other_machines(
    companion: &Companion,
    input: OtherMachinesInput,
) -> Result<OtherMachinesVm, Fault> {
    let _gate = companion.access_gate.lock().await;
    let linked = companion.index().linked();
    let done = if input.on {
        companion.ask(|server| server.issue_list()).await
    } else {
        let given = companion.ask(|server| server.revoke_list()).await;
        // Whatever the server answered, none of it is shown any more.
        linked.forget();
        companion.notices().moved();
        given
    };
    linked.pressed();
    done?;
    Ok(access(companion).await)
}

/// What keeper holds for the list now, as Settings shows it. That it could not be
/// asked is said as that, never as off: keeper may hold it still, and the person
/// must be able to give it back.
pub(crate) async fn access(companion: &Companion) -> OtherMachinesVm {
    let access = match companion.ask(|server| server.list_access()).await {
        Ok(ListAccess::Holds { .. }) => OtherMachinesAccess::On,
        Ok(ListAccess::Revoked) => OtherMachinesAccess::TakenBack,
        Ok(ListAccess::None) => OtherMachinesAccess::Off,
        Err(_) => OtherMachinesAccess::Unknown,
    };
    OtherMachinesVm {
        access,
        sentence: others_sentence(access, false, 0),
    }
}

impl Companion {
    /// Refuse what names another environment than this device's own, before the
    /// server is asked anything of it: a bare id would be looked for here, and
    /// two machines may hold the same one. Naming none means this device.
    /// Uses only already-known local identity (listing or cached probe) so a
    /// cold listing never makes a server call before refusing an unverified target.
    pub(crate) fn only_here(&self, environment_id: Option<&str>) -> Result<(), Fault> {
        let Some(named) = environment_id else {
            return Ok(());
        };
        let listed = self.listing(|listing| listing.environment().to_owned());
        let here = if !listed.is_empty() {
            Some(listed)
        } else {
            self.environment()
        };
        if here.as_deref() == Some(named) {
            Ok(())
        } else {
            Err(Fault::OtherMachine)
        }
    }
}
