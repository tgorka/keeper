//! The address of a place in a program, from what the agents server says of a
//! domain to the person's edit (graph-modules E07 S5, D-93): the entry of
//! `GET /databases`, the view a real `Hq` keeps of it and `graph.edit` over
//! this composition's graph module. The drive is fictional.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use keeper_files::Files;
use keeper_hq_client::Hq;
use keeper_ports::server::ServerUrl;
use keeper_ports::LinkState;
use keeper_testkit::store::StandIn;
use serde_json::{json, Value};

use crate::desktop::Shell;
use crate::test_support::{holding_tgdrive_at, Discovers};
use crate::tests_replicas::{keep_tgdrive, private_dir};
use crate::tests_search::{a_drive, core, eventually, insert, DB};
use crate::tests_search_fetch::Linked;

const PLACE: &str = "01JPACE0000000000000000000";
const ADDRESS: &str = "obsidian://open?vault=a%20b&file=%27c%27;d";

/// keeper's window over an `Hq`.
struct Window(Arc<Hq>);

impl Shell for Window {
    fn hq(&self) -> Option<Arc<Hq>> {
        Some(Arc::clone(&self.0))
    }
    fn open_files(&self, hq: &Hq, domain: &str) -> Result<Files, String> {
        crate::ports::open_files_here(hq, domain)
    }
    fn open_files_here(&self, hq: &Hq, domain: &str) -> Result<Files, String> {
        crate::ports::open_files_here(hq, domain)
    }
    fn open_files_to_fetch(&self, hq: &Hq, domain: &str) -> Result<Files, String> {
        crate::ports::open_files_here(hq, domain)
    }
    fn vaults(&self) -> Arc<dyn keeper_core_adapter::notes::NotesVaults> {
        crate::ports::DaemonPorts::new(None, crate::shell::ShellLink::new()).vaults()
    }
}

/// What `graph.edit` answers to `address` given to a place of a drive whose
/// server says `program_locators` as `said`, and what `accounts.domains` then
/// says of the drive.
async fn added(said: Option<Value>, address: &str) -> (Value, Value) {
    added_saying("program_locators", said, address).await
}

/// [`added`], the server's entry having `said` as its `member`.
async fn added_saying(member: &str, said: Option<Value>, address: &str) -> (Value, Value) {
    let dir = private_dir();
    let server = StandIn::start(DB);
    let url = server.server_url();
    keep_tgdrive(dir.path(), &url);
    let discovers = Discovers::open();
    if let Some(said) = said {
        discovers.say(member, said);
    }
    let opener = Arc::new(Linked::default());
    let hq = holding_tgdrive_at(
        (&url, server.token()),
        dir.path(),
        |replica| {
            a_drive(replica, &[]);
            let db = rusqlite::Connection::open(replica).expect("the replica");
            let place = json!({
                "graph": DB, "id": PLACE, "kind": "Collection", "title": "Reading",
                "description": null, "description_source_id": null, "properties": "{}",
                "lifecycle": "active", "merged_into_id": null, "revision": "1",
                "lifecycle_revision": "1", "created_event_id": "e", "updated_event_id": "e",
                "author_actor": "server", "author_client": "server",
            });
            insert(&db, "kg_nodes", &place);
        },
        Arc::clone(&discovers) as Arc<dyn keeper_hq_client::routes::Routes>,
        Arc::clone(&opener) as Arc<dyn keeper_ports::Opener>,
        Arc::new(keeper_hq_client::signin::NoAccount),
    )
    .await;
    assert!(eventually(|| hq.domain_link(DB).is_some()).await, "linked");
    // What discovery said is kept once it was read; `keep_tgdrive` wrote 1.
    let read = || {
        let kept = keeper_accounts::read_kept_view(dir.path(), &url);
        kept.is_ok_and(|view| view.read_at_ms != Some(1))
    };
    assert!(eventually(read).await, "discovered");
    // The edit waits on this device: there is no server to take it here.
    opener.last().set_link(LinkState::Offline);
    let replica = Arc::clone(&hq.sources()[0].replica);
    assert!(eventually(|| replica.state().link == LinkState::Offline).await);

    let core = core();
    let shell: Arc<dyn Shell> = Arc::new(Window(Arc::clone(&hq)));
    assert!(core.bind_if_changed(dir.path(), &shell).expect("binds"));
    let server = ServerUrl::parse(&url).unwrap().unwrap();
    let target = json!({"server": server.as_str(), "domain": DB});
    let edit = json!({"kind": "connect", "node_id": PLACE, "relation": "contains",
        "outgoing": true, "target": {"kind": "new", "node_kind": "Resource",
        "title": "Pilot's notes", "address": address}});
    let local = core.local();
    let answer = local.call("graph.edit", json!({"target": target, "edit": edit}));
    let answer = answer.await.expect("an answer");
    let view = local.call("accounts.domains", json!({"target": target}));
    let view = view.await.expect("the view");
    (answer, view["domains"][0].clone())
}

/// E07-REQ-16: with `true` in the domain's entry the address is one node; with
/// nothing, `false` or any other value there it is one sentence and no node, and
/// a web page is added all the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_program_s_address_is_taken_only_where_the_server_says_so() {
    let (made, drive) = added(Some(json!(true)), ADDRESS).await;
    assert_eq!((&made["ok"], &made["kept"]), (&json!(true), &json!(true)));
    assert!(made["created_node"].is_string(), "{made}");
    assert_eq!(drive["programLocators"], json!(true));

    for said in [None, Some(json!(false)), Some(json!("yes")), Some(json!(1))] {
        let (refused, drive) = added(said.clone(), ADDRESS).await;
        assert_eq!(
            refused,
            json!({"ok": false, "kept": false, "request_id": null, "created_node": null,
                "sentence": "This drive takes web addresses alone."}),
            "{said:?}"
        );
        assert_eq!(drive["name"], json!(DB), "the drive is there: {said:?}");
        assert_eq!(drive.get("programLocators"), None, "{said:?}");
    }
    let (page, _) = added(None, "https://example.org/a").await;
    assert_eq!(page["kept"], json!(true), "{page}");
}

/// D-125: a server that says it knows a saved panel for outside content is told to
/// the window as such, for a plain `true` alone; one that says nothing, or anything
/// else, is a server no panel is saved to.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_window_hears_what_the_server_says_of_saved_panels() {
    let member = "saved_panels_outside";
    let page = "https://example.org/a";
    let (_, drive) = added_saying(member, Some(json!(true)), page).await;
    assert_eq!(drive["savedPanelsOutside"], json!(true));
    for said in [None, Some(json!(false)), Some(json!("true"))] {
        let (_, drive) = added_saying(member, said.clone(), page).await;
        assert_eq!(drive["name"], json!(DB), "the drive is there: {said:?}");
        assert_eq!(drive.get("savedPanelsOutside"), None, "{said:?}");
    }
}
