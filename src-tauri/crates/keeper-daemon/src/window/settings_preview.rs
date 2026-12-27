//! Story S2: opt-in `settings_owner` pull & `settings_devices` binding plus
//! live in-process account settings preview over already-open `StateStore` and
//! `Replica` handles (`window.call` only — never exposed on `wire.sock`).
//!
//! **Hard invariant:** ZERO `settings_values` rows are applied to `wire/state.db`
//! or `keeper.db` in S2, `keeperd` NEVER opens `keeper.db`, and
//! [`preview_live`] NEVER copies files, NEVER calls `preview::inspect_*_readonly`,
//! NEVER subscribes units, and NEVER creates `settings-device-id`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use keeper_accounts_api::DomainKind;
use keeper_core::org_account::settings_sync::{self, Catalog, ProviderRef};
use keeper_daemon_api::DaemonMode;
use keeper_files_api::roles::FilesRef;
use keeper_hq_client::default_agent::KEEPER_VERSION;
use keeper_hq_client::Hq;
use keeper_ports::Unit;
use keeper_settings::device::{self, ThisDevice};
use keeper_settings::live_preview::{
    arrivals_rows, arrivals_undecided, inspect_open_replica, mark_unresolved_remote_with_catalog,
    render_arrivals, replica_files_references, translate_local_with_catalog, without_arrivals,
    AccountSettingsPreviewAnswer, OptInAnswer, OptInBindStatus,
};
use keeper_settings::policy::{
    compute_store_divergences, diff_snapshot, AccountState, FirstSyncPolicy, LocalSnapshot,
    RedactionMode, ReplicaSnapshot,
};
use keeper_settings::records::VALUES;
use keeper_settings::{identity, moved, Translate};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::arrivals_here::{
    self, ArrivalsHere, Kept, Place, Settled, WAITS_FOR_ACCOUNT, WAITS_FOR_SIGN_IN,
};
use crate::daemon_hq::{
    arrivals_subject_for, consent_matches_pairing, expected_subject_for_pairing,
    AccountPrincipalState, SubjectReader,
};
use crate::state::{locked_sentence, may_work_now, StateStore};

/// Resolves the current [`AccountPrincipalState`] from `subject_reader` (or
/// `NoAccountConfigured` when no reader is wired).
fn read_current_principal(
    subject_reader: Option<&SubjectReader>,
) -> Result<AccountPrincipalState, ()> {
    match subject_reader {
        Some(reader) => reader(),
        None => Ok(AccountPrincipalState::NoAccountConfigured),
    }
}

/// Returns `Ok(true)` ONLY when `wire/state.db` explicitly records opt-in
/// (`"1"`) AND the stored consenting subject hash matches the required subject
/// for `(principal, hq.pairing_ownership())` (Round 9, P0 #1):
/// - `SignedIn(cur)` requires `VerifiedOidc { cur }` AND `stored == Some(cur)`.
/// - `NoAccountConfigured` requires `Manual { server, actor_id }` with
///   `stored == Some(preview_manual_subject_hash(server, actor_id))`, or
///   `Unpaired` with `stored == None`.
/// - `UnverifiedOidc` and `VerifiedOidc` are NEVER accepted under
///   `NoAccountConfigured`, and `SignedOut` never matches.
fn effective_opt_in_for_hq(
    hq: &Hq,
    store: &StateStore,
    subject_reader: Option<&SubjectReader>,
) -> Result<bool, String> {
    let opted_in = store
        .try_account_settings_preview_opt_in_raw()
        .map_err(|error| error.to_string())?
        .as_deref()
        == Some("1");
    if !opted_in {
        return Ok(false);
    }
    let stored_subject = store
        .try_account_settings_preview_subject()
        .map_err(|error| error.to_string())?;
    let Ok(principal) = read_current_principal(subject_reader) else {
        return Ok(false);
    };
    Ok(consent_matches_pairing(
        stored_subject.as_deref(),
        &principal,
        &hq.pairing_ownership(),
    ))
}

/// Arguments to `window.call("account_settings_preview_opt_in")`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OptInAsk {
    pub enabled: bool,
    /// Optional 64-hex-character SHA-256 machine fingerprint from the window's
    /// signed-in account so reinstall adoption matches `settings_devices.machine`.
    #[serde(default)]
    pub machine: Option<String>,
    /// Optional 64-hex-character SHA-256 hash identifying the consenting OIDC
    /// principal `(iss, sub)` so consent can never carry over to another person
    /// across a crash or failed cleanup.
    #[serde(default)]
    pub subject: Option<String>,
}

/// Non-secret model provider reference sent by the window so `keeperd` can
/// check remote catalog resolution using `keeper-core`'s exact rules.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LiveCatalogProvider {
    pub id: String,
    pub kind: String,
    pub base_url: String,
}

/// Non-secret catalog summary from the window (`keeper.db` providers + held
/// drive references + account trusted origins; zero secrets).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LiveCatalogInputs {
    #[serde(default)]
    pub providers: Vec<LiveCatalogProvider>,
    #[serde(default)]
    pub files_drives: Option<Vec<String>>,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub trusted_origins: Vec<String>,
    #[serde(default)]
    pub forge_origins: Vec<(String, String)>,
}

impl LiveCatalogInputs {
    fn to_catalog(&self) -> Catalog {
        let providers = self
            .providers
            .iter()
            .map(|p| (p.id.clone(), ProviderRef::new(&p.kind, &p.base_url)))
            .collect();
        let files_drives = self.files_drives.as_ref().map(|refs| {
            refs.iter()
                .filter_map(|raw| FilesRef::parse(raw))
                .collect::<Vec<_>>()
        });
        Catalog {
            drives: Vec::new(),
            drives_known: true,
            providers,
            account_id: self.account_id.clone(),
            trusted_origins: self.trusted_origins.clone(),
            forge_origins: self.forge_origins.clone(),
            files_drives,
        }
    }
}

/// Window-collected local inputs from its already-open `keeper.db`, live
/// `keeper_core::config::overrides()`, and live `RecordCatalog`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LiveLocalInputs {
    #[serde(default)]
    pub keeper_settings: BTreeMap<String, String>,
    #[serde(default)]
    pub pending_changed: BTreeSet<String>,
    #[serde(default)]
    pub synced_base: BTreeMap<String, String>,
    #[serde(default)]
    pub file_layer_pins: BTreeMap<String, String>,
    #[serde(default)]
    pub file_layers_inspected: bool,
    #[serde(default)]
    pub catalog_translated: bool,
    #[serde(default)]
    pub untranslated_local_keys: BTreeSet<String>,
    #[serde(default)]
    pub catalog: Option<LiveCatalogInputs>,
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub moved: bool,
    #[serde(default)]
    pub restored: bool,
}

/// Arguments to `window.call("account_settings_preview")`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AccountSettingsPreviewAsk {
    #[serde(default)]
    pub local: LiveLocalInputs,
    #[serde(default)]
    pub policy: FirstSyncPolicy,
    #[serde(default)]
    pub redaction: RedactionMode,
}

/// Validates and normalizes an optional 64-char hex machine fingerprint.
pub fn validate_machine_fingerprint(raw: Option<&str>) -> Result<Option<String>, String> {
    validate_sha256_hex(raw, "machine fingerprint")
}

/// Validates and normalizes an optional 64-char hex consenting subject hash.
pub fn validate_subject_hash(raw: Option<&str>) -> Result<Option<String>, String> {
    validate_sha256_hex(raw, "subject hash")
}

fn validate_sha256_hex(raw: Option<&str>, label: &str) -> Result<Option<String>, String> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() != 64 || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("{label} must be 64 hexadecimal characters"));
    }
    Ok(Some(trimmed.to_ascii_lowercase()))
}

/// Reads `settings-device-id` strictly read-only without following symlinks
/// (atomic `openat(O_NOFOLLOW)` + `fstat` on Unix; never creating files).
fn read_device_id_nofollow(data_dir: &Path) -> Result<Option<String>, String> {
    identity::read_device_id_nofollow(data_dir).map_err(|error| error.to_string())
}

/// Collects replica-listed `keeper-files` drive references across all open
/// domains on `hq` strictly read-only from `files_head`, matching embedded
/// `files_drives::references_in()` with ZERO `Files::new`, ZERO local DB opens,
/// and ZERO `left`-marker side effects.
fn open_files_references(hq: &Hq) -> Option<Vec<FilesRef>> {
    let names: Vec<String> = hq
        .domains()
        .borrow()
        .domains
        .iter()
        .map(|entry| entry.name.clone())
        .collect();
    let mut links = Vec::with_capacity(names.len());
    for domain in &names {
        let link = hq.domain_link(domain).or_else(|| hq.domain_here(domain))?;
        links.push(link);
    }
    let pairs: Vec<(&str, &keeper_ports::Source)> = links
        .iter()
        .map(|link| (link.server.as_str(), &link.source))
        .collect();
    replica_files_references(&pairs)
}

/// Finds this account's personal domain name from `hq`'s latest discovery.
fn personal_domain(hq: &Hq) -> Option<String> {
    hq.domains()
        .borrow()
        .domains
        .iter()
        .find(|entry| entry.kind == DomainKind::Personal)
        .map(|entry| entry.name.clone())
}

/// The personal domain as this device has it open.
fn personal_link(hq: &Hq) -> Option<keeper_hq_client::DomainLink> {
    personal_domain(hq).and_then(|d| hq.domain_link(&d).or_else(|| hq.domain_here(&d)))
}

/// Who is signed in here and has this pairing, as [`arrivals_here`] names them.
fn arrivals_subject(hq: &Hq, subject_reader: Option<&SubjectReader>) -> Option<String> {
    let principal = read_current_principal(subject_reader).ok()?;
    arrivals_subject_for(&principal, &hq.pairing_ownership())
}

/// This device's list of drives, brought up to date ([`arrivals_here::settle`]). Runs
/// before anything binds this device or releases `settings_owner`: both would change
/// what the one look at the past goes by.
fn settle_arrivals(
    hq: &Hq,
    store: &StateStore,
    subject_reader: Option<&SubjectReader>,
) -> Result<Settled, String> {
    let link = personal_link(hq);
    arrivals_here::settle(
        store.arrivals_here()?,
        link.as_ref()
            .map(|link| (&link.source, link.server.as_str())),
        arrivals_subject(hq, subject_reader).as_deref(),
        |list| {
            store
                .set_arrivals_here(list)
                .map_err(|error| error.to_string())
        },
    )
}

/// This device's list of drives as whoever is signed in here has it; empty for anybody
/// else. Changes nothing.
///
/// # Errors
///
/// A sentence: `wire/state.db` was not read.
pub fn arrivals_list(
    hq: &Hq,
    store: &StateStore,
    subject_reader: Option<&SubjectReader>,
) -> Result<ArrivalsHere, String> {
    let subject = arrivals_subject(hq, subject_reader);
    Ok(match store.arrivals_here()? {
        Kept::List(list) if list.is_of(subject.as_deref()) => list,
        _ => ArrivalsHere::default(),
    })
}

/// Whether nobody is signed in to the account of this device. Its list waits then.
#[must_use]
pub fn signed_out(subject_reader: Option<&SubjectReader>) -> bool {
    read_current_principal(subject_reader) == Ok(AccountPrincipalState::SignedOut)
}

/// The list to show in Settings and in the preview, and why none of it runs, where that is
/// so: whoever is signed in sees their own. While nobody is, and while the server has not
/// said yet whose an older keeper's pairing is, what waits is shown as waiting. `None`
/// while it is not known yet what this device did until now.
///
/// # Errors
///
/// A sentence: `wire/state.db` was not read.
#[allow(clippy::type_complexity)]
pub fn arrivals_list_to_show(
    hq: &Hq,
    store: &StateStore,
    subject_reader: Option<&SubjectReader>,
) -> Result<Option<(ArrivalsHere, Option<&'static str>)>, String> {
    let Kept::List(list) = store.arrivals_here()? else {
        // Without a server there is no account that could still say anything.
        let nothing = hq.pairing_ownership() == keeper_hq_client::PairingOwnership::Unpaired;
        return Ok(nothing.then(|| (ArrivalsHere::default(), None)));
    };
    if signed_out(subject_reader) {
        return Ok(Some((list, Some(WAITS_FOR_SIGN_IN))));
    }
    let unverified = hq.pairing_ownership() == keeper_hq_client::PairingOwnership::UnverifiedOidc;
    if unverified && list.subject.is_none() && list.any_on() {
        return Ok(Some((list, Some(WAITS_FOR_ACCOUNT))));
    }
    Ok(Some((arrivals_list(hq, store, subject_reader)?, None)))
}

/// Whether the switch can be turned here: somebody is signed in, and this device's
/// pairing is known to be theirs.
#[must_use]
pub fn arrivals_can_be_asked(hq: &Hq, subject_reader: Option<&SubjectReader>) -> bool {
    arrivals_subject(hq, subject_reader).is_some()
}

/// The person turns a drive on or off on this device, `device` in their records, and
/// `say` writes its record. Turned on, the list comes first: a record without it would take
/// the drive from another device while this one leaves it alone; one that is refused turns
/// nothing on here. Turned off, the record does: without the list the person's records may
/// go before it is written, and their account would name this device for good.
///
/// # Errors
///
/// A sentence: nobody certain is signed in, the list was not kept, or what `say` was told.
pub fn keep_arrivals_word(
    hq: &Hq,
    store: &StateStore,
    subject_reader: Option<&SubjectReader>,
    device: &str,
    reference: &str,
    on: bool,
    say: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    if !on {
        say()?;
        return turn(hq, store, subject_reader, |list, subject, actor| {
            list.after(subject, actor, reference, None)
        });
    }
    let before = store.arrivals_here()?;
    turn(hq, store, subject_reader, |list, subject, actor| {
        ArrivalsHere {
            device: device.to_owned(),
            ..list.after(subject, actor, reference, Some(Place::On))
        }
    })?;
    say().inspect_err(|_| {
        if let Kept::List(before) = before {
            if let Err(error) = store.set_arrivals_here(&before) {
                tracing::warn!(target: "keeper::daemon", %error, "a drive whose record was refused stays on this device's list");
            }
        }
    })
}

/// The person turned a drive on or off on this device, which has no record among theirs:
/// their account is asked for the records, and the drive waits for them.
///
/// # Errors
///
/// A sentence: nobody certain is signed in, the list was not kept, or the records could
/// not be asked for.
#[allow(clippy::too_many_arguments)]
pub fn ask_for_arrivals(
    hq: &Hq,
    store: &StateStore,
    data_dir: &Path,
    subject_reader: Option<&SubjectReader>,
    reference: &str,
    on: bool,
    machine: Option<String>,
    now_ms: i64,
) -> Result<(), String> {
    // What an older keeper did here is written down before the switch adds to it.
    let _ = settle_arrivals(hq, store, subject_reader)?;
    // On a device paired by a code the record is the pairing's: the fingerprint is made
    // with the account's sign-in, which may be another person's.
    let by_code = matches!(
        hq.pairing_ownership(),
        keeper_hq_client::PairingOwnership::Manual { .. }
    );
    let machine = machine.filter(|_| !by_code);
    turn(hq, store, subject_reader, |list, subject, actor| {
        let list = list.asking(subject, actor, reference, on);
        ArrivalsHere {
            machine: machine.or(list.machine.clone()),
            ..list
        }
    })?;
    hold_or_release(hq, store, data_dir, subject_reader, true, now_ms).map(drop)
}

fn turn(
    hq: &Hq,
    store: &StateStore,
    subject_reader: Option<&SubjectReader>,
    change: impl FnOnce(ArrivalsHere, &str, &str) -> ArrivalsHere,
) -> Result<(), String> {
    let (Some(subject), Some(link)) = (arrivals_subject(hq, subject_reader), personal_link(hq))
    else {
        return Err(super::arrivals::NOT_KNOWN.to_owned());
    };
    let Kept::List(list) = store.arrivals_here()? else {
        // The records of before are on their way, and a list now would pass them over.
        return Err(super::arrivals::NOT_KNOWN.to_owned());
    };
    store
        .set_arrivals_here(&change(list, &subject, &link.source.actor))
        .map_err(|error| error.to_string())
}

/// Without the preview, `settings_owner` is here for what arrives alone: held where some
/// drive on this device's list needs the person's records, released everywhere else. A
/// drive that waited for them gets its record. `nudge` has the rows pulled at once when
/// they had to be asked for. `false` where nothing could be decided yet: what an older
/// keeper left is neither used nor released.
fn hold_or_release(
    hq: &Hq,
    store: &StateStore,
    data_dir: &Path,
    subject_reader: Option<&SubjectReader>,
    nudge: bool,
    now_ms: i64,
) -> Result<bool, String> {
    match settle_arrivals(hq, store, subject_reader)? {
        Settled::Drives(list) => {
            let Some(link) = personal_domain(hq).and_then(|d| hq.domain_link(&d)) else {
                return Ok(false);
            };
            if arrivals_here::hold_records(&link.source)? {
                if nudge {
                    link.source.replica.sync_now();
                }
                return Ok(true);
            }
            fulfil_arrivals(store, data_dir, &list, &link.source, now_ms)?;
        }
        Settled::Nothing => unsubscribe_settings_owner(hq)?,
        Settled::NotYet => return Ok(false),
    }
    Ok(true)
}

/// This device's id among the person's, by their records as they lie here.
fn bound_here(source: &keeper_ports::Source) -> Result<Option<String>, String> {
    let rows = device::devices(source.replica.as_ref(), &source.actor)
        .map_err(|error| error.to_string())?;
    let mine = rows.into_iter().find(|row| row.client_id == source.client);
    Ok(mine.map(|row| row.device_id))
}

/// Writes this device's record for the drives that waited for the person's records
/// ([`arrivals_here::fulfil`]).
fn fulfil_arrivals(
    store: &StateStore,
    data_dir: &Path,
    list: &ArrivalsHere,
    source: &keeper_ports::Source,
    now_ms: i64,
) -> Result<(), String> {
    if !list.any_asked() {
        return Ok(());
    }
    let this = this_device(data_dir, list.machine.clone())?;
    match arrivals_here::fulfil(list, source, &this, now_ms)? {
        Some(after) => store
            .set_arrivals_here(&after)
            .map_err(|error| error.to_string()),
        None => Ok(()),
    }
}

/// This device as its record among the person's names it.
fn this_device(data_dir: &Path, machine: Option<String>) -> Result<ThisDevice, String> {
    let host_name = crate::daemon_hq::device_hosts(data_dir).name;
    Ok(ThisDevice {
        device_id: identity::device_id(data_dir).map_err(|error| error.to_string())?,
        name: if host_name.trim().is_empty() {
            "keeper".to_owned()
        } else {
            host_name
        },
        class: "desktop".to_owned(),
        platform: std::env::consts::OS.to_owned(),
        version: KEEPER_VERSION.to_owned(),
        machine,
    })
}

/// Releases any explicit `settings_owner` subscription on this device's open
/// personal domain replica so opting out stops pulling `settings_values` and
/// `settings_devices` (including across restarts).
fn unsubscribe_settings_owner(hq: &Hq) -> Result<(), String> {
    let Some(link) =
        personal_domain(hq).and_then(|d| hq.domain_link(&d).or_else(|| hq.domain_here(&d)))
    else {
        return Ok(());
    };
    link.source
        .replica
        .unsubscribe(Unit::of("settings_owner", &link.source.actor))
        .map_err(|error| error.to_string())
}

/// Returns this device's verified bound `device_id` in `settings_devices` for
/// the window (used by `transcribe_arrivals` in daemon mode so fresh installs
/// without `keeper.db`'s `account.<id>.device_id` work seamlessly).
///
/// When `settings_owner` is granted on the personal domain replica, answers
/// directly from live `settings_devices` (never returning a stale adopted-away
/// ID). When not yet synced, falls back to `wire/state.db`'s cached bound ID
/// only while opted in. A device that transcribes some drive by itself is known without
/// the preview too, by its own list. Fails closed if [`may_work_now`] is `false`.
pub fn bound_device_id(
    hq: &Hq,
    store: &StateStore,
    data_dir: &Path,
    subject_reader: Option<&SubjectReader>,
) -> Result<Option<String>, String> {
    if !may_work_now(data_dir) {
        return Err(locked_sentence().to_owned());
    }
    let opted_in = effective_opt_in_for_hq(hq, store, subject_reader)?;
    let list = arrivals_list(hq, store, subject_reader)?;
    if !opted_in && !list.any_on() {
        return Ok(None);
    }
    if let Some(link) =
        personal_domain(hq).and_then(|d| hq.domain_link(&d).or_else(|| hq.domain_here(&d)))
    {
        let granted = link
            .source
            .replica
            .granted(VALUES, "settings_owner")
            .map_err(|error| error.to_string())?;
        if granted.iter().any(|owner| owner == &link.source.actor) {
            let live = device::devices(link.source.replica.as_ref(), &link.source.actor)
                .map_err(|error| error.to_string())?
                .into_iter()
                .find(|row| row.client_id == link.source.client)
                .map(|row| row.device_id);
            return Ok(live);
        }
    }
    if !opted_in {
        return Ok(Some(list.device));
    }
    store
        .try_account_settings_bound_device_id()
        .map_err(|error| error.to_string())
}

/// Runs one opt-in subscribe + `settings_devices` bind attempt over `hq` and
/// `store` (writes ZERO `settings_values` rows and NEVER opens `keeper.db`).
///
/// Fails closed if [`may_work_now`] is `false`. Does nothing if not opted in.
/// Callers must hold `WindowHost::opt_in_gate` so opt-in, opt-out, and
/// background follower binding never interleave.
pub fn try_opt_in_bind(
    hq: &Hq,
    store: &StateStore,
    data_dir: &Path,
    now_ms: i64,
    nudge_sync: bool,
    subject_reader: Option<&SubjectReader>,
) -> Result<OptInBindStatus, String> {
    if !may_work_now(data_dir) {
        return Err(locked_sentence().to_owned());
    }
    if !effective_opt_in_for_hq(hq, store, subject_reader)? {
        return Ok(OptInBindStatus::NotOptedIn);
    }
    let Some(domain) = personal_domain(hq) else {
        return Ok(OptInBindStatus::WaitingForPersonalDomain);
    };
    let Some(link) = hq.domain_link(&domain) else {
        return Ok(OptInBindStatus::WaitingForPersonalDomain);
    };
    let source = link.source;
    // Before this device is bound: a record it takes over is not what it did until now.
    let settled = settle_arrivals(hq, store, subject_reader)?;
    // Validate identity path (no symlink) before subscribing or binding.
    let _ = read_device_id_nofollow(data_dir)?;
    source
        .replica
        .subscribe(Unit::of("settings_owner", &source.actor))
        .map_err(|error| error.to_string())?;
    if settled == Settled::NotYet {
        // The records an older keeper asked for are on their way: what it did here is read
        // from them before this device is bound anew.
        if nudge_sync {
            source.replica.sync_now();
        }
        return Ok(OptInBindStatus::WaitingForGrant { domain });
    }
    let granted = source
        .replica
        .granted(VALUES, "settings_owner")
        .map_err(|error| error.to_string())?;
    if !granted.iter().any(|owner| owner == &source.actor) {
        if nudge_sync {
            source.replica.sync_now();
        }
        return Ok(OptInBindStatus::WaitingForGrant { domain });
    }
    let machine = store
        .try_account_settings_preview_machine()
        .map_err(|error| error.to_string())?;
    let this = this_device(data_dir, machine)?;

    // Fingerprint preservation is decided inside `moved::link_preserving_machine`
    // from the exact same `devices()` row snapshot used for the binding write.
    match moved::link_preserving_machine(source.clone(), &this, now_ms)
        .map_err(|error| error.to_string())?
    {
        None => {
            if nudge_sync {
                source.replica.sync_now();
            }
            Ok(OptInBindStatus::WaitingForGrant { domain })
        }
        Some((_, bound)) => {
            if let Err(error) = store.set_account_settings_bound_device_id(&bound.device_id) {
                tracing::warn!(
                    target: "keeper::daemon",
                    %error,
                    "settings preview: bound device id could not be cached in wire/state.db"
                );
            }
            if let Settled::Drives(list) = settled {
                fulfil_arrivals(store, data_dir, &list, &source, now_ms)?;
            }
            Ok(OptInBindStatus::Bound {
                domain,
                device_id: bound.device_id,
                client_id: source.client,
                adopted_from: bound.adopted_from,
                created: bound.created,
            })
        }
    }
}

/// Handles `window.call("account_settings_preview_opt_in")`: persists opt-in in
/// `wire/state.db` and, if enabled, immediately runs one opt-in subscribe/bind
/// step (never applying `settings_values`); if disabled, releases the explicit
/// `settings_owner` subscription on the personal domain replica.
///
/// Callers must hold `WindowHost::opt_in_gate`.
pub fn set_opt_in(
    hq: &Hq,
    store: &StateStore,
    data_dir: &Path,
    ask: OptInAsk,
    now_ms: i64,
    subject_reader: Option<&SubjectReader>,
) -> Result<OptInAnswer, String> {
    if !may_work_now(data_dir) {
        return Err(locked_sentence().to_owned());
    }
    let machine = validate_machine_fingerprint(ask.machine.as_deref())?;
    let subject = validate_subject_hash(ask.subject.as_deref())?;
    let effective_subject = if ask.enabled {
        // Validate identity path (no symlink) before persisting opt-in.
        let _ = read_device_id_nofollow(data_dir)?;
        // Enforce strict principal binding AND active pairing ownership before
        // persisting opt-in (Round 9, P0 #1):
        // - `SignedIn(cur)` requires caller `subject == Some(cur)` AND either
        //   `VerifiedOidc { cur }` or `Unpaired` (with no personal domain open).
        // - `NoAccountConfigured` requires caller `subject == None` AND either
        //   `Manual { server, actor_id }` (binding consent to
        //   `preview_manual_subject_hash(server, actor_id)`) or `Unpaired`.
        //   Legacy `UnverifiedOidc` and `VerifiedOidc` pairings are ALWAYS
        //   refused under `NoAccountConfigured`.
        // - `SignedOut` is always refused.
        let verified_principal = match subject_reader {
            Some(reader) => match reader() {
                Ok(AccountPrincipalState::NoAccountConfigured) => {
                    if subject.is_some() {
                        return Err(
                            "signed-in account changed before settings preview opt-in completed; try again"
                                .to_owned(),
                        );
                    }
                    AccountPrincipalState::NoAccountConfigured
                }
                Ok(AccountPrincipalState::SignedOut) => {
                    return Err(
                        "Sign in to your account before enabling account settings preview."
                            .to_owned(),
                    );
                }
                Ok(AccountPrincipalState::SignedIn(cur)) => {
                    if subject.as_deref() != Some(cur.as_str()) {
                        return Err(
                            "signed-in account changed before settings preview opt-in completed; try again"
                                .to_owned(),
                        );
                    }
                    AccountPrincipalState::SignedIn(cur)
                }
                Err(()) => {
                    return Err(
                        "could not verify the signed-in account before enabling settings preview"
                            .to_owned(),
                    );
                }
            },
            None => {
                if subject.is_some() {
                    return Err(
                        "could not verify the signed-in account before enabling settings preview"
                            .to_owned(),
                    );
                }
                AccountPrincipalState::NoAccountConfigured
            }
        };
        let ownership = hq.pairing_ownership();
        match &verified_principal {
            AccountPrincipalState::NoAccountConfigured => {
                match expected_subject_for_pairing(&verified_principal, &ownership) {
                    Some(bound_subject) => bound_subject,
                    None => {
                        return Err(
                            "this device's agents server is paired to an account; forget this server or sign in before enabling settings preview"
                                .to_owned(),
                        );
                    }
                }
            }
            AccountPrincipalState::SignedIn(cur) => match &ownership {
                keeper_hq_client::PairingOwnership::VerifiedOidc { subject_hash }
                    if subject_hash == cur =>
                {
                    Some(cur.clone())
                }
                keeper_hq_client::PairingOwnership::Unpaired if personal_domain(hq).is_none() => {
                    Some(cur.clone())
                }
                _ => {
                    return Err(
                        "this device's agents server is not signed in as the current account yet; wait for sign-in to finish and try again"
                            .to_owned(),
                    );
                }
            },
            AccountPrincipalState::SignedOut => {
                return Err(
                    "Sign in to your account before enabling account settings preview.".to_owned(),
                );
            }
        }
    } else {
        None
    };
    store
        .set_account_settings_preview_opt_in_for_subject(
            ask.enabled,
            machine.as_deref(),
            effective_subject.as_deref(),
        )
        .map_err(|error| error.to_string())?;
    if !ask.enabled {
        hold_or_release(hq, store, data_dir, subject_reader, true, now_ms)?;
        // Never return a cached or disqualified binding on opt-out (P0 #2).
        return Ok(OptInAnswer {
            opted_in: false,
            bound_device_id: None,
            status: OptInBindStatus::NotOptedIn,
        });
    }
    let status = try_opt_in_bind(hq, store, data_dir, now_ms, true, subject_reader)?;
    let bound_device_id = match &status {
        OptInBindStatus::Bound { device_id, .. } => Some(device_id.clone()),
        _ => store
            .try_account_settings_bound_device_id()
            .map_err(|error| error.to_string())?,
    };
    Ok(OptInAnswer {
        opted_in: true,
        bound_device_id,
        status,
    })
}

/// Clears per-account Story S2 preview state (`opt_in`, `machine`, and
/// `bound_device_id`) in `wire/state.db` and releases `settings_owner` when an
/// account is forgotten or replaced so the next person starts unopted with no
/// stale binding or subject-derived fingerprint.
///
/// `signed_out`: the person only signed out, so the drives this device transcribes stay
/// on its list for when they come back; otherwise it is emptied.
///
/// Callers must hold `WindowHost::opt_in_gate`.
pub fn forget_preview_state(
    hq: &Hq,
    store: &StateStore,
    data_dir: &Path,
    signed_out: bool,
) -> Result<(), String> {
    if !may_work_now(data_dir) {
        return Err(locked_sentence().to_owned());
    }
    let mut release = true;
    if signed_out {
        // An older keeper's records are looked at before they go, and stay while they are
        // on their way; nobody stays signed in because they could not be read.
        match settle_arrivals(hq, store, None) {
            Ok(settled) => release = settled != Settled::NotYet,
            Err(error) => {
                tracing::warn!(target: "keeper::daemon", %error, "which drives were transcribed here is not known at the sign-out");
            }
        }
    } else {
        store
            .set_arrivals_here(&ArrivalsHere::default())
            .map_err(|error| error.to_string())?;
    }
    store
        .clear_account_settings_preview_state()
        .map_err(|error| error.to_string())?;
    if release {
        unsubscribe_settings_owner(hq)?;
    }
    Ok(())
}

/// Arguments to `window.call("account_settings_preview_forget")`. Without any the
/// account is forgotten on this device.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ForgetAsk {
    /// The person signed out and may come back.
    #[serde(default)]
    pub signed_out: bool,
    /// Who has just signed in, as a subject hash: what they said themselves stays, and
    /// only somebody else's consent goes. `keeperd` reads whose it is; the window does
    /// not open its store.
    #[serde(default)]
    pub unless: Option<String>,
}

/// Whether the consent kept here is somebody else's than `subject`'s.
///
/// # Errors
///
/// A sentence: `wire/state.db` was not read.
pub fn consent_of_another(store: &StateStore, subject: &str) -> Result<bool, String> {
    let sentence = |error: crate::state::StateError| error.to_string();
    Ok(
        match store
            .try_account_settings_preview_subject()
            .map_err(sentence)?
        {
            Some(saved) => saved != subject,
            None => {
                store
                    .try_account_settings_preview_opt_in_raw()
                    .map_err(sentence)?
                    .as_deref()
                    == Some("1")
            }
        },
    )
}

/// Handles `window.call("account_settings_preview")`: reads strictly from
/// already-open `store` (`wire/state.db`) and `hq` (`Replica`) handles with
/// ZERO file copies, ZERO mutations, ZERO `keeper.db` opens, and ZERO
/// `settings_values` applications.
pub fn preview_live(
    hq: &Hq,
    store: &StateStore,
    data_dir: &Path,
    ask: AccountSettingsPreviewAsk,
    subject_reader: Option<&SubjectReader>,
) -> Result<AccountSettingsPreviewAnswer, String> {
    if !may_work_now(data_dir) {
        return Err(locked_sentence().to_owned());
    }

    // Capture a consistent epoch + principal snapshot BEFORE inspecting local
    // or replica state so any concurrent sign-out, forget, lock, or pairing
    // replacement mid-preview discards stale results (Round 9, P0 #2).
    let epoch_before = (
        crate::state::preview_consent_generation(),
        keeper_keyed::generation(),
        hq.pairing_generation(),
    );
    let principal_before = read_current_principal(subject_reader);
    let opted_in = effective_opt_in_for_hq(hq, store, subject_reader)?;
    let cached_bound_id = if opted_in {
        store
            .try_account_settings_bound_device_id()
            .map_err(|error| error.to_string())?
    } else {
        None
    };

    let daemon_agents_migrated = store.migrated_agents().map_err(|error| error.to_string())?
        || store.daemon_mode() == DaemonMode::Daemon;
    let mut daemon_settings = BTreeMap::new();
    for (key, value) in store.agent_settings() {
        if let Some(value) = value {
            daemon_settings.insert(key.to_owned(), value);
        }
    }
    if let Some(mode) = store
        .get("daemon.mode")
        .map_err(|error| error.to_string())?
    {
        daemon_settings.insert("daemon.mode".to_owned(), mode);
    }

    let mut file_layer_pins = ask.local.file_layer_pins;
    if ask.local.file_layers_inspected {
        // Fill in any daemon-known file/drive layer overrides not already
        // shadowed by a higher tier reported by the window.
        for (key, source) in keeper_core::config::overrides() {
            file_layer_pins
                .entry(key)
                .or_insert_with(|| source.tier.label().to_owned());
        }
    }

    // Always validate and read `settings-device-id` atomically without
    // following symlinks (NEVER call `identity::device_id`, which creates
    // `settings-device-id` on disk!).
    let read_only_file_id = read_device_id_nofollow(data_dir)?;

    // When effective consent is false (unopted, opted-out, or disqualified by
    // a subject mismatch / configured account), produce a strictly local-only
    // report: NEVER inspect the personal domain replica and NEVER expose a
    // previous person's account records, client ID, or bound device ID.
    let link = personal_link(hq);
    let (client_id, mut replica_snapshot) = if opted_in {
        match &link {
            Some(link) => {
                let client_id = Some(link.source.client.clone());
                let snap = inspect_open_replica(&link.source).map_err(|error| error.to_string())?;
                (client_id, snap)
            }
            None => (
                None,
                ReplicaSnapshot {
                    account_state: AccountState::UnknownNotSynced(
                        "no personal domain is open on this device yet".to_owned(),
                    ),
                    records: Vec::new(),
                    bound_devices: BTreeMap::new(),
                },
            ),
        }
    } else {
        (
            None,
            ReplicaSnapshot {
                account_state: AccountState::UnknownNotSynced(
                    "account settings preview is not enabled for the current account on this device"
                        .to_owned(),
                ),
                records: Vec::new(),
                bound_devices: BTreeMap::new(),
            },
        )
    };

    without_arrivals(&mut replica_snapshot);

    let bound_for_client = client_id.as_deref().and_then(|cid| {
        replica_snapshot
            .bound_devices
            .iter()
            .find_map(|(did, row_cid)| (row_cid == cid).then(|| did.clone()))
    });
    // Never trust unverified `ask.local.device_id` (such as a legacy
    // `account.<id>.device_id` row left across sign-out or crash): resolve the
    // preview device ID strictly from the active pairing's replica binding,
    // subject-verified `cached_bound_id`, or this install's neutral
    // `settings-device-id` file (Round 11, Finding #1).
    let _ = ask.local.device_id;
    let device_id = if !opted_in {
        read_only_file_id
    } else if matches!(replica_snapshot.account_state, AccountState::Synced) {
        bound_for_client
            .clone()
            .or_else(|| cached_bound_id.clone())
            .or(read_only_file_id)
    } else {
        cached_bound_id.clone().or(read_only_file_id)
    };

    let store_divergences = compute_store_divergences(&ask.local.keeper_settings, &daemon_settings);

    let mut local = LocalSnapshot {
        keeper_settings: ask.local.keeper_settings,
        daemon_settings,
        daemon_agents_migrated,
        pending_changed: ask.local.pending_changed,
        synced_base: ask.local.synced_base,
        file_layer_pins,
        file_layers_inspected: ask.local.file_layers_inspected,
        catalog_translated: ask.local.catalog_translated,
        untranslated_local_keys: ask.local.untranslated_local_keys,
        untranslated_remote_keys: BTreeSet::new(),
        device_id,
        client_id,
        moved: ask.local.moved,
        restored: ask.local.restored,
        store_divergences,
    };

    if let Some(catalog_inputs) = ask.local.catalog {
        let mut catalog = catalog_inputs.to_catalog();
        if !opted_in {
            // When effective consent is false, leave replica-backed drive
            // references unknown so local vault IDs never resolve through
            // another pairing's open `files_head` rows (Round 10, P0 #2).
            catalog.files_drives = None;
        } else if catalog.files_drives.is_none() {
            catalog.files_drives = open_files_references(hq);
        }
        let adapter = CoreCatalogTranslate(&catalog);
        if !local.catalog_translated {
            translate_local_with_catalog(&mut local, &adapter);
        }
        mark_unresolved_remote_with_catalog(&mut local, &replica_snapshot, &adapter);
    }

    let report = diff_snapshot(&local, &replica_snapshot, ask.policy, ask.redaction);
    let arrivals = match arrivals_list_to_show(hq, store, subject_reader)? {
        None => arrivals_undecided(),
        Some((list, waits)) => {
            let here = list.turned_on(waits);
            // Without the preview the person's records are here for these drives alone, and
            // only of these is anything said by them.
            let read = link
                .as_ref()
                .filter(|_| opted_in || (waits.is_none() && !here.is_empty()));
            let device = match read {
                Some(link) if !opted_in => bound_here(&link.source)?,
                _ => bound_for_client.clone(),
            };
            let drives = read
                .filter(|_| opted_in)
                .and_then(|link| replica_files_references(&[(link.server.as_str(), &link.source)]))
                .unwrap_or_default();
            let account = read
                .zip(device.as_deref())
                .map(|(link, device)| (&link.source, device));
            arrivals_rows(&here, &drives, account, opted_in).map_err(|error| error.to_string())?
        }
    };
    let table = format!(
        "{}{}",
        report.render_table(false),
        render_arrivals(&arrivals)
    );
    let bound_device_id = if !opted_in {
        None
    } else if matches!(replica_snapshot.account_state, AccountState::Synced) {
        bound_for_client
    } else {
        cached_bound_id
    };

    // Validate consistent lock, consent, pairing, and principal state BEFORE
    // publishing preview results; discard any stale snapshot (Round 9, P0 #2).
    if !may_work_now(data_dir) {
        return Err(locked_sentence().to_owned());
    }
    let epoch_after = (
        crate::state::preview_consent_generation(),
        keeper_keyed::generation(),
        hq.pairing_generation(),
    );
    let principal_after = read_current_principal(subject_reader);
    let opted_in_after = effective_opt_in_for_hq(hq, store, subject_reader)?;
    if epoch_after != epoch_before
        || principal_after != principal_before
        || opted_in_after != opted_in
    {
        return Err(
            "account or consent state changed while building settings preview; try again"
                .to_owned(),
        );
    }

    Ok(AccountSettingsPreviewAnswer {
        opted_in,
        bound_device_id,
        report,
        arrivals,
        table,
    })
}

/// Checks whether the personal domain replica still holds `settings_owner` and
/// binds `source.client` to `expected_device_id`. Used by [`follow_opt_in`] on
/// `hq_changes` so binding loss or reassignment never goes unnoticed.
fn live_binding_matches(
    hq: &Hq,
    domain: &str,
    expected_actor: &str,
    expected_client: &str,
    expected_device_id: &str,
) -> bool {
    let Some(link) = hq.domain_link(domain) else {
        return false;
    };
    if link.source.actor != expected_actor || link.source.client != expected_client {
        return false;
    }
    let Ok(granted) = link.source.replica.granted(VALUES, "settings_owner") else {
        return false;
    };
    if !granted.iter().any(|owner| owner == expected_actor) {
        return false;
    }
    device::devices(link.source.replica.as_ref(), expected_actor)
        .ok()
        .is_some_and(|rows| {
            rows.iter()
                .any(|row| row.client_id == expected_client && row.device_id == expected_device_id)
        })
}

/// Background follower spawned by `keeperd` when `Hq` is present: watches
/// domain changes, replica changes, and `wire/state.db` opt-in flips. Only
/// subscribes `settings_owner` and binds `settings_devices` while explicitly
/// opted in AND [`may_work_now`] is `true`, serialized under `opt_in_gate`
/// against [`set_opt_in`]. Applies ZERO `settings_values`.
pub async fn follow_opt_in(
    hq: Arc<Hq>,
    store: Arc<StateStore>,
    data_dir: PathBuf,
    opt_in_gate: Arc<tokio::sync::Mutex<()>>,
    subject_reader: Option<SubjectReader>,
    mut quit: watch::Receiver<bool>,
) {
    let mut domains = hq.domains();
    let mut hq_changes = hq.changes();
    let mut store_changes = store.changes();
    let mut nudged: Option<(String, String, String)> = None;
    let mut bound_ok: Option<(String, String, String, String)> = None;
    let mut unsubscribed_when_off: Option<(String, String, String)> = None;
    // The pairing whose records were asked for once, for what arrives.
    let mut asked_for_arrivals: Option<(String, String, String)> = None;

    loop {
        domains.borrow_and_update();
        hq_changes.borrow_and_update();
        store_changes.borrow_and_update();
        if *quit.borrow() {
            return;
        }

        let guard = Arc::clone(&opt_in_gate).lock_owned().await;
        let opt_in_decision = if !may_work_now(&data_dir) {
            None
        } else {
            match effective_opt_in_for_hq(&hq, &store, subject_reader.as_ref()) {
                Ok(allowed) => Some(allowed),
                Err(error) => {
                    tracing::warn!(
                        target: "keeper::daemon",
                        %error,
                        "settings preview: wire/state.db read failed in follower; staying idle"
                    );
                    None
                }
            }
        };
        if opt_in_decision.is_none() {
            nudged = None;
            bound_ok = None;
            unsubscribed_when_off = None;
            drop(guard);
        } else if opt_in_decision == Some(false) {
            nudged = None;
            bound_ok = None;
            // Ensure any personal domain that opened after opt-out (or whose
            // replica still reports `settings_owner` granted) releases its
            // explicit `settings_owner` subscription.
            let key = personal_domain(&hq).and_then(|d| {
                hq.domain_link(&d)
                    .or_else(|| hq.domain_here(&d))
                    .map(|link| (d, link.source.actor, link.source.client))
            });
            if let Some(cur_key) = key {
                let hq_step = Arc::clone(&hq);
                let store_step = Arc::clone(&store);
                let reader_step = subject_reader.clone();
                let dir_step = data_dir.clone();
                let now_ms = i64::try_from(keeper_runtime::system_now_ms()).unwrap_or(i64::MAX);
                let already_done = unsubscribed_when_off.as_ref() == Some(&cur_key);
                let nudge = asked_for_arrivals.replace(cur_key.clone()).as_ref() != Some(&cur_key);
                let result = tokio::task::spawn_blocking(move || {
                    let _held = guard;
                    let settled = settle_arrivals(&hq_step, &store_step, reader_step.as_ref())?;
                    if already_done && !matches!(settled, Settled::Drives(_)) {
                        let still_granted = personal_domain(&hq_step)
                            .and_then(|d| {
                                hq_step.domain_link(&d).or_else(|| hq_step.domain_here(&d))
                            })
                            .is_some_and(|link| {
                                link.source
                                    .replica
                                    .granted(VALUES, "settings_owner")
                                    .is_ok_and(|owners| {
                                        owners.iter().any(|owner| owner == &link.source.actor)
                                    })
                            });
                        if !still_granted {
                            return Ok(true);
                        }
                    }
                    hold_or_release(
                        &hq_step,
                        &store_step,
                        &dir_step,
                        reader_step.as_ref(),
                        nudge,
                        now_ms,
                    )
                })
                .await;
                match result {
                    Ok(Ok(done)) => unsubscribed_when_off = done.then_some(cur_key),
                    Ok(Err(error)) => {
                        unsubscribed_when_off = None;
                        tracing::warn!(
                            target: "keeper::daemon",
                            %error,
                            "settings preview: could not unsubscribe settings_owner while opted out"
                        );
                    }
                    Err(join) => {
                        unsubscribed_when_off = None;
                        tracing::warn!(
                            target: "keeper::daemon",
                            %join,
                            "settings preview: unsubscribe task aborted"
                        );
                    }
                }
            } else {
                drop(guard);
            }
        } else if let Some(domain) = personal_domain(&hq) {
            unsubscribed_when_off = None;
            let link_key = hq
                .domain_link(&domain)
                .map(|link| (domain.clone(), link.source.actor, link.source.client));
            if let Some(key) = link_key {
                let prev_bound = bound_ok.clone();
                let should_nudge_if_unbound = nudged.as_ref() != Some(&key);
                let hq_step = Arc::clone(&hq);
                let store_step = Arc::clone(&store);
                let dir_step = data_dir.clone();
                let key_step = key.clone();
                let reader_step = subject_reader.clone();
                let now_ms = i64::try_from(keeper_runtime::system_now_ms()).unwrap_or(i64::MAX);
                let result = tokio::task::spawn_blocking(move || {
                    let _held = guard;
                    // Verify existing binding on the blocking thread so zero
                    // synchronous SQLite queries run on the async executor.
                    let still_bound = prev_bound.as_ref().is_some_and(|(d, a, c, dev_id)| {
                        *d == key_step.0
                            && *a == key_step.1
                            && *c == key_step.2
                            && store_step.account_settings_bound_device_id().as_deref()
                                == Some(dev_id.as_str())
                            && live_binding_matches(&hq_step, d, a, c, dev_id)
                    });
                    if still_bound {
                        return Ok(None);
                    }
                    let should_nudge = should_nudge_if_unbound || prev_bound.is_some();
                    try_opt_in_bind(
                        &hq_step,
                        &store_step,
                        &dir_step,
                        now_ms,
                        should_nudge,
                        reader_step.as_ref(),
                    )
                    .map(Some)
                })
                .await;
                match result {
                    Ok(Ok(None)) => {}
                    Ok(Ok(Some(OptInBindStatus::WaitingForGrant { .. }))) => {
                        nudged = Some(key);
                        bound_ok = None;
                    }
                    Ok(Ok(Some(OptInBindStatus::Bound { device_id, .. }))) => {
                        nudged = Some(key.clone());
                        bound_ok = Some((key.0, key.1, key.2, device_id));
                    }
                    Ok(Ok(Some(
                        OptInBindStatus::NotOptedIn | OptInBindStatus::WaitingForPersonalDomain,
                    ))) => {
                        nudged = None;
                        bound_ok = None;
                    }
                    Ok(Err(error)) => {
                        bound_ok = None;
                        tracing::warn!(
                            target: "keeper::daemon",
                            %error,
                            "settings preview: opt-in bind step did not finish"
                        );
                    }
                    Err(join) => {
                        bound_ok = None;
                        tracing::warn!(
                            target: "keeper::daemon",
                            %join,
                            "settings preview: opt-in bind task aborted"
                        );
                    }
                }
            } else {
                nudged = None;
                bound_ok = None;
                drop(guard);
            }
        } else {
            nudged = None;
            bound_ok = None;
            unsubscribed_when_off = None;
            drop(guard);
        }

        tokio::select! {
            _ = quit.wait_for(|done| *done) => return,
            changed = domains.changed() => {
                if changed.is_err() {
                    return;
                }
                bound_ok = None;
                unsubscribed_when_off = None;
            }
            changed = hq_changes.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            changed = store_changes.changed() => {
                if changed.is_err() {
                    return;
                }
                bound_ok = None;
                unsubscribed_when_off = None;
                asked_for_arrivals = None;
            }
        }
    }
}

/// Prefix for sync drive credential source keys in the settings table.
const SYNC_CREDENTIAL: &str = "sync.credential_source.";

/// Prefix for bot provider credential source keys in the settings table.
const BOTS_CREDENTIAL: &str = "bots.provider_credential_source.";

/// [`Translate`] adapter over `keeper-core`'s [`Catalog`] used inside `keeperd`
/// for live local/remote catalog translation (identical to the window's
/// `account_settings::RecordCatalog`).
struct CoreCatalogTranslate<'a>(&'a Catalog);

impl Translate for CoreCatalogTranslate<'_> {
    fn record_value(&self, key: &str, stored: &str) -> Option<String> {
        if key.starts_with(SYNC_CREDENTIAL) || key.starts_with(BOTS_CREDENTIAL) {
            if stored.starts_with("account") {
                Some("account".to_owned())
            } else if matches!(stored, "own" | "none") {
                Some(stored.to_owned())
            } else {
                None
            }
        } else {
            settings_sync::to_portable(key, stored, self.0)
        }
    }

    fn stored_value(&self, key: &str, value: &str) -> Option<String> {
        settings_sync::from_portable(key, value, self.0)
    }

    fn record_key(&self, stored_key: &str) -> Option<String> {
        if let Some(profile_id) = stored_key.strip_prefix(SYNC_CREDENTIAL) {
            let reference = self.0.drive_reference(profile_id)?;
            Some(format!("{SYNC_CREDENTIAL}{reference}"))
        } else if let Some(provider_id) = stored_key.strip_prefix(BOTS_CREDENTIAL) {
            let reference = self
                .0
                .providers
                .iter()
                .find_map(|(id, provider)| (id == provider_id).then(|| provider.reference()))?;
            Some(format!("{BOTS_CREDENTIAL}{reference}"))
        } else {
            Some(stored_key.to_owned())
        }
    }

    fn stored_key(&self, record_key: &str) -> Option<String> {
        settings_sync::stored_key(record_key, self.0)
    }
}
