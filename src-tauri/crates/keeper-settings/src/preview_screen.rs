//! The preview of the account's settings as Settings › Account shows it: what this device has,
//! what the account has, and in a sentence what would become of each. Composed here from
//! [`AccountSettingsPreviewAnswer`], so every screen says the same; the webview adds nothing.
//!
//! It shows the settings the report compares. Of model providers, Matrix accounts and the uses
//! of a drive the report knows one side only, so they are left out, and the screen says so
//! ([`APART`]). A pin of the account has no row either: nothing applies one yet.
//!
//! A key or a password is never shown, only that there is one: the report hides them before
//! this reads it. What is a document of keeper's own is shown the same way, and an address
//! without its user, its query and its fragment.

use std::collections::BTreeMap;

use keeper_settings_api::keys::{spec, Shape};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::live_preview::{AccountSettingsPreviewAnswer, ArrivalsOnAccount, ArrivalsRow};
use crate::policy::{
    is_catalog_translated, AccountState, DiffEntry, DiffOutcome, KeyCategory, RecordScope,
};

/// The preview, and the person's yes to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AccountPreviewVm {
    /// The person let this device read what their account holds.
    pub on: bool,
    /// What the switch does and what it does not.
    pub note: String,
    /// Why the last press on the switch did not do all of it; `on` is what is kept.
    pub problem: Option<String>,
    /// Why nothing stands side by side yet, while it is on.
    pub waits: Option<String>,
    /// What would not stay as it is, or waits for a choice; first what would be lost here.
    pub changes: Vec<AccountPreviewRowVm>,
    /// What stays as it is.
    pub same: Vec<AccountPreviewRowVm>,
    /// What the account holds and is not compared here.
    pub apart: Option<String>,
    /// What arrives in the person's drives and is transcribed by itself.
    pub drives: Vec<AccountPreviewDriveVm>,
}

/// One setting on both sides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AccountPreviewRowVm {
    /// Tells it from the others.
    pub id: String,
    pub name: String,
    pub now: String,
    pub account: String,
    pub change: String,
    /// What the person chose on this device would be lost.
    pub lost: bool,
}

/// One drive whose recordings may be transcribed as they arrive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AccountPreviewDriveVm {
    /// `None` for all of them, where none is known by name.
    pub drive: Option<String>,
    pub now: String,
    pub account: String,
    pub change: String,
}

/// What the account's settings do on this device today.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Here {
    /// They are read for the preview alone: `keeperd` applies none.
    Previewed,
    /// They go with the account by its own sync, which has worked here.
    InStep,
    /// They will, once that sync has reached the account from here, or has a server again.
    SoonInStep,
}

const SHOWS: &str = "Turning this on lets this device read what your account holds and show it \
     beside what is here. Your account then lists this device, also after you turn it off. No \
     setting changes, on this device or in your account.";
const APPLIES: &str = "Your settings already go with your account on this device. Turning this \
     on only shows both sides; it changes no setting.";
const WILL_APPLY: &str = "Your settings go with your account on this device once it has reached \
     your agents server. Turning this on only shows both sides; it changes no setting.";
const NOT_HERE: &str = "What your account holds has not come to this device yet. It shows here \
     once your agents server has answered.";
const APART: &str = "Model providers, Matrix accounts and what your drives are used for are not \
     compared here.";
const NOT_SET: &str = "Not set";
/// There is a value, and it is not shown.
const SET: &str = "Set";
const BY_A_FILE: &str = "Set by a file";

/// How the report writes that there is no value, and that there is an empty one.
const ABSENT: &str = "absent";
const EMPTY: &str = "\"\"";

/// What the screen shows of `answer`, where the account's settings are `here` and this device
/// can transcribe or cannot (`transcribes`).
#[must_use]
pub fn screen(
    answer: &AccountSettingsPreviewAnswer,
    here: Here,
    transcribes: bool,
) -> AccountPreviewVm {
    let mut vm = AccountPreviewVm {
        on: answer.opted_in,
        note: match here {
            Here::Previewed => SHOWS,
            Here::InStep => APPLIES,
            Here::SoonInStep => WILL_APPLY,
        }
        .to_owned(),
        problem: None,
        waits: None,
        changes: Vec::new(),
        same: Vec::new(),
        apart: None,
        drives: Vec::new(),
    };
    if !vm.on {
        return vm;
    }
    vm.drives = answer
        .arrivals
        .iter()
        .map(|row| drive(row, transcribes))
        .collect();
    if answer.report.account_state != AccountState::Synced {
        vm.waits = Some(NOT_HERE.to_owned());
        return vm;
    }
    vm.apart = Some(APART.to_owned());
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for entry in answer.report.entries.iter().filter(|entry| compared(entry)) {
        let id = format!("{:?}/{}", entry.scope, entry.key);
        let nth = seen.entry(id.clone()).or_default();
        *nth += 1;
        let (now, account) = sides(entry);
        let (change, moves) = match here {
            Here::Previewed => would(entry, &account),
            Here::InStep => in_step(entry, true),
            Here::SoonInStep => in_step(entry, false),
        };
        let row = AccountPreviewRowVm {
            id: format!("{id}/{nth}"),
            name: name(&entry.key),
            now,
            account,
            change,
            lost: here == Here::Previewed && lost(entry),
        };
        if moves {
            vm.changes.push(row);
        } else {
            vm.same.push(row);
        }
    }
    vm.changes.sort_by_key(|row| !row.lost);
    vm
}

/// Whether the report knows both sides of it, and it is a setting a person could know.
fn compared(entry: &DiffEntry) -> bool {
    matches!(
        entry.scope,
        RecordScope::EveryDevice | RecordScope::ThisDevice
    ) && !matches!(
        entry.category,
        KeyCategory::Offer | KeyCategory::DriveRoles | KeyCategory::ManagedProtocol
    ) && !LEFT_OUT.contains(&entry.key.as_str())
}

/// Kept for older keepers and read by nothing, or the end of git sync, which is told elsewhere.
const LEFT_OUT: [&str; 4] = [
    "drives.retired",
    "drives.retired.ack",
    "notes.embedding_model",
    "sessions.spaces_folded",
];

/// Whether what was chosen here would be another value, or none.
fn lost(entry: &DiffEntry) -> bool {
    !entry.by_a_file()
        && entry.value_here != ABSENT
        && matches!(
            entry.outcome,
            DiffOutcome::WouldApplyFromAccount | DiffOutcome::WouldDeleteLocally
        )
}

/// What of it is the same whichever way the account's settings are here; `None` for the rest.
fn settled(entry: &DiffEntry) -> Option<&'static str> {
    if entry.by_a_file() {
        return Some("A settings file decides it.");
    }
    match (&entry.outcome, entry.category) {
        (DiffOutcome::Unchanged, _) => Some("Stays as it is."),
        (DiffOutcome::LocalOnlyUnpublished, _) => Some("It is on this device only."),
        (DiffOutcome::Refused, KeyCategory::Unknown) => Some("This keeper does not know it."),
        (DiffOutcome::Refused, KeyCategory::Protection | KeyCategory::LocalOnly) => {
            Some("This device decides it alone.")
        }
        (DiffOutcome::Refused, _) if entry.value_on_account == ABSENT => {
            Some("Stays on this device only: your account cannot hold this value.")
        }
        (DiffOutcome::Refused, _) => Some("Your account holds a value this keeper does not know."),
        (DiffOutcome::ManagedElsewhere, _) => Some("keeper sees to it by itself."),
        _ => None,
    }
}

/// What would become of a setting where they are only previewed, and whether that is a
/// change or a choice.
fn would(entry: &DiffEntry, account: &str) -> (String, bool) {
    if let Some(said) = settled(entry) {
        return (said.to_owned(), false);
    }
    let said = match entry.outcome {
        // A long value stands right above and is not said twice, and "Set" is not a value.
        DiffOutcome::WouldApplyFromAccount
            if account.chars().count() <= 24 && !account.starts_with(SET) =>
        {
            return (format!("Would change to {account}."), true);
        }
        DiffOutcome::WouldApplyFromAccount => "Would change to what your account has.",
        DiffOutcome::WouldDeleteLocally => "Would be cleared here, as in your account.",
        DiffOutcome::WouldPushToAccount => "Stays, and your account would take it over.",
        DiffOutcome::WouldDeleteOnAccount => {
            "Stays cleared, and would be cleared in your account too."
        }
        DiffOutcome::BlockedConsent => {
            "Stays as it is. Only you can allow this, and only on this device."
        }
        DiffOutcome::RequiresApproval => "Stays as it is until you say yes on this device.",
        DiffOutcome::WouldSurfaceOffer => "Would be offered here, and added only if you say so.",
        _ => "They differ. You would be asked which one to keep.",
    };
    (said.to_owned(), true)
}

/// The same where the account's own sync applies them: what a person changed here goes to the
/// account, and of the rest the account's value comes here, where this device can use it.
/// Before that sync has `worked` once the report does not know what was changed here.
fn in_step(entry: &DiffEntry, worked: bool) -> (String, bool) {
    if let Some(said) = settled(entry) {
        return (said.to_owned(), false);
    }
    if entry.local_pending {
        let said = "They differ. The next sync sends yours to your account.";
        return (said.to_owned(), true);
    }
    // "Off" is taken over; an open microphone is a choice made at the device itself.
    if entry.key == "voice.wake_enabled" && entry.value_on_account == "1" {
        let said = "Stays as it is. Listening is turned on only at the device itself.";
        return (said.to_owned(), false);
    }
    if entry.key == "voice.target" && entry.value_on_account.contains('!') {
        let said = "Stays as it is. Your account names a conversation keeper no longer uses.";
        return (said.to_owned(), false);
    }
    // An empty value names nothing that could be missing here.
    let names = entry.value_on_account != EMPTY;
    let path = spec(&entry.key).is_some_and(|spec| spec.shape == Shape::AbsolutePath);
    let said = if names && entry.key == "sync.git_path" {
        "They differ. It comes here once this device has that program, outside your drives."
    } else if names && path {
        "They differ. It comes here once this device has that folder."
    } else if names && is_catalog_translated(&entry.key) {
        "They differ. It comes here once this device has the drive or the provider it names."
    } else if worked {
        "They differ. The next sync takes over what your account has."
    } else {
        "They differ. If you changed it here, yours goes to your account; if not, your \
         account's comes here."
    };
    (said.to_owned(), true)
}

/// Both values as a person reads them. Where one side only has its default, and that is the
/// other's value, the default is what it says.
fn sides(entry: &DiffEntry) -> (String, String) {
    let now = value(&entry.key, &entry.value_here);
    let account = value(&entry.key, &entry.value_on_account);
    if entry.by_a_file() {
        return (BY_A_FILE.to_owned(), account);
    }
    if entry.outcome == DiffOutcome::Unchanged && entry.value_here == ABSENT && account != NOT_SET {
        return (format!("{account} (the default)"), account);
    }
    (now, account)
}

/// A value in a person's words.
fn value(key: &str, shown: &str) -> String {
    let shape = spec(key).map(|spec| spec.shape);
    let flag = matches!(
        shape,
        Some(Shape::Flag01 | Shape::FlagOnOff | Shape::FlagTrueFalse)
    );
    match shown {
        ABSENT => NOT_SET.to_owned(),
        "set" => SET.to_owned(),
        "same" => "Set, the same".to_owned(),
        "changed" | "changed (redacted)" => "Set, another one".to_owned(),
        EMPTY => "Empty".to_owned(),
        "1" | "on" | "true" if flag => "On".to_owned(),
        "0" | "off" | "false" if flag => "Off".to_owned(),
        shown if shape == Some(Shape::Json) || shown.starts_with(['{', '[']) => SET.to_owned(),
        // `set (blob)` and its like: there, and not read.
        shown if shown.starts_with("set (") => SET.to_owned(),
        shown => bare_address(shown),
    }
}

/// An address without what stands before its host and after its path, where a password or a
/// token would be. Anything else as it is.
fn bare_address(text: &str) -> String {
    let Some((scheme, rest)) = text.split_once("://") else {
        return text.to_owned();
    };
    let end = rest.find(['?', '#']).unwrap_or(rest.len());
    let rest = &rest[..end];
    let host_end = rest.find('/').unwrap_or(rest.len());
    let (host, path) = rest.split_at(host_end);
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    format!("{scheme}://{host}{path}")
}

/// What Settings calls it, where it is there; else a few words of the same kind.
fn name(key: &str) -> String {
    for (family, what) in [
        (
            "bots.provider_credential_source.",
            "Sign-in used for a model provider",
        ),
        ("sync.credential_source.", "Sign-in used for a drive"),
    ] {
        if let Some(which) = key.strip_prefix(family) {
            return format!("{what}: {}", bare_address(which));
        }
    }
    label(key).map_or_else(|| bare_address(key), str::to_owned)
}

/// The names of the settings that travel. A test holds the list to the contract.
fn label(key: &str) -> Option<&'static str> {
    Some(match key {
        "agents.default" => "Default agent",
        "agents.server_url" => "Agents server",
        "agents.view_mode" => "How an agent's turns read",
        "debug.mode" => "Debug log",
        "diagnostics.log_upload" => "Send this device's log to your account",
        "favorites_collapsed" => "Favourites folded in the list of chats",
        "honor_remote_deletions" => "Delete archived copies of deleted messages",
        "hotkey.capture" => "Shortcut: quick capture",
        "hotkey.global" => "Shortcut: show keeper",
        "hotkey.pinned" => "Shortcut: pinned conversation",
        "hotkey.recording" => "Shortcut: start or stop a recording",
        "hotkey.voice" => "Shortcut: speak to an agent",
        "incognito.global" => "Incognito: no read receipts or typing notices",
        "notes.active_vault" => "Drive shown in Notes",
        "notes.hide_service_files" => "Hide service files in Notes",
        "notes.include_private" => "Show private notes in the list",
        "notes.service_file_names" => "Names of service files in Notes",
        "notify.dnd_global" => "Do not disturb",
        "notify.dock_badge_mode" => "What the badge counts",
        "notify.previews_enabled" => "Show message previews",
        "push.gateway_url" => "Push gateway",
        "recording.camera" => "Record the camera",
        "recording.codec" => "Video format of recordings",
        "recording.destination_dir" => "Folder for recordings",
        "recording.destination_profile_id" => "Drive for recordings",
        "recording.duration_cap_minutes" => "Longest part of a recording, in minutes",
        "recording.echo_cancellation" => "Echo cancellation in recordings",
        "recording.fps" => "Frames a second in recordings",
        "recording.microphone" => "Record the microphone",
        "recording.path_template" => "How a recording's folder is named",
        "recording.scale_percent" => "Picture size of recordings, in percent",
        "recording.segment_mb" => "Largest part of a recording, in megabytes",
        "recording.system_audio" => "Record the computer's sound",
        "sdk_encryption" => "Encrypt the local message store",
        "sync.drive_folder" => "Folder for new drives",
        "sync.git_path" => "Program used for git",
        "sync.list_folded" => "Rows a folded list shows",
        "sync.list_unfolded" => "Rows an unfolded list shows",
        "system.menu_bar_presence" => "Show keeper in the menu bar",
        "tasks.ledger_vault" => "Drive for tasks",
        "telemetry.diagnostics" => "Share errors to improve keeper",
        "telemetry.product_analytics" => "Share how often features are used",
        "transcription.after_recording" => "Transcribe after recording",
        "transcription.asr_model" => "Speech model",
        "transcription.diarization_model" => "Model that tells speakers apart",
        "transcription.language" => "Language of recordings",
        "transcription.smart_turn_model" => "Model that hears the end of a turn",
        "transcription.vad_model" => "Model that hears speech",
        "ui.open_files_in_window" => "Open files in a window of their own",
        "ui.start_fullscreen" => "Start full screen",
        "ui.start_view" => "What keeper starts with",
        "undo_send.agent_window" => "Seconds to undo a message to an agent",
        "undo_send.window" => "Seconds to undo a message",
        "update.auto" => "Update keeper by itself",
        "voice.locale" => "Language of listening",
        "voice.stop_phrase" => "Word that stops an answer",
        "voice.target" => "Who a spoken message goes to",
        "voice.wake_enabled" => "Listen for the wake phrase",
        "voice.wake_phrase" => "Wake phrase",
        _ => return None,
    })
}

fn drive(row: &ArrivalsRow, transcribes: bool) -> AccountPreviewDriveVm {
    let another = matches!(row.account, ArrivalsOnAccount::AnotherDevice { .. });
    AccountPreviewDriveVm {
        drive: (!row.drive.is_empty()).then(|| row.drive.clone()),
        now: if row.now {
            "Transcribes"
        } else {
            "Does not transcribe"
        }
        .to_owned(),
        account: match &row.account {
            ArrivalsOnAccount::Unknown => "Not known yet".to_owned(),
            ArrivalsOnAccount::Nobody => "No device".to_owned(),
            ArrivalsOnAccount::ThisDevice => "Only this device".to_owned(),
            ArrivalsOnAccount::AnotherDevice { name } => format!("Only {name}"),
        },
        change: if row.waits {
            row.change.clone()
        } else if row.now || another {
            "Stays as it is.".to_owned()
        } else if !transcribes {
            // Its settings have no such section: nobody is sent there.
            "This device cannot transcribe.".to_owned()
        } else {
            "Stays off until you turn it on in Settings › Transcription.".to_owned()
        },
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use keeper_settings_api::record::Device;
    use keeper_settings_api::travel::{Travel, TravelClass};

    use super::*;
    use crate::live_preview::arrivals_rows;
    use crate::policy::{
        diff, diff_with_context, AccountRecord, FirstSyncPolicy, LocalSnapshot, RedactionMode,
    };

    /// The preview of a device with `here` whose account has `there`, by the real report.
    fn answer(here: &[(&str, &str)], there: &[(&str, &str)]) -> AccountSettingsPreviewAnswer {
        let local = LocalSnapshot {
            keeper_settings: here
                .iter()
                .map(|&(key, value)| (key.to_owned(), value.to_owned()))
                .collect(),
            device_id: Some("dev_1".to_owned()),
            catalog_translated: true,
            ..LocalSnapshot::default()
        };
        let whose = |key: &str| match Travel::contract().entry(key).map(|entry| entry.class) {
            Some(TravelClass::ThisDevice) => Device::Device("dev_1".to_owned()),
            _ => Device::Person,
        };
        let records: Vec<_> = there
            .iter()
            .map(|&(key, value)| AccountRecord::inline(whose(key), key, value, "phone.1", 1, 1))
            .collect();
        let policy = FirstSyncPolicy::default();
        AccountSettingsPreviewAnswer {
            opted_in: true,
            bound_device_id: None,
            report: diff(&local, &records, policy, RedactionMode::OwnerScreen),
            arrivals: Vec::new(),
            table: String::new(),
        }
    }

    fn row(vm: &AccountPreviewVm, key: &str) -> AccountPreviewRowVm {
        let name = name(key);
        let mut rows = vm.changes.iter().chain(&vm.same);
        let row = rows.find(|row| row.name == name);
        row.unwrap_or_else(|| panic!("{key} has no row in {vm:?}"))
            .clone()
    }

    /// Every setting the contract lets travel has a short name of its own.
    #[test]
    fn every_setting_that_travels_has_a_name() {
        let mut names = BTreeSet::new();
        for entry in &Travel::contract().keys {
            if entry.class == TravelClass::Never
                || entry.family
                || LEFT_OUT.contains(&entry.key.as_str())
            {
                continue;
            }
            let said = label(&entry.key).unwrap_or_else(|| panic!("{} has no name", entry.key));
            assert!(said.chars().count() <= 48, "{said} is long");
            assert!(names.insert(said), "{said} names two settings");
        }
    }

    /// What would be lost here stands first and is marked; the sentence says what it becomes.
    #[test]
    fn what_would_be_lost_here_stands_first() {
        let mut answer = answer(
            &[("sync.list_folded", "5"), ("incognito.global", "0")],
            &[("sync.list_folded", "12"), ("incognito.global", "1")],
        );
        let vm = screen(&answer, Here::Previewed, true);
        assert_eq!(vm.changes.len(), 2, "{vm:?}");
        assert_eq!(vm.note, SHOWS);
        assert_eq!(vm.apart.as_deref(), Some(APART));
        for entry in &mut answer.report.entries {
            if entry.key == "sync.list_folded" {
                entry.outcome = DiffOutcome::WouldApplyFromAccount;
            } else {
                entry.outcome = DiffOutcome::ConflictNeedsChoice;
            }
        }
        let vm = screen(&answer, Here::Previewed, true);
        assert!(vm.changes[0].lost && !vm.changes[1].lost);
        assert_eq!(vm.changes[0].change, "Would change to 12.");
        assert_eq!((&*vm.changes[0].now, &*vm.changes[0].account), ("5", "12"));
    }

    /// A default is said to be one: nobody reads that "Not set" and "On" are the same.
    #[test]
    fn a_default_that_is_the_accounts_value_says_so() {
        let vm = screen(
            &answer(&[], &[("notify.previews_enabled", "1")]),
            Here::Previewed,
            true,
        );
        let previews = row(&vm, "notify.previews_enabled");
        assert_eq!(previews.now, "On (the default)", "{previews:?}");
        assert_eq!(previews.account, "On");
        assert_eq!(previews.change, "Stays as it is.");
    }

    /// Where the sync applies them the screen says what it does, not what a choice would be,
    /// and never that a microphone is about to open.
    #[test]
    fn where_the_sync_works_it_says_what_the_sync_does() {
        let mut answer = answer(
            &[("sync.list_folded", "5"), ("undo_send.window", "3")],
            &[("sync.list_folded", "12"), ("undo_send.window", "9")],
        );
        for entry in &mut answer.report.entries {
            entry.local_pending = entry.key == "undo_send.window";
        }
        let mut wake = answer.report.entries[0].clone();
        wake.key = "voice.wake_enabled".to_owned();
        wake.outcome = DiffOutcome::RequiresApproval;
        (wake.value_here, wake.value_on_account) = ("0".to_owned(), "1".to_owned());
        answer.report.entries.push(wake);
        let vm = screen(&answer, Here::InStep, true);
        assert_eq!(vm.note, APPLIES);
        assert!(vm.changes.iter().all(|row| !row.lost));
        assert!(row(&vm, "sync.list_folded").change.contains("takes over"));
        assert!(row(&vm, "undo_send.window").change.contains("sends yours"));
        let wake = row(&vm, "voice.wake_enabled");
        assert!(wake.change.starts_with("Stays as it is."));
        assert!(vm.same.contains(&wake));
        assert_eq!(screen(&answer, Here::SoonInStep, true).note, WILL_APPLY);
    }

    /// Of these the report knows the account's side alone; "Not set" beside them would be a lie.
    #[test]
    fn what_is_not_compared_has_no_row() {
        let vm = screen(
            &answer(
                &[],
                &[
                    ("offer:provider:openai@https://lab.example", "{}"),
                    ("offer:matrix:@ana:lab.example", "{}"),
                    ("pin:debug.mode", "1"),
                    ("sync.list_folded", "12"),
                ],
            ),
            Here::Previewed,
            true,
        );
        assert_eq!(vm.changes.len() + vm.same.len(), 1, "{vm:?}");
    }

    /// A file that decides a setting is said to, whatever the table and the account hold.
    #[test]
    fn a_settings_file_is_named_as_the_one_that_decides() {
        let mut answer = answer(&[("sync.list_folded", "5")], &[("sync.list_folded", "12")]);
        let local = LocalSnapshot {
            keeper_settings: [("sync.list_folded".to_owned(), "5".to_owned())].into(),
            file_layer_pins: [("sync.list_folded".to_owned(), "keeper.toml".to_owned())].into(),
            ..LocalSnapshot::default()
        };
        let there = AccountRecord::inline(Device::Person, "sync.list_folded", "12", "p.1", 1, 1);
        let policy = FirstSyncPolicy::default();
        answer.report = diff(&local, &[there], policy, RedactionMode::OwnerScreen);
        for here in [Here::Previewed, Here::InStep] {
            let vm = screen(&answer, here, true);
            let folded = row(&vm, "sync.list_folded");
            assert_eq!(folded.now, BY_A_FILE);
            assert_eq!(folded.change, "A settings file decides it.");
            assert!(!folded.lost && vm.changes.is_empty());
        }
    }

    /// A pin of the account is no file, and nothing applies one: the setting is compared.
    #[test]
    fn a_pin_of_the_account_is_not_called_a_file() {
        let pinned = answer(
            &[("debug.mode", "0")],
            &[("debug.mode", "1"), ("pin:debug.mode", "1")],
        );
        let mut entries = pinned.report.entries.iter().filter(|entry| compared(entry));
        assert!(entries.any(|entry| entry.shadowed_by.is_some()));
        let vm = screen(&pinned, Here::InStep, true);
        let debug = row(&vm, "debug.mode");
        assert_eq!((&*debug.now, &*debug.account), ("Off", "On"));
        assert!(vm.changes.contains(&debug), "{vm:?}");
    }

    /// The sync does not take over everything: not a place that is not on this device, and not
    /// an open microphone. It does turn listening off.
    #[test]
    fn what_the_sync_would_skip_is_not_promised() {
        let answer = answer(
            &[
                ("recording.destination_dir", "/a"),
                ("sync.git_path", "/a/git"),
                ("sync.drive_folder", "/a"),
                ("voice.target", "agent:ana"),
                ("voice.wake_enabled", "1"),
                ("undo_send.window", "3"),
            ],
            &[
                ("recording.destination_dir", "/b"),
                ("sync.git_path", "/b/git"),
                ("sync.drive_folder", ""),
                ("voice.target", "agent:!old:example.org"),
                ("voice.wake_enabled", "0"),
                ("undo_send.window", "9"),
            ],
        );
        let vm = screen(&answer, Here::InStep, true);
        let said = |key: &str| row(&vm, key).change;
        assert!(said("recording.destination_dir").ends_with("has that folder."));
        assert!(said("sync.git_path").contains("has that program"));
        assert!(said("voice.wake_enabled").contains("takes over"));
        assert!(said("sync.drive_folder").contains("takes over"), "empty");
        assert!(said("voice.target").contains("no longer uses"));
        let vm = screen(&answer, Here::SoonInStep, true);
        let undo = row(&vm, "undo_send.window").change;
        assert!(undo.contains("If you changed it here"), "{undo}");
    }

    /// What this device cannot give away is not said to be the account's fault, and "Set" is
    /// not a value to change to.
    #[test]
    fn a_value_that_cannot_travel_and_one_that_is_not_shown_are_told_apart() {
        let mut answer = answer(&[], &[("agents.default", "x"), ("undo_send.window", "9")]);
        for entry in &mut answer.report.entries {
            if entry.key == "agents.default" {
                entry.outcome = DiffOutcome::WouldApplyFromAccount;
                entry.value_on_account = "set".to_owned();
            } else {
                entry.outcome = DiffOutcome::Refused;
                (entry.value_here, entry.value_on_account) = ("x".to_owned(), ABSENT.to_owned());
            }
        }
        let vm = screen(&answer, Here::Previewed, true);
        let agent = row(&vm, "agents.default").change;
        assert_eq!(agent, "Would change to what your account has.");
        let undo = row(&vm, "undo_send.window").change;
        assert!(undo.contains("your account cannot hold"), "{undo}");
    }

    /// Nothing that could be a secret comes through, in a value or in a name.
    #[test]
    fn no_secret_is_shown() {
        for hidden in [
            "set",
            "set (blob)",
            "set (blob, unverified)",
            "{\"token\":\"abc\"}",
        ] {
            assert_eq!(value("agents.default", hidden), "Set");
        }
        assert_eq!(value("notes.service_file_names", "\"abc\""), "Set");
        for (address, shown) in [
            ("https://TOKEN@host.example/a", "https://host.example/a"),
            (
                "https://ana:pw@host.example:8443",
                "https://host.example:8443",
            ),
            (
                "https://host.example/a?token=abc#x",
                "https://host.example/a",
            ),
            ("https://host.example/@ana", "https://host.example/@ana"),
        ] {
            assert_eq!(value("push.gateway_url", address), shown);
        }
        let named = name("sync.credential_source.https://TOKEN@git.example/a.git");
        assert_eq!(named, "Sign-in used for a drive: https://git.example/a.git");
    }

    /// Without the person's yes nothing of the account is shown, and before its records are
    /// here the screen says that it waits.
    #[test]
    fn nothing_stands_side_by_side_without_a_yes_or_an_answer() {
        let mut answer = answer(&[], &[("sync.list_folded", "12")]);
        answer.report = diff_with_context(
            &LocalSnapshot::default(),
            &[],
            AccountState::UnknownNotSynced("no replica".to_owned()),
            None,
            FirstSyncPolicy::default(),
            RedactionMode::OwnerScreen,
        );
        let vm = screen(&answer, Here::Previewed, true);
        assert_eq!(vm.waits.as_deref(), Some(NOT_HERE));
        assert!(vm.changes.is_empty() && vm.same.is_empty() && vm.apart.is_none());
        answer.opted_in = false;
        let off = screen(&answer, Here::Previewed, true);
        assert!(!off.on && off.waits.is_none() && off.drives.is_empty());
    }

    /// The rows of what arrives say who transcribes, and why one that is on waits.
    #[test]
    fn a_drive_says_who_transcribes_it() {
        let here = [
            ("files:https://hq.example/ana/notes".to_owned(), None),
            (
                "files:https://hq.example/ana/work".to_owned(),
                Some("It waits until you sign in.".to_owned()),
            ),
        ];
        let rows = arrivals_rows(&here.into_iter().collect(), &[], None, false).expect("rows");
        let said: Vec<_> = rows.iter().map(|row| drive(row, true)).collect();
        assert_eq!(said[0].drive.as_deref(), Some("notes"));
        assert_eq!(
            (&*said[0].now, &*said[0].change),
            ("Transcribes", "Stays as it is.")
        );
        assert_eq!(said[1].change, "It waits until you sign in.");
        let none = arrivals_rows(&BTreeMap::new(), &[], None, false).expect("rows");
        let (none, cannot) = (drive(&none[0], true), drive(&none[0], false));
        assert_eq!(none.drive, None);
        assert!(none.change.contains("Settings › Transcription"));
        // A phone has no such section.
        assert_eq!(cannot.change, "This device cannot transcribe.");
    }
}
