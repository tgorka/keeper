//! The one loopback homeserver keeper-core's tests of rooms stand on: `/sync`s
//! queued by the test, a room's older pages, its members, bridge state, threads
//! and pictures, uploads, creating, inviting and removing, and a refusal of any of
//! it on demand, of one person's invitation among them. Beside it a person signed in to it ([`Person`]) and what a view of a
//! room shows ([`Drawn`]).
//!
//! No test here reaches a real server: everything is on a loopback port of the
//! test's own process ([`testing::serve`]). Sliding sync is refused, so an
//! account's own sync service rests and a test syncs by hand.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use matrix_sdk::config::SyncSettings;
use matrix_sdk::ruma::{OwnedRoomId, RoomId};
use matrix_sdk::Client;
use serde_json::{json, Value};

use crate::account::AccountManager;
use crate::testing::{self, FakePlatform, Reply, Seen};
use crate::timeline::Shows;
use keeper_core::platform::Platform;
use keeper_core::vm::{TimelineBatch, TimelineItemVm, TimelineOp};

/// The person every test account is.
pub(crate) const ME: &str = "@ana:h";
/// Somebody else in the person's rooms.
pub(crate) const BEN: &str = "@ben:h";

// ---- What a server says ------------------------------------------------

/// The state event `kind` at `key`, its id made of `n`.
pub(crate) fn state(kind: &str, key: &str, sender: &str, content: Value, n: u64) -> Value {
    json!({
        "type": kind, "state_key": key, "sender": sender, "content": content,
        "event_id": format!("$s{n}:h"), "origin_server_ts": 1_000 + n,
    })
}

/// `by` makes `user`'s membership `membership`.
pub(crate) fn member(user: &str, by: &str, membership: &str, n: u64) -> Value {
    state(
        "m.room.member",
        user,
        by,
        json!({ "membership": membership }),
        n,
    )
}

/// The state of a room `creator` made, with the person in it.
pub(crate) fn room_state(creator: &str) -> Vec<Value> {
    vec![
        state(
            "m.room.create",
            "",
            creator,
            json!({ "creator": creator, "room_version": "11" }),
            1,
        ),
        member(creator, creator, "join", 3),
        member(ME, ME, "join", 4),
    ]
}

/// The state a bridge for `protocol` (`slack`, `discord`, …) leaves in a room
/// it made, as `bridge.rs` reads it.
pub(crate) fn bridge_state(protocol: &str, name: &str, n: u64) -> Value {
    let bot = format!("@{protocol}bot:h");
    state(
        "m.bridge",
        &format!("dev.keeper.test/{protocol}"),
        &bot,
        json!({ "bridgebot": bot, "protocol": { "id": protocol, "displayname": name } }),
        n,
    )
}

/// The message `$m{n}:h` by `sender`.
pub(crate) fn message(sender: &str, content: Value, n: u64) -> Value {
    json!({
        "type": "m.room.message", "sender": sender, "content": content,
        "event_id": format!("$m{n}:h"), "origin_server_ts": 2_000 + n,
    })
}

/// The event the server made of the message sent with `seen`, as it brings it back
/// to whoever said it.
pub(crate) fn sent_back(seen: &Seen, n: u64) -> Value {
    let transaction = seen.path.rsplit('/').next().unwrap_or_default();
    let mut event = message(ME, seen.json(), n);
    event["event_id"] = json!(sent_id(transaction));
    event["unsigned"] = json!({ "transaction_id": transaction });
    event
}

/// The id the server gives to what was sent as `transaction`.
fn sent_id(transaction: &str) -> String {
    format!("$sent-{transaction}:h")
}

/// The plain text `body`.
pub(crate) fn text(body: &str) -> Value {
    json!({ "msgtype": "m.text", "body": body })
}

/// A picture whose bytes [`Homeserver::picture`] serves under `name` (letters).
pub(crate) fn picture(name: &str) -> Value {
    json!({
        "msgtype": "m.image", "body": name, "url": format!("mxc://h/{name}"),
        "info": { "mimetype": "image/png" },
    })
}

/// `content` as an answer in the thread that begins at `root`.
pub(crate) fn in_thread(mut content: Value, root: &str) -> Value {
    content["m.relates_to"] = json!({
        "rel_type": "m.thread", "event_id": root,
        "is_falling_back": true, "m.in_reply_to": { "event_id": root },
    });
    content
}

/// A sync carrying `room`'s `state` and `timeline`; its older pages are asked
/// for from `p{n}`.
pub(crate) fn sync(
    n: u64,
    room: &str,
    state: Vec<Value>,
    timeline: Vec<Value>,
    limited: bool,
) -> Value {
    json!({
        "next_batch": format!("s{n}"),
        "rooms": { "join": { room: {
            "state": { "events": state },
            "timeline": { "events": timeline, "limited": limited, "prev_batch": format!("p{n}") },
        }}},
    })
}

/// A page of older history: `events` oldest first, continuing at `end`.
pub(crate) fn page(mut events: Vec<Value>, end: Option<&str>) -> Reply {
    events.reverse();
    let mut body = json!({ "chunk": events, "start": "s" });
    if let Some(end) = end {
        body["end"] = json!(end);
    }
    Reply::json(200, &body.to_string())
}

// ---- The server --------------------------------------------------------

/// What `/messages` without a `from` is called in [`Homeserver::hold_page`].
pub(crate) const NEWEST: &str = "";

#[derive(Default)]
struct Kept {
    syncs: VecDeque<Value>,
    /// The older pages, by the `from` they answer; each answers once.
    pages: HashMap<String, Reply>,
    /// The pages held unanswered, by their `from`: a request for one waits
    /// while it is held and is then refused, keeping its page for the next;
    /// one for [`NEWEST`] waits and is then answered.
    held: HashSet<String>,
    /// Requests held unanswered, by a part of their path.
    stalled: HashSet<String>,
    /// Whether a question for somebody's devices is answered with none of theirs,
    /// not with nobody: the SDK waits five seconds for whoever is not in an answer.
    names_everybody: bool,
    /// What is refused: a part of the path, and the answer it gets.
    refused: Vec<(String, u16, String)>,
    /// Whose invitation is refused, by user id, and the answer it gets.
    unwelcome: HashMap<String, (u16, String)>,
    /// The rooms that have a name.
    named: HashSet<String>,
    /// Each room's people, by user id: their membership event.
    members: HashMap<String, HashMap<String, Value>>,
    /// Every event the server ever said, by its id.
    events: HashMap<String, Value>,
    /// What the room list's sliding syncs are answered with, in turn; `None`
    /// while the server has no sliding sync. Each stays: who asks from a position gets
    /// what came after it, again and again, and who names none begins anew.
    slides: Option<Vec<Value>>,
    /// How many of them were given out.
    slid: usize,
    /// The room list's sliding syncs bring nothing while they are held.
    slides_held: bool,
    /// The bytes of each picture and upload, by its name.
    pictures: HashMap<String, String>,
    /// Each room's account data and state as it stands now, for who asks: by the room
    /// and the kind.
    data: HashMap<(String, String), Value>,
    states: HashMap<(String, String), Value>,
    /// How many files were uploaded.
    uploads: usize,
    /// How many rooms were made here.
    made: usize,
}

impl Kept {
    /// Remember `event` as one of `room`'s.
    fn know(&mut self, room: &str, event: &Value) {
        if let Some(id) = event["event_id"].as_str() {
            self.events.insert(id.to_owned(), event.clone());
        }
        if event["type"] == "m.room.member" {
            if let Some(user) = event["state_key"].as_str() {
                let people = self.members.entry(room.to_owned()).or_default();
                // `/members` names the room of each event, and the SDK skips one that
                // does not.
                let mut event = event.clone();
                event["room_id"] = json!(room);
                people.insert(user.to_owned(), event);
            }
        }
        if event["type"] == "m.room.name" {
            if event["content"]["name"]
                .as_str()
                .is_some_and(|name| !name.is_empty())
            {
                self.named.insert(room.to_owned());
            } else {
                self.named.remove(room);
            }
        }
    }

    /// Whether a sync names the first of `room`'s people (its heroes), as Synapse
    /// does: only for a room without a name, which is called after them.
    fn has_heroes(&self, room: &str) -> bool {
        !self.named.contains(room)
    }

    /// `by` changed `user`'s membership of `room` through a request.
    fn move_member(&mut self, room: &str, user: &str, by: &str, membership: &str) {
        let n = 100_000 + self.events.len() as u64;
        self.know(room, &member(user, by, membership, n));
    }
}

/// The homeserver. It answers until the test binary exits.
pub(crate) struct Homeserver {
    kept: Arc<(Mutex<Kept>, Condvar)>,
    fake: testing::Fake,
}

impl Homeserver {
    pub(crate) fn new() -> Self {
        let kept: Arc<(Mutex<Kept>, Condvar)> = Arc::default();
        let handler = Arc::clone(&kept);
        let fake = testing::serve(move |seen| answer(&handler, seen));
        Self { kept, fake }
    }

    /// `http://127.0.0.1:<port>`.
    pub(crate) fn base(&self) -> &str {
        &self.fake.base
    }

    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.kept.0.lock().expect("homeserver")
    }

    /// Answer the next unanswered `/sync` with `body`; with none queued a sync
    /// brings nothing. The people its rooms' states name are in them from now on.
    pub(crate) fn queue_sync(&self, mut body: Value) {
        let mut kept = self.kept();
        for (room, said) in body["rooms"]["join"].as_object().into_iter().flatten() {
            for part in ["state", "timeline"] {
                for event in said[part]["events"].as_array().into_iter().flatten() {
                    kept.know(room, event);
                }
            }
        }
        let joined = body.pointer_mut("/rooms/join");
        let joined = joined.and_then(Value::as_object_mut);
        for (room, said) in joined.into_iter().flatten() {
            if !kept.has_heroes(room) {
                let summary = said.get_mut("summary").and_then(Value::as_object_mut);
                if let Some(summary) = summary {
                    summary.remove("m.heroes");
                }
            }
        }
        kept.syncs.push_back(body);
    }

    /// Have sliding sync, as an account's own sync service uses it, and answer the
    /// room list's next request with `rooms`; those after it bring nothing.
    pub(crate) fn slide(&self, mut rooms: Value) {
        let mut kept = self.kept();
        let count = rooms.as_object().map_or(0, serde_json::Map::len);
        for (room, said) in rooms.as_object_mut().into_iter().flatten() {
            for part in ["required_state", "timeline"] {
                for event in said[part].as_array().into_iter().flatten() {
                    kept.know(room, event);
                }
            }
            if !kept.has_heroes(room) {
                if let Some(said) = said.as_object_mut() {
                    said.remove("heroes");
                }
            }
        }
        let slides = &mut kept.slides;
        slides.get_or_insert_default().push(json!({
            "lists": { "all_rooms": { "count": count } }, "rooms": rooms,
        }));
    }

    /// How many of what [`Homeserver::slide`] was given were given out.
    pub(crate) fn slid(&self) -> usize {
        self.kept().slid
    }

    /// `event` is so in `room`, and no sync says it: only who asks hears of it.
    pub(crate) fn knows(&self, room: &str, event: &Value) {
        self.kept().know(room, event);
    }

    /// Have the room list's sliding syncs bring nothing, or what is due again.
    pub(crate) fn hold_slides(&self, held: bool) {
        self.kept().slides_held = held;
    }

    /// Answer the page at `from` with `reply`, once. Its events are the server's
    /// from now on, asked for one by one too.
    pub(crate) fn serve_page(&self, from: &str, reply: Reply) {
        let said: Value = serde_json::from_str(&reply.body).unwrap_or(Value::Null);
        let mut kept = self.kept();
        for event in said["chunk"].as_array().into_iter().flatten() {
            if let Some(id) = event["event_id"].as_str() {
                kept.events.insert(id.to_owned(), event.clone());
            }
        }
        kept.pages.insert(from.to_owned(), reply);
    }

    /// Hold the page at `from` unanswered, or answer it again.
    pub(crate) fn hold_page(&self, from: &str, held: bool) {
        if held {
            self.kept().held.insert(from.to_owned());
        } else {
            self.kept().held.remove(from);
        }
        self.kept.1.notify_all();
    }

    /// Say of each person asked about that they have no device.
    pub(crate) fn name_everybody(&self) {
        self.kept().names_everybody = true;
    }

    /// Hold every request whose path holds `part` unanswered, or answer them.
    pub(crate) fn stall(&self, part: &str, stalled: bool) {
        if stalled {
            self.kept().stalled.insert(part.to_owned());
        } else {
            self.kept().stalled.remove(part);
        }
        self.kept.1.notify_all();
    }

    /// Refuse every request whose path holds `part`, or a sliding sync of the
    /// connection called so, until [`Self::allow`].
    pub(crate) fn refuse(&self, part: &str, status: u16, errcode: &str, error: &str) {
        let said = json!({ "errcode": errcode, "error": error }).to_string();
        self.kept().refused.push((part.to_owned(), status, said));
    }

    /// Take back what [`Self::refuse`] refused of `part`.
    pub(crate) fn allow(&self, part: &str) {
        self.kept().refused.retain(|(refused, ..)| refused != part);
    }

    /// Refuse the invitation of `user`, and of nobody else, until
    /// [`Self::allow_invite`].
    pub(crate) fn refuse_invite(&self, user: &str, status: u16, errcode: &str, error: &str) {
        let said = json!({ "errcode": errcode, "error": error }).to_string();
        self.kept()
            .unwelcome
            .insert(user.to_owned(), (status, said));
    }

    /// Take back [`Self::refuse_invite`] of `user`.
    pub(crate) fn allow_invite(&self, user: &str) {
        self.kept().unwelcome.remove(user);
    }

    /// `user`'s membership of `room` as the server has it; `None` for one it never
    /// heard of there.
    pub(crate) fn membership(&self, room: &str, user: &str) -> Option<String> {
        let kept = self.kept();
        let event = kept.members.get(room)?.get(user)?;
        event["content"]["membership"].as_str().map(str::to_owned)
    }

    /// The bytes uploaded as `name`, the last part of the `mxc://h/…` the server
    /// answered.
    pub(crate) fn uploaded(&self, name: &str) -> String {
        self.kept().pictures.get(name).cloned().unwrap_or_default()
    }

    /// Serve `bytes` as the picture `name`.
    pub(crate) fn picture(&self, name: &str, bytes: &str) {
        let mut kept = self.kept();
        kept.pictures.insert(name.to_owned(), bytes.to_owned());
    }

    /// `room`'s account data of `kind` is `content` now, whatever a sync said.
    pub(crate) fn holds_data(&self, room: &str, kind: &str, content: Value) {
        let at = (room.to_owned(), kind.to_owned());
        self.kept().data.insert(at, content);
    }

    /// What `room`'s account data of `kind` is now.
    pub(crate) fn data(&self, room: &str, kind: &str) -> Option<Value> {
        let at = (room.to_owned(), kind.to_owned());
        self.kept().data.get(&at).cloned()
    }

    /// `room`'s state of `kind` is `content` now, whatever a sync said.
    pub(crate) fn holds_state(&self, room: &str, kind: &str, content: Value) {
        let at = (room.to_owned(), kind.to_owned());
        self.kept().states.insert(at, content);
    }

    /// Every request so far.
    pub(crate) fn requests(&self) -> Vec<Seen> {
        self.fake.requests()
    }

    /// The requests so far whose path holds `part`.
    pub(crate) fn asked(&self, part: &str) -> Vec<Seen> {
        let mut seen = self.requests();
        seen.retain(|seen| seen.path.contains(part));
        seen
    }

    /// The requests so far that say something in a room: events, reactions,
    /// deletions, receipts and state.
    pub(crate) fn said(&self) -> Vec<Seen> {
        const SAYS: [&str; 6] = [
            "/send/",
            "/redact/",
            "/receipt/",
            "/read_markers",
            "/state/",
            "/typing/",
        ];
        let mut seen = self.requests();
        seen.retain(|seen| {
            seen.method != "GET" && SAYS.iter().any(|part| seen.path.contains(part))
        });
        seen
    }

    /// Wait until `count` requests whose path holds `part` came, and answer them.
    pub(crate) async fn until_asked(&self, part: &str, count: usize) -> Vec<Seen> {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let seen = self.asked(part);
            if seen.len() >= count {
                return seen;
            }
            assert!(
                Instant::now() < deadline,
                "{count} requests for {part} never came: {seen:#?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

impl Drop for Homeserver {
    fn drop(&mut self) {
        // A held page never outlives its test.
        if let Ok(mut kept) = self.kept.0.lock() {
            kept.held.clear();
            kept.stalled.clear();
        }
        self.kept.1.notify_all();
    }
}

fn ok(body: &Value) -> Reply {
    Reply::json(200, &body.to_string())
}

fn not_found() -> Reply {
    Reply::json(404, r#"{"errcode":"M_NOT_FOUND","error":"no"}"#)
}

pub(crate) fn decoded(segment: &str) -> String {
    percent_encoding::percent_decode_str(segment)
        .decode_utf8_lossy()
        .into_owned()
}

/// A sliding sync: refused until [`Homeserver::slide`], so an account's own sync
/// service rests.
fn slid(kept: &Mutex<Kept>, seen: &Seen) -> Reply {
    let said = seen.json();
    let connection = said["conn_id"].as_str().unwrap_or_default();
    let room_list = connection.starts_with("room-list");
    let from = seen.query.get("pos").and_then(|pos| pos.strip_prefix('p'));
    let from: usize = from.and_then(|pos| pos.parse().ok()).unwrap_or(0);
    let next = {
        let mut kept = kept.lock().expect("homeserver");
        let refused = kept.refused.iter().find(|(part, ..)| part == connection);
        if let Some((_, status, said)) = refused {
            return Reply::json(*status, said);
        }
        let held = kept.slides_held;
        let Some(slides) = kept.slides.as_ref() else {
            return Reply::json(404, r#"{"errcode":"M_UNRECOGNIZED","error":"no"}"#);
        };
        let next = slides.get(from).filter(|_| room_list && !held).cloned();
        if next.is_some() {
            kept.slid = kept.slid.max(from + 1);
        }
        next
    };
    let to = from + usize::from(next.is_some());
    let mut body = next.unwrap_or_else(|| {
        // Nothing new: a server lets the request wait.
        std::thread::sleep(Duration::from_millis(100));
        json!({})
    });
    body["pos"] = json!(format!("p{to}"));
    ok(&body)
}

fn answer(shared: &(Mutex<Kept>, Condvar), seen: &Seen) -> Reply {
    let (lock, wake) = shared;
    let path = seen.path.as_str();
    if path.contains("msc3575") {
        return slid(lock, seen);
    }
    let mut kept = lock.lock().expect("homeserver");
    while kept.stalled.iter().any(|part| path.contains(part)) {
        kept = wake.wait(kept).expect("homeserver");
    }
    // At once, as a server answers that refuses a request before it reads it.
    if let Some((_, status, said)) = kept.refused.iter().find(|(part, ..)| path.contains(part)) {
        return Reply::json(*status, said);
    }
    if path.ends_with("/sync") {
        let next = kept.syncs.pop_front();
        return ok(&next.unwrap_or_else(|| json!({ "next_batch": "idle" })));
    }
    if path.ends_with("/versions") {
        return Reply::json(200, r#"{"versions":["v1.1","v1.11","v1.12"]}"#);
    }
    if path.ends_with("/keys/upload") {
        return Reply::json(200, r#"{"one_time_key_counts":{"signed_curve25519":50}}"#);
    }
    if path.ends_with("/keys/query") && kept.names_everybody {
        let asked = seen.json()["device_keys"].as_object().cloned();
        let users = asked.unwrap_or_default().into_iter();
        let none: serde_json::Map<String, Value> =
            users.map(|(user, _)| (user, json!({}))).collect();
        return ok(&json!({ "device_keys": none, "failures": {} }));
    }
    if path.ends_with("/keys/query") {
        return Reply::json(200, r#"{"device_keys":{},"failures":{}}"#);
    }
    if path.ends_with("/createRoom") {
        kept.made += 1;
        let room = format!("!made{}:h", kept.made);
        kept.move_member(&room, ME, ME, "join");
        return ok(&json!({ "room_id": room }));
    }
    if path.ends_with("/media/config") {
        return ok(&json!({ "m.upload.size": 50 * 1024 * 1024 }));
    }
    if seen.method == "POST" && path.ends_with("/upload") {
        kept.uploads += 1;
        let name = format!("upload{}", kept.uploads);
        kept.pictures.insert(name.clone(), seen.body.clone());
        return ok(&json!({ "content_uri": format!("mxc://h/{name}") }));
    }
    if path.contains("/media/") {
        // `…/download/<server>/<name>` and `…/thumbnail/<server>/<name>`.
        let name = path.rsplit('/').next().unwrap_or_default();
        return match kept.pictures.get(name) {
            Some(bytes) => Reply {
                status: 200,
                headers: Vec::new(),
                body: bytes.clone(),
            },
            None => not_found(),
        };
    }
    let Some((_, in_room)) = path.split_once("/rooms/") else {
        return not_found();
    };
    let mut parts = in_room.split('/').map(decoded);
    let room = parts.next().unwrap_or_default();
    let rest: Vec<String> = parts.collect();
    let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
    match (seen.method.as_str(), rest.as_slice()) {
        ("GET", ["messages"]) => {
            let from = seen.query.get("from").map_or(NEWEST, String::as_str);
            let was_held = kept.held.contains(from);
            while kept.held.contains(from) {
                kept = wake.wait(kept).expect("homeserver");
            }
            if was_held && from != NEWEST {
                return Reply::json(504, r#"{"errcode":"M_UNKNOWN","error":"held"}"#);
            }
            kept.pages
                .remove(from)
                .unwrap_or_else(|| Reply::json(200, r#"{"chunk":[],"start":"x"}"#))
        }
        ("GET", ["members"]) => {
            let people = kept.members.get(&room);
            let chunk: Vec<&Value> = people.into_iter().flat_map(HashMap::values).collect();
            ok(&json!({ "chunk": chunk }))
        }
        ("GET", ["event", id]) => kept.events.get(*id).map_or_else(not_found, ok),
        ("GET", ["relations", root, "m.thread", ..]) => {
            let mut answers: Vec<&Value> = kept
                .events
                .values()
                .filter(|event| {
                    let relates = &event["content"]["m.relates_to"];
                    relates["rel_type"] == "m.thread" && relates["event_id"] == *root
                })
                .collect();
            // Newest first, as `dir=b` asks.
            answers.sort_by_key(|event| std::cmp::Reverse(event["origin_server_ts"].as_u64()));
            ok(&json!({ "chunk": answers }))
        }
        // A thread as the SDK pages it: by its root alone, `limit` answers at a time,
        // newest first, and none that was deleted.
        ("GET", ["relations", root]) => {
            let deleted: HashSet<&str> = kept
                .events
                .values()
                .filter(|event| event["type"] == "m.room.redaction")
                .filter_map(|event| event["content"]["redacts"].as_str())
                .collect();
            let mut answers: Vec<&Value> = kept
                .events
                .iter()
                .filter(|(id, event)| {
                    let relates = &event["content"]["m.relates_to"];
                    relates["event_id"] == *root && !deleted.contains(id.as_str())
                })
                .map(|(_, event)| event)
                .collect();
            answers.sort_by_key(|event| std::cmp::Reverse(event["origin_server_ts"].as_u64()));
            let asked = |name: &str| seen.query.get(name).map(String::as_str);
            let limit = asked("limit").and_then(|limit| limit.parse().ok());
            let from = asked("from").and_then(|from| from.strip_prefix("answers-"));
            let from: usize = from.and_then(|from| from.parse().ok()).unwrap_or(0);
            let end = from + limit.unwrap_or(answers.len());
            let mut said =
                json!({ "chunk": answers.iter().skip(from).take(end - from).collect::<Vec<_>>() });
            if end < answers.len() {
                said["next_batch"] = json!(format!("answers-{end}"));
            }
            ok(&said)
        }
        ("PUT", ["send", _, txn]) => ok(&json!({ "event_id": sent_id(txn) })),
        ("PUT", ["redact", ..]) => ok(&json!({ "event_id": "$redaction:h" })),
        ("PUT", ["state", ..]) => ok(&json!({ "event_id": "$state:h" })),
        ("PUT", ["account_data", kind]) => {
            let at = (room.clone(), (*kind).to_owned());
            kept.data.insert(at, seen.json());
            ok(&json!({}))
        }
        ("GET", ["account_data", kind]) => {
            let at = (room.clone(), (*kind).to_owned());
            kept.data.get(&at).map_or_else(not_found, ok)
        }
        ("GET", ["state", kind, ..]) => {
            let at = (room.clone(), (*kind).to_owned());
            kept.states.get(&at).map_or_else(not_found, ok)
        }
        ("PUT", ["typing", _]) | ("POST", ["receipt", ..] | ["read_markers"]) => ok(&json!({})),
        ("POST", ["join"]) => {
            kept.move_member(&room, ME, ME, "join");
            ok(&json!({ "room_id": room }))
        }
        ("POST", ["invite"]) => {
            let user = seen.json()["user_id"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            if let Some((status, said)) = kept.unwelcome.get(&user) {
                return Reply::json(*status, said);
            }
            kept.move_member(&room, &user, ME, "invite");
            ok(&json!({}))
        }
        ("POST", ["kick"]) => {
            let user = seen.json()["user_id"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            kept.move_member(&room, &user, ME, "leave");
            ok(&json!({}))
        }
        _ => not_found(),
    }
}

// ---- The person --------------------------------------------------------

/// `user`'s session as keeper keeps it in the keychain.
fn session_blob(user: &str) -> String {
    format!(r#"{{"kind":"Password","user_id":"{user}","device_id":"MAC","access_token":"t"}}"#)
}

/// `client` signed in as the person.
pub(crate) async fn restore(client: &Client) {
    let session: matrix_sdk::authentication::matrix::MatrixSession =
        serde_json::from_value(json!({ "user_id": ME, "device_id": "MAC", "access_token": "t" }))
            .expect("session");
    client.restore_session(session).await.expect("restore");
}

/// What `client` is brought by the next queued sync.
pub(crate) async fn sync_once(client: &Client) {
    client
        .sync_once(SyncSettings::default().timeout(Duration::ZERO))
        .await
        .expect("sync");
}

/// Bring `client` `body`, a sync of `server`'s, and wait until its event cache
/// holds what it carries: the cache takes a sync in on a task of its own, after
/// `sync_once` returned, and a view opened before that draws nothing yet.
pub(crate) async fn bring(server: &Homeserver, client: &Client, body: Value) {
    let carried: Vec<(OwnedRoomId, Vec<String>)> = body["rooms"]["join"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(room, said)| {
            let events = said["timeline"]["events"].as_array();
            let ids = events.into_iter().flatten();
            let ids = ids.filter_map(|event| Some(event["event_id"].as_str()?.to_owned()));
            (RoomId::parse(room).expect("a room id"), ids.collect())
        })
        .collect();
    server.queue_sync(body);
    sync_once(client).await;
    for (room, ids) in carried.into_iter().filter(|(_, ids)| !ids.is_empty()) {
        cached(client, &room, &ids).await;
    }
}

/// Wait until `client`'s event cache holds the events `ids` of `room`.
pub(crate) async fn cached(client: &Client, room: &RoomId, ids: &[String]) {
    let room = client.get_room(room).expect("the synced room");
    let (cache, _handles) = crate::timeline::room_cache(&room)
        .await
        .expect("room cache");
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let held = cache.events().await.expect("cached events");
        let held: HashSet<String> = held
            .iter()
            .filter_map(|event| Some(event.event_id()?.to_string()))
            .collect();
        if ids.iter().all(|id| held.contains(id)) {
            break;
        }
        assert!(Instant::now() < deadline, "the cache never took {ids:?} in");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// An account manager on a scratch platform, as the shell holds one.
pub(crate) struct Person {
    pub(crate) platform: Arc<FakePlatform>,
    pub(crate) manager: AccountManager,
}

impl Person {
    pub(crate) fn new() -> Self {
        let platform = Arc::new(FakePlatform::default());
        let manager = AccountManager::new(platform.as_ref(), &platform.data_dir);
        Self { platform, manager }
    }

    pub(crate) fn platform(&self) -> Arc<dyn Platform> {
        self.platform.clone()
    }

    /// Sign `account` in as the person against `homeserver`, added at
    /// `created`: accounts are started in the order they were added.
    pub(crate) fn sign_in_at(&self, account: &str, homeserver: &str, created: i64) {
        self.sign_in_as(ME, account, homeserver, created);
    }

    /// [`Self::sign_in_at`], as `user`: the person has another name on another server.
    pub(crate) fn sign_in_as(&self, user: &str, account: &str, homeserver: &str, created: i64) {
        keeper_core::registry::insert_account(
            &self.platform.data_dir,
            account,
            user,
            homeserver,
            "MAC",
            created,
            0,
            "password",
        )
        .expect("registry");
        self.platform
            .keychain_set(
                &crate::auth::session_keychain_key(account),
                &session_blob(user),
            )
            .expect("keychain");
    }

    /// What one `/sync` of `homeserver` brings, already in `account`'s
    /// store, as a launch finds it.
    pub(crate) async fn warm(&self, account: &str, homeserver: &str) {
        let sdk = self
            .platform
            .data_dir
            .join("accounts")
            .join(account)
            .join("sdk");
        let client = Client::builder()
            .homeserver_url(homeserver)
            .sqlite_store(&sdk, None)
            .build()
            .await
            .expect("client");
        restore(&client).await;
        sync_once(&client).await;
    }

    /// `account`'s live client, its sync service stopped: a test syncs by hand.
    pub(crate) async fn live(&self, account: &str) -> Client {
        let (client, sync) = {
            let accounts = self.manager.accounts.lock().await;
            let handle = accounts.get(account).expect("live");
            handle.reconnect_supervisor.wanted().set(false);
            (handle.client.clone(), Arc::clone(&handle.sync))
        };
        sync.stop().await;
        client
    }

    /// `account` live at `server` and holding what `first` (a sync) brings, with
    /// Undo Send off, so what is sent leaves at once. Its client syncs by hand.
    pub(crate) async fn with_rooms(
        server: &Homeserver,
        account: &str,
        first: Value,
    ) -> (Self, Client) {
        let person = Self::new();
        keeper_core::registry::set_undo_send_window(&person.platform.data_dir, 0)
            .expect("no window");
        person.sign_in_at(account, server.base(), 1);
        // Held Sends are heard for a room without opening it: that makes the
        // account live and shows nothing yet.
        person
            .manager
            .subscribe_outbox(&person.platform(), account, "!none:h", Box::new(|_| true))
            .await
            .expect("live");
        let client = person.live(account).await;
        bring(server, &client, first).await;
        (person, client)
    }

    /// Open a view of `room` that shows of it what `shows` says.
    pub(crate) async fn open(&self, account: &str, room: &str, shows: Shows) -> View {
        let batches: Arc<Mutex<Vec<TimelineBatch>>> = Arc::default();
        let sink = Arc::clone(&batches);
        let id = self
            .manager
            .open_view(
                &self.platform(),
                account,
                RoomId::parse(room).expect("a room id"),
                shows,
                Box::new(move |batch| {
                    sink.lock().expect("batches").push(batch);
                    true
                }),
            )
            .await
            .expect("a view");
        View {
            id,
            drawn: Drawn { batches },
        }
    }

    /// Close `view` of `account`.
    pub(crate) async fn close(&self, account: &str, view: &View) {
        self.manager.unsubscribe_timeline(account, view.id).await;
    }

    /// Whether `client` holds `room`.
    pub(crate) fn holds(client: &Client, room: &str) -> bool {
        let room: OwnedRoomId = RoomId::parse(room).expect("a room id");
        client.get_room(&room).is_some()
    }
}

/// One open view of a room, and what it draws.
pub(crate) struct View {
    /// What every act of the view names.
    pub(crate) id: u64,
    pub(crate) drawn: Drawn,
}

impl View {
    /// The render key of the message this view draws with `body`, once it does.
    pub(crate) async fn key(&self, body: &str) -> String {
        let what = format!("a message {body:?}");
        self.drawn
            .until(&what, |drawn| drawn.key(body).is_some())
            .await;
        self.drawn.key(body).expect("just drawn")
    }
}

/// What a view's producer sent.
#[derive(Clone, Default)]
pub(crate) struct Drawn {
    pub(crate) batches: Arc<Mutex<Vec<TimelineBatch>>>,
}

impl Drawn {
    /// Every batch's ops applied in order, as the frontend's store does.
    pub(crate) fn items(&self) -> Vec<TimelineItemVm> {
        let mut items: Vec<TimelineItemVm> = Vec::new();
        for batch in self.batches.lock().expect("batches").iter() {
            for op in &batch.ops {
                match op.clone() {
                    TimelineOp::Reset { items: all } => items = all,
                    TimelineOp::Append { items: more } => items.extend(more),
                    TimelineOp::Clear => items.clear(),
                    TimelineOp::PushFront { item } => items.insert(0, item),
                    TimelineOp::PushBack { item } => items.push(item),
                    TimelineOp::PopFront => {
                        items.remove(0);
                    }
                    TimelineOp::PopBack => {
                        items.pop();
                    }
                    TimelineOp::Insert { index, item } => items.insert(index as usize, item),
                    TimelineOp::Set { index, item } => items[index as usize] = item,
                    TimelineOp::Remove { index } => {
                        items.remove(index as usize);
                    }
                    TimelineOp::Truncate { length } => items.truncate(length as usize),
                }
            }
        }
        items
    }

    /// The render key of the message drawn with `body`.
    pub(crate) fn key(&self, body: &str) -> Option<String> {
        self.items().into_iter().find_map(|item| match item {
            TimelineItemVm::Message { key, body: b, .. } if b == body => Some(key),
            _ => None,
        })
    }

    pub(crate) async fn until(&self, what: &str, done: impl Fn(&Drawn) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !done(self) {
            assert!(
                Instant::now() < deadline,
                "never: {what}: {:#?}",
                self.items()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}
