//! What is set for a drive, in words: over a real replica of a fictional drive,
//! `harbour`, beside an organisation's, `guild`.

use std::path::Path;

use keeper_ports::{ReplicaSpec, RowOp, Unit};
use keeper_replica::SyncularReplica;
use keeper_settings_api::connections::key_of;
use keeper_settings_api::search::SEARCH_KEY;
use keeper_testkit::hub::Hub;
use serde_json::{json, Map};
use tempfile::{tempdir, TempDir};

use super::*;

const SERVER: &str = "https://hq.example/";
const OWN: &str = "harbour";
const GUILD: &str = "guild";
/// What no text may hold, each planted in a document.
const SECRETS: [&str; 4] = ["op://", "ana-at-work", "tidal-machine", "guild-only"];

fn upsert(table: &str, values: Value) -> RowOp {
    let Value::Object(values) = values else {
        unreachable!("an object literal")
    };
    RowOp::Upsert {
        table: table.to_owned(),
        values,
        base_version: None,
    }
}

fn values(domain: &str, key: &str, text: &str) -> Map<String, Value> {
    let row = json!({
        "key": key, "dir": domain, "value": json!(text).to_string(), "value_blob": null,
        "revision": 1, "issuer": "admin", "updated_at_ms": 1, "author_actor": "admin",
        "author_client": "admin",
    });
    let Value::Object(values) = row else {
        unreachable!("an object literal")
    };
    values
}

fn entry(id: &str, parent: &str, name: &str, kind: &str) -> RowOp {
    upsert(
        "files_entries",
        json!({
            "id": id, "domain": OWN, "drive_key": format!("{OWN}/main"), "parent_id": parent,
            "name": name, "name_fold": name, "kind": kind, "content_id": null, "size": null,
            "media_type": null, "mtime_ms": 1, "mode": "normal", "revision": "1",
            "lifecycle": "live", "created_event_id": "e", "updated_event_id": "e",
            "updated_seq": "1", "author_actor": "ana", "author_client": "dev1",
        }),
    )
}

fn source(dir: &Path, database: &str) -> Source {
    let replica = SyncularReplica::open(ReplicaSpec {
        database: database.to_owned(),
        path: dir.join(format!("{database}.sqlite")),
        client_id: Some("ana.1".to_owned()),
        link: None,
        units: Vec::new(),
        watch_presence: None,
    });
    Source {
        database: database.to_owned(),
        replica: Arc::new(replica.expect("a replica")),
        actor: "ana".to_owned(),
        client: "ana.1".to_owned(),
    }
}

/// A domain as a device holds it whose server answers: its documents are here,
/// also when there are none.
struct Synced {
    hub: Hub,
    source: Source,
}

impl Synced {
    fn new(domain: &str) -> Self {
        let hub = Hub::new();
        let (source, _) = hub.source(domain, "ana", "ana.1");
        let unit = Unit::of("dir", domain);
        source.replica.subscribe(unit).expect("a unit");
        source.replica.sync_now();
        Self { hub, source }
    }

    fn put(&self, row: Map<String, Value>) {
        self.hub.put("config_values", row);
        self.source.replica.sync_now();
    }
}

struct World {
    _dir: TempDir,
    own: Source,
    guild: Synced,
}

/// A drive with two files in `files/code` and one in `files`.
fn world() -> World {
    let dir = tempdir().expect("dir");
    let own = source(dir.path(), OWN);
    let rows = vec![
        entry("root", "root", "main", "dir"),
        entry("files", "root", "files", "dir"),
        entry("code", "files", "code", "dir"),
        entry("a", "code", "a.rs", "file"),
        entry("b", "code", "b.rs", "file"),
        entry("c", "files", "c.md", "file"),
    ];
    own.replica.mutate(rows).expect("seeded");
    World {
        guild: Synced::new(GUILD),
        _dir: dir,
        own,
    }
}

impl World {
    fn write(&self, key: &str, text: &str) {
        let row = Value::Object(values(OWN, key, text));
        let written = self.own.replica.mutate(vec![upsert("config_values", row)]);
        written.expect("written");
    }

    fn guild(&self) -> Organisation {
        let guild = Arc::clone(&self.guild.source.replica);
        Arc::new(move |domain| {
            assert_eq!(domain, OWN);
            Ok(Some(Arc::clone(&guild)))
        })
    }

    fn part(&self, module: &str, organisation: Organisation) -> Result<LiveSaid, String> {
        let parts = parts(SERVER, vec![self.own.clone()], organisation);
        let part = parts.iter().find(|part| part.module == module);
        let said = part.expect("a part").reads.now(SERVER, OWN);
        let whole = format!("{said:?}");
        for secret in SECRETS {
            assert!(!whole.contains(secret), "{secret} in {whole}");
        }
        if let Ok(said) = &said {
            assert!(said.sentence.chars().count() <= 300, "{}", said.sentence);
        }
        said
    }

    fn search(&self) -> LiveSaid {
        self.part("search", self.guild()).expect("known")
    }

    fn connections(&self) -> LiveSaid {
        self.part("connections", nobody()).expect("known")
    }
}

fn nobody() -> Organisation {
    Arc::new(|_| Ok(None))
}

fn away() -> Organisation {
    Arc::new(|_| Err("the organisation's list is not on this device".to_owned()))
}

// ── The search ────────────────────────────────────────────────────────────

#[test]
fn with_no_list_temp_alone_is_left_out() {
    let w = world();
    for said in [w.search(), w.part("search", nobody()).expect("known")] {
        assert_eq!(said.brief, "only temp left out");
        assert_eq!(
            said.sentence,
            "The search leaves out temp alone, by keeper's own rule."
        );
        assert_eq!(
            said.lines,
            [
                "temp: never searched",
                "a file over 16 MB: not found by its meaning"
            ]
        );
    }
}

#[test]
fn a_drives_own_list_is_said_with_what_each_line_leaves() {
    let w = world();
    // The organisation's does not count then, whether it is here or not.
    w.guild.put(values(
        GUILD,
        SEARCH_KEY,
        "version = 1\n[words]\nexclude = [\"files\"]\n",
    ));
    w.write(
        SEARCH_KEY,
        "version = 1\n[words]\nexclude = [\"files/code\", \"files/old\"]\n\
         [meaning]\nexclude = [\"tag:life/health\"]\nmax_mb = 4\n",
    );
    let said = w.search();
    assert_eq!(w.part("search", away()), Ok(said.clone()));
    assert_eq!(said.brief, "2 folders and 1 tag left out");
    assert_eq!(
        said.sentence,
        "The search leaves out temp, 2 folders and 1 tag, by this drive's own list."
    );
    assert_eq!(
        said.lines,
        [
            "temp: never searched",
            "files/code: found by its name alone (2 files)",
            "files/old: found by its name alone; the drive has no such folder now",
            "tag:life/health: found by its name and words, not by its meaning (0 files)",
            "a file over 4 MB: not found by its meaning",
        ]
    );
}

#[test]
fn of_the_organisations_list_only_what_this_drive_has_is_said() {
    let w = world();
    w.guild.put(values(
        GUILD,
        SEARCH_KEY,
        "version = 1\n[words]\nexclude = [\"files/guild-only\"]\n\
         [meaning]\nexclude = [\"files/code\", \"tag:guild-only\"]\n",
    ));
    let said = w.search();
    assert_eq!(said.brief, "1 folder left out");
    assert_eq!(
        said.sentence,
        "The search leaves out temp, 1 folder, by the organisation's list, for this drive has none."
    );
    assert_eq!(
        said.lines[1..2],
        ["files/code: found by its name and words, not by its meaning (2 files)"]
    );
}

#[test]
fn a_list_that_is_not_known_is_no_empty_one() {
    let w = world();
    let why = w.part("search", away()).expect_err("not here");
    assert_eq!(why, "the organisation's list is not on this device");
    w.write(SEARCH_KEY, "version = 1\nexclude = [\"op://vault\"]\n");
    let why = w.part("search", nobody()).expect_err("broken");
    assert_eq!(why, "its document cannot be followed");
}

/// The document is there, as a blob this device has not fetched: neither the
/// drive's nor the organisation's is then said to be none.
#[test]
fn a_document_that_does_not_read_is_no_missing_one() {
    for of_the_drive in [true, false] {
        let mut w = world();
        let own = Synced::new(OWN);
        let (synced, domain) = if of_the_drive {
            (&own, OWN)
        } else {
            (&w.guild, GUILD)
        };
        let blob = json!({"blobId": format!("sha256:{:064}", 7), "byteLength": 9});
        let mut row = values(domain, SEARCH_KEY, "");
        row.insert("value".to_owned(), Value::Null);
        row.insert("value_blob".to_owned(), json!(blob.to_string()));
        synced.put(row);
        if of_the_drive {
            w.own = own.source;
        }
        let why = w.part("search", w.guild()).expect_err("not known");
        assert!(why.ends_with("document does not read here"), "{why}");
    }
}

#[test]
fn a_value_changed_between_two_readings_is_said_anew() {
    let w = world();
    let before = w.search();
    w.write(
        SEARCH_KEY,
        "version = 1\n[words]\nexclude = [\"files/code\"]\n",
    );
    let after = w.search();
    assert_ne!(before, after);
    assert_eq!(after.brief, "1 folder left out");
}

// ── The connections ───────────────────────────────────────────────────────

fn connection(provider: &str, target: &str, more: &str) -> String {
    // A broker gives GitHub's token, so its document names no secret.
    let secret = match provider {
        "github" => "",
        _ => "secret = \"op://harbour/tides\"\n",
    };
    format!(
        "version = 1\nprovider = \"{provider}\"\naccount = \"ana-at-work\"\n{secret}\
         runner = \"tidal-machine\"\ntarget = \"{target}\"\n{more}"
    )
}

#[test]
fn with_no_connection_that_is_said() {
    let said = world().connections();
    assert_eq!(said.brief, "none");
    assert_eq!(said.sentence, "No connection brings files into this drive.");
    assert!(said.lines.is_empty());
}

#[test]
fn a_connection_is_said_without_its_account_its_secret_and_its_machine() {
    let w = world();
    let code = connection(
        "github",
        "files/code",
        "include = [\"harbour/*\"]\nevery = \"1d\"\ndirection = \"in\"\n",
    );
    let papers = connection(
        "google",
        "files/google",
        "include = [\"file:tides\"]\nevery = \"1h\"\ndirection = \"both\"\ntrusted = true\n",
    );
    w.write(&key_of("code"), &code);
    w.write(&key_of("papers"), &papers);
    w.write(&key_of("typed"), &format!("{code}ana-at-work = 1\n"));
    w.write(&key_of("wrong"), &code.replace("1d", "1w"));
    let said = w.connections();
    assert_eq!(
        said.brief,
        "2 from GitHub and Google, 2 that cannot be used"
    );
    assert_eq!(
        said.sentence,
        "2 connections bring files into this drive, from GitHub and Google, and 2 cannot be used."
    );
    assert_eq!(
        said.lines[..3],
        [
            "code: GitHub into files/code, once a day, one way; what it brings counts as outside content",
            "papers: Google into files/google, every hour, both ways",
            "typed: cannot be used, a connection has no such key",
        ]
    );
    assert!(said.lines[3].starts_with("wrong: cannot be used, every: "));
}

#[test]
fn another_domain_is_not_answered_for() {
    let w = world();
    for part in parts(SERVER, vec![w.own.clone()], nobody()) {
        for (server, domain) in [(SERVER, GUILD), ("https://other.example/", OWN)] {
            let why = part.reads.now(server, domain).expect_err("not held");
            assert!(!why.contains(domain), "{why}");
        }
    }
}
