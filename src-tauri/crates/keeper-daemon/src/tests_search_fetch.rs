//! Story 5.9 of the river's search: a note that is only on the server is found
//! by its text (E05-REQ-19), and source code after the notes (E11-REQ-28), over
//! a real `Hq`, a real replica file, and a server that grants, refuses and
//! serves blobs over real sockets. The drive is fictional.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keeper_hq_client::Hq;
use keeper_ports::{LinkState, Opener, Replica, ReplicaError, ReplicaSpec, RowOp};
use keeper_testkit::blob_id;
use keeper_testkit::scripted::Scripted;
use keeper_testkit::store::StandIn;
use serde_json::{json, Value};

use crate::desktop::Shell;
use crate::test_support::{holding_tgdrive_at, keeperd_over, Discovers};
use crate::tests_replicas::{keep_tgdrive, private_dir};
use crate::tests_search::{
    a_drive, core, entry, eventually, insert, shown, Ports, DB, LEASE, LOOSE,
};
use crate::Core;

/// Phrases that stand only inside the two notes of [`a_drive`].
const IN_LEASE: &str = "\"two months of rent\"";
const IN_LOOSE: &str = "\"wraca na konto\"";

/// Real replicas whose link is told, and the ones opened so far.
#[derive(Default)]
pub(crate) struct Linked(Mutex<Vec<Arc<Scripted>>>);

impl Opener for Linked {
    fn open(&self, spec: ReplicaSpec) -> Result<Arc<dyn Replica>, ReplicaError> {
        let replica = keeper_replica::SyncularOpener.open(ReplicaSpec { link: None, ..spec })?;
        let replica = Arc::new(Scripted::linked(replica));
        self.0.lock().unwrap().push(Arc::clone(&replica));
        Ok(replica)
    }
    fn remove(&self, replica: &Path) -> std::io::Result<()> {
        keeper_replica::SyncularOpener.remove(replica)
    }
}

impl Linked {
    pub(crate) fn last(&self) -> Arc<Scripted> {
        let opened = self.0.lock().unwrap();
        Arc::clone(opened.last().expect("a replica"))
    }
}

/// A paired device that holds the drive's rows and none of its files, which the
/// server has.
struct World {
    dir: tempfile::TempDir,
    server: StandIn,
    discovers: Arc<Discovers>,
    opener: Arc<Linked>,
    hq: Arc<Hq>,
}

impl World {
    /// [`a_drive`] with `more` files, each of its text, and what `seed` writes
    /// into the replica.
    async fn new(more: &[(&str, &str, &str)], seed: impl FnOnce(&rusqlite::Connection)) -> Self {
        let dir = private_dir();
        let server = StandIn::start("tgdrive");
        let url = server.server_url();
        keep_tgdrive(dir.path(), &url);
        for text in [LEASE.3, LOOSE.3]
            .into_iter()
            .chain(more.iter().map(|m| m.2))
        {
            server.seed(text.as_bytes());
        }
        let rows: Vec<Value> = more
            .iter()
            .map(|(id, name, text)| entry(id, "root1", name, Some(text)))
            .collect();
        let discovers = Discovers::open();
        discovers.keep_files_at(server.store_origin());
        let opener = Arc::new(Linked::default());
        let hq = holding_tgdrive_at(
            (&url, server.token()),
            dir.path(),
            |replica| {
                a_drive(replica, &rows);
                seed(&rusqlite::Connection::open(replica).expect("the replica"));
            },
            Arc::clone(&discovers) as Arc<dyn keeper_hq_client::routes::Routes>,
            Arc::clone(&opener) as Arc<dyn Opener>,
            Arc::new(keeper_hq_client::signin::NoAccount),
        )
        .await;
        assert!(
            eventually(|| hq.domain_link("tgdrive").is_some()).await,
            "linked"
        );
        Self {
            dir,
            server,
            discovers,
            opener,
            hq,
        }
    }

    /// A core of its own over the drive.
    fn core(&self) -> (Core, Arc<Ports>) {
        let (core, ports) = (core(), Ports::over(Some(Arc::clone(&self.hq))));
        self.bind(&core, &ports);
        (core, ports)
    }

    fn bind(&self, core: &Core, ports: &Arc<Ports>) {
        let shell = Arc::clone(ports) as Arc<dyn Shell>;
        assert!(core
            .bind_if_changed(self.dir.path(), &shell)
            .expect("binds"));
    }

    async fn ask(&self, core: &Core, text: &str) -> Value {
        let server = keeper_ports::server::ServerUrl::parse(&self.server.server_url())
            .unwrap()
            .unwrap();
        let target = json!({"server": server.as_str(), "domain": "tgdrive"});
        let asked = json!({"target": target, "text": text});
        let answer = core.local().call("graph.search", asked).await;
        answer.unwrap_or_else(|_| json!({"hits": [], "index": {}}))
    }

    /// Waits until `text` finds `name`.
    async fn until(&self, core: &Core, text: &str, name: &str) {
        self.until_found(core, text, &[name]).await;
    }

    /// Waits until `text` finds just `names`.
    async fn until_found(&self, core: &Core, text: &str, names: &[&str]) {
        let began = Instant::now();
        loop {
            let found = self.ask(core, text).await;
            if shown(&found) == names {
                return;
            }
            assert!(began.elapsed() < Duration::from_secs(15), "{text}: {found}");
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }

    /// Waits until the index has asked for every text.
    async fn until_built(&self, core: &Core) {
        let began = Instant::now();
        while self.ask(core, "x").await["index"]["words"] != "ready" {
            assert!(began.elapsed() < Duration::from_secs(15), "never built");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// The entries whose download was asked for, in order.
    fn grants(&self) -> Vec<String> {
        let asked = self.server.bodies().into_iter();
        let asked = asked.filter(|(path, _)| path.ends_with("/files/download-grant"));
        asked
            .map(|(_, body)| {
                let body: Value = serde_json::from_slice(&body).expect("a question");
                body["entry_id"].as_str().expect("an entry").to_owned()
            })
            .collect()
    }

    fn grants_of(&self, entry: &str) -> usize {
        self.grants().iter().filter(|asked| *asked == entry).count()
    }

    /// `text` is the drive's list of what its search leaves out, as a sync brings
    /// it: a change made here counts once the server took it.
    fn leave_out(&self, text: &str) {
        let server = keeper_ports::server::ServerUrl::parse(&self.server.server_url());
        let server = server.unwrap().unwrap();
        let file = keeper_hq_client::databases::replica(self.dir.path(), &server, DB, "ana");
        let db = rusqlite::Connection::open(file).expect("the replica");
        db.busy_timeout(Duration::from_secs(5)).expect("waits");
        db.execute("DELETE FROM config_values", [])
            .expect("no other");
        let row = json!({
            "key": "drive/search.toml", "dir": DB, "value": json!(text).to_string(),
            "value_blob": null, "revision": 1, "issuer": "ana", "updated_at_ms": 1,
            "author_actor": "ana", "author_client": "dev1",
        });
        insert(&db, "config_values", &row);
        // And something moved.
        self.write(entry("dir1", "root1", "notes", None));
    }

    fn state(&self) -> PathBuf {
        self.hq.files_state("tgdrive").expect("a place").1
    }

    /// Every file under the device's copies of the server but the replica's own
    /// and the index's.
    fn bodies(&self) -> Vec<PathBuf> {
        fn walk(dir: &Path, found: &mut Vec<PathBuf>) {
            for item in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                match item.path().is_dir() {
                    true => walk(&item.path(), found),
                    false => found.push(item.path()),
                }
            }
        }
        let mut found = Vec::new();
        walk(&self.dir.path().join("hq/servers"), &mut found);
        found.retain(|file| file.components().any(|part| part.as_os_str() == "cache"));
        found
    }

    /// `row` as the server brings it.
    fn write(&self, row: Value) {
        self.write_all(vec![("files_entries", row)]);
    }

    /// Rows of several tables, in one commit.
    fn write_all(&self, rows: Vec<(&str, Value)>) {
        let ops = rows.into_iter().map(|(table, row)| {
            let Value::Object(values) = row else {
                unreachable!()
            };
            RowOp::Upsert {
                table: table.to_owned(),
                values,
                base_version: None,
            }
        });
        self.hq.sources()[0]
            .replica
            .mutate(ops.collect())
            .expect("the rows");
    }
}

const PAGE: (&str, &str, &str) = (
    "page",
    "strona.html",
    "<html><body><p>Latarnia na stronie.</p></body></html>",
);
const CODE: (&str, &str, &str) = ("code", "main.rs", "fn lighthouse_of_code() {}");
const TABLE: (&str, &str, &str) = ("table", "ceny.csv", "latarnia,12\nmolo,7\n");

/// E05-REQ-19, E11-REQ-28: through keeperd, a note and a plain text that are only
/// on the server are found by what they say, with no further act of the person,
/// and after them a source file. A page of HTML and a table stay where they are,
/// whatever their type says, and no byte of them is asked for.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn notes_that_are_only_on_the_server_are_found_by_their_text() {
    let w = World::new(&[PAGE, CODE, TABLE], |db| {
        let typed =
            "UPDATE files_entries SET media_type = 'text/plain' WHERE id IN ('code', 'page')";
        db.execute(typed, []).expect("typed");
    })
    .await;
    let keeperd = keeperd_over(w.dir.path(), Arc::clone(&w.hq), &[]).await;
    let core = Arc::clone(keeperd.inner());
    w.until(&core, IN_LEASE, "The flat").await;
    w.until(&core, IN_LOOSE, LOOSE.2).await;
    w.until(&core, "\"lighthouse of\"", CODE.1).await;
    assert!(eventually(|| !core.search.fetches()).await, "it ends");
    let mut asked = w.grants();
    assert_eq!(asked.pop().as_deref(), Some(CODE.0), "after the notes");
    asked.sort();
    assert_eq!(asked, [LEASE.0, LOOSE.0]);
    for (_, _, text) in [PAGE, TABLE] {
        assert_eq!(w.server.gets_of(&blob_id(text.as_bytes())), 0);
    }
    for unseen in ["\"latarnia na stronie\"", "molo"] {
        let found = w.ask(&core, unseen).await;
        assert_eq!(shown(&found), [""; 0], "{unseen}");
    }
    // In the drive's cache, as whatever is fetched, and nowhere else.
    assert_eq!(w.bodies().len(), 3);
    let files = crate::ports::open_files_here(&w.hq, "tgdrive").expect("opens");
    for (id, _, _, text) in [LEASE, LOOSE] {
        let content = blob_id(text.as_bytes());
        let held = files.held_bytes(id, &content, text.len() as u64);
        assert_eq!(held.expect("reads").as_deref(), Some(text.as_bytes()));
    }
    drop(core);
    drop(keeperd.stop().await);
}

/// The folders of a drive's repositories, and two files in them.
fn repositories(db: &rusqlite::Connection) {
    for row in [
        entry("files", "root1", "files", None),
        entry("code", "files", "code", None),
        entry("tide", "code", "tide", None),
        entry("main", "tide", "main.rs", Some(MAIN)),
        entry("query", "tide", "query.sql", Some(QUERY)),
    ] {
        insert(db, "files_entries", &row);
    }
}
const MAIN: &str = "fn main() {\n    let berth = readTheMooring();\n}\n";
const QUERY: &str = "SELECT mooring FROM berths;\n";
const LEFT_OUT: &str = "version = 1\n[words]\nexclude = [\"files/code\"]\n";

/// E11-REQ-28, the switch: once the drive's list leaves its repositories out,
/// what was indexed of them goes and nothing of them is fetched, also a file
/// that comes later. Taken out of the list again, they are found as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn source_code_that_is_left_out_goes_and_is_not_fetched() {
    let w = World::new(&[], repositories).await;
    let later = "-- the mooring that came later\n";
    for text in [MAIN, QUERY, later] {
        w.server.seed(text.as_bytes());
    }
    let (core, _ports) = w.core();
    w.until(&core, "\"let berth\"", "main.rs").await;
    w.until(&core, "\"mooring from\"", "query.sql").await;
    assert!(eventually(|| !core.search.fetches()).await, "it ends");
    assert_eq!(w.grants().len(), 4);
    let found = w.ask(&core, "mooring").await;
    assert_eq!(shown(&found).len(), 2, "a name is found by its words");

    w.leave_out(LEFT_OUT);
    w.until_found(&core, "mooring", &[]).await;
    w.until(&core, "main", "main.rs").await;
    w.write(entry("later", "tide", "later.sql", Some(later)));
    w.until(&core, "later", "later.sql").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(w.grants().len(), 4, "nothing more is asked for");
    let held = rusqlite::Connection::open(index_of(&w)).expect("the index");
    let count = |sql: &str| held.query_row(sql, [], |row| row.get::<_, i64>(0));
    assert_eq!(count("SELECT count(*) FROM code"), Ok(0));
    assert_eq!(count("SELECT count(*) FROM passages"), Ok(2), "the notes'");
    w.until(&core, IN_LEASE, "The flat").await;

    w.leave_out("version = 1\n");
    w.until(&core, "\"came later\"", "later.sql").await;
    w.until(&core, "\"let berth\"", "main.rs").await;
    assert_eq!(w.grants().len(), 5, "the others are on this device");
    core.stop_search();
}

/// And what waited to be fetched then waits no more.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn source_code_that_waits_is_let_go_with_the_switch() {
    let w = World::new(&[], repositories).await;
    for text in [MAIN, QUERY] {
        w.server.seed(text.as_bytes());
    }
    w.server.set_reachable(false);
    let (core, _ports) = w.core();
    w.until_built(&core).await;
    assert!(eventually(|| w.grants().len() == 1).await, "it is asked");
    let of_a_note = |asked: &String| [LEASE.0, LOOSE.0].contains(&asked.as_str());
    assert!(w.grants().iter().all(of_a_note), "for a note first");
    w.leave_out(LEFT_OUT);
    let index = index_of(&w);
    let texts = || {
        let db = rusqlite::Connection::open(&index).expect("the index");
        db.query_row("SELECT count(*) FROM texts", [], |row| row.get::<_, i64>(0))
    };
    assert!(eventually(|| texts() == Ok(2)).await, "the notes' alone");
    w.server.set_reachable(true);
    core.search.skip(Duration::from_secs(600));
    w.until(&core, IN_LEASE, "The flat").await;
    w.until(&core, IN_LOOSE, LOOSE.2).await;
    assert!(eventually(|| !core.search.fetches()).await, "it ends");
    assert!(w.grants().iter().all(of_a_note), "{:?}", w.grants());
    core.stop_search();
}

fn index_of(w: &World) -> PathBuf {
    let server = keeper_ports::server::ServerUrl::parse(&w.server.server_url());
    let server = server.unwrap().unwrap();
    keeper_hq_client::databases::search_index(w.dir.path(), &server, DB, "ana")
}

/// E11-REQ-28, a phone: it links nothing that keeps an index or fetches for one,
/// this module neither. `check:ios-graph` and `check:android-graph` say the same
/// of the whole app.
#[test]
fn a_phone_has_no_index_and_fetches_nothing_for_one() {
    let manifest = include_str!("../Cargo.toml");
    let of = |line: &str| {
        let before = &manifest[..manifest.find(line).expect("a dependency")];
        let at = before.rfind("\n[").expect("a table") + 1;
        before[at..].lines().next().unwrap_or_default().to_owned()
    };
    let computers =
        "[target.'cfg(any(target_os = \"macos\", target_os = \"linux\"))'.dependencies]";
    assert_eq!(of("\nkeeper-search = "), computers);
    assert_eq!(manifest.matches("\nkeeper-search = ").count(), 1);
    let library = include_str!("lib.rs");
    let module = library.find("\nmod search;").expect("the module");
    let gate = library[..module].lines().last();
    let computers = "#[cfg(any(target_os = \"macos\", target_os = \"linux\"))]";
    assert_eq!(gate, Some(computers));
}

/// The files state of the world, with a clock that is so many minutes ahead.
fn ahead(w: &World, minutes: i64) -> keeper_files::Files {
    let probes = keeper_files::local::Probes::default();
    let now = Arc::clone(&probes.clock);
    crate::ports::open_files_here(&w.hq, "tgdrive")
        .expect("opens")
        .with_probes(keeper_files::local::Probes {
            clock: Arc::new(move || now() + minutes * 60_000),
            ..probes
        })
}

fn tidy(w: &World, minutes: i64) -> usize {
    ahead(w, minutes).tidy(&|| true).expect("tidies")
}

/// E05-REQ-22: a version of a fetched note that no file has any more goes an
/// hour later. One that a twin still has, one that came back and one that
/// somebody opened stay, and so does every version of today.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_old_version_of_a_fetched_note_goes_an_hour_later() {
    const OLD: &str = "Pierwsza latarnia.";
    const SEEN: &str = "Pokazana latarnia.";
    let notes = [
        ("draft", "a.md", OLD),
        ("twin", "b.md", OLD),
        ("seen", "c.md", SEEN),
        ("gone", "d.md", "Zbędna latarnia."),
    ];
    let w = World::new(&notes, |db| {
        for scopes in [json!({"files_domain": DB}), json!({"files_drive": "tgdrive/tg"})] {
            let scopes = scopes.to_string();
            db.execute(
                "INSERT INTO _syncular_units(id, scopes, status, cursor) VALUES (?1, ?1, 'active', NULL)",
                [scopes],
            )
            .expect("a unit");
        }
    })
    .await;
    let (core, ports) = w.core();
    assert!(eventually(|| w.bodies().len() == 5).await, "all are here");
    assert!(eventually(|| !core.search.fetches()).await, "it ends");
    let at = |text: &str| {
        ahead(&w, 0)
            .cache()
            .path(&blob_id(text.as_bytes()))
            .unwrap()
    };
    let mut revision = 1;
    let mut revised = |id: &str, name: &str, text: &str| {
        w.server.seed(text.as_bytes());
        let mut row = entry(id, "root1", name, Some(text));
        revision += 1;
        row["revision"] = json!(revision.to_string());
        w.write(row);
    };
    let tidy = |minutes| tidy(&w, minutes);

    // Somebody opens one: it is theirs, and its next version is not.
    let theirs = ports.open_files_to_fetch(&w.hq, "tgdrive").expect("opens");
    let seen = keeper_files::Target::Entry("seen".to_owned());
    let got = tokio::task::spawn_blocking(move || theirs.get(&seen, &mut |_| {}));
    assert!(!got.await.unwrap().expect("opened").fetched);

    revised("draft", "a.md", "Druga latarnia.");
    revised("seen", "c.md", "Druga pokazana latarnia.");
    let mut row = entry("gone", "root1", "d.md", Some(notes[3].2));
    row["lifecycle"] = json!("deleted");
    w.write(row);
    w.until(&core, "\"druga latarnia\"", "a.md").await;
    w.until(&core, "\"druga pokazana\"", "c.md").await;
    let fetched = w.grants().len();

    // The deleted one is only marked at first. The twin still has the draft's.
    assert_eq!((tidy(0), tidy(59)), (0, 0));
    assert!(at(notes[3].2).exists());
    // While the drive is away its rows may say less than there is.
    w.opener.last().set_link(LinkState::Offline);
    assert_eq!(tidy(61), 0);
    w.opener.last().set_link(LinkState::Connected);
    assert_eq!(ahead(&w, 61).tidy(&|| false).expect("stops"), 0);
    assert_eq!((tidy(61), tidy(600)), (1, 0));
    assert!(!at(notes[3].2).exists() && at(OLD).exists());

    // It came back before the hour was over, and the hour begins anew.
    revised("twin", "b.md", "Trzecia latarnia.");
    w.until(&core, "\"trzecia latarnia\"", "b.md").await;
    assert_eq!(tidy(600), 0);
    revised("twin", "b.md", OLD);
    w.until(&core, "\"pierwsza latarnia\"", "b.md").await;
    assert_eq!(tidy(630), 0);
    revised("twin", "b.md", "Trzecia latarnia.");
    w.until(&core, "\"trzecia latarnia\"", "b.md").await;
    assert_eq!((tidy(661), tidy(720)), (0, 0));
    // Nor was it, by a clock that is set back.
    assert_eq!((tidy(600), tidy(659), tidy(661)), (0, 0, 1));

    assert!(!at(OLD).exists() && at(SEEN).exists());
    // LEASE, LOOSE, the three of today and the one that was opened.
    assert_eq!(w.bodies().len(), 6);
    w.until(&core, IN_LEASE, "The flat").await;
    assert_eq!(w.grants().len(), fetched + 1, "nothing is fetched twice");
    core.stop_search();
}

/// A note the server refuses brings nothing, so what is here of its bytes is
/// somebody's, who opened another note that has them; and of a transfer that was
/// cut nothing stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_note_takes_nobody_s_body_and_a_cut_one_leaves_nothing() {
    const TEXT: &str = "Wspólna latarnia.";
    let notes = [
        ("opened", "a.rs", TEXT),
        ("cut", "b.md", "Ucięta latarnia."),
    ];
    let w = World::new(&notes, |_| {}).await;
    let (core, ports) = w.core();
    w.until(&core, IN_LOOSE, LOOSE.2).await;
    assert!(eventually(|| !core.search.fetches()).await, "it ends");
    let theirs = ports.open_files_to_fetch(&w.hq, "tgdrive").expect("opens");
    let seen = keeper_files::Target::Entry("opened".to_owned());
    let got = tokio::task::spawn_blocking(move || theirs.get(&seen, &mut |_| {}));
    let body = got.await.unwrap().expect("opened").file;

    w.server.label(&blob_id(TEXT.as_bytes()));
    let labelled = entry("labelled", "root1", "c.md", Some(TEXT));
    w.write_all(vec![
        ("files_entries", labelled),
        (
            "files_entry_sources",
            json!({"id": "labelled", "domain": "tgdrive", "revision": "1",
                   "sources": "[\"payroll\"]", "author_actor": "server",
                   "author_client": "server"}),
        ),
    ]);
    core.stop_search();
    let (core, _ports) = w.core();
    w.until_built(&core).await;
    assert!(eventually(|| !core.search.fetches()).await, "it ends");
    core.stop_search();
    let part = ahead(&w, 0)
        .cache()
        .path(&blob_id("Ucięta latarnia.".as_bytes()))
        .unwrap();
    std::fs::write(part.with_extension("part"), "Ucię").expect("cut");
    for (id, name) in [("opened", "a.rs"), ("labelled", "c.md"), ("cut", "b.md")] {
        let mut row = entry(id, "root1", name, Some("Nowa latarnia."));
        row["revision"] = json!("2");
        w.write(row);
    }
    assert_eq!((tidy(&w, 0), tidy(&w, 61)), (0, 1));
    assert!(body.exists(), "somebody opened it");
    assert!(!part.exists() && !part.with_extension("part").exists());
}

/// What a person or an agent writes while the server is away waits in the same
/// cache. When it is an old version of a note, it is theirs from then on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_that_waits_to_be_sent_is_never_let_go_of() {
    use base64::Engine as _;
    let w = World::new(&[], |_| {}).await;
    let (core, _ports) = w.core();
    w.until(&core, IN_LOOSE, LOOSE.2).await;
    assert!(eventually(|| w.bodies().len() == 2).await, "both are here");
    let new = "Kaucja jest już na koncie.";
    w.server.seed(new.as_bytes());
    let mut row = entry(LOOSE.0, "root1", LOOSE.2, Some(new));
    row["revision"] = json!("2");
    w.write(row);
    w.until(&core, "\"jest już na koncie\"", LOOSE.2).await;
    core.stop_search();
    assert_eq!((tidy(&w, 0), tidy(&w, 59)), (0, 0));

    // Opened with no transfer: the server is away.
    let files = ahead(&w, 59);
    let server = w.server.server_url();
    let input = serde_json::from_value(json!({
        "target": {"server": server, "domain": "tgdrive"},
        "entry": LOOSE.0,
        "content": base64::engine::general_purpose::STANDARD.encode(LOOSE.3),
    }));
    keeper_files::module::put(&files, &input.expect("a put")).expect("queued");
    assert_eq!(files.pending().expect("the queue").len(), 1);
    let old = blob_id(LOOSE.3.as_bytes());
    let written = || {
        let brought = files.local_store().brought().expect("reads");
        brought.into_iter().find(|(id, _)| *id == old)
    };
    assert_eq!(written(), None, "it is theirs");
    // And if it were written down after all, it would wait there all the same.
    let local = files.local_store();
    local.set_brought(&old).expect("written down");
    local
        .set_unnamed_since(&[(old.clone(), Some(0))])
        .expect("marked");
    assert_eq!(tidy(&w, 600), 0);
    assert!(files.cache().path(&old).unwrap().exists());
}

/// What the index asks for every quarter of an hour, as keeperd answers it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_index_lets_go_of_old_versions_by_itself() {
    let w = World::new(&[], |_| {}).await;
    let (core, ports) = w.core();
    w.until(&core, IN_LOOSE, LOOSE.2).await;
    assert!(eventually(|| w.bodies().len() == 2).await, "both are here");
    let mut row = entry(LOOSE.0, "root1", LOOSE.2, Some(LOOSE.3));
    row["lifecycle"] = json!("deleted");
    w.write(row);
    let shell = Arc::clone(&ports) as Arc<dyn Shell>;
    let texts = core
        .search
        .texts_of(w.dir.path(), &w.server.server_url(), &w.hq, &shell);
    let old = blob_id(LOOSE.3.as_bytes());
    let files = ahead(&w, 0);
    let since = || {
        let brought = files.local_store().brought().expect("reads");
        brought.into_iter().find(|(id, _)| *id == old)
    };
    assert_eq!(since(), Some((old.clone(), None)));
    texts.tidy(&|| true);
    assert!(since().is_some_and(|(_, since)| since.is_some()), "marked");
    let long_ago = [(old.clone(), Some(0))];
    files.local_store().set_unnamed_since(&long_ago).unwrap();
    texts.tidy(&|| true);
    assert_eq!(since(), None);
    assert_eq!(w.bodies().len(), 1);
    core.stop_search();
}

/// A server that does not answer is asked for one file a round, half a minute
/// after the first and then twice as late, while the names answer. Once it does
/// all of them come.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_server_that_is_away_is_asked_again_later() {
    let w = World::new(&[], |_| {}).await;
    w.server.set_reachable(false);
    let (core, _ports) = w.core();
    w.until_built(&core).await;
    assert!(eventually(|| w.grants().len() == 1).await, "it is asked");
    let pause = || tokio::time::sleep(Duration::from_millis(400));
    pause().await;
    assert_eq!(w.grants().len(), 1, "no busy loop");
    for (at, wait) in [(2, 30), (3, 60), (4, 120)] {
        // With time to spare: the clock goes on while a busy machine rests.
        core.search.skip(Duration::from_secs(wait - 10));
        pause().await;
        assert_eq!(w.grants().len(), at - 1, "before {wait} s");
        core.search.skip(Duration::from_secs(10));
        assert!(
            eventually(|| w.grants().len() == at).await,
            "after {wait} s"
        );
    }
    let found = w.ask(&core, IN_LEASE).await;
    assert_eq!(shown(&found), [""; 0]);
    w.until(&core, "zapiski", LOOSE.2).await;

    w.server.set_reachable(true);
    // The link says so first: no clock is waited for.
    let link = w.opener.last();
    link.set_link(LinkState::Offline);
    pause().await;
    link.set_link(LinkState::Connected);
    w.until(&core, IN_LEASE, "The flat").await;
    w.until(&core, IN_LOOSE, LOOSE.2).await;
    core.stop_search();
}

/// A file that is refused, by the label it has here or by the server, is left
/// out alone, and asked for once: not by the index's next question nor by the
/// next binding, but when its row says something new.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_file_is_left_out_alone_and_asked_for_once() {
    let notes = [
        ("label-here", "a.md", "Pierwsza latarnia."),
        ("label-there", "b.md", "Druga latarnia."),
        ("forbidden", "c.md", "Trzecia latarnia."),
        ("unknown", "d.md", "Czwarta latarnia."),
        ("granted", "e.md", "Ostatnia latarnia."),
    ];
    let w = World::new(&notes, |db| {
        let label = json!({"id": "label-here", "domain": "tgdrive", "revision": "1",
                           "sources": "[\"payroll\"]", "author_actor": "server",
                           "author_client": "server"});
        insert(db, "files_entry_sources", &label);
    })
    .await;
    w.server.label(&blob_id(notes[1].2.as_bytes()));
    w.server.refuse_grant("forbidden", 403, "files.forbidden");
    w.server.refuse_grant("unknown", 404, "files.not_found");
    let (core, ports) = w.core();
    w.until(&core, "latarnia", "e.md").await;
    w.until(&core, IN_LEASE, "The flat").await;
    assert!(eventually(|| !core.search.fetches()).await, "it ends");
    let once = || {
        assert_eq!(w.grants_of("label-here"), 0);
        for refused in ["label-there", "forbidden", "unknown"] {
            assert_eq!(w.grants_of(refused), 1, "{refused}");
        }
        assert_eq!(w.grants().len(), 6);
    };
    once();

    // Another binding asks for all that is missing anew.
    *ports.hq.lock().unwrap() = None;
    w.bind(&core, &ports);
    *ports.hq.lock().unwrap() = Some(Arc::clone(&w.hq));
    w.bind(&core, &ports);
    w.until(&core, "latarnia", "e.md").await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    once();

    // It may be read now, and its row says that something is new.
    w.server.allow_grants();
    let mut row = entry("unknown", "root1", "d.txt", Some(notes[3].2));
    row["revision"] = json!("2");
    w.write(row);
    w.until(&core, "czwarta", "d.txt").await;
    assert_eq!(w.grants_of("forbidden"), 1);
    core.stop_search();
}

/// One file whose bytes the server cannot give holds up no other, and a note of
/// the same bytes as another is found as soon as that one, by one transfer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_that_fails_holds_up_no_other_and_twins_come_together() {
    let notes = [
        ("broken", "a.md", "Pierwsza latarnia."),
        ("twin-1", "b.md", "Bliźniacza latarnia."),
        ("twin-2", "c.txt", "Bliźniacza latarnia."),
    ];
    let w = World::new(&notes, |_| {}).await;
    w.server.refuse_grant("broken", 500, "unavailable");
    let (core, _ports) = w.core();
    let began = Instant::now();
    // It may have its turn before any other: then they rest for its sake once.
    loop {
        let found = w.ask(&core, "bliźniacza").await;
        let mut found = shown(&found);
        found.sort_unstable();
        if found == ["b.md", "c.txt"] {
            break;
        }
        assert!(began.elapsed() < Duration::from_secs(15), "{found:?}");
        if w.grants_of("broken") == 1 {
            core.search.skip(Duration::from_secs(30));
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(w.server.gets_of(&blob_id(notes[1].2.as_bytes())), 1);
    assert!(core.search.fetches(), "it waits for the first");
    w.server.allow_grants();
    core.search.skip(Duration::from_secs(600));
    w.until(&core, "pierwsza", "a.md").await;
    core.stop_search();
}

/// What the person leaves goes, also the note that is on its way: its transfer
/// is not waited for, and nothing of it is on the disk when that is over.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_of_a_domain_that_was_left_comes_after_it() {
    let w = World::new(&[], |_| {}).await;
    w.server.silence_next(5, Duration::from_secs(3));
    let keeperd = keeperd_over(w.dir.path(), Arc::clone(&w.hq), &[]).await;
    let core = Arc::clone(keeperd.inner());
    assert!(eventually(|| !w.bodies().is_empty()).await, "on its way");
    let state = w.state();
    w.discovers.leave();
    // A refused link has the server asked at once whose the domains are.
    w.opener.last().set_link(LinkState::Refused);
    let began = Instant::now();
    assert!(eventually(|| w.hq.sources().is_empty()).await, "left");
    assert!(began.elapsed() < Duration::from_secs(2), "it did not wait");
    assert!(core.search.fetches(), "the transfer goes on");
    assert!(eventually(|| !core.search.fetches()).await, "and ends");
    assert_eq!(w.bodies(), Vec::<PathBuf>::new());
    assert!(!state.join("cache").exists());
    assert_eq!(w.grants().len(), 1, "no other file follows");
    drop(core);
    drop(keeperd.stop().await);
}

/// A device the server removed fetches nothing more, whatever still waits.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_removed_device_fetches_nothing_more() {
    let w = World::new(&[], |_| {}).await;
    w.server.set_reachable(false);
    let (core, ports) = w.core();
    assert!(eventually(|| w.grants().len() == 1).await, "it is asked");
    w.discovers.remove();
    w.opener.last().set_link(LinkState::Refused);
    assert!(eventually(|| w.hq.removed()).await, "removed");
    w.server.set_reachable(true);
    core.search.skip(Duration::from_secs(600));
    assert!(
        eventually(|| !core.search.fetches()).await,
        "it ends by itself"
    );
    w.bind(&core, &ports);
    core.search.skip(Duration::from_secs(600));
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(w.grants().len(), 1);
    core.stop_search();
}

/// A stop in the middle of a transfer is short, and no other file follows.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stop_does_not_wait_for_a_transfer() {
    let w = World::new(&[], |_| {}).await;
    w.server.silence_next(5, Duration::from_secs(2));
    let (core, _ports) = w.core();
    assert!(eventually(|| !w.bodies().is_empty()).await, "on its way");
    let core = Arc::new(core);
    let stopping = Arc::clone(&core);
    let began = Instant::now();
    let stop = tokio::task::spawn_blocking(move || stopping.stop_search());
    stop.await.expect("stops");
    assert!(
        began.elapsed() < Duration::from_millis(600),
        "{:?}",
        began.elapsed()
    );
    assert!(core.search.fetches(), "the transfer goes on");
    assert!(eventually(|| !core.search.fetches()).await, "and ends");
    assert_eq!(w.grants().len(), 1);
}

/// Where the disk is nearly full nothing is fetched, and what the person has is
/// found as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_is_fetched_onto_a_disk_that_is_nearly_full() {
    let w = World::new(&[], |_| {}).await;
    let (core, ports) = (core(), Ports::over(Some(Arc::clone(&w.hq))));
    core.search.set_free(999_999_999);
    w.bind(&core, &ports);
    w.until_built(&core).await;
    assert!(eventually(|| core.search.fetches()).await, "it waits");
    tokio::time::sleep(Duration::from_millis(300)).await;
    core.search.skip(Duration::from_secs(30));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(w.grants(), [""; 0]);
    core.search.set_free(1_000_000_000);
    core.search.skip(Duration::from_secs(60));
    w.until(&core, IN_LEASE, "The flat").await;
    core.stop_search();
}

/// Thousands of files that are not here and are neither notes nor source code
/// start no thread and no transfer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn files_that_are_no_notes_start_nothing() {
    let names: Vec<(String, String)> = (0..2_000)
        .map(|n| {
            (
                format!("far{n:05}"),
                format!("far-{n}.{}", ["csv", "html", "jsonl", "log"][n % 4]),
            )
        })
        .collect();
    let far: Vec<(&str, &str, &str)> = names
        .iter()
        .map(|(id, name)| (id.as_str(), name.as_str(), "far"))
        .collect();
    let w = World::new(&far, |db| {
        let notes = "DELETE FROM files_entries WHERE id IN ('file1', 'file2')";
        db.execute(notes, []).expect("no notes");
    })
    .await;
    let (core, _ports) = w.core();
    let mut fetched = false;
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(4) {
        fetched |= core.search.fetches();
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    w.until_built(&core).await;
    assert!(!fetched);
    assert_eq!(w.grants(), [""; 0]);
    core.stop_search();
}

/// What the context engine lends is not fetched; nor, while it writes its next
/// snapshot, is anything that may be in it. What is not in it is, then.
#[cfg(feature = "native-kce")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_the_context_engine_lends_is_not_fetched() {
    use crate::tests_search::Lender;
    // Each test is a process of its own under nextest.
    let context = private_dir();
    std::env::set_var("KEEPER_CONTEXT_DIR", context.path());
    let w = World::new(&[], |_| {}).await;
    let lender = Arc::new(Lender::default());
    lender.lend(600, &[(LEASE.0, LEASE.3)]);
    let source = w.hq.sources()[0].clone();
    w.opener.last().set_server({
        let lender = Arc::clone(&lender);
        move |name, params| match lender.answer(params) {
            Some(Value::Object(row)) if name == "context.replica" => Some(Ok(vec![row])),
            _ => Some(Err(ReplicaError::NotSyncing)),
        }
    });
    let server = keeper_ports::server::ServerUrl::parse(&w.server.server_url())
        .unwrap()
        .unwrap();
    let server = server.as_str().to_owned();
    let engine =
        keeper_hq_client::kce::Context::configured(move || Some((server.clone(), source.clone())))
            .expect("installed");
    let snapshot = || {
        let states = std::fs::read_dir(context.path()).expect("the engine's");
        let mut states = states.flatten().map(|state| state.path());
        states.find(|state| state.join("lease").exists())
    };
    assert!(eventually(|| snapshot().is_some()).await, "lent");
    drop(engine);
    let at = snapshot().expect("a snapshot");
    // The server gives nothing yet, but what is lent is found.
    w.server.set_reachable(false);
    let (core, _ports) = w.core();
    w.until(&core, IN_LEASE, "The flat").await;
    assert!(eventually(|| w.grants() == [LOOSE.0]).await, "it is asked");
    let pause = || tokio::time::sleep(Duration::from_millis(400));

    // Somebody writes the next snapshot, and it may have the other in it.
    let writer = std::fs::File::options()
        .append(true)
        .open(at.join("sync.lock"))
        .expect("the lock");
    assert!(
        eventually(|| writer.try_lock().is_ok()).await,
        "nobody writes"
    );
    std::fs::write(at.join("denied"), "").expect("denied");
    w.server.set_reachable(true);
    for _ in 0..2 {
        pause().await;
        core.search.skip(Duration::from_secs(30));
    }
    pause().await;
    assert_eq!(w.grants().len(), 1, "it is waited for");

    std::fs::remove_file(at.join("denied")).expect("written");
    drop(writer);
    core.search.skip(Duration::from_secs(30));
    w.until(&core, IN_LOOSE, LOOSE.2).await;
    assert!(eventually(|| !core.search.fetches()).await, "it ends");
    assert_eq!(w.grants(), [LOOSE.0, LOOSE.0], "the lent one never");
    core.stop_search();
}

/// As many notes as the owner's computer lacks, 567 of 16 MB, beside 40 800
/// other files: how long they take, and how long a question takes meanwhile. The
/// store sends 1 MB a second, for they are here at once otherwise.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "takes a minute; prints numbers"]
async fn many_notes_come_while_questions_are_answered() {
    let notes = (0..567).map(|n| {
        let line = format!("Boja numer {n} stoi przy wejściu do portu, a latarnia świeci.\n");
        (
            format!("note{n:05}"),
            format!("note-{n}.md"),
            line.repeat(430),
        )
    });
    let others = (0..40_800).map(|n| {
        (
            format!("far{n:06}"),
            format!("far-{n}.csv"),
            "far".to_owned(),
        )
    });
    let files: Vec<(String, String, String)> = notes.chain(others).collect();
    let more: Vec<(&str, &str, &str)> = files
        .iter()
        .map(|(id, name, text)| (id.as_str(), name.as_str(), text.as_str()))
        .collect();
    let w = World::new(&more, |_| {}).await;
    w.server.throttle(Some((1_000, Duration::from_millis(1))));
    let (core, _ports) = w.core();
    assert!(eventually(|| core.search.fetches()).await, "it begins");
    let began = Instant::now();
    let took = |mut took: Vec<Duration>| {
        took.sort_unstable();
        let at = |of: usize| took[(took.len() * of / 100).min(took.len() - 1)].as_secs_f64() * 1e3;
        format!(
            "{} questions, p50 {:.1} ms, p95 {:.1} ms",
            took.len(),
            at(50),
            at(95)
        )
    };
    let ask = || async {
        let began = Instant::now();
        w.ask(&core, "port latarnia").await;
        began.elapsed()
    };
    let mut meanwhile = Vec::new();
    while core.search.fetches() {
        meanwhile.push(ask().await);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    println!(
        "fetched in {:.1} s, {} grants",
        began.elapsed().as_secs_f64(),
        w.grants().len()
    );
    println!("meanwhile: {}", took(meanwhile));
    while w.ask(&core, "boja").await["count"] != 567 {
        assert!(began.elapsed() < Duration::from_secs(120), "never found");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    println!("all found after {:.1} s", began.elapsed().as_secs_f64());
    let mut after = Vec::new();
    for _ in 0..200 {
        after.push(ask().await);
    }
    println!("after: {}", took(after));
    let bytes: u64 = w
        .bodies()
        .iter()
        .filter_map(|f| f.metadata().ok())
        .map(|m| m.len())
        .sum();
    println!(
        "{} files, {:.1} MB in the cache",
        w.bodies().len(),
        bytes as f64 / 1e6
    );
    assert_eq!(w.grants().len(), 569);
    core.stop_search();
}

/// A file deleted elsewhere leaves the folder by `keeperd`'s own round, and one that a program
/// has open leaves it in the round after that program let go of it (119.3).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_deleted_elsewhere_leaves_the_folder_once_nobody_has_it_open() {
    const TEXTS: [(&str, &str, &str); 2] = [
        ("free", "d.md", "Wolna latarnia."),
        ("held", "e.md", "Trzymana latarnia."),
    ];
    let w = World::new(&TEXTS, |_| {}).await;
    let dir = private_dir();
    let at = |name: &str| dir.path().join(name);
    let round = |first: bool| {
        let files = crate::ports::open_files(&w.hq, "tgdrive").expect("opens");
        let folder = dir.path().to_owned();
        tokio::task::spawn_blocking(move || {
            if first {
                files.set_folder("tg", &folder).expect("a folder");
                for (id, _, _) in TEXTS {
                    let entry = keeper_files::Target::Entry(id.to_owned());
                    files.materialize(&entry, &mut |_| {}).expect("fetched");
                }
            }
            files.on_round().expect("a round");
        })
    };
    round(true).await.expect("the first round");
    assert!(at("d.md").exists() && at("e.md").exists(), "both are here");

    let mut reader = std::process::Command::new("/bin/sh")
        .args(["-c", "exec 3<\"$1\"; echo open; read -r _", "_"])
        .arg(at("e.md"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("a program");
    let mut said = String::new();
    let mut heard = std::io::BufReader::new(reader.stdout.take().expect("its words"));
    std::io::BufRead::read_line(&mut heard, &mut said).expect("its words");
    assert_eq!(said, "open\n", "it has the file open");
    // On Linux a process that hides what it has open leaves the answer unknown,
    // and the files where they are: `docs/linux.md`.
    let probe = crate::ports::probes();
    let can_tell = (probe.open)(&at("d.md")) != keeper_files::local::OpenFileState::Unknown;
    assert!(can_tell || cfg!(target_os = "linux"), "a Mac can tell");

    for (id, name, text) in TEXTS {
        let mut row = entry(id, "root1", name, Some(text));
        (row["lifecycle"], row["revision"]) = (json!("deleted"), json!("2"));
        w.write(row);
    }
    round(false).await.expect("a round");
    assert_eq!(at("d.md").exists(), !can_tell, "nobody has it open");
    assert!(at("e.md").exists(), "a program reads it");

    drop(reader.stdin.take());
    reader.wait().expect("it ends");
    round(false).await.expect("a round");
    assert_eq!(at("e.md").exists(), !can_tell, "nobody has it open now");
}
