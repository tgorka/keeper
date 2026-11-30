//! One-time restore of settings, offers, and drive roles on sign-in.

use keeper_settings_api::record::{parse_key, Device, OfferKind, RecordKey};

use crate::records::{Settings, WAKE_ENABLED};
use crate::{SettingsError, Table, Translate};

/// Returns the device-local settings key that marks an account as already restored.
#[must_use]
pub fn marker(account_id: &str) -> String {
    format!("account.{account_id}.restored")
}

/// Summary of what a one-time account restore applied or surfaced to the install.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Restored {
    /// Whether this install had already completed restore for the account.
    pub already: bool,
    /// Keys applied into the local settings table.
    pub applied: Vec<String>,
    /// Keys skipped because their references could not be resolved locally.
    pub unresolved: Vec<String>,
    /// Account-wide offers (`(kind, reference, value)`) found in the person's records.
    pub offers: Vec<(OfferKind, String, String)>,
    /// Drive role records (`(drive reference, roles value)`) for this device.
    pub drive_roles: Vec<(String, String)>,
    /// Whether listening should be offered because records enable wake while this device has it off.
    pub listening_offered: bool,
}

/// Runs the one-time restore for `account_id` if this install has not restored it yet.
///
/// # Errors
///
/// Returns an error if reading or applying replica records fails, or if writing the local
/// restore marker to `table` fails.
pub fn restore(
    settings: &Settings,
    table: &dyn Table,
    tr: &dyn Translate,
    account_id: &str,
) -> Result<Restored, SettingsError> {
    let key = marker(account_id);
    if table.get(&key).is_some() {
        return Ok(Restored {
            already: true,
            ..Restored::default()
        });
    }

    let Some(me) = settings.me() else {
        return Ok(Restored::default());
    };

    let applied = settings.apply(table, tr)?;
    let mut offers = Vec::new();
    let mut drive_roles = Vec::new();
    let mut listening_offered = false;

    for record in settings.records()? {
        let Ok(parsed) = parse_key(&record.key) else {
            continue;
        };
        let is_person = matches!(record.device, Device::Person);
        let is_this_device = matches!(
            &record.device,
            Device::Device(id) if id.as_str() == me.device_id.as_str()
        );

        match parsed {
            RecordKey::Offer { kind, reference } if is_person => {
                if let Some(value) = settings.value_of(&record)? {
                    offers.push((kind, reference, value));
                }
            }
            RecordKey::DriveRoles(reference) if is_this_device => {
                if let Some(value) = settings.value_of(&record)? {
                    drive_roles.push((reference, value));
                }
            }
            RecordKey::Preference(k) if k == WAKE_ENABLED && (is_person || is_this_device) => {
                if !listening_offered
                    && settings.value_of(&record)?.as_deref() == Some("1")
                    && table.get(WAKE_ENABLED).as_deref() != Some("1")
                {
                    listening_offered = true;
                }
            }
            RecordKey::Offer { .. }
            | RecordKey::DriveRoles(_)
            | RecordKey::Preference(_)
            | RecordKey::Pin(_) => {}
        }
    }

    table.set(&key, "1").map_err(SettingsError::Table)?;

    Ok(Restored {
        already: false,
        applied: applied.applied,
        unresolved: applied.unresolved,
        offers,
        drive_roles,
        listening_offered,
    })
}
