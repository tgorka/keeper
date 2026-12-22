//! Which are answered when there are more than are asked for: the best of all,
//! whatever was read to know it.

use super::meanings::Ideas;
use super::*;

/// Numbers that are the same every run.
struct Chance(u64);

impl Chance {
    fn below(&mut self, most: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % most as u64).expect("small")
    }

    fn of<'a>(&mut self, all: &[&'a str]) -> &'a str {
        all[self.below(all.len())]
    }

    fn words(&mut self, least: usize, most: usize) -> String {
        let count = least + self.below(most - least + 1);
        let words: Vec<&str> = (0..count).map(|_| self.of(&WORDS)).collect();
        words.join(" ")
    }
}

/// Few, so that each is in very many things, some a beginning or another form
/// of another.
const WORDS: [&str; 16] = [
    "umowa",
    "umowy",
    "Umowę",
    "umocnienie",
    "kaucja",
    "kaucji",
    "zwrot",
    "psa",
    "Łódź",
    "lot",
    "k",
    "u",
    "7",
    "2026-12",
    "statek",
    "do",
];

fn rank(
    asked: &Asked,
    mode: GraphSearchMode,
    nodes: bool,
    most: usize,
    text: &str,
) -> SearchRanking {
    let question = SearchQuestion {
        text: text.to_owned(),
        mode,
        nodes,
        nearest: Some(NEAREST),
        most,
        until: None,
    };
    asked.0.rank(SERVER, DB, &question).expect("an index")
}

/// A drive in which every question has more answers than are read at once.
fn crowded() -> World {
    let world = World::new();
    let mut chance = Chance(0x9E37_79B9_7F4A_7C15);
    let mut rows = Vec::new();
    for n in 0..12 {
        rows.push(world.entry(100 + n, ROOT, &chance.words(1, 2), "dir", None));
    }
    for n in 0..900 {
        let parent = 100 + u32::try_from(chance.below(12)).expect("small");
        let (name, text) = if n % 3 == 0 {
            (format!("{}.jpg", chance.words(1, 5)), String::new())
        } else {
            let mut text = String::new();
            for _ in 0..=chance.below(2) {
                let filler = "i jeszcze coś ".repeat(chance.below(6));
                let (heading, one, other) =
                    (chance.words(0, 2), chance.words(1, 3), chance.words(0, 4));
                text += &format!("## {heading}\n\n{one} {filler}{other}\n\n");
                text += &"Zwykłe zdanie bez treści. ".repeat(60 * chance.below(2));
                text += "\n\n";
            }
            (format!("{}.md", chance.words(1, 4)), text)
        };
        world.hold(text.as_bytes());
        rows.push(world.entry(1_000 + n, parent, &name, "file", Some(text.as_bytes())));
    }
    world.write(rows);
    for n in 0..120 {
        let status = json!({"okf:status": chance.words(0, 2)});
        world.node(5_000 + n, &chance.words(1, 4), &chance.words(0, 6), status);
        if n % 3 != 0 {
            world.bind(1_000 + 7 * n, 5_000 + n);
        }
        if n % 5 == 0 {
            world.tag(6_000 + 2 * n, &chance.words(1, 2), 5_000 + n);
        }
    }
    world
}

/// However few are asked for, they are the first of all there are.
#[test]
fn the_first_are_the_first_of_all() {
    let world = crowded();
    let asked = world.built(Some(Ideas::new("ideas-1")));
    let mut chance = Chance(77);
    let mut crowds = 0;
    for turn in 0..60 {
        let mut text = chance.words(1, 3);
        match turn % 6 {
            // Still being typed.
            0 | 1 => {
                text.pop();
            }
            2 => text = format!("\"{text}\" {}", chance.words(0, 1)),
            3 => text += " -statek",
            _ => {}
        }
        for mode in [
            GraphSearchMode::Words,
            GraphSearchMode::Best,
            GraphSearchMode::Meaning,
        ] {
            let every = rank(&asked, mode, false, 10_000, &text).ranked;
            assert!(
                every.windows(2).all(|two| two[0].score >= two[1].score),
                "{mode:?} {text:?}"
            );
            crowds += usize::from(every.len() > 200);
            let nodes = rank(&asked, mode, true, 10_000, &text).ranked;
            assert!(nodes.iter().all(|hit| hit.node.is_some()));
            // A file with every word leaves no node out where only nodes are
            // asked for, so there may be more of them, never fewer or others.
            let among = every.iter().filter(|hit| hit.node.is_some());
            for hit in among {
                assert!(nodes.contains(hit), "{mode:?} {text:?} {hit:?}");
            }
            for most in [1, 2, 7, 40, 300] {
                for (all, nodes_only) in [(&every, false), (&nodes, true)] {
                    let few = rank(&asked, mode, nodes_only, most, &text).ranked;
                    let first = &all[..most.min(all.len())];
                    assert!(
                        few == first,
                        "{mode:?} {text:?}, the first {most} of {}",
                        all.len()
                    );
                }
            }
        }
    }
    assert!(crowds > 80, "{crowds} questions with many answers");
}

/// What sets the best one apart is only in its text, and a thousand others
/// look better until they are read.
#[test]
fn the_best_is_found_behind_a_thousand_that_look_better() {
    let world = World::new();
    let far = "latarnia raz dwa trzy cztery pięć sześć siedem morska";
    let mut rows = vec![world.entry(10, ROOT, "blisko.md", "file", Some("late".as_bytes()))];
    world.hold(far.as_bytes());
    for n in 0..1_500 {
        let name = format!("daleko {n}.md");
        rows.push(world.entry(100 + n, ROOT, &name, "file", Some(far.as_bytes())));
    }
    let near = format!("latarnia morska {}", "i wiele innych słów ".repeat(25));
    world.write(rows);
    world.file(10, ROOT, "blisko.md", near);
    let asked = world.built(None);
    for most in [1, 2, 50, 2_000] {
        let ranked = rank(
            &asked,
            GraphSearchMode::Words,
            false,
            most,
            "latarnia morska",
        )
        .ranked;
        assert_eq!(ranked.len(), most.min(1_501));
        assert_eq!(plain(&ranked[0].title), "blisko.md", "the first of {most}");
    }
}

/// Nodes alone: a file counts as its node, and those without one neither
/// take a place nor say which words are enough.
#[test]
fn nodes_alone_are_ranked_where_they_are_asked_for() {
    let world = World::new();
    let mut rows = Vec::new();
    for n in 0..1_200 {
        let name = format!("faktura {n}.jpg");
        rows.push(world.entry(100 + n, ROOT, &name, "file", Some(b"")));
    }
    world.write(rows);
    world.file(10, ROOT, "faktura za prąd.md", "Faktura za prąd.");
    world.file(11, ROOT, "skan.md", "Tu jest faktura z marca.");
    world.node(50, "Dom", "Opis domu i faktura za gaz", json!({}));
    world.node(51, "Marzec", "", json!({}));
    world.bind(11, 51);
    world.node(52, "Faktura", "", json!({}));
    let asked = world.built(None);
    let titled = |nodes, most, text: &str| {
        titles(&rank(&asked, GraphSearchMode::Words, nodes, most, text).ranked)
    };
    assert_eq!(titled(true, 500, "faktura"), ["Faktura", "Dom", "Marzec"]);
    assert_eq!(titled(true, 2, "faktura"), ["Faktura", "Dom"]);
    assert_eq!(titled(false, 5_000, "faktura").len(), 1_204);
    let hit = &rank(&asked, GraphSearchMode::Words, true, 500, "marca").ranked[0];
    assert_eq!(hit.node, Some(id(51)));
    assert_eq!(hit.entry, Some(id(11)));
    // No node has both words: a file off the map that has them changes that
    // only where it is ranked itself.
    assert_eq!(titled(false, 500, "faktura prad"), ["faktura za prąd.md"]);
    assert_eq!(
        titled(true, 500, "faktura prad"),
        ["Faktura", "Dom", "Marzec"]
    );
}

/// A single letter is listed for titles alone, and counts in a description
/// once that is read: what a node can score allows for it.
#[test]
fn a_letter_counts_in_a_description_that_is_read() {
    let world = World::new();
    world.node(50, "k", "Nic o tym.", json!({}));
    world.node(51, "k", "p jak pies", json!({}));
    let asked = world.built(None);
    for most in [1, 2] {
        let ranked = rank(&asked, GraphSearchMode::Words, true, most, "k p").ranked;
        assert_eq!(ranked.len(), most);
        assert_eq!(ranked[0].node, Some(id(51)));
    }
}

/// The most memory this process has had since the last look, in KB.
fn peak() -> Option<usize> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|line| line.starts_with("VmHWM"))?;
    let peak = line.split_whitespace().nth(1)?.parse().ok()?;
    std::fs::write("/proc/self/clear_refs", "5").ok()?;
    Some(peak)
}

/// A table of numbers has a mark in every line, and nobody sees the most of
/// them: what is made is made of what is answered.
#[test]
fn a_passage_is_made_for_what_is_answered_alone() {
    let world = World::new();
    let table = "0,".repeat(400);
    world.hold(table.as_bytes());
    let rows = (0..1_500).map(|n| {
        let name = format!("tabela {n}.csv");
        world.entry(100 + n, ROOT, &name, "file", Some(table.as_bytes()))
    });
    world.write(rows.collect());
    let asked = world.built(None);
    let ask = |text: &str| rank(&asked, GraphSearchMode::Words, false, 10, text).ranked;
    let hits = ask("0");
    assert_eq!(hits.len(), 10);
    assert!(hits.iter().all(|hit| marked(&hit.passage).len() > 100));
    let Some(_) = peak() else {
        return; // Linux alone tells.
    };
    let before = peak().expect("a number");
    assert_eq!(ask("0").len(), 10);
    let after = peak().expect("a number");
    assert!(after - before < 8 << 10, "{before} KB, then {after} KB");
}
