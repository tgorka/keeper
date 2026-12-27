//! A saved home document on its way to its domain's row (E04-REQ-13,
//! E04-REQ-14), between two devices and the server in memory.

use std::path::Path;
use std::sync::Arc;

use keeper_ports::{Rejection, Replica, Source};
use keeper_settings::home::{read, DomainSource};
use keeper_settings::publish::{
    publication, save, send_waiting, NotPublished, SettingsPublicationState as State,
    SettingsPublicationVm, Target,
};
use keeper_settings_api::home::{DeviceFacts, CARD_KEY, CHANNELS_KEY, FEATURES_KEY};
use keeper_settings_api::write::DomainKind;
use keeper_testkit::hub::{Hub, HubReplica};
use serde_json::{json, Map, Value};

const TABLE: &str = "config_values";
const CARD: &str = "# Zażółć\r\nversion = 1\npurpose = \"Where \\\"it\\\" starts.\"\n\n";
const OTHER: &str = "version = 1\npurpose = \"Another sentence.\"\n";

/// One device of ana, in `crew`, a group domain, where the card is delegated
/// to her.
struct Device {
    source: Source,
    replica: Arc<HubReplica>,
    waiting: tempfile::TempDir,
}

impl Device {
    fn new(hub: &Hub, client: &str) -> Device {
        let (source, replica) = hub.source("crew", "ana", client);
        Replica::sync_now(replica.as_ref());
        Device {
            source,
            replica,
            waiting: tempfile::tempdir().expect("a directory"),
        }
    }

    fn with<T>(&self, act: impl FnOnce(&Target<'_>) -> T) -> T {
        act(&Target {
            source: &self.source,
            kind: DomainKind::Group,
            delegated: &[CARD_KEY.to_owned()],
            domains: &["own", "crew", "makidrive"],
            removed: false,
            waiting: self.waiting.path(),
        })
    }

    fn save(&self, key: &'static str, text: &str) -> SettingsPublicationVm {
        self.with(|target| save(target, key, text, 7))
            .expect("saved");
        self.state(key, text)
    }

    fn state(&self, key: &'static str, text: &str) -> SettingsPublicationVm {
        self.with(|target| publication(target, key, text))
            .expect("reads")
    }

    fn online(&self, on: bool) {
        self.replica.set_online(on);
        Replica::sync_now(self.replica.as_ref());
    }

    /// A Save whose commit is on its way when the link drops: sent, and not
    /// answered yet.
    fn save_on_the_way(&self, text: &str) {
        self.replica.set_held(true);
        assert_eq!(self.save(CARD_KEY, text).sentence, "Publishing…");
        assert_eq!(self.replica.outbox_len(), 1);
        self.replica.set_online(false);
        self.replica.set_held(false);
    }

    fn send(&self) {
        send_waiting(&self.source, self.waiting.path(), 8).expect("sent");
        Replica::sync_now(self.replica.as_ref());
    }
}

fn waits(dir: &Path) -> usize {
    std::fs::read_dir(dir).expect("reads").count()
}

fn row(hub: &Hub, key: &str) -> Option<Map<String, Value>> {
    hub.rows(TABLE)
        .into_iter()
        .find(|row| row.get("key").and_then(Value::as_str) == Some(key))
}

/// The server's text of the card, and how often its row was written.
fn card(hub: &Hub) -> Option<(String, i64)> {
    let row = row(hub, CARD_KEY)?;
    let text = serde_json::from_str(row["value"].as_str().expect("json")).expect("a string");
    Some((text, row["revision"].as_i64().expect("a number")))
}

/// The operator publishes `text` as the card.
fn operator(hub: &Hub, text: &str, revision: i64) {
    let Value::Object(row) = json!({
        "key": CARD_KEY, "dir": "crew", "value": json!(text).to_string(), "value_blob": null,
        "revision": revision, "issuer": "admin", "updated_at_ms": 1,
        "author_actor": "admin", "author_client": "admin",
    }) else {
        unreachable!("an object literal")
    };
    hub.put(TABLE, row);
}

fn not(why: NotPublished) -> SettingsPublicationVm {
    why.into()
}

/// E04-REQ-13: the row holds the text byte for byte, as the person, and
/// another running device of theirs reads it.
#[test]
fn a_saved_card_is_its_domains_row_to_the_byte() {
    let hub = Hub::new();
    let (one, two) = (Device::new(&hub, "ana.1"), Device::new(&hub, "ana.2"));
    let said = one.save(CARD_KEY, CARD);
    assert_eq!(
        (said.state, said.sentence.as_str(), said.again),
        (State::Published, "Published.", false)
    );
    assert_eq!(card(&hub), Some((CARD.to_owned(), 1)));
    let row = row(&hub, CARD_KEY).expect("the row");
    for (column, value) in [
        ("dir", json!("crew")),
        ("value_blob", Value::Null),
        ("issuer", json!("ana")),
        ("author_actor", json!("ana")),
        ("author_client", json!("ana.1")),
    ] {
        assert_eq!(row.get(column), Some(&value), "{column}");
    }

    Replica::sync_now(two.replica.as_ref());
    let home = read(
        &[DomainSource {
            domain: "crew",
            display_name: "Crew",
            kind: DomainKind::Group,
            replica: two.replica.as_ref(),
        }],
        &DeviceFacts {
            id: String::new(),
            name: String::new(),
            class: String::new(),
        },
    );
    assert_eq!(
        home.drives[0].purpose.as_deref(),
        Some("Where \"it\" starts.")
    );
    assert_eq!(two.state(CARD_KEY, CARD).state, State::Published);

    // The same text again is no second write.
    assert_eq!(one.save(CARD_KEY, CARD).state, State::Published);
    assert_eq!(card(&hub).expect("a card").1, 1);
}

/// E04-REQ-13: offline it waits, on the disk; a later Save replaces it; once
/// online it is one write, sent once.
#[test]
fn a_waiting_card_is_replaced_and_then_written_once() {
    let hub = Hub::new();
    operator(&hub, "version = 1\n", 1);
    let device = Device::new(&hub, "ana.1");
    device.online(false);
    let said = device.save(CARD_KEY, OTHER);
    assert_eq!(said.state, State::Waiting);
    assert_eq!(
        said.sentence,
        "Waiting. It is published when this device is online."
    );
    assert_eq!(device.save(CARD_KEY, CARD).state, State::Waiting);
    assert_eq!(waits(device.waiting.path()), 1);
    assert_eq!(
        device.replica.outbox_len(),
        0,
        "nothing that cannot be taken back"
    );
    // Offline nothing is sent, however often it is asked.
    device.send();
    assert_eq!(card(&hub), Some(("version = 1\n".to_owned(), 1)));

    device.online(true);
    device.send();
    assert_eq!(
        card(&hub),
        Some((CARD.to_owned(), 2)),
        "one write, the last"
    );
    assert_eq!(waits(device.waiting.path()), 0);
    assert_eq!(device.state(CARD_KEY, CARD).state, State::Published);
    device.send();
    assert_eq!(card(&hub).expect("a card").1, 2);
}

/// E04-REQ-13: keeper stopped between the write and forgetting what waited
/// does not write it again.
#[test]
fn a_card_already_sent_is_not_sent_again() {
    let hub = Hub::new();
    let device = Device::new(&hub, "ana.1");
    device.online(false);
    device.save(CARD_KEY, CARD);
    let file = std::fs::read_dir(device.waiting.path())
        .expect("reads")
        .next()
        .expect("a file")
        .expect("reads")
        .path();
    let kept = std::fs::read(&file).expect("reads");
    device.online(true);
    device.send();
    std::fs::write(&file, kept).expect("back");
    device.send();
    assert_eq!(card(&hub), Some((CARD.to_owned(), 1)));
    assert!(!file.exists());
}

/// A Save of a text that cannot be published takes back what waited: the
/// file no longer says it.
#[test]
fn a_broken_save_withdraws_the_waiting_card() {
    let hub = Hub::new();
    let device = Device::new(&hub, "ana.1");
    device.online(false);
    device.save(CARD_KEY, CARD);
    let said = device.save(CARD_KEY, "version = 1\npurpose = \n");
    assert_eq!(
        said.sentence,
        "Not published. This is not valid TOML: line 2 cannot be read."
    );
    device.online(true);
    device.send();
    assert_eq!(card(&hub), None);
}

/// E04-REQ-14: each reason, in its own words, with nothing written.
#[test]
fn what_may_not_be_published_says_why_and_writes_nothing() {
    let hub = Hub::new();
    operator(&hub, "version = 1\n", 1);
    let device = Device::new(&hub, "ana.1");
    let long = format!("version = 1\n# {}\n", "x".repeat(17_000));
    for (key, text, sentence) in [
        (
            CARD_KEY,
            "version = 1\n[[links]\n",
            "Not published. This is not valid TOML: line 2 cannot be read.",
        ),
        (
            CARD_KEY,
            "",
            "Not published. This document must say version = 1.",
        ),
        (
            CARD_KEY,
            "version = 1\npurpose = \"See Makidrive.\"\n",
            "Not published. The text names a drive, and settings may not, even in a comment.",
        ),
        (
            CARD_KEY,
            long.as_str(),
            "Not published. This document is longer than 16 KB.",
        ),
        (
            FEATURES_KEY,
            "version = 1\n",
            "Not published. You may not change that drive's features. The operator of your \
             keeper server can allow it.",
        ),
        (
            CHANNELS_KEY,
            "version = 1\n",
            "Not published. You may not change that drive's channel. The operator of your \
             keeper server can allow it.",
        ),
    ] {
        let said = device.save(key, text);
        assert_eq!(said.state, State::NotPublished, "{key}");
        assert_eq!(said.sentence, sentence);
        // The operator may allow it since; the text's own faults stay.
        assert_eq!(said.again, sentence.contains("can allow it"), "{sentence}");
    }
    assert_eq!(card(&hub), Some(("version = 1\n".to_owned(), 1)));
    assert_eq!(hub.rows(TABLE).len(), 1);
    assert_eq!(waits(device.waiting.path()), 0);
}

/// E04-REQ-14: a stage that does not exist, by its reader's own sentence.
#[test]
fn a_stage_that_does_not_exist_is_named() {
    let hub = Hub::new();
    let device = Device::new(&hub, "ana.1");
    let text = "version = 1\n[features]\nnotes = \"soon\"\n";
    let delegated = [FEATURES_KEY.to_owned()];
    let said = device.with(|target| {
        let target = Target {
            delegated: &delegated,
            ..*target
        };
        save(&target, FEATURES_KEY, text, 7).expect("saved");
        publication(&target, FEATURES_KEY, text).expect("reads")
    });
    assert_eq!(
        said.sentence,
        "Not published. The stage of \"notes\" must be \"latest\", \"nightly\" or \"off\"."
    );
    assert!(hub.rows(TABLE).is_empty());
}

/// The general domain's documents are the operator's, whatever discovery
/// says.
#[test]
fn the_general_domain_is_the_operators() {
    let hub = Hub::new();
    let device = Device::new(&hub, "ana.1");
    let said = device.with(|target| {
        let target = Target {
            kind: DomainKind::General,
            ..*target
        };
        save(&target, CARD_KEY, CARD, 7).expect("saved");
        publication(&target, CARD_KEY, CARD).expect("reads")
    });
    assert_eq!(
        said.sentence,
        "Not published. Only the operator of your keeper server changes that drive's settings."
    );
    assert!(hub.rows(TABLE).is_empty());
}

/// E04-REQ-14: the operator published while the card waited. The published
/// one stays, and the person may replace it on purpose.
#[test]
fn a_card_published_elsewhere_meanwhile_is_not_overwritten() {
    for first in [true, false] {
        let hub = Hub::new();
        if !first {
            operator(&hub, "version = 1\n", 1);
        }
        let device = Device::new(&hub, "ana.1");
        device.online(false);
        device.save(CARD_KEY, CARD);
        operator(&hub, OTHER, 5);
        device.online(true);
        device.send();
        assert_eq!(card(&hub), Some((OTHER.to_owned(), 5)), "first: {first}");
        let said = device.state(CARD_KEY, CARD);
        assert_eq!(said, not(NotPublished::ChangedElsewhere));
        assert!(said.again);
        assert_eq!(device.save(CARD_KEY, CARD).state, State::Published);
        assert_eq!(card(&hub), Some((CARD.to_owned(), 6)));
    }
}

/// E04-REQ-14, INV-1: what the server refuses later is said beside the file
/// and the published card stays. That the text names a domain the person is
/// not in is never said.
#[test]
fn a_later_refusal_is_said_without_what_it_tells() {
    for (code, sentence) in [
        (
            "config.not_delegated",
            "Not published. You may not change that drive's card. The operator of your keeper \
             server can allow it.",
        ),
        (
            "config.names_domain",
            "Not published. The server did not accept this document.",
        ),
        (
            "config.malformed",
            "Not published. The server did not accept this document.",
        ),
    ] {
        let hub = Hub::new();
        operator(&hub, OTHER, 1);
        hub.refuse_writes(TABLE, "starts", Rejection::new(code, code));
        let device = Device::new(&hub, "ana.1");
        device.online(false);
        assert_eq!(device.save(CARD_KEY, CARD).state, State::Waiting);
        device.online(true);
        device.send();
        assert_eq!(hub.refused_writes(), 1);
        assert_eq!(card(&hub), Some((OTHER.to_owned(), 1)));
        let said = device.state(CARD_KEY, CARD);
        assert_eq!(said.state, State::NotPublished);
        assert_eq!(said.sentence, sentence, "{code}");
        assert!(said.again);
        // It is said of that text alone.
        let changed = "version = 1\norder = 3\n";
        assert_eq!(device.state(CARD_KEY, changed), not(NotPublished::NotSaved));
        assert_eq!(device.save(CARD_KEY, changed).state, State::Published);
        let standing = device.replica.refused_commits(TABLE).expect("reads");
        assert!(standing.is_empty(), "set aside: {standing:?}");
    }
}

/// E04-REQ-13, Save alone: asking how a changed file stands publishes
/// nothing.
#[test]
fn a_file_changed_without_a_save_is_only_said() {
    let hub = Hub::new();
    let device = Device::new(&hub, "ana.1");
    let said = device.state(CARD_KEY, CARD);
    assert_eq!(said.sentence, "Not published yet. Save to publish it.");
    assert!(said.again);
    device.send();
    assert!(hub.rows(TABLE).is_empty());
}

/// A card saved while an earlier one is on its way waits for that one's
/// outcome, then replaces it: neither is lost, whichever way it ends.
#[test]
fn a_card_saved_over_one_on_its_way_is_the_one_published() {
    let hub = Hub::new();
    let device = Device::new(&hub, "ana.1");
    device.save_on_the_way(OTHER);
    assert_eq!(device.save(CARD_KEY, CARD).state, State::Waiting);
    assert_eq!(device.replica.outbox_len(), 1, "nothing more is committed");
    // The link is back and the earlier commit still unanswered.
    device.replica.set_held(true);
    device.replica.set_online(true);
    send_waiting(&device.source, device.waiting.path(), 8).expect("asked");
    assert_eq!(waits(device.waiting.path()), 1, "it still waits");
    assert_eq!(device.state(CARD_KEY, CARD).sentence, "Publishing…");
    device.replica.set_held(false);
    device.online(true);
    assert_eq!(card(&hub), Some((OTHER.to_owned(), 1)));
    device.send();
    assert_eq!(card(&hub), Some((CARD.to_owned(), 2)));
    assert_eq!(waits(device.waiting.path()), 0);
}

/// E04-REQ-14: the operator's first publish, made while a first card of the
/// person's is on its way and a second one waits, stays.
#[test]
fn an_operators_first_card_is_not_overwritten_by_a_second_save() {
    let hub = Hub::new();
    let device = Device::new(&hub, "ana.1");
    device.save_on_the_way(OTHER);
    device.save(CARD_KEY, CARD);
    let theirs = "version = 1\norder = 9\n";
    operator(&hub, theirs, 1);
    device.online(true);
    device.send();
    device.send();
    assert_eq!(card(&hub), Some((theirs.to_owned(), 1)));
    assert_eq!(
        device.state(CARD_KEY, CARD),
        not(NotPublished::ChangedElsewhere)
    );
}

/// The same, the operator publishing after the first card was taken.
#[test]
fn an_operators_card_over_the_first_one_stays_too() {
    let hub = Hub::new();
    let device = Device::new(&hub, "ana.1");
    device.save_on_the_way(OTHER);
    device.save(CARD_KEY, CARD);
    device.online(true);
    let theirs = "version = 1\norder = 9\n";
    operator(&hub, theirs, 2);
    device.online(true);
    device.send();
    assert_eq!(card(&hub), Some((theirs.to_owned(), 2)));
    assert_eq!(
        device.state(CARD_KEY, CARD),
        not(NotPublished::ChangedElsewhere)
    );
}

/// Only the text that waits is said to wait: the file may have been changed
/// since by an agent or another device.
#[test]
fn a_file_changed_while_its_card_waits_is_not_said_to_wait() {
    let hub = Hub::new();
    operator(&hub, "version = 1\n", 1);
    let device = Device::new(&hub, "ana.1");
    device.online(false);
    device.save(CARD_KEY, CARD);
    assert_eq!(device.state(CARD_KEY, CARD).state, State::Waiting);
    for other in [OTHER, "version = 1\n"] {
        assert_eq!(device.state(CARD_KEY, other), not(NotPublished::NotSaved));
    }
    let broken = device.state(CARD_KEY, "version = 1\npurpose = \n");
    assert!(broken.sentence.contains("line 2"), "{broken:?}");
    // One on its way is told from any other text too.
    device.online(true);
    device.send();
    device.save_on_the_way(OTHER);
    assert_eq!(device.state(CARD_KEY, OTHER).state, State::Waiting);
    assert_eq!(device.state(CARD_KEY, CARD), not(NotPublished::NotSaved));
}

/// S1: corrupt JSON, key mismatches (including lossy hyphen lookalikes),
/// `.kseal` companions (both lowercase and uppercase `.KSEAL`), symlinks,
/// dangling ancestor symlinks, unlistable directories, and unreadable waiting
/// files are never treated as absent, never overwritten by `save`, and never
/// deleted by `save` or `drop_waiting`.
#[test]
fn corrupt_sealed_and_unreadable_waiting_files_fail_closed_and_stay_untouched() {
    use keeper_settings::publish::drop_waiting;

    let hub = Hub::new();
    let device = Device::new(&hub, "ana.1");
    device.online(false);

    // Production filename for `CARD_KEY` (`"drive/card.toml"`): `drive-card.toml.json`.
    let card_file = device.waiting.path().join("drive-card.toml.json");

    // 1. Corrupt JSON: publication, save, send_waiting, and drop_waiting all
    //    fail closed without deleting or overwriting the file.
    let corrupt = b"{broken json";
    std::fs::write(&card_file, corrupt).expect("write corrupt");
    assert!(device.with(|t| publication(t, CARD_KEY, CARD)).is_err());
    assert!(device.with(|t| save(t, CARD_KEY, CARD, 9)).is_err());
    assert_eq!(
        std::fs::read(&card_file).expect("still present"),
        corrupt,
        "save must not overwrite or delete corrupt waiting file"
    );
    device.online(true);
    assert!(send_waiting(&device.source, device.waiting.path(), 10).is_err());
    assert!(drop_waiting(device.waiting.path()).is_err());
    assert_eq!(
        std::fs::read(&card_file).expect("drop_waiting keeps corrupt"),
        corrupt
    );
    std::fs::remove_file(&card_file).expect("remove corrupt");

    // 2. Mismatched `key` inside waiting JSON — BOTH a different canonical key
    //    AND a lossy hyphen lookalike (`"drive-card.toml"` vs `"drive/card.toml"`) —
    //    fail closed (never treated as None, never overwritten or deleted by drop_waiting).
    for mismatched in [
        br#"{"key":"drive/other.toml","text":"version = 1\n","base_version":0}"#.as_slice(),
        br#"{"key":"drive-card.toml","text":"version = 1\n","base_version":0}"#.as_slice(),
    ] {
        std::fs::write(&card_file, mismatched).expect("write mismatched");
        device.online(false);
        assert!(device.with(|t| publication(t, CARD_KEY, CARD)).is_err());
        assert!(device.with(|t| save(t, CARD_KEY, CARD, 11)).is_err());
        assert!(
            drop_waiting(device.waiting.path()).is_err(),
            "drop_waiting must reject key-mismatched waiting file"
        );
        assert_eq!(
            std::fs::read(&card_file).expect("mismatched file untouched"),
            mismatched
        );
        std::fs::remove_file(&card_file).expect("remove mismatched");
    }

    // 3. `.kseal` companion files (lowercase, uppercase `.KSEAL`, Unicode
    //    Kelvin sign `.Kseal`, long-s `.kſeal`, and a sealed connection waiting
    //    file): never mistaken for absent, never overwritten, never deleted.
    for sealed_name in [
        "drive-card.toml.json.kseal",
        "drive-card.toml.json.KSEAL",
        "drive-card.toml.json.\u{212A}seal",
        "drive-card.toml.json.k\u{017F}eal",
    ] {
        let sealed_card = device.waiting.path().join(sealed_name);
        std::fs::write(&sealed_card, b"sealed-waiting").expect("write sealed");
        device.online(false);
        assert!(device.with(|t| publication(t, CARD_KEY, CARD)).is_err());
        assert!(device.with(|t| save(t, CARD_KEY, CARD, 12)).is_err());
        assert!(
            !card_file.exists(),
            "must not create plain file beside {sealed_name}"
        );
        assert!(drop_waiting(device.waiting.path()).is_err());
        assert_eq!(
            std::fs::read(&sealed_card).expect("sealed file untouched"),
            b"sealed-waiting"
        );
        std::fs::remove_file(&sealed_card).expect("remove sealed");
    }

    let sealed_conn = device
        .waiting
        .path()
        .join("connections-mail.toml.json.kseal");
    std::fs::write(&sealed_conn, b"sealed-conn").expect("write sealed conn");
    device.online(true);
    assert!(
        send_waiting(&device.source, device.waiting.path(), 13).is_err(),
        "sealed connection waiting file must surface and fail closed"
    );
    assert!(drop_waiting(device.waiting.path()).is_err());
    assert!(sealed_conn.exists());
    std::fs::remove_file(&sealed_conn).expect("remove sealed conn");

    // 4. Mixed-directory partial cleanup: `drop_waiting` deletes verified
    //    siblings, preserves blocked entries, leaves the directory intact, and
    //    returns an error.
    device.online(false);
    device.save(CARD_KEY, CARD);
    assert!(card_file.exists());
    let blocked_sealed = device
        .waiting
        .path()
        .join("keeper-channels.toml.json.kseal");
    std::fs::write(&blocked_sealed, b"sealed-channels").expect("write blocked sibling");
    assert!(drop_waiting(device.waiting.path()).is_err());
    assert!(
        !card_file.exists(),
        "verified waiting sibling is cleaned during drop_waiting"
    );
    assert_eq!(
        std::fs::read(&blocked_sealed).expect("blocked sibling stays intact"),
        b"sealed-channels"
    );
    assert!(device.waiting.path().exists());
    std::fs::remove_file(&blocked_sealed).expect("clean blocked sibling");

    // 5. Symlink, unreadable permissions, dangling ancestor symlink, and
    //    searchable-but-unlistable (0111) directory (Unix): all fail closed.
    #[cfg(unix)]
    {
        use std::os::unix::fs::{symlink, PermissionsExt as _};
        let outside = tempfile::NamedTempFile::new().expect("outside");
        std::fs::write(outside.path(), b"outside-data").expect("write outside");
        symlink(outside.path(), &card_file).expect("symlink");
        device.online(false);
        assert!(device.with(|t| publication(t, CARD_KEY, CARD)).is_err());
        assert!(device.with(|t| save(t, CARD_KEY, CARD, 14)).is_err());
        assert!(drop_waiting(device.waiting.path()).is_err());
        assert!(std::fs::symlink_metadata(&card_file)
            .expect("symlink untouched")
            .file_type()
            .is_symlink());
        assert_eq!(
            std::fs::read(outside.path()).expect("outside untouched"),
            b"outside-data"
        );
        std::fs::remove_file(&card_file).expect("remove symlink");

        std::fs::write(&card_file, b"{}").expect("write file");
        std::fs::set_permissions(&card_file, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000");
        assert!(device.with(|t| publication(t, CARD_KEY, CARD)).is_err());
        assert!(device.with(|t| save(t, CARD_KEY, CARD, 15)).is_err());
        assert!(drop_waiting(device.waiting.path()).is_err());
        assert!(std::fs::symlink_metadata(&card_file).is_ok());
        std::fs::set_permissions(&card_file, std::fs::Permissions::from_mode(0o600))
            .expect("restore mode");
        std::fs::remove_file(&card_file).expect("remove file");

        // Dangling ancestor symlink must fail closed rather than look absent
        // (reconnect first so `send_waiting` does not short-circuit offline!).
        device.online(true);
        let parent_tmp = tempfile::tempdir().expect("parent tmp");
        let broken_ancestor = parent_tmp.path().join("broken-link");
        symlink(parent_tmp.path().join("does-not-exist"), &broken_ancestor)
            .expect("create broken ancestor symlink");
        let under_broken = broken_ancestor.join("waiting");
        assert!(
            send_waiting(&device.source, &under_broken, 16).is_err(),
            "missing descendant under dangling ancestor symlink must fail closed"
        );
        assert!(drop_waiting(&under_broken).is_err());

        // Searchable-but-unlistable (0111) directory must fail closed.
        let unlistable = parent_tmp.path().join("unlistable");
        std::fs::create_dir(&unlistable).expect("mkdir unlistable");
        std::fs::set_permissions(&unlistable, std::fs::Permissions::from_mode(0o111))
            .expect("chmod 0111");
        assert!(
            send_waiting(&device.source, &unlistable, 17).is_err(),
            "unlistable directory must fail closed"
        );
        assert!(drop_waiting(&unlistable).is_err());
        std::fs::set_permissions(&unlistable, std::fs::Permissions::from_mode(0o700))
            .expect("restore 0700");

        // Symlinked waiting directory must be refused by `drop_waiting` so it
        // cannot delete valid files outside the waiting directory.
        let outside_dir = tempfile::tempdir().expect("outside dir");
        let outside_waiting = outside_dir.path().join("drive-card.toml.json");
        std::fs::write(
            &outside_waiting,
            br#"{"key":"drive/card.toml","text":"version = 1\n","base_version":0}"#,
        )
        .expect("seed outside waiting file");
        let linked_waiting = parent_tmp.path().join("linked-waiting");
        symlink(outside_dir.path(), &linked_waiting).expect("symlink waiting dir");
        assert!(
            drop_waiting(&linked_waiting).is_err(),
            "drop_waiting must refuse a symlinked waiting directory"
        );
        assert!(
            outside_waiting.exists(),
            "drop_waiting must not delete files inside a symlink target"
        );
        assert!(std::fs::symlink_metadata(&linked_waiting)
            .expect("symlink untouched")
            .file_type()
            .is_symlink());

        // `drop_waiting_under` must ALSO refuse any symlinked intermediate
        // ancestor below `root` (e.g., symlinked server or database folder).
        let nested_root = tempfile::tempdir().expect("nested root");
        let outside_ancestor = tempfile::tempdir().expect("outside ancestor");
        let outside_nested_waiting = outside_ancestor.path().join("ana.settings");
        std::fs::create_dir_all(&outside_nested_waiting).expect("mkdir nested outside");
        let outside_nested_card = outside_nested_waiting.join("drive-card.toml.json");
        std::fs::write(
            &outside_nested_card,
            br#"{"key":"drive/card.toml","text":"version = 1\n","base_version":0}"#,
        )
        .expect("seed nested outside card");
        let linked_ancestor = nested_root.path().join("crew");
        symlink(outside_ancestor.path(), &linked_ancestor).expect("symlink ancestor");
        assert!(
            keeper_settings::publish::drop_waiting_under(
                nested_root.path(),
                &linked_ancestor.join("ana.settings"),
            )
            .is_err(),
            "drop_waiting_under must refuse symlinked intermediate ancestor"
        );
        assert!(
            outside_nested_card.exists(),
            "drop_waiting_under must not delete files through symlinked ancestor"
        );
    }

    // 6. Valid waiting file is cleanly removed by `drop_waiting`.
    device.online(false);
    device.save(CARD_KEY, CARD);
    assert_eq!(waits(device.waiting.path()), 1);
    drop_waiting(device.waiting.path()).expect("valid waiting dir drops cleanly");
    assert!(!device.waiting.path().exists());
}
