//! Several people on one page, late and offline (keeperbook, INV-1): every line somebody wrote
//! and nobody removed is there, whole.

use std::collections::{BTreeMap, BTreeSet};

use super::*;

const START: &str = "<!doctype html>\n<html lang=\"en\" data-keeper-page=\"1\">\n<body>\n\
<main class=\"page\">\n\
<section id=\"s1\">\n</section>\n<section id=\"s2\">\n\
<div id=\"box1\" class=\"t\" data-r=\"1\">words &amp; <b>more</b></div>\n</section>\n\
<section id=\"s3\">\n</section>\n</main>\n</body>\n</html>\n";

fn stroke(id: &str, rev: u64, points: &str) -> String {
    format!("<svg class=\"s pen\" id=\"{id}\" data-r=\"{rev}\"><path d=\"m0 0 {points}\"/></svg>\n")
}

fn splice(from: usize, to: usize, insert: &str) -> LiveTextSplice {
    LiveTextSplice {
        from: u32::try_from(from).expect("offset"),
        to: u32::try_from(to).expect("offset"),
        insert: insert.to_owned(),
    }
}

fn applied(text: &str, splices: &[LiveTextSplice]) -> String {
    apply_splices_to_str(text, splices).expect("the splices fit")
}

/// The finding: one person removes stroke X and writes Y beside it, late; another has removed X
/// meanwhile. Compared letter by letter, Y was X edited, and lost the letters X had.
#[test]
fn a_stroke_written_beside_a_removed_one_keeps_its_letters() {
    let x = stroke("xxxx", 1, "12 8 9 -3 4 4 18 2");
    let y = stroke("yyyy", 1, "12 9 9 -4 4 5 17 2");
    let before = START.replace(
        "<section id=\"s1\">\n",
        &format!("<section id=\"s1\">\n{x}"),
    );
    let at = before.find(&x).expect("x");
    let theirs = before.replace(&x, "");
    let mine = before.replace(&x, &y);
    let wanted = theirs.replace(
        "<section id=\"s1\">\n",
        &format!("<section id=\"s1\">\n{y}"),
    );

    let hurt = applied(&theirs, &compute_three_way_splices(&before, &mine, &theirs));
    assert!(
        !hurt.contains(&y),
        "the case hurts where letters are compared"
    );

    // A late edit: carried over what was done since.
    let mut history = VersionHistory::new(1, before.clone(), 8, true);
    history.push(
        2,
        Change::Exact(vec![script_of_splice(&splice(at, at + x.len(), ""))]),
    );
    let late = [splice(at, at + x.len(), ""), splice(at, at, &y)];
    let carried = history.carry(1, &late).expect("kept");
    assert_eq!(applied(&theirs, &carried), wanted);
    // It is right for any file, not for pages alone.
    history.page = false;
    assert_eq!(history.carry(1, &late).expect("kept"), carried);

    // Two texts are all there is: whole lines.
    assert_eq!(
        applied(&theirs, &merge_texts(true, &before, &mine, &theirs)),
        wanted
    );
}

/// Two people write the same letter at the same place. Each edit is exactly known, so both stay.
#[test]
fn a_late_edit_is_not_taken_for_somebody_elses() {
    let mut history = VersionHistory::new(1, "ab".to_owned(), 8, false);
    let edit = [splice(1, 1, "x")];
    history.push(2, Change::Exact(vec![script_of_splice(&edit[0])]));
    let carried = history.carry(1, &edit).expect("kept");
    assert_eq!(applied("axb", &carried), "axxb");
    assert!(VersionHistory::new(5, String::new(), 1, false)
        .carry(4, &edit)
        .is_none());
}

/// What a draft or a reopened file brings a second time is there once; a line that moved is no
/// second time.
#[test]
fn a_line_that_arrived_by_another_way_is_not_added_again() {
    let (a, b) = (stroke("a", 1, "1 1"), stroke("b", 1, "2 2"));
    let put = |text: &str, what: &str| {
        text.replace(
            "<section id=\"s1\">\n",
            &format!("<section id=\"s1\">\n{what}"),
        )
    };
    let mine = put(START, &a);
    let now = put(START, &format!("{a}{b}"));
    assert_eq!(merge_texts(true, START, &mine, &now), []);

    let moved = mine.replace(&a, "").replace(
        "<section id=\"s3\">\n",
        &format!("<section id=\"s3\">\n{a}"),
    );
    let merged = applied(&now, &merge_texts(true, &mine, &moved, &now));
    assert_eq!(merged.matches(&a).count(), 1, "{merged}");
    assert!(merged.find(&a) > merged.find("s3"), "{merged}");
}

/// Letters of a box that arrived by another way: the box stays, and what came since goes on.
#[test]
fn a_box_whose_letters_arrived_stays() {
    let mine = START.replace("words", "wor1ds");
    assert_eq!(merge_texts(true, START, &mine, &mine), []);
    // Two texts do not say whether the 1 is the same one: it may stand twice, and is never lost.
    let further = mine.replace("wor1ds", "wor12ds");
    let merged = applied(&further, &merge_texts(true, START, &mine, &further));
    assert_eq!(merged.replace("121", "12"), further);

    // A stroke written into a band that arrived already goes into that band.
    let band = "<section id=\"n\">\n</section>\n</main>\n";
    let now = START.replace("</main>\n", band);
    let line = stroke("new", 1, "1 1");
    let mine = now.replace(
        "<section id=\"n\">\n",
        &format!("<section id=\"n\">\n{line}"),
    );
    let merged = applied(&now, &merge_texts(true, START, &mine, &now));
    assert_eq!(merged, mine);
}

/// Another device has the same strokes in another order: what was removed here goes there too.
#[test]
fn a_removed_line_is_removed_wherever_it_stands() {
    let (a, b) = (stroke("a", 1, "1 1"), stroke("b", 1, "2 2"));
    let put = |what: &str| {
        START.replace(
            "<section id=\"s1\">\n",
            &format!("<section id=\"s1\">\n{what}"),
        )
    };
    let (before, now) = (put(&format!("{a}{b}")), put(&format!("{b}{a}")));
    for (left, removed) in [(&b, &a), (&a, &b)] {
        let mine = put(left);
        let merged = applied(&now, &merge_texts(true, &before, &mine, &now));
        assert_eq!(merged, mine, "without {removed}");
    }
}

/// Words of one box are still merged letter by letter, and no tag or entity is cut.
#[test]
fn letters_of_one_box_are_merged_and_nothing_else_is() {
    let mine = START.replace("words", "worlds").replace("more", "more!");
    let theirs = START
        .replace("&amp;", "&lt;")
        .replace("data-r=\"1\">", "data-r=\"2\">");
    let merged = applied(&theirs, &merge_texts(true, START, &mine, &theirs));
    assert!(
        merged.contains("data-r=\"2\">worlds &lt; <b>more!</b></div>\n"),
        "{merged}"
    );
}

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        // splitmix64
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        usize::try_from((z ^ (z >> 31)) % (n as u64)).expect("index")
    }
}

/// The history says at any time what the document says: what Yjs tells of an update, an undo and
/// a merge is exact.
#[test]
fn the_history_follows_the_document_through_everything() {
    let mut rng = Rng(7);
    let mut mine = LiveCrdtDoc::from_seed_text("Zażółć gęślą jaźń");
    let mut theirs = LiveCrdtDoc::from_crdt_bytes(&mine.encode_full_state()).expect("a copy");
    let mut history = VersionHistory::new(1, mine.text(), 1000, false);
    for turn in 0..400_u64 {
        let doc = if rng.below(2) == 0 {
            &mut mine
        } else {
            &mut theirs
        };
        let len = doc.text().encode_utf16().count();
        let from = rng.below(len + 1);
        let to = (from + rng.below(4)).min(len);
        let edit = [splice(from, to, ["ż", "ab", "", "\n"][rng.below(4)])];
        doc.apply_local_splices(&edit).expect("fits");
        doc.stop_undo_capture();
        if rng.below(3) == 0 {
            let update = theirs.encode_full_state();
            mine.apply_remote_update(&update).expect("applies");
            let update = mine.encode_full_state();
            theirs.apply_remote_update(&update).expect("applies");
        }
        // The local edits of this test are told by the document too: by comparing with a copy
        // that hears of them as updates.
        if rng.below(5) == 0 {
            mine.undo();
        }
        let _ = mine.take_changes();
        let mut heard = LiveCrdtDoc::from_seed_text("");
        heard
            .apply_remote_update(&mine.encode_full_state())
            .expect("applies");
        let scripts = heard.take_changes();
        assert_eq!(after(String::new(), &Change::Exact(scripts)), mine.text());
        history.push(turn + 2, Change::Replaced(mine.text()));
        assert_eq!(
            history.text_at(turn + 2).as_deref(),
            Some(mine.text().as_str())
        );
    }
}

#[derive(Default)]
struct Ledger {
    written: BTreeSet<String>,
    removed: BTreeSet<String>,
    /// Lines that arrived without their writer hearing so before the file was opened anew.
    /// Whoever removes one meanwhile cannot say so: two texts without it look like one that
    /// never had it, and it stays. It is the one way back for a removed line.
    unheard: BTreeSet<String>,
    letters: BTreeSet<char>,
}

/// One device: its core's document and history, and the version its window shows.
struct Person {
    core: LiveCrdtDoc,
    history: VersionHistory,
    version: u64,
    seen: (u64, String),
    /// What it and the server last agreed on, and in which opening of the file.
    synced: String,
    opening: u32,
    away: usize,
}

impl Person {
    fn new(server: &LiveCrdtDoc) -> Self {
        let core = LiveCrdtDoc::from_crdt_bytes(&server.encode_full_state()).expect("a copy");
        let text = core.text();
        Self {
            history: VersionHistory::new(1, text.clone(), 64, true),
            version: 1,
            seen: (1, text.clone()),
            synced: text,
            opening: 0,
            away: 0,
            core,
        }
    }

    fn step(&mut self, change: Change) {
        self.version += 1;
        self.history.push(self.version, change);
        assert_eq!(
            self.history.text_at(self.version).as_deref(),
            Some(self.core.text().as_str()),
            "the history is exact"
        );
    }

    /// The window's edit, written on the version it shows, reaches the core.
    fn late(&mut self, splices: &[LiveTextSplice]) {
        let carried = self.history.carry(self.seen.0, splices).expect("kept");
        let scripts = carried.iter().map(script_of_splice).collect();
        self.core.apply_local_splices(&carried).expect("fits");
        self.step(Change::Exact(scripts));
        self.look();
    }

    fn look(&mut self) {
        self.seen = (self.version, self.core.text());
    }

    /// The core and the server exchange what they have.
    fn meet(&mut self, server: &mut LiveCrdtDoc, opening: u32) {
        if self.opening == opening {
            server
                .apply_remote_update(&self.core.encode_full_state())
                .expect("applies");
            let changed = self
                .core
                .apply_remote_update(&server.encode_full_state())
                .expect("applies");
            let scripts = self.core.take_changes();
            if changed {
                self.step(Change::Exact(scripts));
            }
        } else {
            // The file was closed and opened again: another document, two texts.
            let mine = self.core.text();
            let mut core =
                LiveCrdtDoc::from_crdt_bytes(&server.encode_full_state()).expect("a copy");
            let splices = merge_texts(true, &self.synced, &mine, &core.text());
            core.apply_local_splices(&splices).expect("fits");
            self.core = core;
            self.opening = opening;
            self.step(Change::Replaced(self.core.text()));
            server
                .apply_remote_update(&self.core.encode_full_state())
                .expect("applies");
        }
        self.synced = self.core.text();
    }
}

fn is_stroke(line: &str) -> bool {
    line.starts_with("<svg ")
}

/// One act of a person on the text their window shows.
fn act(rng: &mut Rng, text: &str, nonce: u64, ledger: &mut Ledger) -> Vec<LiveTextSplice> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let starts: Vec<usize> = lines
        .iter()
        .scan(0, |at, line| {
            let start = *at;
            *at += line.encode_utf16().count();
            Some(start)
        })
        .collect();
    let end = |i: usize| starts[i] + lines[i].encode_utf16().count();
    let pick = |rng: &mut Rng, wanted: &dyn Fn(&str) -> bool| -> Option<usize> {
        let found: Vec<usize> = (0..lines.len()).filter(|&i| wanted(lines[i])).collect();
        (!found.is_empty()).then(|| found[rng.below(found.len())])
    };
    let inside = |line: &str| line.starts_with("<section ") || is_stroke(line);
    let points = |rng: &mut Rng| -> String {
        (0..6)
            .map(|_| format!("{} {} ", rng.below(20), rng.below(20)))
            .collect()
    };
    let write = |rng: &mut Rng, ledger: &mut Ledger, id: &str, rev: u64| {
        let line = stroke(id, rev, &points(rng));
        ledger.written.insert(line.clone());
        line
    };
    match rng.below(10) {
        // A stroke.
        0..=3 => {
            let at = end(pick(rng, &inside).expect("a band"));
            let line = write(rng, ledger, &format!("e{nonce}"), nonce);
            vec![splice(at, at, &line)]
        }
        // A stroke goes, and another one is written where it was.
        4 => {
            let Some(i) = pick(rng, &is_stroke) else {
                return Vec::new();
            };
            ledger.removed.insert(lines[i].to_owned());
            let line = write(rng, ledger, &format!("e{nonce}"), nonce);
            vec![splice(starts[i], end(i), &line)]
        }
        5 => {
            let Some(i) = pick(rng, &is_stroke) else {
                return Vec::new();
            };
            ledger.removed.insert(lines[i].to_owned());
            vec![splice(starts[i], end(i), "")]
        }
        // A stroke moves: its line goes, and one with its id and a new revision comes.
        6 | 7 => {
            let Some(i) = pick(rng, &is_stroke) else {
                return Vec::new();
            };
            let to = pick(rng, &inside).expect("a band");
            let id = lines[i].split("id=\"").nth(1).expect("an id");
            let id = id.split('"').next().expect("an id").to_owned();
            ledger.removed.insert(lines[i].to_owned());
            let line = write(rng, ledger, &id, nonce);
            let gone = end(i) - starts[i];
            let at = end(to);
            // Sequential splices: the second is written on the text the first one leaves.
            let at = if to == i {
                starts[i]
            } else if to > i {
                at - gone
            } else {
                at
            };
            vec![splice(starts[i], end(i), ""), splice(at, at, &line)]
        }
        // Room.
        8 => {
            let i = pick(rng, &|line| line == "</section>\n").expect("a band");
            let band = format!("<section id=\"n{nonce}\">\n");
            ledger.written.insert(band.clone());
            vec![splice(end(i), end(i), &format!("{band}</section>\n"))]
        }
        // A letter in the box.
        _ => {
            let i = pick(rng, &|line| line.starts_with("<div ")).expect("the box");
            let letter =
                char::from_u32(0x4e00 + u32::try_from(nonce).expect("small")).expect("a letter");
            ledger.letters.insert(letter);
            let words = starts[i]
                + lines[i].find("words").map_or_else(
                    || {
                        lines[i][..=lines[i].find('>').expect("a tag")]
                            .encode_utf16()
                            .count()
                    },
                    |at| lines[i][..at].encode_utf16().count() + rng.below(6),
                );
            vec![splice(words, words, &letter.to_string())]
        }
    }
}

fn check(seed: u64, text: &str, ledger: &Ledger) {
    let mut times: BTreeMap<&str, usize> = BTreeMap::new();
    let mut open = false;
    for line in text.split_inclusive('\n') {
        *times.entry(line).or_default() += 1;
        if line.starts_with("<section ") {
            assert!(!open, "seed {seed}: a band in a band\n{text}");
            open = true;
        } else if line == "</section>\n" {
            assert!(open, "seed {seed}: a band ends twice\n{text}");
            open = false;
        } else if is_stroke(line) {
            assert!(open, "seed {seed}: a stroke outside the bands\n{text}");
            assert!(
                ledger.written.contains(line),
                "seed {seed}: nobody wrote {line}"
            );
        }
    }
    for line in &ledger.written {
        if ledger.removed.contains(line) && ledger.unheard.contains(line) {
            continue;
        }
        let wanted = usize::from(!ledger.removed.contains(line));
        assert_eq!(
            times.get(line.as_str()).copied().unwrap_or_default(),
            wanted,
            "seed {seed}: {line}\n{text}"
        );
    }
    for letter in &ledger.letters {
        assert!(text.contains(*letter), "seed {seed}: {letter} is lost");
    }
    let boxes: Vec<&str> = text.lines().filter(|line| line.contains("box1")).collect();
    assert_eq!(boxes.len(), 1, "seed {seed}: {boxes:?}");
    assert!(
        boxes[0].ends_with("</b></div>") && boxes[0].contains(" &amp; "),
        "seed {seed}: {}",
        boxes[0]
    );
}

fn play(seed: u64, count: usize, steps: u64) {
    let mut rng = Rng(seed);
    let mut ledger = Ledger::default();
    let mut server = LiveCrdtDoc::from_seed_text(START);
    let mut opening = 0;
    let mut people: Vec<Person> = (0..count).map(|_| Person::new(&server)).collect();
    for nonce in 0..steps {
        let who = rng.below(count);
        let person = &mut people[who];
        match rng.below(12) {
            // Its window sees what its core has.
            0 | 1 => person.look(),
            2..=6 if person.away == 0 => person.meet(&mut server, opening),
            7 if person.away == 0 => person.away = 1 + rng.below(12),
            // Closed by the server and opened again by somebody.
            8 if rng.below(4) == 0 => {
                // What it had sent arrived, though it never heard so.
                if person.opening == opening && rng.below(2) == 0 {
                    server
                        .apply_remote_update(&person.core.encode_full_state())
                        .expect("applies");
                    let known: BTreeSet<&str> = person.synced.split_inclusive('\n').collect();
                    let text = person.core.text();
                    let arrived = text.split_inclusive('\n');
                    let unheard = arrived.filter(|line| !known.contains(line));
                    ledger.unheard.extend(unheard.map(str::to_owned));
                }
                server = LiveCrdtDoc::from_seed_text(&server.text());
                opening += 1;
            }
            _ => {
                let splices = act(&mut rng, &person.seen.1.clone(), nonce, &mut ledger);
                if !splices.is_empty() {
                    person.late(&splices);
                }
            }
        }
        person.away = person.away.saturating_sub(1);
    }
    for _ in 0..2 {
        for person in &mut people {
            person.meet(&mut server, opening);
        }
    }
    let text = server.text();
    for person in &people {
        assert_eq!(person.core.text(), text, "seed {seed}: all see one page");
    }
    check(seed, &text, &ledger);
}

/// INV-1, by chance: two and three people add, remove and move whole lines and type in one box,
/// from windows that lag, offline, and across a file closed and opened again.
#[test]
fn nothing_anybody_wrote_is_lost_between_two_people() {
    for seed in 0..120 {
        play(seed, 2, 160);
    }
}

#[test]
fn nothing_anybody_wrote_is_lost_between_three_people() {
    for seed in 1000..1120 {
        play(seed, 3, 160);
    }
}

/// The vectors the window's twin reads as well (`src/lib/keeperbook/page-diff.test.ts`).
fn shared_vectors() -> Value {
    let text = include_str!("../../../../src/lib/keeperbook/testdata/page-diff.vectors.json");
    serde_json::from_str(text).expect("the vectors")
}

fn cases<'a>(vectors: &'a Value, of: &str) -> &'a [Value] {
    let cases = vectors[of].as_array().expect("cases");
    assert!(!cases.is_empty(), "{of}");
    cases
}

fn text_of(lines: &Value) -> String {
    let lines = lines.as_array().expect("lines").iter();
    lines.map(|line| line.as_str().expect("a line")).collect()
}

/// Each line with the band it stands in, in an order of its own: two people's lines at one place
/// may stand either way round.
fn standing(text: &str, twins: bool) -> Vec<(String, String)> {
    let mut band = String::new();
    let mut lines: Vec<(String, String)> = text
        .split_inclusive('\n')
        .map(|line| {
            if line.starts_with("<section ") {
                band = line.to_owned();
            }
            let there = (band.clone(), line.to_owned());
            if line == "</section>\n" {
                band = String::new();
            }
            there
        })
        .collect();
    lines.sort();
    if twins {
        lines.dedup_by(|a, b| a == b && a.1.contains(" id="));
    }
    lines
}

#[test]
fn the_shared_vectors_of_two_versions() {
    let vectors = shared_vectors();
    for case in cases(&vectors, "diffs") {
        let name = &case["name"];
        let (before, after) = (text_of(&case["before"]), text_of(&case["after"]));
        let splices = splices_of_ops(&page_ops(&before, &after));
        assert_eq!(applied(&before, &splices), after, "{name}");
        // As offsets of the text before, which is how the vectors tell them.
        let mut moved = 0_i64;
        let told: Vec<Value> = splices
            .iter()
            .map(|splice| {
                let (from, to) = (i64::from(splice.from), i64::from(splice.to));
                let told = json!({"from": from - moved, "to": to - moved, "insert": splice.insert});
                let put = i64::try_from(splice.insert.encode_utf16().count()).expect("length");
                moved += put - (to - from);
                told
            })
            .collect();
        assert_eq!(json!(told), case["splices"], "{name}");
    }
}

/// Both ways round: whoever is late, each line is there, whole, in its band and once.
#[test]
fn the_shared_vectors_of_three_versions() {
    let vectors = shared_vectors();
    for case in cases(&vectors, "merges") {
        let twins = case["twins"] == true;
        let [base, mine, theirs, wanted] =
            ["base", "mine", "theirs", "merged"].map(|text| text_of(&case[text]));
        for (late, there) in [(&mine, &theirs), (&theirs, &mine)] {
            let merged = applied(there, &merge_texts(true, &base, late, there));
            assert_eq!(
                standing(&merged, twins),
                standing(&wanted, twins),
                "{}\n{merged}",
                case["name"]
            );
        }
    }
}

#[test]
fn the_shared_vectors_of_large_pages() {
    let vectors = shared_vectors();
    for case in cases(&vectors, "large") {
        let name = &case["name"];
        let [line, changed] = ["line", "changed"].map(|key| case[key].as_str().expect("a line"));
        let [bytes, most] = ["bytes", "most"]
            .map(|key| usize::try_from(case[key].as_u64().expect("a number")).expect("small"));
        let page = |even: &str| {
            let mut text = String::new();
            for i in 0.. {
                if text.len() >= bytes {
                    break;
                }
                let line = if i % 2 == 0 { even } else { line };
                text.push_str(&line.replace("{i}", &i.to_string()));
            }
            text
        };
        let (before, after) = (page(line), page(changed));
        let started = Instant::now();
        let splices = merge_texts(true, &before, &after, &before);
        assert!(splices.len() <= most, "{name}: {} splices", splices.len());
        assert_eq!(applied(&before, &splices), after, "{name}");
        // The document takes them too.
        let mut doc = LiveCrdtDoc::from_seed_text(&before);
        doc.apply_local_splices(&splices).expect("taken");
        assert_eq!(doc.text(), after, "{name}");
        // Generous: a debug build on a busy machine. What it is for is a step for each pair of
        // lines, which takes minutes.
        let took = started.elapsed();
        assert!(took < Duration::from_secs(60), "{name}: {took:?}");
    }
}

/// Only what is applied is told in fewer pieces. The merge knows every change by itself, so what
/// somebody else did between two of them stays.
#[test]
fn a_bounded_change_loses_nobodys_work() {
    let line = |i: usize| format!("{i}\n");
    let before: String = (0..60_000).map(line).collect();
    let mine: String = (0..60_000)
        .map(|i| {
            if i % 2 == 0 {
                format!("n{i}\n")
            } else {
                line(i)
            }
        })
        .collect();
    let theirs: String = (0..60_000)
        .filter(|i| i % 1_000 != 1)
        .map(|i| {
            if i % 1_000 == 3 {
                format!("{}theirs {i}\n", line(i))
            } else {
                line(i)
            }
        })
        .collect();
    let splices = merge_texts(true, &before, &mine, &theirs);
    assert!(splices.len() <= 10_000, "{}", splices.len());
    let wanted: String = (0..60_000)
        .filter(|i| i % 1_000 != 1)
        .map(|i| match i {
            _ if i % 2 == 0 => format!("n{i}\n"),
            _ if i % 1_000 == 3 => format!("{}theirs {i}\n", line(i)),
            _ => line(i),
        })
        .collect();
    assert!(applied(&theirs, &splices) == wanted, "not the merge");
}

/// A sentence taken out between two long texts, far apart in the other version.
#[test]
fn what_two_long_texts_have_in_common_is_found() {
    let mut rng = Rng(4);
    let mut words = |count: usize| -> String {
        let word = |rng: &mut Rng| -> String {
            let length = 2 + rng.below(6);
            (0..length)
                .map(|_| char::from(b'a' + u8::try_from(rng.below(16)).expect("a letter")))
                .collect()
        };
        let words: Vec<String> = (0..count).map(|_| word(&mut rng)).collect();
        words.join(" ")
    };
    let text = |words: &str| format!("<div id=\"k\" class=\"t\">{words}</div>\n");
    let (first, second) = (words(700), words(700));
    let base = text(&format!("{first} THE SENTENCE {second}"));
    let mine = text(&format!("{first}{second}"));
    let (a, b, c) = (words(900), words(900), words(900));
    let theirs = text(&format!("{a} {first} THE SENTENCE {b} {second} {c}"));
    let merged = applied(&theirs, &merge_texts(true, &base, &mine, &theirs));
    // Where the letters around it are alike it may be cut a letter further on: gone it is, and
    // nothing else with it.
    assert!(!merged.contains("SENTENCE"));
    assert_eq!(merged.len(), theirs.len() - " THE SENTENCE ".len());
}

#[test]
fn a_page_is_known_by_its_name_in_any_case() {
    use crate::page_lines::is_page_name;
    for name in [
        "a.page.html",
        "Tag.PAGE.HTML",
        "ż.Page.Html",
        "a.page.sync-conflict-20261225-120000-tab-1.html",
    ] {
        assert!(is_page_name(name), "{name}");
    }
    for name in [
        ".page.html",
        "a.html",
        "apage.html",
        "a.page.htm",
        "ı.page.htmł",
    ] {
        assert!(!is_page_name(name), "{name}");
    }
}

/// The short way through ordered splices says what the long way says, refusals included.
#[test]
fn ordered_splices_are_applied_as_any_others() {
    let mut rng = Rng(11);
    let base = "aż😀b\nc😀😀dé";
    let len = base.encode_utf16().count();
    for _ in 0..4_000 {
        let mut splices = Vec::new();
        let mut at = 0;
        for _ in 0..1 + rng.below(3) {
            let from = at + rng.below(4);
            let to = from + rng.below(3);
            let put = ["", "x", "😀", "żó"][rng.below(4)];
            splices.push(splice(from, to, put));
            at = from + put.encode_utf16().count();
        }
        assert!(one_after_the_other(&splices));
        // One splice at a time is always the long way's answer.
        let slow = splices.iter().try_fold(base.to_owned(), |text, one| {
            let mut units: Vec<u16> = text.encode_utf16().collect();
            let (from, to) = (one.from as usize, one.to as usize);
            let torn = |at: usize| {
                at > 0
                    && at < units.len()
                    && is_high_surrogate(units[at - 1])
                    && is_low_surrogate(units[at])
            };
            if to > units.len() || torn(from) || torn(to) {
                return None;
            }
            units.splice(from..to, one.insert.encode_utf16());
            String::from_utf16(&units).ok()
        });
        let fast = apply_splices_to_str(base, &splices).ok();
        assert_eq!(fast, slow, "{splices:?}");
        if let Some(slow) = slow {
            let ops = ops_of_splices(len, &splices);
            assert_eq!(applied(base, &splices_of_ops(&ops)), slow);
        }
    }
}
