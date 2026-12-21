use super::*;

fn mirror() -> Result<Connection> {
    let db = fixture()?;
    db.execute_batch(
        "CREATE TABLE memories(id TEXT PRIMARY KEY, body TEXT NOT NULL) WITHOUT ROWID;",
    )?;
    Ok(db)
}

fn memory(n: u32, kind: &str, topic: &str) -> Value {
    json!({
        "id":format!("00000000-0000-4000-8000-{n:012}"),
        "kind":kind,"topic":topic,"statement":"Choose Zürich and 東京.",
        "citation":{"entry_id":"doc.a","revision":"17","content_id":format!("sha256:{}",digest(BODY)),
            "byte_start":BODY.len()-SECOND.len(), "byte_end":BODY.len()}
    })
}

fn insert(db: &Connection, memory: &Value) -> Result<()> {
    db.execute(
        "INSERT INTO memories VALUES (?,?)",
        params![memory["id"].as_str().context(DENIED)?, memory.to_string()],
    )?;
    Ok(())
}

// An orthogonal query keeps these assertions independent of semantic matches.
fn assemble(db: &Connection, args: Value) -> Result<Value> {
    let mut result = Engine::default().call(db, "context_assemble", &args, &mut |_| {
        let mut v = unit(0., 0.);
        v[2] = 1.;
        Ok(v)
    })?;
    result["resultType"] = json!("complete");
    let packet = &result["structuredContent"];
    assert!(
        serde_json::to_vec(&result)?.len() <= packet["budget"].as_u64().context(DENIED)? as usize
    );
    assert_eq!(
        serde_json::from_str::<Value>(result["content"][0]["text"].as_str().context(DENIED)?)?,
        *packet
    );
    Ok(packet.clone())
}

#[test]
fn approved_words_match_independently_of_ranked_sources_and_paging() -> Result<()> {
    let db = mirror()?;
    let approved = memory(1, "preference", "tickets.early_train-7");
    insert(&db, &approved)?;
    for query in ["other—ZÜRICH?", "東京", "TRAIN", "early", "7"] {
        let packet = assemble(&db, json!({"query":query}))?;
        assert_eq!(packet["items"], json!([]));
        assert_eq!(packet["memories"], json!([approved]));
        assert_eq!(packet["complete"], true);
    }
    for query in ["zURICH", "京", "tick", "preference", "doc.a", "17", "..."] {
        let packet = assemble(&db, json!({"query":query}))?;
        assert!(packet.get("memories").is_none(), "{query}");
    }
    let later = assemble(&db, json!({"query":"train railway","offset":100,"limit":1}))?;
    assert_eq!(later["items"], json!([]));
    assert_eq!(later["memories"], json!([approved]));
    db.execute("DELETE FROM memories", [])?;
    assert!(assemble(&db, json!({"query":"train"}))?
        .get("memories")
        .is_none());
    let legacy = fixture()?;
    assert!(assemble(&legacy, json!({"query":"train"}))?
        .get("memories")
        .is_none());
    Ok(())
}

#[test]
fn only_query_assembly_emits_approved_rows() -> Result<()> {
    let db = mirror()?;
    let mut e = Engine::default();
    insert(&db, &memory(1, "decision", "travel.railway"))?;
    let search = call(&mut e, &db, "context_search", json!({"query":"railway"}))?;
    let expand = call(
        &mut e,
        &db,
        "context_expand",
        json!({"handle":search["items"][0]["handle"]}),
    )?;
    let exact = call(
        &mut e,
        &db,
        "context_assemble",
        json!({"predicate":{"root":id(1),"direction":"out","relation":"contains"}}),
    )?;
    for packet in [search, expand, exact] {
        assert!(packet.get("memories").is_none());
        assert_eq!(packet["omissions"], json!([]));
    }
    let packet = call(&mut e, &db, "context_assemble", json!({"query":"railway"}))?;
    let draft = proposal(&packet);
    e.call(&db, "memory_propose", &draft, &mut |_| panic!())?;
    let packet = call(&mut e, &db, "context_assemble", json!({"query":"travel"}))?;
    assert_eq!(
        packet["memories"],
        json!([memory(1, "decision", "travel.railway")])
    );
    Ok(())
}

#[test]
fn stale_or_malformed_pins_refuse_even_unmatched_memories() -> Result<()> {
    let db = mirror()?;
    let valid = memory(1, "decision", "tickets");
    insert(&db, &valid)?;
    let mut range = valid.clone();
    range["citation"]["byte_start"] = json!(0);
    range["citation"]["byte_end"] = json!("Café".len());
    db.execute("UPDATE memories SET body=?", [range.to_string()])?;
    assert_eq!(
        assemble(&db, json!({"query":"tickets"}))?["memories"],
        json!([range])
    );
    for (key, value) in [
        ("entry_id", json!("missing")),
        ("revision", json!("18")),
        ("content_id", json!(format!("sha256:{}", "0".repeat(64)))),
        ("byte_start", json!(4)),
        ("byte_end", json!(4)),
        ("byte_start", json!(5)),
        ("byte_end", json!(BODY.len() + 1)),
        ("domain", json!("other")),
        ("ordinal", json!(1)),
    ] {
        let mut bad = range.clone();
        bad["citation"][key] = value;
        db.execute("UPDATE memories SET body=?", [bad.to_string()])?;
        assert!(
            assemble(&db, json!({"query":"unrelated"})).is_err(),
            "{key}"
        );
    }
    db.execute("UPDATE memories SET body=?", [valid.to_string()])?;
    db.execute("UPDATE files SET revision='18' WHERE entry_id='doc.a'", [])?;
    assert!(assemble(&db, json!({"query":"tickets"})).is_err());
    db.execute(
        "UPDATE files SET revision='17', text='changed' WHERE entry_id='doc.a'",
        [],
    )?;
    assert!(assemble(&db, json!({"query":"tickets"})).is_err());
    Ok(())
}

#[test]
fn rejects_malformed_memory_rows_and_duplicate_topics() -> Result<()> {
    let db = mirror()?;
    let valid = memory(1, "decision", "tickets");
    insert(&db, &valid)?;
    for (key, value) in [
        ("id", memory(2, "decision", "tickets")["id"].clone()),
        ("topic", json!("InValid")),
        ("kind", json!("fact")),
        ("statement", json!(" padded")),
        ("statement", json!("line\nbreak")),
        ("statement", json!("λ".repeat(257))),
        ("extra", json!("x")),
    ] {
        let mut bad = valid.clone();
        bad[key] = value;
        db.execute("UPDATE memories SET body=?", [bad.to_string()])?;
        assert!(
            assemble(&db, json!({"query":"unrelated"})).is_err(),
            "{key}"
        );
    }
    for body in [
        "{".to_owned(),
        valid.to_string().replacen('{', r#"{"kind":"decision","#, 1),
    ] {
        db.execute("UPDATE memories SET body=?", [body])?;
        assert!(assemble(&db, json!({"query":"tickets"})).is_err());
    }
    db.execute("UPDATE memories SET body=?", [valid.to_string()])?;
    insert(&db, &memory(2, "decision", "tickets"))?;
    assert!(assemble(&db, json!({"query":"unrelated"})).is_err());
    Ok(())
}

#[test]
fn cap_is_on_the_full_set_and_kind_topic_order_is_stable() -> Result<()> {
    let db = mirror()?;
    let preference = memory(1, "preference", "tickets.00");
    insert(&db, &preference)?;
    let mut expected = Vec::new();
    for n in 0..15 {
        // Give the highest topic the first ID in the decision list.
        let m = memory(20 - n, "decision", &format!("tickets.{n:02}"));
        insert(&db, &m)?;
        expected.push(m);
    }
    expected.push(preference);
    let row = assemble(&db, json!({"query":"tickets","limit":1,"budget":32768}))?;
    assert_eq!(row["memories"], json!(expected));
    insert(&db, &memory(50, "decision", "unrelated"))?;
    assert!(assemble(&db, json!({"query":"tickets","budget":32768})).is_err());
    Ok(())
}

#[test]
fn budget_drops_excerpts_then_memories_before_source_handles() -> Result<()> {
    let db = mirror()?;
    let mut expected = Vec::new();
    for n in 1..=8 {
        let m = memory(10 - n, "decision", &format!("railway.{n}"));
        insert(&db, &m)?;
        expected.push(m);
    }
    let mut e = Engine::default();
    let packet = call(
        &mut e,
        &db,
        "context_assemble",
        json!({"query":"railway","limit":1,"budget":4096}),
    )?;
    assert_eq!(packet["complete"], false);
    assert_eq!(
        packet["omissions"],
        json!(["result_limit", "excerpt_budget", "memory_budget"])
    );
    let kept = packet["memories"].as_array().context(DENIED)?;
    assert!((1..8).contains(&kept.len()));
    assert_eq!(kept, &expected[..kept.len()]);
    assert!(packet["items"][0]["excerpt"].is_null());
    let expanded = call(
        &mut e,
        &db,
        "context_expand",
        json!({"handle":packet["items"][0]["handle"]}),
    )?;
    assert_eq!(expanded["items"][0]["excerpt"], SECOND);
    for n in 1..=10 {
        let entry = format!("rail-{n}");
        document(&db, &entry, "Test", None, "railway")?;
        binding(&db, &entry, 1, 0, 7, (-1., 0.))?;
    }
    let packet = assemble(&db, json!({"query":"railway","limit":16,"budget":4096}))?;
    assert!(packet.get("memories").is_none());
    assert_eq!(
        packet["omissions"],
        json!(["excerpt_budget", "memory_budget", "source_budget"])
    );
    assert!(packet["items"].get(0).is_some());
    Ok(())
}

#[test]
fn large_first_excerpt_keeps_memory_with_late_utf8_citation() -> Result<()> {
    let db = mirror()?;
    let text = format!("{}東京", "a".repeat(6000));
    document(&db, "late", "Zürich", None, &text)?;
    binding(&db, "late", 1, 0, 6000, (1., 0.))?;
    binding(&db, "late", 2, 6000, text.len(), (-1., 0.))?;
    let mut approved = memory(1, "decision", "tickets");
    approved["citation"] = json!({
        "entry_id":"late", "revision":"17", "content_id":format!("sha256:{}",digest(&text)),
        "byte_start":6000,"byte_end":text.len()
    });
    insert(&db, &approved)?;
    let mut engine = Engine::default();
    let packet = call(
        &mut engine,
        &db,
        "context_assemble",
        json!({"query":"Zürich","budget":4096}),
    )?;
    assert_eq!(packet["memories"], json!([approved]));
    assert_eq!(packet["items"][0]["citation"]["entry_id"], "late");
    let items = packet["items"].as_array().context(DENIED)?;
    assert!(items.len() > 1 && items.iter().all(|item| item["excerpt"].is_null()));
    assert_eq!(packet["omissions"], json!(["excerpt_budget"]));
    approved["citation"]["byte_start"] = json!(6001);
    db.execute("UPDATE memories SET body=?", [approved.to_string()])?;
    assert!(assemble(&db, json!({"query":"Zürich"})).is_err());
    Ok(())
}
