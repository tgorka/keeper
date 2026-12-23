//! The calendar module over a real `Hq`, a real replica file and a server that has
//! the agenda files (D-62, graph-modules E10 S1): what is only on the server is
//! fetched, a cancelled event stands where a node of the graph is its, a late
//! connection is told, and the socket names no domain it may not read. The drive
//! is fictional.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::Arc;

use keeper_core::hq::Hq;
use keeper_files::Files;
use keeper_ports::LinkState;
use keeper_testkit::store::StandIn;
use keeper_wire_api::client::{CallOptions, Client};
use keeper_wire_api::{Code, Door, WireError};
use serde_json::{json, Value};

use crate::desktop::Shell;
use crate::test_support::{holding_tgdrive_at, keeperd_over, Discovers};
use crate::tests_replicas::{keep_tgdrive, private_dir};
use crate::tests_search::{a_drive, core, entry, eventually, insert, DB};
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
}

impl Shell for Window {
    fn hq(&self) -> Option<Arc<Hq>> {
        Some(Arc::clone(&self.hq))
    }
    fn open_files(&self, hq: &Hq, domain: &str) -> Result<Files, String> {
        if !self.linked {
            return Err("not linked".to_owned());
        }
        crate::ports::open_files(hq, domain)
    }
    fn open_files_here(&self, hq: &Hq, domain: &str) -> Result<Files, String> {
        crate::ports::open_files_here(hq, domain)
    }
    fn open_files_to_fetch(&self, hq: &Hq, domain: &str) -> Result<Files, String> {
        crate::ports::open_files_with(hq, domain, true, false)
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

/// The drive of [`a_drive`], as `files_drive` names it.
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
                a_drive(replica, &rows);
                seed(&rusqlite::Connection::open(replica).expect("the replica"));
            },
            discovers,
            Arc::clone(&opener) as Arc<dyn keeper_ports::Opener>,
            Arc::new(keeper_core::hq::signin::NoAccount),
        )
        .await;
        assert!(eventually(|| hq.domain_link(DB).is_some()).await, "linked");
        Self {
            dir,
            server,
            hq,
            opener,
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
    keeper_files::local::fence_left(&layout, &server, DB).expect("left");
    assert!(left());
    let refused = unlinked.local().call("calendar.days", w.asking(DB)).await;
    assert_eq!(refused.expect_err("it was left").reason, "not_open");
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
