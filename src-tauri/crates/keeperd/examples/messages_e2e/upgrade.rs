//! One account's data under two builds of keeper, in turns (`--kept yes`): what one
//! leaves behind when it closes, the next has to find, whichever is the newer.
//! `scripts/messages-e2e.sh --older <driver>` runs the older build's driver first, then
//! this one, then the older again, and this one once more.
//!
//! What is left behind: a group with messages and a thread, a message that came while
//! no keeper ran, one that waits in the SDK's queue because the server was away, one
//! keeper holds for Undo, and a draft.

use std::hash::{Hash as _, Hasher as _};
use std::path::PathBuf;
use std::time::Duration;

use keeper_core::registry;
use keeper_core::vm::{BackupStatus, SendState, ThreadVm, TimelineItemVm};
use serde_json::{json, Value};

use crate::homeserver::Homeserver;
use crate::person::{Person, View};
use crate::steps::Asked;
use crate::world::{found_in, until, Report, World};

const GROUP: &str = "Kept over versions";
/// Seconds keeper holds what is sent. The next build looks for it before it opens, so
/// it finds it however long that took.
const HELD: u16 = 10;

struct Visit<'a> {
    report: Report,
    server: Homeserver,
    ana: Person,
    ben: Person,
    room: String,
    /// Everything said in the room so far that both can read.
    said: Vec<String>,
    /// How many builds were here before.
    before: u64,
    /// Which they were, this one last.
    builds: Vec<String>,
    /// Whether the build that began is here again after another.
    went_back: bool,
    note: &'a World,
}

fn note(world: &World) -> PathBuf {
    world.server.with_file_name("kept.json")
}

/// Whether a build was here before, so that its folders are there.
pub fn again() -> bool {
    std::env::var_os("HOME").is_some_and(|home| PathBuf::from(home).join("kept.json").is_file())
}

pub fn run(world: &World, asked: &Asked) {
    let mut visit = match std::fs::read(note(world)) {
        Ok(kept) => Visit::next(world, &serde_json::from_slice(&kept).expect("json"), asked),
        Err(_) => Visit::first(world, asked),
    };
    visit.leave();
    visit.report.end();
}

impl<'a> Visit<'a> {
    fn first(world: &'a World, asked: &Asked) -> Self {
        let mut report = Report::new(world);
        report.step("a group, a thread and a backup, made by this build");
        let server = Homeserver::start(world, &asked.synapse, asked.port);
        let mut ana = Person::new(world, &server, "ana", "Ana Quarry");
        let mut ben = Person::new(world, &server, "ben", "Ben Slater");
        for person in [&mut ana, &mut ben] {
            person.open_keeper();
            let password = person.password.clone();
            person
                .sign_in(&server.address(), &password)
                .expect("signed in");
            person.holds_for(0);
            person.go_online();
            let key = person.wait(person.manager().backup_enable(&person.account));
            key.expect("a backup");
        }
        let guests = [ben.id.clone()];
        let making = ana.manager().create_room(&ana.account, GROUP, &guests);
        let room = ana.wait(making).expect("the group is made").room_id;
        ben.chat("the invitation", &room, |_| true);
        let hello = "I am in".to_owned();
        let ben_sees = ben.open(&room);
        ben.say(&ben_sees, &hello);
        ben_sees.shows(&hello);
        ben.close(ben_sees);
        let mut visit = Self {
            report,
            server,
            ana,
            ben,
            room,
            said: vec![hello],
            before: 0,
            builds: vec![this_build()],
            went_back: false,
            note: world,
        };
        visit.talk();
        visit
    }

    /// What an earlier build left, found by this one.
    fn next(world: &'a World, kept: &Value, asked: &Asked) -> Self {
        let mut report = Report::new(world);
        let before = kept["visits"].as_u64().expect("a number");
        report.step(&format!("what build {before} of this data left behind"));
        let mut builds: Vec<String> =
            serde_json::from_value(kept["builds"].clone()).expect("builds");
        let own = this_build();
        let went_back = builds.first() == Some(&own) && builds.last() != Some(&own);
        builds.push(own);
        let server = Homeserver::again(world, &asked.synapse, asked.port, &kept["watcher"]);
        let mut ana = Person::again(&kept["ana"]);
        let mut ben = Person::again(&kept["ben"]);
        let room = kept["room"].as_str().expect("a room").to_owned();
        let said: Vec<String> = serde_json::from_value(kept["said"].clone()).expect("words");

        let held = registry::list_outbox_rows(&ana.data).expect("keeper's file");
        report.is("the message held for Undo is there", held.len(), 1);
        let draft = registry::get_draft(&ana.data, &ana.account, &room).expect("keeper's file");
        report.is(
            "and the draft, as it was typed",
            draft.as_deref(),
            kept["draft"].as_str(),
        );
        for (person, keys) in [(&mut ana, &kept["keys"][0]), (&mut ben, &kept["keys"][1])] {
            person.open_keeper();
            let online = person.go_online();
            let who = person.id.clone();
            report.took(&format!("{who} online, without signing in"), online);
            let on = || (person.backup() == Some(BackupStatus::Enabled)).then_some(());
            until("the backup is on", on, || format!("{:?}", person.backup()));
            report.is(
                "with the keys the server had of this device",
                &server.keys(&who),
                keys,
            );
            let (chat, _) = person.chat("the group", &room, |_| true);
            report.is("the group is listed", chat.display_name.as_str(), GROUP);
        }
        let mut visit = Self {
            report,
            server,
            ana,
            ben,
            room,
            said,
            before,
            builds,
            went_back,
            note: world,
        };
        visit.what_was_typed_is_taken_back(kept["typed"].as_str().expect("words"));
        visit.everything_is_read();
        visit.each_is_sent_once();
        visit.talk();
        visit
    }

    /// Builds before companion E05 left what is typed at the server, readable, in an
    /// encrypted room too. This one empties that by itself, and keeps it for Ben where
    /// he has no draft here.
    fn what_was_typed_is_taken_back(&mut self, typed: &str) {
        let held = |visit: &Self| {
            let mut held = visit.server.drafts(&visit.ben.id);
            held.retain(|(_, draft)| !draft.is_empty());
            held
        };
        let was = held(self);
        if was.is_empty() {
            self.report
                .holds("the last build left no draft at the server", true, ());
            return;
        }
        let draft = |visit: &Self| {
            let (data, account) = (&visit.ben.data, &visit.ben.account);
            registry::get_draft(data, account, &visit.room).expect("keeper's file")
        };
        let own = draft(self);
        let gone = || held(self).is_empty().then_some(());
        let (_, took) = until("the server's draft is emptied", gone, || {
            format!("{:?}", held(self))
        });
        self.report
            .took("a draft an older build left at the server is emptied", took);
        let wanted = own.unwrap_or_else(|| typed.to_owned());
        self.report
            .is("and Ben has it here", draft(self), Some(wanted));
    }

    /// Both read everything that was ever said, what came while no keeper ran, what
    /// waited in the queue and what was held among it; the thread has its answers.
    fn everything_is_read(&mut self) {
        for person in [&self.ana, &self.ben] {
            let view = person.open(&self.room);
            person.scroll_up(&view);
            for said in &self.said {
                self.report.quietly("read", true, view.shows(said));
            }
            let lines = view.lines();
            let unread = lines.iter().any(|line| line.ends_with("cannot be read"));
            self.report.holds(
                &format!("{} reads all {} messages", person.called, self.said.len()),
                !unread,
                lines,
            );
            let asked = question(1);
            let thread = person.open_thread(&view, &view.key(&asked));
            thread.shows(&aside(1));
            self.report
                .holds("and the answer in the first thread", true, ());
            person.close(thread);
            if self.went_back {
                // It is the messages that must be there. The count under the first of a
                // thread is the SDK's, and an older one may not read a newer one's.
                std::thread::sleep(Duration::from_secs(5));
                let counted = has_an_answer(&view.items(), &asked).is_some();
                self.report.say(&format!(
                    "  ..  gone back to the older build, the first thread's answer is counted: {counted}"
                ));
            } else {
                let counted = |items: &[TimelineItemVm]| has_an_answer(items, &asked);
                let (_, took) = view.until("the first thread's answer is counted", counted);
                self.report
                    .took("the first thread's answer is counted", took);
            }
            person.close(view);
        }
    }

    /// The server has every message once, each as a cipher.
    fn each_is_sent_once(&mut self) {
        let events = self.server.events(&self.room);
        let sealed = events
            .iter()
            .filter(|event| event["type"] == "m.room.encrypted")
            .count();
        // The answers in threads are not among what the room shows.
        let threads = usize::try_from(self.before).expect("a few");
        self.report.is(
            "the server has each message once, as a cipher",
            sealed,
            self.said.len() + threads,
        );
        let clear = events.iter().any(|event| event["type"] == "m.room.message");
        self.report
            .holds("and none that anybody could read", !clear, events.len());
        let held = registry::list_outbox_rows(&self.ana.data).expect("keeper's file");
        self.report.is("nothing is held any more", held.len(), 0);
    }

    /// Ana asks, Ben answers in the room and in a thread.
    fn talk(&mut self) {
        let n = self.before + 1;
        let ana_sees = self.ana.open(&self.room);
        let ben_sees = self.ben.open(&self.room);
        let (asked, answer) = (question(n), format!("{n}: at nine, by the lock"));
        self.ana.say(&ana_sees, &asked);
        let root = ben_sees.key(&asked);
        self.ben.say(&ben_sees, &answer);
        ana_sees.shows(&answer);
        self.said.extend([asked.clone(), answer]);
        let thread = self.ben.open_thread(&ben_sees, &root);
        self.ben.say(&thread, &aside(n));
        thread.shows(&aside(n));
        ana_sees.until("the thread has its answer", |items| {
            has_an_answer(items, &asked)
        });
        self.report
            .holds("both talk in the room and in a thread", true, ());
        self.ana.close(ana_sees);
        for view in [thread, ben_sees] {
            self.ben.close(view);
        }
    }

    /// Leave what the next build has to find, and close every keeper and the server.
    fn leave(&mut self) {
        let n = self.before + 1;
        self.report.step("what this build leaves behind");
        let keys = [&self.ana.id, &self.ben.id].map(|user| self.server.keys(user));
        self.ana.quit();
        let missed = format!("{n}: said while Ana's keeper was closed");
        let ben_sees = self.ben.open(&self.room);
        self.ben.say(&ben_sees, &missed);
        ben_sees.settles(&missed);
        self.report.say(
            "  ..  KNOWN, not mended: closed before this message has its place here, keeper can \
             miss it for good; so the run waits for that",
        );
        // As the composer does a second after the last key.
        let typed = format!("{n}: typed by Ben, and not sent");
        let kept = self.ben.manager();
        self.ben
            .wait(kept.mirror_draft(&self.ben.account, &self.room, &typed))
            .expect("what is typed is kept");
        let clear = found_in(&self.note.server, std::slice::from_ref(&typed));
        self.report.holds(
            "what is typed and not sent is in no file of the server's",
            clear.is_empty(),
            clear,
        );
        self.ben.quit();
        self.server.down();

        self.ana.open_keeper();
        self.ana.follow();
        let ana_sees = self.ana.open(&self.room);
        let queued = format!("{n}: said while the server was away");
        self.ana.say(&ana_sees, &queued);
        waits(&ana_sees, &queued);
        self.ana.holds_for(HELD);
        let held = format!("{n}: held for Undo");
        self.ana.say(&ana_sees, &held);
        let draft = format!("{n}: not finished ye");
        registry::set_draft(
            &self.ana.data,
            &self.ana.account,
            &self.room,
            &draft,
            n as i64,
        )
        .expect("the draft");
        let rows = registry::list_outbox_rows(&self.ana.data).expect("keeper's file");
        self.report.is("one message is held", rows.len(), 1);
        self.ana.holds_for(0);
        self.ana.quit();
        self.said.extend([missed, queued, held]);
        let kept = json!({
            "visits": n, "watcher": self.server.watcher(), "room": self.room,
            "ana": self.ana.kept(), "ben": self.ben.kept(),
            "said": self.said, "draft": draft, "keys": keys, "typed": typed,
            "builds": self.builds,
        });
        std::fs::write(note(self.note), kept.to_string()).expect("a note for the next");
        self.report.holds(
            "keeper is closed, with a message of each kind and a draft left",
            true,
            (),
        );
    }
}

/// Whether `items` show under `asked` a thread of one answer.
fn has_an_answer(items: &[TimelineItemVm], asked: &str) -> Option<()> {
    let one = |thread: &ThreadVm| matches!(thread, ThreadVm::Begins { answers: 1, .. });
    items.iter().find_map(|item| match item {
        TimelineItemVm::Message {
            body,
            thread: Some(thread),
            ..
        } if body == asked => one(thread).then_some(()),
        _ => None,
    })
}

/// What Ana asks in the build `n`, which a thread begins with.
fn question(n: u64) -> String {
    format!("{n}: who opens the gate?")
}

/// What Ben answers in the thread of [`question`].
fn aside(n: u64) -> String {
    format!("{n}: and bring the rope")
}

/// What tells this build from another.
fn this_build() -> String {
    let own = std::fs::read(std::env::current_exe().expect("a program")).expect("its file");
    let mut hasher = std::hash::DefaultHasher::new();
    own.hash(&mut hasher);
    format!("{:x}", hasher.finish())
}

/// Wait until `said` is on its way in `view`, and give the queue the time to write it
/// down.
fn waits(view: &View, said: &str) {
    view.until("it waits for the server", |items| {
        items.iter().find_map(|item| match item {
            TimelineItemVm::Message {
                body,
                send_state: Some(SendState::Sending | SendState::Failed),
                ..
            } if body == said => Some(()),
            _ => None,
        })
    });
    std::thread::sleep(Duration::from_millis(300));
}
