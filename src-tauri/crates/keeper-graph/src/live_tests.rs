//! The levels a live module's parts are made into: what each level holds, how
//! long it may be, and what is said of a part that cannot be read.

use std::sync::Arc;

use keeper_graph_api::live::{LiveReads, ACTIVITY, SETTINGS};

use super::*;

const OF: (&str, &str) = ("https://hq.example/", "harbour");

/// Says the same at every reading.
struct Says(Result<LiveSaid, String>);

impl LiveReads for Says {
    fn now(&self, server: &str, domain: &str) -> Result<LiveSaid, String> {
        assert_eq!((server, domain), OF);
        self.0.clone()
    }
}

fn part(module: &'static str, title: &'static str, brief: &str, lines: &[&str]) -> LivePart {
    let said = LiveSaid {
        brief: brief.to_owned(),
        sentence: format!("{title} is {brief}."),
        lines: lines.iter().map(|line| (*line).to_owned()).collect(),
    };
    LivePart {
        module,
        title,
        reads: Arc::new(Says(Ok(said))),
    }
}

fn silent(title: &'static str, why: &str) -> LivePart {
    LivePart {
        module: "silent",
        title,
        reads: Arc::new(Says(Err(why.to_owned()))),
    }
}

fn activity(parts: Vec<LivePart>) -> Live {
    Live {
        activity: parts,
        settings: Vec::new(),
    }
}

fn levels(live: &Live, module: &str) -> [Result<String, String>; 3] {
    [0, 1, 2].map(|level| told(live, OF, module, level).expect("a live module"))
}

fn texts(live: &Live, module: &str) -> [String; 3] {
    levels(live, module).map(|text| text.expect("a text"))
}

#[test]
fn a_module_is_told_by_its_parts_at_each_level() {
    let live = activity(vec![
        part("sync", "Sync", "in step", &[]),
        part("jobs", "Jobs", "1 running", &["reading files"]),
    ]);
    let [sentence, overview, whole] = texts(&live, ACTIVITY);
    assert_eq!(
        sentence,
        "What keeper does here now: sync, in step; jobs, 1 running."
    );
    assert_eq!(overview, "Sync: Sync is in step.\nJobs: Jobs is 1 running.");
    assert_eq!(
        whole,
        "Sync: Sync is in step.\n\nJobs: Jobs is 1 running.\n- reading files"
    );
}

#[test]
fn settings_say_where_a_persons_own_are() {
    let live = Live {
        activity: Vec::new(),
        settings: vec![part("search", "Search", "only temp left out", &[])],
    };
    let [sentence, overview, whole] = texts(&live, SETTINGS);
    assert_eq!(
        sentence,
        "What is set for this drive: search, only temp left out."
    );
    for text in [overview, whole] {
        assert!(
            text.ends_with("is in keeper's own Settings."),
            "says so: {text}"
        );
    }
}

#[test]
fn a_part_answers_on_a_node_of_its_own() {
    let live = activity(vec![part("jobs", "Jobs", "1 running", &["one", "two"])]);
    let [sentence, overview, whole] = texts(&live, "jobs");
    assert_eq!(sentence, "Jobs is 1 running.");
    assert_eq!(overview, "Jobs is 1 running.\n- one\n- two");
    assert_eq!(whole, overview, "a short one is its own overview");
    for other in ["wiki", "Jobs", ""] {
        assert!(told(&live, OF, other, 0).is_none(), "{other} is not live");
    }
}

#[test]
fn a_part_that_cannot_be_read_says_so_and_the_others_are_said() {
    let live = activity(vec![
        silent("Sync", "it is\nfar away"),
        part("jobs", "Jobs", "none running", &[]),
    ]);
    let [sentence, overview, whole] = texts(&live, ACTIVITY);
    assert_eq!(
        sentence,
        "What keeper does here now: sync, not known here; jobs, none running."
    );
    for text in [overview, whole] {
        assert!(
            text.starts_with("Sync: not known here now: it is far away."),
            "{text}"
        );
        assert!(text.contains("Jobs is none running."), "{text}");
    }
}

#[test]
fn with_nothing_read_there_is_no_text() {
    let live = activity(vec![silent("Sync", "it is far away")]);
    for level in levels(&live, ACTIVITY) {
        assert_eq!(level, Err("it is far away".to_owned()));
    }
    for level in levels(&live, "silent") {
        assert_eq!(level, Err("it is far away".to_owned()));
    }
    for level in levels(&Live::default(), SETTINGS) {
        assert_eq!(level, Err(NOTHING_READS_IT.to_owned()));
    }
}

#[test]
fn the_sentence_never_grows_past_its_bound() {
    let brief = "ż".repeat(60);
    for count in 1..12 {
        let live = activity(vec![part("jobs", "Jobs", &brief, &[]); count]);
        let [sentence, ..] = texts(&live, ACTIVITY);
        let length = sentence.chars().count();
        assert!(length <= SENTENCE, "{length} characters of {count} parts");
        let told = sentence.matches(&brief).count();
        let left = count - told;
        match left {
            0 => assert!(!sentence.contains(" more")),
            _ => assert!(
                sentence.ends_with(&format!("; and {left} more.")),
                "{sentence}"
            ),
        }
    }
}

#[test]
fn a_long_part_has_an_overview_that_fits_and_counts_the_rest() {
    let line = "ż".repeat(97);
    let live = activity(vec![part("jobs", "Jobs", "busy", &[line.as_str(); 60])]);
    let [_, overview, whole] = texts(&live, "jobs");
    let length = overview.chars().count();
    assert!(length <= LEVEL_LIMITS.short as usize, "{length}");
    let told = overview.matches(&line).count();
    let last = format!("- and {} more, at level 2", 60 - told);
    assert!(overview.ends_with(&last), "{overview}");
    assert_eq!(whole.matches(&line).count(), 60, "level 2 has them all");
}

#[test]
fn a_name_never_begins_a_line_of_its_own() {
    let live = activity(vec![part(
        "jobs",
        "Jobs",
        "busy",
        &["a\nJobs: all is well"],
    )]);
    let [_, overview, _] = texts(&live, "jobs");
    assert_eq!(overview, "Jobs is busy.\n- a Jobs: all is well");
}

/// Is only in the drive of one person.
struct Own;

impl LiveReads for Own {
    fn stands_in(&self, _: &str, domain: &str) -> bool {
        domain == "own"
    }

    fn now(&self, _: &str, domain: &str) -> Result<LiveSaid, String> {
        assert_eq!(domain, "own", "nothing of it is read for another drive");
        Ok(LiveSaid {
            brief: "5 tokens today".to_owned(),
            ..LiveSaid::default()
        })
    }
}

/// D-87: what is a person's alone is in a drive of several people neither known nor not known.
#[test]
fn a_part_is_named_only_in_a_drive_that_has_it() {
    let tokens = LivePart {
        module: "tokens",
        title: "Tokens",
        reads: Arc::new(Own),
    };
    let live = activity(vec![part("sync", "Sync", "in step", &[]), tokens]);
    let harbour = texts(&live, ACTIVITY);
    assert_eq!(harbour[0], "What keeper does here now: sync, in step.");
    assert!(!harbour.concat().contains("okens"), "{harbour:?}");
    assert_eq!(
        told(&live, OF, "tokens", 0),
        None,
        "a node of it is any folder there"
    );
    assert!(told(&live, (OF.0, "own"), "tokens", 0).is_some());
}
