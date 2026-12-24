//! `syncular/connections.vectors.json` holds for this crate; keeper-hq's
//! TypeScript reads the same file.
#![allow(clippy::expect_used)]

use std::collections::BTreeMap;

use keeper_settings_api::connections::{
    check, due, due_ms, is_name, keep_days, key_of, late_since_ms, may_show, name_of, parse,
    read_all, untrusted, Document, Every, Runs, DOCUMENT, KEYS, NAME, PATTERNS,
};
use serde::Deserialize;
use serde_json::{json, Value};

const CORPUS: &str = include_str!("../../../../syncular/connections.vectors.json");

fn cases(section: &str) -> Vec<Value> {
    let corpus: Value = serde_json::from_str(CORPUS).expect("vector JSON");
    let cases = corpus[section].as_array().expect(section).clone();
    assert!(!cases.is_empty(), "{section}");
    cases
}

fn text<'a>(case: &'a Value, key: &str) -> &'a str {
    case[key].as_str().expect(key)
}

fn texts(value: &Value) -> BTreeMap<String, String> {
    serde_json::from_value(value.clone()).expect("texts by name")
}

fn pairs(texts: &BTreeMap<String, String>) -> impl Iterator<Item = (&str, &str)> {
    texts.iter().map(|(n, t)| (n.as_str(), t.as_str()))
}

fn documents(case: &Value) -> Vec<Document> {
    texts(&case["documents"])
        .iter()
        .map(|(name, text)| parse(name, text).expect(name))
        .collect()
}

/// E11-REQ-01: each accepted document reads as the vector says, and each
/// refused one names its key.
#[test]
fn every_document_is_read_or_refused_by_its_key() {
    for case in cases("documents") {
        let name = text(&case, "name");
        match (
            parse(text(&case, "connection"), text(&case, "text")),
            case.get("refused"),
        ) {
            (Ok(document), None) => assert_eq!(json!(document), case["document"], "{name}"),
            (Err(refused), Some(key)) => {
                assert_eq!(json!(refused.key), *key, "{name}");
                assert!(!refused.sentence.is_empty(), "{name}");
            }
            (Ok(document), Some(key)) => panic!("{name}: {key} was not refused: {document:?}"),
            (Err(refused), None) => panic!("{name}: refused: {refused}"),
        }
    }
}

/// Each key has a refused vector, so no rule goes unpinned.
#[test]
fn every_key_is_refused_somewhere() {
    let refused: Vec<String> = cases("documents")
        .iter()
        .filter_map(|case| case["refused"].as_str().map(str::to_owned))
        .collect();
    for key in KEYS.iter().chain([&DOCUMENT, &NAME]) {
        assert!(refused.iter().any(|r| r == key), "{key}");
    }
}

/// A refusal says which key, and never what stood under it.
#[test]
fn a_refusal_never_repeats_a_value() {
    for case in cases("documents") {
        let Err(refused) = parse(text(&case, "connection"), text(&case, "text")) else {
            continue;
        };
        let said = format!("{refused} {refused:?}");
        for sentinel in ["AAAAAAAA", "hunter2", "gitlab"] {
            assert!(!said.contains(sentinel), "{}: {said}", text(&case, "name"));
        }
    }
}

#[test]
fn the_shapes_of_a_credential_are_the_vectors() {
    let pinned: Vec<(String, String)> = cases("credentialPatterns")
        .iter()
        .map(|p| (text(p, "name").to_owned(), text(p, "pattern").to_owned()))
        .collect();
    let ours: Vec<(String, String)> = PATTERNS
        .iter()
        .map(|&(name, pattern)| (name.to_owned(), pattern.to_owned()))
        .collect();
    assert_eq!(ours, pinned);
}

#[test]
fn a_write_is_judged_beside_the_documents_the_drive_has() {
    for case in cases("writes") {
        let others = texts(&case["others"]);
        let judged = check(
            text(&case, "connection"),
            text(&case, "text"),
            pairs(&others),
        );
        let key = judged.err().map(|refused| refused.key);
        assert_eq!(json!(key), case["refused"], "{}", text(&case, "name"));
    }
}

#[test]
fn a_drive_s_documents_are_read_together() {
    for case in cases("sets") {
        let documents = texts(&case["documents"]);
        let read = read_all(pairs(&documents));
        assert!(read.keys().eq(documents.keys()), "{}", text(&case, "name"));
        let refused: BTreeMap<String, String> = read
            .into_iter()
            .filter_map(|(name, read)| Some((name, read.err()?.key)))
            .collect();
        assert_eq!(json!(refused), case["refused"], "{}", text(&case, "name"));
    }
}

#[test]
fn a_document_speaks_for_the_files_under_its_folder() {
    for case in cases("keep_days") {
        let days = keep_days(&documents(&case), text(&case, "path"));
        assert_eq!(json!(days), case["days"], "{}", text(&case, "name"));
    }
    for case in cases("untrusted") {
        let outside = untrusted(&documents(&case), text(&case, "path"));
        assert_eq!(json!(outside), case["untrusted"], "{}", text(&case, "name"));
    }
}

/// E11-REQ-03.
#[test]
fn a_run_is_due_and_late_when_the_vectors_say() {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Case {
        name: String,
        every: Every,
        runs: Runs,
        written_ms: Option<u64>,
        now_ms: u64,
        due: bool,
        due_ms: Option<u64>,
        late_since_ms: Option<u64>,
    }
    for case in cases("schedule") {
        let case: Case = serde_json::from_value(case).expect("a schedule case");
        let (name, runs, now) = (&case.name, &case.runs, case.now_ms);
        assert_eq!(due(case.every, runs, now), case.due, "{name}");
        assert_eq!(
            due_ms(case.every, runs, case.written_ms),
            case.due_ms,
            "{name}"
        );
        assert_eq!(
            late_since_ms(case.every, runs, case.written_ms, now),
            case.late_since_ms,
            "{name}"
        );
    }
}

#[test]
fn a_connection_s_key_is_its_name_in_a_folder() {
    assert_eq!(key_of("github"), "connections/github.toml");
    assert_eq!(name_of("connections/github.toml"), Some("github"));
    for other in ["drive/card.toml", "connections/github", "connection/a.toml"] {
        assert_eq!(name_of(other), None, "{other}");
    }
    assert!(!is_name(name_of("connections/a/b.toml").expect("a name")));
}

/// What is shown of a document that is refused holds no secret, of a known shape
/// or of none.
#[test]
fn a_refused_document_is_shown_only_without_a_secret() {
    let token = format!("ghp_{}", "a".repeat(36));
    for (text, shown) in [
        (
            "provider = \"notebook\"\nsecret = \"op://runners/ada\"\n",
            true,
        ),
        ("provider = \"notebook\"\nkeep_days = 7\n", true),
        ("secret = \"correct horse\"\n", false),
        ("api_key = \"correct horse\"\n", false),
        ("Password = 1234\n", false),
        ("[more]\naccess_token = \"x\"\n", false),
        ("[secrets]\none = \"x\"\n", false),
        (token.as_str(), false),
        ("not a document", true),
        ("not a document, secret = x", false),
    ] {
        assert_eq!(may_show(text), shown, "{text}");
    }
}
