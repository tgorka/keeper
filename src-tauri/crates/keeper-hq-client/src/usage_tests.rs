//! The tokens of a domain's answers over a real replica file (graph-modules E05 S4): `ana`'s conversations
//! with `nixi` and `wren`, on a device two hours ahead of UTC.

use std::path::PathBuf;
use std::sync::Arc;

use chrono::{FixedOffset, MappedLocalTime, NaiveDateTime};
use keeper_ports::{ReplicaSpec, RowOp, Unit};
use keeper_replica::SyncularReplica;
use serde_json::json;

use super::*;

struct World {
    _dir: tempfile::TempDir,
    path: PathBuf,
    source: Source,
}

fn upsert(table: &str, row: Value) -> RowOp {
    let Value::Object(values) = row else {
        panic!("a row is an object");
    };
    RowOp::Upsert {
        table: table.to_owned(),
        values,
        base_version: None,
    }
}

/// `2026-12-23 14:30` as the device's clock shows it.
fn at(clock: &str) -> DateTime<FixedOffset> {
    let zone = FixedOffset::east_opt(2 * 3_600).expect("an offset");
    let clock = NaiveDateTime::parse_from_str(clock, "%Y-%m-%d %H:%M").expect("a time");
    zone.from_local_datetime(&clock).single().expect("one time")
}

impl World {
    /// The person's memberships are here, and nothing else.
    fn new() -> Self {
        let world = Self::unfollowed();
        let member = Unit::of("member", "ana");
        world.source.replica.subscribe(member).expect("subscribes");
        world.pulled("member", "ana");
        world.put(vec![
            actor("ana", "person", "Ana"),
            actor("nixi", "agent", "Nixi"),
            actor("wren", "agent", "Wren"),
        ]);
        world
    }

    fn unfollowed() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("alpha.sqlite");
        let replica = SyncularReplica::open(ReplicaSpec {
            database: "alpha".to_owned(),
            path: path.clone(),
            client_id: Some("dev1".to_owned()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        });
        let source = Source {
            database: "alpha".to_owned(),
            replica: Arc::new(replica.expect("opens")),
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
        };
        Self {
            _dir: dir,
            path,
            source,
        }
    }

    fn put(&self, rows: Vec<RowOp>) {
        self.source.replica.mutate(rows).expect("written");
    }

    /// The unit of `value` as a server's round leaves it.
    fn pulled(&self, variable: &str, value: &str) {
        let set =
            "UPDATE _syncular_units SET status = 'active', cursor = 0, bootstrap_state = NULL \
                   WHERE json_extract(scopes, ?1) = ?2";
        let done = rusqlite::Connection::open(&self.path)
            .expect("the file")
            .execute(set, [format!("$.{variable}"), value.to_owned()])
            .expect("pulled");
        assert_eq!(done, 1, "{variable} {value}");
    }

    /// The pages this device follows, all of them here.
    fn follows(&self, pages: &[&str]) {
        let units: Vec<String> = pages.iter().map(|page| (*page).to_owned()).collect();
        let window = sessions::window("messages");
        self.source
            .replica
            .set_window(&window, &units)
            .expect("follows");
        for page in pages {
            self.pulled("page", page);
        }
    }

    /// Conversation `id` with `agent`, begun and last active at these times.
    fn talk(&self, id: &str, agent: &str, begun: &str, active: &str) {
        self.talk_of(id, agent, (begun, active), false);
    }

    /// The person read `id` up to `clock`, on whichever device.
    fn read_until(&self, id: &str, clock: &str) {
        self.put(vec![upsert(
            "session_members",
            json!({"id": format!("{id}/ana"), "session_id": id, "actor_id": "ana",
                   "role": "owner", "reads_trace": false, "added_by_actor": "ana",
                   "added_at_ms": 1, "read_until": at(clock).timestamp_millis(),
                   "author_actor": "ana", "author_client": "dev1"}),
        )]);
    }

    fn talk_of(&self, id: &str, agent: &str, (begun, active): (&str, &str), archived: bool) {
        self.put(vec![
            upsert(
                "sessions",
                json!({"id": id, "title": id, "status": "open", "agent_actor": agent,
                       "created_by_actor": "ana", "created_by_client": "dev1",
                       "preferred_client": null, "parent_session": null, "invite": "[]",
                       "archived": archived, "heard_until": null,
                       "created_at_ms": at(begun).timestamp_millis(),
                       "last_activity_ms": at(active).timestamp_millis(),
                       "author_actor": "ana", "author_client": "dev1"}),
            ),
            upsert(
                "session_members",
                json!({"id": format!("{id}/ana"), "session_id": id, "actor_id": "ana",
                       "role": "owner", "reads_trace": false, "added_by_actor": "ana",
                       "added_at_ms": 1, "read_until": null, "author_actor": "ana",
                       "author_client": "dev1"}),
            ),
        ]);
    }

    /// What the agent of `talk` wrote at `clock`, with this metadata.
    fn wrote(&self, talk: &str, turn: Option<&str>, clock: &str, metadata: Value) -> String {
        let ms = at(clock).timestamp_millis();
        let id = ulid::Ulid::new().to_string();
        let metadata = (!metadata.is_null()).then(|| metadata.to_string());
        self.put(vec![upsert(
            "messages",
            json!({"id": id, "session_id": talk, "page_key": page_key(talk, &month(ms)),
                   "turn_id": turn, "role": "agent", "body": "Done.", "body_blob": null,
                   "metadata": metadata, "created_at_ms": ms, "author_actor": "nixi",
                   "author_client": "nixi.one"}),
        )]);
        id
    }

    /// An answer that recorded what it used.
    fn answered(&self, talk: &str, clock: &str, model: &str, prompt: u64, completion: u64) {
        let metadata = json!({"model": model, "finish": "stop",
            "usage": {"prompt_tokens": prompt, "completion_tokens": completion}});
        self.wrote(talk, None, clock, metadata);
    }

    fn read(&self, days: u32, now: &str) -> Usage {
        read_at(&self.source, days, &at(now)).expect("read")
    }
}

fn actor(id: &str, kind: &str, name: &str) -> RowOp {
    upsert(
        "actors",
        json!({"id": id, "kind": kind, "display_name": name, "family": null, "dir": "alpha",
               "created_at_ms": 1, "author_actor": "server", "author_client": "server"}),
    )
}

fn words(said: &str, total: &str) -> Words {
    Words {
        said: said.to_owned(),
        total: total.to_owned(),
    }
}

const fn tokens(prompt: u64, completion: u64) -> Tokens {
    Tokens { prompt, completion }
}

/// E05-REQ-12: two agents, three models, answers of today and of six days ago.
#[test]
fn what_is_recorded_is_summed_by_agent_and_model_for_today_and_for_the_days() {
    let world = World::new();
    world.talk("a", "nixi", "2026-12-10 09:00", "2026-12-23 12:00");
    world.talk("b", "wren", "2026-12-10 09:00", "2026-12-23 12:00");
    // Somebody else's: the person is no member of it.
    world.talk("c", "wren", "2026-12-10 09:00", "2026-12-23 12:00");
    world.put(vec![RowOp::Delete {
        table: "session_members".to_owned(),
        row_id: "c/ana".to_owned(),
        base_version: None,
    }]);
    world.follows(&["a/2026-12", "b/2026-12", "c/2026-12"]);
    world.answered("a", "2026-12-16 23:00", "opus", 7_000_000, 7_000_000);
    world.answered("a", "2026-12-17 08:00", "opus", 100_000, 20_000);
    world.answered("a", "2026-12-23 08:00", "opus", 12_000, 3_000);
    world.answered("a", "2026-12-23 09:00", "opus", 300, 1_500);
    world.answered("a", "2026-12-23 09:30", "flash", 4_000, 1_000);
    world.answered("b", "2026-12-17 08:00", "glm", 1_000_000, 200_000);
    world.answered("c", "2026-12-23 08:00", "glm", 9_000_000, 9_000_000);

    let usage = world.read(7, "2026-12-23 14:00");
    let of = (usage.date.as_str(), usage.from.as_str());
    assert_eq!(of, ("2026-12-23", "2026-12-17"));
    let sum = |agent: &str, name: &str, model: &str, today, days| Sum {
        agent: agent.to_owned(),
        agent_name: name.to_owned(),
        model: Some(model.to_owned()),
        today,
        days,
        unrecorded_today: false,
    };
    assert_eq!(
        usage.sums,
        [
            sum(
                "wren",
                "Wren",
                "glm",
                Tokens::default(),
                tokens(1_000_000, 200_000)
            ),
            sum(
                "nixi",
                "Nixi",
                "opus",
                tokens(12_300, 4_500),
                tokens(112_300, 24_500)
            ),
            sum(
                "nixi",
                "Nixi",
                "flash",
                tokens(4_000, 1_000),
                tokens(4_000, 1_000)
            ),
        ]
    );
    assert_eq!(usage.today.tokens, tokens(16_300, 5_500));
    assert_eq!(usage.days.tokens, tokens(1_116_300, 225_500));
    assert_eq!((usage.days.unrecorded, usage.days.missing), (0, 0));
    assert_eq!(usage.brief(), "21.8k tokens today");

    // Today alone is both spans.
    let today = world.read(1, "2026-12-23 14:00");
    assert_eq!(today.from, today.date);
    assert_eq!(
        (today.today.tokens, today.days.tokens),
        (usage.today.tokens, usage.today.tokens)
    );
    assert_eq!(today.sums.len(), 2);
}

/// E05-REQ-12: a day begins at midnight on this device, whatever the day is in UTC.
#[test]
fn an_answer_before_midnight_and_one_after_it_are_each_on_their_own_day() {
    let world = World::new();
    world.talk("a", "nixi", "2026-12-10 09:00", "2026-12-23 00:01");
    world.follows(&["a/2026-12"]);
    world.answered("a", "2026-12-22 23:59", "opus", 10, 1);
    world.answered("a", "2026-12-23 00:01", "opus", 200, 20);

    let after = world.read(1, "2026-12-23 00:30");
    assert_eq!(after.today.tokens, tokens(200, 20));
    assert_eq!(after.days.tokens, tokens(200, 20));
    assert_eq!(
        world.read(2, "2026-12-23 00:30").days.tokens,
        tokens(210, 21)
    );
    // Over the new year two months of UTC are one day here.
    let eve = World::new();
    eve.talk("a", "nixi", "2026-12-30 09:00", "2027-01-01 02:30");
    eve.follows(&["a/2026-12", "a/2027-01"]);
    eve.answered("a", "2027-01-01 01:59", "opus", 30, 3);
    eve.answered("a", "2027-01-01 02:01", "opus", 4, 4);
    assert_eq!(eve.read(1, "2027-01-01 03:00").today.tokens, tokens(34, 7));
}

/// E05-REQ-13: what recorded no tokens is counted and is no zero. A question to the person is no answer, nor is
/// what an answer began with.
#[test]
fn answers_that_recorded_no_tokens_are_counted() {
    let world = World::new();
    world.talk("a", "nixi", "2026-12-10 09:00", "2026-12-23 12:00");
    world.follows(&["a/2026-12"]);
    let none = json!({"model": "opus", "finish": null,
        "usage": {"prompt_tokens": null, "completion_tokens": null}});
    world.wrote("a", Some("t1"), "2026-12-23 08:00", none);
    world.wrote("a", None, "2026-12-20 08:00", Value::Null);
    let broken = world.wrote("a", Some("t2"), "2026-12-23 09:00", json!({}));
    rusqlite::Connection::open(&world.path)
        .expect("the file")
        .execute(
            "UPDATE messages SET metadata = '{\"usage\": ' WHERE id = ?1",
            [&broken],
        )
        .expect("broken");
    let days = |usage: &Usage| (usage.today.unrecorded, usage.days.unrecorded);
    let usage = world.read(7, "2026-12-23 14:00");
    assert_eq!(days(&usage), (2, 3));
    assert_eq!((usage.sums.len(), usage.days.tokens.total()), (0, 0));

    world.wrote(
        "a",
        None,
        "2026-12-23 09:10",
        json!({"kind": "ask", "options": []}),
    );
    world.wrote("a", Some("t3"), "2026-12-23 09:20", json!({}));
    world.answered("a", "2026-12-23 09:29", "opus", 5, 5);
    let ends = json!({"finish": "stop", "usage": {"prompt_tokens": 50, "completion_tokens": 40}});
    world.wrote("a", Some("t3"), "2026-12-23 09:30", ends);
    let usage = world.read(7, "2026-12-23 14:00");
    assert_eq!(days(&usage), (2, 3), "neither an ask nor a beginning");
    assert_eq!(usage.today.tokens, tokens(55, 45));
    assert_eq!(usage.sums[0].model, None, "no model is no model's name");
    assert!(usage.sums[0].unrecorded_today);

    // What is no count is none, and so is half of one.
    for (prompt, completion) in [
        (json!(-1), json!(2)),
        (json!("20"), json!(2)),
        (json!(1.5), json!(2)),
        (json!(MAX_SAFE + 1), json!(2)),
        (json!(12), Value::Null),
    ] {
        let usage = json!({"prompt_tokens": prompt, "completion_tokens": completion});
        assert_eq!(recorded(&json!({ "usage": usage })), None);
    }
}

/// E05-REQ-13: how far back the conversations here reach, and which of these days' are not wholly here.
#[test]
fn what_is_not_on_this_device_is_said() {
    let world = World::new();
    world.talk("new", "nixi", "2027-01-02 09:00", "2027-01-03 09:00");
    world.follows(&["new/2027-01"]);
    world.answered("new", "2027-01-03 09:00", "opus", 10, 10);
    let usage = world.read(7, "2027-01-03 14:00");
    assert_eq!(usage.held_from.as_deref(), Some("2027-01"));
    assert_eq!((usage.today.missing, usage.days.missing), (0, 0));

    // One from last month that is worked on in this one: its page of December stays on the server. One nobody
    // touched in these days, which is no part of them.
    world.talk("older", "nixi", "2026-12-20 09:00", "2027-01-03 09:00");
    world.talk("quiet", "nixi", "2026-09-01 09:00", "2026-09-02 09:00");
    world.follows(&["new/2027-01", "older/2027-01", "quiet/2026-09"]);
    let usage = world.read(7, "2027-01-03 14:00");
    assert_eq!((usage.today.missing, usage.days.missing), (0, 1));
    assert_eq!(usage.held_from.as_deref(), Some("2026-09"));
    // The first of January began in December's last hours of UTC here, the second did not.
    let missing = |days| world.read(days, "2027-01-03 14:00").days.missing;
    assert_eq!((missing(3), missing(2)), (1, 0));

    // One that was archived since, and one whose page is still on its way.
    world.talk_of(
        "done",
        "nixi",
        ("2027-01-02 09:00", "2027-01-03 10:00"),
        true,
    );
    world.talk("coming", "nixi", "2027-01-02 09:00", "2027-01-03 10:00");
    let usage = world.read(7, "2027-01-03 14:00");
    assert_eq!((usage.today.missing, usage.days.missing), (2, 3));
    assert_eq!(
        usage.brief(),
        "20 tokens today",
        "what is here is still said"
    );
}

/// An answer moves no activity of its conversation's: a call that was approved after days, or an answer past
/// midnight. That the person read it says that there was one.
#[test]
fn an_answer_long_after_the_question_is_missed_where_it_is_not_here() {
    let world = World::new();
    let quiet = ("2026-12-10 09:00", "2026-12-14 09:00");
    world.talk_of("done", "nixi", quiet, true);
    let missing = |world: &World| {
        let usage = world.read(7, "2026-12-23 14:00");
        (usage.today.missing, usage.days.missing)
    };
    assert_eq!(missing(&world), (0, 0));
    world.read_until("done", "2026-12-20 09:00");
    assert_eq!(missing(&world), (0, 1));
    world.read_until("done", "2026-12-23 09:00");
    assert_eq!(missing(&world), (1, 1));
}

#[test]
fn nothing_is_a_zero_that_this_device_does_not_know() {
    // Which conversations there are has not come yet.
    let world = World::unfollowed();
    let read = read_at(&world.source, 7, &at("2026-12-23 14:00"));
    assert!(matches!(read, Err(Unread::NotHere)));

    // Nothing is counted, and the server is out of reach.
    let world = World::new();
    let mut usage = world.read(7, "2026-12-23 14:00");
    assert_eq!((usage.connected, usage.held_from.as_deref()), (false, None));
    assert_eq!(usage.brief(), "not known today");
    usage.connected = true;
    assert_eq!(usage.brief(), "none today");
    usage.days.missing = 1;
    assert_eq!(usage.words(&usage.today), words("none", "none"));
    assert_eq!(usage.words(&usage.days), words("not known", "not known"));
    usage.today.missing = 1;
    assert_eq!(usage.brief(), "not known today");
    (usage.today.missing, usage.today.unrecorded) = (0, 2);
    assert_eq!(usage.brief(), "not recorded today");
    // A sum of an agent whose answer that was may lack it, and one of another agent does not.
    let sum = |unrecorded_today| Sum {
        agent: "nixi".to_owned(),
        agent_name: "Nixi".to_owned(),
        model: None,
        today: Tokens::default(),
        days: tokens(1_000, 0),
        unrecorded_today,
    };
    let today = |usage: &Usage, of: &Sum| usage.words_of_sum(of).0.said;
    assert_eq!(today(&usage, &sum(true)), "not recorded");
    assert_eq!(today(&usage, &sum(false)), "none");
    usage.connected = false;
    assert_eq!(today(&usage, &sum(false)), "not known");
    assert_eq!(usage.words_of_sum(&sum(true)).1.said, "1k in, 0 out");
    usage.today.tokens = tokens(1, 0);
    assert_eq!(usage.brief(), "1 token today");
}

#[test]
fn a_count_is_said_as_in_a_conversation_s_bar() {
    for (n, said) in [
        (0, "0"),
        (950, "950"),
        (5_347, "5.3k"),
        (48_000, "48k"),
        (99_960, "100k"),
        (125_000, "125k"),
        (999_499, "999k"),
        (999_950, "1M"),
        (1_500_000, "1.5M"),
        (200_000_000, "200M"),
        (999_600_000, "1B"),
        (MAX_SAFE, "9007199B"),
    ] {
        assert_eq!(compact(n), said, "{n}");
    }
    let some = Words::of(tokens(12_300, 4_500), "none");
    assert_eq!(some, words("12.3k in, 4.5k out", "16.8k"));
    let mut full = tokens(MAX_SAFE, 1);
    full.add(tokens(MAX_SAFE, 1));
    assert_eq!((full, full.total()), (tokens(MAX_SAFE, 2), MAX_SAFE));
}

/// A zone whose clocks go from 23:59 to 01:00.
#[derive(Clone)]
struct NoMidnight;

impl TimeZone for NoMidnight {
    type Offset = FixedOffset;
    fn from_offset(_: &FixedOffset) -> Self {
        Self
    }
    fn offset_from_local_date(&self, _: &NaiveDate) -> MappedLocalTime<FixedOffset> {
        MappedLocalTime::None
    }
    fn offset_from_local_datetime(&self, at: &NaiveDateTime) -> MappedLocalTime<FixedOffset> {
        let left_out = at.time() < NaiveTime::from_hms_opt(1, 0, 0).expect("one");
        let hour = FixedOffset::east_opt(3_600).expect("an offset");
        if left_out {
            MappedLocalTime::None
        } else {
            MappedLocalTime::Single(hour)
        }
    }
    fn offset_from_utc_date(&self, _: &NaiveDate) -> FixedOffset {
        FixedOffset::east_opt(3_600).expect("an offset")
    }
    fn offset_from_utc_datetime(&self, _: &NaiveDateTime) -> FixedOffset {
        FixedOffset::east_opt(3_600).expect("an offset")
    }
}

#[test]
fn a_day_without_a_midnight_begins_with_its_first_moment() {
    let day = NaiveDate::from_ymd_opt(2026, 3, 29).expect("a day");
    let one = day.and_hms_opt(0, 0, 0).expect("a time").and_utc();
    assert_eq!(begins(day, &NoMidnight), one.timestamp_millis());
}

/// INV-1: whose a domain is, is known by its kind alone, and not known is not one's own.
#[test]
fn only_a_personal_domain_is_the_persons_own() {
    use keeper_accounts::DomainsVm;
    use keeper_accounts_api::{discovery::DomainEntry, DomainKind};
    let entry = |(name, kind): (&str, DomainKind)| DomainEntry {
        name: name.to_owned(),
        mount: format!("/{name}"),
        kind,
        display_name: name.to_owned(),
        replaced_repository: None,
        graph_root: None,
        files_writes: None,
        store: None,
        delegated_keys: None,
        program_locators: false,
        saved_panels_outside: false,
    };
    let kinds = [
        ("alpha", DomainKind::Personal),
        ("beta", DomainKind::Group),
        ("home", DomainKind::General),
    ];
    let mut view = DomainsVm::default();
    view.discovered(&kinds.map(entry), 1);
    let own = ["alpha", "beta", "home", "gone"].map(|domain| is_own(&view, domain));
    assert_eq!(own, [true, false, false, false]);
}
