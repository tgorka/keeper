//! The run, step by step.

use std::collections::HashSet;
use std::path::Path;
use std::time::{Duration, Instant};

use keeper_core::account::rooms::RoomActError;
use keeper_core::error::{AuthError, CoreError};
use keeper_core::registry;
use keeper_core::vm::{BackupStatus, ThreadVm, TimelineItemVm};
use serde_json::{json, Value};

use crate::homeserver::Homeserver;
use crate::person::{Person, View};
use crate::world::{found_in, until, Report, World};

/// The group everything encrypted happens in, by its first name and its second.
const GROUP: &str = "Harbor plan";
const RENAMED: &str = "Harbor plan for the autumn";
const TOPIC: &str = "Who opens the lock gate, and when";

/// Seconds keeper holds what is sent, where a step says that it does: long enough
/// for a keeper to end and start in it on a busy machine.
const HELD: u16 = 12;

pub fn run(world: &World, synapse: &Path, port: u16) {
    let mut run = Run::begin(world, synapse, port);
    run.encryption_is_set_up();
    run.a_group_is_made();
    run.a_thread_is_answered();
    run.what_is_held_survives();
    run.the_group_is_changed();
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
    fn begin(world: &'a World, synapse: &Path, port: u16) -> Self {
        let mut report = Report::new(world);
        report.step("a server of the run's own, and three people on it");
        let begun = Instant::now();
        let server = Homeserver::start(world, synapse, port);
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
        self.ben.say(&ben_sees, &answer);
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
        self.cy.say(&cy_sees, &third);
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
        let mark = self.server.mark();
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
            if who.ends_with("room") {
                self.report.holds(&what, stays, lines);
                continue;
            }
            let events = json!({
                "root": root, "deleted": slipped, "deletion": raw["event_id"],
                "redacts": raw["content"]["redacts"], "drawn": lines,
            });
            let fixed_by = "companion/people-held";
            self.report.should_hold(&what, fixed_by, stays, events);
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
        let mark = self.server.mark();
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
        let asked = self.server.asked(mark, &ben);
        self.report
            .holds("and asks the server nothing", asked.is_empty(), asked);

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
}

/// A message, an edit or a deletion, encrypted or not.
fn says_something(event: &Value) -> bool {
    let kinds = ["m.room.encrypted", "m.room.message", "m.room.redaction"];
    kinds.iter().any(|kind| event["type"] == *kind)
}

fn is_receipt(path: &str) -> bool {
    path.contains("/receipt/") || path.contains("/read_markers")
}
