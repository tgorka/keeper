//! `graph.find` search, filter, collection listing and pagination tests.

use keeper_graph_api::{GraphFindVm, RIVER_LIMITS};
use serde_json::{json, Value};

use super::*;

// ── E01-REQ-08 ─────────────────────────────────────────────────────────

#[tokio::test(flavor = "current_thread")]
async fn file_icons_use_only_live_file_references_in_the_hits_domain() {
    let w = world();
    let input = json!({"collection": id(Y2026), "direct": true, "text": "Tide table"});
    let hit = |page: GraphFindVm| {
        assert_eq!(hits(&page), ids(&[FILE]));
        page.groups[0].hits[0].file_extension.clone()
    };
    assert_eq!(hit(w.found(input.clone()).await), None);
    let file = |number, name: &str, domain: &str, lifecycle: &str| {
        upsert(
            "files_entries",
            json!({
                "id": id(number), "domain": domain, "drive_key": format!("{domain}/notes"),
                "parent_id": id(5001), "name": name, "name_fold": name.to_lowercase(),
                "kind": "file", "content_id": "c1", "size": 42, "media_type": null,
                "mtime_ms": 1, "mode": "normal", "revision": "1", "lifecycle": lifecycle,
                "created_event_id": "e", "updated_event_id": "e", "updated_seq": "1",
                "author_actor": "ana", "author_client": "dev1",
            }),
        )
    };
    let entry = |name: &str, domain: &str, lifecycle: &str| file(5000, name, domain, lifecycle);
    let reference = |number| {
        upsert(
            "kg_file_refs",
            json!({
                "entry_id": id(number), "graph": DB, "node_id": id(FILE), "node_kind": "Resource"
            }),
        )
    };
    w.replica
        .mutate(vec![reference(5000), entry("report.final.PDF", DB, "live")])
        .expect("file metadata");
    let result = w.find(input.clone()).await.expect("typed hit");
    assert!(!result.to_string().contains("report.final"));
    assert_eq!(
        hit(serde_json::from_value(result).expect("page")),
        Some("pdf".into())
    );
    // A page of Keeperbook and a conflict copy of one: the row says no name, so this says it.
    for page in [
        "Ridge.page.html",
        "RIDGE.PAGE.HTML",
        "Ridge.page.sync-conflict-20261225-101112-tablet.html",
    ] {
        w.replica
            .mutate(vec![entry(page, DB, "live")])
            .expect("a page");
        assert_eq!(hit(w.found(input.clone()).await), Some("page".into()));
    }
    w.replica
        .mutate(vec![entry("Ridge.html", DB, "live")])
        .expect("a web page");
    assert_eq!(hit(w.found(input.clone()).await), Some("html".into()));
    for row in [
        entry(".hidden", DB, "live"),
        entry("report.bad suffix", DB, "live"),
        entry("report.md", DB, "deleted"),
        entry("report.png", "elsewhere", "live"),
    ] {
        w.replica.mutate(vec![row]).expect("update file");
        assert_eq!(hit(w.found(input.clone()).await), None);
    }
    w.replica
        .mutate(vec![
            reference(5002),
            file(5002, "other.md", DB, "live"),
            entry("first.png", DB, "live"),
        ])
        .expect("multiple live references");
    assert_eq!(hit(w.found(input.clone()).await), Some("png".into()));
    w.replica
        .mutate(vec![entry("README", DB, "live")])
        .expect("no suffix");
    assert_eq!(hit(w.found(input).await), None);
}

/// E01-REQ-08: text, an incoming relation, a band and a tag together: the
/// fixture's one matching entry, grouped under its collection with the
/// collection's path from the root.
#[tokio::test(flavor = "current_thread")]
async fn a_search_with_every_filter_finds_exactly_its_entries() {
    let w = world();
    let page = w
        .found(json!({"text": "harbor", "incoming": ["okf:links_to"],
                      "priorities": ["high"], "tags": ["harbor"]}))
        .await;
    assert!(page.ok);
    assert_eq!(page.domain, DB);
    assert_eq!(hits(&page), ids(&[HARBOR]));
    assert_eq!(page.count, 1);
    assert_eq!(page.next, None);
    let group = &page.groups[0];
    assert_eq!(
        group.collection.as_ref().map(|c| c.title.as_str()),
        Some("2026")
    );
    let path: Vec<&str> = group.path.iter().map(|n| n.title.as_str()).collect();
    assert_eq!(path, ["tgdrive", "Notes", "Journal", "2026"]);
    let hit = &group.hits[0];
    assert_eq!(hit.incoming, 2);
    assert_eq!(
        hit.node.link,
        format!("keeper://d/{DB}/node/{}", id(HARBOR))
    );
    assert_eq!(
        page.revision,
        w.replica.state().rows.to_string(),
        "read at the replica's revision"
    );
}

/// E01-REQ-08: the text alone matches titles, descriptions and text
/// properties, case-insensitively, active nodes only; hits are grouped by
/// collection in the order of their first hit, priority first, then title.
#[tokio::test(flavor = "current_thread")]
async fn text_matches_titles_descriptions_and_text_properties() {
    let w = world();
    let page = w.found(json!({"text": "  HARBOR "})).await;
    assert_eq!(
        hits(&page),
        ids(&[HARBOR, PILOT, LIGHTS, JETTY, CONCEPT]),
        "{page:?}"
    );
    assert_eq!(page.count, 5);
    let collections: Vec<Option<&str>> = page
        .groups
        .iter()
        .map(|g| g.collection.as_ref().map(|c| c.title.as_str()))
        .collect();
    assert_eq!(collections, [Some("2026"), None]);
    assert!(page.groups[1].path.is_empty());
    // Under a collection: its descendants only.
    let under = w
        .found(json!({"text": "harbor", "collection": id(NOTES)}))
        .await;
    assert_eq!(hits(&under), ids(&[HARBOR, PILOT, LIGHTS, JETTY]));
    // `direct: true` restricts a text search to depth-1 children of the collection (0.14.2).
    let direct_notes = w
        .found(json!({"text": "harbor", "collection": id(NOTES), "direct": true}))
        .await;
    assert_eq!(direct_notes.count, 0);
    assert!(direct_notes.groups.is_empty());
    let direct_y2026 = w
        .found(json!({"text": "harbor", "collection": id(Y2026), "direct": true}))
        .await;
    assert_eq!(hits(&direct_y2026), ids(&[HARBOR, PILOT, LIGHTS, JETTY]));
    assert_eq!(direct_y2026.count, 4);
    // `direct: false` searches descendants even for chip-only filters without `text` (0.14.2).
    let subtree_tag = w
        .found(json!({"collection": id(NOTES), "direct": false, "tags": ["harbor"]}))
        .await;
    assert_eq!(hits(&subtree_tag), ids(&[HARBOR, LIGHTS]));
    assert_eq!(subtree_tag.count, 2);
    let none = w
        .found(json!({"text": "harbor", "collection": id(WORK)}))
        .await;
    assert!(none.groups.is_empty() && none.count == 0);
    // `%` and `_` are taken literally.
    let literal = w.found(json!({"text": "%"})).await;
    assert_eq!(literal.count, 0);
}

/// E01-REQ-08: each filter alone narrows to its own set.
#[tokio::test(flavor = "current_thread")]
async fn each_filter_narrows_alone() {
    let w = world();
    let cases: Vec<(Value, Vec<String>)> = vec![
        (
            json!({"text": "harbor", "kind": "Concept"}),
            ids(&[CONCEPT]),
        ),
        (
            json!({"text": "harbor", "tags": ["#Harbor"]}),
            ids(&[HARBOR, LIGHTS]),
        ),
        (json!({"tags": ["harbor"]}), ids(&[HARBOR, LIGHTS])),
        (
            json!({"text": "harbor", "properties": ["okf:status=draft"]}),
            ids(&[HARBOR, JETTY]),
        ),
        (json!({"outgoing": ["okf:links_to"]}), ids(&[CALL, LOG])),
        (json!({"incoming": ["okf:links_to"]}), ids(&[HARBOR])),
        (
            json!({"text": "harbor", "priorities": ["low"]}),
            ids(&[PILOT]),
        ),
        (json!({"priorities": ["high"]}), ids(&[NOTES, HARBOR])),
    ];
    for (input, expected) in cases {
        let page = w.found(input.clone()).await;
        let mut found = hits(&page);
        found.sort();
        let mut expected = expected;
        expected.sort();
        assert_eq!(found, expected, "{input}");
    }
}

/// E01-REQ-08: a text past 200 characters or empty once trimmed, and a
/// property not written `key=value`, are refused at their member.
#[tokio::test(flavor = "current_thread")]
async fn a_text_or_property_out_of_bounds_is_refused() {
    let w = world();
    invalid(w.find(json!({"text": "   "})).await, "/text");
    invalid(w.find(json!({"text": "x".repeat(201)})).await, "/text");
    let at_bound = w.find(json!({"text": "é".repeat(200)})).await;
    assert!(at_bound.is_ok(), "200 characters are searched");
    for bad in ["status", "=draft", "$x=1", "a\"b=1"] {
        invalid(w.find(json!({"properties": [bad]})).await, "/properties");
    }
    invalid(w.find(json!({"tags": ["!!"]})).await, "/tags");
    invalid(
        w.find(json!({"excluded_tags": ["!!"]})).await,
        "/excluded_tags",
    );
}

// ── E01-REQ-09 ─────────────────────────────────────────────────────────

/// E01-REQ-09: a collection's list without text: its 97 dated entries in
/// one page, newest first, one group, no next page.
#[tokio::test(flavor = "current_thread")]
async fn a_collection_lists_its_entries_newest_first() {
    let w = world();
    let page = w
        .found(json!({"collection": id(Y2023), "limit": 100, "sort": "date"}))
        .await;
    assert_eq!(page.count, 97);
    assert_eq!(page.next, None);
    assert_eq!(page.groups.len(), 1);
    let group = &page.groups[0];
    assert_eq!(
        group.collection.as_ref().map(|c| c.id.clone()),
        Some(id(Y2023))
    );
    let path: Vec<&str> = group.path.iter().map(|n| n.title.as_str()).collect();
    assert_eq!(path, ["tgdrive", "Notes", "Journal", "2023"]);
    let dates: Vec<String> = group
        .hits
        .iter()
        .map(|h| h.node.date.clone().expect("dated"))
        .collect();
    let mut newest_first = dates.clone();
    newest_first.sort_unstable_by(|a, b| b.cmp(a));
    assert_eq!(dates.len(), 97);
    assert_eq!(dates, newest_first);
    assert_eq!(dates[0], day(96));
    // The default is priority, lower first and none last, then title.
    let listed = w.found(json!({"collection": id(Y2026)})).await;
    assert_eq!(listed.groups.len(), 1);
    let titles: Vec<&str> = listed.groups[0]
        .hits
        .iter()
        .map(|h| h.node.title.as_str())
        .collect();
    assert_eq!(
        titles,
        [
            "Harbor walk",
            "Pilot station",
            "Harbor lights",
            "Jetty repairs",
            "Tide table",
            "Winter light"
        ]
    );
}

/// E01-REQ-09: pages of 40, 40 and 17 through `after`, none repeated; the
/// bounds of `limit`, `sort` and `after` are refused at their member.
#[tokio::test(flavor = "current_thread")]
async fn a_collection_pages_through_after() {
    let w = world();
    let mut seen = Vec::new();
    let mut after: Option<String> = None;
    let mut sizes = Vec::new();
    loop {
        let mut input = json!({"collection": id(Y2023), "limit": 40, "sort": "date"});
        if let Some(after) = &after {
            input["after"] = json!(after);
        }
        let page = w.found(input).await;
        assert_eq!(page.count, 97);
        sizes.push(page.groups.iter().map(|g| g.hits.len()).sum::<usize>());
        seen.extend(hits(&page));
        match page.next {
            Some(next) => after = Some(next),
            None => break,
        }
    }
    assert_eq!(sizes, [40, 40, 17]);
    let mut unique = seen.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), 97, "no hit repeated");
    let page = RIVER_LIMITS.find_page;
    for limit in [0, page + 1] {
        invalid(
            w.find(json!({"collection": id(Y2023), "limit": limit}))
                .await,
            "/limit",
        );
    }
    invalid(
        w.find(json!({"collection": id(Y2023), "sort": "$x"})).await,
        "/sort",
    );
    for after in ["x", "-1", "+4", "1.5", ""] {
        invalid(
            w.find(json!({"collection": id(Y2023), "after": after}))
                .await,
            "/after",
        );
    }
}

// ── review: find's bounds, booleans and loops ─────────────────────────

/// At most 16 entries in each list filter.
#[tokio::test(flavor = "current_thread")]
async fn each_list_filter_takes_at_most_16() {
    let w = world();
    let many = |item: &str| json!(vec![item; 17]);
    for (member, item) in [
        ("tags", "harbor"),
        ("priorities", "high"),
        ("incoming", "okf:links_to"),
        ("outgoing", "okf:links_to"),
        ("properties", "k=v"),
    ] {
        let mut input = json!({});
        input[member] = many(item);
        invalid(w.find(input).await, &format!("/{member}"));
        let mut input = json!({});
        input[member] = json!(vec![item; 16]);
        assert!(w.find(input).await.is_ok(), "{member}: 16 is taken");
    }
}

/// `true` and `false` match JSON booleans only; any other value never a
/// boolean.
#[tokio::test(flavor = "current_thread")]
async fn a_boolean_property_matches_only_a_boolean() {
    let w = world();
    for (pair, expected) in [
        ("flag=true", ids(&[HARBOR])),
        ("flag=1", ids(&[LIGHTS])),
        ("flag=false", Vec::new()),
    ] {
        let page = w.found(json!({"properties": [pair]})).await;
        assert_eq!(hits(&page), expected, "{pair}");
    }
}

/// Under a collection, never the collection itself, even where
/// `contains` loops back to it; a hit is grouped under a holder inside
/// the scope.
#[tokio::test(flavor = "current_thread")]
async fn a_search_under_a_collection_stays_inside_it() {
    let w = world();
    let page = w
        .found(json!({"text": "loop", "collection": id(LOOP_A)}))
        .await;
    assert_eq!(hits(&page), ids(&[LOOP_B, SHARED]), "{page:?}");
    let listed = w.found(json!({"collection": id(LOOP_A)})).await;
    assert_eq!(hits(&listed), ids(&[LOOP_B]), "{listed:?}");
    let shared = w
        .found(json!({"text": "shared", "collection": id(LOOP_A)}))
        .await;
    assert_eq!(
        shared.groups[0].collection.as_ref().map(|c| c.id.clone()),
        Some(id(LOOP_B)),
        "the holder inside the scope, not Aside"
    );
    // Outside a scope, the first holder by title.
    let anywhere = w.found(json!({"text": "shared"})).await;
    assert_eq!(
        anywhere.groups[0].collection.as_ref().map(|c| c.id.clone()),
        Some(id(ASIDE))
    );
}

// ── review: the gate over the real replica, the propose form ──────────
