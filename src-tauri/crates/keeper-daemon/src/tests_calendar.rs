//! The calendar module over a real `Hq`, a real replica file and a server that has
//! the agenda files (D-62, graph-modules E10 S1): what is only on the server is
//! fetched, a cancelled event stands where a node of the graph is its, a late
//! connection is told, and the socket names no domain it may not read. The drive
//! is fictional.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::Arc;

use keeper_files::Files;
use keeper_hq_client::Hq;
use keeper_ports::LinkState;
use keeper_testkit::store::StandIn;
use keeper_wire_api::client::{CallOptions, Client};
use keeper_wire_api::{Code, Door, WireError};
use serde_json::{json, Value};

use crate::desktop::Shell;
use crate::test_support::{holding_tgdrive_at, keeperd_over, Discovers};
use crate::tests_replicas::{keep_tgdrive, private_dir};
use crate::tests_search::{a_drive_unpulled, core, entry, eventually, insert, DB};
use crate::tests_search_fetch::Linked;
use crate::Core;

const MONTH: &str = "2026-12";

fn agenda(calendar: &str, events: &Value) -> String {
    json!({
        "schema": "keeper.agenda.v1",
        "calendar": {"id": calendar, "title": "Work", "color": null, "url": null},
        "month": MONTH,
        "events": events,
    })
    .to_string()
}

fn event(id: &str, status: &str) -> Value {
    json!({
        "id": id, "title": id, "status": status, "start": "2026-12-23", "end": "2026-12-24",
        "all_day": true, "place": null, "response": "accepted", "people": [],
        "url": format!("https://calendar.example/event?eid={id}"),
    })
}

/// keeper's window over an `Hq`, whose files open with their transfer once its
/// domain is linked.
struct Window {
    hq: Arc<Hq>,
    linked: bool,
    /// What opens files here in the background (the search index) holds this open; a test
    /// that says the drive was left shuts it first, for opening takes that mark away.
    door: Arc<std::sync::RwLock<bool>>,
}

impl Window {
    fn through<T>(&self, open: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let shut = self.door.read().expect("the door");
        if *shut {
            return Err("shut".to_owned());
        }
        open()
    }
}

impl Shell for Window {
    fn hq(&self) -> Option<Arc<Hq>> {
        Some(Arc::clone(&self.hq))
    }
    fn open_files(&self, hq: &Hq, domain: &str) -> Result<Files, String> {
        if !self.linked {
            return Err("not linked".to_owned());
        }
        self.through(|| crate::ports::open_files(hq, domain))
    }
    fn open_files_here(&self, hq: &Hq, domain: &str) -> Result<Files, String> {
        self.through(|| crate::ports::open_files_here(hq, domain))
    }
    fn open_files_to_fetch(&self, hq: &Hq, domain: &str) -> Result<Files, String> {
        self.through(|| crate::ports::open_files_with(hq, domain, true, false))
    }
    fn vaults(&self) -> Arc<dyn keeper_core_adapter::notes::NotesVaults> {
        crate::ports::DaemonPorts::new(None, crate::shell::ShellLink::new()).vaults()
    }
}

/// A paired device that holds the drive's rows, and none of its files.
struct World {
    dir: tempfile::TempDir,
    server: StandIn,
    hq: Arc<Hq>,
    opener: Arc<Linked>,
    door: Arc<std::sync::RwLock<bool>>,
}

/// The unit `scopes` as one the server gave once.
fn pulled(db: &rusqlite::Connection, scopes: &Value) {
    let scopes = scopes.to_string();
    db.execute(
        "INSERT INTO _syncular_units(id, scopes, status, cursor) VALUES (?1, ?1, 'active', NULL)",
        [scopes],
    )
    .expect("a unit");
}

/// The drive of [`a_drive_unpulled`], as `files_drive` names it.
const DRIVE: &str = "tgdrive/tg";

impl World {
    /// The drive with `agendas` (a calendar's folder and its one document of
    /// [`MONTH`]) and what `seed` writes into the replica.
    async fn new(agendas: &[(&str, &str)], seed: impl FnOnce(&rusqlite::Connection)) -> Self {
        Self::with_rows(agendas, &[], |db| {
            pulled(db, &json!({"files_domain": DB}));
            pulled(db, &json!({"files_drive": DRIVE}));
            seed(db);
        })
        .await
    }

    /// The same with `more` entries, of which the server gave no unit yet.
    async fn with_rows(
        agendas: &[(&str, &str)],
        more: &[Value],
        seed: impl FnOnce(&rusqlite::Connection),
    ) -> Self {
        let dir = private_dir();
        let server = StandIn::start(DB);
        let url = server.server_url();
        keep_tgdrive(dir.path(), &url);
        let mut rows = vec![
            entry("cal", "root1", "calendar", None),
            entry("agendas", "cal", "agenda", None),
        ];
        for (folder, text) in agendas {
            server.seed(text.as_bytes());
            rows.push(entry(folder, "agendas", folder, None));
            rows.push(entry(
                &format!("{folder}-month"),
                folder,
                &format!("{MONTH}.json"),
                Some(text),
            ));
        }
        rows.extend_from_slice(more);
        let discovers = Discovers::open();
        discovers.keep_files_at(server.store_origin());
        let opener = Arc::new(Linked::default());
        let hq = holding_tgdrive_at(
            (&url, server.token()),
            dir.path(),
            |replica: &Path| {
                a_drive_unpulled(replica, &rows);
                seed(&rusqlite::Connection::open(replica).expect("the replica"));
            },
            discovers,
            Arc::clone(&opener) as Arc<dyn keeper_ports::Opener>,
            Arc::new(keeper_hq_client::signin::NoAccount),
        )
        .await;
        assert!(eventually(|| hq.domain_link(DB).is_some()).await, "linked");
        Self {
            dir,
            server,
            hq,
            opener,
            door: Arc::default(),
        }
    }

    fn core(&self) -> Core {
        self.core_that(true)
    }

    fn core_that(&self, linked: bool) -> Core {
        let core = core();
        let shell: Arc<dyn Shell> = Arc::new(Window {
            hq: Arc::clone(&self.hq),
            linked,
            door: Arc::clone(&self.door),
        });
        assert!(core
            .bind_if_changed(self.dir.path(), &shell)
            .expect("binds"));
        core
    }

    fn asking(&self, domain: &str) -> Value {
        let server = keeper_ports::server::ServerUrl::parse(&self.server.server_url())
            .unwrap()
            .unwrap();
        json!({
            "target": {"server": server.as_str(), "domain": domain},
            "from": "2026-12-21", "to": "2026-12-27",
        })
    }

    async fn days(&self, core: &Core) -> Value {
        let asked = self.asking(DB);
        core.local()
            .call("calendar.days", asked)
            .await
            .expect("an answer")
    }

    /// How often the server was asked for an agenda. What the search index fetches of
    /// the drive's notes meanwhile is not counted.
    fn grants(&self) -> usize {
        let asked = self.server.bodies().into_iter();
        asked
            .filter(|(path, _)| path.ends_with("/files/download-grant"))
            .filter_map(|(_, body)| serde_json::from_slice::<Value>(&body).ok())
            .filter(|body| {
                body["entry_id"]
                    .as_str()
                    .is_some_and(|entry| entry.ends_with("-month"))
            })
            .count()
    }
}

fn titles(answer: &Value) -> Vec<(String, String)> {
    let days = answer["days"].as_array().expect("days").iter();
    days.flat_map(|day| day["events"].as_array().expect("events"))
        .map(|event| {
            let text = |key: &str| event[key].as_str().expect("text").to_owned();
            (text("title"), text("status"))
        })
        .collect()
}

/// A month that is only on the server is brought here when its days are asked for,
/// and one that cannot be is named and hides nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_month_only_on_the_server_is_fetched_when_it_is_asked_for() {
    let work = agenda("primary", &json!([event("planning", "confirmed")]));
    let home = agenda("home", &json!([event("dinner", "tentative")]));
    let w = World::new(&[("work", &work), ("home", &home)], |_| {}).await;
    let core = w.core();
    assert_eq!(w.grants(), 0, "nothing is fetched before it is asked for");
    let answer = w.days(&core).await;
    assert_eq!(answer["days"].as_array().expect("days").len(), 7);
    let both = [
        ("dinner".to_owned(), "tentative".to_owned()),
        ("planning".to_owned(), "confirmed".to_owned()),
    ];
    assert_eq!(titles(&answer), both, "{answer}");
    assert_eq!(answer["unread"], json!([]));
    assert_eq!(answer["late"], json!([]));

    // It is here now: no body is brought again.
    let brought = || {
        let gets = |text: &str| w.server.gets_of(&keeper_testkit::blob_id(text.as_bytes()));
        [gets(&work), gets(&home)]
    };
    assert_eq!(brought(), [1, 1]);
    assert_eq!(titles(&w.days(&core).await), both);
    assert_eq!(brought(), [1, 1]);

    let mut elsewhere = w.asking(DB);
    elsewhere["target"]["server"] = json!("https://other.example");
    let refused = core.local().call("calendar.days", elsewhere).await;
    assert_eq!(refused.expect_err("another server").reason, "not_held");
}

/// Offline, a month this device never had is named with why, and no answer is a
/// failure for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_month_that_cannot_be_brought_is_named() {
    let work = agenda("primary", &json!([event("planning", "confirmed")]));
    let w = World::new(&[("work", &work)], |_| {}).await;
    let core = w.core();
    w.server.set_reachable(false);
    let answer = w.days(&core).await;
    assert_eq!(titles(&answer), []);
    assert_eq!(
        answer["unread"],
        json!([{
            "path": "calendar/agenda/work/2026-12.json",
            "sentence": "It is not on this device, and the server did not bring it now."
        }])
    );
    w.server.set_reachable(true);
    assert_eq!(titles(&w.days(&core).await).len(), 1);
    // It is here now, whoever is away.
    w.server.set_reachable(false);
    assert_eq!(titles(&w.days(&core).await).len(), 1);
}

/// While the link is down nothing is asked of the server: what is here is told at once,
/// however long the server would take not to answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn while_the_link_is_down_the_server_is_not_asked() {
    let work = agenda("primary", &json!([event("planning", "confirmed")]));
    let w = World::new(&[("work", &work)], |_| {}).await;
    let core = w.core();
    assert_eq!(titles(&w.days(&core).await).len(), 1);
    let asked = w.grants();
    assert!(asked > 0);
    w.opener.last().set_link(LinkState::Offline);
    let replica = Arc::clone(&w.hq.sources()[0].replica);
    assert!(eventually(|| replica.state().link == LinkState::Offline).await);
    assert_eq!(titles(&w.days(&core).await).len(), 1);
    assert_eq!(w.grants(), asked);
}

/// A drive whose rows the server has not given yet is not one without a calendar.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_drive_that_is_still_arriving_is_not_an_empty_one() {
    let head_alone = |db: &rusqlite::Connection| pulled(db, &json!({"files_domain": DB}));
    let work = agenda("primary", &json!([event("planning", "confirmed")]));
    for agendas in [vec![], vec![("work", work.as_str())]] {
        let w = World::with_rows(&agendas, &[], head_alone).await;
        let asked = w.asking(DB);
        let refused = w.core().local().call("calendar.days", asked).await;
        let refused = refused.expect_err("nobody knows what it has");
        assert_eq!(refused.reason, "not_open");
        assert_eq!(refused.detail, "Its files are not all on this device yet.");
    }
}

/// What is no agenda by its size is not fetched, and of too many calendars the rest is
/// said to be left out.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_agenda_too_large_and_calendars_too_many_are_told() {
    let mut huge = entry("huge-month", "huge", &format!("{MONTH}.json"), Some("{}"));
    huge["size"] = json!(keeper_calendar_api::agenda::MAX_BYTES + 1);
    let mut more = vec![entry("huge", "agendas", "a-huge", None), huge];
    more.extend((1..keeper_calendar_api::MAX_CALENDARS).map(|n| {
        let name = format!("b-{n:03}");
        entry(&name, "agendas", &name, None)
    }));
    let work = agenda("primary", &json!([event("planning", "confirmed")]));
    let known = |db: &rusqlite::Connection| {
        pulled(db, &json!({"files_domain": DB}));
        pulled(db, &json!({"files_drive": DRIVE}));
    };
    // `work` is the last by name: with 64 before it, it is the one left out.
    let w = World::with_rows(&[("work", &work)], &more, known).await;
    let answer = w.days(&w.core()).await;
    assert_eq!(titles(&answer), []);
    assert_eq!(
        answer["unread"],
        json!([
            {
                "path": "calendar/agenda",
                "sentence": "The drive has more calendars than keeper shows: the rest are left out."
            },
            {
                "path": "calendar/agenda/a-huge/2026-12.json",
                "sentence": "It is larger than an agenda may be."
            },
        ])
    );
    assert_eq!(w.grants(), 0);
}

/// Before the server is reached the drive answers from what is here. A domain the
/// person left does not, and looking does not take back that they left it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_domain_that_was_left_is_not_opened_to_look() {
    let work = agenda("primary", &json!([event("planning", "confirmed")]));
    let w = World::new(&[("work", &work)], |_| {}).await;
    assert_eq!(titles(&w.days(&w.core()).await).len(), 1);
    let unlinked = w.core_that(false);
    assert_eq!(titles(&w.days(&unlinked).await).len(), 1);

    let (server, state) = w.hq.files_state(DB).expect("a place");
    let layout = keeper_files::Layout::under(&state);
    let left = || keeper_files::local::has_left(&layout, &server, DB);
    // Whoever is opening it in the background is through, and nobody opens it after.
    *w.door.write().expect("the door") = true;
    keeper_files::local::fence_left(&layout, &server, DB).expect("left");
    assert!(left());
    let refused = unlinked.local().call("calendar.days", w.asking(DB)).await;
    assert_eq!(refused.expect_err("it was left").reason, "not_open");
    // The calendar's own way, through a door that is open: it does not take it.
    let mut held = w.hq.sources().into_iter();
    let source = held.find(|one| one.database == DB).expect("held");
    let calendar = Window {
        hq: Arc::clone(&w.hq),
        linked: false,
        door: Arc::default(),
    };
    assert!(crate::calendar::files_of(&calendar, &w.hq, &source).is_err());
    assert!(left());
}

/// E10-REQ-05 over the real graph rows: an event a node of the drive has for its
/// address is shown cancelled, any other cancelled one is not. Looking writes
/// nothing (E10-REQ-03, INV-5).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_node_of_the_graph_keeps_a_cancelled_event_in_its_day() {
    let events = json!([
        event("tied", "cancelled"),
        event("free", "cancelled"),
        event("gone", "cancelled"),
        event("untied", "cancelled"),
    ]);
    let node = |id: &str, event: &str, lifecycle: &str| {
        let locator = json!({"$locator": {
            "kind": "https", "management": "external", "selector": null, "version": null,
            "format": null, "locator": format!("https://calendar.example/event?eid={event}"),
        }});
        json!({
            "graph": DB, "id": id, "kind": "Resource", "title": event, "description": null,
            "description_source_id": null, "properties": locator.to_string(),
            "lifecycle": lifecycle, "merged_into_id": null, "revision": "1",
            "lifecycle_revision": "1", "created_event_id": "e", "updated_event_id": "e",
            "author_actor": "server", "author_client": "server",
        })
    };
    let work = agenda("primary", &events);
    let w = World::new(&[("work", &work)], |db| {
        insert(db, "kg_nodes", &node("cal-tied", "tied", "active"));
        insert(db, "kg_nodes", &node("cal-gone", "gone", "archived"));
        // What was tied to it was taken away again: its node is all there is.
        insert(db, "kg_nodes", &node("cal-untied", "untied", "active"));
        insert(
            db,
            "kg_edges",
            &json!({
                "graph": DB, "id": "was", "from_id": "cal-untied", "to_id": "cal-tied",
                "type": "okf:links_to", "properties": "{}", "lifecycle": "archived",
                "revision": "2", "created_event_id": "e",
                "updated_event_id": "e", "author_actor": "server", "author_client": "server",
            }),
        );
    })
    .await;
    let core = w.core();
    let count = || {
        let replica = &w.hq.sources()[0].replica;
        let rows = replica.query("SELECT count(*) AS n FROM kg_nodes", &[]);
        rows.expect("the nodes")[0]["n"].clone()
    };
    let before = count();
    assert_eq!(
        titles(&w.days(&core).await),
        [("tied".to_owned(), "cancelled".to_owned())]
    );
    assert_eq!(count(), before);
}

/// E10-REQ-06 over the rows of a connection and its runs: `every = "1h"`, whose last
/// run ended long ago, is late since two hours after that. Nothing is said while a page
/// of its runs has not arrived, or the server is not heard: a later run may be there.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_late_connection_is_told_with_its_calendar() {
    let hour = 3_600_000_i64;
    let ended = 1_797_930_000_000_i64;
    let document = |calendar: &str, target: &str| {
        format!(
            "version = 1\nprovider = \"google\"\naccount = \"ana\"\n\
             include = [\"contacts\", \"calendar:{calendar}\"]\nevery = \"1h\"\n\
             runner = \"runner-1\"\ntarget = \"{target}\"\n"
        )
    };
    let config = |name: &str, text: &str| {
        json!({
            "key": format!("connections/{name}.toml"), "dir": DB,
            "value": json!(text).to_string(), "value_blob": null, "revision": 1,
            "issuer": "ana", "updated_at_ms": 1, "author_actor": "ana", "author_client": "dev1",
        })
    };
    let job = |id: &str, connection: &str, state: &str, ended: Option<i64>| {
        json!({
            "id": id, "domain": DB, "page_key": format!("{DB}/open"), "kind": "connection.sync",
            "input": json!({"refs": [], "params": {
                "connection": connection, "runner": "runner-1", "reason": "schedule"
            }}).to_string(),
            "input_blob": null, "input_digest": "d", "runs_on": "node:connection",
            "state": state, "attempt": 1, "max_attempts": 3, "not_before_ms": 0,
            "plan_blob": null, "plan_attempt_id": null, "note": null, "result": null,
            "result_blob": null, "effects": null, "error_code": null, "error_sentence": null,
            "submitter_actor": "runner", "submitter_client": "runner",
            "submitter_context": null, "submitted_at_ms": 1, "updated_at_ms": 1,
            "ended_at_ms": ended, "cancel_requested_at_ms": null, "revision": 1,
            "author_actor": "runner", "author_client": "runner",
        })
    };
    let work = agenda("primary", &json!([]));
    let home = agenda("home@calendar.example", &json!([]));
    let now = u64::try_from(chrono::Utc::now().timestamp_millis()).expect("a time");
    let pages = keeper_jobs::Jobs::pages(DB, now);
    assert_eq!(pages.len(), 3);
    let rows = |pages: &[String], db: &rusqlite::Connection| {
        let late = document("primary", "calendar/agenda");
        insert(db, "config_values", &config("google-calendar", &late));
        insert(db, "config_values", &config("broken", "version = 9"));
        let last = job(
            "01JOB00000000000000000000A",
            "google-calendar",
            "succeeded",
            Some(ended),
        );
        insert(db, "jobs", &last);
        for page in pages {
            pulled(db, &json!({"jobs_page": page}));
        }
    };
    let agendas = [("work", work.as_str()), ("home", home.as_str())];
    let short = World::new(&agendas, |db| rows(&pages[..2], db)).await;
    assert_eq!(short.days(&short.core()).await["late"], json!([]));

    let w = World::new(&agendas, |db| rows(&pages, db)).await;
    let core = w.core();
    let answer = w.days(&core).await;
    let late = answer["late"].as_array().expect("what is late");
    let names: Vec<&Value> = late.iter().map(|one| &one["name"]).collect();
    // The other calendar has no connection, and says nothing.
    assert_eq!(names, ["Work"], "{answer}");
    assert_eq!(answer["calendars"].as_array().expect("calendars").len(), 2);
    let since = chrono::DateTime::from_timestamp_millis(ended + 2 * hour)
        .expect("a time")
        .with_timezone(&chrono::Local);
    let said = late[0]["since"].as_str().expect("said");
    assert!(
        said.starts_with(&since.format("%A %-d %B").to_string())
            && said.ends_with(&since.format("%H:%M").to_string()),
        "{said}"
    );
    w.opener.last().set_link(LinkState::Offline);
    let replica = Arc::clone(&w.hq.sources()[0].replica);
    assert!(eventually(|| replica.state().link == LinkState::Offline).await);
    assert_eq!(w.days(&core).await["late"], json!([]));
}

/// `calendar.days` of the drive and of a domain nobody holds, asked through keeperd's
/// socket while its reach list is `reach`.
async fn over_the_socket(reach: &[(&str, &str)]) -> [Result<Value, WireError>; 2] {
    let work = agenda("primary", &json!([event("planning", "confirmed")]));
    let w = World::new(&[("work", &work)], |_| {}).await;
    // The directory it has, as this fixture's link says it.
    w.opener.last().set_granted(&[DB]);
    let headless = keeperd_over(w.dir.path(), Arc::clone(&w.hq), reach).await;
    let wire = Client::connect(w.dir.path(), "calendar-test")
        .await
        .expect("connects");
    let ask = |domain: &str| {
        let through = CallOptions {
            door: Some(Door::Mcp),
            ..CallOptions::default()
        };
        wire.call("calendar.days", w.asking(domain), through)
    };
    let answers = [ask(DB).await, ask("nowhere").await];
    drop(headless.stop().await);
    answers
}

/// A domain the person lets programs read answers its days through the socket.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_socket_answers_the_days_of_a_listed_domain() {
    let [listed, unknown] = over_the_socket(&[]).await;
    let listed = listed.expect("the days");
    assert_eq!(titles(&listed).len(), 1, "{listed}");
    assert_eq!(unknown.expect_err("nobody's").code, Code::NotFound);
}

/// INV-1: a domain this device holds and the caller may not read answers what one
/// nobody holds does.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_socket_names_no_domain_it_may_not_read() {
    let [hidden, unknown] = over_the_socket(&[("wire.domains", "[]")]).await;
    let (hidden, unknown) = (
        hidden.expect_err("not listed"),
        unknown.expect_err("nobody's"),
    );
    assert_eq!(hidden.code, Code::NotFound);
    assert_eq!(
        (hidden.code, hidden.reason, hidden.message),
        (unknown.code, unknown.reason, unknown.message)
    );
}

// ── what leads from the calendar (D-69) ────────────────────────────────

const CALENDAR: &str = "01JNDE00000000000000CAKKAR";
const SOUND: &str = "01JNDE0000000000000000SVND";
const WIKI: &str = "01JNDE0000000000000000WXKX";
const MINUTES: &str = "01JNDE000000000000000MXNTS";
const TAGGED: &str = "01JNDE00000000000000JRNA1D";
const TALK: &str = "01JENTRY000000000000000TKK";
const OLD_TALK: &str = "01JENTRY00000000000000VDTK";
const THERE: &str = "01JENTRY00000000000THERE00";

fn node(id: &str, kind: &str, title: &str, properties: &Value) -> Value {
    json!({
        "graph": DB, "id": id, "kind": kind, "title": title, "description": null,
        "description_source_id": null, "properties": properties.to_string(),
        "lifecycle": "active", "merged_into_id": null, "revision": "1",
        "lifecycle_revision": "1", "created_event_id": "e", "updated_event_id": "e",
        "author_actor": "server", "author_client": "server",
    })
}

/// An event at a time of day, whatever clock this device has.
fn at_ten(id: &str) -> Value {
    json!({
        "id": id, "title": "Planning", "status": "confirmed", "all_day": false,
        "start": "2026-12-23T10:00:00+01:00", "end": "2026-12-23T10:45:00+01:00",
        "url": format!("https://calendar.example/event?eid={id}"),
    })
}

/// What recorded the talk says of it: from two to seventeen minutes into the hour.
fn manifest() -> String {
    json!({
        "version": 1, "session": "talk", "status": "finalized",
        "startedAt": "2026-12-23T10:02:00+01:00", "endedAt": "2026-12-23T10:17:00+01:00",
        "meta": {"title": "Harbor talk"},
    })
    .to_string()
}

/// The drive with a meeting, a talk recorded during it that only the server has, a page of
/// the wiki, and the folders of the calendar's, the recordings' and the wiki's modules.
async fn a_meeting() -> World {
    let talk = manifest();
    a_meeting_with(
        &[
            entry(TALK, "sound", "2026-12-23 1002 harbor-talk", None),
            entry("talk-manifest", TALK, "manifest.json", Some(&talk)),
        ],
        &[&talk],
    )
    .await
}

/// The same with `recorded` for entries below its recordings' folder, whose `texts` the
/// server has.
async fn a_meeting_with(recorded: &[Value], texts: &[&str]) -> World {
    let work = agenda("primary", &json!([at_ten("plan")]));
    let mut there = entry(THERE, "root2", "there.md", Some("elsewhere"));
    there["drive_key"] = json!("tgdrive/papers");
    let mut more = vec![entry("sound", "root1", "recordings", None), there];
    more.extend_from_slice(recorded);
    let w = World::with_rows(&[("work", &work)], &more, |db| {
        pulled(db, &json!({"files_domain": DB}));
        pulled(db, &json!({"files_drive": DRIVE}));
        for (id, module) in [
            (CALENDAR, "calendar"),
            (SOUND, "recordings"),
            (WIKI, "wiki"),
        ] {
            let of = json!({"keeper:module": module});
            insert(db, "kg_nodes", &node(id, "Collection", module, &of));
        }
        insert(db, "kg_nodes", &node(MINUTES, "Resource", "Minutes", &json!({})));
        let dated = json!({"okf:extra": {"date": "2026-12-22"}});
        insert(db, "kg_nodes", &node(TAGGED, "Resource", "A quiet day", &dated));
        insert(db, "kg_tags", &json!({
            "graph": DB, "id": "tag", "text": "journal/daily", "label": null, "revision": "1",
            "created_event_id": "e", "updated_event_id": "e", "author_actor": "server",
            "author_client": "server",
        }));
        insert(db, "kg_node_tags", &json!({
            "graph": DB, "id": "of", "node_id": TAGGED, "tag_id": "tag", "created_event_id": "e",
            "author_actor": "server", "author_client": "server",
        }));
        for (entry, node) in [("sound", SOUND), ("dir1", WIKI)] {
            insert(db, "kg_file_refs", &json!({
                "entry_id": entry, "graph": DB, "node_id": node, "node_kind": "Collection",
            }));
        }
    })
    .await;
    for text in texts {
        w.server.seed(text.as_bytes());
    }
    w
}

impl World {
    async fn ask(&self, core: &Core, operation: &str, more: Value) -> Result<Value, String> {
        let mut input = json!({"target": self.asking(DB)["target"]});
        for (key, value) in more.as_object().expect("fields") {
            input[key] = value.clone();
        }
        let answer = core.local().call(operation, input).await;
        answer.map_err(|error| error.detail)
    }

    /// The changes of the graph this device keeps to send; one that another holds as well
    /// is withdrawn.
    async fn kept(&self, core: &Core) -> usize {
        let answer = self.ask(core, "graph.pending", json!({})).await;
        let answer = answer.expect("the queue");
        let entries = answer["entries"].as_array().expect("entries");
        let kept = |entry: &&Value| entry["state"] != "withdrawn";
        entries.iter().filter(kept).count()
    }
}

fn plan() -> Value {
    json!({"folder": "work", "calendar": "primary", "id": "plan", "on": "2026-12-23"})
}

/// The story's own way: a recording made during a meeting is reached from it, and the
/// meeting from the recording, by one change of the graph. Looking at the event before
/// made none (INV-5).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_recording_made_during_a_meeting_is_reached_from_it() {
    let w = a_meeting().await;
    let core = w.core();
    let event = || w.ask(&core, "calendar.event", json!({"event": plan()}));
    for _ in 0..10 {
        let before = event().await.expect("the event");
        assert_eq!(
            (&before["tied"], &before["offered"]),
            (&json!([]), &json!([]))
        );
        assert_eq!(before["untieable"], Value::Null);
    }
    assert_eq!(w.kept(&core).await, 0);

    for tied in [1, 0] {
        let ruled = w.ask(&core, "calendar.tie_by_time", json!({})).await;
        assert_eq!(ruled.expect("the rule")["tied"], json!(tied));
        assert_eq!(w.kept(&core).await, 1, "one change, once");
    }
    let said = w.ask(&core, "calendar.meetings", json!({})).await;
    let said = said.expect("the meetings");
    let [talk] = &said["recordings"].as_array().expect("recordings")[..] else {
        panic!("one recording: {said}");
    };
    assert_eq!(talk["entry"], TALK);
    assert_eq!(talk["folder"], "recordings/2026-12-23 1002 harbor-talk");
    let meeting = &talk["meeting"];
    assert_eq!(meeting["title"], "Planning");
    assert_eq!(
        (&meeting["by_time"], &meeting["waiting"]),
        (&json!(true), &json!(true))
    );
    assert_eq!(meeting["at"]["id"], "plan");
    // What says when it was made is brought once.
    let manifest = keeper_testkit::blob_id(manifest().as_bytes());
    assert_eq!(w.server.gets_of(&manifest), 1);

    let of = event().await.expect("the event");
    let [tied] = &of["tied"].as_array().expect("what is tied")[..] else {
        panic!("one thing: {of}");
    };
    assert_eq!(
        (&tied["kind"], &tied["by_time"], &tied["edge"]),
        (&json!("recording"), &json!(true), &meeting["edge"])
    );
}

/// A recording whose transcript is marked private is private as a whole: the person has
/// it beside its meeting, and nobody else hears that there is one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_is_private_is_no_meeting() {
    let (talk, said) = (manifest(), "What was said. #private\n");
    let w = a_meeting_with(
        &[
            entry(TALK, "sound", "2026-12-23 1002 harbor-talk", None),
            entry("talk-manifest", TALK, "manifest.json", Some(&talk)),
            entry("talk-said", TALK, "transcript.md", Some(said)),
        ],
        &[&talk, said],
    )
    .await;
    let core = w.core();
    let ruled = w.ask(&core, "calendar.tie_by_time", json!({})).await;
    assert_eq!(ruled.expect("the rule")["tied"], json!(1));

    let program = keeper_runtime::Relayed::Wire(keeper_runtime_api::Door::Cli);
    let target = w.asking(DB)["target"].clone();
    let month = w.asking(DB);
    let event = json!({"target": target, "event": plan()});
    let page = json!({"target": target, "date": "2026-12-23"});
    for (operation, input) in [
        ("calendar.days", month),
        ("calendar.event", event),
        ("calendar.page", page),
        ("calendar.meetings", json!({"target": target})),
    ] {
        let own = core.local().call(operation, input.clone()).await;
        let own = own
            .unwrap_or_else(|error| panic!("{operation}: {error}"))
            .to_string();
        let told = core.local().relayed(program, operation, input).await;
        let told = told
            .unwrap_or_else(|error| panic!("{operation}: {error}"))
            .to_string();
        for part in ["harbor-talk", TALK] {
            assert!(!told.contains(part), "{operation}: {told}");
        }
        let has_it = matches!(operation, "calendar.event" | "calendar.meetings");
        assert_eq!(own.contains("harbor-talk"), has_it, "{operation}: {own}");
    }
}

/// What another program says of the talk (D-66), in a folder that says another time.
fn heard(changes: &Value) -> String {
    let mut one = json!({
        "schema": "keeper.recording.v1", "source": "omi", "source_id": "talk", "revision": 1,
        "audio": "audio.mp3", "recorded_at": "2026-12-23T09:02:00.480+00:00",
        "ended_at": "2026-12-23T09:17:00+00:00", "duration_ms": 899_520,
        "time_quality": "good", "device": {"name": "Omi"}, "overlaps": [],
    });
    for (key, value) in changes.as_object().expect("keys") {
        one[key] = value.clone();
    }
    one.to_string()
}

/// The entries of a folder with `document` and its audio.
fn heard_in(folder: &str, name: &str, document: &str) -> Vec<Value> {
    let mut audio = entry(&format!("{folder}-a"), folder, "audio.mp3", Some("sound"));
    audio["media_type"] = json!("audio/mpeg");
    let document = entry(
        &format!("{folder}-d"),
        folder,
        "recording.json",
        Some(document),
    );
    vec![entry(folder, "sound", name, None), audio, document]
}

/// A recording another program made is tied by the time its own document says, whatever
/// its folder is called. One whose time nobody vouches for is offered with that word.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_recording_from_elsewhere_is_tied_by_its_documents_time() {
    for (quality, tied) in [("good", 1_usize), ("corrected", 1), ("uncertain", 0)] {
        let document = heard(&json!({"time_quality": quality}));
        let recorded = heard_in(TALK, "2024-01-01 0000 omi", &document);
        let w = a_meeting_with(&recorded, &[&document]).await;
        let core = w.core();
        for tied in [tied, 0] {
            let ruled = w.ask(&core, "calendar.tie_by_time", json!({})).await;
            assert_eq!(ruled.expect("the rule")["tied"], json!(tied), "{quality}");
        }
        assert_eq!(w.kept(&core).await, tied, "{quality}");
        let said = w.ask(&core, "calendar.meetings", json!({})).await;
        let said = said.expect("the meetings")["recordings"][0].clone();
        assert_eq!(said["entry"], TALK);
        let of = w
            .ask(&core, "calendar.event", json!({"event": plan()}))
            .await;
        let of = of.expect("the event");
        if tied == 1 {
            assert_eq!(said["meeting"]["at"]["id"], "plan");
            assert_eq!(of["tied"][0]["kind"], "recording");
            assert_eq!(of["offered"], json!([]));
        } else {
            assert_eq!(
                (&said["meeting"], &said["offered"][0]["title"]),
                (&Value::Null, &json!("Planning"))
            );
            assert_eq!(of["tied"], json!([]));
            assert_eq!(of["offered"][0]["title"], "Omi");
            let when = of["offered"][0]["when"].as_str().expect("a time");
            assert!(when.ends_with(", time uncertain"), "{when}");
        }
    }
}

/// Two folders hold one recording: the one that counts is tied, by its own time, and the
/// other is nowhere said, whichever of the two is met first.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn of_two_folders_of_one_recording_from_elsewhere_one_is_tied() {
    // The first revision had the time wrong: by it the talk is of no meeting.
    let old =
        heard(&json!({"recorded_at": "2026-12-23T09:40:00Z", "ended_at": "2026-12-23T11:00:00Z"}));
    let new = heard(&json!({"revision": 2, "time_quality": "corrected"}));
    for names in [["a", "b"], ["b", "a"]] {
        let mut recorded = heard_in(OLD_TALK, names[0], &old);
        recorded.extend(heard_in(TALK, names[1], &new));
        let w = a_meeting_with(&recorded, &[&old, &new]).await;
        let core = w.core();
        let ruled = w.ask(&core, "calendar.tie_by_time", json!({})).await;
        assert_eq!(ruled.expect("the rule"), json!({"tied": 1, "left": 0}));
        let said = w.ask(&core, "calendar.meetings", json!({})).await;
        let said = said.expect("the meetings");
        let [one] = &said["recordings"].as_array().expect("recordings")[..] else {
            panic!("one recording: {said}");
        };
        assert_eq!(
            (&one["entry"], &one["meeting"]["title"]),
            (&json!(TALK), &json!("Planning"))
        );
        let of = w
            .ask(&core, "calendar.event", json!({"event": plan()}))
            .await;
        let of = of.expect("the event");
        assert_eq!(
            (of["tied"].as_array().map(Vec::len), &of["offered"]),
            (Some(1), &json!([]))
        );
        assert_eq!(w.kept(&core).await, 1);
    }
}

/// Offline, what is tied to one meeting waits as one change: the event has its one node,
/// and shows what is tied to it at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_is_tied_offline_is_there_at_once() {
    let w = a_meeting().await;
    let core = w.core();
    let event = || w.ask(&core, "calendar.event", json!({"event": plan()}));
    // While the server is there the month and the talk's times are brought.
    assert!(event().await.is_ok());
    let talk = "recordings/2026-12-23 1002 harbor-talk/manifest.json";
    let brought = w.ask(&core, "files.get", json!({"drive": "tg", "path": talk}));
    brought.await.expect("the talk's document");
    w.opener.last().set_link(LinkState::Offline);
    let replica = Arc::clone(&w.hq.sources()[0].replica);
    assert!(eventually(|| replica.state().link == LinkState::Offline).await);

    let ruled = w.ask(&core, "calendar.tie_by_time", json!({})).await;
    assert_eq!(ruled.expect("the rule")["tied"], json!(1));
    let said = w.ask(&core, "calendar.meetings", json!({})).await;
    let said = said.expect("the meetings");
    assert_eq!(
        said["recordings"][0]["meeting"]["by_time"],
        json!(true),
        "{said}"
    );
    let page = json!({"event": plan(), "node": MINUTES});
    let answer = w.ask(&core, "calendar.tie", page).await.expect("an answer");
    assert_eq!(answer["ok"], json!(true), "{answer}");
    assert_eq!(w.kept(&core).await, 1);
    let of = event().await.expect("the event");
    let kinds: Vec<&Value> = of["tied"]
        .as_array()
        .expect("what is tied")
        .iter()
        .map(|tied| &tied["kind"])
        .collect();
    // What a person tied comes before what was tied by time.
    assert_eq!(kinds, ["other", "recording"]);
}

const FERRY: &str = "01JENTRY00000000000FERRY00";
const FERRY_NODE: &str = "01JNDE0000000000000FERRY00";
const DRIVE_NODE: &str = "01JNDE000000000000TGDRV000";
const INBOX_NODE: &str = "01JNDE0000000000000BXX0000";

/// A note that waited in the inbox of a drive of OKF 0.3, tied to a meeting, its file moved
/// into its place (D-74): the drive's own words are read by the version it declares and
/// with the names its domain has (D-67), through the files module and the real reader, and
/// the meeting keeps it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_filed_note_of_okf_0_3_says_what_it_says_and_stays_with_its_meeting() {
    let text = "---\ntitle: Ferry times\ntype: note\ntags: sea, harbor\nstale_after: 2027-01-01\n\
                resource: https://example.com/ferries\nsuperseded_by: minutes.md\n---\n\
                See [the minutes](minutes.md) and [once more](./minutes.md).\n";
    let work = agenda("primary", &json!([at_ten("plan")]));
    let rows = [
        entry("box", "root1", "inbox", None),
        entry("minutes-page", "dir1", "minutes.md", Some("said")),
        entry(FERRY, "dir1", "ferry.md", Some(text)),
    ];
    let w = World::with_rows(&[("work", &work)], &rows, |db| {
        pulled(db, &json!({"files_domain": DB}));
        pulled(db, &json!({"files_drive": DRIVE}));
        let names = json!({"okf:profile_version": 5, "okf:profile_nodes": {
            "okf:superseded_by": MINUTES, "okf:stale_after": MINUTES, "okf:resource": MINUTES,
        }});
        let named = "UPDATE kg_nodes SET properties = ?1 WHERE id = 'n1'";
        db.execute(named, [names.to_string()]).expect("the names");
        let waits = json!({"okf:integrity": "untrusted"});
        for (id, kind, title, held) in [
            (
                CALENDAR,
                "Collection",
                "calendar",
                json!({"keeper:module": "calendar"}),
            ),
            (
                DRIVE_NODE,
                "Collection",
                "tg",
                json!({"okf:drive_okf_version": "0.3"}),
            ),
            (INBOX_NODE, "Collection", "inbox", json!({})),
            (WIKI, "Collection", "notes", json!({})),
            (MINUTES, "Resource", "Minutes", json!({})),
            (FERRY_NODE, "Resource", "outside content", waits),
        ] {
            insert(db, "kg_nodes", &node(id, kind, title, &held));
        }
        for (entry, node, kind) in [
            ("root1", DRIVE_NODE, "Collection"),
            ("box", INBOX_NODE, "Collection"),
            ("dir1", WIKI, "Collection"),
            ("minutes-page", MINUTES, "Resource"),
            (FERRY, FERRY_NODE, "Resource"),
        ] {
            insert(
                db,
                "kg_file_refs",
                &json!({
                    "entry_id": entry, "graph": DB, "node_id": node, "node_kind": kind,
                }),
            );
        }
        insert(
            db,
            "kg_edges",
            &json!({
                "graph": DB, "id": "01JEDGE0000000000000BXX000", "from_id": INBOX_NODE,
                "to_id": FERRY_NODE, "type": "contains", "properties": "{}", "lifecycle": "active",
                "revision": "1", "created_event_id": "e", "updated_event_id": "e",
                "author_actor": "server", "author_client": "server",
            }),
        );
    })
    .await;
    w.server.seed(text.as_bytes());
    let core = w.core();
    // While the server is there the month and the note's words are brought.
    let event = || w.ask(&core, "calendar.event", json!({"event": plan()}));
    assert!(event().await.is_ok());
    let path = json!({"drive": "tg", "path": "notes/ferry.md"});
    w.ask(&core, "files.get", path).await.expect("its words");
    w.opener.last().set_link(LinkState::Offline);
    let replica = Arc::clone(&w.hq.sources()[0].replica);
    assert!(eventually(|| replica.state().link == LinkState::Offline).await);

    let tie = json!({"event": plan(), "node": FERRY_NODE});
    let tied = w.ask(&core, "calendar.tie", tie).await.expect("an answer");
    assert_eq!(tied["ok"], json!(true), "{tied}");
    let filing = json!({"edit": {"kind": "file_entry", "entry_id": FERRY, "folder": "dir1"}});
    let filed = w.ask(&core, "graph.edit", filing).await.expect("an answer");
    assert_eq!(
        (&filed["kept"], &filed["unread"]),
        (&json!(true), &Value::Null),
        "{filed}"
    );
    let gave = &filed["filed"]["gave"];
    assert_eq!(gave["title"], "Ferry times");
    // From 0.3 on a bare text is one tag; a drive of 0.2 has two here.
    assert_eq!(gave["tags"], json!(["sea,-harbor"]));
    assert_eq!(
        gave["properties"],
        json!({"okf:type": "note", "okf:stale_after": "2027-01-01",
               "okf:resource": "https://example.com/ferries"})
    );
    // Its place, one link to the minutes, and that they replace it.
    let made = filed["filed"]["made"].as_array().expect("edges");
    assert_eq!(made.len(), 3, "{filed}");

    let of = event().await.expect("the event");
    let [tied] = &of["tied"].as_array().expect("what is tied")[..] else {
        panic!("one thing: {of}");
    };
    assert_eq!(tied["node"], FERRY_NODE, "{tied}");
    assert_eq!(
        w.kept(&core).await,
        2,
        "the tie and the filing, each by itself"
    );
}

/// E10-REQ-16 inside one domain: what lies in another drive of it than the calendars do is
/// not tied, by whoever asks.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_lies_in_another_drive_is_not_tied() {
    let w = a_meeting().await;
    let core = w.core();
    let there = json!({"event": plan(), "entry": THERE});
    let answer = w
        .ask(&core, "calendar.tie", there)
        .await
        .expect("an answer");
    assert_eq!(answer["ok"], json!(false));
    let said = answer["sentence"].as_str().expect("a sentence");
    assert!(
        said.contains("another drive") && !said.contains("papers"),
        "{said}"
    );
    assert_eq!(w.kept(&core).await, 0);
}

/// E10-REQ-12: a day whose note the drive has leads to it; one without can be written,
/// and is not while the server is away.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_day_leads_to_its_page() {
    let w = a_meeting().await;
    let core = w.core();
    let day = |date: &str| w.ask(&core, "calendar.page", json!({"date": date}));
    let quiet = day("2026-12-22").await.expect("a day");
    assert_eq!(quiet["page"]["node"], TAGGED);
    assert_eq!(quiet["page"]["title"], "A quiet day");
    let free = day("2026-12-23").await.expect("a day");
    assert_eq!(
        (&free["page"], &free["closed"]),
        (&Value::Null, &Value::Null)
    );
    w.opener.last().set_link(LinkState::Offline);
    let replica = Arc::clone(&w.hq.sources()[0].replica);
    assert!(eventually(|| replica.state().link == LinkState::Offline).await);
    let refused = w
        .ask(&core, "calendar.write_day", json!({"date": "2026-12-23"}))
        .await;
    let said = refused.expect_err("nothing is written now");
    assert!(
        said.starts_with("The server could not be reached"),
        "{said}"
    );
}

/// No program reaches what ties, takes away or writes: it is told what of an operation that
/// is none.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_program_ties_or_writes() {
    let w = a_meeting().await;
    w.opener.last().set_granted(&[DB]);
    let headless = keeperd_over(w.dir.path(), Arc::clone(&w.hq), &[]).await;
    let wire = Client::connect(w.dir.path(), "calendar-test")
        .await
        .expect("connects");
    let target = w.asking(DB)["target"].clone();
    let through = || CallOptions {
        door: Some(Door::Mcp),
        ..CallOptions::default()
    };
    for (operation, input) in [
        ("calendar.tie_by_time", json!({"target": target})),
        (
            "calendar.tie",
            json!({"target": target, "event": plan(), "node": MINUTES}),
        ),
        ("calendar.untie", json!({"target": target, "edge": MINUTES})),
        (
            "calendar.write_day",
            json!({"target": target, "date": "2026-12-23"}),
        ),
        ("calendar.nothing", json!({"target": target})),
    ] {
        let refused = wire.call(operation, input, through()).await;
        assert_eq!(
            refused.expect_err(operation).code,
            Code::NotFound,
            "{operation}"
        );
    }
    for (operation, input) in [
        ("calendar.event", json!({"target": target, "event": plan()})),
        ("calendar.meetings", json!({"target": target})),
    ] {
        assert!(
            wire.call(operation, input, through()).await.is_ok(),
            "{operation}"
        );
    }
    assert_eq!(w.kept(headless.inner()).await, 0);
    drop(headless.stop().await);
}
