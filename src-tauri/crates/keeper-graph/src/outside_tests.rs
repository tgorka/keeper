//! The node of a text from outside (D-95) on the map: the import makes one of
//! every page, and a person sees that text as a part of the file it stands beside.

use keeper_ports::{Replica, RowOp};
use serde_json::{json, Value};
use tempfile::tempdir;

use crate::river_tests::{dispatcher, id, open, target, upsert, Seed, DB};

const ROOT: u32 = 1;
const PAPERS: u32 = 2;
const PLAN: u32 = 3;
const TEXT: u32 = 4;
const NOTE: u32 = 5;
/// The entries of the drive's root and of the folder the papers lie in.
const DRIVE: u32 = 89;
const FOLDER: u32 = 90;

/// The connection that brings them.
const DOCUMENT: &str = "version = 1\nprovider = \"google\"\naccount = \"ana\"\n\
    secret = \"op://connections/ana\"\ninclude = [\"file:doc\"]\nrunner = \"runner-1\"\n\
    target = \"papers\"\ndirection = \"both\"\n";

fn folder(n: u32, parent: u32, name: &str) -> RowOp {
    upsert(
        "files_entries",
        json!({
            "id": id(n), "domain": DB, "drive_key": format!("{DB}/main"), "parent_id": id(parent),
            "name": name, "name_fold": name, "kind": "dir", "content_id": null, "size": null,
            "media_type": null, "mtime_ms": null, "mode": "normal", "revision": "1",
            "lifecycle": "live", "created_event_id": "e", "updated_event_id": "e",
            "updated_seq": "1", "author_actor": "ana", "author_client": "c",
        }),
    )
}

fn file(n: u32, name: &str, author: &str) -> RowOp {
    upsert(
        "files_entries",
        json!({
            "id": id(n), "domain": DB, "drive_key": format!("{DB}/main"), "parent_id": id(FOLDER),
            "name": name, "name_fold": name.to_lowercase(), "kind": "file",
            "content_id": "sha256:0", "size": 5, "media_type": "text/markdown", "mtime_ms": 1,
            "mode": "normal", "revision": "1", "lifecycle": "live", "created_event_id": "e",
            "updated_event_id": "e", "updated_seq": "1", "author_actor": author,
            "author_client": "c",
        }),
    )
}

/// A folder with a plan, the text from outside beside it and a note, each a node.
fn seeded(outside_by: &str) -> Vec<RowOp> {
    let mut seed = Seed::new();
    let version = json!({"okf:profile_version": 3});
    seed.node(ROOT, "Collection", "Drive", version);
    seed.member(ROOT, PAPERS, "Collection", "Papers", json!({}), Some("a"));
    for (n, title) in [
        (PLAN, "The plan"),
        (TEXT, "A further plan"),
        (NOTE, "A note"),
    ] {
        seed.member(PAPERS, n, "Resource", title, json!({}), Some("b"));
        let bound = json!({
            "entry_id": id(n + 100), "graph": DB, "node_id": id(n), "node_kind": "Resource",
        });
        seed.ops.push(upsert("kg_file_refs", bound));
    }
    seed.ops.extend([
        folder(DRIVE, DRIVE, "main"),
        folder(FOLDER, DRIVE, "papers"),
        file(PLAN + 100, "Plan.md", "ana"),
        file(TEXT + 100, "Plan.outside.md", outside_by),
        file(NOTE + 100, "Note.md", "ana"),
        upsert(
            "actors",
            json!({
                "id": "ana", "kind": "person", "display_name": "Ana", "family": null, "dir": DB,
                "created_at_ms": 1, "author_actor": "server", "author_client": "server",
            }),
        ),
        upsert(
            "config_values",
            json!({
                "key": "connections/papers.toml", "dir": DB, "value": json!(DOCUMENT).to_string(), "value_blob": null,
                "revision": 1, "issuer": "ana", "updated_at_ms": 1, "author_actor": "ana",
                "author_client": "c",
            }),
        ),
    ]);
    seed.ops
}

/// How many entries the folder counts, its rows' nodes, those `graph.find` lists
/// in it and finds by a word of both titles, and what the outline has.
async fn seen(ops: Vec<RowOp>) -> (Value, Vec<Value>, [Value; 2], (Vec<String>, u32)) {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    replica.mutate(ops).expect("rows");
    let d = dispatcher(dir.path(), &replica);
    let input = json!({"target": target(), "layout": "journey", "focus": id(PAPERS)});
    let frame = d.call("graph.river", input).await.expect("a frame");
    let stones = frame["stones"].as_array().expect("stones");
    let papers = stones
        .iter()
        .find(|stone| stone["node"]["id"] == id(PAPERS));
    let papers = papers.expect("the folder is drawn");
    let rows = papers["rows"].as_array().expect("rows");
    let rows = rows.iter().map(|row| row["node"]["id"].clone()).collect();
    let find = |more: Value| {
        let mut input = json!({"target": target()});
        input
            .as_object_mut()
            .expect("an object")
            .extend(more.as_object().expect("an object").clone());
        d.call("graph.find", input)
    };
    let listed = find(json!({"collection": id(PAPERS), "direct": true}));
    let listed = listed.await.expect("a list")["count"].clone();
    let named = find(json!({"text": "plan"}));
    let named = named.await.expect("found")["count"].clone();
    let graph = crate::ui::Graph::new(replica.as_ref(), DB);
    let outline = crate::ui::collections(&graph, Some(&id(PAPERS)), 50);
    let outline = outline.items.into_iter().map(|item| item.node.id).collect();
    let above = crate::ui::collections(&graph, Some(&id(ROOT)), 50);
    let members = above.items.first().expect("the folder").members;
    replica.close();
    replica.join();
    let count = papers["entries"].clone();
    (count, rows, [listed, named], (outline, members))
}

/// INV-2: the folder's count, its rows, a search by name and the outline of the
/// Graph pane have the pair once. The text would stand first in all of them.
#[tokio::test(flavor = "current_thread")]
async fn a_folder_counts_the_pair_once() {
    let (count, rows, found, outline) = seen(seeded("connection-own")).await;
    assert_eq!(count, 2);
    assert_eq!(rows, [json!(id(NOTE)), json!(id(PLAN))]);
    assert_eq!(found, [json!(2), json!(1)]);
    assert_eq!(outline, (vec![id(NOTE), id(PLAN)], 2));
    // A person's own file of that name is a page like any other.
    let (count, rows, found, outline) = seen(seeded("ana")).await;
    assert_eq!(count, 3);
    assert_eq!(rows, [json!(id(TEXT)), json!(id(NOTE))]);
    assert_eq!(found, [json!(3), json!(2)]);
    assert_eq!(outline, (vec![id(TEXT), id(NOTE), id(PLAN)], 3));
}
