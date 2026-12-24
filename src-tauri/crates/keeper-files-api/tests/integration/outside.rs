//! `syncular/outside-content.vectors.json` reproduced through
//! `keeper_files_api::outside` (graph-modules E04 S1, D-59): whose text a file
//! in `inbox` is, and how a download grant's word for it is read.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use keeper_files_api::drive_file::{DEFAULT_UNTRUSTED, INBOX_ZONES};
use keeper_files_api::outside::{granted_outside, judge, outside_for_an_agent, Facts, Verdict};
use serde::Deserialize;
use serde_json::{json, Value};

const VECTORS: &str = include_str!("../../../../../syncular/outside-content.vectors.json");

static CORPUS: LazyLock<Value> =
    LazyLock::new(|| serde_json::from_str(VECTORS).expect("valid vectors"));

fn verdict(facts: &Value) -> Verdict {
    judge(&Facts::deserialize(facts).expect("facts are an object"))
}

fn list(value: &Value) -> &[Value] {
    value.as_array().expect("a list")
}

/// A case's facts: `base` with `with` in place and `without` left out.
fn facts_of(case: &Value) -> Value {
    let mut facts = CORPUS["base"].clone();
    let held = facts.as_object_mut().expect("base");
    if let Some(with) = case.get("with") {
        for (member, value) in with.as_object().expect("with") {
            let was = held.insert(member.clone(), value.clone());
            let was = was.unwrap_or_else(|| panic!("{case}: {member} is no fact"));
            assert_ne!(was, *value, "{case}: {member} is as it was");
        }
    }
    for member in case.get("without").map(list).unwrap_or_default() {
        let member = member.as_str().expect("member");
        assert!(held.remove(member).is_some(), "{case}: {member}");
    }
    facts
}

/// The nested members a case may spell, so that no row is outside content by
/// a slip of the pen.
fn check_spelling(facts: &Value) {
    let known = |value: &Value, members: &[&str]| {
        for member in value.as_object().into_iter().flat_map(|o| o.keys()) {
            assert!(members.contains(&member.as_str()), "{member} in {facts}");
        }
    };
    known(&facts["domain"], &["kind", "person"]);
    known(&facts["node"], &["lifecycle", "written"]);
    for write in facts["writes"].as_array().into_iter().flatten() {
        known(write, &["origin_class", "basis", "actor_id"]);
    }
}

/// E04-REQ-11, E04-REQ-12: every row's answer.
#[test]
fn every_case_is_answered_as_the_vectors_say() {
    assert_eq!(CORPUS["zones"], json!(INBOX_ZONES));
    assert!(INBOX_ZONES.iter().all(|z| DEFAULT_UNTRUSTED.contains(z)));
    let mut whys = BTreeSet::new();
    let (mut own, mut outside) = (0, 0);
    for case in list(&CORPUS["cases"]) {
        let why = case["why"].as_str().expect("why");
        assert!(whys.insert(why), "{why} twice");
        let facts = facts_of(case);
        check_spelling(&facts);
        let expected = Verdict::deserialize(&case["answer"]).expect("answer");
        assert_eq!(verdict(&facts), expected, "{why}");
        *(if expected == Verdict::Own {
            &mut own
        } else {
            &mut outside
        }) += 1;
    }
    assert!(own >= 9 && outside >= 60, "{own} own, {outside} outside");
}

/// The story's verify line: from any row that is the person's own text, each
/// one of the four conditions taken away makes it outside content, and so
/// does each fact that is missing or null.
#[test]
fn any_one_condition_taken_away_makes_a_file_outside_content() {
    let own: Vec<Value> = list(&CORPUS["cases"])
        .iter()
        .filter(|case| case["answer"] == "own")
        .map(facts_of)
        .collect();
    assert!(!own.is_empty());
    for facts in own {
        let changed = |change: &dyn Fn(&mut Value)| {
            let mut facts = facts.clone();
            change(&mut facts);
            assert_eq!(verdict(&facts), Verdict::Outside, "{facts}");
        };
        // 1: a personal domain, and its own person.
        changed(&|f| f["domain"]["kind"] = json!("group"));
        changed(&|f| f["domain"]["person"] = json!("ben"));
        // 2: a text a person writes.
        changed(&|f| f["media_type"] = json!("application/pdf"));
        // 3: the mark, on an active node.
        changed(&|f| f["node"]["written"] = json!(false));
        changed(&|f| f["node"]["lifecycle"] = json!("archived"));
        // 4: each write, by each of its three members.
        for n in 0..list(&facts["writes"]).len() {
            changed(&|f| f["writes"][n]["origin_class"] = json!("agent"));
            changed(&|f| f["writes"][n]["basis"] = json!("proposal"));
            changed(&|f| f["writes"][n]["actor_id"] = json!("ben"));
        }
        for member in facts.as_object().expect("facts").keys() {
            changed(&|f| f[member] = Value::Null);
            changed(&|f| {
                f.as_object_mut().expect("facts").remove(member);
            });
        }
    }
    assert_eq!(judge(&Facts::default()), Verdict::Outside);
}

/// E04-REQ-11: what the server's grant says of a file anywhere in a drive.
#[test]
fn a_file_anywhere_is_answered_as_the_vectors_say() {
    let outside = |facts: &Value| outside_for_an_agent(&Facts::deserialize(facts).expect("facts"));
    let cases = list(&CORPUS["outside_content"]);
    for word in [true, false] {
        assert!(cases.iter().any(|case| case["outside"] == word), "{word}");
    }
    for case in cases {
        let facts = facts_of(case);
        check_spelling(&facts);
        assert_eq!(json!(outside(&facts)), case["outside"], "{}", case["why"]);
    }
    // In the inbox the two functions never differ.
    for case in list(&CORPUS["cases"]) {
        let facts = facts_of(case);
        if facts["path"]
            .as_str()
            .is_some_and(|p| p.starts_with("inbox/"))
        {
            assert_eq!(outside(&facts), case["answer"] == "outside", "{case}");
        }
    }
    assert!(outside_for_an_agent(&Facts::default()));
}

/// E04-REQ-11: only a plain `false` clears a granted file.
#[test]
fn a_grant_that_does_not_say_false_is_outside_content() {
    for case in list(&CORPUS["grants"]) {
        assert_eq!(
            json!(granted_outside(&case["answer"])),
            case["outside"],
            "{}",
            case["why"]
        );
    }
}
