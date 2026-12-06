use serde_json::{json, Map, Value};

use super::*;

const ENTRY: &str = "01JE0000000000000000000030";

fn row(value: Value) -> Map<String, Value> {
    value.as_object().expect("object").clone()
}

fn resolved(drive_key: &str, path: Value, revision: Value) -> Map<String, Value> {
    row(
        json!({"status": "resolved", "entry_id": ENTRY, "drive_key": drive_key,
               "path": path, "kind": "file", "size": 3, "content_id": null,
               "lifecycle": "active", "revision": revision, "current": true}),
    )
}

/// `files.resolve`'s answer gives the place as a person reads it (the
/// drive's name, then the drive-relative path) and the current revision.
#[test]
fn a_resolved_entry_is_its_drive_path_and_revision() {
    assert_eq!(
        Document::of(
            ENTRY,
            &resolved("work/notes", json!("specs/spec.md"), json!("7"))
        ),
        Some(Document {
            revision: "7".into(),
            path: Some("notes/specs/spec.md".into()),
        })
    );
    // A drive's root: its path is empty.
    assert_eq!(
        Document::of(ENTRY, &resolved("work/notes", json!(""), json!(2))).and_then(|d| d.path),
        Some("notes".into())
    );
    // No path derived: the revision still counts.
    assert_eq!(
        Document::of(ENTRY, &resolved("work/notes", Value::Null, json!("3"))),
        Some(Document {
            revision: "3".into(),
            path: None,
        })
    );
}

/// Anything but this entry, resolved, names no document.
#[test]
fn an_unresolved_or_other_entry_names_none() {
    assert_eq!(
        Document::of(ENTRY, &row(json!({"status": "missing"}))),
        None
    );
    assert_eq!(
        Document::of(ENTRY, &row(json!({"status": "unresolved"}))),
        None
    );
    assert_eq!(
        Document::of(
            "01JE0000000000000000000099",
            &resolved("work/notes", json!("a"), json!("1"))
        ),
        None
    );
    assert_eq!(
        Document::of(ENTRY, &resolved("work/notes", json!("a"), json!("x"))),
        None
    );
}
