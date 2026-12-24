//! The river's file actions against a real agents server: keeperd, paired as a
//! person, does what keeper's window asks of it over its Core API — a new
//! file and folder, a save, a rename, a deletion — and the river map drawn from
//! its replica shows each one when the call returns.
//!
//! `#[ignore]`: it needs a running keeper-hq whose domain holds a drive its OKF
//! import has seeded (keeper-hq's e2e scenario `okf_import`: drive `main` with
//! `10-notes/a.md`, `b.md`…, the root under it), and writes to it:
//!
//! ```sh
//! KEEPER_HQ_LIVE_URL=http://127.0.0.1:<port> KEEPER_HQ_LIVE_OPERATOR_TOKEN=… \
//! KEEPER_HQ_LIVE_ACTOR=tgorka cargo test --manifest-path src-tauri/Cargo.toml \
//!   -p keeper-daemon river_live -- --ignored --nocapture
//! ```

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use keeper_core::error::CoreError;
use keeper_core::platform::Platform;
use keeper_hq_client::routes::HttpRoutes;
use keeper_hq_client::Hq;
use keeper_runtime::LocalDispatcher;
use serde_json::{json, Value};

const DOMAIN: &str = "tgdrive";

struct Device {
    dir: PathBuf,
    keychain: Mutex<HashMap<String, String>>,
}

impl Platform for Device {
    fn data_dir(&self) -> Result<PathBuf, CoreError> {
        Ok(self.dir.clone())
    }
    fn keychain_set(&self, key: &str, value: &str) -> Result<(), CoreError> {
        let mut items = self.keychain.lock().expect("keychain");
        items.insert(key.to_owned(), value.to_owned());
        Ok(())
    }
    fn keychain_get(&self, key: &str) -> Result<Option<String>, CoreError> {
        Ok(self.keychain.lock().expect("keychain").get(key).cloned())
    }
    fn keychain_delete(&self, key: &str) -> Result<(), CoreError> {
        self.keychain.lock().expect("keychain").remove(key);
        Ok(())
    }
    fn open_url(&self, _: &str) -> Result<(), CoreError> {
        Ok(())
    }
    fn notify(&self, _: &str, _: &str, _: &keeper_core::vm::NotifyTarget) -> Result<(), CoreError> {
        Ok(())
    }
    fn sidecar_path(&self, _: &str) -> Result<PathBuf, CoreError> {
        Err(CoreError::Unsupported("no sidecars".to_owned()))
    }
    fn exclude_from_backup(&self, _: &Path) -> Result<(), CoreError> {
        Ok(())
    }
    fn set_badge_count(&self, _: Option<u32>) -> Result<(), CoreError> {
        Ok(())
    }
}

fn required(key: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| panic!("river_live requires {key}"))
}

/// A code for `actor`'s first device, as the operator issues it (curl: this
/// crate links no HTTP client of its own).
fn code(server: &str) -> String {
    let answer = std::process::Command::new("curl")
        .args(["-fsS", "-X", "POST", "-H", "content-type: application/json"])
        .args([
            "-H",
            &format!(
                "authorization: Bearer {}",
                required("KEEPER_HQ_LIVE_OPERATOR_TOKEN")
            ),
        ])
        .args([
            "-d",
            &json!({"actorId": required("KEEPER_HQ_LIVE_ACTOR")}).to_string(),
        ])
        .arg(format!("{server}/pair/start"))
        .output()
        .expect("curl");
    let answer: Value = serde_json::from_slice(&answer.stdout).expect("a code");
    answer["code"].as_str().expect("a code").to_owned()
}

struct Live {
    local: LocalDispatcher,
    target: Value,
}

impl Live {
    async fn call(&self, operation: &str, mut input: Value) -> Value {
        input["target"] = self.target.clone();
        let started = Instant::now();
        let answer = self
            .local
            .call(operation, input.clone())
            .await
            .unwrap_or_else(|e| panic!("{operation} {input}: {e:?}"));
        println!("{operation} {} ms", started.elapsed().as_millis());
        answer
    }

    async fn edit(&self, edit: Value) -> Value {
        let answer = self.call("graph.edit", json!({"edit": edit})).await;
        assert_eq!(answer["ok"], true, "{edit}: {answer}");
        answer
    }

    /// The members the map shows in collection `node`: title → id.
    async fn members(&self, node: &str) -> HashMap<String, String> {
        let page = self
            .call("graph.find", json!({"collection": node, "direct": true}))
            .await;
        page["groups"]
            .as_array()
            .expect("groups")
            .iter()
            .flat_map(|g| g["hits"].as_array().expect("hits"))
            .map(|hit| {
                let text = |key: &str| hit["node"][key].as_str().expect("text").to_owned();
                (text("title"), text("id"))
            })
            .collect()
    }

    async fn named(&self, title: &str) -> String {
        let page = self.call("graph.find", json!({"text": title})).await;
        page["groups"]
            .as_array()
            .expect("groups")
            .iter()
            .flat_map(|g| g["hits"].as_array().expect("hits"))
            .find(|hit| hit["node"]["title"] == title)
            .unwrap_or_else(|| panic!("{title} is on the map: {page}"))["node"]["id"]
            .as_str()
            .expect("id")
            .to_owned()
    }
}

fn inline(text: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(text)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a running keeper-hq with an imported drive; see the module docs"]
async fn river_live_file_actions_reach_the_drive_and_the_map() {
    let dir = tempfile::tempdir().expect("dir");
    let server = required("KEEPER_HQ_LIVE_URL");
    let device = Arc::new(Device {
        dir: dir.path().to_path_buf(),
        keychain: Mutex::default(),
    });
    let hq = Hq::new(
        device,
        Arc::new(keeper_replica::SyncularOpener),
        Arc::new(HttpRoutes::new()),
        Arc::new(keeper_hq_client::signin::NoAccount),
        "river live".to_owned(),
        || keeper_hq_client::DeviceHosts::same("river"),
    );
    hq.start().await.expect("starts");
    hq.set_server(&server).await.expect("the address");
    hq.pair_redeem(&code(&server)).await.expect("paired");
    let deadline = Instant::now() + Duration::from_secs(30);
    while hq.domain_link(DOMAIN).is_none() {
        assert!(Instant::now() < deadline, "the domain is not linked");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let keeperd = crate::test_support::keeperd_over(dir.path(), Arc::clone(&hq), &[]).await;
    let listed = keeperd
        .inner()
        .local()
        .call("app.domains", json!({}))
        .await
        .expect("domains");
    let address = listed["domains"][0]["server"].clone();
    let live = Live {
        local: keeperd.inner().local(),
        target: json!({"server": address, "domain": DOMAIN}),
    };
    // The drive and its graph, synced.
    let deadline = Instant::now() + Duration::from_secs(30);
    let notes = loop {
        let page = live
            .local
            .call(
                "graph.find",
                json!({"target": live.target, "text": "notes"}),
            )
            .await;
        let found = page.ok().and_then(|page| {
            page["groups"].as_array()?.iter().find_map(|g| {
                g["hits"].as_array()?.iter().find_map(|h| {
                    (h["node"]["title"] == "notes")
                        .then(|| h["node"]["id"].as_str().map(str::to_owned))?
                })
            })
        });
        if let Some(found) = found {
            break found;
        }
        assert!(Instant::now() < deadline, "the graph did not sync");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };

    // A new document: on the drive, and on the map with what it says.
    let text = "---\ntitle: River idea\ndescription: First\ntags: [River, two]\ntype: note\nmood: calm\n---\n\
                See [a](a.md) and [stem](stem-only.md){ :cites }.\n";
    let put = live
        .call(
            "files.put",
            json!({"drive": "main", "path": "10-notes/river-idea.md", "content": inline(text)}),
        )
        .await;
    assert_eq!(put["outcome"], "accepted", "{put}");
    let entry = put["entry_id"].as_str().expect("an entry").to_owned();
    live.edit(json!({"kind": "add_entry", "entry_id": entry, "text": text}))
        .await;
    let shown = live.members(&notes).await;
    let idea = shown.get("River idea").expect("on the map").clone();
    let view = live.call("graph.view_node", json!({"node": idea})).await;
    assert_eq!(view["description"], "First");
    assert_eq!(view["tags"], json!(["river", "two"]));
    assert_eq!(view["locator"]["entry_id"], json!(entry));

    // Saved: its title, tags and links follow, and the drive holds the bytes.
    let after =
        "---\ntitle: River plan\ntags: [river]\ntype: guide\n---\nSee [stem](stem-only.md).\n";
    let put = live
        .call(
            "files.put",
            json!({"entry": entry, "content": inline(after)}),
        )
        .await;
    assert_eq!(put["outcome"], "accepted", "{put}");
    live.edit(json!({"kind": "sync_document", "node_id": idea, "before": text, "text": after}))
        .await;
    let view = live.call("graph.view_node", json!({"node": idea})).await;
    assert_eq!(view["node"]["title"], "River plan");
    assert_eq!(view["tags"], json!(["river"]));
    assert_eq!(view["description"], Value::Null);
    let got = live.call("files.get", json!({"entry": entry})).await;
    let path = got["path"]
        .as_str()
        .or(got["file"].as_str())
        .unwrap_or_default();
    println!("files.get {got}");
    if !path.is_empty() {
        assert_eq!(std::fs::read_to_string(path).expect("the file"), after);
    }

    // Renamed: the same node, its tags and links with it.
    let moved = live
        .call(
            "files.move",
            json!({"entry": entry, "to_drive": "main", "to": "10-notes/river-final.md"}),
        )
        .await;
    assert_eq!(moved["outcome"], "accepted", "{moved}");
    live.edit(json!({"kind": "set_title", "node_id": idea, "title": "river-final"}))
        .await;
    assert_eq!(live.members(&notes).await.get("river-final"), Some(&idea));

    // A new folder, empty, is a stone; a file in it is its member.
    let made = live
        .call(
            "files.mkdir",
            json!({"drive": "main", "path": "10-notes/40-trips"}),
        )
        .await;
    assert_eq!(made["outcome"], "created", "{made}");
    live.edit(json!({"kind": "add_entry", "entry_id": made["id"]}))
        .await;
    let trips = live.members(&notes).await["trips"].clone();
    for name in ["saltmarsh", "hill"] {
        let body = format!("# {name}\n");
        let put = live
            .call(
                "files.put",
                json!({"drive": "main", "path": format!("10-notes/40-trips/{name}.md"),
                       "content": inline(&body)}),
            )
            .await;
        live.edit(json!({"kind": "add_entry", "entry_id": put["entry_id"], "text": body}))
            .await;
    }
    assert_eq!(live.members(&trips).await.len(), 2);

    // The document deleted: gone from the drive and the map.
    let deleted = live.call("files.delete", json!({"entry": entry})).await;
    assert_eq!(deleted["outcome"], "accepted", "{deleted}");
    live.edit(json!({"kind": "archive_tree", "node_id": idea}))
        .await;
    let shown = live.members(&notes).await;
    assert!(!shown.contains_key("river-final"), "{shown:?}");

    // The whole folder, as the app window deletes it.
    let files = hq.domain_link(DOMAIN).expect("linked");
    println!("deleting 40-trips under {:?}", files.state_dir);
    let listed = live
        .call(
            "files.ls",
            json!({"drive": "main", "path": "10-notes/40-trips"}),
        )
        .await;
    for item in listed["entries"].as_array().expect("entries") {
        live.call("files.delete", json!({"entry": item["id"]}))
            .await;
    }
    live.call("files.delete", json!({"entry": made["id"]}))
        .await;
    live.edit(json!({"kind": "archive_tree", "node_id": trips}))
        .await;
    let shown = live.members(&notes).await;
    assert!(!shown.contains_key("trips"), "{shown:?}");
    let marsh = live.call("graph.find", json!({"text": "saltmarsh"})).await;
    assert_eq!(
        marsh["groups"],
        json!([]),
        "nothing of the folder stays findable"
    );

    // One of each stays, for the import that runs next to agree with: an
    // empty folder, and a document in another one.
    live.call(
        "files.mkdir",
        json!({"drive": "main", "path": "10-notes/60-empty"}),
    )
    .await;
    let kept_in = live
        .call(
            "files.mkdir",
            json!({"drive": "main", "path": "10-notes/50-kept"}),
        )
        .await;
    live.edit(json!({"kind": "add_entry", "entry_id": kept_in["id"]}))
        .await;
    let empty = live
        .call(
            "files.ls",
            json!({"drive": "main", "path": "10-notes/60-empty"}),
        )
        .await;
    live.edit(json!({"kind": "add_entry", "entry_id": empty["folder"]["id"]}))
        .await;
    let kept = "---\ntitle: Kept\ntags: [river]\nmood: calm\n---\nSee [a](a.md).\n";
    let put = live
        .call(
            "files.put",
            json!({"drive": "main", "path": "10-notes/50-kept/kept.md", "content": inline(kept)}),
        )
        .await;
    live.edit(json!({"kind": "add_entry", "entry_id": put["entry_id"], "text": kept}))
        .await;
    let _ = live.named("Kept").await;

    // Nothing is left waiting on this device.
    let pending = live.call("graph.pending", json!({})).await;
    let open: Vec<&Value> = pending["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .filter(|e| e["state"] != "accepted")
        .collect();
    assert!(open.is_empty(), "{pending}");
    let _ = keeperd.stop().await;
}
