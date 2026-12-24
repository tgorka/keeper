//! Version 3 of the replica, by answers written out from what the server and
//! keeper agreed on (graph-modules, `contract-rules.md`), and a server that
//! refuses it.

use super::*;

/// The answer the contract shows, for one rule on two places.
fn rule(n: u32) -> Value {
    json!({"id": format!("rule-{n}"), "title": "Rules of Study", "text": "Write in Polish.\n",
        "revision": "9007199254740993", "places": ["a", "b"]})
}

/// Version 2's manifest with one member more.
fn ruled(generation: &str, unchanged: bool, rules: Value) -> Value {
    let mut answer = manifest(generation, unchanged);
    answer["version"] = json!(3);
    answer["rules"] = rules;
    answer
}

/// Every rule of the snapshot with the nodes it is written on.
fn held(root: &Path) -> Result<Vec<Value>> {
    let db = open(root, CLIENT)?;
    let mut rules = db.prepare("SELECT id,title,text,revision FROM rules ORDER BY id")?;
    let mut places =
        db.prepare("SELECT node_id FROM rule_places WHERE rule_id=? ORDER BY node_id")?;
    let mut rows = rules.query([])?;
    let mut all = Vec::new();
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let on = places
            .query_map([&id], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        all.push(
            json!({"id": id, "title": row.get::<_, String>(1)?, "text": row.get::<_, String>(2)?,
            "revision": row.get::<_, String>(3)?, "places": on}),
        );
    }
    Ok(all)
}

/// A pull of a server that knows rules: what it asked, in order.
fn pull(root: &Path, generation: &str, rules: &Value, files: &[Value]) -> Result<Vec<Value>> {
    let mut asked = Vec::new();
    refresh(root, CLIENT, true, &mut |request| {
        asked.push(request.clone());
        assert_eq!(request["version"], 3);
        if request["kind"] == "files" {
            // A `files` answer has no `rules`.
            return Ok(json!({"version":3,"profile":PROFILE,"epoch":EPOCH,"files":files}));
        }
        if request["known"] == hash(generation) {
            return Ok(ruled(generation, true, json!([])));
        }
        let mut answer = ruled(generation, false, rules.clone());
        answer["files"] = files.iter().map(pin).collect();
        Ok(answer)
    })?;
    Ok(asked)
}

#[test]
fn rules_come_with_version_three_and_move_its_generation_alone() -> Result<()> {
    let dir = root()?;
    let path = dir.path();
    let file = document("note", "source");
    let first = json!([rule(1), rule(2)]);
    let asked = pull(path, "first", &first, std::slice::from_ref(&file))?;
    assert_eq!(asked[0], json!({"version":3,"kind":"manifest"}));
    assert_eq!(
        asked[1],
        json!({"version":3,"kind":"files","epoch":EPOCH,"ids":["note"]})
    );
    assert_eq!(json!(held(path)?), first);

    // Nothing moved: the generation it has is known, and the rules stay.
    refresh(path, CLIENT, true, &mut |request| {
        assert_eq!(
            request,
            json!({"version":3,"kind":"manifest","known":hash("first")})
        );
        Ok(ruled("first", true, json!([])))
    })?;
    assert_eq!(json!(held(path)?), first);

    // A rule changed and another went: no file is asked for again.
    let mut changed = rule(2);
    changed["text"] = json!("Write in English.");
    let asked = pull(
        path,
        "second",
        &json!([changed]),
        std::slice::from_ref(&file),
    )?;
    assert!(asked.iter().all(|request| request["kind"] == "manifest"));
    assert_eq!(held(path)?, [changed]);
    pull(path, "third", &json!([]), std::slice::from_ref(&file))?;
    assert_eq!(held(path)?, [Value::Null; 0], "a table, and nothing in it");
    Ok(())
}

/// E06-REQ-17: an older server refuses version 3 as anything it does not know.
/// What it answers to version 2 is kept as it always was, with no trace of rules.
#[test]
fn an_older_server_is_asked_for_version_two_and_nothing_else_changes() -> Result<()> {
    let file = document("note", "source");
    let bytes = |ruled: bool| -> Result<(Vec<Value>, Vec<String>)> {
        let dir = root()?;
        let path = dir.path();
        let mut asked = Vec::new();
        refresh(path, CLIENT, ruled, &mut |request| {
            asked.push(request.clone());
            if request["version"] == 3 {
                return Err(Refused.into());
            }
            if request["kind"] == "files" {
                return Ok(json!({"version":2,"profile":PROFILE,"epoch":EPOCH,"files":[file]}));
            }
            let mut answer = manifest("old", request["known"] == hash("old"));
            if answer["unchanged"] == false {
                answer["files"] = json!([pin(&file)]);
            }
            Ok(answer)
        })?;
        let db = open(path, CLIENT)?;
        let mut schema =
            db.prepare("SELECT name||' '||sql FROM sqlite_schema WHERE sql NOT NULL")?;
        let schema = schema.query_map([], |row| row.get(0))?;
        Ok((asked, schema.collect::<rusqlite::Result<_>>()?))
    };
    let (asked, schema) = bytes(true)?;
    assert_eq!(asked[0], json!({"version":3,"kind":"manifest"}));
    let (as_ever, before) = bytes(false)?;
    assert_eq!(asked[1..], as_ever);
    assert_eq!(schema, before);
    assert!(schema.iter().all(|table| !table.contains("rule")));
    Ok(())
}

/// A server that learned rules is asked for all of version 3, whose generation
/// is its own; the files, which are the same bytes, are not sent again. One that
/// forgot them takes them away.
#[test]
fn a_replica_goes_from_one_version_to_the_other() -> Result<()> {
    let dir = root()?;
    let path = dir.path();
    let file = document("note", "source");
    install(path, "plain", EPOCH, vec![file.clone()])?;
    let asked = pull(
        path,
        "ruled",
        &json!([rule(1)]),
        std::slice::from_ref(&file),
    )?;
    assert_eq!(asked[0], json!({"version":3,"kind":"manifest"}));
    assert!(asked.iter().all(|request| request["kind"] == "manifest"));
    assert_eq!(held(path)?, [rule(1)]);
    let lease: Value = serde_json::from_slice(&fs::read(path.join("lease"))?)?;
    assert_eq!(lease["version"], "3");

    let mut asked = Vec::new();
    refresh(path, CLIENT, true, &mut |request| {
        asked.push(request.clone());
        if request["version"] == 3 {
            assert_eq!(request["known"], hash("ruled"));
            return Err(Refused.into());
        }
        // Rules came from a server that knows them: refused, they end at once.
        assert!(open(path, CLIENT).is_err());
        assert!(!path.join("active.sqlite").exists());
        if request["kind"] == "files" {
            return Ok(json!({"version":2,"profile":PROFILE,"epoch":EPOCH,"files":[file]}));
        }
        let mut answer = manifest("plain", request["known"] == hash("plain"));
        if answer["unchanged"] == false {
            answer["files"] = json!([pin(&file)]);
        }
        Ok(answer)
    })?;
    assert_eq!(asked[1], json!({"version":2,"kind":"manifest"}));
    let db = open(path, CLIENT)?;
    assert!(db.prepare("SELECT * FROM rules").is_err());
    Ok(())
}

/// Refused both ways the device is meant, and the transport ends the lease as
/// ever; when the second question is not heard, the lease of a replica without
/// rules stands as in any outage.
#[test]
fn a_refusal_is_the_devices_only_when_version_two_is_refused_too() -> Result<()> {
    let dir = root()?;
    let path = dir.path();
    install(path, "plain", EPOCH, vec![])?;
    let mut versions = Vec::new();
    let unheard = refresh(path, CLIENT, true, &mut |request| {
        versions.push(request["version"].clone());
        match request["version"] == 3 {
            true => Err(Refused.into()),
            false => bail!("offline"),
        }
    });
    assert!(unheard.is_err());
    assert_eq!(versions, [3, 2]);
    open(path, CLIENT)?;
    let refused = refresh(path, CLIENT, true, &mut |request| {
        if request["version"] == 2 {
            deny(path);
        }
        Err(Refused.into())
    });
    assert!(refused.is_err());
    assert!(open(path, CLIENT).is_err());
    // An outage is no answer: nobody is asked for less because of it.
    install(path, "plain", EPOCH, vec![])?;
    let mut asked = 0;
    assert!(refresh(path, CLIENT, true, &mut |_| {
        asked += 1;
        bail!("offline")
    })
    .is_err());
    assert_eq!(asked, 1);
    open(path, CLIENT)?;
    Ok(())
}

#[test]
fn rules_that_are_not_as_agreed_block_the_entire_generation() -> Result<()> {
    let with = |key: &str, value: Value| {
        let mut bad = rule(1);
        bad[key] = value;
        json!([bad])
    };
    let many = |count: u32, text: &str| -> Value {
        (0..count)
            .map(|n| {
                let mut one = rule(1);
                one["id"] = json!(format!("rule-{n:04}"));
                one["text"] = json!(text);
                one
            })
            .collect()
    };
    let half = "x".repeat(256 * 1024);
    for (what, rules) in [
        ("no list", Value::Null),
        ("a place twice", with("places", json!(["a", "a"]))),
        ("places out of order", with("places", json!(["b", "a"]))),
        ("no place", with("places", json!([]))),
        ("no title", with("title", json!(" "))),
        ("no revision", with("revision", json!("new"))),
        ("a number", with("revision", json!(3))),
        ("a member more", with("place", json!("a"))),
        ("no names", json!([["rule-1", "T", "x", "1", ["a"]]])),
        ("one twice", json!([rule(1), rule(1)])),
        ("out of order", json!([rule(2), rule(1)])),
        ("too many", many(257, "x")),
        ("too long", many(3, &half)),
    ] {
        let dir = root()?;
        let path = dir.path();
        install(path, "plain", EPOCH, vec![])?;
        assert!(pull(path, "bad", &rules, &[]).is_err(), "{what}");
        assert!(open(path, CLIENT).is_err(), "{what}");
    }
    for rules in [many(256, "x"), many(2, &half)] {
        let dir = root()?;
        pull(dir.path(), "most", &rules, &[])?;
        assert_eq!(json!(held(dir.path())?), rules);
    }
    // Rules nobody asked for, and an answer that carries them unchanged.
    for (ruled_ask, answer) in [
        (false, ruled("one", false, json!([rule(1)]))),
        (true, manifest("one", false)),
        (true, ruled("one", true, json!([rule(1)]))),
    ] {
        let dir = root()?;
        let mut answer = answer;
        let taken = refresh(dir.path(), CLIENT, ruled_ask, &mut |_| Ok(answer.take()));
        assert!(taken.is_err());
        assert!(open(dir.path(), CLIENT).is_err());
    }
    Ok(())
}
