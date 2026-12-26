use std::fs;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};

use anyhow::bail;
use base64::{engine::general_purpose::STANDARD, Engine};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

use super::*;

mod resumed;
mod rules;

const CLIENT: &str = "test.00000001";
const EPOCH: &str = "9007199254740993";
const TITLE: &str = "Résumé.md";

fn root() -> Result<TempDir> {
    let root = tempfile::tempdir()?;
    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700))?;
    Ok(root)
}

fn hash(data: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(data))
}

fn binding(ordinal: usize, start: usize, text: &str, heading: &str) -> Value {
    let prefix = if heading.is_empty() {
        TITLE.to_string()
    } else {
        format!("{TITLE} › {heading}")
    };
    let mut vector = [0u8; 1536];
    vector[4..8].copy_from_slice(&1f32.to_le_bytes());
    json!({
        "ordinal":ordinal, "byte_start":start, "byte_end":start+text.len(), "heading":heading,
        "input_digest":hash(format!("{prefix}\n\n{text}")),
        "vector":STANDARD.encode(vector), "vector_digest":hash(vector)
    })
}

fn document(id: &str, text: &str) -> Value {
    let bindings = if text.is_empty() {
        vec![]
    } else {
        vec![binding(1, 0, text, "")]
    };
    json!({"entry_id":id,"revision":"9007199254740995","content_id":format!("sha256:{}",hash(text)),
        "node_id":null,"title":TITLE,"text":text,"bindings":bindings})
}

fn pin(file: &Value) -> Value {
    json!({"entry_id":file["entry_id"],"revision":file["revision"],"content_id":file["content_id"],
        "node_id":file["node_id"],"size":file["text"].as_str().expect("text").len()})
}

fn memory(file: &Value, binding: usize) -> Value {
    let range = &file["bindings"][binding];
    json!({
        "id":"00000000-0000-4000-8000-000000000001","kind":"decision","topic":"format",
        "statement":"Use UTF-8.",
        "citation":{"entry_id":file["entry_id"],"revision":file["revision"],
            "content_id":file["content_id"],"byte_start":range["byte_start"],"byte_end":range["byte_end"]}
    })
}

fn memories(db: &Connection) -> Result<Vec<Value>> {
    let mut stmt = db.prepare("SELECT id,body FROM memories ORDER BY id")?;
    let mut rows = stmt.query([])?;
    let mut values = Vec::new();
    while let Some(row) = rows.next()? {
        let value: Value = serde_json::from_str(&row.get::<_, String>(1)?)?;
        assert_eq!(value["id"], row.get::<_, String>(0)?);
        values.push(value);
    }
    Ok(values)
}

fn manifest(generation: &str, unchanged: bool) -> Value {
    json!({"version":2,"domain":"example","profile":PROFILE,"epoch":EPOCH,
        "generation":hash(generation),"unchanged":unchanged,
        "expires_ms":state::now().expect("clock")+172_800_000,"files":[],"edges":[],"nodes":[]})
}

fn install(
    root: &Path,
    generation: &str,
    epoch: &str,
    mut docs: Vec<Value>,
) -> Result<Vec<Vec<String>>> {
    let mut first = manifest(generation, false);
    first["files"] = Value::Array(docs.iter().map(pin).collect());
    first["nodes"] = json!([
        {"id":"a","kind":"Collection","title":"Folder","revision":"1","tags":["☀"]},
        {"id":"b","kind":"Resource","title":"Note","revision":"2","tags":[]}
    ]);
    first["edges"] =
        json!([{"id":"edge","from_id":"a","to_id":"b","type":"contains","revision":"3"}]);
    first["epoch"] = json!(epoch);
    let mut batches = Vec::new();
    refresh(root, CLIENT, false, &mut |request| {
        assert_eq!(request["version"], 2);
        if request["kind"] == "manifest" {
            if !first.is_null() {
                return Ok(first.take());
            }
            assert_eq!(request["known"], hash(generation));
            assert!(open(root, CLIENT).is_err());
            let mut last = manifest(generation, true);
            last["epoch"] = json!(epoch);
            return Ok(last);
        }
        assert_eq!(request["kind"], "files");
        assert_eq!(request["epoch"], epoch);
        assert!(open(root, CLIENT).is_err());
        let ids: Vec<String> = serde_json::from_value(request["ids"].clone())?;
        let mut response = json!({"version":2,"profile":PROFILE,"epoch":epoch});
        response["files"] = Value::Array(
            ids.iter()
                .rev()
                .map(|id| {
                    let index = docs
                        .iter()
                        .position(|doc| doc["entry_id"] == *id)
                        .expect("known id");
                    docs.swap_remove(index)
                })
                .collect(),
        );
        batches.push(ids);
        Ok(response)
    })?;
    Ok(batches)
}

#[test]
fn incremental_pins_graph_tombstones_epochs_and_read_only_open() -> Result<()> {
    let dir = root()?;
    let path = dir.path();
    let mut text = document("note", "é# Title\n🌱 other");
    text["node_id"] = json!("b");
    text["bindings"] = json!([
        binding(1, 0, "é# Title\n🌱", "Title"),
        binding(2, 10, "🌱 other", "")
    ]);
    let mut gone = document("old", "obsolete");
    let mut vector = [0u8; 1536];
    vector[0..4].copy_from_slice(&1f32.to_le_bytes());
    gone["bindings"][0]["vector"] = json!(STANDARD.encode(vector));
    gone["bindings"][0]["vector_digest"] = json!(hash(vector));
    assert_eq!(
        install(path, "first", EPOCH, vec![text.clone(), gone])?,
        [["note", "old"]]
    );
    let db = open(path, CLIENT)?;
    assert!(db.execute("DELETE FROM files", []).is_err());
    assert_eq!(
        db.query_row("SELECT count(*) FROM vectors", [], |r| r.get::<_, i64>(0))?,
        2
    );
    assert_eq!(
        db.query_row("SELECT tags FROM nodes WHERE id='a'", [], |r| r
            .get::<_, String>(0))?,
        r#"["☀"]"#
    );
    let mut updated = document("new", "added");
    assert_eq!(
        install(path, "second", EPOCH, vec![text.clone(), updated.clone()])?,
        [["new"]]
    );
    let current = open(path, CLIENT)?;
    assert_eq!(
        current.query_row("SELECT count(*) FROM vectors", [], |r| r.get::<_, i64>(0))?,
        1
    );
    assert_eq!(
        current.query_row("SELECT count(*) FROM bindings", [], |r| r.get::<_, i64>(0))?,
        3
    );
    updated["revision"] = json!("10");
    assert_eq!(
        install(path, "third", EPOCH, vec![text.clone(), updated])?,
        [["new"]]
    );
    assert_eq!(install(path, "fourth", "100", vec![text])?, [["note"]]);
    Ok(())
}

/// The search index's read of a file: the text of the very bytes it asks for,
/// the ranges and their vectors; and a word for "not now" while the snapshot
/// may not be read because its next generation is on its way.
#[test]
fn a_document_is_read_by_its_bytes_and_a_renewal_is_told() -> Result<()> {
    let dir = root()?;
    let path = dir.path();
    let mut text = document("note", "é# Title\n🌱 other");
    text["bindings"] = json!([
        binding(1, 0, "é# Title\n🌱", "Title"),
        binding(2, 10, "🌱 other", "")
    ]);
    let content = text["content_id"].as_str().expect("content").to_owned();
    install(path, "first", EPOCH, vec![text, document("empty", "")])?;
    let stamp = super::stamp(path);
    assert!(stamp.is_some());
    let db = open(path, CLIENT)?;
    let listed = listing(&db)?;
    assert_eq!(listed.len(), 2);
    assert_eq!(listed["note"], content);
    let read = super::document(&db, "note", &content)?.expect("held");
    assert_eq!(read.text, "é# Title\n🌱 other");
    let ranges: Vec<_> = read.passages.iter().map(|p| (p.start, p.end)).collect();
    assert_eq!(ranges, [(0, 14), (10, 20)]);
    for passage in &read.passages {
        assert_eq!(passage.vector.len(), crate::e5::DIM);
        assert_eq!((passage.vector[0], passage.vector[1]), (0.0, 1.0));
    }
    let other = format!("sha256:{}", hash("other bytes"));
    assert_eq!(super::document(&db, "note", &other)?, None);
    assert_eq!(super::document(&db, "nobody", &content)?, None);
    let empty = super::document(&db, "empty", &format!("sha256:{}", hash("")))?;
    assert_eq!(empty.expect("held").passages, []);
    drop(db);

    assert!(!renewing(path));
    let runs = leased(path, CLIENT).expect("a lease");
    assert!(runs > Duration::from_secs(86_000) && runs <= Duration::from_secs(86_400));
    assert_eq!(leased(path, "another"), None);
    let mut told = Vec::new();
    let mut next = Some(manifest("second", false));
    let refused = refresh(path, CLIENT, false, &mut |_| {
        assert_eq!(leased(path, CLIENT).is_some(), !renewing(path));
        told.push((renewing(path), open(path, CLIENT).is_ok()));
        next.take().ok_or_else(|| anyhow::anyhow!("offline"))
    });
    assert!(refused.is_err());
    // Asked what is new, it still stands; asked again after the change, it
    // does not, and the next is being written.
    assert_eq!(told, [(false, true), (true, false)]);
    assert!(!renewing(path), "nobody writes any more");
    assert_eq!(super::stamp(path), None);
    assert_eq!(leased(path, CLIENT), None);
    install(path, "third", EPOCH, vec![])?;
    assert_ne!(super::stamp(path), stamp);
    // Killed at it: what it left is no renewal.
    fs::write(path.join("denied"), "")?;
    assert!(!renewing(path));
    fs::remove_file(path.join("denied"))?;
    // One who only looks holds the lock for an instant, and costs no refresh.
    let looks = state::lock(path)?;
    let looked = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(8));
        drop(looks);
    });
    install(path, "fourth", EPOCH, vec![])?;
    looked.join().expect("looked");
    Ok(())
}

#[test]
fn unchanged_and_offline_preserve_only_a_valid_lease() -> Result<()> {
    let dir = root()?;
    let path = dir.path();
    install(path, "one", EPOCH, vec![])?;
    let active = path.join("active.sqlite");
    let ino = active.metadata()?.ino();
    let lease = path.join("lease");
    let old: Value = serde_json::from_slice(&fs::read(&lease)?)?;
    assert_eq!(
        old["expires"].as_u64().expect("expires") - old["verified"].as_u64().expect("verified"),
        86_400_000
    );
    let expires = state::now()? + 60_000;
    refresh(path, CLIENT, false, &mut |args| {
        assert_eq!(
            args,
            json!({"version":2,"kind":"manifest","known":hash("one")})
        );
        assert!(refresh(path, CLIENT, false, &mut |_| panic!("second writer")).is_err());
        let mut reply = manifest("one", true);
        reply["expires_ms"] = json!(expires);
        Ok(reply)
    })?;
    assert_eq!(ino, active.metadata()?.ino());
    let renewed = fs::read(&lease)?;
    assert_eq!(
        serde_json::from_slice::<Value>(&renewed)?["expires"],
        expires
    );
    assert!(refresh(path, CLIENT, false, &mut |_| bail!("offline")).is_err());
    assert_eq!(fs::read(lease)?, renewed);
    open(path, CLIENT)?;
    assert!(open(path, "unpaired").is_err());
    assert!(refresh(path, CLIENT, false, &mut |_| {
        deny(path);
        bail!("forbidden")
    })
    .is_err());
    assert!(open(path, CLIENT).is_err());
    assert!(!active.exists() && !path.join("lease").exists());
    Ok(())
}

#[test]
fn bootstrap_rebases_changed_manifest_without_refetching_staged_files() -> Result<()> {
    let dir = root()?;
    let path = dir.path();
    let first = document("first", "first document");
    let second = document("second", "second document");
    let added = document("added", "newly indexed");
    let mut initial = manifest("initial", false);
    initial["files"] = json!([pin(&first), pin(&second)]);
    initial["memories"] = json!([memory(&first, 0)]);
    let mut newer = manifest("newer", false);
    newer["files"] = json!([pin(&added), pin(&first), pin(&second)]);
    let mut replacement = memory(&added, 0);
    replacement["id"] = json!("00000000-0000-4000-8000-000000000002");
    newer["memories"] = json!([replacement]);
    // The manifest bounds all memberships together, even when concentrated on one node.
    let tags: Vec<_> = (0..257).map(|i| format!("tag-{i}")).collect();
    newer["nodes"] = json!([
        {"id":"n","kind":"Collection","title":"Added","revision":"1","tags":tags}
    ]);
    let mut confirmed = manifest("newer", true);
    confirmed["memories"] = json!([]);
    let expires = state::now()? + 60_000;
    confirmed["expires_ms"] = json!(expires);

    let mut exchange = [
        (json!({"version":2,"kind":"manifest"}), initial),
        (
            json!({"version":2,"kind":"files","epoch":EPOCH,"ids":["first","second"]}),
            json!({"version":2,"profile":PROFILE,"epoch":EPOCH,"files":[first,second]}),
        ),
        (
            json!({"version":2,"kind":"manifest","known":hash("initial")}),
            newer,
        ),
        (
            json!({"version":2,"kind":"files","epoch":EPOCH,"ids":["added"]}),
            json!({"version":2,"profile":PROFILE,"epoch":EPOCH,"files":[added]}),
        ),
        (
            json!({"version":2,"kind":"manifest","known":hash("newer")}),
            confirmed,
        ),
    ]
    .into_iter();
    refresh(path, CLIENT, false, &mut |request| {
        assert!(open(path, CLIENT).is_err());
        assert!(!path.join("active.sqlite").exists() && !path.join("lease").exists());
        let (expected, reply) = exchange.next().expect("unexpected query");
        assert_eq!(request, expected);
        Ok(reply)
    })?;
    assert!(exchange.next().is_none());
    let db = open(path, CLIENT)?;
    assert_eq!(memories(&db)?, [replacement]);
    assert_eq!(
        db.query_row("SELECT count(*) FROM files", [], |r| r.get::<_, i64>(0))?,
        3
    );
    let stored: String = db.query_row("SELECT tags FROM nodes WHERE id='n'", [], |r| r.get(0))?;
    assert_eq!(serde_json::from_str::<Vec<String>>(&stored)?, tags);
    let lease: Value = serde_json::from_slice(&fs::read(path.join("lease"))?)?;
    assert_eq!(lease["generation"], hash("newer"));
    assert_eq!(lease["expires"], expires);
    Ok(())
}

#[test]
fn old_v2_upgrades_on_change_and_renews_without_dropping_memories() -> Result<()> {
    let dir = root()?;
    let path = dir.path();
    let mut file = document("note", "abc🌱def");
    file["bindings"] = json!([binding(1, 0, "abc🌱", ""), binding(2, 3, "🌱def", "")]);
    install(path, "legacy", EPOCH, vec![file.clone()])?;
    let active = path.join("active.sqlite");
    Connection::open(&active)?.execute("DROP TABLE memories", [])?;
    let ino = active.metadata()?.ino();
    refresh(path, CLIENT, false, &mut |_| Ok(manifest("legacy", true)))?;
    assert_eq!(ino, active.metadata()?.ino());
    assert!(memories(&open(path, CLIENT)?).is_err());

    let approved = memory(&file, 1);
    let mut upgrade = manifest("approved", false);
    upgrade["files"] = json!([pin(&file)]);
    upgrade["memories"] = json!([approved]);
    refresh(path, CLIENT, false, &mut |request| {
        assert_eq!(request["kind"], "manifest");
        if request["known"] == hash("legacy") {
            return Ok(upgrade.take());
        }
        assert!(open(path, CLIENT).is_err());
        Ok(manifest("approved", true))
    })?;
    assert_eq!(
        memories(&open(path, CLIENT)?)?,
        std::slice::from_ref(&approved)
    );
    refresh(path, CLIENT, false, &mut |_| {
        let mut renewed = manifest("approved", true);
        renewed["memories"] = json!([]);
        Ok(renewed)
    })?;
    assert_eq!(memories(&open(path, CLIENT)?)?, [approved]);
    assert!(install(path, "withdrawn", EPOCH, vec![file])?.is_empty());
    assert!(memories(&open(path, CLIENT)?)?.is_empty());
    Ok(())
}

#[test]
fn invalid_memories_or_nonexact_citations_block_the_entire_generation() -> Result<()> {
    let file = document("note", "source");
    let valid = memory(&file, 0);
    for (field, value) in [
        ("/citation/entry_id", json!("absent")),
        ("/citation/revision", json!("100")),
        (
            "/citation/content_id",
            json!(format!("sha256:{}", hash("other"))),
        ),
        ("/citation/byte_start", json!(1)),
        ("/citation/byte_end", json!(5)),
        ("/citation/byte_end", json!(16_777_217)),
        ("/citation/byte_end", json!(0)),
        ("/statement", json!("é".repeat(257))),
        ("/statement", json!("untrusted\ntext")),
        ("/topic", json!("")),
        ("/kind", json!("pending")),
        ("/id", json!("invalid")),
    ] {
        let dir = root()?;
        let path = dir.path();
        let mut bad = valid.clone();
        *bad.pointer_mut(field).expect("memory field") = value;
        let mut changed = manifest("invalid", false);
        changed["files"] = json!([pin(&file)]);
        changed["memories"] = json!([bad]);
        let result = refresh(path, CLIENT, false, &mut |req| {
            if req["kind"] == "files" {
                return Ok(json!({"version":2,"profile":PROFILE,"epoch":EPOCH,"files":[file]}));
            }
            assert!(!changed.is_null(), "accepted {field}");
            Ok(changed.take())
        });
        assert!(result.is_err(), "{field}");
        assert!(open(path, CLIENT).is_err());
        assert!(!path.join("staging.sqlite").exists());
    }
    Ok(())
}

#[test]
fn rejects_duplicate_or_malformed_memory_sets_on_reused_pins() -> Result<()> {
    let file = document("note", "source");
    let valid = memory(&file, 0);
    let mut same_topic = valid.clone();
    same_topic["id"] = json!("00000000-0000-4000-8000-000000000002");
    let mut same_id = valid.clone();
    same_id["topic"] = json!("other");
    let mut extra = valid.clone();
    extra["citation"]["domain"] = json!("other");
    for rows in [
        json!([valid, same_topic]),
        json!([valid, same_id]),
        json!([extra]),
        Value::Null,
        Value::Array(vec![valid; 17]),
    ] {
        let dir = root()?;
        let path = dir.path();
        install(path, "prior", EPOCH, vec![file.clone()])?;
        let mut next = manifest("changed", false);
        next["files"] = json!([pin(&file)]);
        next["memories"] = rows;
        assert!(refresh(path, CLIENT, false, &mut |request| {
            assert_eq!(request["known"], hash("prior"));
            Ok(next.take())
        })
        .is_err());
        assert!(open(path, CLIENT).is_err());
    }
    Ok(())
}

#[test]
fn unchanged_manifest_must_not_carry_memories() -> Result<()> {
    let dir = root()?;
    let path = dir.path();
    let file = document("note", "source");
    install(path, "current", EPOCH, vec![file.clone()])?;
    let mut response = manifest("current", true);
    response["memories"] = json!([memory(&file, 0)]);
    assert!(refresh(path, CLIENT, false, &mut |_| Ok(response.take())).is_err());
    assert!(open(path, CLIENT).is_err());
    Ok(())
}

#[test]
fn rebase_refuses_changed_scope_denial_and_stale_confirmation() -> Result<()> {
    for failure in ["epoch", "domain", "denied", "stale", "same-generation"] {
        let dir = root()?;
        let path = dir.path();
        install(path, "active", EPOCH, vec![document("old", "remove")])?;
        let mut calls = 0;
        let result = refresh(path, CLIENT, false, &mut |request| {
            calls += 1;
            assert_eq!(request["kind"], "manifest");
            match calls {
                1 => return Ok(manifest("first", false)),
                2 => return Ok(manifest("second", false)),
                3 => assert_eq!(request["known"], hash("second")),
                _ => panic!("continued after {failure}"),
            }
            assert!(open(path, CLIENT).is_err());
            let mut next = manifest("third", false);
            match failure {
                "epoch" => next["epoch"] = json!("9007199254740994"),
                "domain" => next["domain"] = json!("other"),
                "denied" => {
                    deny(path);
                    bail!("forbidden")
                }
                "stale" => return Ok(manifest("first", true)),
                "same-generation" => return Ok(manifest("second", false)),
                _ => unreachable!(),
            }
            Ok(next)
        });
        assert!(result.is_err(), "{failure}");
        assert_eq!(calls, 3);
        assert!(open(path, CLIENT).is_err());
        assert!(!path.join("staging.sqlite").exists());
        assert!(!path.join("lease").exists());
    }
    Ok(())
}

#[test]
fn a_long_backfill_retains_verified_pins_until_the_head_settles() -> Result<()> {
    let dir = root()?;
    let path = dir.path();
    let source = document("first", "verified once");
    let mut changes = 0;
    let mut fetches = 0;
    refresh(path, CLIENT, false, &mut |request| {
        assert!(open(path, CLIENT).is_err());
        if request["kind"] == "files" {
            fetches += 1;
            return Ok(json!({"version":2,"epoch":EPOCH,"profile":PROFILE,"files":[source]}));
        }
        if changes != 0 {
            assert_eq!(request["known"], hash(changes.to_string()));
        }
        if changes == 16 {
            return Ok(manifest(&changes.to_string(), true));
        }
        changes += 1;
        let mut reply = manifest(&changes.to_string(), false);
        reply["files"] = json!([pin(&source)]);
        reply["nodes"] = json!([{"id":"n","kind":"Collection","title":"Backfill",
            "revision":changes.to_string(),"tags":[]}]);
        Ok(reply)
    })?;
    assert_eq!(fetches, 1);
    assert_eq!(changes, 16);
    assert!(open(path, CLIENT).is_ok());
    Ok(())
}

#[test]
fn continuous_manifest_changes_exhaust_rebases_without_publishing() -> Result<()> {
    let dir = root()?;
    let path = dir.path();
    let mut calls = 0;
    let result = refresh(path, CLIENT, false, &mut |request| {
        assert!(open(path, CLIENT).is_err());
        assert_eq!(request["kind"], "manifest");
        if calls > 0 {
            assert_eq!(request["known"], hash(calls.to_string()));
        }
        calls += 1;
        assert!(calls <= MAX_REBASES + 2);
        Ok(manifest(&calls.to_string(), false))
    });
    assert!(result.is_err());
    assert_eq!(calls, MAX_REBASES + 2);
    assert!(open(path, CLIENT).is_err());
    for name in ["active.sqlite", "staging.sqlite", "lease", "lease.part"] {
        assert!(!path.join(name).exists());
    }
    Ok(())
}

#[test]
fn changed_snapshot_fails_closed_on_interrupt_or_recheck_mismatch() -> Result<()> {
    for failure in ["offline", "epoch", "domain", "generation", "revoked"] {
        let dir = root()?;
        let path = dir.path();
        install(path, "one", EPOCH, vec![])?;
        let result = refresh(path, CLIENT, false, &mut |request| {
            if request["known"] == hash("one") {
                return Ok(manifest("two", false));
            }
            assert!(open(path, CLIENT).is_err());
            let mut last = manifest("two", true);
            match failure {
                "offline" => bail!("offline"),
                "revoked" => deny(path),
                key => last[key] = json!(hash("other")),
            }
            Ok(last)
        });
        assert!(result.is_err());
        assert!(open(path, CLIENT).is_err());
        for name in ["active.sqlite", "staging.sqlite", "lease", "lease.part"] {
            assert!(!path.join(name).exists());
        }
    }
    Ok(())
}

#[test]
fn invalid_lease_metadata_permissions_and_links_are_rejected() -> Result<()> {
    let dir = root()?;
    let path = dir.path();
    install(path, "one", EPOCH, vec![])?;
    let lease = path.join("lease");
    let original: Value = serde_json::from_slice(&fs::read(&lease)?)?;
    for (key, bad) in [
        ("client", json!("other")),
        ("epoch", json!("2")),
        ("generation", json!(hash("other"))),
        ("profile", json!("other")),
        ("domain", json!("other")),
        ("version", json!("1")),
        ("verified", json!(state::now()? + 60_000)),
        ("expires", json!(0)),
        ("expires", json!(u64::MAX)),
    ] {
        let mut changed = original.clone();
        changed[key] = bad;
        fs::write(&lease, serde_json::to_vec(&changed)?)?;
        assert!(open(path, CLIENT).is_err(), "{key}");
    }
    fs::write(&lease, serde_json::to_vec(&original)?)?;
    open(path, CLIENT)?;
    fs::set_permissions(&lease, fs::Permissions::from_mode(0o644))?;
    assert!(open(path, CLIENT).is_err());
    fs::set_permissions(&lease, fs::Permissions::from_mode(0o600))?;
    fs::hard_link(&lease, path.join("link"))?;
    assert!(open(path, CLIENT).is_err());
    fs::remove_file(&lease)?;
    symlink("link", &lease)?;
    assert!(open(path, CLIENT).is_err());
    fs::rename(path.join("link"), &lease)?;
    let db = Connection::open(path.join("active.sqlite"))?;
    db.execute("UPDATE meta SET value='99' WHERE key='epoch'", [])?;
    assert!(open(path, CLIENT).is_err());
    Ok(())
}

#[test]
fn requests_obey_both_batch_limits() -> Result<()> {
    let dir = root()?;
    let mut docs: Vec<_> = (0..17)
        .map(|i| document(&format!("empty-{i}"), ""))
        .collect();
    for (id, size) in [
        ("a", 524_288),
        ("b", 524_288),
        ("c", 1),
        ("d", 1_048_577),
        ("e", 0),
    ] {
        docs.push(document(id, &"x".repeat(size)));
    }
    let batches = install(dir.path(), "batch", EPOCH, docs)?;
    assert_eq!(batches.len(), 5);
    assert_eq!(batches[0].len(), 16);
    assert_eq!(batches[1], ["empty-16", "a", "b"]);
    assert_eq!(batches[2], ["c"]);
    assert_eq!(batches[3], ["d"]);
    assert_eq!(batches[4], ["e"]);
    Ok(())
}

#[test]
fn accepts_sixteen_mib_with_32768_overlapping_bindings() -> Result<()> {
    let dir = root()?;
    let mut doc = document("large", "");
    let text = "x".repeat(16 * 1024 * 1024);
    doc["content_id"] = json!(format!("sha256:{}", hash(&text)));
    let mut window = binding(1, 0, &text[..704], "Section");
    let mut bindings = Vec::with_capacity(32768);
    for i in 0..32767 {
        window["ordinal"] = json!(i + 1);
        window["byte_start"] = json!(i * 512);
        window["byte_end"] = json!(i * 512 + 704);
        bindings.push(window.clone());
    }
    bindings.push(binding(32768, text.len() - 512, &text[..512], "Section"));
    doc["text"] = Value::String(text);
    doc["bindings"] = Value::Array(bindings);
    install(dir.path(), "limit", EPOCH, vec![doc])?;
    let db = open(dir.path(), CLIENT)?;
    assert_eq!(
        db.query_row("SELECT count(*),max(byte_end) FROM bindings", [], |r| Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?
        )))?,
        (32768, 16_777_216)
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM vectors", [], |r| r.get::<_, i64>(0))?,
        1
    );
    Ok(())
}

#[test]
fn rejects_corrupt_files_ranges_and_vectors() -> Result<()> {
    for field in [
        "id",
        "pin",
        "text",
        "size",
        "ordinal",
        "heading",
        "boundary",
        "digest",
        "base64",
        "vector_digest",
        "zero",
        "nan",
        "missing",
        "epoch",
    ] {
        let dir = root()?;
        let path = dir.path();
        let mut doc = document("note", "é🌱");
        let mut first = manifest("one", false);
        first["files"] = json!([pin(&doc)]);
        let b = &mut doc["bindings"][0];
        match field {
            "id" => doc["entry_id"] = json!("other"),
            "pin" => doc["revision"] = json!("2"),
            "text" => doc["text"] = json!("abcdef"),
            "size" => first["files"][0]["size"] = json!(1),
            "ordinal" => b["ordinal"] = json!(2),
            "heading" => b["heading"] = json!("Not the heading"),
            "boundary" => b["byte_end"] = json!(1),
            "digest" => b["input_digest"] = json!(hash("wrong")),
            "base64" => b["vector"] = json!("?"),
            "vector_digest" => b["vector_digest"] = json!(hash("wrong")),
            "zero" | "nan" => {
                let mut vector = [0; 1536];
                if field == "nan" {
                    vector[..4].copy_from_slice(&f32::NAN.to_le_bytes());
                }
                b["vector"] = json!(STANDARD.encode(vector));
                b["vector_digest"] = json!(hash(vector));
            }
            _ => {}
        }
        let mut reply = json!({"version":2,"profile":PROFILE,"epoch":EPOCH,"files":[doc]});
        if field == "missing" {
            reply["files"] = json!([]);
        }
        if field == "epoch" {
            reply["epoch"] = json!("42");
        }
        let result = refresh(path, CLIENT, false, &mut |req| {
            if req["kind"] == "files" {
                return Ok(reply.take());
            }
            assert!(!first.is_null(), "bad {field} reached publication");
            Ok(first.take())
        });
        assert!(result.is_err(), "{field}");
        assert!(open(path, CLIENT).is_err());
    }
    Ok(())
}

#[test]
fn invalid_manifest_never_fetches_files_or_renews_access() -> Result<()> {
    for field in [
        "version",
        "domain",
        "size",
        "duplicate",
        "expires",
        "generation",
        "graph",
    ] {
        let dir = root()?;
        let path = dir.path();
        install(path, "one", EPOCH, vec![])?;
        let mut doc = manifest("bad", false);
        let entry = pin(&document("note", "x"));
        doc["files"] = json!([entry]);
        match field {
            "version" => doc["version"] = json!(1),
            "domain" => {
                doc.as_object_mut().expect("manifest").remove("domain");
            }
            "size" => doc["files"][0]["size"] = json!(16_777_217),
            "duplicate" => doc["files"] = json!([entry, entry]),
            "expires" => doc["expires_ms"] = json!(0),
            "generation" => doc["generation"] = json!("invalid"),
            "graph" => {
                doc["edges"] = json!([{"id":"edge","from_id":"a","to_id":"b","type":"contains","revision":"2"}])
            }
            _ => unreachable!(),
        }
        let result = refresh(path, CLIENT, false, &mut |_| {
            assert!(!doc.is_null(), "accepted {field}");
            Ok(doc.take())
        });
        assert!(result.is_err());
        assert!(open(path, CLIENT).is_err());
    }
    Ok(())
}

#[test]
fn refuses_stray_journals_and_missing_referenced_vectors() -> Result<()> {
    let dir = root()?;
    let path = dir.path();
    install(path, "initial", EPOCH, vec![document("note", "example")])?;
    let journal = path.join("active.sqlite-journal");
    fs::write(&journal, [])?;
    assert!(open(path, CLIENT).is_err());
    fs::remove_file(journal)?;
    let writer = Connection::open(path.join("active.sqlite"))?;
    writer.execute_batch("PRAGMA foreign_keys=OFF; DELETE FROM vectors;")?;
    drop(writer);
    // The pin is unchanged. The bulk integrity check must also cover reused rows.
    assert!(install(path, "next", EPOCH, vec![document("note", "example")]).is_err());
    assert!(open(path, CLIENT).is_err());
    Ok(())
}

#[test]
fn private_notes_and_nodes_are_left_out_of_the_snapshot() -> Result<()> {
    let dir = root()?;
    let path = dir.path();
    let mut open_doc = document("open", "visible note");
    open_doc["node_id"] = json!("n-open");
    let mut props_doc = document("props", "---\ntags: [private]\n---\nsecret props");
    props_doc["node_id"] = json!("n-props");
    let mut text_doc = document("text", "secret text #private/a");
    text_doc["node_id"] = json!("n-text");
    let mut node_doc = document("node", "secret node body");
    node_doc["node_id"] = json!("n-node");
    let mut child_doc = document("child", "in private collection");
    child_doc["node_id"] = json!("n-child");

    let all_docs = [
        open_doc.clone(),
        props_doc.clone(),
        text_doc.clone(),
        node_doc.clone(),
        child_doc.clone(),
    ];
    let mut by_id = std::collections::HashMap::new();
    for doc in &all_docs {
        by_id.insert(
            doc["entry_id"].as_str().expect("id").to_owned(),
            doc.clone(),
        );
    }
    let mut first = manifest("priv-1", false);
    first["files"] = json!(all_docs.iter().map(pin).collect::<Vec<_>>());
    first["nodes"] = json!([
        {"id": "n-open", "kind": "Resource", "title": "Open", "revision": "1", "tags": ["work"]},
        {"id": "n-props", "kind": "Resource", "title": "Props", "revision": "1", "tags": []},
        {"id": "n-text", "kind": "Resource", "title": "Text", "revision": "1", "tags": []},
        {"id": "n-node", "kind": "Resource", "title": "Node", "revision": "1", "tags": ["Private"]},
        {"id": "n-col", "kind": "Collection", "title": "SecretCol", "revision": "1", "tags": ["private/x"]},
        {"id": "n-child", "kind": "Resource", "title": "Child", "revision": "1", "tags": []},
    ]);
    first["edges"] = json!([
        {"id": "e-1", "from_id": "n-col", "to_id": "n-child", "type": "contains", "revision": "1"},
        {"id": "e-2", "from_id": "n-open", "to_id": "n-props", "type": "relates_to", "revision": "1"},
    ]);
    let mut mem_open = memory(&open_doc, 0);
    mem_open["id"] = json!("00000000-0000-4000-8000-000000000010");
    mem_open["topic"] = json!("open.topic");
    let mut mem_props = memory(&props_doc, 0);
    mem_props["id"] = json!("00000000-0000-4000-8000-000000000011");
    mem_props["topic"] = json!("props.topic");
    first["memories"] = json!([mem_open, mem_props]);

    let mut manifests = 0;
    refresh(path, CLIENT, false, &mut |req| {
        if req["kind"] == "manifest" {
            manifests += 1;
            if manifests == 1 {
                Ok(first.clone())
            } else {
                Ok(manifest("priv-1", true))
            }
        } else {
            let ids = req["ids"].as_array().expect("ids");
            let files: Vec<Value> = ids
                .iter()
                .map(|id| by_id[id.as_str().expect("id")].clone())
                .collect();
            Ok(json!({"version": 2, "profile": PROFILE, "epoch": EPOCH, "files": files}))
        }
    })?;

    let db = open(path, CLIENT)?;
    let files: Vec<String> = db
        .prepare("SELECT entry_id FROM files ORDER BY entry_id")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    assert_eq!(files, vec!["open"]);
    let nodes: Vec<String> = db
        .prepare("SELECT id FROM nodes ORDER BY id")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    assert_eq!(nodes, vec!["n-open"]);
    let edge_count: i64 = db.query_row("SELECT count(*) FROM edges", [], |r| r.get(0))?;
    assert_eq!(edge_count, 0);
    let mems = memories(&db)?;
    assert_eq!(mems.len(), 1);
    assert_eq!(mems[0]["topic"], "open.topic");
    drop(db);

    // An older snapshot with rule "1" or without the `private` meta key is refused.
    let mut lease: Value = serde_json::from_slice(&fs::read(path.join("lease"))?)?;
    assert_eq!(lease["private"], json!("2"));
    lease["private"] = json!("1");
    fs::write(path.join("lease"), serde_json::to_vec(&lease)?)?;
    assert!(open(path, CLIENT).is_err());
    lease.as_object_mut().expect("lease").remove("private");
    fs::write(path.join("lease"), serde_json::to_vec(&lease)?)?;
    assert!(open(path, CLIENT).is_err());
    Ok(())
}
