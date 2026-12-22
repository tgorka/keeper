//! What a question finds and what a hit shows (E05-REQ-04, E05-REQ-06).

use keeper_graph_api::{GraphSearchMode, GraphSearchReason, SearchRanking};
use keeper_ports::LinkState;
use keeper_testkit::FakeOpener;

use super::*;
use crate::excerpt::LENGTH;

const LEASE: &str =
    "# Umowa\n\nStrony zawierają umowę najmu lokalu.\n\n## Kaucja\n\nKaucja wynosi \
    trzy czynsze i wraca w ciągu miesiąca.\n\n## Czynsz\n\nCzynsz jest płatny z góry.\n";

/// A drive as a person keeps it.
fn drive() -> World {
    let world = World::new();
    world.folder(2, ROOT, "Mieszkanie");
    world.folder(3, 2, "Archiwum");
    world.file(10, 2, "Łódź — umowa najmu.md", LEASE);
    world.file(11, 2, "notatki.txt", "Umowa z Łodzi, najmu nie dotyczy.");
    world.file(
        12,
        ROOT,
        "main.rs",
        "fn deposit_total() -> u32 { umowa(7) }",
    );
    world.file(
        13,
        ROOT,
        "lista.csv",
        "miasto;kwota\nŁódź;1200\nGdańsk;900\n",
    );
    world.file(
        14,
        ROOT,
        "strona.html",
        "<html><style>.kaucja{}</style><h1>Cennik</h1><p>Zwrot wp&#322;aty w &#321;odzi</p>",
    );
    world.file(15, ROOT, "obraz.txt", b"umowa\0najmu \x01\x02 kaucja");
    world.file(16, 3, "skan.pdf", b"%PDF umowa");
    world
}

#[test]
fn words_are_found_whatever_their_case_and_diacritics() {
    let world = drive();
    let asked = world.built(None);
    assert_eq!(
        asked.words("lodz umow"),
        ["Łódź — umowa najmu.md"],
        "both words, the last a beginning"
    );
    let mut found = asked.words("ŁODZI");
    found.sort();
    assert_eq!(found, ["notatki.txt", "strona.html"]);
    assert_eq!(asked.words("deposit"), ["main.rs"], "source code");
    assert_eq!(asked.words("gdansk"), ["lista.csv"], "a table");
    assert_eq!(
        asked.words("wpłaty"),
        ["strona.html"],
        "an entity in a page"
    );
    // `.kaucja{}` is no text of the page, and the binary is no text at all.
    assert_eq!(asked.words("kaucja"), ["Łódź — umowa najmu.md"]);
    assert_eq!(asked.words("skan"), ["skan.pdf"], "a name alone");
    assert_eq!(asked.words("%PDF"), ["skan.pdf"]);
    let index = asked.index();
    assert_eq!(
        (index.indexed, index.total),
        (5, 5),
        "the binary is not one"
    );
}

#[test]
fn a_phrase_stands_as_it_is_and_a_word_is_shut_out() {
    let world = drive();
    let asked = world.built(None);
    let mut found = asked.words("umowa najmu");
    found.sort();
    assert_eq!(found, ["notatki.txt", "Łódź — umowa najmu.md"]);
    assert_eq!(asked.words("\"umowa najmu\""), ["Łódź — umowa najmu.md"]);
    assert_eq!(asked.words("umowa najmu -kaucja"), ["notatki.txt"]);
    assert_eq!(
        asked.words("umowa -\"trzy czynsze\" -deposit"),
        ["notatki.txt"]
    );
    assert!(
        asked.words("\"najmu umowa\" lodz").is_empty(),
        "never without it"
    );
    assert!(asked.words("-kaucja").is_empty(), "nothing is asked for");
    // The last word looked for is a beginning, whatever is shut out after it.
    assert_eq!(asked.words("lodz umow -deposit"), ["Łódź — umowa najmu.md"]);
    // A folder's path shuts out as it counts.
    assert_eq!(asked.words("mieszkanie notatki"), ["notatki.txt"]);
    assert!(asked.words("notatki -mieszkanie").is_empty());
    // Nothing has all three, so what has some of them.
    assert_eq!(asked.words("gdansk lodz nigdzie")[0], "lista.csv");
}

/// A long log has every small word; it must not push out what is asked for.
#[test]
fn small_words_neither_find_nor_leave_out() {
    let world = World::new();
    world.file(
        10,
        ROOT,
        "Umowa najmu.md",
        "# Umowa najmu\n\nPodpisana w maju.",
    );
    world.file(11, ROOT, "Sekrety.md", "Trzymamy je w jednym miejscu.");
    world.file(12, ROOT, "pytania.md", "Gdzie są klucze? Gdzie jest rower?");
    let filler = "Nikt o to nie pytał ani razu. ".repeat(100);
    world.file(
        13,
        ROOT,
        "serwer.log",
        format!("gdzie\n\n{filler}\n\njest\n\n{filler} umowa {filler}\n\nnajmu"),
    );
    let asked = world.built(None);
    let found = asked.words("gdzie jest umowa najmu");
    assert_eq!(found[0], "Umowa najmu.md", "{found:?}");
    assert_eq!(asked.words("gdzie sa sekrety"), ["Sekrety.md"]);
    // Nothing else is asked for: then they are what is.
    assert_eq!(asked.words("gdzie jest rower -umowa"), ["pytania.md"]);
    assert_eq!(asked.words("gdzie są"), ["pytania.md"]);
}

#[test]
fn a_path_is_found_as_its_steps() {
    let world = World::new();
    world.folder(2, ROOT, "Projekty");
    world.folder(3, 2, "docs");
    world.file(10, 3, "e2e.md", "Nic o sobie nie mówi.");
    world.file(11, 3, "umowa najmu.md", "Nic o sobie nie mówi.");
    world.file(12, ROOT, "opis.md", "Zobacz docs/umowa.txt obok.");
    let asked = world.built(None);
    assert_eq!(asked.words("docs/e2e.md"), ["e2e.md"]);
    assert_eq!(
        asked.words("Projekty/docs/umowa najmu.md"),
        ["umowa najmu.md"]
    );
    let mut found = asked.words("docs/umowa");
    found.sort();
    assert_eq!(found, ["opis.md", "umowa najmu.md"]);
    assert_eq!(
        asked.words("\"docs/umowa\""),
        ["opis.md"],
        "as it is written"
    );
}

#[test]
fn every_word_of_a_line_without_spaces_is_found() {
    let world = World::new();
    let names: Vec<String> = (0..1_000).map(|n| format!("nazwisko{n:05}")).collect();
    world.file(10, ROOT, "linia.csv", names.join(";"));
    world.file(
        11,
        ROOT,
        "linia.json",
        format!("[\"{}\"]", names.join("\",\"")),
    );
    let asked = world.built(None);
    for name in &names {
        let found = asked.words(&format!("\"{name}\""));
        assert_eq!(found.len(), 2, "{name}: {found:?}");
    }
}

#[test]
fn what_tools_put_in_a_drive_is_not_there() {
    let world = World::new();
    for (n, junk) in ["node_modules", ".git", ".svn", "target", "__pycache__"]
        .into_iter()
        .enumerate()
    {
        let n = 100 + 10 * u32::try_from(n).expect("few");
        world.folder(n, ROOT, junk);
        world.folder(n + 1, n, "inner");
        world.file(n + 2, n + 1, "szukane.md", "szukane");
    }
    world.folder(200, ROOT, "targets");
    world.file(201, 200, "szukane tutaj.md", "szukane");
    let asked = world.built(None);
    assert_eq!(asked.words("szukane"), ["szukane tutaj.md"]);
    assert_eq!(asked.index().total, 1);
    assert_eq!(world.bytes.asked(), [id(201)], "none of them is read");
}

#[test]
fn a_hit_says_why_and_shows_where() {
    let world = drive();
    let asked = world.built(None);
    let hits = asked.hits(GraphSearchMode::Words, "lodz kaucja");
    let hit = &hits[0];
    assert_eq!(hit.entry.as_deref(), Some(id(10).as_str()));
    assert_eq!(hit.node, None);
    assert_eq!(
        hit.reasons,
        [GraphSearchReason::Name, GraphSearchReason::Words]
    );
    assert_eq!(marked(&hit.title), ["Łódź"]);
    assert_eq!(marked(&hit.passage), ["Kaucja", "Kaucja"]);
    assert!(
        plain(&hit.passage).starts_with("Kaucja Kaucja wynosi trzy czynsze"),
        "the passage under the heading: {}",
        plain(&hit.passage)
    );

    let hits = asked.hits(GraphSearchMode::Words, "skan");
    assert_eq!(hits[0].reasons, [GraphSearchReason::Name]);
    assert_eq!(marked(&hits[0].title), ["skan"]);
    assert!(hits[0].passage.is_empty(), "only its name has it");
}

#[test]
fn a_match_deep_in_a_file_is_shown_where_it_stands() {
    let world = World::new();
    let line = "Zwykła linia dziennika, w której nie ma nic ciekawego do znalezienia.\n";
    let mut text = line.repeat(300 * 1024 / line.len() + 1);
    let at = text.len();
    assert!(at > 300 * 1024);
    text.push_str("Tego dnia latarnia morska zgasła o świcie, zanim ktokolwiek ją zauważył.\n");
    text.push_str(&line.repeat(200));
    world.file(10, ROOT, "dziennik.txt", &text);
    let asked = world.built(None);
    let hits = asked.hits(GraphSearchMode::Words, "latarnia zgasla");
    let shown = plain(&hits[0].passage);
    assert_eq!(marked(&hits[0].passage), ["latarnia", "zgasła"]);
    let length = shown.chars().count();
    assert!((LENGTH - 40..=LENGTH).contains(&length), "{length}");
    let flat = text.replace('\n', " ");
    let at = flat.find(&shown).expect("as the file has it");
    assert!(flat[..at].ends_with(' ') && flat[at + shown.len()..].starts_with(' '));
}

#[test]
fn a_node_and_its_file_are_one_thing() {
    let world = drive();
    world.node(
        50,
        "Umowa z panią Nowak",
        "Wynajem na Piotrkowskiej",
        json!({"okf:status": "podpisana", "okf:extra": {"keeper": {"x": ["Bałuty"]}},
               "$locator": "tajne", "okf:importance": 3}),
    );
    world.bind(10, 50);
    world.tag(60, "nieruchomości", 50);
    world.node(51, "Latarnia", "", json!({}));
    world.node_as(52, "Archiwalna latarnia", "", json!({}), "archived");
    let asked = world.built(None);

    let hits = asked.hits(GraphSearchMode::Words, "nowak kaucja");
    assert_eq!(hits.len(), 1, "its title and its file's text together");
    assert_eq!(hits[0].node.as_deref(), Some(id(50).as_str()));
    assert_eq!(hits[0].entry.as_deref(), Some(id(10).as_str()));
    assert_eq!(marked(&hits[0].title), ["Nowak"]);
    assert_eq!(marked(&hits[0].passage), ["Kaucja", "Kaucja"]);

    for (text, passage) in [
        ("piotrkowsk", "Piotrkowskiej"),
        ("podpisana", "podpisana"),
        ("baluty", "Bałuty"),
        ("nieruchomosci", "nieruchomości"),
    ] {
        let hits = asked.hits(GraphSearchMode::Words, text);
        assert_eq!(titles(&hits), ["Umowa z panią Nowak"], "{text}");
        assert_eq!(hits[0].reasons, [GraphSearchReason::Words], "{text}");
        assert_eq!(marked(&hits[0].passage), [passage], "{text}");
    }
    // Found by its file's name alone, which its title is not: that is shown.
    let hits = asked.hits(GraphSearchMode::Words, "lodz");
    let hit = hits
        .iter()
        .find(|hit| hit.node.is_some())
        .expect("the node");
    assert_eq!(hit.reasons, [GraphSearchReason::Name]);
    assert_eq!(plain(&hit.title), "Umowa z panią Nowak");
    assert_eq!(plain(&hit.passage), "Łódź — umowa najmu.md");
    assert_eq!(marked(&hit.passage), ["Łódź"]);
    assert!(asked.words("tajne").is_empty(), "the graph's own");
    assert_eq!(
        asked.words("latarnia"),
        ["Latarnia"],
        "an archived one is not"
    );
}

#[test]
fn a_folder_s_words_count_for_a_file_that_has_one_itself() {
    let world = drive();
    let asked = world.built(None);
    assert_eq!(asked.words("mieszkanie notatki"), ["notatki.txt"]);
    assert_eq!(asked.words("archiwum skan"), ["skan.pdf"]);
    assert!(
        asked.words("mieszkanie").is_empty(),
        "every file under a folder is no answer to its name"
    );
}

#[test]
fn the_better_place_ranks_higher() {
    let world = World::new();
    world.file(
        10,
        ROOT,
        "a.md",
        "Zwrot nastąpi. Dużo dalej w tekście jest też mowa o kaucji.",
    );
    world.file(
        11,
        ROOT,
        "b.md",
        "Zwrot kaucji nastąpi w ciągu miesiąca od końca umowy.",
    );
    world.file(12, ROOT, "Zwrot kaucji.md", "Nic więcej.");
    world.file(
        13,
        ROOT,
        "Zwrot kaucji za rower i inne sprawy.md",
        "Nic więcej.",
    );
    let asked = world.built(None);
    let hits = asked.hits(GraphSearchMode::Words, "zwrot kaucj");
    assert_eq!(
        titles(&hits),
        [
            "Zwrot kaucji.md",
            "Zwrot kaucji za rower i inne sprawy.md",
            "b.md",
            "a.md"
        ]
    );
    assert!(hits.windows(2).all(|two| two[0].score > two[1].score));
    assert!(hits[0].score <= 1000);
}

/// JS/AD-1: hits of several domains are merged by score, so it may not
/// depend on what else a domain holds.
#[test]
fn a_score_is_of_the_question_and_the_thing_alone() {
    let world = drive();
    let score = |asked: &Asked, text| {
        let hits = asked.hits(GraphSearchMode::Words, text);
        hits.iter()
            .find(|hit| hit.entry.as_deref() == Some(id(10).as_str()))
            .map(|hit| hit.score)
    };
    let questions = ["umowa", "lodz kaucja", "\"umowa najmu\"", "czynsz gory"];
    let alone: Vec<_> = {
        let asked = world.built(None);
        questions.iter().map(|text| score(&asked, text)).collect()
    };
    assert!(alone.iter().all(Option::is_some));
    for n in 0..200 {
        let text = format!("umowa najmu {n} kaucja czynsz z góry Łódź");
        world.file(1_000 + n, ROOT, &format!("umowa {n}.md"), text);
    }
    let asked = world.follow(None);
    until("they are there", || asked.index().indexed == 205);
    let among: Vec<_> = questions.iter().map(|text| score(&asked, text)).collect();
    assert_eq!(alone, among);
}

/// Nor may the passage a score is made of: which of two is the better one
/// must not change with what is rare in the domain.
#[test]
fn the_passage_shown_is_of_the_thing_alone() {
    let world = World::new();
    let filler = "Zdanie bez znaczenia. ".repeat(60);
    let text = format!(
        "Umowa oraz kaucja raz.\n\n{filler}\n\n## Najem\n\n{filler}\n\n## Kaucja\n\nO umowie i jej \
         warunkach.\n\n{filler}\n\nUmowa, umowa, umowa i kaucja."
    );
    world.file(10, ROOT, "dokument.md", text);
    let asked = world.built(None);
    let first = |asked: &Asked, text| asked.hits(GraphSearchMode::Words, text)[0].clone();
    let questions = ["umowa kaucja", "kaucja", "umowa"];
    let alone = questions.map(|text| first(&asked, text));
    assert!(
        plain(&alone[1].passage).starts_with("Kaucja O umowie"),
        "its own section"
    );
    drop(asked);
    for n in 0..60 {
        let word = if n % 2 == 0 { "umowa" } else { "kaucja" };
        let text = format!("{word} ").repeat(1 + n as usize % 7);
        world.file(1_000 + n, ROOT, &format!("inny {n}.md"), text);
    }
    let asked = world.follow(None);
    until("they are there", || asked.index().indexed == 61);
    for (text, alone) in questions.into_iter().zip(alone) {
        let hits = asked.hits(GraphSearchMode::Words, text);
        let among = hits.into_iter().find(|hit| hit.entry == alone.entry);
        assert_eq!(among, Some(alone), "{text}");
    }
}

#[test]
fn only_so_many_are_ranked_and_they_are_the_best() {
    let world = World::new();
    for n in 0..50 {
        world.file(100 + n, ROOT, &format!("plik {n}.md"), "latarnia");
    }
    world.file(10, ROOT, "Latarnia.md", "x");
    let asked = world.built(None);
    let question = |most| SearchQuestion {
        text: "latarnia".to_owned(),
        mode: GraphSearchMode::Words,
        nodes: false,
        nearest: Some(NEAREST),
        most,
        until: None,
    };
    let rank = |most| asked.0.rank(SERVER, DB, &question(most)).expect("an index");
    assert_eq!(rank(100).ranked.len(), 51);
    let few = rank(5).ranked;
    assert_eq!(few.len(), 5);
    assert_eq!(plain(&few[0].title), "Latarnia.md");
    assert!(rank(0).ranked.is_empty());
    // What sets them apart is known only once they are judged.
    let far = format!("latarnia {} morska", "i jeszcze coś ".repeat(20));
    for n in 0..40 {
        world.file(
            200 + n,
            ROOT,
            &format!("daleko {n}.md"),
            format!("{far} {n}"),
        );
    }
    world.file(300, ROOT, "blisko.md", format!("{far}. Latarnia morska."));
    let best = || {
        let question = SearchQuestion {
            text: "latarnia morska".to_owned(),
            mode: GraphSearchMode::Words,
            nodes: false,
            nearest: Some(NEAREST),
            most: 1,
            until: None,
        };
        titles(
            &asked
                .0
                .rank(SERVER, DB, &question)
                .expect("an index")
                .ranked,
        )
    };
    until("they are there", || asked.index().indexed == 92);
    assert_eq!(best(), ["blisko.md"]);
    assert!(asked.0.rank(SERVER, "other", &question(5)).is_none());
    assert!(asked.0.rank("https://other", DB, &question(5)).is_none());
}

#[test]
fn nothing_is_answered_where_the_server_refused_this_device() {
    let world = drive();
    drop(world.built(None));
    let opener = FakeOpener::default();
    let spec = keeper_ports::ReplicaSpec {
        database: DB.to_owned(),
        path: world.dir.path().join("fake"),
        client_id: None,
        link: None,
        units: Vec::new(),
        watch_presence: None,
    };
    let replica = keeper_ports::Opener::open(&opener, spec).expect("a replica");
    let fake = opener.all().pop().expect("the one opened");
    let mut domain = world.domain(None);
    domain.source.replica = replica;
    let asked = Asked(Arc::new(Indexes::open(vec![domain])));
    assert_eq!(asked.words("kaucja").len(), 1);
    fake.set(LinkState::Refused);
    let nothing = || {
        assert_eq!(
            asked.rank(GraphSearchMode::Words, "kaucja"),
            SearchRanking::default()
        );
    };
    nothing();
    // Its owner closes it then, and it no longer says that it was refused.
    fake.set(LinkState::Closed);
    nothing();
}

#[test]
fn a_process_beside_only_asks() {
    let world = drive();
    let beside = || Asked(Arc::new(Indexes::open_existing(vec![world.domain(None)])));
    let question = SearchQuestion {
        text: "kaucja".to_owned(),
        mode: GraphSearchMode::Words,
        nodes: false,
        nearest: Some(NEAREST),
        most: 10,
        until: None,
    };
    assert!(beside().0.rank(SERVER, DB, &question).is_none());
    assert!(!world.index_file().exists(), "asking makes nothing");
    let keeper = world.built(None);
    let other = beside();
    Arc::clone(&other.0).follow();
    assert_eq!(other.words("kaucja"), ["Łódź — umowa najmu.md"]);
    assert_eq!(other.index().words, GraphSearchState::Ready);
    drop(keeper);
    assert_eq!(beside().words("kaucja"), ["Łódź — umowa najmu.md"]);
}

/// Any bytes may be a file, and any letters a question: none of the readers
/// may trip over them, and every excerpt is of its text.
#[test]
fn no_text_and_no_question_is_too_odd_to_read() {
    use crate::question::{Question, Words};
    use crate::{cut, excerpt, html, kind::Kind};
    const ODD: [&str; 40] = [
        "a", "umowa", "Ł", "ó", "o\u{301}", "\u{301}", "ß", "İ", "ǅ", "ﬁ", "漢字", "🙂", "é", " ",
        "\n", "\n\n", "\r\n", "\t", "\u{a0}", "\u{2028}", "#", "## ", "* ", "```", "---", "===",
        "<", ">", "</p>", "<script>", "<h1>", "&", "&amp;", "&#x142;", "\"", "„", "”", "-", "\0",
        "½",
    ];
    let mut state = 0x2545_F491_4F6C_DD1D_u64;
    let mut below = |most: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % most as u64) as usize
    };
    for _ in 0..4_000 {
        let text: String = (0..below(120)).map(|_| ODD[below(ODD.len())]).collect();
        let asked: String = (0..below(12)).map(|_| ODD[below(ODD.len())]).collect();
        let question = Question::of(&asked);
        let mut words = Words::default();
        words.read(&text, &question);
        let marks = question.marks(&words);
        let flat = |text: &str| text.replace(|c: char| c.is_whitespace() || c == '#', "");
        for shown in [
            excerpt::whole(&text, &marks),
            excerpt::around(&text, &marks, &question),
            excerpt::opening(&text),
        ] {
            assert!(
                flat(&text).contains(&flat(&plain(&shown))),
                "{text:?} {asked:?}"
            );
            assert!(shown.iter().all(|part| !part.text.is_empty()));
        }
        for kind in [
            Kind::Markdown,
            Kind::Org,
            Kind::Rst,
            Kind::Plain,
            Kind::Other,
        ] {
            cut::tests::whole(&text, &cut::tests::pieces(&text, kind));
        }
        let page = html::text(&text, &|| Ok(())).expect("nobody stops it");
        cut::tests::pieces(&page, Kind::Html);
        let bytes: Vec<u8> = (0..below(40)).map(|_| below(256) as u8).collect();
        Read::of(bytes);
    }
}

#[test]
fn bytes_are_text_when_most_of_them_are() {
    let text = |bytes: &[u8]| match Read::of(bytes.to_vec()) {
        Read::Text { text, .. } => Some(text),
        _ => None,
    };
    assert_eq!(text("Łódź".as_bytes()).as_deref(), Some("Łódź"));
    assert_eq!(text(b"\xEF\xBB\xBF# Tytul").as_deref(), Some("# Tytul"));
    // Windows-1250: the letters it writes otherwise are lost, no more.
    let old = b"Umowa najmu lokalu w \xA3odzi przy ulicy Piotrkowskiej";
    assert_eq!(
        text(old).as_deref(),
        Some("Umowa najmu lokalu w \u{fffd}odzi przy ulicy Piotrkowskiej")
    );
    assert_eq!(
        text(&[0x89, b'P', b'N', b'G', 0xFF, 0xD8, 0xC1, 0xF5]),
        None
    );
    assert_eq!(text(b"text\0text"), None);
    assert_eq!(text(b"").as_deref(), Some(""));
}

#[cfg(unix)]
#[test]
fn the_file_is_its_owner_s_alone() {
    use std::os::unix::fs::PermissionsExt;
    let world = drive();
    let asked = world.built(None);
    for suffix in ["", "-wal", "-shm"] {
        let mut file = world.index_file().into_os_string();
        file.push(suffix);
        let mode = std::fs::metadata(&file)
            .expect("a file")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{suffix}");
    }
    drop(asked);
}
