mod memories;
mod rules;

use super::*;
use rusqlite::params;

fn id(n: u32) -> String {
    format!("{n:026}")
}

fn unit(x: f32, y: f32) -> Vec<f32> {
    let mut v = vec![0.0; 384];
    v[0] = x;
    v[1] = y;
    v
}

fn document(
    db: &Connection,
    entry: &str,
    title: &str,
    node: Option<String>,
    text: &str,
) -> Result<()> {
    db.execute(
        "INSERT INTO files VALUES (?,'17',?,?,?,?)",
        params![entry, format!("sha256:{}", digest(text)), node, title, text],
    )?;
    Ok(())
}

fn binding(
    db: &Connection,
    entry: &str,
    ordinal: u32,
    start: usize,
    end: usize,
    xy: (f32, f32),
) -> Result<()> {
    let payload: Vec<_> = unit(xy.0, xy.1)
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect();
    let key = digest(&payload);
    db.execute(
        "INSERT OR IGNORE INTO vectors VALUES (?,?)",
        params![key, payload],
    )?;
    db.execute(
        "INSERT INTO bindings VALUES (?,?,?,?,?,?)",
        params![
            entry,
            ordinal,
            start as i64,
            end as i64,
            digest(format!("{entry}:{ordinal}")),
            key
        ],
    )?;
    Ok(())
}

const BODY: &str = "Café 🛤 via the railway";
const SECOND: &str = "via the railway";

fn fixture() -> Result<Connection> {
    let db = Connection::open_in_memory()?;
    db.execute_batch("
        CREATE TABLE meta(key TEXT PRIMARY KEY,value TEXT);
        INSERT INTO meta VALUES ('domain','demo'),('profile','kce-e5-small-384-v1'),('generation','one'),('epoch','1');
        CREATE TABLE nodes(id TEXT PRIMARY KEY,kind TEXT,title TEXT,revision TEXT DEFAULT '7',tags TEXT DEFAULT '[]');
        CREATE TABLE edges(id TEXT PRIMARY KEY,from_id TEXT,to_id TEXT,type TEXT,revision TEXT DEFAULT '8');
        CREATE TABLE files(entry_id TEXT PRIMARY KEY,revision TEXT,content_id TEXT,node_id TEXT,title TEXT,text TEXT);
        CREATE TABLE bindings(entry_id TEXT,ordinal INTEGER,byte_start INTEGER,byte_end INTEGER,
            input_digest TEXT,vector_digest TEXT,PRIMARY KEY(entry_id,ordinal));
        CREATE TABLE vectors(vector_digest TEXT PRIMARY KEY,payload BLOB);")?;
    for (n, kind, title) in [
        (1, "Collection", "Railway"),
        (2, "Collection", "Café"),
        (3, "Resource", "Map"),
        (4, "Resource", "Archive"),
    ] {
        db.execute(
            "INSERT INTO nodes(id,kind,title) VALUES(?,?,?)",
            params![id(n), kind, title],
        )?;
    }
    db.execute(
        "UPDATE nodes SET tags=? WHERE id=?",
        params![json!(["plan/work-day"]).to_string(), id(3)],
    )?;
    for (n, a, b, relation) in [
        (11, 1, 2, "contains"),
        (12, 1, 3, "contains"),
        (13, 1, 3, "contains"),
        (14, 3, 1, "link"),
        (15, 2, 4, "contains"),
    ] {
        db.execute(
            "INSERT INTO edges(id,from_id,to_id,type) VALUES(?,?,?,?)",
            params![id(n), id(a), id(b), relation],
        )?;
    }
    document(&db, "doc.a", "Routes", Some(id(3)), BODY)?;
    binding(&db, "doc.a", 1, 0, BODY.len() - SECOND.len() + 3, (0., 1.))?;
    binding(
        &db,
        "doc.a",
        2,
        BODY.len() - SECOND.len(),
        BODY.len(),
        (0.8, 0.6),
    )?;
    for (entry, node, text, x) in [
        ("doc.b", None, "Boat", 1.),
        ("doc.c", Some(id(2)), "Car", -1.),
    ] {
        document(&db, entry, text, node, text)?;
        binding(&db, entry, 1, 0, text.len(), (x, 0.))?;
    }
    Ok(db)
}

fn call(e: &mut Engine, db: &Connection, name: &str, args: Value) -> Result<Value> {
    let mut answer = e.call(db, name, &args, &mut |_| Ok(unit(1., 0.)))?;
    assert_eq!(answer["isError"], false);
    let row = answer["structuredContent"].clone();
    assert_eq!(
        serde_json::from_str::<Value>(answer["content"][0]["text"].as_str().context(DENIED)?)?,
        row
    );
    if let Some(budget) = row["budget"].as_u64() {
        answer["resultType"] = json!("complete");
        assert!(serde_json::to_vec(&answer)?.len() <= budget as usize);
        assert_eq!(row["complete"], row["omissions"] == json!([]));
    }
    Ok(row)
}

#[test]
fn closed_inputs_and_budget_range() -> Result<()> {
    let db = fixture()?;
    let mut e = Engine::default();
    assert_eq!(tools().as_array().context(DENIED)?.len(), 8);
    for (tool, args) in [
        ("unknown", json!({})),
        ("context_read", json!({"entry_id":"../test"})),
        ("context_read", json!({"entry_id":"doc.a","domain":"other"})),
        ("context_map", json!({"depth":1})),
        ("context_map", json!({"limit":true})),
        ("context_map", json!({"root":id(1)})),
        ("context_focus", json!({"root":id(1),"offset":200001})),
        ("context_search", json!({"query":"x","budget":4095})),
        ("context_search", json!({"query":"x","budget":32769})),
        ("context_search", json!({"query":"x","budget":4096.0})),
        ("context_search", json!({"query":"x\n"})),
        ("context_search", json!({"query":"é".repeat(257)})),
        ("context_search", json!({"query":"x","offset":-1})),
        (
            "context_assemble",
            json!({"query":"x","predicate":{"root":id(1),"relation":"link","direction":"out"}}),
        ),
        (
            "context_assemble",
            json!({"predicate":{"root":id(1),"relation":"link","direction":"out","extra":1}}),
        ),
        (
            "context_assemble",
            json!({"limit":1,"predicate":{"root":id(1),"relation":"link","direction":"out"}}),
        ),
        ("context_expand", json!({"handle":"abc"})),
        ("memory_propose", json!({"statement":"x"})),
    ] {
        assert!(schema::validate(tool, &args).is_err(), "{tool}");
        assert!(e
            .call(&db, tool, &args, &mut |_| panic!("unexpected encoding"))
            .is_err());
    }
    assert!(e.windows.is_empty());
    Ok(())
}

#[test]
fn graph_paging_binds_defaults_and_places_links_once() -> Result<()> {
    let db = fixture()?;
    let mut e = Engine::default();
    let first = call(
        &mut e,
        &db,
        "context_map",
        json!({"select":" CAFE\u{301} ","limit":1}),
    )?;
    assert_eq!(first["matched_nodes"], 2);
    let args = json!({"revision":first["revision"],"continuation":first["continuation"],"limit":1,"depth":0});
    assert_eq!(
        call(&mut e, &db, "context_map", args.clone())?["nodes"][0]["id"],
        id(2)
    );
    for (key, v) in [
        ("offset", json!(0)),
        ("limit", json!(2)),
        ("root", json!(id(1))),
    ] {
        let mut bad = args.clone();
        bad[key] = v;
        assert!(call(&mut e, &db, "context_map", bad).is_err());
    }
    let focus = call(
        &mut e,
        &db,
        "context_focus",
        json!({"root":id(1),"limit":1}),
    )?;
    assert_eq!(focus["edges"], json!([]));
    let mut next = json!({"revision":focus["revision"],"continuation":focus["continuation"],"root":id(1),"depth":1,"limit":1});
    let second = call(&mut e, &db, "context_map", next.clone())?;
    assert_eq!(second["edges"][0]["id"], id(11));
    next["continuation"] = second["continuation"].clone();
    let third = call(&mut e, &db, "context_map", next)?;
    assert_eq!(third["edges"].as_array().context(DENIED)?.len(), 3);
    assert!(third["continuation"].is_null());
    let depth = call(
        &mut e,
        &db,
        "context_map",
        json!({"revision":focus["revision"],"root":id(2),"depth":2}),
    )?;
    assert_eq!(depth["nodes"][2]["id"], id(3));
    assert_eq!(depth["matched_nodes"], 3);
    assert!(call(
        &mut e,
        &db,
        "context_map",
        json!({"revision":focus["revision"],"root":id(4)})
    )
    .is_err());
    Ok(())
}

#[test]
fn related_filters_cursor_and_graph_integrity() -> Result<()> {
    let db = fixture()?;
    let mut e = Engine::default();
    let focus = call(&mut e, &db, "context_focus", json!({"root":id(1)}))?;
    let mut args = json!({"revision":focus["revision"],"template":"related","direction":"out",
        "root":id(1),"relation":"contains","kind":"Resource","tag":"#Plan / Work day","limit":1});
    let row = call(&mut e, &db, "context_query", args.clone())?;
    assert_eq!(row["rows"][0]["edge_id"], id(12));
    args["continuation"] = row["continuation"].clone();
    assert_eq!(
        call(&mut e, &db, "context_query", args.clone())?["rows"][0]["edge_id"],
        id(13)
    );
    for (key, v) in [
        ("tag", "different"),
        ("direction", "in"),
        ("relation", "HAS_TAG"),
        ("kind", "invalid"),
    ] {
        let mut bad = args.clone();
        bad[key] = json!(v);
        assert!(call(&mut e, &db, "context_query", bad).is_err());
    }
    db.execute("UPDATE edges SET revision='11'", [])?;
    assert!(call(&mut e, &db, "context_query", args).is_err());
    Ok(())
}

#[test]
fn primary_windows_and_predicate_counts() -> Result<()> {
    let db = fixture()?;
    for i in 5..=30 {
        db.execute(
            "INSERT INTO nodes(id,kind,title) VALUES(?,'Collection','Extra')",
            [id(i)],
        )?;
    }
    let mut e = Engine::default();
    let first = e.call(&db, "context_map", &json!({"limit":32}), &mut |_| panic!())?;
    assert_eq!(first["_meta"]["more"], true);
    assert_eq!(first["structuredContent"]["matched_nodes"], 24);
    assert_eq!(
        call(&mut e, &db, "context_map", json!({"offset":24}))?["matched_nodes"],
        4
    );
    let predicate = json!({"root":id(1),"relation":"contains","direction":"out"});
    let row = call(
        &mut e,
        &db,
        "context_assemble",
        json!({"predicate":predicate}),
    )?;
    assert_eq!(row["exact"]["edge_count"], 3);
    assert_eq!(row["exact"]["neighbour_count"], 2);
    assert!(call(
        &mut e,
        &db,
        "context_map",
        json!({"revision":row["graph_revision"]})
    )
    .is_err());
    for n in 20..=120 {
        db.execute(
            "INSERT INTO edges(id,from_id,to_id,type) VALUES(?,?,?,'contains')",
            params![id(n), id(1), id(3)],
        )?;
    }
    let row = call(
        &mut e,
        &db,
        "context_assemble",
        json!({"predicate":predicate,"budget":4096}),
    )?;
    assert_eq!(row["exact"]["edge_count"], 104);
    assert_eq!(row["exact"]["edge_ids"], json!([]));
    assert_eq!(row["omissions"], json!(["graph_id_budget"]));
    Ok(())
}

#[test]
fn fusion_selects_overlapping_utf8_binding_and_preserves_handle() -> Result<()> {
    let db = fixture()?;
    db.execute_batch("PRAGMA query_only=ON;")?;
    let mut e = Engine::default();
    let row = call(
        &mut e,
        &db,
        "context_search",
        json!({"query":"railway","budget":4096}),
    )?;
    let first = &row["items"][0];
    assert_eq!(first["reasons"], json!(["lexical", "semantic", "graph"]));
    assert_eq!(row["items"][1]["reasons"], json!(["semantic"]));
    assert_eq!(row["items"][2]["reasons"], json!(["graph"]));
    assert!(first["excerpt"].is_null());
    assert_eq!(first["citation"]["byte_start"], BODY.len() - SECOND.len());
    let expected = format!(
        r#"["{}",{{"entry_id":"doc.a","revision":"17","content_id":"sha256:{}","byte_start":{},"byte_end":{}}}]"#,
        row["revision"].as_str().context(DENIED)?,
        digest(BODY),
        BODY.len() - SECOND.len(),
        BODY.len()
    );
    assert_eq!(first["handle"], digest(expected));
    let detail = call(
        &mut e,
        &db,
        "context_expand",
        json!({"handle":first["handle"]}),
    )?;
    assert_eq!(detail["revision"], row["revision"]);
    assert_eq!(detail["items"][0]["excerpt"], SECOND);
    assert_eq!(detail["budget"], 8192);
    assert_eq!(
        call(&mut e, &db, "context_read", json!({"entry_id":"doc.a"}))?["excerpt"],
        BODY
    );
    let second = call(
        &mut e,
        &db,
        "context_search",
        json!({"query":"railway","offset":1,"limit":1}),
    )?;
    assert_eq!(second["items"][0]["citation"]["entry_id"], "doc.b");
    assert_eq!(second["omissions"], json!(["result_limit"]));
    Ok(())
}

fn proposal(packet: &Value) -> Value {
    let hit = &packet["items"][0];
    json!({"id":"00000000-0000-4000-8000-000000000001","statement":"Use rail.","kind":"decision","topic":"travel",
        "citation":hit["citation"],"handle":hit["handle"],"revision":packet["revision"]})
}

#[test]
fn proposals_are_bound_to_an_issued_citation_and_single_use_id() -> Result<()> {
    let db = fixture()?;
    let mut e = Engine::default();
    let packet = call(&mut e, &db, "context_assemble", json!({"query":"railway"}))?;
    let draft = proposal(&packet);
    for (path, change) in [
        ("/citation/byte_start", json!(0)),
        ("/citation/byte_end", json!(true)),
        ("/citation/entry_id", json!("doc.c")),
        ("/revision", json!("0".repeat(64))),
        ("/topic", json!("Bad")),
        ("/id", json!("00000000-0000-1000-8000-000000000001")),
        ("/statement", json!(" untrimmed")),
        ("/statement", json!("a\nb")),
        ("/statement", json!("é".repeat(257))),
    ] {
        let mut bad = draft.clone();
        *bad.pointer_mut(path).context(DENIED)? = change;
        assert!(
            e.call(&db, "memory_propose", &bad, &mut |_| panic!())
                .is_err(),
            "{path}"
        );
    }
    let mut bad = draft.clone();
    bad["citation"]["domain"] = json!("extra");
    assert!(e
        .call(&db, "memory_propose", &bad, &mut |_| panic!())
        .is_err());
    assert_eq!(
        e.call(&db, "memory_propose", &draft, &mut |_| panic!())?,
        draft
    );
    assert!(e
        .call(&db, "memory_propose", &draft, &mut |_| panic!())
        .is_err());
    Ok(())
}

#[test]
fn stale_unissued_and_cross_session_handles_are_refused() -> Result<()> {
    let db = fixture()?;
    let mut e = Engine::default();
    let issue = |e: &mut Engine| -> Result<Value> {
        let packet = call(e, &db, "context_search", json!({"query":"railway"}))?;
        Ok(json!({"handle":packet["items"][0]["handle"]}))
    };
    let args = issue(&mut e)?;
    assert!(call(&mut Engine::default(), &db, "context_expand", args.clone()).is_err());
    let forged = json!({"handle":e.windows[0].revision});
    assert!(call(&mut e, &db, "context_expand", forged).is_err());
    e.windows[0].expires = Instant::now();
    assert!(call(&mut e, &db, "context_expand", args).is_err());
    for key in ["generation", "epoch", "domain"] {
        let args = issue(&mut e)?;
        db.execute("UPDATE meta SET value=value || '2' WHERE key=?", [key])?;
        assert!(call(&mut e, &db, "context_expand", args).is_err());
    }
    let args = issue(&mut e)?;
    db.execute("UPDATE files SET revision='18'", [])?;
    assert!(call(&mut e, &db, "context_expand", args).is_err());
    let args = issue(&mut e)?;
    db.execute("UPDATE bindings SET byte_start=0 WHERE ordinal=2", [])?;
    assert!(call(&mut e, &db, "context_expand", args).is_err());
    let args = issue(&mut e)?;
    for _ in 0..MAX_WINDOWS {
        call(&mut e, &db, "context_map", json!({}))?;
    }
    assert!(call(&mut e, &db, "context_expand", args).is_err());
    Ok(())
}

#[test]
fn invalid_vectors_or_corrupt_sources_fail_closed_but_missing_encoder_degrades() -> Result<()> {
    let db = fixture()?;
    let mut e = Engine::default();
    let args = json!({"query":"cafe"});
    for v in [vec![1.], unit(f32::NAN, 0.), unit(2., 0.)] {
        assert!(e
            .call(&db, "context_search", &args, &mut |_| Ok(v.clone()))
            .is_err());
    }
    for sql in [
        "UPDATE files SET text='changed'",
        "UPDATE bindings SET input_digest='bad'",
        "UPDATE bindings SET byte_start=4 WHERE ordinal=2",
        "UPDATE bindings SET ordinal=ordinal+5",
        "UPDATE vectors SET payload=zeroblob(1536)",
    ] {
        db.execute_batch("SAVEPOINT data")?;
        db.execute(sql, [])?;
        assert!(
            call(&mut e, &db, "context_search", args.clone()).is_err(),
            "{sql}"
        );
        db.execute_batch("ROLLBACK TO data; RELEASE data")?;
    }
    assert!(e.windows.is_empty());
    db.execute("DELETE FROM vectors", [])?;
    let fallback = e.call(&db, "context_search", &args, &mut |_| anyhow::bail!("test"))?;
    let packet = &fallback["structuredContent"];
    assert_eq!(
        packet["omissions"],
        json!(["query_encoder", "missing_vectors"])
    );
    assert_eq!(packet["items"][0]["reasons"], json!(["lexical"]));
    Ok(())
}

#[test]
fn wire_budget_counts_escaping_and_only_issues_retained_items() -> Result<()> {
    let db = fixture()?;
    db.execute_batch("DELETE FROM bindings; DELETE FROM files;")?;
    let mut e = Engine::default();
    let text = format!("quote {}", "\"".repeat(1100));
    for i in 1..=16 {
        let entry = format!("quoted-{i:02}");
        document(&db, &entry, "Test", None, &text)?;
        binding(&db, &entry, 1, 0, text.len(), (-1., 0.))?;
    }
    let row = call(
        &mut e,
        &db,
        "context_assemble",
        json!({"query":"quote","limit":16,"budget":4096}),
    )?;
    let count = row["items"].as_array().context(DENIED)?.len();
    assert!((1..16).contains(&count));
    assert_eq!(e.windows[0].citations.len(), count);
    assert_eq!(row["omissions"], json!(["excerpt_budget", "source_budget"]));
    let handle = &row["items"][0]["handle"];
    let small = call(
        &mut e,
        &db,
        "context_expand",
        json!({"handle":handle,"budget":4096}),
    )?;
    assert_eq!(small["omissions"], json!(["excerpt_budget"]));
    let large = call(
        &mut e,
        &db,
        "context_expand",
        json!({"handle":handle,"budget":32768}),
    )?;
    assert_eq!(large["items"][0]["excerpt"], text);
    Ok(())
}

#[test]
fn sixteen_mib_document_uses_replica_offsets_and_utf8_read_pages() -> Result<()> {
    let db = fixture()?;
    let mut e = Engine::default();
    let tail = "endmarker 🧭";
    let start = MAX_DOCUMENT - tail.len();
    let boundary = 32 * 1024 - 1;
    let mut text = " ".repeat(boundary);
    text.push('🧭');
    text.push_str(&" ".repeat(start - text.len()));
    text.push_str(tail);
    document(&db, "large", "Wide", None, &text)?;
    binding(&db, "large", 1, 0, start + 1, (0., -1.))?;
    binding(&db, "large", 2, start, MAX_DOCUMENT, (1., 0.))?;
    drop(text);
    let page = e.call(
        &db,
        "context_read",
        &json!({"entry_id":"large"}),
        &mut |_| panic!(),
    )?;
    assert_eq!(page["_meta"]["more"], true);
    assert_eq!(page["structuredContent"]["citation"]["byte_end"], boundary);
    let row = call(
        &mut e,
        &db,
        "context_assemble",
        json!({"query":"endmarker"}),
    )?;
    assert_eq!(row["items"][0]["excerpt"], tail);
    assert_eq!(row["items"][0]["citation"]["byte_start"], start);
    assert_eq!(row["items"][0]["citation"]["byte_end"], MAX_DOCUMENT);
    let draft = proposal(&row);
    assert_eq!(
        e.call(&db, "memory_propose", &draft, &mut |_| panic!())?,
        draft
    );
    let page = call(
        &mut e,
        &db,
        "context_read",
        json!({"entry_id":"large","byte_start":start}),
    )?;
    assert_eq!(page["excerpt"], tail);
    Ok(())
}

#[test]
fn focus_offset_creates_disjoint_peer_grants_and_query_cursors_are_local() -> Result<()> {
    let db = fixture()?;
    for n in 5..=28 {
        db.execute(
            "INSERT INTO nodes(id,kind,title) VALUES(?,'Resource','Extra')",
            [id(n)],
        )?;
        db.execute(
            "INSERT INTO edges(id,from_id,to_id,type) VALUES(?,?,?,'contains')",
            params![id(n + 100), id(1), id(n)],
        )?;
    }
    let mut e = Engine::default();
    let first = e.call(
        &db,
        "context_focus",
        &json!({"root":id(1),"limit":32}),
        &mut |_| panic!(),
    )?;
    assert_eq!(first["_meta"]["more"], true);
    let first = &first["structuredContent"];
    assert_eq!(first["matched_nodes"], 25);
    let next = call(
        &mut e,
        &db,
        "context_focus",
        json!({"root":id(1),"offset":24}),
    )?;
    assert_eq!(next["matched_nodes"], 3);
    assert_eq!(next["nodes"][1]["id"], id(27));
    assert!(call(
        &mut e,
        &db,
        "context_map",
        json!({"revision":first["revision"],"root":id(27)})
    )
    .is_err());
    let mut query = json!({"template":"related","root":id(1),"relation":"contains","direction":"out",
        "limit":1,"revision":first["revision"]});
    let page = call(&mut e, &db, "context_query", query.clone())?;
    query["continuation"] = page["continuation"].clone();
    query["revision"] = next["revision"].clone();
    assert!(call(&mut e, &db, "context_query", query).is_err());
    Ok(())
}

#[test]
fn prefix_diacritics_and_all_terms_win_before_relaxing_to_any_term() -> Result<()> {
    let db = fixture()?;
    for (entry, title, text) in [
        ("match", "Straße", "Łódź terminal"),
        ("partial", "Straße", "Other"),
    ] {
        document(&db, entry, title, None, text)?;
        binding(&db, entry, 1, 0, text.len(), (-1., 0.))?;
    }
    let mut e = Engine::default();
    let mut search = |query: &str| -> Result<Vec<Value>> {
        let answer = e.call(&db, "context_search", &json!({"query":query}), &mut |_| {
            anyhow::bail!("offline")
        })?;
        Ok(answer["structuredContent"]["items"]
            .as_array()
            .context(DENIED)?
            .clone())
    };
    let matches = search("strasse lod")?;
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0]["citation"]["entry_id"], "match");
    assert_eq!(search("strasse nowhere")?.len(), 2);
    Ok(())
}
