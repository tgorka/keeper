//! A device's side of the settings that live with its data (epic 121).
//!
//! - [`records`]: the person's `settings_values` records (story 121.1, D-26):
//!   a travelling key's change written as a record, records applied below
//!   every layer file, a version conflict answered by writing the pending
//!   value again.
//! - [`stack`]: the layer stack with the account's pin records at the
//!   account layer's place, and the view model that names where a value is
//!   set.
//! - [`device`]: this device's `settings_devices` record (D-27): found by
//!   its client, its device id or its fingerprint, never its host name, and
//!   adopted through the server.
//! - [`restore`]: the restore that runs once per install, gated only by the
//!   device-local `account.<id>.restored` marker, and never switches
//!   listening on.
//! - [`seed`]: records seeded from the `makidrive` domain's `config_values`
//!   `template/…` rows, the device's own values winning.
//! - [`home`]: the channel, the features and the drives of keeper's home,
//!   read from the `config_values` rows of every domain this device opens.
//! - [`journey_command`]: the slash command of what a person saved on the river
//!   map, made of its title (MW/AD-3);
//! - [`journey_history`]: where a person was on the river map (MW/AD-5);
//! - [`journey_places`]: the flags, the kept searches and the seen notices of
//!   the river map: the one document of them, and every rule of its changes.
//! - [`connections`]: what a drive follows outside keeper: its documents and
//!   their runs in one view model, and a change of one written to its domain's
//!   `config_values` row (D-88).
//! - [`left_out`]: what a drive leaves out of the search, with how many files
//!   each line leaves out, and a change of it written to its domain's
//!   `config_values` row.
//! - [`old_versions`]: how long a drive keeps old versions, whose document says
//!   it, and an owner's change of it written to its domain's `config_values` row
//!   (D-97).
//! - `live` (feature `module`): what is set for a drive, as the graph's levels
//!   say it (D-78).
//! - [`publish`]: a home document a person saved in their own drive, written
//!   to its domain's `config_values` row, or why it is not.
//! - [`models`]: the organisation's model set, published as `config_values`
//!   rows of the general domain (story 121.3), hydrated onto this device by
//!   path through the blob port's download.
//! - [`move_once`]: a device's one-time move of its part of the
//!   organisation's config repository into settings records (story 121.2),
//!   written through a [`move_once::Sink`] the record writer implements;
//!   [`moved`] is what a moved device does on every sync after it, and
//!   [`bridge`] what it takes from devices still writing the repository.
//! - [`identity`]: this install's device-local identity file, adopting an
//!   existing `sync.db` id read-only before minting a new ULID.
//! - [`retire`]: the device side of git sync's retirement notice and
//!   acknowledgement.
//! - [`transcriber`]: which one of the person's devices transcribes what arrives in a
//!   drive, said in each device's own record of that drive's roles.
//!
//! An implementation (DF/AD-2/3): it depends on the settings contract, the
//! ports and the path leaf only. What only the shell can see — the device's
//! own `settings` table and the catalog that turns a local id into a
//! reference — reaches it through [`Table`] and [`Translate`].

use std::collections::BTreeMap;

use keeper_ports::ReplicaError;
use keeper_settings_api::Refusal;

pub mod bridge;
pub mod connections;
pub mod device;
pub mod home;
pub mod home_choose;
pub mod identity;
pub mod journey_command;
pub mod journey_history;
pub mod journey_places;
pub mod left_out;
#[cfg(feature = "module")]
pub mod live;
pub mod live_preview;
pub mod models;
pub mod move_once;
pub mod moved;
pub mod old_versions;
pub mod policy;
pub mod preview;
pub mod preview_screen;
pub mod publish;
pub mod records;
pub mod restore;
pub mod retire;
pub mod seed;
pub mod stack;
pub mod transcriber;

pub use records::Settings;

/// Who this install is in the person's personal domain: the person, this
/// client, and the device record it is bound to ([`device::bind`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Me {
    pub actor: String,
    pub client: String,
    pub device_id: String,
}

/// The device's own `settings` table, keyed and spelled as it stores them.
/// The shell implements it over its database; a record is applied into it,
/// and a change in it is what [`Settings::changed`] writes as a record.
pub trait Table {
    fn get(&self, key: &str) -> Option<String>;
    fn set(&self, key: &str, value: &str) -> Result<(), String>;
    /// A value a record applies here: written as [`Table::set`] writes,
    /// but never heard as a change this device made (the shell writes it
    /// with its settings observer silenced). Otherwise a record applied and
    /// then changed elsewhere would be written back over the newer value.
    fn set_applied(&self, key: &str, value: &str) -> Result<(), String> {
        self.set(key, value)
    }
    fn remove(&self, key: &str) -> Result<(), String>;
    /// Every row, by key.
    fn rows(&self) -> BTreeMap<String, String>;
}

/// The local id ⇄ reference translation (`drive:`, `provider:`, `agent:`,
/// and 119.4's reference for a `keeper-files` drive): a stored value in the
/// form it travels in, and back. The shell implements it over keeper-core's
/// catalog. `None` means the value names something this device does not
/// have: a record holding it is neither applied nor overwritten here.
pub trait Translate {
    /// The travelling value of `stored` under the stored key `key`.
    fn record_value(&self, key: &str, stored: &str) -> Option<String>;
    /// The stored value of the record value `value` under the record key
    /// `key`.
    fn stored_value(&self, key: &str, value: &str) -> Option<String>;
    /// The record key of a stored key (a credential source names its drive
    /// or provider by local id in the table, by reference in a record).
    fn record_key(&self, stored_key: &str) -> Option<String> {
        Some(stored_key.to_owned())
    }
    /// The stored key of a record key; `None` when it names something this
    /// device does not have.
    fn stored_key(&self, record_key: &str) -> Option<String> {
        Some(record_key.to_owned())
    }
    /// A layer file's or seed's TOML value as the table spells it. The
    /// default: a string is itself, a boolean `1`/`0`, a number its text.
    fn coerce(&self, _key: &str, value: &toml::Value) -> Option<String> {
        match value {
            toml::Value::String(text) => Some(text.clone()),
            toml::Value::Boolean(on) => Some(if *on { "1" } else { "0" }.to_owned()),
            toml::Value::Integer(number) => Some(number.to_string()),
            toml::Value::Float(number) => Some(number.to_string()),
            _ => None,
        }
    }
}

/// Every value is the same on every device: no local id is translated.
#[derive(Debug, Clone, Copy, Default)]
pub struct Verbatim;

impl Translate for Verbatim {
    fn record_value(&self, _key: &str, stored: &str) -> Option<String> {
        Some(stored.to_owned())
    }
    fn stored_value(&self, _key: &str, value: &str) -> Option<String> {
        Some(value.to_owned())
    }
}

/// Why a settings call failed.
#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    /// The replica refused or failed the call.
    #[error(transparent)]
    Replica(#[from] ReplicaError),
    /// The contract refuses this record (the server would refuse it too).
    #[error("{0}")]
    Refused(Refusal),
    /// The device's own table failed.
    #[error("the settings table: {0}")]
    Table(String),
    /// A row does not read as its table's.
    #[error("a settings row does not read: {0}")]
    Malformed(String),
    /// This install's own device id could not be read or created.
    #[error("this install's device id: {0}")]
    Identity(String),
}

impl From<Refusal> for SettingsError {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}
