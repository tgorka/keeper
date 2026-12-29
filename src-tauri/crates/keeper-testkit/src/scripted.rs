//! A real replica with a scripted server port: which `actors` directories
//! its last pull was granted, and what a remote query answers (story 123.4's
//! wire tests; 123.7's listing rule over a real socket).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use keeper_ports::{
    BlobBody, CommandResult, Covered, Delivery, LinkState, Peer, RefusedCommit, Replica,
    ReplicaError, ReplicaState, RowOp, RowWrites, RowsAt, Unit, UploadRefusal, WindowBase,
    WindowState,
};
use serde_json::{Map, Value};
use tokio::sync::watch;

/// Rows a query answers.
type Rows = Vec<Map<String, Value>>;
/// A link, and whether who is present is known over it.
type Says = (LinkState, bool);
type Remote = Box<dyn Fn(&str, &Value) -> Option<Result<Rows, ReplicaError>> + Send + Sync>;

/// Wraps `inner`: every call goes to it except `granted("actors", "dir")`,
/// which answers [`Scripted::set_granted`], a local query a
/// [`Scripted::set_rows`] prefix begins, and `remote_query`, which answers
/// [`Scripted::set_answer`] and records the call. Its link reads connected.
pub struct Scripted {
    inner: Arc<dyn Replica>,
    granted: Mutex<Vec<String>>,
    remote: Mutex<Vec<(String, Value)>>,
    answers: Mutex<HashMap<String, Vec<Map<String, Value>>>>,
    rows: Mutex<Vec<(String, Rows)>>,
    server: Mutex<Option<Remote>>,
    /// What was told on each presence key while the link said connected.
    told: Mutex<Vec<(String, Option<Value>)>>,
    /// The units it was asked to hold, in order.
    held: Mutex<Vec<Unit>>,
    /// How often its file still changes, for a replica that tells its revision.
    moves: Mutex<Option<u32>>,
    /// The link it says it has, and its states with that in them; none, and it
    /// says connected and tells `inner`'s states.
    link: Option<(watch::Sender<Says>, watch::Receiver<ReplicaState>)>,
}

impl Scripted {
    /// [`Scripted::new`], whose link is what [`Scripted::set_link`] says,
    /// connected at first, until `inner` closes.
    pub fn linked(inner: Arc<dyn Replica>) -> Self {
        let (link, mut says) = watch::channel((LinkState::Connected, false));
        let mut inners = inner.watch();
        let with = |state: ReplicaState, (link, presence_known)| match state.link {
            LinkState::Closed => state,
            _ => ReplicaState {
                link,
                presence_known,
                ..state
            },
        };
        let (tell, states) = watch::channel(with(*inners.borrow(), *link.borrow()));
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().build();
            runtime.expect("a runtime").block_on(async {
                loop {
                    let (state, link) = (*inners.borrow_and_update(), *says.borrow_and_update());
                    tell.send_replace(with(state, link));
                    let more = tokio::select! {
                        more = inners.changed() => more,
                        more = says.changed() => more,
                    };
                    if more.is_err() {
                        return;
                    }
                }
            });
        });
        Self {
            link: Some((link, states)),
            ..Self::new(inner)
        }
    }

    /// From now on its link is `link`, over which nobody is known to be present.
    pub fn set_link(&self, link: LinkState) {
        if let Some((says, _)) = &self.link {
            says.send_replace((link, false));
        }
    }

    /// Its link is connected, and whoever was present there has reached it.
    pub fn know_presence(&self) {
        if let Some((says, _)) = &self.link {
            says.send_replace((LinkState::Connected, true));
        }
    }

    /// Every document told on a presence key, in order, `None` for a leave.
    pub fn told(&self) -> Vec<(String, Option<Value>)> {
        let told = self.told.lock().unwrap_or_else(PoisonError::into_inner);
        told.clone()
    }

    /// Script nothing yet: no directory granted, every remote query empty.
    pub fn new(inner: Arc<dyn Replica>) -> Self {
        Self {
            inner,
            granted: Mutex::new(Vec::new()),
            remote: Mutex::new(Vec::new()),
            answers: Mutex::new(HashMap::new()),
            rows: Mutex::new(Vec::new()),
            server: Mutex::new(None),
            held: Mutex::default(),
            told: Mutex::default(),
            moves: Mutex::default(),
            link: None,
        }
    }

    /// Whatever `answer` answers is the server's answer to a remote query,
    /// before those of [`Scripted::set_answer`].
    pub fn set_server(
        &self,
        answer: impl Fn(&str, &Value) -> Option<Result<Rows, ReplicaError>> + Send + Sync + 'static,
    ) {
        *self.server.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new(answer));
    }

    /// What a local query whose SQL begins with `prefix` answers, in place
    /// of `inner` (an `actors` directory over a replica with no such table,
    /// story 123.7).
    pub fn set_rows(&self, prefix: &str, rows: Vec<Map<String, Value>>) {
        self.rows
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((prefix.to_string(), rows));
    }

    /// The `actors` directories the last pull was granted.
    pub fn set_granted(&self, dirs: &[&str]) {
        let mut guard = self.granted.lock().unwrap_or_else(PoisonError::into_inner);
        *guard = dirs.iter().map(|dir| (*dir).to_string()).collect();
    }

    /// What `remote_query(name, {proposal_id|id})` answers, keyed `name:id`.
    pub fn set_answer(&self, key: &str, rows: Vec<Map<String, Value>>) {
        self.answers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key.to_string(), rows);
    }

    /// From now on it tells the revision of its file, which changes before
    /// each of the next `moves` readings and then rests.
    pub fn set_moves(&self, moves: u32) {
        *self.moves.lock().unwrap_or_else(PoisonError::into_inner) = Some(moves);
    }

    /// The units it was asked to hold, in order.
    pub fn held(&self) -> Vec<Unit> {
        self.held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Every remote query made, in order.
    pub fn remote_calls(&self) -> Vec<(String, Value)> {
        self.remote
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Replica for Scripted {
    fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
        self.inner.mutate(ops)
    }

    fn query(&self, sql: &str, params: &[Value]) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        let scripted = self
            .rows
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(prefix, _)| sql.starts_with(prefix.as_str()))
            .map(|(_, rows)| rows.clone());
        match scripted {
            Some(rows) => Ok(rows),
            None => self.inner.query(sql, params),
        }
    }

    fn query_at(&self, sql: &str, params: &[Value]) -> Result<RowsAt, ReplicaError> {
        let rows = self.query(sql, params)?;
        let mut moves = self.moves.lock().unwrap_or_else(PoisonError::into_inner);
        let revision = moves.as_mut().map(|left| {
            let now = left.to_string();
            *left = left.saturating_sub(1);
            now
        });
        Ok((rows, revision))
    }

    fn query_covered(
        &self,
        sql: &str,
        params: &[Value],
        base: &WindowBase,
        units: &[String],
    ) -> Result<Covered, ReplicaError> {
        self.inner.query_covered(sql, params, base, units)
    }

    fn subscribe(&self, unit: Unit) -> Result<(), ReplicaError> {
        self.held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(unit.clone());
        self.inner.subscribe(unit)
    }

    fn set_window(&self, base: &WindowBase, units: &[String]) -> Result<(), ReplicaError> {
        self.inner.set_window(base, units)
    }

    fn window_state(&self, base: &WindowBase) -> Result<WindowState, ReplicaError> {
        self.inner.window_state(base)
    }

    fn set_presence(&self, scope_key: &str, doc: Option<Value>) -> Result<(), ReplicaError> {
        if self.link.is_none() || self.state().link != LinkState::Connected {
            return self.inner.set_presence(scope_key, doc);
        }
        let mut told = self.told.lock().unwrap_or_else(PoisonError::into_inner);
        told.push((scope_key.to_owned(), doc));
        Ok(())
    }

    fn presence(&self, scope_key: &str) -> Result<Vec<Peer>, ReplicaError> {
        self.inner.presence(scope_key)
    }

    fn commit_with_blobs(
        &self,
        blobs: Vec<BlobBody>,
        ops: Vec<RowOp>,
    ) -> Result<String, ReplicaError> {
        self.inner.commit_with_blobs(blobs, ops)
    }

    fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
        self.inner.fetch_blob(blob)
    }

    fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
        self.inner.cached_blob(blob)
    }

    fn delivery(&self, commit_id: &str) -> Result<Delivery, ReplicaError> {
        self.inner.delivery(commit_id)
    }

    fn row_writes(
        &self,
        table: &str,
        row_id: &str,
        field: Option<&str>,
    ) -> Result<RowWrites, ReplicaError> {
        self.inner.row_writes(table, row_id, field)
    }

    fn refused_commits(&self, table: &str) -> Result<Vec<RefusedCommit>, ReplicaError> {
        self.inner.refused_commits(table)
    }

    fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError> {
        if table == "actors" && variable == "dir" {
            Ok(self
                .granted
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone())
        } else {
            self.inner.granted(table, variable)
        }
    }

    fn awaited(&self, unit: &Unit) -> Result<bool, ReplicaError> {
        self.inner.awaited(unit)
    }

    fn revoked_units(&self, base: &WindowBase) -> Result<Vec<String>, ReplicaError> {
        self.inner.revoked_units(base)
    }

    fn upload_refusals(&self) -> Vec<UploadRefusal> {
        self.inner.upload_refusals()
    }

    fn blob_cache_bytes(&self) -> Result<u64, ReplicaError> {
        self.inner.blob_cache_bytes()
    }

    fn mutate_superseding(
        &self,
        ops: Vec<RowOp>,
        earlier: Vec<String>,
    ) -> Result<String, ReplicaError> {
        self.inner.mutate_superseding(ops, earlier)
    }

    fn remote_query(
        &self,
        name: &str,
        params: Value,
    ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        let id = params["proposal_id"]
            .as_str()
            .or_else(|| params["id"].as_str())
            .unwrap_or("");
        let key = format!("{name}:{id}");
        let server = self.server.lock().unwrap_or_else(PoisonError::into_inner);
        let answer = server.as_ref().and_then(|answer| answer(name, &params));
        drop(server);
        self.remote
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((name.to_string(), params));
        if let Some(answer) = answer {
            return answer;
        }
        Ok(self
            .answers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
            .cloned()
            .unwrap_or_default())
    }

    fn remote_command(
        &self,
        descriptor: &str,
        request_id: &str,
        envelope: Value,
    ) -> Result<CommandResult, ReplicaError> {
        self.inner.remote_command(descriptor, request_id, envelope)
    }

    fn sync_now(&self) {
        self.inner.sync_now();
    }

    fn caught_up(&self, gives_up: &dyn Fn() -> bool) -> Result<bool, ReplicaError> {
        self.inner.caught_up(gives_up)
    }

    fn arrears(&self) -> keeper_ports::Arrears {
        self.inner.arrears()
    }

    fn state(&self) -> ReplicaState {
        if let Some((says, _)) = &self.link {
            let state = self.inner.state();
            return match state.link {
                LinkState::Closed => state,
                _ => ReplicaState {
                    link: says.borrow().0,
                    presence_known: says.borrow().1,
                    ..state
                },
            };
        }
        ReplicaState {
            link: LinkState::Connected,
            ..self.inner.state()
        }
    }

    fn watch(&self) -> watch::Receiver<ReplicaState> {
        if let Some((_, states)) = &self.link {
            return states.clone();
        }
        self.inner.watch()
    }

    fn close(&self) {
        self.inner.close();
    }

    fn join(&self) -> bool {
        self.inner.join()
    }
}
