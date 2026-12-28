//! Live in-process account settings preview helpers (Story S2).
//!
//! Reads directly from an already-open [`Source`] (`Replica`) handle with
//! **zero** file copies, zero SQLite opens, zero blob network fetches, zero
//! `settings_owner` subscriptions, and zero `settings_devices` /
//! `settings_values` mutations. Shared by `keeperd` (`window.call`) and
//! embedded/mobile `keeper` shells so every host produces the exact same
//! redacted [`PreviewReport`].

use std::collections::{BTreeMap, BTreeSet};

use keeper_files_api::roles::FilesRef;
use keeper_files_api::rows::Drive;
use keeper_ports::Source;
use keeper_settings_api::record::{parse_id, Device};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::device;
use crate::policy::{
    is_catalog_translated, AccountRecord, AccountState, LocalSnapshot, PreviewReport,
    ReplicaSnapshot,
};
use crate::records::VALUES;
use crate::transcriber::{self, Word};
use crate::{Settings, SettingsError, Translate};

/// The scope variable of the person's settings rows (`settingsOwn`).
const OWNER_VARIABLE: &str = "settings_owner";

/// Status of this device's explicit opt-in `settings_owner` pull and
/// `settings_devices` binding (Story S2; writes ZERO `settings_values`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum OptInBindStatus {
    /// Device has not opted in to pulling `settings_owner` / binding `settings_devices`.
    NotOptedIn,
    /// Opted in, waiting for this account's personal domain to open and link.
    WaitingForPersonalDomain,
    /// Opted in and `settings_owner` subscribed; waiting for the server grant to pull.
    WaitingForGrant { domain: String },
    /// Opted in, `settings_owner` granted, and this device is bound in `settings_devices`.
    Bound {
        domain: String,
        device_id: String,
        client_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        adopted_from: Option<String>,
        created: bool,
    },
}

/// Answer returned by `account_settings_preview_opt_in`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptInAnswer {
    pub opted_in: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_device_id: Option<String>,
    pub status: OptInBindStatus,
}

/// Answer of `account_settings_preview`: `keeperd`'s `window.call`, and the window's own
/// where it holds the replicas. The screen shows it by [`crate::preview_screen`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountSettingsPreviewAnswer {
    pub opted_in: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_device_id: Option<String>,
    pub report: PreviewReport,
    /// What arrives in the person's own drives and is transcribed by itself: apart from
    /// the settings, because no setting of the account turns it on or off here.
    #[serde(default)]
    pub arrivals: Vec<ArrivalsRow>,
    /// Control-character-safe redacted plain-text table ready for display.
    pub table: String,
}

/// Which of the person's devices transcribes what arrives in a drive, by their account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ArrivalsOnAccount {
    /// The account's records are not read without the preview, or are not here yet.
    Unknown,
    Nobody,
    ThisDevice,
    AnotherDevice {
        name: String,
    },
}

/// One drive: whether this device transcribes what arrives there now, what the account
/// says of it, and what will change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArrivalsRow {
    /// The drive's name; empty for all of them where none is known.
    pub drive: String,
    pub now: bool,
    pub account: ArrivalsOnAccount,
    pub change: String,
    /// It is turned on here and does not run now: `change` says why.
    #[serde(default)]
    pub waits: bool,
}

/// The rows of what arrives. `here` are the drives turned on on this device, each with
/// why it does not run now, where that is so; `drives` the person's, `account` their
/// records where they may be read, with this device's id among theirs. `whole`: every
/// drive the records speak of; else only those of `here`. Never empty: that nothing is
/// transcribed is an answer too.
///
/// # Errors
///
/// Returns [`SettingsError`] if the records cannot be read.
pub fn arrivals_rows(
    here: &BTreeMap<String, Option<String>>,
    drives: &[FilesRef],
    account: Option<(&Source, &str)>,
    whole: bool,
) -> Result<Vec<ArrivalsRow>, SettingsError> {
    let known = match account {
        Some((source, device)) => {
            let settings = Settings::linked(source.clone(), device.to_owned());
            if transcriber::known(&settings)? {
                let names: BTreeMap<String, String> =
                    device::devices(source.replica.as_ref(), &source.actor)?
                        .into_iter()
                        .map(|row| (row.device_id, row.name))
                        .collect();
                Some((transcriber::words(&settings)?, names, device))
            } else {
                None
            }
        }
        None => None,
    };
    let mut all: BTreeSet<String> = here.keys().cloned().collect();
    all.extend(drives.iter().map(ToString::to_string));
    if let Some((words, ..)) = known.as_ref().filter(|_| whole) {
        all.extend(words.keys().cloned());
    }
    let mut rows: Vec<ArrivalsRow> = all
        .iter()
        .map(|reference| {
            let account = known
                .as_ref()
                .map_or(ArrivalsOnAccount::Unknown, |(words, names, device)| {
                    on_account(words.get(reference), names, device)
                });
            let drive =
                FilesRef::parse(reference).map_or_else(|| reference.clone(), |parsed| parsed.drive);
            arrivals_row(drive, here.get(reference).map(Option::as_deref), account)
        })
        .collect();
    if rows.is_empty() {
        let account = known.map_or(ArrivalsOnAccount::Unknown, |_| ArrivalsOnAccount::Nobody);
        rows.push(arrivals_row(String::new(), None, account));
    }
    Ok(rows)
}

/// [`arrivals_rows`] before it is known what this device did until now.
#[must_use]
pub fn arrivals_undecided() -> Vec<ArrivalsRow> {
    vec![ArrivalsRow {
        drive: String::new(),
        now: false,
        account: ArrivalsOnAccount::Unknown,
        change: "Not known yet: what this device did until now goes on once your account has \
                 answered."
            .to_owned(),
        waits: true,
    }]
}

fn on_account(
    words: Option<&Vec<Word>>,
    names: &BTreeMap<String, String>,
    device: &str,
) -> ArrivalsOnAccount {
    match words.and_then(|words| transcriber::named(words)) {
        None => ArrivalsOnAccount::Nobody,
        Some(named) if named == device => ArrivalsOnAccount::ThisDevice,
        Some(named) => ArrivalsOnAccount::AnotherDevice {
            name: names
                .get(named)
                .filter(|name| !name.is_empty())
                .cloned()
                .unwrap_or_else(|| "another device".to_owned()),
        },
    }
}

/// `here`: `None` where it is off on this device, else why it waits, if it does.
fn arrivals_row(
    drive: String,
    here: Option<Option<&str>>,
    account: ArrivalsOnAccount,
) -> ArrivalsRow {
    use ArrivalsOnAccount::{AnotherDevice, Nobody, ThisDevice, Unknown};
    if let Some(Some(waits)) = here {
        return ArrivalsRow {
            drive,
            now: false,
            account,
            change: waits.to_owned(),
            waits: true,
        };
    }
    // Turned on here and by the account another's: it is off here already.
    let now = here.is_some() && matches!(account, Unknown | ThisDevice);
    let change = match (&account, now) {
        (_, true) => "Nothing: this device goes on.",
        (AnotherDevice { .. }, false) => "Nothing: the other device goes on, this one stays off.",
        (ThisDevice, false) => "Nothing: it stays off until you turn it on on this device.",
        (Unknown | Nobody, false) => "Nothing: it stays off until you turn it on.",
    };
    ArrivalsRow {
        drive,
        now,
        account,
        change: change.to_owned(),
        waits: false,
    }
}

/// [`arrivals_rows`] as lines under the preview's table.
#[must_use]
pub fn render_arrivals(rows: &[ArrivalsRow]) -> String {
    let mut out =
        String::from("\nTRANSCRIBED BY ITSELF WHEN IT ARRIVES (apart from the settings)\n");
    for row in rows {
        let drive = if row.drive.is_empty() {
            "any drive"
        } else {
            &row.drive
        };
        let account = match &row.account {
            ArrivalsOnAccount::Unknown => "not read".to_owned(),
            ArrivalsOnAccount::Nobody => "no device".to_owned(),
            ArrivalsOnAccount::ThisDevice => "this device".to_owned(),
            ArrivalsOnAccount::AnotherDevice { name } => name.clone(),
        };
        let line = format!(
            "{drive}: now {}; on the account: {account}; what changes: {}",
            if row.now { "on" } else { "off" },
            row.change
        );
        out.push_str(&crate::policy::sanitize_text(&line));
        out.push('\n');
    }
    out
}

/// Takes the devices' words on what arrives out of `snapshot`: they have rows of their
/// own ([`arrivals_rows`]), and as settings they would read as unset here.
pub fn without_arrivals(snapshot: &mut ReplicaSnapshot) {
    snapshot
        .records
        .retain(|record| !transcriber::is_word(&record.key));
}

/// Inspects an already-open personal domain [`Source`] strictly read-only.
///
/// Never copies files, never opens SQLite directly, never subscribes units,
/// never binds `settings_devices`, and never fetches remote blobs.
///
/// # Errors
///
/// Returns [`SettingsError::Replica`] if querying the already-open replica
/// fails (e.g., locked or closed).
pub fn inspect_open_replica(source: &Source) -> Result<ReplicaSnapshot, SettingsError> {
    let granted = source.replica.granted(VALUES, OWNER_VARIABLE)?;
    if !granted.iter().any(|owner| owner == &source.actor) {
        return Ok(ReplicaSnapshot {
            account_state: AccountState::UnknownNotSynced(
                "settings_owner has not been pulled yet on this device's personal domain replica"
                    .to_owned(),
            ),
            records: Vec::new(),
            bound_devices: BTreeMap::new(),
        });
    }

    let bound_devices = device::devices(source.replica.as_ref(), &source.actor)?
        .into_iter()
        .map(|row| (row.device_id, row.client_id))
        .collect();

    let rows = source.replica.query(
        "SELECT id, owner_actor, value, value_blob, revision, updated_by_client, updated_at_ms \
         FROM settings_values WHERE owner_actor = ?1",
        &[json!(source.actor)],
    )?;

    let mut records = Vec::with_capacity(rows.len());
    for row in rows {
        if row.get("owner_actor").and_then(Value::as_str) != Some(source.actor.as_str()) {
            continue;
        }
        let Some(id) = row.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Ok((device, key)) = parse_id(id) else {
            continue;
        };
        let value = row.get("value").and_then(Value::as_str).map(str::to_owned);
        let has_blob = match row.get("value_blob") {
            None | Some(Value::Null) => false,
            Some(Value::String(s)) => !s.trim().is_empty(),
            Some(Value::Object(map)) => !map.is_empty(),
            Some(_) => true,
        };
        let is_blob = value.is_none() && has_blob;
        if value.is_none() && !is_blob {
            continue;
        }
        let revision = int_col(row.get("revision")).unwrap_or(0);
        let updated_by_client = row
            .get("updated_by_client")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let updated_at_ms = int_col(row.get("updated_at_ms")).unwrap_or(0);
        records.push(AccountRecord {
            device,
            key,
            value,
            is_blob,
            updated_by_client,
            updated_at_ms,
            revision,
        });
    }

    Ok(ReplicaSnapshot {
        account_state: AccountState::Synced,
        records,
        bound_devices,
    })
}

/// Translates machine-local catalog keys and values in `local`
/// (`keeper_settings`, `pending_changed`, `synced_base`) to portable account
/// references using `tr`, recording any failed local translations in
/// `local.untranslated_local_keys` and marking `local.catalog_translated = true`.
pub fn translate_local_with_catalog(local: &mut LocalSnapshot, tr: &dyn Translate) {
    let mut translated_keeper = BTreeMap::new();
    for (stored_key, stored_val) in std::mem::take(&mut local.keeper_settings) {
        if is_catalog_translated(&stored_key) {
            let Some(rec_key) = tr.record_key(&stored_key) else {
                local.untranslated_local_keys.insert(stored_key.clone());
                translated_keeper.insert(stored_key, stored_val);
                continue;
            };
            if stored_val.trim().is_empty() {
                translated_keeper.insert(rec_key, stored_val);
            } else if let Some(portable_val) = tr.record_value(&stored_key, &stored_val) {
                translated_keeper.insert(rec_key, portable_val);
            } else {
                local.untranslated_local_keys.insert(rec_key.clone());
                translated_keeper.insert(rec_key, stored_val);
            }
        } else {
            translated_keeper.insert(stored_key, stored_val);
        }
    }
    local.keeper_settings = translated_keeper;

    let mut translated_pending = BTreeSet::new();
    for stored_key in std::mem::take(&mut local.pending_changed) {
        if is_catalog_translated(&stored_key) {
            match tr.record_key(&stored_key) {
                Some(rec_key) => {
                    translated_pending.insert(rec_key);
                }
                None => {
                    local.untranslated_local_keys.insert(stored_key.clone());
                    translated_pending.insert(stored_key);
                }
            }
        } else {
            translated_pending.insert(stored_key);
        }
    }
    local.pending_changed = translated_pending;

    let mut translated_base = BTreeMap::new();
    for (stored_key, stored_val) in std::mem::take(&mut local.synced_base) {
        if is_catalog_translated(&stored_key) {
            let Some(rec_key) = tr.record_key(&stored_key) else {
                local.untranslated_local_keys.insert(stored_key.clone());
                translated_base.insert(stored_key, stored_val);
                continue;
            };
            if stored_val.trim().is_empty() {
                translated_base.insert(rec_key, stored_val);
            } else if let Some(portable_val) = tr.record_value(&stored_key, &stored_val) {
                translated_base.insert(rec_key, portable_val);
            } else {
                local.untranslated_local_keys.insert(rec_key.clone());
                translated_base.insert(rec_key, stored_val);
            }
        } else {
            translated_base.insert(stored_key, stored_val);
        }
    }
    local.synced_base = translated_base;

    local.catalog_translated = true;
}

/// Inspects `replica`'s applicable catalog-translated records against `tr` and
/// marks any bare key whose remote portable key or value cannot resolve on this
/// device in `local.untranslated_remote_keys`.
pub fn mark_unresolved_remote_with_catalog(
    local: &mut LocalSnapshot,
    replica: &ReplicaSnapshot,
    tr: &dyn Translate,
) {
    if !matches!(replica.account_state, AccountState::Synced) {
        return;
    }
    for rec in &replica.records {
        let applies_here = match &rec.device {
            Device::Person => true,
            Device::Device(id) => local.device_id.as_deref() == Some(id.as_str()),
        };
        if !applies_here || rec.is_blob {
            continue;
        }
        let bare = rec.key.strip_prefix("pin:").unwrap_or(&rec.key);
        if !is_catalog_translated(bare) {
            continue;
        }
        let Some(val) = rec.value.as_deref() else {
            continue;
        };
        if val.trim().is_empty() {
            continue;
        }
        let resolves = if keeper_settings_api::credential::is_credential_choice(bare)
            && matches!(val, "own" | "none")
        {
            tr.stored_key(bare).is_some()
        } else {
            tr.stored_key(bare).is_some() && tr.stored_value(bare, val).is_some()
        };
        if !resolves {
            local.untranslated_remote_keys.insert(bare.to_owned());
        }
    }
}

/// Reads replica-listed `keeper-files` drive references
/// (`files:<server>/<domain>/<drive>`) directly from already-open `files_head`
/// rows on each `(server, source)` pair, matching `Files::drives()` /
/// `files_drives::references_in()` with ZERO `Files::new`, ZERO local DB opens,
/// and ZERO side effects.
///
/// Returns `None` if any domain's `files_head` query fails or cannot be parsed
/// (preserving unknown-list semantics so no `files:` reference is
/// mis-classified).
#[must_use]
pub fn replica_files_references(links: &[(&str, &Source)]) -> Option<Vec<FilesRef>> {
    let mut out = Vec::new();
    for &(server, source) in links {
        let rows = source
            .replica
            .query(
                "SELECT drives FROM files_head WHERE id = ?",
                &[json!(source.database)],
            )
            .ok()?;
        let Some(row) = rows.first() else {
            continue;
        };
        let drives_val = match row.get("drives") {
            Some(Value::String(text)) => serde_json::from_str::<Value>(text).ok()?,
            Some(value) => value.clone(),
            None => Value::Null,
        };
        let drives = match drives_val {
            Value::Null => Vec::new(),
            value => Vec::<Drive>::deserialize(value).ok()?,
        };
        let mut names: Vec<String> = drives.into_iter().map(|d| d.name).collect();
        names.sort();
        for name in names {
            out.push(FilesRef::new(server, &source.database, &name));
        }
    }
    Some(out)
}

fn int_col(v: Option<&Value>) -> Option<i64> {
    match v? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.parse::<i64>().ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::ThisDevice;
    use crate::moved;
    use crate::policy::{diff_snapshot, DiffOutcome, FirstSyncPolicy, RedactionMode};
    use keeper_ports::Replica as _;
    use keeper_testkit::hub::Hub;

    const DEV_A: &str = "01JDESKA000000000000000000";
    const DEV_B: &str = "01JDESKB000000000000000000";

    #[test]
    fn inspect_open_replica_reports_unknown_before_pull_and_synced_after_without_mutating() {
        let hub = Hub::checking_settings();
        let (src_a, rep_a) = hub.source("alpha", "ana", "desk-a.1");
        let this_a = ThisDevice {
            device_id: DEV_A.to_owned(),
            name: "desk-a".to_owned(),
            class: "desktop".to_owned(),
            platform: "linux".to_owned(),
            version: "0.14.4".to_owned(),
            machine: None,
        };
        assert!(moved::link(src_a.clone(), &this_a, 100)
            .expect("subscribe a")
            .is_none());
        rep_a.sync_now();
        let (settings_a, _) = moved::link(src_a.clone(), &this_a, 100)
            .expect("bind a")
            .expect("granted a");
        settings_a
            .write(&Device::Person, "favorites_collapsed", Some("true"), 200)
            .expect("write pref");
        // Seed a hostile protection.* row directly on the Hub to prove open-replica
        // inspection surfaces it for hard refusal without echoing its value.
        let mut prot = serde_json::Map::new();
        prot.insert("id".into(), Value::String("*/protection.idle".into()));
        prot.insert("owner_actor".into(), Value::String("ana".into()));
        prot.insert("device".into(), Value::String("*".into()));
        prot.insert("key".into(), Value::String("protection.idle".into()));
        prot.insert("value".into(), Value::String("SECRET-IDLE-VAL".into()));
        prot.insert("value_blob".into(), Value::Null);
        prot.insert("revision".into(), json!(1));
        prot.insert("updated_by_client".into(), Value::String("desk-a.1".into()));
        prot.insert("updated_at_ms".into(), json!(201));
        hub.put(VALUES, prot);
        rep_a.sync_now();

        // Device B starts with NO `settings_owner` subscription.
        let (src_b, rep_b) = hub.source("alpha", "ana", "desk-b.1");
        let before = inspect_open_replica(&src_b).expect("inspect unpulled");
        assert!(matches!(
            before.account_state,
            AccountState::UnknownNotSynced(_)
        ));
        assert!(before.records.is_empty());
        assert!(before.bound_devices.is_empty());
        // Inspecting must NOT have subscribed `settings_owner` or written `settings_devices`.
        rep_b.sync_now();
        assert!(
            src_b
                .replica
                .granted(VALUES, OWNER_VARIABLE)
                .expect("granted")
                .is_empty(),
            "inspect_open_replica must never subscribe settings_owner"
        );

        // Now subscribe and pull `settings_owner` on B (still unbound in settings_devices).
        src_b
            .replica
            .subscribe(keeper_ports::Unit::of(OWNER_VARIABLE, "ana"))
            .expect("subscribe");
        rep_b.sync_now();

        let after = inspect_open_replica(&src_b).expect("inspect pulled");
        assert_eq!(after.account_state, AccountState::Synced);
        assert_eq!(
            after.bound_devices.get(DEV_A).map(String::as_str),
            Some("desk-a.1")
        );
        assert!(!after.bound_devices.contains_key(DEV_B));

        let local = LocalSnapshot {
            device_id: Some(DEV_B.to_owned()),
            client_id: Some("desk-b.1".to_owned()),
            ..LocalSnapshot::default()
        };
        let report = diff_snapshot(
            &local,
            &after,
            FirstSyncPolicy::AccountWinsDefault,
            RedactionMode::Strict,
        );
        assert_eq!(report.account_state, AccountState::Synced);
        assert_eq!(
            report.device_binding,
            crate::policy::DeviceBindingStatus::Unbound
        );
        let fav = report
            .entries
            .iter()
            .find(|e| e.key == "favorites_collapsed")
            .expect("favorites_collapsed");
        assert_eq!(fav.outcome, DiffOutcome::WouldApplyFromAccount);
        let prot_entry = report
            .entries
            .iter()
            .find(|e| e.key == "protection.idle")
            .expect("protection.idle");
        assert_eq!(prot_entry.outcome, DiffOutcome::Refused);
        assert!(
            !report.render_table(true).contains("SECRET-IDLE-VAL"),
            "protection value must never appear in live preview"
        );
    }

    struct StubCatalog;

    impl Translate for StubCatalog {
        fn record_key(&self, stored_key: &str) -> Option<String> {
            match stored_key {
                "bots.provider_credential_source.prov-1" => {
                    Some("bots.provider_credential_source.openai:https://api.example.test".into())
                }
                "bots.provider_credential_source.orphan-id" => None,
                other => Some(other.to_owned()),
            }
        }

        fn stored_key(&self, record_key: &str) -> Option<String> {
            match record_key {
                "bots.provider_credential_source.openai:https://api.example.test" => {
                    Some("bots.provider_credential_source.prov-1".into())
                }
                k if k.starts_with("bots.provider_credential_source.") => None,
                other => Some(other.to_owned()),
            }
        }

        fn record_value(&self, key: &str, stored: &str) -> Option<String> {
            match (key, stored) {
                ("notes.active_vault", "local-v1") => Some("files:https://hq.example/a/v1".into()),
                ("notes.active_vault", _) => None,
                _ => Some(stored.to_owned()),
            }
        }

        fn stored_value(&self, key: &str, value: &str) -> Option<String> {
            match (key, value) {
                ("notes.active_vault", "files:https://hq.example/a/v1") => Some("local-v1".into()),
                ("notes.active_vault", _) => None,
                ("tasks.ledger_vault", _) => None,
                _ => Some(value.to_owned()),
            }
        }
    }

    #[test]
    fn catalog_helpers_translate_local_and_flag_unresolved_remote() {
        let mut local = LocalSnapshot {
            keeper_settings: BTreeMap::from([
                ("notes.active_vault".to_owned(), "local-v1".to_owned()),
                (
                    "bots.provider_credential_source.orphan-id".to_owned(),
                    "account".to_owned(),
                ),
            ]),
            device_id: Some(DEV_B.to_owned()),
            ..LocalSnapshot::default()
        };
        translate_local_with_catalog(&mut local, &StubCatalog);
        assert!(local.catalog_translated);
        assert_eq!(
            local
                .keeper_settings
                .get("notes.active_vault")
                .map(String::as_str),
            Some("files:https://hq.example/a/v1")
        );
        assert!(local
            .untranslated_local_keys
            .contains("bots.provider_credential_source.orphan-id"));

        let replica = ReplicaSnapshot {
            account_state: AccountState::Synced,
            records: vec![
                AccountRecord::inline(
                    Device::Device(DEV_B.to_owned()),
                    "notes.active_vault",
                    "files:https://hq.example/a/v1",
                    "desk-a.1",
                    100,
                    1,
                ),
                AccountRecord::inline(
                    Device::Device(DEV_B.to_owned()),
                    "tasks.ledger_vault",
                    "files:https://hq.example/a/missing",
                    "desk-a.1",
                    100,
                    1,
                ),
                AccountRecord::inline(
                    Device::Device(DEV_B.to_owned()),
                    "bots.provider_credential_source.openai:https://api.example.test",
                    "own",
                    "desk-a.1",
                    100,
                    1,
                ),
            ],
            bound_devices: BTreeMap::new(),
        };
        mark_unresolved_remote_with_catalog(&mut local, &replica, &StubCatalog);
        assert!(!local
            .untranslated_remote_keys
            .contains("notes.active_vault"));
        assert!(local
            .untranslated_remote_keys
            .contains("tasks.ledger_vault"));
        assert!(
            !local
                .untranslated_remote_keys
                .contains("bots.provider_credential_source.openai:https://api.example.test"),
            "valid 'own' credential choice for an existing provider must resolve"
        );
    }

    #[test]
    fn replica_files_references_lists_drives_from_open_files_head_readonly() {
        let hub = Hub::new();
        let (src, rep) = hub.source("alpha", "ana", "desk.1");
        let mut head = serde_json::Map::new();
        head.insert("id".into(), Value::String("alpha".into()));
        head.insert("domain".into(), Value::String("alpha".into()));
        head.insert(
            "drives".into(),
            json!([
                {"name": "notes", "root_id": "root-1"},
                {"name": "archive", "root_id": "root-2"}
            ]),
        );
        hub.put("files_head", head);
        rep.subscribe(keeper_ports::Unit::of("domain", "alpha"))
            .expect("sub domain");
        rep.sync_now();

        let refs = replica_files_references(&[("https://hq.example", &src)])
            .expect("replica_files_references succeeds");
        assert_eq!(
            refs,
            vec![
                FilesRef::new("https://hq.example", "alpha", "archive"),
                FilesRef::new("https://hq.example", "alpha", "notes"),
            ]
        );
    }
}
