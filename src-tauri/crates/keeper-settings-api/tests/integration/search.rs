//! `syncular/search.vectors.json` holds for this crate (D-60): what a drive's
//! `drive/search.toml` leaves out of the search. keeper-hq reads the same file.

use keeper_settings_api::search::{
    chosen, LeftOut, Reach, SearchDoc, DEFAULT_MAX_MB, MOST_LINE, MOST_LINES, MOST_MAX_MB, TEMP,
};
use serde_json::{json, Value};

const CORPUS: &str = include_str!("../../../../../syncular/search.vectors.json");

fn corpus() -> Value {
    serde_json::from_str(CORPUS).expect("vector JSON")
}

fn cases<'a>(corpus: &'a Value, section: &str) -> &'a [Value] {
    let cases = corpus[section].as_array().expect(section);
    assert!(!cases.is_empty(), "{section}");
    cases
}

/// A document as the vectors write what it says.
fn said(doc: &SearchDoc) -> Value {
    let list = |of: Reach| -> Vec<&str> {
        let lines = doc.lines().filter(|(_, reach)| *reach == of);
        lines.map(|(line, _)| line.text()).collect()
    };
    json!({
        "words": list(Reach::Name),
        "meaning": list(Reach::Words),
        "max_mb": doc.max_mb(),
    })
}

fn word(reach: Reach) -> &'static str {
    match reach {
        Reach::Nothing => "nothing",
        Reach::Name => "name",
        Reach::Words => "words",
        Reach::Meaning => "meaning",
    }
}

#[test]
fn both_sides_have_the_same_bounds() {
    let corpus = corpus();
    assert_eq!(corpus["temp"], json!(TEMP));
    let bounds = json!({
        "default_max_mb": DEFAULT_MAX_MB,
        "most_max_mb": MOST_MAX_MB,
        "most_lines": MOST_LINES,
        "most_line_bytes": MOST_LINE,
    });
    assert_eq!(corpus["bounds"], bounds);
    let folder = |bytes: usize| "a/".repeat(bytes / 2) + "b";
    assert!(LeftOut::of(&folder(MOST_LINE - 1)).is_some());
    assert!(LeftOut::of(&folder(MOST_LINE)).is_none());
    let lines = |count: usize| {
        let lines: Vec<String> = (0..count).map(|n| format!("\"a/{n}\"")).collect();
        SearchDoc::parse(&format!(
            "version = 1\n[words]\nexclude = [{}]",
            lines.join(", ")
        ))
    };
    assert!(lines(MOST_LINES).is_ok());
    assert!(lines(MOST_LINES + 1).is_err());
}

#[test]
fn a_document_is_read_or_refused_whole() {
    for case in cases(&corpus(), "documents") {
        let read = SearchDoc::parse(case["text"].as_str().expect("text"));
        let read = read.ok().map(|doc| said(&doc));
        assert_eq!(json!(read), case["says"], "{case}");
        assert_eq!(read.is_none(), case["refused"] == true, "{case}");
    }
}

#[test]
fn what_is_left_is_what_the_vectors_say() {
    let corpus = corpus();
    let doc = |case: &Value| {
        chosen(case["text"].as_str(), None).unwrap_or_else(|| panic!("{case}: a document"))
    };
    let path = |case: &Value| case["path"].as_str().expect("path").to_owned();
    for case in cases(&corpus, "folders") {
        assert_eq!(word(doc(case).folder(&path(case))), case["left"], "{case}");
    }
    for case in cases(&corpus, "files") {
        let tags = case["tags"].as_array().expect("tags");
        let tags = tags.iter().map(|tag| tag.as_str().expect("a tag"));
        let left = doc(case).file(&path(case), tags, case["bytes"].as_u64().expect("bytes"));
        assert_eq!(word(left), case["left"], "{case}");
    }
}

/// A list that is missing or broken is never read as empty.
#[test]
fn a_drive_goes_by_its_own_document_or_the_general_one() {
    for case in cases(&corpus(), "chosen") {
        let doc = chosen(case["own"].as_str(), case["general"].as_str());
        assert_eq!(json!(doc.as_ref().map(said)), case["says"], "{case}");
    }
}
