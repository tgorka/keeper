//! An answer that takes everything away is asked about again before it is believed: to believe it costs the
//! rows and every change that has not been sent, and a server that could not read what a client may see says
//! the same. Nor is a change lost that such a server refused unread. Against the client itself, and a server that
//! keeps its answers as the real one does.

use std::collections::HashMap;
use std::path::Path;

use serde_json::{json, Value};
use syncular_client::ssp2::decode::WIRE_VERSION;
use syncular_client::ssp2::model::{
    Frame, LiveStatus, Message, MsgKind, OpResult, PushStatus, SubStatus,
};
use syncular_client::ssp2::{decode_message, encode_message};
use syncular_client::{
    BlobUploadGrant, ClientLimits, CommitOutcomeQuery, CommitOutcomeStatus, Mutation,
    SegmentRequest, SyncClient, SyncOutcome, Transport, TransportError, UnitScopes, UnitStatus,
};

const DOUBTED: &str = "client.withdrawal_doubted";
const MINUTE: i64 = 60_000;

fn schema() -> Value {
    let text = |name: &str| json!({"name": name, "type": "string", "nullable": false});
    json!({"version": 1, "tables": [
        {"name": "tasks", "primaryKey": "id",
         "columns": [text("id"), text("project_id"), text("title")],
         "scopes": [{"pattern": "project:{project_id}"}]},
        {"name": "files", "primaryKey": "id",
         "columns": [text("id"), text("project_id"),
                     {"name": "body", "type": "blob_ref", "nullable": false}],
         "scopes": [{"pattern": "project:{project_id}"}]},
        {"name": "notes", "primaryKey": "id",
         "columns": [text("id"), text("org_id")],
         "scopes": [{"pattern": "org:{org_id}"}]}]})
}

fn unit(variable: &str, value: &str) -> UnitScopes {
    [(variable.to_owned(), value.to_owned())].into()
}

/// The server, as far as it matters here: it keeps what it answered for a commit's id and repeats it.
#[derive(Default)]
struct Server {
    units: Vec<String>,
    /// It cannot read what this client may see, and says that this is nothing.
    is_stuck: bool,
    /// It takes these away, rightly.
    withdraws: Vec<String>,
    /// The next request, or its answer, is lost on the way.
    loses_the_request: bool,
    loses_the_answer: bool,
    /// The commits it took, in its order.
    taken: Vec<String>,
    kept: HashMap<String, Frame>,
    seq: i64,
    /// The commits of the last request, and how many requests came.
    pushed: Vec<String>,
    requests: usize,
}

impl Server {
    fn answer(&mut self) -> Vec<Frame> {
        let mut frames = Vec::new();
        for id in self.pushed.clone() {
            let result = match self.kept.get(&id) {
                Some(Frame::PushResult {
                    status: PushStatus::Applied,
                    commit_seq,
                    results,
                    ..
                }) => Frame::PushResult {
                    client_commit_id: id.clone(),
                    status: PushStatus::Cached,
                    commit_seq: *commit_seq,
                    results: results.clone(),
                },
                Some(kept) => kept.clone(),
                None if self.is_stuck => refused(&id),
                None => {
                    self.seq += 1;
                    self.taken.push(id.clone());
                    applied(&id, self.seq)
                }
            };
            self.kept.entry(id).or_insert_with(|| result.clone());
            frames.push(result);
        }
        let all = if self.is_stuck {
            &self.units
        } else {
            &self.withdraws
        };
        frames.extend(all.iter().flat_map(|id| section(id, SubStatus::Revoked)));
        frames.extend(live(self.seq));
        frames
    }
}

impl Transport for Server {
    fn sync(&mut self, request: &[u8]) -> Result<Vec<u8>, TransportError> {
        let asked = decode_message(request).expect("a request").frames;
        let mut is_first = false;
        self.pushed.clear();
        self.requests += 1;
        if std::mem::take(&mut self.loses_the_request) {
            return Err(TransportError::new("test.lost", "the request was lost"));
        }
        for frame in asked {
            match frame {
                Frame::PushCommit {
                    client_commit_id, ..
                } => self.pushed.push(client_commit_id),
                Frame::Progress { .. } => is_first = true,
                _ => {}
            }
        }
        let mut frames = vec![Frame::RespHeader {
            required_schema_version: None,
            latest_schema_version: None,
            log_epoch: "e1".to_owned(),
            reset_required: false,
        }];
        if is_first && !self.is_stuck {
            let served = self.units.iter();
            frames.extend(served.flat_map(|id| section(id, SubStatus::Active)));
        }
        frames.extend(self.answer());
        if std::mem::take(&mut self.loses_the_answer) {
            return Err(TransportError::new("test.lost", "the answer was lost"));
        }
        Ok(encode_message(&Message {
            wire_version: WIRE_VERSION,
            msg_kind: MsgKind::Response,
            frames,
        }))
    }

    fn realtime_sync(&mut self, request: &[u8]) -> Result<Vec<u8>, TransportError> {
        self.sync(request)
    }

    fn download_segment(
        &mut self,
        _request: &SegmentRequest,
        _on_progress: &mut dyn FnMut(u64),
    ) -> Result<Vec<u8>, TransportError> {
        Err(TransportError::new("test.no_segments", "none is named"))
    }

    fn blob_upload_grant(
        &mut self,
        _blob_id: &str,
        _byte_length: u64,
        _media_type: Option<&str>,
    ) -> Result<BlobUploadGrant, TransportError> {
        let mut error = TransportError::new("blob.too_large", "it takes no body");
        error.details = Some(json!({"retryable": false}));
        Err(error)
    }

    fn realtime_connect(&mut self, _client_id: &str) -> Result<(), TransportError> {
        Ok(())
    }

    fn realtime_send(&mut self, _text: &str) -> Result<(), TransportError> {
        Ok(())
    }

    fn realtime_close(&mut self) -> Result<(), TransportError> {
        Ok(())
    }
}

fn section(id: &str, status: SubStatus) -> [Frame; 2] {
    let is_served = status == SubStatus::Active;
    let start = Frame::SubStart {
        id: id.to_owned(),
        status,
        reason_code: if is_served {
            String::new()
        } else {
            "sync.scope_revoked".to_owned()
        },
        bootstrap: is_served,
        fenced: Vec::new(),
    };
    let end = Frame::SubEnd {
        next_cursor: 3,
        bootstrap_state: None,
    };
    [start, end]
}

fn live(through_seq: i64) -> [Frame; 2] {
    let start = Frame::LiveStart {
        status: LiveStatus::Active,
        reason_code: String::new(),
    };
    let end = Frame::LiveEnd {
        through_seq,
        echo_digest: Some([7; 32]),
    };
    [start, end]
}

fn applied(commit: &str, seq: i64) -> Frame {
    Frame::PushResult {
        client_commit_id: commit.to_owned(),
        status: PushStatus::Applied,
        commit_seq: Some(seq),
        results: vec![OpResult::Applied { op_index: 0 }],
    }
}

fn refused(commit: &str) -> Frame {
    Frame::PushResult {
        client_commit_id: commit.to_owned(),
        status: PushStatus::Rejected,
        commit_seq: None,
        results: vec![OpResult::Error {
            op_index: 0,
            code: "sync.forbidden".to_owned(),
            message: "scope resolution failed (§3.4 step 4)".to_owned(),
            retryable: false,
        }],
    }
}

/// A replica that units were served to, with one change the server took and one that waits to be sent.
struct Device {
    client: SyncClient,
    server: Server,
    waits: String,
}

impl Device {
    fn new(client: SyncClient) -> Self {
        Self::with(client, vec![unit("project_id", "p1"), unit("org_id", "o1")])
    }

    fn with(client: SyncClient, units: Vec<UnitScopes>) -> Self {
        let mut device = Self {
            client,
            server: Server::default(),
            waits: String::new(),
        };
        for unit in units {
            let id = device.client.subscribe(unit).expect("registered");
            device.server.units.push(id);
        }
        device.believes();
        device.write("t1");
        device.believes();
        device.waits = device.write("t2");
        device
    }

    fn write(&mut self, id: &str) -> String {
        self.upsert(
            "tasks",
            json!({"id": id, "project_id": "p1", "title": "mine"}),
        )
    }

    fn upsert(&mut self, table: &str, values: Value) -> String {
        let Value::Object(values) = values else {
            unreachable!("an object literal")
        };
        let write = Mutation::Upsert {
            table: table.to_owned(),
            values,
            base_version: None,
        };
        self.client.mutate(vec![write]).expect("written")
    }

    /// One round, taken in: the units it took away.
    fn believes(&mut self) -> Vec<String> {
        match self.client.sync(&mut self.server) {
            SyncOutcome::Ok(report) => report.revoked,
            outcome => panic!("the round failed: {outcome:?}"),
        }
    }

    fn fails(&mut self, code: &str) {
        match self.client.sync(&mut self.server) {
            SyncOutcome::Failed { error_code, .. } => assert_eq!(error_code, code),
            outcome => panic!("the answer was believed: {outcome:?}"),
        }
    }

    fn doubts(&mut self) {
        self.fails(DOUBTED);
    }

    fn at(&mut self, now_ms: i64) -> &mut Self {
        self.client.set_now_ms(now_ms);
        self
    }

    fn tasks(&self) -> Vec<Value> {
        let rows = self.client.query("SELECT id FROM tasks ORDER BY id", &[]);
        let rows = rows.expect("read");
        rows.into_iter().map(|row| row["id"].clone()).collect()
    }

    fn holds_everything(&self) {
        assert_eq!(self.tasks(), ["t1", "t2"]);
        assert_eq!(self.client.pending_commit_ids(), [self.waits.as_str()]);
        assert!(self.client.rejections().is_empty());
        for unit in self.client.units().expect("units") {
            assert_eq!(unit.status, UnitStatus::Active);
        }
    }

    /// The change that waited left the queue unsaved, but is not lost: it is kept as refused, with what it wrote.
    fn waits_no_more(&self) {
        assert!(self.client.pending_commit_ids().is_empty());
        let all = CommitOutcomeQuery {
            limit: None,
            active_only: true,
        };
        let kept = self.client.commit_outcomes(all).expect("outcomes");
        let kept = kept
            .iter()
            .find(|kept| kept.client_commit_id == self.waits)
            .expect("the change that waited");
        assert_eq!(kept.status, CommitOutcomeStatus::Rejected);
        assert!(kept
            .operations
            .as_ref()
            .is_some_and(|wrote| !wrote.is_empty()));
    }
}

fn in_memory() -> SyncClient {
    let limits = ClientLimits::default();
    SyncClient::new("ana.1".to_owned(), &schema(), limits).expect("a client")
}

fn sql(path: &Path, statement: &str) {
    let file = rusqlite::Connection::open(path).expect("opens");
    file.execute_batch(statement).expect("done");
}

fn open(path: &Path, schema: &Value) -> SyncClient {
    let (limits, path) = (ClientLimits::default(), path.to_str().expect("a path"));
    SyncClient::open_path("ana.1".to_owned(), schema, limits, path).expect("opens")
}

#[test]
fn one_answer_that_takes_everything_away_takes_nothing() {
    let mut device = Device::new(in_memory());
    device.server.is_stuck = true;
    device.doubts();
    assert_eq!(device.server.pushed, [device.waits.as_str()]);
    device.holds_everything();

    // Nothing more is sent while in doubt: this server would refuse it, and keep to that.
    let later = device.write("t3");
    device.doubts();
    assert!(device.server.pushed.is_empty());

    // It is well again. What it refused unread goes out under a new id, in its old place, and is taken.
    device.server.is_stuck = false;
    device.believes();
    assert!(device.server.pushed.is_empty());
    assert!(device.client.sync_needed());
    device.believes();
    assert_eq!(device.server.pushed, [format!("{}~1", device.waits), later]);
    assert_eq!(device.tasks(), ["t1", "t2", "t3"]);
    assert!(device.client.pending_commit_ids().is_empty());
    assert!(device.client.rejections().is_empty());
}

#[test]
fn a_refusal_whose_answer_was_lost_is_asked_about_anew() {
    let mut device = Device::new(in_memory());
    device.server.is_stuck = true;
    device.server.loses_the_answer = true;
    device.fails("test.lost");
    // The person writes the same row again, which must not arrive before the write that waits.
    let later = device.write("t2");

    // The server is well when it is asked again, and repeats what it kept.
    device.server.is_stuck = false;
    device.believes();
    assert_eq!(device.server.pushed, [device.waits.as_str()]);
    let pending = [device.waits.clone(), later.clone()];
    assert_eq!(device.client.pending_commit_ids(), pending);
    assert!(device.client.rejections().is_empty());
    assert!(device.client.sync_needed());
    device.believes();
    assert_eq!(device.server.pushed, [format!("{}~1", device.waits), later]);
    assert!(device.client.pending_commit_ids().is_empty());
    assert_eq!(device.tasks(), ["t1", "t2"]);
}

/// A client without these rules asked, and the answer was lost; then keeper was updated.
#[test]
fn what_waits_in_an_older_clients_file_was_perhaps_asked_about() {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("replica.sqlite");
    let mut device = Device::new(open(&path, &schema()));
    device.server.is_stuck = true;
    device.server.loses_the_answer = true;
    device.fails("test.lost");
    device.server.is_stuck = false;
    sql(&path, "DELETE FROM _syncular_meta WHERE key LIKE 'keeper%'");
    device.client = in_memory();
    device.client = open(&path, &schema());

    let later = device.write("t2");
    let outcome = device.client.sync_until_idle(&mut device.server, None);
    assert!(matches!(outcome, SyncOutcome::Ok(_)), "{outcome:?}");
    let sent = [format!("{}~1", device.waits), later];
    assert!(device.server.taken.ends_with(&sent));
}

/// The same whether the process ended between the two or not.
#[test]
fn what_was_asked_is_forgotten_after_the_new_id_is_kept() {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("replica.sqlite");
    let mut device = Device::new(open(&path, &schema()));
    device.server.is_stuck = true;
    device.server.loses_the_answer = true;
    device.fails("test.lost");
    device.server.is_stuck = false;
    let later = device.write("t2");

    // Nothing can be deleted from the notes: as if the process ended just before that.
    let file = rusqlite::Connection::open(&path).expect("opens");
    file.execute_batch(
        "CREATE TRIGGER ends BEFORE DELETE ON _syncular_meta BEGIN SELECT RAISE(ABORT, 'ends'); END",
    )
    .expect("a trigger");
    device.fails("storage.failed");
    file.execute_batch("DROP TRIGGER ends").expect("dropped");
    drop(file);
    device.client = in_memory();
    device.client = open(&path, &schema());

    let mut sent = Vec::new();
    for _ in 0..4 {
        device.believes();
        sent.append(&mut device.server.pushed);
    }
    assert_eq!(sent, [format!("{}~1", device.waits), later]);
}

/// A commit that leaves the queue another way than by an answer holds nothing up.
#[test]
fn a_change_after_one_that_was_given_up_is_sent() {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("replica.sqlite");
    let mut device = Device::new(open(&path, &schema()));
    device.believes();

    // The server does not take its body.
    let body = device.client.upload_blob(b"a body", None, None);
    let body = body.expect("staged").to_string();
    device.upsert(
        "files",
        json!({"id": "f1", "project_id": "p1", "body": body}),
    );
    device.believes();
    assert!(device.client.pending_commit_ids().is_empty());
    let (one, two) = (device.write("t3"), device.write("t4"));
    let before = device.server.requests;
    let outcome = device.client.sync_until_idle(&mut device.server, None);
    assert!(matches!(outcome, SyncOutcome::Ok(_)), "{outcome:?}");
    assert!(device.client.pending_commit_ids().is_empty());
    let taken = |id: &String| device.server.kept.contains_key(id);
    assert!(taken(&one) && taken(&two));
    assert!(device.server.requests - before <= 3, "and at once");

    // The answer is lost, and the change no longer fits a new schema.
    device.write("t5");
    device.server.loses_the_answer = true;
    device.fails("test.lost");
    let mut next = schema();
    next["version"] = json!(2);
    let columns = next["tables"][0]["columns"].as_array_mut();
    columns.expect("columns").pop();
    device.client = in_memory();
    device.client = open(&path, &next);
    let _ = device.client.sync_until_idle(&mut device.server, None);
    let later = device.upsert("tasks", json!({"id": "t6", "project_id": "p1"}));
    let _ = device.client.sync_until_idle(&mut device.server, None);
    assert!(device.server.kept.contains_key(&later));
    assert!(device.client.pending_commit_ids().is_empty());
}

/// A request that holds fewer commits than the one whose answer was lost says nothing of the others.
#[test]
fn a_shorter_request_does_not_answer_for_a_longer_one() {
    let mut tried = 0;
    for cap in 380..560 {
        let limits = ClientLimits {
            max_push_request_bytes: Some(cap),
            ..ClientLimits::default()
        };
        let mut device = Device {
            client: SyncClient::new("ana.1".to_owned(), &schema(), limits).expect("a client"),
            server: Server::default(),
            waits: String::new(),
        };
        for unit in [unit("project_id", "p1"), unit("org_id", "o1")] {
            let id = device.client.subscribe(unit).expect("registered");
            device.server.units.push(id);
        }
        if !matches!(device.client.sync(&mut device.server), SyncOutcome::Ok(_)) {
            continue;
        }
        let (one, older) = (device.write("t1"), device.write("t2"));
        device.server.is_stuck = true;
        device.server.loses_the_answer = true;
        let _ = device.client.sync(&mut device.server);
        if device.server.pushed != [one, older.clone()] {
            continue;
        }
        tried += 1;
        device.server.is_stuck = false;
        let newer = device.write("t2");
        let mut sent = Vec::new();
        for _ in 0..8 {
            let _ = device.client.sync(&mut device.server);
            sent.append(&mut device.server.pushed);
        }
        let at = |id: &str| sent.iter().position(|sent| sent == id);
        assert!(at(&newer).is_some(), "cap {cap}: {sent:?}");
        assert!(
            at(&format!("{older}~1")) < at(&newer),
            "cap {cap}: {sent:?}"
        );
    }
    assert!(tried > 0, "no such cap");
}

#[test]
fn a_change_that_is_refused_unread_time_after_time_is_refused() {
    let mut device = Device::new(in_memory());
    device.server.units.clear();
    device.server.is_stuck = true;
    device.at(MINUTE).believes();
    assert!(device.client.sync_needed(), "the round after sends it");
    // As often as it likes within a moment.
    let before = device.server.requests;
    for _ in 0..3 {
        let outcome = device.client.sync_until_idle(&mut device.server, None);
        assert!(matches!(outcome, SyncOutcome::Ok(_)), "{outcome:?}");
    }
    assert!(device.server.requests - before <= 4);
    device.holds_everything();
    for minute in [4, 8, 10] {
        device.at(minute * MINUTE).believes();
        device.holds_everything();
    }
    device.at(12 * MINUTE).believes();
    device.waits_no_more();
}

#[test]
fn a_commit_out_of_the_servers_memory_does_not_show_that_it_is_well() {
    let mut device = Device::new(in_memory());
    device.server.loses_the_answer = true;
    device.fails("test.lost");
    device.server.is_stuck = true;
    device.doubts();
    device.holds_everything();
}

#[test]
fn a_server_that_goes_on_saying_so_is_believed_and_what_waited_is_kept() {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("replica.sqlite");
    let mut device = Device::new(open(&path, &schema()));
    device.server.is_stuck = true;

    // Often, but all within a minute; then a closed lid, and one more in the morning.
    for second in 0..20 {
        device.at(MINUTE + second * 1_000).doubts();
    }
    device.at(600 * MINUTE).doubts();
    device.holds_everything();

    // A good answer in between, and it counts from the beginning.
    device.server.is_stuck = false;
    device.at(601 * MINUTE).believes();
    device.server.is_stuck = true;
    for minute in [601, 604, 607, 610] {
        device.at(minute * MINUTE).doubts();
    }
    device.holds_everything();

    // Nine minutes by now. The clock is set back, which is no time either; nor does a restart lose the count.
    device.at(20 * MINUTE).doubts();
    device.client = in_memory();
    device.client = open(&path, &schema());
    device.holds_everything();

    assert_eq!(device.at(21 * MINUTE).believes().len(), 2);
    assert!(device.tasks().is_empty());
    // What waited is sent once more, and refused for good by a server that keeps saying so.
    for minute in 22..60 {
        device.at(minute * MINUTE).believes();
    }
    device.waits_no_more();
}

/// Once it is believed, what was held back does not make the client ask without a pause.
#[test]
fn a_server_that_refuses_everything_unread_is_not_asked_without_a_pause() {
    for is_chained in [true, false] {
        let mut device = Device::new(in_memory());
        device.believes();
        if is_chained {
            // The second waits for the first, whose version it needs.
            for title in ["one", "two"] {
                let Value::Object(values) = json!({"id": "t1", "title": title}) else {
                    unreachable!("an object literal")
                };
                let patch = Mutation::Patch {
                    table: "tasks".to_owned(),
                    values,
                    base_version: Some(5),
                };
                device.client.mutate(vec![patch]).expect("written");
            }
        }
        device.server.is_stuck = true;
        for minute in [1, 4, 7, 10] {
            device.at(minute * MINUTE).doubts();
        }
        assert_eq!(device.at(12 * MINUTE).believes().len(), 2);
        if !is_chained {
            // One more than a request holds.
            for n in 0..501 {
                device.write(&format!("n{n}"));
            }
        }
        let before = device.server.requests;
        for _ in 0..3 {
            let _ = device.client.sync_until_idle(&mut device.server, None);
        }
        let asked = device.server.requests - before;
        assert!(asked <= 6, "chained: {is_chained}, {asked} requests");
        assert!(!device.client.pending_commit_ids().is_empty());
    }
}

/// Used for four minutes at a time, a device believes it as well.
#[test]
fn short_sessions_add_up() {
    let mut device = Device::new(in_memory());
    device.believes();
    device.server.withdraws = device.server.units.clone();
    for session in 0..2 {
        for minute in 0..=4 {
            device.at((session * 60 + minute) * MINUTE).doubts();
        }
    }
    device.at(120 * MINUTE).doubts();
    device.at(121 * MINUTE).doubts();
    assert_eq!(device.at(122 * MINUTE).believes().len(), 2);
}

#[test]
fn one_unit_of_several_is_taken_away_at_once() {
    let mut device = Device::new(in_memory());
    let tasks = device.server.units[0].clone();
    device.server.withdraws = vec![tasks.clone()];
    assert_eq!(device.believes(), [tasks]);
    assert!(device.tasks().is_empty());
}

#[test]
fn the_only_unit_is_taken_away_at_once() {
    let mut device = Device::with(in_memory(), vec![unit("project_id", "p1")]);
    device.believes();
    let tasks = device.server.units.clone();
    device.server.withdraws = tasks.clone();
    assert_eq!(device.believes(), tasks);
}

/// A replica that has come down to one unit is not told the truth by a server that refuses a change unread.
#[test]
fn the_only_unit_is_doubted_where_a_change_was_refused_unread() {
    let mut device = Device::with(in_memory(), vec![unit("project_id", "p1")]);
    device.server.is_stuck = true;
    device.doubts();
    device.doubts();
    device.holds_everything();
}

/// The server's memory says that it took one change, and it withdraws the only unit: what waits besides is not lost.
#[test]
fn the_only_unit_is_doubted_while_something_waits() {
    let mut device = Device::with(in_memory(), vec![unit("project_id", "p1")]);
    device.server.loses_the_answer = true;
    device.fails("test.lost");
    let later = device.write("t3");
    device.server.is_stuck = true;
    device.doubts();
    assert!(device.client.pending_commit_ids().contains(&later));
    assert_eq!(device.tasks(), ["t1", "t2", "t3"]);
}

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % sides
    }
}

/// What the local database refuses for one round.
const FAULTS: [&str; 6] = [
    "BEFORE INSERT ON _syncular_meta WHEN NEW.key = 'keeperAsked'",
    "BEFORE INSERT ON _syncular_meta WHEN NEW.key = 'keeperSentAnew'",
    "BEFORE INSERT ON _syncular_meta WHEN NEW.key = 'keeperWithdrawn'",
    "BEFORE DELETE ON _syncular_meta WHEN OLD.key = 'keeperAsked'",
    "BEFORE DELETE ON _syncular_meta WHEN OLD.key = 'keeperWithdrawn'",
    "BEFORE INSERT ON _syncular_commit_outcomes",
];

/// One life of a device by chance, under ten minutes, so that nothing may be believed: a stuck server, lost
/// requests and answers, restarts, faults of the local database. Every change arrives once, as it was written.
fn a_life(seed: u64, units: usize) {
    let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("replica.sqlite");
    let limits = ClientLimits {
        max_push_commits_per_request: [None, Some(1), Some(2), Some(3)][dice.roll(4) as usize],
        ..ClientLimits::default()
    };
    let reopen = || {
        let (limits, path) = (limits.clone(), path.to_str().expect("a path"));
        SyncClient::open_path("ana.1".to_owned(), &schema(), limits, path).expect("opens")
    };
    let mut device = Device {
        client: reopen(),
        server: Server::default(),
        waits: String::new(),
    };
    for unit in [unit("project_id", "p1"), unit("org_id", "o1")]
        .into_iter()
        .take(units)
    {
        let id = device.client.subscribe(unit).expect("registered");
        device.server.units.push(id);
    }
    let mut now = MINUTE;
    device.at(now).believes();
    let mut written = Vec::new();
    for _ in 0..40 {
        now += 1_000 * dice.roll(10) as i64;
        device.at(now);
        match dice.roll(12) {
            0..=3 => {
                let row = format!("t{}", dice.roll(3));
                written.push(device.write(&row));
            }
            4 => device.server.is_stuck = true,
            5 => device.server.is_stuck = false,
            6 => device.server.loses_the_answer = true,
            7 => device.server.loses_the_request = true,
            8 => {
                device.client = in_memory();
                device.client = reopen();
            }
            9 => {
                let fault = FAULTS[dice.roll(FAULTS.len() as u64) as usize];
                let refuse = "BEGIN SELECT RAISE(ABORT, 'fault'); END";
                sql(&path, &format!("CREATE TRIGGER fault {fault} {refuse}"));
                let _ = device.client.sync(&mut device.server);
                sql(&path, "DROP TRIGGER fault");
            }
            _ => {
                let _ = device.client.sync(&mut device.server);
            }
        }
    }
    device.server.is_stuck = false;
    device.server.loses_the_answer = false;
    device.server.loses_the_request = false;
    for _ in 0..12 {
        let _ = device.client.sync_until_idle(&mut device.server, None);
    }
    let taken = device.server.taken.iter();
    let taken: Vec<&str> = taken
        .map(|id| id.split_once('~').map_or(id.as_str(), |(own, _)| own))
        .collect();
    let life = format!("life {seed} with {units} unit(s)");
    assert_eq!(taken, written, "{life}");
    assert!(device.client.pending_commit_ids().is_empty(), "{life}");
    assert!(device.client.rejections().is_empty(), "{life}");
}

#[test]
fn every_change_arrives_once_and_in_order_whatever_happens() {
    (1..=12).for_each(|seed| a_life(seed, 2));
}

#[test]
fn so_it_does_where_one_unit_is_served() {
    (1..=12).for_each(|seed| a_life(seed, 1));
}

#[test]
fn a_doubted_withdrawal_marks_arrears_across_restart_until_a_whole_round() {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("replica.sqlite");
    let reopen = || {
        SyncClient::open_path(
            "ana.1".to_owned(),
            &schema(),
            ClientLimits::default(),
            path.to_str().expect("a path"),
        )
        .expect("opens")
    };
    let mut device = Device::new(reopen());
    device.at(MINUTE).believes();
    device
        .client
        .clear_arrears()
        .expect("clears initial arrears");
    assert!(!device.client.has_arrears());

    // A doubted total withdrawal leaves rows intact for the owner but marks arrears so
    // non-owner callers stay quiet until a whole round confirms server state.
    device.server.is_stuck = true;
    device.at(2 * MINUTE).doubts();
    assert!(
        device.client.has_arrears(),
        "doubted withdrawal must set arrears immediately"
    );

    // Arrears survives closing and reopening the replica file.
    drop(device.client);
    device.client = reopen();
    assert!(
        device.client.has_arrears(),
        "arrears from a doubted withdrawal must survive restart"
    );

    // A normal whole round clears the doubt and lets the host clear arrears.
    device.server.is_stuck = false;
    device.at(3 * MINUTE).believes();
    device
        .client
        .clear_arrears()
        .expect("clears after whole round");
    assert!(!device.client.has_arrears());
}
