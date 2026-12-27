use super::*;
use crate::authors::{author, Person};

/// One keeper over one disk: its turns, its texts, and pages that speak to it. As
/// [`with`] does it, and without its statics, so that several can come after each other.
struct Run {
    turns: Turns,
    kept: Kept,
    dir: PathBuf,
}

const ANA: &str = "ana";
const BO: &str = "bo";

fn who(name: &str, credential: u32) -> Who {
    Who::Person(Person {
        author: author("https://hq.example", name),
        credential: credential.to_string(),
    })
}

fn text(id: &str, version: u32, words: &str) -> KeptTextVm {
    KeptTextVm {
        id: id.to_owned(),
        version,
        domain: "alpha".to_owned(),
        entry_id: format!("e-{id}"),
        node_id: format!("n-{id}"),
        name: format!("{id}.md"),
        text: words.to_owned(),
        base_text: "before".to_owned(),
        at: 0,
    }
}

fn end(id: &str, version: u32) -> TextEndVm {
    TextEndVm {
        id: id.to_owned(),
        version,
    }
}

impl Run {
    fn starts(dir: &Path) -> Self {
        let mut kept = Kept::default();
        let remembered = kept
            .own(dir)
            .ok()
            .and_then(|_| authors::remembered(&dir.join(FOLDER)));
        Self {
            turns: Turns::begin(remembered),
            kept,
            dir: dir.to_owned(),
        }
    }

    /// One in which `name` works, as ever.
    fn of(dir: &Path, name: &str) -> Self {
        let mut run = Self::starts(dir);
        run.works(who(name, 1));
        run
    }

    fn works(&mut self, who: Who) {
        if self.turns.works_here(who.clone()) != Change::Nothing {
            if self.kept.own(&self.dir).is_ok() {
                authors::remember(&self.dir.join(FOLDER), &who).expect("remembered");
            }
            self.kept.follow(&self.turns);
            let _ = self.kept.look(&self.dir);
        }
    }

    fn turn(&self) -> Turn {
        self.turns.now()
    }

    fn says(
        &mut self,
        page: Page,
        turn: Turn,
        texts: Vec<KeptTextVm>,
        ended: Vec<TextEndVm>,
    ) -> Result<std::io::Result<()>, NeverGiven> {
        self.says_loose(page, turn, texts, ended, &[])
            .map(|(_, taken)| taken)
    }

    fn says_loose(
        &mut self,
        page: Page,
        turn: Turn,
        texts: Vec<KeptTextVm>,
        ended: Vec<TextEndVm>,
        loose: &[String],
    ) -> Result<(bool, std::io::Result<()>), NeverGiven> {
        let report = self.says_detailed(page, turn, texts, ended, loose)?;
        let err = report.write.first_error().map_or(Ok(()), Err);
        Ok((report.offered_changed, err))
    }

    fn says_detailed(
        &mut self,
        page: Page,
        turn: Turn,
        texts: Vec<KeptTextVm>,
        ended: Vec<TextEndVm>,
        loose: &[String],
    ) -> Result<TakeReport, NeverGiven> {
        self.kept.follow(&self.turns);
        let proof = self.turns.proof_of(turn)?.clone();
        Ok(self
            .kept
            .take(&self.dir, (page, true), (turn, &proof), texts, ended, loose))
    }

    fn types(&mut self, page: Page, one: KeptTextVm) {
        let turn = self.turn();
        self.says(page, turn, vec![one], vec![])
            .expect("given")
            .expect("on the disk");
    }

    fn ends(&mut self, page: Page, one: TextEndVm) {
        let turn = self.turn();
        self.says(page, turn, vec![], vec![one])
            .expect("given")
            .expect("on the disk");
    }

    fn offers(&mut self, page: Page) -> Vec<KeptTextVm> {
        self.kept.follow(&self.turns);
        self.kept.look(&self.dir).0.expect("read");
        if self.turns.is_known() {
            self.kept.offered(page, self.turns.author())
        } else {
            Vec::new()
        }
    }

    fn claims(&mut self, page: Page, turn: Turn, id: &str, version: u32) -> Option<ClaimedTextVm> {
        self.kept.follow(&self.turns);
        let _ = self.kept.read(&self.dir);
        if turn != self.turns.now() || !self.turns.is_known() {
            return None;
        }
        let key = self.kept.key((page, turn), self.turns.author(), id);
        self.kept.claim(page, key, version)
    }

    fn refuses(&mut self, page: Page, turn: Turn, id: &str, version: u32) {
        self.kept.follow(&self.turns);
        if turn != self.turns.now() || !self.turns.is_known() {
            return;
        }
        let _ = self.kept.read(&self.dir);
        let key = self.kept.key((page, turn), self.turns.author(), id);
        self.kept.refuse(page, key, version);
        let _ = self.kept.write(&self.dir);
    }

    fn asked(&mut self) -> Vec<Asked> {
        self.kept.follow(&self.turns);
        self.kept.unsaved(self.turns.author())
    }

    fn discards(&mut self, asked: Vec<Asked>) {
        self.kept.follow(&self.turns);
        for one in asked {
            self.kept.end((0, UNKNOWN), one.key, one.version);
        }
        self.kept.write(&self.dir).expect("on the disk");
    }
}

/// Every text on the disk: whose, and its words. Read-only inspection that does not take
/// the folder lock or delete `.tmp` files while a `Run` holds the folder.
fn on_disk(dir: &Path) -> Vec<(Option<Author>, String)> {
    let folder = dir.join(FOLDER);
    let Ok(entries) = std::fs::read_dir(&folder) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries {
        let path = entry.expect("entry").path();
        if path.extension().and_then(|e| e.to_str()) != Some(TEXT) {
            continue;
        }
        let bytes = std::fs::read(&path).expect("read");
        let stored: Stored = serde_json::from_slice(&bytes).expect("stored");
        found.push(((stored.owner, stored.text.id), stored.text.text));
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
        .into_iter()
        .map(|((owner, _), words)| (owner, words))
        .collect()
}

fn words_on_disk(dir: &Path) -> Vec<String> {
    let mut words: Vec<_> = on_disk(dir).into_iter().map(|(_, words)| words).collect();
    words.sort();
    words
}

fn by(name: &str) -> Option<Author> {
    Some(author("https://hq.example", name))
}

fn place() -> (tempfile::TempDir, PathBuf) {
    let home = tempfile::tempdir().expect("a data directory");
    let dir = home.path().to_owned();
    (home, dir)
}

/// The file of `id`, whoever's it is.
fn file(dir: &Path, id: &str) -> PathBuf {
    let end = format!("-{id}.json");
    std::fs::read_dir(dir.join(FOLDER))
        .expect("folder")
        .flatten()
        .map(|one| one.path())
        .find(|path| path.to_string_lossy().ends_with(&end))
        .expect("its file")
}

#[test]
fn a_text_is_on_the_disk_as_it_is_told_and_goes_when_it_was_saved() {
    let (_home, dir) = place();
    let mut run = Run::of(&dir, ANA);
    run.types(1, text("a", 1, "one"));
    run.types(1, text("b", 1, "two"));
    assert_eq!(words_on_disk(&dir), ["one", "two"]);
    run.ends(1, end("a", 1));
    assert_eq!(words_on_disk(&dir), ["two"]);
    assert_eq!(run.kept.waiting(run.turns.author()), 0, "written on now");
    run.ends(1, end("b", 1));
    assert_eq!(words_on_disk(&dir), [""; 0]);
}

/// Three texts of one name: one waits since an earlier run, two are typed in now. A person
/// who quits without them gives up what they were asked about, all of it and as it was
/// then: not the one that waits, and not what was typed since.
#[test]
fn two_files_of_one_name_are_given_up_each_by_itself() {
    let (_home, dir) = place();
    let plan = |id: &str, version: u32, words: &str| KeptTextVm {
        name: "plan.md".to_owned(),
        ..text(id, version, words)
    };
    Run::of(&dir, ANA).types(9, plan("w", 1, "waits"));
    let mut run = Run::of(&dir, ANA);
    run.offers(1);
    run.types(1, plan("a", 1, "one"));
    run.types(2, plan("d", 1, "two"));
    // As `quitting.rs` has it: what was asked is what goes, and nobody chooses among it.
    let asked = run.asked();
    assert_eq!(asked.len(), 2);
    run.types(2, plan("d", 2, "two and more"));
    run.discards(asked);
    assert_eq!(words_on_disk(&dir), ["two and more", "waits"]);
    let asked = run.asked();
    run.discards(asked);
    assert_eq!(words_on_disk(&dir), ["waits"]);
}

/// Whoever types in one text writes that one, and not the nine beside it.
#[test]
fn a_text_that_is_typed_in_is_written_alone() {
    let (_home, dir) = place();
    let mut run = Run::of(&dir, ANA);
    for n in 0..10 {
        run.types(1, text(&format!("t{n}"), 1, "words"));
    }
    let written = |n: i32| {
        let of = std::fs::metadata(file(&dir, &format!("t{n}"))).expect("there");
        of.modified().expect("a time")
    };
    let before: Vec<_> = (0..10).map(written).collect();
    std::thread::sleep(std::time::Duration::from_millis(20));
    run.types(1, text("t3", 2, "more words"));
    for (n, before) in (0..10).zip(before) {
        assert_eq!(written(n) != before, n == 3, "t{n}");
    }
}

/// A types before anybody is named, and Bo is. Hers is unknown from then on: he is not
/// shown it, now or after a restart, and gets it by no word of his page.
#[test]
fn what_was_typed_before_anybody_was_named_is_not_the_first_ones() {
    let (_home, dir) = place();
    let mut run = Run::starts(&dir);
    let early = run.turn();
    run.types(1, text("a", 1, "ana typed early"));
    run.works(who(BO, 1));
    assert_eq!(run.offers(1), []);
    // The page's last words of that turn are nobody's too.
    run.says(1, early, vec![text("a", 2, "ana's last")], vec![])
        .expect("given")
        .expect("on the disk");
    run.types(1, text("a", 3, "bo's own, under the very same id"));
    run.ends(1, end("a", 9));
    assert_eq!(on_disk(&dir), [(None, "ana's last".to_owned())]);
    assert_eq!(run.claims(1, run.turn(), "a", 2), None);
    drop(run);

    let mut run = Run::of(&dir, BO);
    assert_eq!(run.offers(1), []);
    assert_eq!(run.asked(), []);
    // It is there for whoever sits here while nobody is signed in.
    run.works(Who::Nobody);
    assert_eq!(run.offers(1), [text("a", 2, "ana's last")]);
    assert_eq!(on_disk(&dir), [(None, "ana's last".to_owned())]);
}

/// The same, and it was Ana whom this disk remembered: nobody can have come between, and
/// her texts are hers without a word of the page.
#[test]
fn what_the_remembered_person_typed_early_is_theirs() {
    let (_home, dir) = place();
    drop(Run::of(&dir, ANA));
    let mut run = Run::starts(&dir);
    let turn = run.turn();
    run.types(1, text("a", 1, "typed early"));
    assert_eq!(run.offers(2), [], "not known yet whose it is");
    run.works(who(ANA, 1));
    assert_eq!(run.turn(), turn, "her editor goes on");
    run.types(1, text("a", 2, "typed early, and on"));
    assert_eq!(on_disk(&dir), [(by(ANA), "typed early, and on".to_owned())]);
    assert_eq!(run.asked().len(), 1);
    drop(run);
    // By a credential that is new there was a sign-in, and that is no proof.
    let mut run = Run::starts(&dir);
    run.types(1, text("b", 1, "somebody's"));
    run.works(who(ANA, 2));
    assert_eq!(on_disk(&dir)[0], (None, "somebody's".to_owned()));
    assert_eq!(run.offers(1), [text("a", 2, "typed early, and on")]);
}

/// She types, is known a while later, and says nothing more. Wherever keeper is killed from
/// then on, nobody else is shown it: the disk says whose it is without another word.
#[test]
fn a_name_is_on_the_disk_without_another_word() {
    let (_home, dir) = place();
    drop(Run::of(&dir, ANA));
    let mut run = Run::starts(&dir);
    run.types(1, text("a", 1, "typed early"));
    let nobodys = file(&dir, "a");
    let as_it_was = std::fs::read(&nobodys).expect("nobody's file");
    run.works(who(ANA, 1));
    assert_eq!(on_disk(&dir), [(by(ANA), "typed early".to_owned())]);
    drop(run);
    let hers = file(&dir, "a");

    let mut others = Vec::new();
    // Killed after both steps, and between them; and the same where hers does not read.
    for (between, reads) in [(false, true), (true, true), (true, false)] {
        for other in [who(BO, 1), Who::Nobody] {
            if between {
                std::fs::write(&nobodys, &as_it_was).expect("nobody's is there still");
            }
            let away = dir.join("away");
            if !reads {
                std::fs::rename(&hers, &away).expect("away");
                std::fs::create_dir(&hers).expect("in its place");
            }
            let mut run = Run::starts(&dir);
            run.works(other);
            run.kept.follow(&run.turns);
            let _ = run.kept.look(&dir);
            others.extend(run.kept.offered(1, run.turns.author()));
            assert_eq!(run.kept.of(None).count(), 0, "and nobody is told of it");
            if !reads {
                assert!(nobodys.exists(), "not gone while hers is not read");
                std::fs::remove_dir(&hers).expect("out of the way");
                std::fs::rename(&away, &hers).expect("back");
            }
        }
        if between {
            std::fs::write(&nobodys, &as_it_was).expect("nobody's is there still");
        }
        assert_eq!(Run::of(&dir, ANA).offers(1), [text("a", 1, "typed early")]);
        assert_eq!(on_disk(&dir), [(by(ANA), "typed early".to_owned())]);
    }
    assert_eq!(others, []);
}

/// Under one id the disk has two texts of one version with other words. Nobody can say which
/// is the later one: she is offered both, and nobody else either.
#[test]
fn two_states_that_do_not_follow_are_both_the_authors() {
    let (_home, dir) = place();
    Run::of(&dir, ANA).types(1, text("a", 2, "hers"));
    let mut run = Run::starts(&dir);
    run.types(1, text("a", 2, "typed early"));
    drop(run);
    assert_eq!(Run::of(&dir, BO).offers(1), []);
    let both = |run: &mut Run| {
        let mut words: Vec<_> = run.offers(1).into_iter().map(|one| one.text).collect();
        words.sort();
        words
    };
    assert_eq!(both(&mut Run::of(&dir, ANA)), ["hers", "typed early"]);
    let hers = |words: &str| (by(ANA), words.to_owned());
    let mut disk = on_disk(&dir);
    disk.sort();
    assert_eq!(disk, [hers("hers"), hers("typed early")]);
    assert_eq!(both(&mut Run::of(&dir, ANA)), ["hers", "typed early"]);
}

/// The disk is full as she is named: her text is hers here, nobody's file stays until her
/// own is there, and the next page that looks writes it.
#[test]
fn a_name_that_the_disk_did_not_take_is_tried_again() {
    let (home, _) = place();
    let dir = home.path().join("data");
    std::fs::create_dir(&dir).expect("data");
    drop(Run::of(&dir, ANA));
    let mut run = Run::starts(&dir);
    run.types(1, text("a", 1, "typed early"));
    let folder = dir.join(FOLDER);
    // Her own file cannot be put there: a folder stands in its place.
    let hers = folder.join(format!("{}-a.json", authors::tag(by(ANA).as_deref())));
    std::fs::create_dir(&hers).expect("in its place");
    run.works(who(ANA, 1));
    assert_eq!(run.asked().len(), 1, "hers here");
    assert!(folder.join("unknown-a.json").exists());
    std::fs::remove_dir(&hers).expect("out of the way");
    run.offers(2);
    assert_eq!(on_disk(&dir), [(by(ANA), "typed early".to_owned())]);
}

/// Ana's text is in an editor as Bo signs in. To him it is not there, also when he quits,
/// and what Ana was asked he does not answer for himself.
#[test]
fn another_person_neither_sees_nor_deletes_a_text() {
    let (_home, dir) = place();
    let mut run = Run::of(&dir, ANA);
    let hers = run.turn();
    run.types(1, text("a", 1, "ana's"));
    let asked = run.asked();
    assert_eq!(asked.len(), 1);

    run.works(who(BO, 1));
    assert_eq!((run.asked(), run.offers(1)), (vec![], vec![]));
    assert_eq!(run.kept.waiting(run.turns.author()), 0);
    assert_eq!(run.claims(1, run.turn(), "a", 1), None);
    assert_eq!(run.claims(1, hers, "a", 1), None, "her turn is over");
    run.ends(1, end("a", 1));
    run.types(1, text("a", 9, "bo's"));
    // Her editor says its last word late: it is hers, and in no window of his.
    run.says(1, hers, vec![text("a", 2, "ana's last")], vec![])
        .expect("given")
        .expect("on the disk");
    let his = run.asked();
    assert_eq!(his.len(), 1);
    // What she was asked before is not what she typed since.
    run.discards(asked);
    run.discards(his);
    assert_eq!(on_disk(&dir), [(by(ANA), "ana's last".to_owned())]);

    run.works(who(ANA, 1));
    assert_eq!(run.offers(1), [text("a", 2, "ana's last")]);
}

/// Two windows accept one text at the same moment: one has it. Were two editors to write
/// under one id all the same, both keep their words.
#[test]
fn two_windows_never_lose_each_others_words() {
    let (_home, dir) = place();
    Run::of(&dir, ANA).types(9, text("a", 3, "kept"));
    let mut run = Run::of(&dir, ANA);
    let turn = run.turn();
    assert_eq!(run.claims(1, turn, "a", 2), None, "not as it was offered");
    let kept = Some(text("a", 3, "kept"));
    assert_eq!(run.claims(1, turn, "a", 3).map(|c| c.text), kept);
    assert_eq!(run.claims(2, turn, "a", 3), None, "the first one has it");
    // The first one never heard its answer: it is still offered it, and asks again.
    assert_eq!((run.offers(1).len(), run.offers(2).len()), (1, 0));
    assert_eq!(run.claims(1, turn, "a", 3).map(|c| c.text), kept);

    run.types(1, text("a", 4, "kept, and the first one's words"));
    run.types(2, text("a", 4, "kept, and the second one's words"));
    let both = [
        "kept, and the first one's words",
        "kept, and the second one's words",
    ];
    assert_eq!(words_on_disk(&dir), both);
    // One of them is saved, and then the power goes.
    run.ends(2, end("a", 4));
    assert_eq!(words_on_disk(&dir), [both[0]]);
}

/// What a page holds goes with that page and no other: a word that comes late from an
/// earlier page of the same window takes nothing from the one that is there now.
#[test]
fn a_page_lets_go_of_its_own_alone() {
    let (_home, dir) = place();
    Run::of(&dir, ANA).types(9, text("a", 1, "kept"));
    let mut run = Run::of(&dir, ANA);
    let turn = run.turn();
    let c1 = run.claims(1, turn, "a", 1).expect("offered");
    run.kept.let_go(1);
    let c2 = run.claims(2, turn, "a", 1).expect("free again");
    let key = (by(ANA), "a".to_owned());
    assert!(!run.kept.unclaim(1, &key, c1.claim_token));
    run.kept.let_go(1);
    assert_eq!(run.claims(3, turn, "a", 1), None, "the second page has it");
    assert!(run.kept.unclaim(2, &key, c2.claim_token));
    assert!(run.claims(3, turn, "a", 1).is_some());
}

#[test]
fn a_turn_that_was_never_given_is_refused() {
    let (_home, dir) = place();
    let mut run = Run::of(&dir, ANA);
    let refused = run.says(1, 77, vec![text("a", 1, "one")], vec![]);
    assert!(matches!(refused, Err(NeverGiven)));
    assert_eq!(on_disk(&dir), []);
}

#[test]
fn a_write_that_fails_is_said_and_costs_nothing_that_was_kept() {
    let (home, _) = place();
    let dir = home.path().join("data");
    std::fs::create_dir(&dir).expect("data");
    let mut run = Run::of(&dir, ANA);
    let turn = run.turn();
    run.types(1, text("a", 1, "one"));
    // Nothing can be written there for a while.
    let away = home.path().join("away");
    std::fs::rename(&dir, &away).expect("away");
    let refused = run.says(1, turn, vec![text("a", 2, "one, and more")], vec![]);
    assert!(refused.expect("given").is_err(), "the page is told");
    assert_eq!(words_on_disk(&away), ["one"], "the older text stands");
    assert_eq!(run.asked()[0].version, 2);
    std::fs::rename(&away, &dir).expect("back");
    // The next word of the page, whatever it says, brings the rest.
    let taken = run.says(1, turn, vec![], vec![]);
    taken.expect("given").expect("taken");
    assert_eq!(words_on_disk(&dir), ["one, and more"]);
}

/// One text cannot be written, for as long as it takes. What was saved goes all the same: a
/// kill brings nothing back that has nothing to do with it.
#[test]
fn a_write_that_fails_holds_up_no_deletion() {
    let (_home, dir) = place();
    let mut run = Run::of(&dir, ANA);
    run.types(1, text("saved", 1, "one"));
    run.types(1, text("stuck", 1, "two"));
    let stuck = file(&dir, "stuck");
    std::fs::remove_file(&stuck).expect("out of the way");
    std::fs::create_dir(&stuck).expect("in its place");
    let turn = run.turn();
    let more = vec![text("stuck", 2, "two, and more")];
    let taken = run.says(1, turn, more, vec![end("saved", 1)]);
    assert!(taken.expect("given").is_err(), "the page is told");
    std::fs::remove_dir(&stuck).expect("away");
    assert_eq!(on_disk(&dir), []);
}

/// A text that no editor holds any more only waits: a quit asks about none such, and takes
/// none with it. One that is written on again is in an editor again.
#[test]
fn a_text_in_no_editor_is_no_quits() {
    let (_home, dir) = place();
    let mut run = Run::of(&dir, ANA);
    run.types(1, text("a", 1, "of a note that was closed"));
    let turn = run.turn();
    assert_eq!(run.asked().len(), 1);
    let author = run.turns.author().cloned();
    run.kept
        .loosen((1, turn), author.as_ref(), &["a".to_owned()]);
    assert_eq!(run.asked(), []);
    assert_eq!(run.kept.waiting(author.as_ref()), 1);
    run.types(1, text("a", 2, "and on"));
    assert_eq!(run.asked().len(), 1);
}

/// The first read fails. What is typed meanwhile is kept, and what could not be read is
/// neither written over nor deleted, and is offered once it can be.
#[test]
fn a_read_that_fails_costs_neither_the_old_text_nor_the_new_one() {
    let (_home, dir) = place();
    let mut run = Run::of(&dir, ANA);
    run.types(1, text("old", 1, "kept before"));
    run.types(1, text("fine", 1, "reads"));
    drop(run);
    // A folder in the file's place cannot be read as one, whoever asks.
    let (there, away) = (file(&dir, "old"), dir.join("away"));
    std::fs::rename(&there, &away).expect("away");
    std::fs::create_dir(&there).expect("in its place");

    let mut run = Run::of(&dir, ANA);
    assert!(run.kept.read(&dir).is_err(), "the person is told");
    assert_eq!(run.kept.offered(1, run.turns.author()).len(), 1);
    run.types(1, text("new", 1, "typed now"));
    run.ends(1, end("old", 1));
    assert!(there.is_dir(), "nobody touched it");
    assert_eq!(run.asked().len(), 1, "a quit asks about the new one");
    drop(run);

    std::fs::remove_dir(&there).expect("out of the way");
    std::fs::rename(&away, &there).expect("back");
    assert_eq!(Run::of(&dir, ANA).offers(1).len(), 3);
}

/// A write that was cut off is no text. What does not read, or says another author or id
/// than its name does, is set aside with its bytes.
#[test]
fn what_is_no_text_is_set_aside() {
    let (_home, dir) = place();
    let mut run = Run::of(&dir, ANA);
    for id in ["a", "b", "c"] {
        run.types(1, text(id, 1, id));
    }
    drop(run);
    let folder = dir.join(FOLDER);
    std::fs::write(folder.join("x.tmp"), "{\"te").expect("cut off");
    std::fs::write(file(&dir, "a"), "{\"text\":\"wor").expect("damaged");
    // Bo's name over Ana's text.
    let his = folder.join(format!("{}-b.json", authors::tag(by(BO).as_deref())));
    std::fs::rename(file(&dir, "b"), his).expect("renamed");
    assert_eq!(Run::of(&dir, BO).offers(1), []);
    assert_eq!(Run::of(&dir, ANA).offers(1), [text("c", 1, "c")]);
    let aside = std::fs::read_dir(&folder)
        .expect("folder")
        .flatten()
        .map(|one| std::fs::read_to_string(one.path()).expect("text"))
        .filter(|text| text.contains("wor") || text.contains("b.md"));
    assert_eq!(aside.count(), 2, "nothing is lost of either");
    assert!(!folder.join("x.tmp").exists());
}

/// What an earlier keeper left of whom it did not know (`unknown-<ULID>.json`).
#[test]
fn a_text_that_was_rescued_by_an_earlier_keeper_reads() {
    let (_home, dir) = place();
    make(&dir.join(FOLDER)).expect("folder");
    let rescued = serde_json::json!({
        "id": "01J", "version": 1, "owner": null, "domain": "alpha", "entryId": "e-01J",
        "nodeId": "n-01J", "name": "01J.md", "text": "words", "baseText": "before",
    });
    let at = dir.join(FOLDER).join("unknown-01J.json");
    std::fs::write(at, rescued.to_string()).expect("rescued");
    assert_eq!(Run::of(&dir, ANA).offers(1), []);
    let mut run = Run::starts(&dir);
    run.works(Who::Nobody);
    assert_eq!(run.offers(1), [text("01J", 1, "words")]);
}

#[test]
fn a_text_cannot_name_a_file_elsewhere() {
    for id in ["", "../a", "a/b", "a.b", "ą"] {
        let key = (None, id.to_owned());
        assert!(file_of(Path::new("f"), &key).is_err(), "{id}");
    }
}

#[cfg(unix)]
#[test]
fn it_is_for_this_user_alone_and_names_nobody() {
    use std::os::unix::fs::PermissionsExt as _;
    let (_home, dir) = place();
    Run::of(&dir, ANA).types(1, text("a", 1, "one"));
    let mode = |path: &Path| {
        let of = std::fs::metadata(path).expect("there");
        of.permissions().mode() & 0o777
    };
    let one = file(&dir, "a");
    assert_eq!((mode(&dir.join(FOLDER)), mode(&one)), (0o700, 0o600));
    assert!(!one.to_string_lossy().contains(ANA));
}

/// Random lives of keeper, by a seed that is said where one fails: two windows, typing,
/// reports that come late, twice and out of their order, saves, discards, claims, people
/// who come and go, quits with and without a question taken back, and restarts.
///
/// Every text begins with its author's name. So the promise is short: whoever is shown,
/// asked about or handed a text finds their own name on it, on the disk no name stands
/// under another author, and no words are gone but by their own author's word.
#[test]
fn no_sequence_joins_two_people_or_loses_words() {
    let lives =
        std::env::var("KEEPER_TEST_LIVES").map_or(40, |many| many.parse().expect("a number"));
    for seed in 0..lives {
        life(seed);
    }
}

/// A page as the test plays it: what is in its editors, by turn.
#[derive(Clone, Default)]
struct Editors {
    number: Page,
    /// Those it gave, or claimed.
    ids: BTreeSet<String>,
    /// `(turn, id, version, words)`.
    open: Vec<(Turn, String, u32, String)>,
    /// Said, and not heard by Rust yet.
    late: Vec<(Turn, Vec<KeptTextVm>, Vec<TextEndVm>)>,
}

fn life(seed: u64) {
    let (_home, dir) = place();
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut roll = move |sides: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        usize::try_from(state >> 33).expect("small") % sides
    };
    // Who sits at the keyboard, and what keeper is told of them.
    let mut sits = if roll(2) == 0 { ANA } else { BO };
    let mut numbers = 0;
    let mut credential = 1;
    let mut run = Run::starts(&dir);
    let mut pages = vec![Editors::default(), Editors::default()];
    for page in &mut pages {
        numbers += 1;
        page.number = numbers;
    }
    // The newest words of each text that nobody ended, by its first words, which are its
    // own; and those that were heard by Rust, which have to be on the disk.
    let mut heard: BTreeMap<String, u32> = BTreeMap::new();
    let mut next = 0;
    let say = |run: &mut Run,
               page: Page,
               late: (Turn, Vec<KeptTextVm>, Vec<TextEndVm>),
               heard: &mut BTreeMap<String, u32>| {
        for one in &late.1 {
            let of = one.text.split('|').next().expect("its own").to_owned();
            let newest = heard.entry(of).or_default();
            if *newest != u32::MAX {
                *newest = one.version.max(*newest);
            }
        }
        run.says(page, late.0, late.1, late.2)
            .expect("given")
            .expect("on the disk");
    };
    for step in 0..60 {
        let at = roll(2);
        match roll(12) {
            // Typed on, or anew.
            0..=3 => {
                let turn = run.turn();
                let page = &mut pages[at];
                let mine: Vec<_> = (0..page.open.len())
                    .filter(|n| page.open[*n].0 == turn)
                    .collect();
                let one = if mine.is_empty() || roll(3) == 0 {
                    next += 1;
                    // A page never gives an id twice, and any other one may have given it.
                    // Of somebody unknown none is given twice at all: it is by its id
                    // that a text is known again once its author is.
                    let id = if run.turns.author().is_none() {
                        format!("u{next}")
                    } else {
                        let id = (0..)
                            .map(|n| format!("t{n}"))
                            .find(|id| page.ids.insert(id.clone()));
                        id.expect("one is free")
                    };
                    page.open.push((turn, id, 0, format!("{sits} {next}|")));
                    page.open.len() - 1
                } else {
                    mine[roll(mine.len())]
                };
                let (turn, id, version, words) = &mut page.open[one];
                *version += 1;
                words.push('.');
                let text = text(id, *version, words);
                let said = (*turn, vec![text], vec![]);
                page.late.push(said);
            }
            // Rust hears one of them, any of them, and perhaps twice.
            4..=6 => {
                if !pages[at].late.is_empty() {
                    let n = roll(pages[at].late.len());
                    let one = if roll(4) == 0 {
                        pages[at].late[n].clone()
                    } else {
                        pages[at].late.remove(n)
                    };
                    say(&mut run, pages[at].number, one, &mut heard);
                }
            }
            // Saved or discarded, by whoever wrote it.
            7 => {
                let turn = run.turn();
                let page = &mut pages[at];
                let own = page.open.iter().position(|one| one.0 == turn);
                if let Some(n) = own {
                    let (turn, id, version, words) = page.open.remove(n);
                    let of = words.split('|').next().expect("its own").to_owned();
                    let end = (turn, vec![], vec![end(&id, version)]);
                    // What this page still had to say of it is over as well.
                    page.late
                        .retain(|late| !late.1.iter().any(|one| one.text.starts_with(&of)));
                    heard.insert(of, u32::MAX);
                    say(&mut run, page.number, end, &mut heard);
                }
            }
            // Offered, and perhaps claimed.
            8 => {
                let (turn, number) = (run.turn(), pages[at].number);
                let offers = run.offers(number);
                let author = run.turns.author().cloned();
                for offer in &offers {
                    let known = author.is_none()
                        || by(offer.text.split(' ').next().expect("name")) == author;
                    assert!(
                        known,
                        "seed {seed}, step {step}: {author:?} is offered {}",
                        offer.text
                    );
                }
                let held = |offer: &KeptTextVm| {
                    pages[at]
                        .open
                        .iter()
                        .any(|one| one.0 == turn && one.1 == offer.id)
                };
                if let Some(offer) = offers.iter().find(|offer| !held(offer)).cloned() {
                    pages[at].ids.insert(offer.id.clone());
                    let claimed = run.claims(number, turn, &offer.id, offer.version);
                    // It is opened, or the answer was lost.
                    if let Some(claimed) = claimed.filter(|_| roll(3) > 0) {
                        let text = claimed.text;
                        let open = (turn, text.id, text.version, text.text);
                        pages[at].open.push(open);
                    }
                }
            }
            // Somebody comes or goes. The pages take down what was the last one's, and
            // what they had to say of it comes later, under its own turn.
            9 => {
                let before = run.turn();
                match roll(4) {
                    0 => run.works(Who::Nobody),
                    1 => {
                        // Whoever signs in is whoever sits here from now on.
                        sits = if sits == ANA { BO } else { ANA };
                        credential += 1;
                        run.works(who(sits, credential));
                    }
                    // Only the identity that was here before is named again.
                    _ => run.works(who(sits, credential)),
                }
                if run.turn() != before {
                    for page in &mut pages {
                        page.open.clear();
                    }
                }
            }
            // A quit: the question is answered, or taken back.
            10 => {
                let asked = run.asked();
                let author = run.turns.author().cloned();
                for one in &asked {
                    assert_eq!(one.key.0, author, "seed {seed}, step {step}");
                }
                if roll(2) == 0 {
                    let of = |one: &Asked| {
                        let words = &run.kept.texts[&one.key].text;
                        words.split('|').next().expect("its own").to_owned()
                    };
                    let gone: Vec<_> = asked.iter().map(of).collect();
                    for of in gone {
                        heard.insert(of, u32::MAX);
                    }
                    run.discards(asked);
                    restart(&mut run, &mut pages, &mut numbers, &dir);
                }
            }
            // A crash, or a page that is loaded anew.
            _ => {
                if roll(2) == 0 {
                    restart(&mut run, &mut pages, &mut numbers, &dir);
                } else {
                    numbers += 1;
                    run.kept.let_go(pages[at].number);
                    pages[at] = Editors {
                        number: numbers,
                        ..Editors::default()
                    };
                }
            }
        }
        // On the disk no name stands under another author.
        let disk = on_disk(&dir);
        for (author, words) in &disk {
            let name = by(words.split(' ').next().expect("name"));
            assert!(
                author.is_none() || *author == name,
                "seed {seed}, step {step}: {words} is {author:?}'s"
            );
        }
        for (of, version) in &heard {
            let there = disk.iter().any(|(_, words)| {
                words.split('|').next() == Some(of)
                    && words.matches('.').count() >= *version as usize
            });
            assert!(
                there || *version == u32::MAX,
                "seed {seed}, step {step}: {of} at {version} is gone: {disk:?}"
            );
        }
    }
}

/// Blocker 1: a text typed early while Ana is remembered is written with a provisional
/// ownership association on its very first write. If keeper is killed after recognition
/// before the named file is committed, or if the disk rejects the named file (ENOSPC),
/// nobody signed out and no other person is ever offered the unknown file — while Ana
/// herself still recovers it under the same credential.
#[test]
fn a_provisional_text_never_leaks_while_signed_out_before_rename() {
    let (_home, dir) = place();
    drop(Run::of(&dir, ANA));

    // Scenario A: kill right after recognition, before `named()` writes Ana's file.
    {
        let mut run = Run::starts(&dir);
        run.types(1, text("a", 1, "ana's early secret"));
        assert_eq!(run.turns.works_here(who(ANA, 1)), Change::Known);
        // Process dies here — `named()` never ran, only `unknown-a.json` is on disk.
    }
    assert!(dir.join(FOLDER).join("unknown-a.json").exists());

    // Signed out: never offered, never counted as waiting or unsaved.
    {
        let mut signed_out = Run::starts(&dir);
        signed_out.works(Who::Nobody);
        assert_eq!(signed_out.offers(1), []);
        assert_eq!(signed_out.asked(), []);
        assert_eq!(signed_out.kept.waiting(None), 0);
    }
    // Another person: never offered, and `strangers` (`of(None)`) is empty.
    {
        let mut bo = Run::of(&dir, BO);
        assert_eq!(bo.offers(1), []);
        assert_eq!(bo.kept.of(None).count(), 0);
    }
    // Ana herself (same credential): recognized and promoted to her own file.
    {
        let mut ana = Run::of(&dir, ANA);
        assert_eq!(ana.offers(1), [text("a", 1, "ana's early secret")]);
        assert_eq!(on_disk(&dir), [(by(ANA), "ana's early secret".to_owned())]);
    }

    // Scenario B: ENOSPC / blocked rename while writing Ana's named file.
    let (_home2, dir2) = place();
    drop(Run::of(&dir2, ANA));
    let hers = dir2
        .join(FOLDER)
        .join(format!("{}-b.json", authors::tag(by(ANA).as_deref())));
    {
        let mut run = Run::starts(&dir2);
        run.types(1, text("b", 1, "ana's blocked rename"));
        std::fs::create_dir(&hers).expect("block Ana's named file");
        run.works(who(ANA, 1));
        assert!(dir2.join(FOLDER).join("unknown-b.json").exists());
    }
    // After kill with the named file still blocked (or even once space returns before Ana returns),
    // signed-out must NOT see the provisional unknown copy.
    {
        let mut signed_out = Run::starts(&dir2);
        signed_out.works(Who::Nobody);
        signed_out.kept.follow(&signed_out.turns);
        let _ = signed_out.kept.look(&dir2);
        assert_eq!(signed_out.kept.offered(1, None), []);
        assert_eq!(signed_out.kept.of(None).count(), 0);
    }
    std::fs::remove_dir(&hers).expect("unblock");
    {
        let mut signed_out = Run::starts(&dir2);
        signed_out.works(Who::Nobody);
        assert_eq!(signed_out.offers(1), []);
    }
    // Ana returns and recovers it cleanly.
    {
        let mut ana = Run::of(&dir2, ANA);
        assert_eq!(ana.offers(1), [text("b", 1, "ana's blocked rename")]);
        assert_eq!(
            on_disk(&dir2),
            [(by(ANA), "ana's blocked rename".to_owned())]
        );
    }
}

/// Blocker 5: two stores on the same directory cannot both own `unsaved-files/`.
/// Store B (losing the exclusive lock) reads nothing, cleans no `.tmp` file, claims nothing,
/// writes nothing, and cannot unlink Store A's newer version.
#[test]
fn two_stores_on_one_folder_never_corrupt_or_unlink_each_others_files() {
    let (_home, dir) = place();
    Run::of(&dir, ANA).types(9, text("a", 1, "v1"));

    // Store A takes exclusive ownership, reads v1, claims it and writes v2.
    let mut a = Run::of(&dir, ANA);
    assert_eq!(a.offers(1), [text("a", 1, "v1")]);
    assert!(a.claims(1, a.turn(), "a", 1).is_some());
    a.types(1, text("a", 2, "v2 from A"));
    let in_flight = dir.join(FOLDER).join("inflight.tmp");
    std::fs::write(&in_flight, "partial write from A").expect("tmp");

    // Store B starts on the same directory while A is still alive.
    let mut b = Run::starts(&dir);
    b.works(who(ANA, 1));
    assert!(b.kept.read(&dir).is_err(), "B must not read without lock");
    assert!(
        in_flight.exists(),
        "B must not clean up A's .tmp file without lock"
    );
    assert_eq!(
        b.claims(1, b.turn(), "a", 1),
        None,
        "B must not claim A's text"
    );
    let b_take = b
        .says(1, b.turn(), vec![text("b", 1, "from B")], vec![end("a", 1)])
        .expect("turn exists");
    assert_eq!(
        b_take.expect_err("B must fail write").kind(),
        std::io::ErrorKind::ResourceBusy
    );
    // A's v2 and .tmp are still intact on disk.
    assert_eq!(on_disk(&dir), [(by(ANA), "v2 from A".to_owned())]);
    assert!(in_flight.exists());

    // Once A exits (releases lock), a new store takes ownership cleanly.
    drop(b);
    drop(a);
    let mut c = Run::of(&dir, ANA);
    assert_eq!(c.offers(1), [text("a", 2, "v2 from A")]);
    assert!(!in_flight.exists(), "owner cleans stale .tmp");
}

/// Blocker 4(b): retrying a failed report with a loose text does not repeatedly claim
/// that offered texts changed (which previously caused an unbounded Look loop on full disk).
#[test]
fn retrying_a_failed_report_with_a_loose_text_does_not_repeat_look() {
    let (_home, dir) = place();
    let mut run = Run::of(&dir, ANA);
    let turn = run.turn();
    // Block writing the file to simulate a full disk.
    let blocked = dir
        .join(FOLDER)
        .join(format!("{}-a.json", authors::tag(by(ANA).as_deref())));
    std::fs::create_dir(&blocked).expect("block");

    let (changed1, err1) = run
        .says_loose(
            1,
            turn,
            vec![text("a", 1, "loose words")],
            vec![],
            &["a".to_owned()],
        )
        .expect("turn");
    assert!(err1.is_err());
    assert!(changed1, "first arrival of loose text changes offers once");

    // Same report retried after disk error: nothing changed -> no second Look broadcast.
    let (changed2, err2) = run
        .says_loose(
            1,
            turn,
            vec![text("a", 1, "loose words")],
            vec![],
            &["a".to_owned()],
        )
        .expect("turn");
    assert!(err2.is_err());
    assert!(
        !changed2,
        "retrying the same loose text must not broadcast Look again"
    );

    std::fs::remove_dir(&blocked).expect("unblock");
    let (changed3, ok3) = run
        .says_loose(
            1,
            turn,
            vec![text("a", 1, "loose words")],
            vec![],
            &["a".to_owned()],
        )
        .expect("turn");
    assert!(ok3.is_ok());
    assert!(!changed3);
}

/// B1(a): a provisional text written while Ana is remembered survives kill/ENOSPC before
/// rename, stays hidden while signed out or while Bo is signed in, and is promoted and
/// recovered even after Ana signs out and signs back in with a fresh credential.
#[test]
fn a_provisional_text_recovers_after_sign_out_and_fresh_credential_sign_in() {
    let (_home, dir) = place();
    drop(Run::of(&dir, ANA));
    {
        let mut run = Run::starts(&dir);
        run.types(1, text("rot", 1, "ana's rotated secret"));
        assert_eq!(run.turns.works_here(who(ANA, 1)), Change::Known);
        // Killed before `named()` writes `<ana>-rot.json`.
    }
    assert!(dir.join(FOLDER).join("unknown-rot.json").exists());

    // Signed out (clears `last-here` too): still hidden.
    {
        let mut signed_out = Run::starts(&dir);
        signed_out.works(Who::Nobody);
        assert_eq!(signed_out.offers(1), []);
    }
    // Another person: hidden.
    {
        let mut bo = Run::of(&dir, BO);
        assert_eq!(bo.offers(1), []);
    }
    // Ana signs back in with a brand-new credential (cred 2, after `last-here` was replaced):
    // her stable author binding promotes and recovers the text!
    {
        let mut ana = Run::starts(&dir);
        ana.works(who(ANA, 2));
        assert_eq!(ana.offers(1), [text("rot", 1, "ana's rotated secret")]);
        assert_eq!(
            on_disk(&dir),
            [(by(ANA), "ana's rotated secret".to_owned())]
        );
    }
}

/// B1(b): a delayed report from an already-confirmed signed-out turn NEVER inherits the
/// startup remembered mark merely because the active turn has moved on.
#[test]
fn a_delayed_signed_out_report_never_inherits_startup_mark() {
    let (_home, dir) = place();
    // Startup remembers Ana.
    drop(Run::of(&dir, ANA));

    let mut run = Run::starts(&dir);
    let first_signed_out = run.turn();
    run.works(Who::Nobody);
    assert_eq!(run.turn(), first_signed_out);
    // Bo signs in, advancing the active turn past `first_signed_out`.
    run.works(who(BO, 1));
    assert_ne!(run.turn(), first_signed_out);
    // A delayed report from the confirmed signed-out first turn arrives now.
    run.says(
        1,
        first_signed_out,
        vec![text("late1", 1, "signed out first")],
        vec![],
    )
    .expect("given")
    .expect("on disk");

    // Also test a later signed-out turn followed by another sign-in.
    run.works(Who::Nobody);
    let later_signed_out = run.turn();
    run.works(who(BO, 2));
    run.says(
        1,
        later_signed_out,
        vec![text("late2", 1, "signed out later")],
        vec![],
    )
    .expect("given")
    .expect("on disk");
    drop(run);

    // Ana returning must NOT promote or claim either signed-out text.
    {
        let mut ana = Run::starts(&dir);
        ana.works(who(ANA, 1));
        assert_eq!(ana.offers(1), []);
    }
    // While signed out, BOTH delayed signed-out texts are offered normally.
    {
        let mut nobody = Run::starts(&dir);
        nobody.works(Who::Nobody);
        let mut words: Vec<_> = nobody.offers(1).into_iter().map(|t| t.text).collect();
        words.sort();
        assert_eq!(words, ["signed out first", "signed out later"]);
    }
}

/// B1(c): twin reconciliation requires persisted ownership evidence matching that exact
/// author. Bo's named id `x` beside Ana's provisional `x` (same version, different words)
/// stays completely separate — never assigned to Bo and never collapsed.
#[test]
fn twin_reconciliation_never_assigns_another_authors_provisional_text() {
    let (_home, dir) = place();
    Run::of(&dir, BO).types(1, text("x", 2, "bo's named words"));
    drop(Run::of(&dir, ANA));
    {
        let mut run = Run::starts(&dir);
        run.types(1, text("x", 2, "ana's early words"));
        // Dies before Ana's named file is written: both `<bo>-x.json` and provisional `unknown-x.json` exist.
    }
    // Also place an unowned unknown twin (no provisional mark) sharing Bo's id `y`.
    Run::of(&dir, BO).types(1, text("y", 2, "bo's y"));
    let unowned = serde_json::json!({
        "id": "y", "version": 2, "owner": null, "domain": "alpha", "entryId": "e-y",
        "nodeId": "n-y", "name": "y.md", "text": "nobody's y", "baseText": "before",
    });
    std::fs::write(dir.join(FOLDER).join("unknown-y.json"), unowned.to_string()).expect("written");

    // Bo sees ONLY Bo's own texts; Ana's provisional `x` and nobody's `y` stay separate!
    {
        let mut bo = Run::of(&dir, BO);
        let mut bo_words: Vec<_> = bo.offers(1).into_iter().map(|t| t.text).collect();
        bo_words.sort();
        assert_eq!(bo_words, ["bo's named words", "bo's y"]);
    }
    // Signed-out sees nobody's `y` and NEVER Ana's provisional `x`.
    {
        let mut nobody = Run::starts(&dir);
        nobody.works(Who::Nobody);
        assert_eq!(nobody.offers(1), [text("y", 2, "nobody's y")]);
    }
    // Ana (even with a fresh credential) recovers her `x` without disturbing Bo's `x`.
    {
        let mut ana = Run::starts(&dir);
        ana.works(who(ANA, 2));
        assert_eq!(ana.offers(1), [text("x", 2, "ana's early words")]);
    }
    // Bo still has his `x` and `y` intact on disk.
    let mut disk = on_disk(&dir);
    disk.sort();
    assert_eq!(
        disk,
        [
            (None, "nobody's y".to_owned()),
            (by(ANA), "ana's early words".to_owned()),
            (by(BO), "bo's named words".to_owned()),
            (by(BO), "bo's y".to_owned()),
        ]
    );
}

/// B1(d): `claim` and `refuse` enforce the provisional visibility predicate so a signed-out
/// window can neither claim nor delete a hidden provisional text.
#[test]
fn claim_and_refuse_reject_hidden_provisional_texts() {
    let (_home, dir) = place();
    drop(Run::of(&dir, ANA));
    {
        let mut run = Run::starts(&dir);
        run.types(1, text("sec", 1, "ana's provisional"));
        assert_eq!(run.turns.works_here(who(ANA, 1)), Change::Known);
        // Killed before rename.
    }

    {
        let mut nobody = Run::starts(&dir);
        nobody.works(Who::Nobody);
        let turn = nobody.turn();
        assert_eq!(nobody.offers(1), []);
        assert_eq!(
            nobody.claims(1, turn, "sec", 1),
            None,
            "signed-out claim must reject hidden provisional text"
        );
        nobody.refuses(1, turn, "sec", 1);
        assert!(
            dir.join(FOLDER).join("unknown-sec.json").exists(),
            "signed-out refuse must not delete hidden provisional text"
        );
    }
    // Ana still recovers her intact text.
    let mut ana = Run::starts(&dir);
    ana.works(who(ANA, 2));
    assert_eq!(ana.offers(1), [text("sec", 1, "ana's provisional")]);
}

/// B3: `unclaim` requires the exact acquisition token returned by `claim`. A stale reply's
/// token (or token 0) can never release a newer claim or an active editor hold.
#[test]
fn a_stale_claim_token_cannot_release_an_active_claim() {
    let (_home, dir) = place();
    Run::of(&dir, ANA).types(9, text("a", 1, "kept"));
    let mut run = Run::of(&dir, ANA);
    let turn = run.turn();
    let key = (by(ANA), "a".to_owned());

    let first = run.claims(1, turn, "a", 1).expect("first claim");
    let second = run.claims(1, turn, "a", 1).expect("second claim");
    assert_ne!(first.claim_token, 0);
    assert_ne!(first.claim_token, second.claim_token);

    // Stale token from the first claim cannot release the active second claim.
    assert!(!run.kept.unclaim(1, &key, first.claim_token));
    assert!(!run.kept.unclaim(1, &key, 0));
    assert_eq!(
        run.claims(2, turn, "a", 1),
        None,
        "page 1's active claim must still block page 2"
    );

    // Releasing with the current token frees it for page 2.
    assert!(run.kept.unclaim(1, &key, second.claim_token));
    let third = run
        .claims(2, turn, "a", 1)
        .expect("page 2 claims after exact unclaim");

    // Once page 2 types on the claimed text (`take`), its active editor hold cannot be
    // released by the earlier claim token either.
    run.types(2, text("a", 2, "kept and edited"));
    assert!(!run.kept.unclaim(2, &key, third.claim_token));
    assert_eq!(run.claims(3, turn, "a", 2), None);
}

/// Important #9: a symlinked `unsaved-files` recovery directory is rejected before reading,
/// locking, cleaning or writing anything inside its target.
#[cfg(unix)]
#[test]
fn a_symlinked_recovery_folder_is_rejected() {
    let (_home, dir) = place();
    let (_outside_home, outside) = place();
    std::os::unix::fs::symlink(&outside, dir.join(FOLDER)).expect("symlink");

    let mut run = Run::starts(&dir);
    run.works(who(ANA, 1));
    assert!(
        run.kept.own(&dir).is_err(),
        "own must reject symlinked recovery dir"
    );
    assert!(
        run.kept.read(&dir).is_err(),
        "read must reject symlinked recovery dir"
    );
    let write_res = run
        .says(1, run.turn(), vec![text("a", 1, "secret")], vec![])
        .expect("turn exists");
    assert!(
        write_res.is_err(),
        "take/write must reject symlinked recovery dir"
    );
    assert_eq!(
        std::fs::read_dir(&outside).expect("outside").count(),
        0,
        "nothing may be created inside the symlink target"
    );
}

/// Important #1 (B1): older credential-bound `provisional` records (`authors::mark(person)`)
/// still promote cleanly when that person signs in with that credential, and a legacy
/// single-line `last-here` file still keeps early writes private until confirmed.
#[test]
fn legacy_credential_bound_provisional_and_single_line_last_here_promote() {
    let (_home, dir) = place();
    let folder = dir.join(FOLDER);
    make(&folder).expect("folder");
    let ana_person = Person {
        author: author("https://hq.example", ANA),
        credential: "1".to_owned(),
    };
    let legacy_mark = authors::mark(&ana_person);
    // Write a legacy credential-bound provisional file directly on disk.
    let stored = serde_json::json!({
        "id": "leg",
        "version": 1,
        "owner": null,
        "provisional": legacy_mark,
        "domain": "alpha",
        "entryId": "e-leg",
        "nodeId": "n-leg",
        "name": "leg.md",
        "text": "legacy provisional words",
        "baseText": "before",
    });
    std::fs::write(folder.join("unknown-leg.json"), stored.to_string()).expect("written");

    // Signed out and Bo never see the legacy provisional record.
    {
        let mut nobody = Run::starts(&dir);
        nobody.works(Who::Nobody);
        assert_eq!(nobody.offers(1), []);
    }
    {
        let mut bo = Run::of(&dir, BO);
        assert_eq!(bo.offers(1), []);
    }
    // Ana with matching credential promotes and recovers it.
    {
        let mut ana = Run::of(&dir, ANA);
        assert_eq!(ana.offers(1), [text("leg", 1, "legacy provisional words")]);
        assert_eq!(
            on_disk(&dir),
            [(by(ANA), "legacy provisional words".to_owned())]
        );
    }

    // Legacy single-line `last-here` (credential mark only, no second line) still protects early typing.
    let (_home2, dir2) = place();
    let folder2 = dir2.join(FOLDER);
    make(&folder2).expect("folder2");
    std::fs::write(folder2.join("last-here"), &legacy_mark).expect("single line");
    {
        let mut run = Run::starts(&dir2);
        run.types(1, text("early", 1, "typed under single-line last-here"));
        // Killed before confirmation.
    }
    {
        let mut nobody = Run::starts(&dir2);
        nobody.works(Who::Nobody);
        assert_eq!(nobody.offers(1), []);
    }
    {
        let mut ana = Run::of(&dir2, ANA);
        assert_eq!(
            ana.offers(1),
            [text("early", 1, "typed under single-line last-here")]
        );
    }
}

/// Important #2 (B1): a corrupted or crafted `provisional` value containing multibyte UTF-8
/// where byte 16 falls mid-character must never panic when checking unread twins.
#[test]
fn multibyte_utf8_provisional_mark_never_panics() {
    let (_home, dir) = place();
    let folder = dir.join(FOLDER);
    make(&folder).expect("folder");
    // 1 ASCII byte + 20 two-byte UTF-8 chars (`ą` = 0xC4 0x85) -> byte index 16 is mid-char!
    let multibyte = format!("a{}", "ą".repeat(20));
    assert!(!multibyte.is_char_boundary(16));
    let stored = serde_json::json!({
        "id": "uni",
        "version": 1,
        "owner": null,
        "provisional": multibyte,
        "domain": "alpha",
        "entryId": "e-uni",
        "nodeId": "n-uni",
        "name": "uni.md",
        "text": "unicode mark text",
        "baseText": "before",
    });
    std::fs::write(folder.join("unknown-uni.json"), stored.to_string()).expect("written");

    let mut nobody = Run::starts(&dir);
    nobody.works(Who::Nobody);
    // Must not panic and must stay hidden while signed out.
    assert_eq!(nobody.offers(1), []);
}

/// Important #6 (#9): swapping `unsaved-files` to a symlink AFTER the store cached its
/// folder lock is still rejected on subsequent `own`, write, delete (`remove`), and
/// `authors::remember` calls, leaving the symlink target untouched.
#[cfg(unix)]
#[test]
fn symlinked_folder_after_cached_lock_is_rejected_for_write_remove_and_remember() {
    let (_home, dir) = place();
    let (_outside_home, outside) = place();
    let mut run = Run::of(&dir, ANA);
    run.types(1, text("a", 1, "before swap"));
    // Place a decoy file in `outside` matching `<ana>-a.json` to prove `remove` won't unlink it.
    let decoy = outside.join(format!("{}-a.json", authors::tag(by(ANA).as_deref())));
    std::fs::write(&decoy, "do not delete").expect("decoy");

    // Move the real folder aside and replace `dir/unsaved-files` with a symlink to `outside`
    // while `run.kept.lock` is still cached in memory!
    let backup = dir.join("backup-real");
    std::fs::rename(dir.join(FOLDER), &backup).expect("move aside");
    std::os::unix::fs::symlink(&outside, dir.join(FOLDER)).expect("swap symlink");

    // Cached lock re-check MUST fail `own`, writes, deletes, and `authors::remember`.
    assert!(
        run.kept.own(&dir).is_err(),
        "cached lock must re-check real dir"
    );
    let write_res = run
        .says(1, run.turn(), vec![text("a", 2, "after swap")], vec![])
        .expect("turn");
    assert!(write_res.is_err(), "write after swap must fail");
    let del_res = run
        .says(1, run.turn(), vec![], vec![end("a", 2)])
        .expect("turn");
    assert!(del_res.is_err(), "delete after swap must fail");
    assert!(
        authors::remember(&dir.join(FOLDER), &who(ANA, 2)).is_err(),
        "authors::remember must reject symlinked folder"
    );
    assert!(
        decoy.exists(),
        "decoy file inside symlink target must not be deleted"
    );
    assert!(
        !outside.join("last-here").exists(),
        "last-here must not be written inside symlink target"
    );
    // Also verify `remove()` directly rejects a symlinked folder even when handed a lock.
    let lock_dir = place();
    let mut lock_kept = Kept::default();
    let lock = lock_kept.own(&lock_dir.1).expect("lock");
    assert!(
        remove(&dir.join(FOLDER), &(by(ANA), "a".to_owned()), lock).is_err(),
        "remove must reject symlinked folder"
    );
    assert!(decoy.exists());
}

/// E01-REQ-24: A partial write failure confirms every draft that succeeded and names
/// the exact failed draft(s) while keeping them in memory and retrying on the next save.
#[test]
fn partial_write_failure_confirms_good_drafts_and_names_failed_draft() {
    let (_home, dir) = place();
    let mut run = Run::of(&dir, ANA);
    let turn = run.turn();
    // Block writing `stuck.json` with a directory in its place while `ok.json` can write.
    let folder = dir.join(FOLDER);
    make(&folder).expect("folder");
    let blocked = folder.join(format!("{}-stuck.json", authors::tag(by(ANA).as_deref())));
    std::fs::create_dir(&blocked).expect("block stuck");

    let mut good = text("ok", 1, "saved cleanly");
    good.name = "Good Note.md".to_owned();
    let mut bad = text("stuck", 1, "still in memory");
    bad.name = "Unsaved Draft.md".to_owned();

    let report = run
        .says_detailed(1, turn, vec![good.clone(), bad.clone()], vec![], &[])
        .expect("turn exists");
    assert_eq!(report.write.confirmed_ids, vec!["ok".to_owned()]);
    assert_eq!(report.write.failed_writes.len(), 1);
    assert_eq!(report.write.failed_writes[0].id, "stuck");
    assert_eq!(report.write.failed_writes[0].name, "Unsaved Draft.md");
    // Good draft is on disk; failed draft stays in memory (`asked`) until retried.
    // Check `ok`'s file directly while `stuck.json` is still a directory obstacle.
    let ok_stored: Stored =
        serde_json::from_slice(&std::fs::read(file(&dir, "ok")).expect("ok file"))
            .expect("valid ok json");
    assert_eq!(ok_stored.text.text, "saved cleanly");
    assert!(blocked.is_dir());
    assert_eq!(run.asked().len(), 2);

    // Once space/target is clear, retrying confirms the previously failed draft.
    std::fs::remove_dir(&blocked).expect("unblock");
    let retry = run
        .says_detailed(1, turn, vec![good, bad], vec![], &[])
        .expect("turn exists");
    assert!(retry.write.failed_writes.is_empty());
    assert!(retry.write.confirmed_ids.contains(&"ok".to_owned()));
    assert!(retry.write.confirmed_ids.contains(&"stuck".to_owned()));
    assert_eq!(words_on_disk(&dir), ["saved cleanly", "still in memory"]);
}

/// Bloker 3 (E01-REQ-22): If a kept text file is corrupted or gets a `.KSEAL` companion AFTER
/// startup (when `self.read` is already true), the next write preserves that file byte-for-byte
/// and saves the new version beside it under a fresh ULID, and ending a draft NEVER unlinks a
/// corrupted or `.KSEAL`-companioned file.
#[test]
fn post_startup_damaged_or_sealed_kept_text_survives_next_write_and_end() {
    let (_home, dir) = place();
    let mut run = Run::of(&dir, ANA);
    let turn = run.turn();

    // Case 1: In-session corruption between v1 and v2 -> damaged file preserved, v2 saved beside.
    run.types(1, text("a", 1, "first version"));
    let orig_a = file(&dir, "a");
    let damaged_bytes = b"{\"owner\":null,\"text\":\"corrupted mid-session".to_vec();
    std::fs::write(&orig_a, &damaged_bytes).expect("corrupt a");

    let rep = run
        .says_detailed(1, turn, vec![text("a", 2, "second version")], vec![], &[])
        .expect("turn");
    assert!(rep.write.failed_writes.is_empty());
    assert_eq!(rep.write.confirmed_ids, vec!["a".to_owned()]);
    assert_eq!(
        std::fs::read(&orig_a).expect("damaged a preserved byte-for-byte"),
        damaged_bytes
    );
    // New version sits beside it in another `.json` file.
    let saved_files: Vec<_> = std::fs::read_dir(dir.join(FOLDER))
        .expect("folder")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some(TEXT) && *p != orig_a)
        .collect();
    assert_eq!(saved_files.len(), 1);
    let stored: Stored =
        serde_json::from_slice(&std::fs::read(&saved_files[0]).expect("read beside"))
            .expect("valid json beside");
    assert_eq!(stored.text.text, "second version");

    // Case 2: `.KSEAL` companion appears after startup -> ending `b` refuses to unlink it!
    run.types(1, text("b", 1, "sealed later"));
    let orig_b = file(&dir, "b");
    let orig_b_bytes = std::fs::read(&orig_b).expect("b bytes");
    let sealed_b = PathBuf::from(format!("{}.KSEAL", orig_b.display()));
    std::fs::write(&sealed_b, b"sealed-b-bytes").expect("write .KSEAL");
    let end_rep = run
        .says_detailed(1, turn, vec![], vec![end("b", 1)], &[])
        .expect("turn");
    assert!(
        !end_rep.write.failed_removals.is_empty(),
        "removing a file with .KSEAL companion must fail closed"
    );
    assert_eq!(
        std::fs::read(&orig_b).expect("b preserved byte-for-byte"),
        orig_b_bytes
    );
    assert_eq!(
        std::fs::read(&sealed_b).expect(".KSEAL preserved"),
        b"sealed-b-bytes"
    );
}

/// Bloker 4: `take()` filters confirmed ids, failed writes, and failed removals strictly to the
/// calling `(author, id, writer)` so another author's or earlier turn's failing drafts (even with
/// colliding ids) NEVER leak into a later turn's report.
#[test]
fn take_never_leaks_other_authors_or_turns_failed_or_confirmed_drafts() {
    let (_home, dir) = place();
    let mut run = Run::of(&dir, ANA);
    let ana_turn = run.turn();
    let folder = dir.join(FOLDER);
    make(&folder).expect("folder");

    // Block Ana's `"shared"` id so it stays behind with Ana's private draft name.
    let ana_blocked = folder.join(format!("{}-shared.json", authors::tag(by(ANA).as_deref())));
    std::fs::create_dir(&ana_blocked).expect("block ana");
    let mut ana_draft = text("shared", 1, "ana private words");
    ana_draft.name = "Ana Private Draft".to_owned();
    let ana_rep = run
        .says_detailed(1, ana_turn, vec![ana_draft], vec![], &[])
        .expect("ana turn");
    assert_eq!(ana_rep.write.failed_writes.len(), 1);
    assert_eq!(ana_rep.write.failed_writes[0].name, "Ana Private Draft");

    // Bo signs in (new turn) and writes under the colliding id `"shared"`.
    run.works(who(BO, 1));
    let bo_turn = run.turn();
    let mut bo_draft = text("shared", 1, "bo words");
    bo_draft.name = "Bo Own Draft".to_owned();
    let bo_rep = run
        .says_detailed(2, bo_turn, vec![bo_draft.clone()], vec![], &[])
        .expect("bo turn");
    assert_eq!(bo_rep.write.confirmed_ids, vec!["shared".to_owned()]);
    assert!(
        bo_rep.write.failed_writes.is_empty(),
        "Bo must never see Ana's failed draft name or id"
    );
    assert!(bo_rep.write.failed_removals.is_empty());

    // Even when Ana's directory obstacle clears during Bo's next call, Bo's report still only
    // reflects Bo's own `(author, id, writer)`!
    std::fs::remove_dir(&ana_blocked).expect("unblock ana");
    let bo_rep2 = run
        .says_detailed(2, bo_turn, vec![], vec![], &[])
        .expect("bo turn");
    assert!(bo_rep2.write.confirmed_ids.is_empty());
    assert!(bo_rep2.write.failed_writes.is_empty());
}

/// Pre-1.8 sealed seam (Q4=A): A `.kseal` or `.KSEAL` file in `unsaved-files/` is never
/// renamed to `.unread`, never overwritten, and new typing under the same id is written
/// beside it under a fresh ULID while `authors::remember` refuses to touch a sealed
/// `last-here.kseal`.
#[test]
fn sealed_kseal_drafts_and_last_here_are_preserved_untouched() {
    for ending in [keeper_ports::sealed::SEALED_ENDING, ".KSEAL"] {
        let (_home, dir) = place();
        let folder = dir.join(FOLDER);
        make(&folder).expect("folder");
        let stem_a = format!("{}-a", authors::tag(by(ANA).as_deref()));
        let sealed_draft = folder.join(format!("{stem_a}.json{ending}"));
        let sealed_bytes = b"sealed-draft-bytes";
        std::fs::write(&sealed_draft, sealed_bytes).expect("write sealed draft");

        let mut run = Run::of(&dir, ANA);
        assert!(
            run.kept.read(&dir).is_err(),
            "reading folder with {ending} must report unread"
        );
        assert_eq!(
            std::fs::read(&sealed_draft).expect("sealed file untouched"),
            sealed_bytes,
            "sealed file must never be renamed to .unread or overwritten"
        );

        // Typing a new draft with the same local id `a` saves beside the sealed file!
        let report = run
            .says_detailed(
                1,
                run.turn(),
                vec![text("a", 1, "new words beside")],
                vec![],
                &[],
            )
            .expect("turn exists");
        assert!(report.write.failed_writes.is_empty());
        assert_eq!(report.write.confirmed_ids, vec!["a".to_owned()]);
        assert_eq!(
            std::fs::read(&sealed_draft).expect("sealed file still untouched"),
            sealed_bytes
        );
        assert_eq!(words_on_disk(&dir), ["new words beside"]);

        // Sealed `last-here` in any case fails closed on `remember` and `remembered`.
        let sealed_last = folder.join(format!("last-here{ending}"));
        std::fs::write(&sealed_last, b"sealed-last-here").expect("write sealed last-here");
        assert!(
            authors::remember(&folder, &who(ANA, 2)).is_err(),
            "remember must refuse when last-here{ending} exists"
        );
        assert_eq!(authors::remembered(&folder), None);
        assert_eq!(
            std::fs::read(&sealed_last).expect("sealed last-here untouched"),
            b"sealed-last-here"
        );
    }
}

/// R2 Uwaga #1 & #2: (a) A directory obstacle already present before startup stays `Blocked`
/// (never added to `unread` and never redirected beside); (b) mixed write + end when folder
/// ownership fails reports BOTH `failed_writes` AND `failed_removals` without suppressing removals.
#[test]
fn pre_existing_dir_obstacle_stays_blocked_and_mixed_own_failure_reports_removals() {
    let (_home, dir) = place();
    let folder = dir.join(FOLDER);
    make(&folder).expect("folder");

    // Pre-existing directory obstacle at `<ana>-stuck.json` BEFORE `Run::of` scans the folder.
    let obstacle = folder.join(format!("{}-stuck.json", authors::tag(by(ANA).as_deref())));
    std::fs::create_dir(&obstacle).expect("dir obstacle");

    let mut run = Run::of(&dir, ANA);
    assert!(
        run.kept.read(&dir).is_err(),
        "initial read reports the obstacle"
    );
    let rep = run
        .says_detailed(
            1,
            run.turn(),
            vec![text("stuck", 1, "cannot write over dir")],
            vec![],
            &[],
        )
        .expect("turn exists");
    assert!(
        rep.write.confirmed_ids.is_empty(),
        "pre-existing directory obstacle must stay Blocked, never redirected beside"
    );
    assert_eq!(rep.write.failed_writes.len(), 1);
    assert_eq!(rep.write.failed_writes[0].id, "stuck");

    // Mixed write + end when `own(dir)` fails must report BOTH `failed_writes` and `failed_removals`.
    let (_home2, dir2) = place();
    std::fs::write(dir2.join(FOLDER), b"file-blocks-folder").expect("block folder");
    let mut run2 = Run::of(&dir2, ANA);
    let mixed = run2
        .says_detailed(
            1,
            run2.turn(),
            vec![text("w1", 1, "words")],
            vec![end("e1", 1)],
            &[],
        )
        .expect("turn exists");
    assert_eq!(mixed.write.failed_writes.len(), 1);
    assert!(
        !mixed.write.failed_removals.is_empty(),
        "failed_removals must not be suppressed when failed_writes is also non-empty"
    );
}

fn restart(run: &mut Run, pages: &mut [Editors], numbers: &mut Page, dir: &Path) {
    run.kept.lock = None;
    *run = Run::starts(dir);
    for page in pages {
        *numbers += 1;
        *page = Editors {
            number: *numbers,
            ..Editors::default()
        };
    }
}
