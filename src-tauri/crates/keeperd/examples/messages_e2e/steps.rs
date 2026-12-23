//! The run, step by step.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use keeper_core::account::people::HandleRoomsVm;
use keeper_core::account::rooms::{RoomActError, RoomPeopleVm};
use keeper_core::error::{AuthError, CoreError};
use keeper_core::registry;
use keeper_core::send::MessageKind;
use keeper_core::vm::{BackupStatus, PaletteMode, SendState, ThreadVm, TimelineItemVm};
use keeper_wire_api::{Code, Door};
use serde_json::{json, Value};

use crate::homeserver::{but_members, id_of, Hand, Homeserver, Receipt};
use crate::person::{Person, View};
use crate::service::Service;
use crate::world::{files, found_in, until, Report, World, KEEPER_LOG, TRACE_LOG};

/// The group everything encrypted happens in, by its first name and its second.
const GROUP: &str = "Harbor plan";
const RENAMED: &str = "Harbor plan for the autumn";
const TOPIC: &str = "Who opens the lock gate, and when";
/// A channel a bridge brings, and a room of Matrix's own.
const CHANNEL: &str = "harbor-watch";
const CIRCLE: &str = "Reading circle";
/// The bridge's bot, and whom it made to stand in for somebody of its network.
const BOT: &str = "slackbot";
const STAND_IN: &str = "slack_t1-u2";
/// Another it made, in a channel nobody looks at.
const OTHER: &str = "slack_t1-u9";
const QUIET: &str = "harbor-lost-property";

/// A program's draft that the person throws away.
const DISCARDED: &str = "This one goes nowhere.";

/// Seconds keeper holds what is sent, where a step says that it does: long enough
/// for a keeper to end and start in it on a busy machine.
const HELD: u16 = 12;

/// How long keeper may take to read by itself who is in the rooms a sync brought.
const READING: Duration = Duration::from_secs(20);

/// What the run was asked for.
#[derive(Default)]
pub struct Asked {
    pub synapse: PathBuf,
    pub port: u16,
    /// Answer invitations this many times and do nothing else.
    pub answers: u32,
}

pub fn run(world: &World, asked: &Asked) {
    let mut run = Run::begin(world, asked);
    run.encryption_is_set_up();
    if asked.answers > 0 {
        run.invitations_are_answered(asked.answers);
        return run.report.end();
    }
    run.a_group_is_made();
    run.a_thread_is_answered();
    run.what_is_held_survives();
    run.the_group_is_changed();
    run.a_bridge_tells_of_its_room();
    run.nothing_is_read_unasked();
    run.a_programs_draft_is_the_persons_to_send();
    run.what_is_typed_stays_here();
    run.signing_out_leaves_nothing();
    run.the_logs_hold_no_words();
    run.report.end();
}

struct Run<'a> {
    world: &'a World,
    report: Report,
    server: Homeserver,
    ana: Person,
    ben: Person,
    cy: Person,
    /// The group's id, once it is made.
    group: String,
    /// The messages of every room that a step has looked at, by their events.
    met: HashSet<String>,
    /// What was said where only its people may read it.
    whispered: Vec<String>,
    /// What was said in a bridge's room, which is not encrypted.
    said: Vec<String>,
    /// A bridge's room, once there is one.
    portal: String,
    /// The recovery key each person was given.
    recovery: Vec<String>,
}

/// The part of `event` that says what it belongs to.
fn relation(event: &Value) -> &Value {
    &event["content"]["m.relates_to"]
}

fn id(event: &Value) -> String {
    event["event_id"].as_str().unwrap_or_default().to_owned()
}

/// What keeper said to an act it did not do.
fn sentence<T>(refused: &Result<T, RoomActError>) -> String {
    match refused {
        Ok(_) => "it was done".to_owned(),
        Err(error) => error.to_string(),
    }
}

impl<'a> Run<'a> {
    fn begin(world: &'a World, asked: &Asked) -> Self {
        let mut report = Report::new(world);
        report.step("a server of the run's own, and three people on it");
        let begun = Instant::now();
        let server = Homeserver::start(world, &asked.synapse, asked.port);
        report.took("the server set up and answering", begun.elapsed());
        let ana = Person::new(world, &server, "ana", "Ana Quarry");
        let ben = Person::new(world, &server, "ben", "Ben Slater");
        let cy = Person::new(world, &server, "cy", "Cy Marlow");
        report.is("nobody has a room", server.rooms(), Vec::<String>::new());
        Self {
            world,
            report,
            server,
            ana,
            ben,
            cy,
            group: String::new(),
            met: HashSet::new(),
            whispered: Vec::new(),
            said: Vec::new(),
            portal: String::new(),
            recovery: Vec::new(),
        }
    }

    /// `said`, which nobody but the group's people may read.
    fn whisper(&mut self, said: &str) -> String {
        self.whispered.push(said.to_owned());
        said.to_owned()
    }

    /// The next message, edit or deletion of `sender`'s in `room` that no step has
    /// looked at, as the server holds it.
    #[track_caller]
    fn next_of(&mut self, room: &str, sender: &str) -> Value {
        let (server, met) = (&self.server, &self.met);
        let look = || {
            let events = server.events(room).into_iter();
            let mut new = events.filter(|event| says_something(event) && !met.contains(&id(event)));
            new.find(|event| event["sender"] == sender)
        };
        let what = format!("the server has something new of {sender}'s");
        let (event, _) = until(&what, look, || {
            let kinds = server.events(room);
            let kinds = kinds
                .iter()
                .map(|event| format!("{} {} {}", id(event), event["sender"], relation(event)));
            format!("{:#?}", kinds.collect::<Vec<_>>())
        });
        self.met.insert(id(&event));
        event
    }

    /// Nothing was sent into `room` that no step has looked at.
    #[track_caller]
    fn nothing_else(&mut self, what: &str, room: &str) {
        let events = self.server.events(room).into_iter();
        let more: Vec<Value> = events
            .filter(|event| says_something(event) && !self.met.contains(&id(event)))
            .collect();
        self.report.holds(what, more.is_empty(), more);
    }

    /// `user`'s keeper asked the server nothing since `mark`, but for who is in a room:
    /// that it may read by itself ([`but_members`]).
    #[track_caller]
    fn asked_nothing(&mut self, what: &str, mark: usize, user: &str) {
        let (asked, _) = but_members(self.server.asked(mark, user));
        self.report.holds(what, asked.is_empty(), asked);
    }

    /// `event` is an answer in the thread at `root`, as a bridge reads one: with the
    /// message a client without threads shows it under, `under`, and whether it only
    /// stands there because every answer must (`falls_back`) or answers that very
    /// message.
    #[track_caller]
    fn is_in_thread(
        &mut self,
        what: &str,
        event: &Value,
        root: &str,
        under: &str,
        falls_back: bool,
    ) {
        let relation = relation(event);
        self.report.is(
            &format!("{what}: m.thread at its root"),
            (&relation["rel_type"], &relation["event_id"]),
            (&json!("m.thread"), &json!(root)),
        );
        let fallback = relation["is_falling_back"].as_bool().unwrap_or(false);
        let (what, wanted) = if falls_back {
            (
                format!("{what}: under the newest answer, falling back"),
                true,
            )
        } else {
            (format!("{what}: a reply to the message it answers"), false)
        };
        self.report.is(
            &what,
            (&relation["m.in_reply_to"]["event_id"], fallback),
            (&json!(under), wanted),
        );
    }

    /// Step 1: each signs in by password in a data folder of their own, syncs, and
    /// sets the encryption up as the page's Set up backup does.
    fn encryption_is_set_up(&mut self) {
        self.report
            .step("1. signing in, the first sync and the encryption");
        let address = self.server.address();
        let Self {
            report,
            server,
            ana,
            ben,
            cy,
            recovery,
            ..
        } = self;
        ana.open_keeper();
        let wrong = ana.sign_in(&address, "not the password");
        report.holds(
            "a wrong password is refused as one",
            matches!(wrong, Err(CoreError::Auth(AuthError::InvalidCredentials))),
            wrong,
        );
        let left: Vec<_> = std::fs::read_dir(ana.data.join("accounts"))
            .into_iter()
            .flatten()
            .flatten()
            .flat_map(|account| crate::world::files(&account.path()))
            .collect();
        report.is(
            "and leaves nothing of an account",
            (left.len(), ana.secrets().len()),
            (0, 0),
        );
        ana.quit();

        for person in [ana, ben, cy] {
            let who = person.id.clone();
            person.open_keeper();
            let password = person.password.clone();
            let begun = Instant::now();
            person
                .sign_in(&address, &password)
                .unwrap_or_else(|error| panic!("{who} is not signed in: {error}"));
            report.took(&format!("{who} signed in"), begun.elapsed());
            let online = person.go_online();
            report.took(&format!("{who} online"), online);
            let known = || (person.backup() == Some(BackupStatus::Disabled)).then_some(());
            until("keeper knows that no backup is set up", known, || {
                format!("{:?}", person.backup())
            });
            let begun = Instant::now();
            let key = person.wait(person.manager().backup_enable(&person.account));
            let key = key.unwrap_or_else(|error| panic!("{who} has no backup: {error}"));
            report.took(&format!("{who}'s encryption set up"), begun.elapsed());
            report.holds("a recovery key is given to keep", key.len() > 40, key.len());
            recovery.push(key);
            // What Undo Send adds is step 4's; elsewhere a message leaves at once.
            person.holds_for(0);
            let on = || (person.backup() == Some(BackupStatus::Enabled)).then_some(());
            until("the backup is on", on, || format!("{:?}", person.backup()));

            let keys = server.keys(&who);
            let devices = keys["device_keys"][&who].as_object().cloned();
            let devices: Vec<Value> = devices.unwrap_or_default().into_values().collect();
            report.is("the server has the keys of one device", devices.len(), 1);
            let signing = keys["self_signing_keys"][&who]["keys"].as_object();
            let signing = signing.and_then(|keys| keys.keys().next().cloned());
            let signatures = devices[0]["signatures"][&who].as_object();
            report.holds(
                "and the account's own key signs for it",
                signing.as_ref().is_some_and(|key| {
                    signatures.is_some_and(|signatures| signatures.contains_key(key))
                }),
                (&signing, signatures),
            );
        }
    }

    /// Ana makes a group `times` over, each with two people who just signed in, and they
    /// answer their first invitation one after the other, as in step 2. Opening the room
    /// asks for it in a sync, whose answer says *invited*: now and then that one is
    /// taken in after the join.
    fn invitations_are_answered(&mut self, times: u32) {
        self.report.step("invitations answered, over and over");
        let address = self.server.address();
        let mut took = Vec::new();
        for n in 1..=times {
            let guests = ["one", "two"].map(|which| {
                let name = format!("{which}{n}");
                let mut guest = Person::new(self.world, &self.server, &name, &name);
                guest.open_keeper();
                let password = guest.password.clone();
                guest.sign_in(&address, &password).expect("signed in");
                guest.holds_for(0);
                guest.go_online();
                guest
            });
            let asked = [guests[0].id.clone(), guests[1].id.clone()];
            let name = format!("Group {n}");
            let making = self.ana.manager();
            let making = making.create_room(&self.ana.account, &name, &asked);
            let room = self.ana.wait(making).expect("the group is made").room_id;
            let view = self.ana.open(&room);
            self.ana.say(&view, "who comes?");
            for guest in &guests {
                guest.chat("the invitation", &room, |_| true);
                let sees = guest.open(&room);
                let begun = Instant::now();
                let said = format!("{} does", guest.called);
                answers_an_invitation(&mut self.report, guest, &sees, &said);
                took.push(begun.elapsed());
            }
            self.ana.close(view);
            for mut guest in guests {
                guest.quit();
            }
        }
        took.sort();
        self.report.took("the quickest", took[0]);
        self.report.took("the middle one", took[took.len() / 2]);
        self.report.took("the slowest", took[took.len() - 1]);
    }

    /// Step 2: a private, encrypted group; one invitation refused by the server.
    fn a_group_is_made(&mut self) {
        self.report
            .step("2. a private, encrypted group, and one invitation refused");
        let (ana, ben, cy) = (self.ana.id.clone(), self.ben.id.clone(), self.cy.id.clone());
        let hand = self.server.by_hand(&cy);
        hand.takes_invitations(&self.server, false);

        let begun = Instant::now();
        let asked = [ben.clone(), "matrix:u/cy:example.org".to_owned()];
        let manager = self.ana.manager();
        let making = manager.create_room(&self.ana.account, GROUP, &asked);
        let made = self.ana.wait(making).expect("the group is made");
        self.report.took("the group made", begun.elapsed());
        self.group = made.room_id.clone();
        let room = self.group.clone();
        self.report
            .is("one person was not invited", made.refused.len(), 1);
        let refused = made.refused[0].clone();
        self.report.is("it says who", &refused.user_id, &cy);
        self.report.is(
            "and why, in the server's words",
            refused.reason.as_str(),
            "The server refused it: You are not permitted to invite this user.",
        );
        let memberships =
            |run: &Self| [&ana, &ben, &cy].map(|person| run.server.membership(&room, person));
        self.report.is(
            "the server has the group with one of the two invited",
            memberships(self),
            ["join", "invite", ""].map(str::to_owned),
        );
        self.report
            .is("one room was made", self.server.rooms(), vec![room.clone()]);
        let state = |kind: &str| self.server.state(&room, kind, "");
        self.report.is(
            "it is encrypted from its first event on",
            &state("m.room.encryption")["algorithm"],
            &json!("m.megolm.v1.aes-sha2"),
        );
        let state = |kind: &str| self.server.state(&room, kind, "");
        self.report.is(
            "it is by invitation only",
            &state("m.room.join_rules")["join_rule"],
            &json!("invite"),
        );

        let again = |run: &Self| {
            let manager = run.ana.manager();
            run.ana
                .wait(manager.room_invite(&run.ana.account, &room, &cy))
        };
        let still = again(self);
        self.report.holds(
            "another try says the same",
            sentence(&still).contains("You are not permitted to invite this user"),
            sentence(&still),
        );
        hand.takes_invitations(&self.server, true);
        let begun = Instant::now();
        let now = again(self);
        self.report
            .holds("and once the server allows it", now.is_ok(), sentence(&now));
        self.report.took("invited on another try", begun.elapsed());
        self.report.is(
            "the server has both invited",
            memberships(self),
            ["join", "invite", "invite"].map(str::to_owned),
        );
        self.report.is(
            "no second room was made",
            self.server.rooms(),
            vec![room.clone()],
        );

        // Before anybody else is in it: whoever is invited may read it.
        let first = self.whisper("the tide turns at nine");
        let ana_sees = self.ana.open(&room);
        self.ana.say(&ana_sees, &first);
        let raw = self.next_of(&room, &ana);
        self.is_sealed(&raw);

        let (chat, _) = self
            .ben
            .chat("Ben is shown the invitation", &room, |_| true);
        self.report
            .is("by the group's name", chat.display_name.as_str(), GROUP);
        let answer = self.whisper("then I bring the rope");
        let ben_sees = self.ben.open(&room);
        let begun = Instant::now();
        answers_an_invitation(&mut self.report, &self.ben, &ben_sees, &answer);
        ana_sees.shows(&answer);
        self.report
            .took("Ben joined by answering, and Ana reads it", begun.elapsed());
        self.report.is(
            "Ben is in it",
            self.server.membership(&room, &ben),
            "join".to_owned(),
        );
        ben_sees.shows(&first);
        self.report
            .holds("Ben reads what was said before he came", true, ());
        let raw = self.next_of(&room, &ben);
        self.is_sealed(&raw);

        let third = self.whisper("and I bring the lamp");
        self.cy.chat("Cy is shown the invitation", &room, |_| true);
        let cy_sees = self.cy.open(&room);
        answers_an_invitation(&mut self.report, &self.cy, &cy_sees, &third);
        let raw = self.next_of(&room, &cy);
        self.is_sealed(&raw);
        for view in [&ana_sees, &ben_sees] {
            view.shows(&third);
        }
        let last = self.whisper("all three of us, then");
        let begun = Instant::now();
        self.ana.say(&ana_sees, &last);
        for view in [&ben_sees, &cy_sees] {
            view.shows(&last);
        }
        self.report
            .took("a message of Ana's read by both", begun.elapsed());
        let raw = self.next_of(&room, &ana);
        self.is_sealed(&raw);
        for (view, who) in [(&ana_sees, "Ana"), (&ben_sees, "Ben"), (&cy_sees, "Cy")] {
            let lines = view.lines();
            self.report.holds(
                &format!("{who} reads every message"),
                !lines.iter().any(|line| line.ends_with("cannot be read")),
                lines,
            );
        }
        self.nothing_else("the server has these four messages and no other", &room);
        let clear = found_in(&self.world.server, &self.whispered);
        self.report.holds(
            "no word of them is in any file of the server's",
            clear.is_empty(),
            clear,
        );
        for (person, view) in [
            (&self.ana, ana_sees),
            (&self.ben, ben_sees),
            (&self.cy, cy_sees),
        ] {
            person.close(view);
        }
    }

    /// `event` is stored as a cipher and nothing else.
    #[track_caller]
    fn is_sealed(&mut self, event: &Value) {
        let content = &event["content"];
        let cipher = content["ciphertext"].as_str().unwrap_or_default();
        let sealed = event["type"] == "m.room.encrypted"
            && content["algorithm"] == "m.megolm.v1.aes-sha2"
            && cipher.len() > 100
            && content.get("body").is_none();
        self.report
            .holds("the server holds it as a cipher", sealed, event);
    }

    /// Step 3: a thread in the encrypted group, by the events the server holds.
    fn a_thread_is_answered(&mut self) {
        self.report
            .step("3. a thread, by the events the server holds");
        let room = self.group.clone();
        let (ana, ben) = (self.ana.id.clone(), self.ben.id.clone());
        let ana_sees = self.ana.open(&room);
        let ben_sees = self.ben.open(&room);

        let question = self.whisper("who opens the gate?");
        self.ana.say(&ana_sees, &question);
        let root = id(&self.next_of(&room, &ana));
        let key = ben_sees.key(&question);
        let mark = self.server.mark_when_quiet(&ana);
        let ben_thread = self.ben.open_thread(&ben_sees, &key);
        ben_thread.key(&question);
        self.report
            .holds("a message nobody answered opens as a thread", true, ());

        let first = self.whisper("I do, at six");
        let begun = Instant::now();
        self.ben.say(&ben_thread, &first);
        let raw = self.next_of(&room, &ben);
        self.is_sealed(&raw);
        let answer = id(&raw);
        self.is_in_thread("an answer from the thread", &raw, &root, &root, true);
        ana_sees.until("one answer, Ben's", |_| {
            match ana_sees.thread_of(&question) {
                Some(ThreadVm::Begins {
                    answers: 1,
                    last: Some(last),
                    ..
                }) if last.sender == ben => Some(()),
                _ => None,
            }
        });
        self.report
            .took("the room counts it for Ana", begun.elapsed());
        let marked = ana_sees.thread_of(&first);
        self.report.holds(
            "and marks the answer",
            matches!(marked, Some(ThreadVm::Answer { .. })),
            marked,
        );

        let ana_thread = self.ana.open_thread(&ana_sees, &ana_sees.key(&first));
        let words = |view: &View| -> Vec<String> {
            let items = view.items().into_iter();
            items
                .filter_map(|item| match item {
                    TimelineItemVm::Message { body, .. } => Some(body),
                    _ => None,
                })
                .collect()
        };
        ana_thread.until("the question and its answer, in order", |_| {
            (words(&ana_thread) == [question.as_str(), first.as_str()]).then_some(())
        });
        self.report.holds(
            "opened by its answer it is the same thread, oldest first",
            true,
            (),
        );

        let second = self.whisper("six is dark, take the lamp");
        self.ana.say(&ana_thread, &second);
        let raw = self.next_of(&room, &ana);
        let newest = id(&raw);
        self.is_in_thread("a second answer", &raw, &root, &answer, true);
        ben_thread.shows(&second);

        // From the room: Reply on a message that is an answer.
        let third = self.whisper("the lamp is broken");
        self.ana.reply(&ana_sees, &ana_sees.key(&first), &third);
        let raw = self.next_of(&room, &ana);
        self.is_sealed(&raw);
        self.is_in_thread(
            "a reply to an answer, made in the room",
            &raw,
            &root,
            &answer,
            false,
        );
        ben_thread.shows(&third);
        let marked = ben_sees.thread_of(&third);
        self.report.holds(
            "Ben's room marks it as an answer",
            matches!(marked, Some(ThreadVm::Answer { .. })),
            marked,
        );

        let held = self.whisper("rope, lamp and two keys");
        self.ana
            .attach(&ana_sees, "list.txt", &held, Some(&ana_sees.key(&second)));
        let raw = self.next_of(&room, &ana);
        self.is_sealed(&raw);
        self.is_in_thread(
            "a file under a reply made in the room",
            &raw,
            &root,
            &newest,
            false,
        );
        let (file, _) = ben_thread.until("the file", |items| {
            items.iter().find_map(|item| match item {
                TimelineItemVm::Message {
                    key,
                    media: Some(_),
                    ..
                } => Some(key.clone()),
                _ => None,
            })
        });
        let got = self.ben.wait(self.ben.manager().fetch_media(
            &self.ben.account,
            &room,
            ben_thread.id,
            &file,
            keeper_core::media::MediaVariant::Full,
        ));
        let got = got.expect("the file").bytes;
        self.report.is(
            "Ben opens it from the thread",
            got,
            held.clone().into_bytes(),
        );
        let file = self.whisper("and the paper of the harbor master");
        self.ana.attach(&ana_thread, "paper.txt", &file, None);
        let before = id(&raw);
        let raw = self.next_of(&room, &ana);
        self.is_in_thread("a file from the thread", &raw, &root, &before, true);

        let edited = self.whisper("I do, at half past six");
        let begun = Instant::now();
        self.ben.edit(&ben_thread, &ben_thread.key(&first), &edited);
        let raw = self.next_of(&room, &ben);
        self.report.is(
            "an edit replaces the answer and is no new one",
            (&relation(&raw)["rel_type"], &relation(&raw)["event_id"]),
            (&json!("m.replace"), &json!(answer)),
        );
        ana_thread.shows(&edited);
        ana_sees.shows(&edited);
        self.report
            .took("read by Ana in the thread and in the room", begun.elapsed());
        let marked = ana_sees.thread_of(&edited);
        self.report.holds(
            "and it is still an answer",
            matches!(marked, Some(ThreadVm::Answer { .. })),
            marked,
        );

        // The newest answer goes, and what is said next stays in the thread.
        let slip = self.whisper("never mind that");
        self.ben.say(&ben_thread, &slip);
        let slipped = id(&self.next_of(&room, &ben));
        ana_thread.shows(&slip);
        self.ben.delete(&ben_thread, &ben_thread.key(&slip));
        let raw = self.next_of(&room, &ben);
        self.report.is(
            "the deletion reaches the server",
            &raw["type"],
            &json!("m.room.redaction"),
        );
        for (view, who) in [
            (&ana_thread, "Ana's thread"),
            (&ana_sees, "Ana's room"),
            (&ben_thread, "Ben's thread"),
            (&ben_sees, "Ben's room"),
        ] {
            let took = view.no_more(&slip);
            self.report.took(&format!("its words gone in {who}"), took);
            let lines = view.lines();
            let stays = lines.iter().any(|line| line.ends_with(": deleted"));
            let what = format!("{who} draws it as deleted, in its place");
            let events = json!({
                "root": root, "deleted": slipped, "deletion": raw["event_id"],
                "redacts": raw["content"]["redacts"], "drawn": lines,
            });
            self.report.holds(&what, stays, events);
        }
        let after = self.whisper("half past six it is");
        self.ana.say(&ana_thread, &after);
        let raw = self.next_of(&room, &ana);
        let under = relation(&raw)["m.in_reply_to"]["event_id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        self.is_in_thread(
            "said after the newest answer was deleted",
            &raw,
            &root,
            &under,
            true,
        );
        ben_thread.shows(&after);

        self.nothing_else("nothing else was sent", &room);
        let events = self.server.events(&room);
        let from = events
            .iter()
            .position(|event| id(event) == root)
            .unwrap_or(0);
        let astray: Vec<&Value> = events[from + 1..]
            .iter()
            .filter(|event| event["type"] == "m.room.encrypted")
            .filter(|event| {
                let kind = &relation(event)["rel_type"];
                kind != "m.thread" && kind != "m.replace"
            })
            .filter(|event| event["unsigned"].get("redacted_because").is_none())
            .collect();
        self.report.holds(
            "nothing meant for the thread went to the room",
            astray.is_empty(),
            &astray,
        );
        let read = |who: &str| -> Vec<String> {
            let asked = self.server.asked(mark, who).into_iter();
            asked
                .filter(|asked| is_receipt(&asked.path))
                .map(|asked| asked.path)
                .collect()
        };
        let receipts = [read(&ana), read(&ben)].concat();
        self.report.holds(
            "and nobody was told that anything is read",
            receipts.is_empty(),
            receipts,
        );
        for view in [ana_sees, ana_thread] {
            self.ana.close(view);
        }
        for view in [ben_sees, ben_thread] {
            self.ben.close(view);
        }
    }

    /// Step 4: Undo Send, and what is held over keeper's end and a deletion.
    fn what_is_held_survives(&mut self) {
        self.report
            .step("4. what is held for Undo, over keeper's end and a deletion");
        let room = self.group.clone();
        let (ana, ben) = (self.ana.id.clone(), self.ben.id.clone());
        self.ana.holds_for(HELD);
        let ana_sees = self.ana.open(&room);
        let ben_sees = self.ben.open(&room);

        let slip = self.whisper("the harbor master is a fool");
        self.ana.say(&ana_sees, &slip);
        let held = self.ana.held(&room);
        self.report.is(
            "what is sent is held",
            held.iter().map(|row| row.body.clone()).collect::<Vec<_>>(),
            vec![slip.clone()],
        );
        let back = self.ana.wait(self.ana.manager().cancel_held_send(
            &self.ana.platform(),
            &self.ana.account,
            &room,
            Some(ana_sees.id),
            &held[0].id,
        ));
        let back = back.expect("undone");
        self.report.is(
            "Undo gives it back as it was typed",
            back.line,
            slip.clone(),
        );
        self.report
            .is("and holds it no more", self.ana.held(&room).len(), 0);

        // A thread to answer in, and an answer to reply to.
        let question = self.whisper("who has the second key?");
        self.ben.say(&ben_sees, &question);
        let root = id(&self.next_of(&room, &ben));
        let thread = self.ben.open_thread(&ben_sees, &ben_sees.key(&question));
        let one = self.whisper("not me");
        self.ben.say(&thread, &one);
        let answer = id(&self.next_of(&room, &ben));
        let two = self.whisper("ask at the office");
        self.ben.say(&thread, &two);
        self.next_of(&room, &ben);

        // Ended with a reply held, down for longer than it is held, started again.
        let reply = self.whisper("then who was it?");
        self.ana.reply(&ana_sees, &ana_sees.key(&one), &reply);
        let begun = Instant::now();
        self.ana.end();
        let kept = registry::list_outbox_rows(&self.ana.data).expect("keeper's file");
        self.report
            .is("a reply is held as keeper ends at once", kept.len(), 1);
        std::thread::sleep(Duration::from_secs(u64::from(HELD)).saturating_sub(begun.elapsed()));
        self.nothing_else("nothing leaves while no keeper runs", &room);
        self.ana.open_keeper();
        let begun = Instant::now();
        self.ana.go_online();
        let raw = self.next_of(&room, &ana);
        self.report
            .took("sent after keeper started again", begun.elapsed());
        self.is_sealed(&raw);
        let newest = id(&raw);
        self.is_in_thread(
            "the held reply, made in the room",
            &raw,
            &root,
            &answer,
            false,
        );
        thread.shows(&reply);

        // The same, and what it answers deleted while no keeper runs.
        let ana_sees = self.ana.open(&room);
        let reply = self.whisper("the office is closed");
        self.ana.reply(&ana_sees, &ana_sees.key(&two), &reply);
        self.ana.end();
        self.ben.delete(&thread, &thread.key(&two));
        self.next_of(&room, &ben);
        self.ana.open_keeper();
        self.ana.go_online();
        let raw = self.next_of(&room, &ana);
        // What it answered is no more, so it is an answer like any other.
        let what = "a held reply to an answer deleted meanwhile";
        self.is_in_thread(what, &raw, &root, &newest, true);
        thread.shows(&reply);

        // And with keeper running, to a message of no thread.
        let ana_sees = self.ana.open(&room);
        let plain = self.whisper("I found a glove");
        self.ben.say(&ben_sees, &plain);
        let lost = id(&self.next_of(&room, &ben));
        let reply = self.whisper("is it blue?");
        self.ana.reply(&ana_sees, &ana_sees.key(&plain), &reply);
        self.ben.delete(&ben_sees, &ben_sees.key(&plain));
        self.next_of(&room, &ben);
        ana_sees.no_more(&plain);
        self.report
            .is("the reply is still held", self.ana.held(&room).len(), 1);
        let raw = self.next_of(&room, &ana);
        self.report.is(
            "a held reply to a deleted message of the room goes to the room",
            (
                &relation(&raw)["m.in_reply_to"]["event_id"],
                relation(&raw).get("rel_type"),
            ),
            (&json!(lost), None),
        );
        ben_sees.shows(&reply);

        std::thread::sleep(Duration::from_secs(2));
        self.report
            .is("nothing is held any more", self.ana.held(&room).len(), 0);
        self.nothing_else("each was sent once, and what was undone never", &room);
        let lines = ben_sees.lines();
        self.report.holds(
            "Ben never saw it",
            !lines.iter().any(|line| line.contains(&slip)),
            lines,
        );
        self.ana.holds_for(0);
        self.ana.close(ana_sees);
        for view in [ben_sees, thread] {
            self.ben.close(view);
        }
    }

    /// Step 5: the group renamed, its topic, somebody removed; an act without the
    /// right to it.
    fn the_group_is_changed(&mut self) {
        self.report
            .step("5. renamed, a topic, somebody removed, and an act refused");
        let room = self.group.clone();
        let (ana, ben, cy) = (self.ana.id.clone(), self.ben.id.clone(), self.cy.id.clone());
        let begun = Instant::now();
        let act = self
            .ana
            .manager()
            .rename_room(&self.ana.account, &room, RENAMED);
        let done = self.ana.wait(act);
        self.report
            .holds("Ana renames the group", done.is_ok(), sentence(&done));
        self.ben
            .chat("the new name", &room, |chat| chat.display_name == RENAMED);
        self.report
            .took("Ben's list of chats has the new name", begun.elapsed());
        let begun = Instant::now();
        let act = self
            .ana
            .manager()
            .room_set_topic(&self.ana.account, &room, TOPIC);
        let done = self.ana.wait(act);
        self.report
            .holds("Ana sets its topic", done.is_ok(), sentence(&done));
        let people = |of: &Person| {
            let reading = of.manager().room_people(&of.account, &room, None, false);
            of.wait(reading).expect("the room's people")
        };
        let topic = || (people(&self.ben).topic.as_deref() == Some(TOPIC)).then_some(());
        until("Ben has the topic", topic, || {
            format!("{:?}", people(&self.ben).topic)
        });
        self.report
            .took("Ben's details of the room have it", begun.elapsed());

        let seen = people(&self.ben);
        self.report.is(
            "Ben may do nothing of it, and is offered nothing",
            (
                seen.can_rename,
                seen.can_set_topic,
                seen.people.iter().any(|person| person.removable),
            ),
            (false, false, false),
        );
        let mark = self.server.mark_when_quiet(&ben);
        let manager = self.ben.manager();
        let account = &self.ben.account;
        let refused = [
            (
                "a new name",
                self.ben.wait(manager.rename_room(account, &room, "Ben's")),
            ),
            (
                "a topic",
                self.ben
                    .wait(manager.room_set_topic(account, &room, "Ben's")),
            ),
            (
                "removing Ana",
                self.ben.wait(manager.remove_person(account, &room, &ana)),
            ),
        ];
        for (what, refused) in refused {
            self.report.holds(
                &format!("asked for {what} all the same, keeper refuses it"),
                matches!(refused, Err(RoomActError::NotAsked(_))),
                sentence(&refused),
            );
        }
        self.asked_nothing("and asks the server nothing", mark, &ben);

        let sealed_with = |run: &Self| {
            let events = run.server.events(&room);
            let last = events.iter().rev().find(|event| {
                event["type"] == "m.room.encrypted" && event["sender"] == ana.as_str()
            });
            last.map(|event| event["content"]["session_id"].clone())
        };
        let before = sealed_with(self);
        let begun = Instant::now();
        let act = self
            .ana
            .manager()
            .remove_person(&self.ana.account, &room, &cy);
        let done = self.ana.wait(act);
        self.report
            .holds("Ana removes Cy", done.is_ok(), sentence(&done));
        self.report.is(
            "the server has it",
            self.server.membership(&room, &cy),
            "leave".to_owned(),
        );
        self.cy.no_chat("the group leaves Cy's chats", &room);
        self.report
            .took("Cy's list of chats has it no more", begun.elapsed());
        let gone = || {
            let there = people(&self.ben).people;
            there
                .iter()
                .all(|person| person.user_id != cy)
                .then_some(())
        };
        until("Ben sees that Cy is gone", gone, || {
            format!("{:#?}", people(&self.ben).people)
        });
        self.report.took("Ben's details have it", begun.elapsed());

        let ana_sees = self.ana.open(&room);
        let ben_sees = self.ben.open(&room);
        let after = self.whisper("only the two of us now");
        self.ana.say(&ana_sees, &after);
        let raw = self.next_of(&room, &ana);
        self.is_sealed(&raw);
        ben_sees.shows(&after);
        self.report.holds(
            "what is said next is sealed with a key Cy never had",
            Some(&raw["content"]["session_id"]) != before.as_ref(),
            before,
        );
        let hand = self.server.by_hand(&cy);
        let read = hand.may_read(&self.server, &format!("/rooms/{room}/event/{}", id(&raw)));
        self.report
            .holds("and the server does not hand it to Cy", read.0 >= 400, read);
        self.ana.close(ana_sees);
        self.ben.close(ben_sees);
    }

    /// Step 6: a bridge's room, as the sync alone tells of it, and a person's note.
    fn a_bridge_tells_of_its_room(&mut self) {
        self.report
            .step("6. a bridge's room, told by the sync alone");
        let ana = self.ana.id.clone();
        for name in [BOT, STAND_IN, OTHER] {
            self.server.register(name, "nobody signs in with it", false);
        }
        let dee_id = id_of(STAND_IN);
        self.server.call(&dee_id, "Dee Winter");
        self.server.call(&id_of(OTHER), "Gil Reed");
        let bot = self.server.by_hand(&id_of(BOT));
        let mut dee = self.server.by_hand(&dee_id);
        let portal = self.a_channel(&bot, CHANNEL, &dee);
        self.portal = portal.clone();

        // Invited and not in it: nobody told this device whose room it is.
        self.ana.chat("the bridge's invitation", &portal, |_| true);
        let mark = self.server.mark_when_quiet(&ana);
        let seen = self.ana.people(&portal, false);
        self.report.is(
            "of a room Ana is only invited to it is not known yet whose it is",
            (seen.settled, seen.network.clone(), offers(&seen)),
            (false, None, false),
        );
        for (what, refused) in self.ana.every_act(&portal, &self.ben.id, &dee_id) {
            self.report.holds(
                &format!("{what} is refused there"),
                refused.is_err(),
                sentence(&refused),
            );
        }
        self.asked_nothing("with no request", mark, &ana);

        // The bridge brings her in, as one with the person's own access does.
        let hand = self.server.by_hand(&ana);
        let joined = self.server.mark();
        let begun = Instant::now();
        hand.join(&self.server, &portal);
        let slack = Some("Slack".to_owned());
        self.ana
            .chat("the network's name on the chat", &portal, |chat| {
                chat.network == slack
            });
        self.report
            .took("a sync says it is Slack's", begun.elapsed());
        let what = "and Ana's keeper asked nothing about the room";
        let (mut asked, _) = but_members(self.server.asked(joined, &ana));
        asked.retain(|asked| asked.path.contains("/rooms/"));
        self.report.holds(what, asked.is_empty(), asked);
        // A second channel, which nobody opens and no note is about.
        let gil = self.server.by_hand(&id_of(OTHER));
        let quiet = self.a_channel(&bot, QUIET, &gil);
        hand.join(&self.server, &quiet);
        self.ana
            .chat("the second channel", &quiet, |chat| chat.network == slack);

        let seen = self.ana.people(&portal, false);
        self.report.is(
            "its details name the network and offer no change",
            (seen.settled, seen.network.clone(), offers(&seen)),
            (true, slack.clone(), false),
        );
        for (what, refused) in self.ana.every_act(&portal, &self.ben.id, &dee_id) {
            self.report.holds(
                &format!("{what} is refused, and says where it is done"),
                matches!(&refused, Err(RoomActError::NotAsked(why)) if why.contains("This room is Slack's")),
                sentence(&refused),
            );
        }
        let seen = self.ana.people(&self.group, false);
        self.report.is(
            "the group is known to be no bridge's, and is Ana's to change",
            (seen.settled, seen.network.clone(), offers(&seen)),
            (true, None, true),
        );
        let rooms = self.server.rooms().len();
        let making = self.ana.manager().create_room(
            &self.ana.account,
            "With Dee",
            std::slice::from_ref(&dee_id),
        );
        let refused = self.ana.wait(making);
        self.report.holds(
            "a group with a stand-in is refused, and says where it begins",
            matches!(&refused, Err(RoomActError::NotAsked(why)) if why.contains("begins in Slack")),
            sentence(&refused),
        );
        self.report
            .is("and no room is made", self.server.rooms().len(), rooms);

        self.a_persons_note(&portal, &quiet, joined);
        self.a_channels_thread(&portal, &mut dee);
        self.an_account_from_before();
    }

    /// A channel of Slack's as its bridge makes one: named, not encrypted, its state
    /// in it, `stand_in` there and Ana invited.
    fn a_channel(&self, bot: &Hand, name: &str, stand_in: &Hand) -> String {
        let room = bot.make_room(&self.server, name);
        let told = json!({
            "bridgebot": bot.user, "creator": bot.user,
            "protocol": { "id": "slackgo", "displayname": "Slack" },
            "channel": { "id": name, "displayname": name },
        });
        let key = format!("org.example.slack/{name}");
        bot.put_state(&self.server, &room, "m.bridge", &key, &told);
        bot.invite(&self.server, &room, &stand_in.user);
        stand_in.join(&self.server, &room);
        bot.invite(&self.server, &room, &self.ana.id);
        room
    }

    /// A person's note opened: the rooms its addresses lead to, asked of nobody. Two
    /// channels came since `joined`: `portal`, which Dee is in, and `quiet`, which no
    /// note is about. Who is in them keeper may read by itself meanwhile: once a room,
    /// and of the second as of the first.
    fn a_persons_note(&mut self, portal: &str, quiet: &str, joined: usize) {
        let ana = self.ana.id.clone();
        let handles = [
            "matrix:u/ben:example.org",
            "slack:T1/U2",
            "mailto:dee@example.org",
            "@nobody:example.org",
        ];
        let handles = handles.map(str::to_owned);
        let read = |of: &Person| {
            of.wait(of.manager().people_rooms(&of.platform(), &handles))
                .expect("the rooms of a note")
        };
        let names = |found: &HandleRoomsVm| -> Vec<(String, Option<String>)> {
            let rooms = found.rooms.iter();
            rooms
                .map(|room| (room.name.clone(), room.network.clone()))
                .collect()
        };
        let in_group = vec![(RENAMED.to_owned(), None)];
        let in_channel = vec![(CHANNEL.to_owned(), Some("Slack".to_owned()))];

        let mark = self.server.mark_when_quiet(&ana);
        let begun = Instant::now();
        let mut found = read(&self.ana);
        self.report.took("a person's note read", begun.elapsed());
        self.report.is(
            "Ben is met in the group",
            names(&found[0]),
            in_group.clone(),
        );
        // Opened again and again while keeper reads: one room, a pause, the next.
        let both = [portal, quiet];
        let read_by_itself = |run: &Self| {
            let (_, lists) = but_members(run.server.asked(joined, &ana));
            both.iter()
                .all(|room| lists.iter().any(|read| read == room))
        };
        let mut opened = 1;
        while begun.elapsed() < READING && !(names(&found[1]) == in_channel && read_by_itself(self))
        {
            self.report.quietly(
                "what is not known of Dee's address is counted, never told as none",
                names(&found[1]) == in_channel || found[1].unread > 0,
                &found[1],
            );
            std::thread::sleep(Duration::from_millis(100));
            found = read(&self.ana);
            opened += 1;
        }
        let what = format!("the note opened {opened} times meanwhile");
        self.report.took(&what, begun.elapsed());
        self.asked_nothing("opening it asked nothing", mark, &ana);
        let (mut asked, lists) = but_members(self.server.asked(joined, &ana));
        asked.retain(|asked| asked.path.contains("/rooms/"));
        self.report.holds(
            "and no room was asked about but once, for its people",
            asked.is_empty(),
            asked,
        );
        self.report.holds(
            "keeper read by itself who is in both channels, also the one of no note",
            both.iter()
                .all(|room| lists.iter().any(|read| read == room)),
            json!({ "channels": both, "read": lists }),
        );
        self.report.holds(
            "and Dee is met in the channel, though nobody opened that",
            names(&found[1]) == in_channel,
            json!({
                "handle": handles[1], "answer": found[1], "room": portal,
                "m.room.name": CHANNEL, "joined": [id_of(BOT), id_of(STAND_IN), ana],
            }),
        );
        let address = address_of(portal);
        let mark = self.server.mark_when_quiet(&ana);
        let manager = self.ana.manager();
        let at = self
            .ana
            .wait(manager.rooms_at(std::slice::from_ref(&address)));
        self.report
            .is("the room's address leads to it", at[0].rooms.len(), 1);
        self.asked_nothing("and asks nothing either", mark, &ana);

        // Once the rooms' details were open, keeper has read who is in them.
        for room in both {
            self.ana.people(room, true);
        }
        let mark = self.server.mark_when_quiet(&ana);
        let found = read(&self.ana);
        self.report.is(
            "with its people read, Dee is met in Slack's channel, the others nowhere",
            found.iter().map(names).collect::<Vec<_>>(),
            vec![in_group, in_channel, vec![], vec![]],
        );
        let doubts = found.iter().map(|one| (one.unread, one.unproven));
        self.report.is(
            "and nothing is left in doubt",
            doubts.collect::<Vec<_>>(),
            vec![(0, 0); 4],
        );
        let asked = self.server.asked(mark, &ana);
        self.report
            .holds("again with no request", asked.is_empty(), asked);
    }

    /// A thread of the bridge's room, which is not encrypted: what a bridge reads.
    fn a_channels_thread(&mut self, room: &str, dee: &mut Hand) {
        let ana = self.ana.id.clone();
        let mut say = |said: &str| {
            self.said.push(said.to_owned());
            said.to_owned()
        };
        let [question, first, reply, file] = [
            "a barge lies across the entry",
            "which pier?",
            "leave it to the pilot",
            "the pilot's number",
        ]
        .map(&mut say);
        let root = dee.say(
            &self.server,
            room,
            &json!({ "msgtype": "m.text", "body": question }),
        );
        let ana_sees = self.ana.open(room);
        let thread = self.ana.open_thread(&ana_sees, &ana_sees.key(&question));
        self.ana.say(&thread, &first);
        let raw = self.next_of(room, &ana);
        self.report.is(
            "in Slack's channel the server holds Ana's words as they are",
            (&raw["type"], &raw["content"]["body"]),
            (&json!("m.room.message"), &json!(first)),
        );
        self.is_in_thread("an answer to a channel's message", &raw, &root, &root, true);
        let of_dee = dee.say(
            &self.server,
            room,
            &json!({
                "msgtype": "m.text", "body": "the middle one",
                "m.relates_to": {
                    "rel_type": "m.thread", "event_id": root,
                    "is_falling_back": true, "m.in_reply_to": { "event_id": id(&raw) },
                },
            }),
        );
        let middle = "the middle one".to_owned();
        self.said.push(middle.clone());
        thread.shows(&middle);
        self.ana.reply(&ana_sees, &ana_sees.key(&middle), &reply);
        let raw = self.next_of(room, &ana);
        self.is_in_thread(
            "a reply to Dee's answer, made in the room",
            &raw,
            &root,
            &of_dee,
            false,
        );
        self.report.is(
            "it calls Dee, whom it answers",
            &raw["content"]["m.mentions"]["user_ids"],
            &json!([dee.user]),
        );
        self.ana
            .attach(&ana_sees, "pilot.txt", &file, Some(&ana_sees.key(&middle)));
        let raw = self.next_of(room, &ana);
        self.report.is(
            "a file is one",
            &raw["content"]["msgtype"],
            &json!("m.file"),
        );
        self.is_in_thread("a file under a reply to it", &raw, &root, &of_dee, false);
        for event in self.server.events(room) {
            if event["sender"] == dee.user.as_str() {
                self.met.insert(id(&event));
            }
        }
        self.nothing_else("and nothing else was sent there", room);
        for view in [ana_sees, thread] {
            self.ana.close(view);
        }
    }

    /// An account synced before keeper asked for a bridge's state.
    fn an_account_from_before(&mut self) {
        let mut eli = Person::new(self.world, &self.server, "eli", "Eli Tarn");
        let address = self.server.address();
        eli.open_keeper();
        let password = eli.password.clone();
        eli.sign_in(&address, &password).expect("Eli signed in");
        eli.quit();
        let hand = self.server.by_hand(&eli.id);
        let circle = hand.make_room(&self.server, CIRCLE);
        eli.sync_as_before(&address);

        self.server.down();
        eli.open_keeper();
        eli.follow();
        let seen = eli.people(&circle, false);
        self.report.is(
            "a room synced before keeper asked: not known yet, with no server there",
            (seen.settled, seen.network.clone(), offers(&seen)),
            (false, None, false),
        );
        let refused = eli.wait(eli.manager().rename_room(&eli.account, &circle, "mine"));
        self.report.holds(
            "an act on it is refused and says so",
            sentence(&refused).contains("does not know yet"),
            sentence(&refused),
        );
        self.server.up();
        let begun = Instant::now();
        let known = || {
            let seen = eli.people(&circle, false);
            (seen.settled && offers(&seen)).then_some(())
        };
        until("it is known once a sync came", known, || {
            format!("{:#?}", eli.people(&circle, false))
        });
        self.report.took(
            "known and Eli's to change, once the server is back",
            begun.elapsed(),
        );
        let asked = self.server.asked(0, &eli.id);
        let state: Vec<_> = asked
            .iter()
            .filter(|asked| asked.path.contains("/state"))
            .collect();
        self.report
            .holds("nobody was asked for its state", state.is_empty(), state);
        // Another program's sync left a token of its own in his store, which Synapse
        // refuses: his encryption's sync ends and begins anew all the time. A stop that
        // meets a beginning was lost for good once, so he closes keeper again and again.
        let mut slowest = Duration::ZERO;
        for n in 0..10 {
            let begun = Instant::now();
            eli.quit();
            slowest = slowest.max(begun.elapsed());
            eli.open_keeper();
            eli.follow();
            std::thread::sleep(Duration::from_millis(100 + 13 * n));
        }
        eli.quit();
        self.report
            .took("the slowest of ten times keeper was closed", slowest);
        self.report.holds(
            "none waited for a sync that did not stop",
            slowest < Duration::from_secs(5),
            slowest,
        );
        self.ana.until_online();
        self.ben.until_online();
    }

    /// Step 7: nobody is told that something is read before a window asks for it.
    fn nothing_is_read_unasked(&mut self) {
        self.report
            .step("7. what is read is said only when a window in front asks");
        let room = self.group.clone();
        let (ana, ben) = (self.ana.id.clone(), self.ben.id.clone());
        self.report.is(
            "in all the run so far the server was told of nothing read",
            self.server.receipts(),
            Vec::<Receipt>::new(),
        );
        let ben_sees = self.ben.open(&room);
        let ana_sees = self.ana.open(&room);
        let question = self.whisper("is the kettle on?");
        self.ben.say(&ben_sees, &question);
        self.next_of(&room, &ben);
        let key = ana_sees.key(&question);
        let thread = self.ana.open_thread(&ana_sees, &key);
        let answer = self.whisper("in a minute");
        let ben_thread = self.ben.open_thread(&ben_sees, &ben_sees.key(&question));
        self.ben.say(&ben_thread, &answer);
        let newest = id(&self.next_of(&room, &ben));
        thread.shows(&answer);
        ana_sees.shows(&answer);
        std::thread::sleep(Duration::from_secs(2));
        self.report.is(
            "the room and its thread, open and drawn, say nothing",
            self.server.receipts(),
            vec![],
        );

        let read = |run: &Self, view: Option<u64>| {
            let manager = run.ana.manager();
            run.ana
                .wait(manager.mark_room_read(&run.ana.platform(), &run.ana.account, &room, view))
        };
        let begun = Instant::now();
        read(self, Some(ana_sees.id)).expect("read");
        let told = Receipt {
            kind: "m.read".to_owned(),
            user: ana.clone(),
            event: newest.clone(),
        };
        let come = || (!self.server.receipts().is_empty()).then_some(());
        until("a receipt", come, || "none".to_owned());
        self.report.is(
            "the room's view in front says it once, of the newest message",
            self.server.receipts(),
            vec![told],
        );
        let (_, _) = ben_sees.until("Ana among those who read it", |items| {
            items.iter().find_map(|item| match item {
                TimelineItemVm::Message { readers, .. } if readers.contains(&ana) => Some(()),
                _ => None,
            })
        });
        self.report.took("and Ben sees it", begun.elapsed());

        let manager = self.ana.manager();
        let hidden =
            manager.incognito_set_chat(&self.ana.platform(), &self.ana.account, &room, Some(true));
        hidden.expect("Incognito for this chat");
        let more = self.whisper("it whistles");
        self.ben.say(&ben_sees, &more);
        let newest = id(&self.next_of(&room, &ben));
        ana_sees.shows(&more);
        read(self, Some(ana_sees.id)).expect("read");
        let private = || {
            let receipts = self.server.receipts();
            receipts
                .iter()
                .any(|receipt| receipt.kind == "m.read.private" && receipt.event == newest)
                .then_some(())
        };
        until("a private receipt", private, || {
            format!("{:#?}", self.server.receipts())
        });
        let public: Vec<Receipt> = self
            .server
            .receipts()
            .into_iter()
            .filter(|receipt| receipt.kind == "m.read")
            .collect();
        self.report.holds(
            "in Incognito only Ana's own devices are told",
            public.iter().all(|receipt| receipt.event != newest),
            public,
        );

        let closed = ana_sees.id;
        self.ana.close(ana_sees);
        let mark = self.server.mark_when_quiet(&ana);
        let refused = read(self, Some(closed));
        self.report.holds(
            "a closed view says nothing",
            refused.is_err(),
            format!("{refused:?}"),
        );
        self.asked_nothing("and asks nothing", mark, &ana);
        self.ana.close(thread);
        for view in [ben_sees, ben_thread] {
            self.ben.close(view);
        }
    }

    /// Step 8: a program leaves a draft; only the person sends it, and it goes as the
    /// person read it.
    fn a_programs_draft_is_the_persons_to_send(&mut self) {
        self.report.step("8. a program's draft, sent by the person");
        let room = self.group.clone();
        let (ana, account) = (self.ana.id.clone(), self.ana.account.clone());
        let address = address_of(&room);
        let ben_sees = self.ben.open(&room);
        let mut service = Service::new(self.world, &self.ana);
        let begun = Instant::now();
        service.up();
        self.report
            .took("keeperd up on Ana's data folder", begun.elapsed());

        for words in [
            "The mast is mended",
            "Shall we sail",
            DISCARDED,
            "Taken back in time",
        ] {
            self.whisper(words);
        }
        // With what a person would not see: they read it plain, and that is what goes.
        let typed = "The mast is mended.\r\n\r\n\r\n\r\nShall we sail\u{200b} on Friday?";
        let mark = self.server.mark_when_quiet(&ana);
        let draft = |service: &Service, text: &str| -> (bool, String) {
            service.cli(&[
                "messages", "draft", "--room", &address, "--text", text, "--from", "ship-bot",
            ])
        };
        // As keeper comes, no program reaches it, and one that does changes nothing.
        for (change, why) in [
            (json!({}), "the socket is off"),
            (json!({ "enabled": true }), "writes are refused"),
        ] {
            service.ask("wire.settings_set", &change);
            let (done, said) = draft(&service, DISCARDED);
            self.report.holds(
                &format!("while {why}, a program leaves nothing"),
                !done && service.drafts().is_empty(),
                said,
            );
        }
        // Even where the person lets programs change things at once, it only waits.
        service.ask("wire.settings_set", &json!({ "writes": "apply" }));
        let begun = Instant::now();
        let (done, said) = draft(&service, typed);
        self.report
            .took("keeper-cli messages draft", begun.elapsed());
        let answer: Value = serde_json::from_str(&said).unwrap_or(Value::Null);
        let left = answer["draft"].as_str().unwrap_or_default().to_owned();
        self.report.holds(
            "a program is told that its draft waits, and no more",
            done && answer == json!({ "draft": left, "state": "waiting" }) && left.len() == 26,
            said,
        );
        let waiting = service.drafts();
        self.report.is("the person has one draft", waiting.len(), 1);
        let kept = waiting[0].clone();
        let shown = kept["text"].as_str().unwrap_or_default().to_owned();
        self.report.is(
            "in plain words, with who left it and by which door",
            (shown.as_str(), &kept["from"], &kept["door"], &kept["room"]),
            (
                "The mast is mended.\n\n\nShall we sail on Friday?",
                &json!("ship-bot"),
                &json!("cli"),
                &json!(address),
            ),
        );
        for door in [Door::Cli, Door::Mcp] {
            let read = service.knock(door, "messages.drafts");
            self.report.holds(
                &format!("no program reads what waits, by {door:?}"),
                read.as_ref()
                    .is_err_and(|error| error.code == Code::NotFound),
                &read,
            );
        }
        service.down();
        service.up();
        self.report.is(
            "it waits still after keeperd started again",
            service.drafts(),
            vec![kept.clone()],
        );
        std::thread::sleep(Duration::from_secs(2));
        self.nothing_else("nothing of it was sent", &room);
        self.asked_nothing("nor was the server asked anything", mark, &ana);

        // Send, as Approvals does it: the room looked up again, begun, sent, told.
        let platform = self.ana.platform();
        let addresses = std::slice::from_ref(&address);
        let at = self.ana.wait(self.ana.manager().rooms_at(addresses));
        let at: Vec<(&str, &str)> = at[0]
            .rooms
            .iter()
            .map(|at| (at.account_id.as_str(), at.room_id.as_str()))
            .collect();
        self.report.is(
            "its address leads to the group",
            at,
            vec![(account.as_str(), room.as_str())],
        );
        let hold = service.settle(&left, "sending", None);
        self.report
            .holds("keeper lets one begin to send it", hold.is_some(), &hold);
        let send = |run: &Self, address: &str, text: &str| {
            let manager = run.ana.manager();
            run.ana
                .wait(manager.send_drafted(&platform, address, &account, &room, text))
        };
        let astray = send(self, &address_of(&self.portal), &shown);
        self.report.holds(
            "it goes nowhere but where its address leads",
            astray.is_err(),
            &astray,
        );
        self.nothing_else("and still nothing was sent", &room);
        let begun = Instant::now();
        send(self, &address, &shown).expect("sent");
        ben_sees.shows(&shown);
        self.report.took(
            "sent, and read by Ben word for word as Ana read it",
            begun.elapsed(),
        );
        let raw = self.next_of(&room, &ana);
        self.is_sealed(&raw);
        service.settle(&left, "sent", hold.as_deref());
        self.report
            .is("it waits no more", service.drafts().len(), 0);

        let (done, said) = draft(&service, DISCARDED);
        self.report.holds("another is left", done, said);
        let other = id_in(&service.drafts());
        service.settle(&other, "discarded", None);
        self.report.is("and discarded", service.drafts().len(), 0);

        // One the person takes back while it is held for Undo.
        let words = "Taken back in time.";
        let (done, said) = draft(&service, words);
        self.report.holds("a third is left", done, said);
        let third = id_in(&service.drafts());
        self.ana.holds_for(HELD);
        let hold = service.settle(&third, "sending", None);
        send(self, &address, words).expect("held");
        service.settle(&third, "sent", hold.as_deref());
        let held = self.ana.held(&room);
        self.report
            .is("sent, it is held for Undo as any message", held.len(), 1);
        let manager = self.ana.manager();
        let back = manager.cancel_held_send(&platform, &account, &room, None, &held[0].id);
        let back = self.ana.wait(back).expect("undone");
        self.report
            .is("and Undo gives it back", back.line.as_str(), words);
        self.ana.holds_for(0);
        std::thread::sleep(Duration::from_secs(2));
        self.nothing_else("one message was sent of the three", &room);
        let clear = found_in(&self.world.server, &self.whispered);
        self.report.holds(
            "the server has no word of any of them",
            clear.is_empty(),
            clear,
        );
        service.down();
        let left = found_in(&self.ana.data, &[DISCARDED.to_owned()]);
        self.report.holds(
            "what the person discarded is in no file, not even as deleted bytes",
            left.is_empty(),
            left,
        );
        self.ben.close(ben_sees);
    }

    /// Step 9: what Ana types and does not send, by the call her composer makes a second
    /// after the last key. In the encrypted group none of it leaves; in the bridge's
    /// channel, which is not encrypted, it follows her to her other devices.
    fn what_is_typed_stays_here(&mut self) {
        self.report.step("9. what is typed and not sent");
        let (group, channel) = (self.group.clone(), self.portal.clone());
        let (ana, account) = (self.ana.id.clone(), self.ana.account.clone());
        let typed = self.whisper("half a thought about the lamp");
        let open = "half a word for the channel".to_owned();
        self.said.push(open.clone());
        let mark = self.server.mark_when_quiet(&ana);
        let mirror = |room: &str, text: &str| {
            let mirroring = self.ana.manager().mirror_draft(&account, room, text);
            self.ana.wait(mirroring).expect("the page's call");
        };
        mirror(&group, &typed);
        mirror(&channel, &open);
        std::thread::sleep(Duration::from_secs(2));
        self.report.is(
            "the server holds what was typed in the channel, and no other draft",
            self.server.drafts(&ana),
            vec![(channel.clone(), open)],
        );
        let asked = self.server.asked(mark, &ana);
        let drafts = asked.iter().filter(|asked| asked.path.contains("draft"));
        let drafts: Vec<_> = drafts.map(|asked| asked.path.clone()).collect();
        self.report.holds(
            "it was not even told that something is typed in the group",
            drafts.len() == 1 && !drafts[0].contains(group.trim_start_matches('!')),
            drafts,
        );
        let clear = found_in(&self.world.server, &[typed]);
        self.report.holds(
            "and no file of the server's has a word of it",
            clear.is_empty(),
            clear,
        );
        for room in [&group, &channel] {
            let clearing = self.ana.manager().clear_draft_mirror(&account, room);
            self.ana.wait(clearing).expect("the page's call");
        }
        let held = self.server.drafts(&ana);
        let empty = held.iter().all(|(_, draft)| draft.is_empty());
        self.report
            .holds("once it is sent, the server's is empty", empty, held);
    }

    /// Step 10: signing out, and what stays in the data folder.
    fn signing_out_leaves_nothing(&mut self) {
        self.report.step("10. signing out");
        let room = self.group.clone();
        let (ana, account) = (self.ana.id.clone(), self.ana.account.clone());
        let platform = self.ana.platform();
        // Three things nobody sent: a draft, a held answer and a held file.
        let unsent = [
            "the draft of a letter",
            "an answer nobody undid",
            "the bytes of a held file",
        ]
        .map(str::to_owned);
        self.whispered.extend(unsent.iter().cloned());
        let view = self.ana.open(&room);
        self.ana.holds_for(60);
        registry::set_draft(&self.ana.data, &account, &room, &unsent[0], 1).expect("the draft");
        self.ana.reply(&view, &view.key("it whistles"), &unsent[1]);
        self.ana.attach(&view, "held.txt", &unsent[2], None);
        let held = self.ana.held(&room);
        self.report
            .is("two sends are held and a draft is kept", held.len(), 2);
        let staged = found_in(&self.ana.data.join("outbox-files"), &unsent);
        self.report.is("the held file has a copy", staged.len(), 1);
        let found = self.palette(RENAMED);
        self.report.is("the palette finds the group", found, 1);

        let mark = self.server.mark_when_quiet(&ana);
        let begun = Instant::now();
        self.ana
            .wait(self.ana.manager().sign_out(&platform, &account, None))
            .expect("signed out");
        self.report.took("signed out", begun.elapsed());
        self.report.is(
            "the system keeps no secret of it",
            self.ana.secrets(),
            Vec::<String>::new(),
        );

        // What a page may still ask for, late: nothing of it writes anything back.
        let manager = self.ana.manager();
        let undone =
            self.ana
                .wait(manager.cancel_held_send(&platform, &account, &room, None, &held[0].id));
        self.report.holds(
            "an Undo that comes late gives nothing back",
            undone.as_ref().is_ok_and(|back| back.line.is_empty()) || undone.is_err(),
            &undone,
        );
        let said = self.ana.wait(manager.send_text(
            &platform,
            &account,
            &room,
            view.id,
            "late",
            MessageKind::Text,
            "late",
        ));
        self.report
            .holds("a Send that comes late is refused", said.is_err(), &said);
        let saved = registry::set_draft(&self.ana.data, &account, &room, &unsent[0], 2);
        self.report.holds(
            "and so is a composer's last save",
            saved.is_err(),
            format!("{saved:?}"),
        );
        std::thread::sleep(Duration::from_secs(3));

        let mut left: Vec<String> = Vec::new();
        for file in files(&self.ana.data) {
            let below = file
                .strip_prefix(&self.ana.data)
                .expect("below")
                .display()
                .to_string();
            left.push(below);
        }
        let of_the_account = |path: &String| path.starts_with("accounts/");
        self.report.holds(
            "nothing is left of the account's own store",
            !left.iter().any(of_the_account),
            &left,
        );
        // The archive of what was said stays by the person's choice (FR-6); what was
        // never said is not in it.
        let names: Vec<String> = [GROUP, RENAMED, TOPIC, CHANNEL, QUIET]
            .map(str::to_owned)
            .to_vec();
        let archive = |found: &Vec<String>| -> Vec<String> {
            found
                .iter()
                .filter(|line| line.contains("/archive.db"))
                .cloned()
                .collect()
        };
        let rows = rows_holding(&self.ana.data, &[unsent.to_vec(), names.clone()].concat());
        self.report.holds(
            "no row outside the archive has what was not sent, or a room's name",
            rows.is_empty(),
            rows,
        );
        let rows = rows_holding(&self.ana.data, &[account.clone(), room.clone()]);
        self.report.holds(
            "no row outside the archive is about the account or a room of it",
            rows.is_empty(),
            rows,
        );
        let staged = left.iter().filter(|path| path.starts_with("outbox-files"));
        let staged: Vec<&String> = staged.collect();
        self.report
            .holds("no file of a held send is left", staged.is_empty(), staged);
        let words = found_in(&self.ana.data, &unsent);
        let kept = archive(&words);
        self.report.holds(
            "the archive never had what was not sent",
            kept.is_empty(),
            kept,
        );
        self.report.holds(
            "and no database has it, not even as bytes it forgot",
            words.is_empty(),
            words,
        );
        let mut named = found_in(&self.ana.data, &names);
        named.retain(|line| !line.contains("/archive.db"));
        self.report.holds(
            "no file outside the archive has a room's name",
            named.is_empty(),
            named,
        );
        let found = self.palette(RENAMED);
        self.report
            .is("the palette finds none of its rooms", found, 0);
        // And the archive goes when the person says so.
        let purge = self.ana.manager().delete_account_archive(&account);
        self.ana.wait(purge).expect("the archive deleted");
        let left = found_in(&self.ana.data, &self.whispered);
        self.report.holds(
            "the archive deleted, no word of any message is in any file",
            left.is_empty(),
            left,
        );

        self.nothing_else("and nothing that was held was sent", &room);
        let mut asked = self.server.asked(mark, &ana);
        asked.retain(|asked| !asked.path.contains("/room_keys/keys"));
        self.report.holds(
            "signing out gives the backup the last keys, and asks the server nothing else",
            asked.is_empty(),
            asked,
        );

        // The same person comes back, and the key they were given opens the past.
        let password = self.ana.password.clone();
        let address = self.server.address();
        self.ana.holds_for(0);
        self.ana
            .sign_in(&address, &password)
            .expect("Ana signed in again");
        self.ana.go_online();
        self.ana.chat("the group is listed again", &room, |_| true);
        let view = self.ana.open(&room);
        let incomplete = || (self.ana.backup() == Some(BackupStatus::Incomplete)).then_some(());
        until("the backup asks for its key", incomplete, || {
            format!("{:?}", self.ana.backup())
        });
        let begun = Instant::now();
        let key = self.recovery[0].clone();
        self.ana
            .wait(self.ana.manager().backup_restore(&self.ana.account, &key))
            .expect("restored");
        let whole = || (self.ana.backup() == Some(BackupStatus::Enabled)).then_some(());
        until("the backup is on", whole, || {
            format!("{:?}", self.ana.backup())
        });
        view.until("every message read", |_| {
            let lines = view.lines();
            let sealed = lines.iter().any(|line| line.ends_with("cannot be read"));
            (!sealed && lines.iter().any(|line| line.contains("it whistles"))).then_some(())
        });
        self.report.took(
            "the recovery key opens all that was said before",
            begun.elapsed(),
        );
        self.ana.close(view);
    }

    /// How many chats Ana's palette finds for `name`.
    fn palette(&self, name: &str) -> usize {
        let manager = self.ana.manager();
        let mode = PaletteMode::Default;
        let asking = manager.palette_query(name, mode, false, false, false, false, false, &[]);
        self.ana.wait(asking).chats.len()
    }

    /// The logs of everything above: at the level a person's keeper has, and at
    /// keeper's most talkative.
    fn the_logs_hold_no_words(&mut self) {
        self.report.step("the logs of all of it");
        for person in [&mut self.ana, &mut self.ben, &mut self.cy] {
            person.quit();
        }
        let mut words: Vec<(&str, Vec<String>)> = vec![
            (
                "a word of any message",
                [self.whispered.clone(), self.said.clone()].concat(),
            ),
            (
                "a name or topic of a room",
                [GROUP, RENAMED, TOPIC, CHANNEL, QUIET, CIRCLE]
                    .map(str::to_owned)
                    .to_vec(),
            ),
            (
                "a person's name",
                [&self.ana, &self.ben, &self.cy]
                    .map(|person| person.called.clone())
                    .into_iter()
                    .chain(["Dee Winter", "Eli Tarn", "Gil Reed"].map(str::to_owned))
                    .collect(),
            ),
            (
                "a file's name",
                ["list.txt", "paper.txt", "pilot.txt", "held.txt"]
                    .map(str::to_owned)
                    .to_vec(),
            ),
        ];
        let people = [&self.ana, &self.ben, &self.cy];
        let mut secrets: Vec<String> = people
            .iter()
            .map(|person| person.password.clone())
            .collect();
        secrets.extend(self.recovery.iter().cloned());
        for session in people.iter().flat_map(|person| person.secret_values()) {
            let session: Value = serde_json::from_str(&session).unwrap_or(Value::Null);
            secrets.extend(session["access_token"].as_str().map(str::to_owned));
        }
        self.report
            .is("each session was there to look for", secrets.len(), 9);
        words.push(("a password, token or recovery key", secrets));
        for log in [KEEPER_LOG, TRACE_LOG, "keeperd-1.log", "keeperd-2.log"] {
            let at = self.world.logs.join(log);
            for (what, words) in &words {
                let found = found_in(&at, words);
                self.report.holds(
                    &format!("{log} holds no {}", what.trim_start_matches("a ")),
                    found.is_empty(),
                    found,
                );
            }
            let text = std::fs::read_to_string(&at).unwrap_or_default();
            let rooms = [&self.group, &self.portal];
            // An act on a room or its people says that it was done, or why not.
            let acts = text
                .lines()
                .filter(|line| line.contains(" keeper_core::account::rooms: "));
            let named: Vec<&str> = acts
                .filter(|line| {
                    line.contains(":example.org")
                        || rooms.iter().any(|room| line.contains(room.as_str()))
                })
                .collect();
            self.report.holds(
                &format!("{log} says of no act which room or whom it was about"),
                named.is_empty(),
                named,
            );
            let naming = |own: bool| {
                let lines = text
                    .lines()
                    .filter(|line| rooms.iter().any(|room| line.contains(room.as_str())));
                lines
                    .filter(|line| line.contains(" keeper_") == own)
                    .count()
            };
            let (own, sdk) = (naming(true), naming(false));
            self.report.say(&format!(
                "  ..  {log}: a room's id in {own} lines of keeper's own and {sdk} of the SDK's"
            ));
        }
    }
}

/// `person` says `said` in a room they are only invited to: that is how keeper joins
/// it. It is sent, and never drawn as failed: a sync that was under way during the
/// join says once more that they are only invited.
#[track_caller]
fn answers_an_invitation(report: &mut Report, person: &Person, view: &View, said: &str) {
    person.say(view, said);
    let (sent, _) = view.until("the answer sent, or failed", |items| {
        items.iter().find_map(|item| match item {
            TimelineItemVm::Message {
                body, send_state, ..
            } if body == said => match send_state {
                Some(SendState::Failed) => Some(false),
                None | Some(SendState::Sent) => Some(true),
                Some(SendState::Sending) => None,
            },
            _ => None,
        })
    });
    let what = format!("{} answers an invitation, and that is sent", person.called);
    report.holds(&what, sent, view.lines());
}

/// Whether the details of a room offer any change.
fn offers(seen: &RoomPeopleVm) -> bool {
    let removes = seen.people.iter().any(|person| person.removable);
    seen.can_invite || seen.can_rename || seen.can_set_topic || removes
}

/// The id of the one draft that waits.
#[track_caller]
fn id_in(waiting: &[Value]) -> String {
    assert_eq!(waiting.len(), 1, "one draft waits: {waiting:#?}");
    waiting[0]["id"].as_str().unwrap_or_default().to_owned()
}

/// `room`'s address, as a session's README writes it.
fn address_of(room: &str) -> String {
    format!("matrix:roomid/{}", room.trim_start_matches('!'))
}

/// The rows of keeper's own databases below `data`, the archive's left out, that
/// hold one of `words`: which table, and which word.
fn rows_holding(data: &Path, words: &[String]) -> Vec<String> {
    let mut found = Vec::new();
    let databases = files(data).into_iter().filter(|file| {
        file.extension().is_some_and(|kind| kind == "db") && !file.ends_with("archive.db")
    });
    for file in databases {
        let database = rusqlite::Connection::open(&file).expect("a database of keeper's");
        let mut tables = database
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
            .expect("its tables");
        let tables: Vec<String> = tables
            .query_map([], |row| row.get(0))
            .expect("its tables")
            .flatten()
            .collect();
        for table in tables {
            let mut all = database
                .prepare(&format!("SELECT * FROM \"{table}\""))
                .expect("a table");
            let columns = all.column_count();
            let mut rows = all.query([]).expect("its rows");
            while let Ok(Some(row)) = rows.next() {
                for at in 0..columns {
                    let held = match row.get_ref(at) {
                        Ok(
                            rusqlite::types::ValueRef::Text(held)
                            | rusqlite::types::ValueRef::Blob(held),
                        ) => String::from_utf8_lossy(held).into_owned(),
                        _ => continue,
                    };
                    let of = words.iter().filter(|word| held.contains(word.as_str()));
                    found.extend(of.map(|word| format!("{word:?} in {}: {table}", file.display())));
                }
            }
        }
    }
    found
}

/// A message, an edit or a deletion, encrypted or not.
fn says_something(event: &Value) -> bool {
    let kinds = ["m.room.encrypted", "m.room.message", "m.room.redaction"];
    kinds.iter().any(|kind| event["type"] == *kind)
}

fn is_receipt(path: &str) -> bool {
    path.contains("/receipt/") || path.contains("/read_markers")
}
