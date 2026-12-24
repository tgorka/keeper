//! A text from outside beside a file that was changed on two sides (D-95) is
//! found as a part of that file, once, while a person has not chosen one of them.

use keeper_graph_api::GraphSearchMode;
use serde_json::json;

use super::{id, row, World, DB, ROOT};

/// The folder the connection brings its papers into.
const PAPERS: u32 = 2;

/// `world` follows something outside keeper into [`PAPERS`], and its directory
/// names ana alone.
fn follows(world: &World) {
    let document = "version = 1\nprovider = \"google\"\naccount = \"ana\"\n\
        secret = \"op://connections/ana\"\ninclude = [\"file:doc\"]\nrunner = \"runner-1\"\n\
        target = \"papers\"\ndirection = \"both\"\n";
    world.folder(PAPERS, ROOT, "papers");
    world.write(vec![
        row(
            "config_values",
            json!({
                "key": "connections/papers.toml", "dir": DB, "value": json!(document).to_string(), "value_blob": null,
                "revision": 1, "issuer": "ana", "updated_at_ms": 1, "author_actor": "ana",
                "author_client": "ana.1",
            }),
        ),
        row(
            "actors",
            json!({
                "id": "ana", "kind": "person", "display_name": "Ana", "family": null, "dir": DB,
                "created_at_ms": 1, "author_actor": "server", "author_client": "server",
            }),
        ),
    ]);
}

/// File `n` of `text`, as the connection's runner wrote it.
fn brought(world: &World, n: u32, name: &str, text: &str) {
    world.hold(text.as_bytes());
    let mut op = world.entry(n, PAPERS, name, "file", Some(text.as_bytes()));
    if let keeper_ports::RowOp::Upsert { values, .. } = &mut op {
        values.insert("author_actor".to_owned(), json!("connection-own"));
    }
    world.write(vec![op]);
}

/// INV-2: a word of both texts, one of the file's and one of the outside text's
/// each find the file, once; its node where it has one.
#[test]
fn the_text_from_outside_is_found_once_as_part_of_its_file() {
    let world = World::new();
    follows(&world);
    world.file(
        10,
        PAPERS,
        "Plan.md",
        "# Plan\n\nDig the pond and plant tulips.",
    );
    brought(
        &world,
        11,
        "Plan.outside.md",
        "# Plan\n\nDig the pond and plant lilies.",
    );
    let asked = world.built(None);
    for word in ["pond", "tulips", "lilies"] {
        asked.until_words(word, &["Plan.md"]);
        let hits = asked.hits(GraphSearchMode::Words, word);
        assert_eq!(hits[0].entry, Some(id(10)), "{word}");
    }
    let hits = asked.hits(GraphSearchMode::Words, "lilies");
    assert!(super::plain(&hits[0].passage).contains("lilies"));

    // The importer gave both a node: the file's is what is found.
    world.node(20, "The plan", "", json!({}));
    world.node(21, "The plan", "from outside", json!({}));
    world.bind(10, 20);
    world.bind(11, 21);
    for word in ["pond", "lilies"] {
        super::until("the node is found once", || {
            let hits = asked.hits(GraphSearchMode::Words, word);
            hits.len() == 1 && hits[0].node == Some(id(20))
        });
    }
    // A row of that node that comes again changes nothing of it.
    world.node(21, "The plan", "from outside, again", json!({}));
    super::until("the new words are found", || {
        let hits = asked.hits(GraphSearchMode::Words, "again");
        hits.len() == 1 && hits[0].node == Some(id(20))
    });

    // Once it is gone, so are its words.
    world.delete("kg_file_refs", 11);
    world.delete("kg_nodes", 21);
    world.delete("files_entries", 11);
    asked.until_words("lilies", &[]);
    asked.until_words("tulips", &["The plan"]);
}

/// A person's own file of such a name is found as itself.
#[test]
fn a_name_alone_makes_no_text_from_outside() {
    let world = World::new();
    follows(&world);
    world.file(10, PAPERS, "Plan.md", "Dig the pond.");
    world.file(11, PAPERS, "Plan.outside.md", "Plant lilies.");
    let asked = world.built(None);
    asked.until_words("lilies", &["Plan.outside.md"]);
}

/// What tells such a text from any other file may come after the files: the
/// index looks again then, though no file and no node moved.
#[test]
fn the_index_looks_again_when_the_directory_comes() {
    let world = World::new();
    world.folder(PAPERS, ROOT, "papers");
    world.file(10, PAPERS, "Plan.md", "Dig the pond.");
    brought(&world, 11, "Plan.outside.md", "Plant lilies.");
    let asked = world.built(None);
    asked.until_words("lilies", &["Plan.outside.md"]);
    follows(&world);
    asked.until_words("lilies", &["Plan.md"]);
}
