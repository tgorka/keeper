//! `syncular/files-retention.vectors.json` reproduced through
//! `keeper_files_api::retention` (graph-modules E09 S2, D-76): which old
//! versions of a file may go, and the two calls that list and start it.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use keeper_files_api::caller::Caller;
use keeper_files_api::refusal::Refusal;
use keeper_files_api::retention::{
    due_at_ms, judge, parse_old_versions, past, present, start, state, still_started, Answer,
    Content, InForce, OldVersionsPage, Setting, State, Step, KEEP_DAYS, KEPT_FOLDERS, OFFERED,
    RUNNER,
};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};

const VECTORS: &str = include_str!("../../../../../syncular/files-retention.vectors.json");

static CORPUS: LazyLock<Value> =
    LazyLock::new(|| serde_json::from_str(VECTORS).expect("valid vectors"));

fn list(value: &Value) -> &[Value] {
    let list = value.as_array().expect("a list");
    assert!(!list.is_empty());
    list
}

fn read<T: DeserializeOwned>(value: &Value) -> T {
    T::deserialize(value).unwrap_or_else(|error| panic!("{value}: {error}"))
}

/// A setting as a side reads one that was handed to it: what is none of the
/// contract's is no setting.
fn setting(value: &Value) -> Option<Setting> {
    Setting::deserialize(value).ok()
}

/// The facts of a case: `base` with its own in place. A fact is spelled as the
/// base has it, so that no row is kept by a slip of the pen.
fn facts_of(case: &Value) -> Value {
    let mut facts = CORPUS["base"].clone();
    let change = |facts: &mut Value, with: &Value, without: &Value| {
        let held = facts.as_object_mut().expect("facts");
        for (member, value) in with.as_object().into_iter().flatten() {
            let was = held.insert(member.clone(), value.clone());
            let was = was.unwrap_or_else(|| panic!("{case}: {member} is no fact"));
            assert_ne!(was, *value, "{case}: {member} is as it was");
        }
        for member in without.as_array().into_iter().flatten() {
            let member = member.as_str().expect("member");
            assert!(held.remove(member).is_some(), "{case}: {member}");
        }
    };
    change(
        &mut facts["versions"][0],
        &case["version"],
        &case["version_without"],
    );
    change(&mut facts, &case["with"], &case["without"]);
    let base = CORPUS["base"]["versions"][0]
        .as_object()
        .expect("a version");
    for version in facts["versions"].as_array().into_iter().flatten() {
        for member in version.as_object().expect("a version").keys() {
            assert!(base.contains_key(member), "{case}: {member} is no fact");
        }
    }
    facts
}

struct Case<'a> {
    why: &'a str,
    settings: Vec<InForce>,
    now_ms: i64,
    facts: Value,
    answer: Answer,
    of: &'a Value,
}

impl Case<'_> {
    fn answered(&self, facts: &Value) -> Answer {
        judge(&self.settings, &read::<Content>(facts), self.now_ms)
    }

    /// The settings with another for the present one.
    fn with(&self, setting: Option<Setting>) -> Vec<InForce> {
        let mut settings = self.settings.clone();
        if let Some(last) = settings.last_mut() {
            last.setting = setting;
        }
        settings
    }
}

/// The settings a case goes by: its own or the file's, with its `setting` for
/// the present one.
fn settings_of(case: &Value) -> Vec<InForce> {
    let written = case.get("settings").unwrap_or(&CORPUS["settings"]);
    let mut settings: Vec<InForce> = written
        .as_array()
        .expect("settings")
        .iter()
        .map(|one| InForce {
            from_ms: one["from_ms"].as_i64().expect("from_ms"),
            setting: setting(&one["setting"]),
        })
        .collect();
    if let Some(present) = case.get("setting") {
        assert!(case.get("settings").is_none(), "{case}: two settings");
        settings.last_mut().expect("a setting").setting = setting(present);
    }
    settings
}

fn cases() -> Vec<Case<'static>> {
    let own = |case: &'static Value, member: &str| case.get(member).unwrap_or(&CORPUS[member]);
    list(&CORPUS["cases"])
        .iter()
        .map(|case| Case {
            why: case["why"].as_str().expect("why"),
            settings: settings_of(case),
            now_ms: own(case, "now_ms").as_i64().expect("now_ms"),
            facts: facts_of(case),
            answer: read(&case["answer"]),
            of: case,
        })
        .collect()
}

#[test]
fn both_sides_have_the_same_words() {
    assert_eq!(CORPUS["keep_days"], json!(KEEP_DAYS));
    assert_eq!(CORPUS["kept_folders"], json!(KEPT_FOLDERS));
    assert_eq!(CORPUS["runner"], json!(RUNNER));
    assert_eq!(CORPUS["offered"], json!(OFFERED));
    assert_eq!(read::<Setting>(&CORPUS["offered"]), OFFERED);
    for days in 0..=400 {
        for scope in list(&CORPUS["scopes"]) {
            let read = setting(&json!({ "keep_days": days, "scope": scope }));
            assert_eq!(read.is_some(), KEEP_DAYS.contains(&days), "{days} {scope}");
        }
    }
}

/// E09-REQ-11, E09-REQ-12 and the story's verify line: every row's answer, the
/// moment its days are over, and a row for every line of the keep list.
#[test]
fn every_case_is_answered_as_the_vectors_say() {
    let mut whys = BTreeSet::new();
    let mut lines = BTreeSet::new();
    for case in cases() {
        assert!(whys.insert(case.why), "{} twice", case.why);
        let answer = case.answered(&case.facts);
        assert_eq!(answer, case.answer, "{}", case.why);
        if let Some(line) = case.of.get("line") {
            assert_eq!(answer, Answer::Kept, "{}", case.why);
            lines.insert(line.as_u64().expect("line"));
        }
        let due_at = due_at_ms(&case.settings, &read(&case.facts), case.now_ms);
        if answer != Answer::Removed {
            assert_eq!(json!(due_at), case.of["due_at_ms"], "{}", case.why);
        }
    }
    assert!(lines.into_iter().eq(1..=11));
}

/// D-76: a version goes no sooner than all its days after its file came under
/// the rule, and is listed with that moment until then.
#[test]
fn whatever_is_due_was_listed_for_all_its_days() {
    let there = |case: &Case| case.answer != Answer::Removed;
    for case in cases().into_iter().filter(there) {
        let content: Content = read(&case.facts);
        let Some(due_at) = due_at_ms(&case.settings, &content, case.now_ms) else {
            continue;
        };
        let at = |ms| judge(&case.settings, &content, ms);
        assert_eq!(at(due_at), Answer::Kept, "{}", case.why);
        let Some(listed_at) = content.listed_at_ms.filter(|ms| *ms > 0) else {
            assert_eq!(at(due_at + 1), Answer::Kept, "{}", case.why);
            continue;
        };
        assert_eq!(at(due_at + 1), Answer::Due, "{}", case.why);
        let setting = present(&case.settings).expect("a setting");
        let own = setting.folders().iter().filter_map(|own| own.keep_days);
        let fewest = own.chain([setting.keep_days()]).filter(|days| *days > 0);
        let fewest = i64::from(fewest.min().expect("days")) * 86_400_000;
        assert!(due_at - listed_at >= fewest, "{}", case.why);
        for version in content.versions.expect("versions") {
            for since in [version.replaced_at_ms, version.placed_at_ms] {
                assert!(due_at - since.expect("a time") >= fewest, "{}", case.why);
            }
        }
    }
}

/// E09-REQ-08: 0 days keep every row, and so do no setting and no record of one.
#[test]
fn without_days_nothing_is_due() {
    let nothing = ["media", "all"].map(|scope| setting(&json!({ "keep_days": 0, "scope": scope })));
    assert!(nothing.iter().all(Option::is_some));
    for case in cases() {
        let content: Content = read(&case.facts);
        let mut never = vec![Vec::new(), case.with(None)];
        never.extend(nothing.iter().map(|setting| case.with(setting.clone())));
        for settings in never {
            let answer = judge(&settings, &content, i64::MAX);
            assert_ne!(answer, Answer::Due, "{} {settings:?}", case.why);
            let due_at = due_at_ms(&settings, &content, case.now_ms);
            assert_eq!(due_at, None, "{}", case.why);
        }
    }
}

/// E09-REQ-12: from any row that is due, each fact that is missing or null
/// keeps the version, those of each of its versions too.
#[test]
fn any_fact_that_is_not_known_keeps_it() {
    let due: Vec<Case> = cases()
        .into_iter()
        .filter(|case| case.answer == Answer::Due)
        .collect();
    assert!(!due.is_empty());
    let mut asked = 0;
    for case in due {
        let kept = |change: &dyn Fn(&mut Value)| {
            let mut facts = case.facts.clone();
            change(&mut facts);
            assert_eq!(case.answered(&facts), Answer::Kept, "{}: {facts}", case.why);
        };
        let remove = |of: &mut Value, member: &str| {
            of.as_object_mut().expect("facts").remove(member);
        };
        for member in case.facts.as_object().expect("facts").keys() {
            kept(&|facts| remove(facts, member));
            // The one fact whose null is an answer: the content is there.
            if member != "removed_at_ms" {
                kept(&|facts| facts[member] = Value::Null);
            }
        }
        // Who wrote it is asked only in a folder with days of its own.
        let setting = present(&case.settings).expect("a setting");
        let has_days = |path: &str| {
            let path = path.to_lowercase();
            let mut own = setting.folders().iter();
            own.any(|own| {
                own.keep_days.is_some()
                    && path.starts_with(&format!("{}/", own.path.to_lowercase()))
            })
        };
        for (n, version) in list(&case.facts["versions"]).iter().enumerate() {
            let in_one = has_days(version["path"].as_str().expect("path"));
            for member in version.as_object().expect("a version").keys() {
                if member == "brought" && !in_one {
                    continue;
                }
                asked += usize::from(member == "brought");
                kept(&|facts| remove(&mut facts["versions"][n], member));
                kept(&|facts| facts["versions"][n][member] = Value::Null);
            }
        }
    }
    assert!(asked > 0);
    let nothing = Content::default();
    let settings = [InForce {
        from_ms: 1,
        setting: Some(OFFERED),
    }];
    assert_eq!(judge(&settings, &nothing, i64::MAX), Answer::Kept);
}

/// E09-REQ-11, E09-REQ-12: the revisions, the times and who wrote it, as the
/// facts take them from a file's history.
#[test]
fn a_history_tells_its_versions() {
    for case in list(&CORPUS["histories"]) {
        let steps: Vec<Step> = read(&case["steps"]);
        let above: Vec<Option<i64>> = read(&case["above"]);
        assert_eq!(json!(past(&steps, &above)), case["past"], "{}", case["why"]);
    }
}

/// E09-REQ-07: what is left of a start as the setting changes.
#[test]
fn a_start_holds_until_the_setting_covers_more() {
    for case in list(&CORPUS["starts"]) {
        let read = |value: &Value| (!value.is_null()).then(|| read::<Setting>(value));
        let mut started = read(&case["started"]);
        let mut now = State::Off;
        for present in list(&case["then"]) {
            let present = read(present);
            now = state(started.as_ref(), present.as_ref());
            started = still_started(started.as_ref(), present.as_ref());
            assert_eq!(started.is_some(), now == State::Started, "{case}");
        }
        assert_eq!(json!(now), case["state"], "{}", case["why"]);
    }
}

fn assert_refused(case: &Value, refused: Option<Refusal>) {
    let (code, detail) = match refused {
        Some(refusal) => (json!(refusal.code), json!(refusal.detail)),
        None => (Value::Null, Value::Null),
    };
    assert_eq!((&code, &detail), (&case["code"], &case["detail"]), "{case}");
}

/// E09-REQ-07: the owner alone, for the setting they were shown.
#[test]
fn a_start_is_taken_or_refused_as_the_vectors_say() {
    for case in list(&CORPUS["start_removal"]) {
        let caller: Caller = read(&case["caller"]);
        let present = setting(&case["present"]);
        let started = start(&caller, &case["params"], present.as_ref());
        if let Ok(started) = &started {
            assert_eq!(json!(started), case["params"]["payload"], "{case}");
        }
        assert_refused(case, started.err());
    }
}

/// E09-REQ-07: the read's params and its answers.
#[test]
fn the_read_is_asked_and_answered_as_the_vectors_say() {
    for case in list(&CORPUS["old_versions_params"]) {
        let asked = parse_old_versions(&read::<Caller>(&case["caller"]), &case["params"]);
        assert_refused(case, asked.err());
    }
    for case in list(&CORPUS["old_versions_answers"]) {
        let page = OldVersionsPage::deserialize(&case["answer"]);
        assert_eq!(json!(page.is_ok()), case["valid"], "{case}");
        if let Ok(page) = page {
            assert_eq!(json!(page), case["answer"], "{case}");
        }
    }
}

/// E09-REQ-07: a refusal says that the content was a version, and when it went.
#[test]
fn a_refusal_tells_when_a_content_was_removed() {
    for case in list(&CORPUS["refusals"]) {
        let refusal: Refusal = read(&case["refusal"]);
        let when = refusal.removed_at_ms();
        assert_eq!(json!(when), case["removed_at_ms"], "{case}");
        if let Some(when) = when {
            assert_eq!(Refusal::version_removed(when), refusal);
        }
    }
}
