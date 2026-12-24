//! What a drive leaves out of the search, seen and changed (E02-REQ-25): over a
//! real replica for what is counted, and between two devices and the server in
//! memory for what is written.

use std::path::Path;
use std::sync::Arc;

use keeper_ports::{Rejection, Replica, ReplicaSpec, RowOp, Source, Unit};
use keeper_replica::SyncularReplica;
use keeper_settings::left_out::{
    change, read, rules, SearchLeaves as Leaves, SearchLeftOutChange as Change,
    SearchLeftOutFrom as From, SearchLeftOutVm,
};
use keeper_settings::publish::{send_waiting, Target};
use keeper_settings_api::search::{SearchDoc, SEARCH_KEY};
use keeper_settings_api::write::DomainKind;
use keeper_testkit::hub::{Hub, HubReplica};
use serde_json::{json, Map, Value};

fn target<'a>(source: &'a Source, kind: DomainKind, waiting: &'a Path) -> Target<'a> {
    Target {
        source,
        kind,
        delegated: &[],
        domains: &["own", "crew", "makidrive"],
        removed: false,
        waiting,
    }
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(object) => object,
        _ => unreachable!("an object literal"),
    }
}

fn upsert(table: &str, values: Value) -> RowOp {
    RowOp::Upsert {
        table: table.to_owned(),
        values: object(values),
        base_version: None,
    }
}

fn document(domain: &str, text: &str) -> Value {
    json!({
        "key": SEARCH_KEY, "dir": domain, "value": json!(text).to_string(), "value_blob": null,
        "revision": 1, "issuer": "admin", "updated_at_ms": 1, "author_actor": "admin",
        "author_client": "admin",
    })
}

fn line(line: &str, leaves: Leaves) -> Change {
    Change::Line {
        line: line.to_owned(),
        leaves,
    }
}

fn lines(vm: &SearchLeftOutVm) -> Vec<(&str, Leaves, Option<u32>)> {
    let lines = vm.lines.iter();
    lines
        .map(|line| (line.line.as_str(), line.leaves, line.files))
        .collect()
}

// ── What is counted ───────────────────────────────────────────────────────

fn id(n: u32) -> String {
    format!("01JF{n:022}")
}

fn entry(n: u32, parent: u32, name: &str, kind: &str, life: &str) -> RowOp {
    upsert(
        "files_entries",
        json!({
            "id": id(n), "domain": "own", "drive_key": "own/main", "parent_id": id(parent),
            "name": name, "name_fold": name.to_lowercase(), "kind": kind, "content_id": null,
            "size": null, "media_type": null, "mtime_ms": 1, "mode": "normal", "revision": "1",
            "lifecycle": life, "created_event_id": "e", "updated_event_id": "e",
            "updated_seq": "1", "author_actor": "ana", "author_client": "dev1",
        }),
    )
}

/// ana's drive: 2 files in `temp`, 3 under `files/code`, one of them deeper, one
/// in `files`; the folder `code` is the map's node 50, and a file of it has the
/// tag `life/health/sleep`.
fn drive(dir: &Path) -> Source {
    let replica = SyncularReplica::open(ReplicaSpec {
        database: "own".to_owned(),
        path: dir.join("own.sqlite"),
        client_id: Some("ana.1".to_owned()),
        link: None,
        units: Vec::new(),
        watch_presence: None,
    })
    .expect("a replica");
    let mut ops = vec![
        entry(1, 1, "main", "dir", "live"),
        entry(2, 1, "temp", "dir", "live"),
        entry(3, 1, "files", "dir", "live"),
        entry(4, 3, "Code", "dir", "live"),
        entry(5, 4, "deeper", "dir", "live"),
    ];
    for (n, parent, life) in [
        (10, 2, "live"),
        (11, 2, "live"),
        (12, 3, "live"),
        (13, 4, "live"),
        (14, 4, "live"),
        (15, 5, "live"),
        (16, 4, "deleted"),
    ] {
        ops.push(entry(n, parent, &format!("{n}.md"), "file", life));
    }
    for (node, entry, kind) in [
        (50, 4, "Collection"),
        (51, 13, "Resource"),
        (52, 2, "Collection"),
    ] {
        ops.push(upsert(
            "kg_file_refs",
            json!({"entry_id": id(entry), "graph": "own", "node_id": id(node), "node_kind": kind}),
        ));
    }
    ops.push(upsert(
        "kg_tags",
        json!({"graph": "own", "id": id(60), "text": "life/health/sleep", "label": null,
               "revision": "1", "created_event_id": "e", "updated_event_id": "e",
               "author_actor": "server", "author_client": "server"}),
    ));
    ops.push(upsert(
        "kg_node_tags",
        json!({"graph": "own", "id": id(61), "node_id": id(51), "tag_id": id(60),
               "created_event_id": "e", "author_actor": "server", "author_client": "server"}),
    ));
    replica.mutate(ops).expect("rows");
    Source {
        database: "own".to_owned(),
        replica: Arc::new(replica),
        actor: "ana".to_owned(),
        client: "ana.1".to_owned(),
    }
}

const LINES: &str = "version = 1\n[words]\nexclude = [\"files/gone\"]\n\
     [meaning]\nexclude = [\"files/code\", \"tag:life/health\"]\nmax_mb = 4\n";

#[test]
fn each_line_says_how_many_files_it_leaves_out() {
    let dir = tempfile::tempdir().expect("a directory");
    let source = drive(dir.path());
    let to = target(&source, DomainKind::Personal, dir.path());
    let bare = read(&to, "Mine", None, None).expect("reads");
    assert_eq!(bare.from, From::Nobody);
    assert_eq!(lines(&bare), [("temp", Leaves::Nothing, Some(2))]);
    assert_eq!((bare.max_mb, bare.fixed, bare.said), (16, None, None));

    let row = upsert("config_values", document("own", LINES));
    source.replica.mutate(vec![row]).expect("rows");
    let own = read(&to, "Mine", None, None).expect("reads");
    assert_eq!(own.from, From::Drive);
    assert_eq!(
        lines(&own),
        [
            ("temp", Leaves::Nothing, Some(2)),
            ("files/gone", Leaves::Name, None),
            ("files/code", Leaves::Words, Some(3)),
            ("tag:life/health", Leaves::Words, Some(1)),
        ]
    );
    assert_eq!(own.max_mb, 4);

    // The index of the notes is told the files of a tag of the map, too.
    let told = rules(&source, None).expect("rules");
    let doc = SearchDoc::parse(&told.document).expect("a document");
    assert_eq!(doc.lines().count(), 3);
    let tagged: Vec<_> = told.tagged.into_iter().collect();
    assert_eq!(tagged, [("files/Code/13.md".to_owned(), Leaves::Words)]);

    // A stone's folder.
    let place = |node: u32| {
        let vm = read(&to, "Mine", None, Some(&id(node))).expect("reads");
        vm.place
    };
    let code = place(50).expect("a folder");
    assert_eq!((code.folder.as_str(), code.files), ("files/Code", 3));
    assert_eq!((code.leaves, code.above), (Leaves::Words, None));
    assert_eq!(place(52).expect("temp").leaves, Leaves::Nothing);
    assert_eq!(place(51), None, "a file is no folder");
    let row = upsert(
        "config_values",
        document("own", "version = 1\n[words]\nexclude = [\"files\"]\n"),
    );
    source.replica.mutate(vec![row]).expect("rows");
    let code = place(50).expect("a folder");
    let above = code.above.expect("the folder above it");
    assert_eq!((code.leaves, above.line.as_str()), (Leaves::Name, "files"));
    assert_eq!(above.files, Some(4));

    // One nobody can follow says so, and is not taken for an empty one.
    let row = upsert("config_values", document("own", "version = 1\n[wrds]\n"));
    source.replica.mutate(vec![row]).expect("rows");
    // It is changed no more than it is followed: nothing would be left of it.
    let broken = read(&to, "Mine", None, None).expect("reads");
    let fixed = broken.fixed.expect("why");
    assert!(fixed.contains("follows none of it"), "{fixed}");
    let more = change(&to, None, &line("files", Leaves::Name), 7).expect("answers");
    assert_eq!(more, Some(fixed));
    assert_eq!(rules(&source, None), None);
    source.replica.close();
    source.replica.join();
}

/// INV-2: a text from outside is counted with the file it stands beside, in a
/// folder's number and in a tag's (E12 S4, D-95).
#[test]
fn a_text_from_outside_is_counted_with_its_file() {
    let dir = tempfile::tempdir().expect("a directory");
    let source = drive(dir.path());
    let to = target(&source, DomainKind::Personal, dir.path());
    let counted = |author: &str| {
        let mut text = entry(17, 4, "13.outside.md", "file", "live");
        if let RowOp::Upsert { values, .. } = &mut text {
            values.insert("author_actor".to_owned(), json!(author));
        }
        source.replica.mutate(vec![text]).expect("rows");
        let own = read(&to, "Mine", None, None).expect("reads");
        let counts: Vec<Option<u32>> = own.lines.iter().map(|line| line.files).collect();
        counts[2..].to_vec()
    };
    let brings = "version = 1\nprovider = \"google\"\naccount = \"ana\"\n\
        secret = \"op://connections/ana\"\ninclude = [\"file:doc\"]\nrunner = \"runner-1\"\n\
        target = \"files/code\"\ndirection = \"both\"\n";
    let mut connection = object(document("own", brings));
    connection.insert("key".to_owned(), json!("connections/papers.toml"));
    let rows = vec![
        upsert("config_values", document("own", LINES)),
        upsert("config_values", Value::Object(connection)),
        upsert(
            "actors",
            json!({
                "id": "ana", "kind": "person", "display_name": "Ana", "family": null,
                "dir": "own", "created_at_ms": 1, "author_actor": "server",
                "author_client": "server",
            }),
        ),
        // The import gave it a node with the tag its file has.
        upsert(
            "kg_file_refs",
            json!({"entry_id": id(17), "graph": "own", "node_id": id(53),
                   "node_kind": "Resource"}),
        ),
        upsert(
            "kg_node_tags",
            json!({"graph": "own", "id": id(62), "node_id": id(53), "tag_id": id(60),
                   "created_event_id": "e", "author_actor": "server", "author_client": "server"}),
        ),
    ];
    source.replica.mutate(rows).expect("rows");
    assert_eq!(counted("connection-own"), [Some(3), Some(1)]);
    assert_eq!(counted("ana"), [Some(4), Some(2)], "a person's own file");
    source.replica.close();
    source.replica.join();
}

// ── What is written ───────────────────────────────────────────────────────

struct Device {
    source: Source,
    replica: Arc<HubReplica>,
    waiting: tempfile::TempDir,
    kind: DomainKind,
}

impl Device {
    fn new(hub: &Hub, database: &str, client: &str, kind: DomainKind) -> Self {
        let (source, replica) = hub.source(database, "ana", client);
        let unit = Unit::of("dir", database);
        replica.subscribe(unit).expect("a unit");
        let device = Self {
            source,
            replica,
            waiting: tempfile::tempdir().expect("a directory"),
            kind,
        };
        device.sync();
        device
    }

    fn sync(&self) {
        Replica::sync_now(self.replica.as_ref());
    }

    fn change(&self, general: Option<&Self>, one: &Change) -> Option<String> {
        let to = target(&self.source, self.kind, self.waiting.path());
        let general = general.map(|general| general.source.replica.as_ref());
        change(&to, general, one, 7).expect("answers")
    }

    fn vm(&self, general: Option<&Self>) -> SearchLeftOutVm {
        let to = target(&self.source, self.kind, self.waiting.path());
        let general = general.map(|general| general.source.replica.as_ref());
        read(&to, "Mine", general, None).expect("reads")
    }

    fn lines(&self) -> Vec<(String, Leaves)> {
        let vm = self.vm(None);
        let lines = vm.lines.into_iter().skip(1);
        lines.map(|line| (line.line, line.leaves)).collect()
    }
}

/// The server's document of `hub`'s domain.
fn stored(hub: &Hub) -> Option<SearchDoc> {
    let rows = hub.rows("config_values");
    let row = rows.iter().find(|row| row["key"] == SEARCH_KEY)?;
    let text: String = serde_json::from_str(row["value"].as_str()?).ok()?;
    SearchDoc::parse(&text).ok()
}

#[test]
fn the_owner_s_change_is_the_drive_s_document_on_every_device() {
    let hub = Hub::new();
    let one = Device::new(&hub, "own", "ana.1", DomainKind::Personal);
    let two = Device::new(&hub, "own", "ana.2", DomainKind::Personal);
    assert_eq!(one.change(None, &line("files/code", Leaves::Words)), None);
    two.sync();
    assert_eq!(two.lines(), [("files/code".to_owned(), Leaves::Words)]);
    assert_eq!(two.vm(None).from, From::Drive);
    assert_eq!(two.change(None, &line("tag:Life", Leaves::Name)), None);
    assert_eq!(two.change(None, &Change::MaxMb { max_mb: 2 }), None);
    one.sync();
    assert_eq!(one.vm(None).max_mb, 2);
    assert_eq!(
        one.lines(),
        [
            ("tag:life".to_owned(), Leaves::Name),
            ("files/code".to_owned(), Leaves::Words)
        ]
    );
    // Taken out again.
    assert_eq!(one.change(None, &line("files/code", Leaves::All)), None);
    assert_eq!(one.lines(), [("tag:life".to_owned(), Leaves::Name)]);
    // No row but the document's is written: no file goes.
    assert!(hub.rows("files_entries").is_empty());
    assert_eq!(hub.rows("config_values").len(), 1);
}

/// The general domain's document holds where the drive has none, and is what a
/// drive's own begins with. Nobody changes the general one here.
#[test]
fn a_drive_s_own_list_begins_with_the_general_one() {
    let (hub, everyone) = (Hub::new(), Hub::new());
    let general_text = "version = 1\n[meaning]\nexclude = [\"files/code\"]\nmax_mb = 8\n";
    everyone.put("config_values", object(document("makidrive", general_text)));
    let general = Device::new(&everyone, "makidrive", "ana.1", DomainKind::General);
    let own = Device::new(&hub, "own", "ana.1", DomainKind::Personal);
    let before = own.vm(Some(&general));
    assert_eq!((before.from, before.max_mb), (From::General, 8));
    assert_eq!(before.lines.len(), 2);
    let scans = line("files/scans", Leaves::Name);
    assert_eq!(own.change(Some(&general), &scans), None);
    let after = own.vm(Some(&general));
    assert_eq!((after.from, after.max_mb), (From::Drive, 8));
    assert_eq!(after.lines.len(), 3);

    let fixed = general.vm(None).fixed.expect("it is fixed");
    assert!(fixed.contains("Only the operator"), "{fixed}");
    assert_eq!(general.change(None, &scans), Some(fixed));
    assert_eq!(everyone.rows("config_values").len(), 1);
}

#[test]
fn what_may_not_be_changed_says_why_and_writes_nothing() {
    let hub = Hub::new();
    let device = Device::new(&hub, "crew", "ana.1", DomainKind::Group);
    for (one, why) in [
        (line("temp", Leaves::All), "temp is never searched"),
        (line("99-temp/a", Leaves::Words), "temp is never searched"),
        (line("/files", Leaves::Name), "Name a folder"),
        (line("", Leaves::Name), "Name a folder"),
        (line("files/own", Leaves::Name), "names a drive"),
        (Change::MaxMb { max_mb: 0 }, "1 to 1024"),
    ] {
        let said = device.change(None, &one).expect("a reason");
        assert!(said.contains(why), "{one:?}: {said}");
    }
    assert!(hub.rows("config_values").is_empty());

    // Whose drive a group's is the server says.
    let code = "config.writer_refused";
    hub.refuse_writes("config_values", SEARCH_KEY, Rejection::new(code, code));
    assert_eq!(device.change(None, &line("files", Leaves::Name)), None);
    device.sync();
    let vm = device.vm(None);
    let said = vm.said.expect("a reason");
    assert!(said.contains("Only the owner of this drive"), "{said}");
    assert_eq!(vm.lines.len(), 1, "the list is as it was");
    assert_eq!(stored(&hub), None);
}

/// A drive of which nobody knows yet whether the organisation's list holds for it
/// is not changed: that list would be left behind for good.
#[test]
fn nothing_is_changed_before_the_general_list_is_here() {
    let (hub, everyone) = (Hub::new(), Hub::new());
    let own = Device::new(&hub, "own", "ana.1", DomainKind::Personal);
    let (general, _) = everyone.source("makidrive", "ana", "ana.1");
    let to = target(&own.source, own.kind, own.waiting.path());
    let general = Some(general.replica.as_ref());
    let vm = read(&to, "Mine", general, None).expect("reads");
    let fixed = vm.fixed.expect("why");
    assert!(fixed.contains("not on this device yet"), "{fixed}");
    let said = change(&to, general, &line("files", Leaves::Name), 7);
    assert_eq!(said.expect("answers"), Some(fixed));
    assert_eq!(rules(&own.source, general), None);
    assert!(hub.rows("config_values").is_empty());
}

/// Without a link it waits, and is written once there is one.
#[test]
fn a_change_made_offline_waits() {
    let hub = Hub::new();
    let device = Device::new(&hub, "own", "ana.1", DomainKind::Personal);
    device.replica.set_online(false);
    assert_eq!(device.change(None, &line("files", Leaves::Words)), None);
    assert_eq!(device.change(None, &line("wiki", Leaves::Name)), None);
    let vm = device.vm(None);
    assert_eq!(vm.lines.len(), 3, "both changes are shown");
    let said = vm.said.expect("it waits");
    assert_eq!(said, "Waiting. It is saved when this device is online.");
    assert_eq!(stored(&hub), None);
    device.replica.set_online(true);
    device.sync();
    send_waiting(&device.source, device.waiting.path(), 8).expect("sent");
    device.sync();
    let stored = stored(&hub).expect("the document");
    assert_eq!(stored.lines().count(), 2);
    let vm = device.vm(None);
    assert_eq!((vm.said, vm.saving), (None, false));
}
