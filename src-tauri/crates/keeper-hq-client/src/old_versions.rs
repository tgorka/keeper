//! How long the drives of this device keep old versions (D-97): the one source
//! both modes ask, the embedded app's `old_versions_setting` and
//! `old_versions_keep` commands and `keeperd`'s window calls of the same names.
//!
//! It finds the domains and who the person is in them; what is written and every
//! sentence is [`keeper_settings::old_versions`]'s. As with what a drive leaves
//! out of the search, only keeper's own window reaches it: no operation of the
//! catalogue changes the setting, so no program does.

use std::time::Instant;

use keeper_settings::old_versions::{
    change, read, saving, OldVersionsKeepVm, OldVersionsSettingVm,
};

use crate::left_out::{Held, ANSWER, LOOK, NOT_HERE};
use crate::{lock, sessions, Hq};

impl Hq {
    /// How long each drive of this device keeps old versions, the person's own
    /// first and the general one last; with `domain` that one alone. Blocking,
    /// and quick.
    #[must_use]
    pub fn old_versions_setting(&self, domain: Option<&str>) -> Vec<OldVersionsSettingVm> {
        let held = self.domains_held(domain);
        held.iter().filter_map(|one| self.keeps_of(one)).collect()
    }

    /// The person has `domain` keep old versions as `keep` says, where it still
    /// keeps them as `was`. How it stands then, `None` for a domain this device
    /// does not hold. Blocking: it waits a moment for the server.
    #[must_use]
    pub fn old_versions_keep(
        &self,
        domain: &str,
        was: Option<OldVersionsKeepVm>,
        keep: OldVersionsKeepVm,
    ) -> Option<OldVersionsSettingVm> {
        let held = self.domains_held(Some(domain)).pop()?;
        let before = self.keeps_of(&held)?;
        let refused = if before.known || before.layer.is_some() {
            let general = self.general_beside(&held);
            let _one = lock(&self.publishing);
            if !self.waiting_write_allowed(
                &held.source.database,
                &held.source.actor,
                &held.source.replica,
            ) {
                return None;
            }
            held.with(|target| change(target, general.as_deref(), was, keep, sessions::now_ms()))
                .unwrap_or_else(|error| {
                    tracing::warn!(domain, %error, "how long a drive keeps versions was not written");
                    Some("Not saved. keeper could not write it on this device.".to_owned())
                })
        } else {
            None
        };
        // Most often the server answers at once.
        let began = Instant::now();
        while refused.is_none() && held.with(saving) && began.elapsed() < ANSWER {
            std::thread::sleep(LOOK);
        }
        let mut vm = self.keeps_of(&held)?;
        vm.said = refused
            .filter(|why| vm.fixed.as_ref() != Some(why))
            .or(vm.said);
        Some(vm)
    }

    fn keeps_of(&self, held: &Held) -> Option<OldVersionsSettingVm> {
        let general = self.general_beside(held);
        let read = held.with(|target| read(target, &held.display_name, general.as_deref()));
        let mut vm = read
            .inspect_err(|error| {
                let domain = &held.source.database;
                tracing::warn!(%domain, %error, "how long a drive keeps versions could not be read");
            })
            .ok()?;
        // The organisation's default may be one that this device does not hold.
        let default_away =
            || vm.layer.is_none() && self.organisation_beside(&held.source.database).is_err();
        if !held.is_here() || default_away() {
            (vm.layer, vm.keeps, vm.known) = (None, None, false);
            if vm.fixed.is_none() || vm.again {
                vm.fixed = Some(NOT_HERE.to_owned());
                vm.again = false;
            }
        }
        Some(vm)
    }
}
