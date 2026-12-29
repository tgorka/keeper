//! A replica over the contract's own tables, in memory: every migration of
//! `syncular/`, rows a test puts there, a revision that rises with each of them, and
//! what the server answers as the test sets it.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use keeper_ports::{
    Arrears, BlobBody, CommandResult, Covered, Delivery, LinkState, Peer, RefusedCommit, Replica,
    ReplicaError, ReplicaState, RowOp, RowWrites, Unit, UploadRefusal, WindowBase, WindowState,
};
use rusqlite::types::ValueRef;
use rusqlite::Connection;
use serde_json::{json, Map, Value};
use tokio::sync::watch;

type Row = Map<String, Value>;

/// A replica file with the contract's tables, in memory.
pub struct Tables {
    db: Mutex<Connection>,
    revision: AtomicUsize,
    /// What [`Replica::remote_query`] answers, whatever is asked.
    pub remote: Mutex<Vec<Row>>,
    /// What [`Replica::granted`] answers, whatever is asked.
    pub granted: Mutex<Vec<String>>,
    /// The tables none of whose units is held here.
    pub ungranted: Mutex<Vec<String>>,
    /// The rows the next round brings: they are at the server, and not here.
    pub coming: Mutex<Vec<(String, Value)>>,
    /// The server answers no round.
    pub is_unheard: AtomicBool,
    /// What [`Replica::arrears`] says: more is known to come.
    pub is_behind: AtomicBool,
    /// What [`Replica::arrears`] says: initial server check is still in flight.
    pub is_asking: AtomicBool,
    state: watch::Sender<ReplicaState>,
}

impl Tables {
    /// The tables, empty.
    #[must_use]
    pub fn new() -> Self {
        let db = Connection::open_in_memory().expect("a database");
        let migrations = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../syncular/migrations");
        let mut all: Vec<_> = std::fs::read_dir(migrations)
            .expect("the contract's migrations")
            .map(|entry| entry.expect("a migration").path().join("up.sql"))
            .collect();
        all.sort();
        for file in all {
            db.execute_batch(&std::fs::read_to_string(&file).expect("sql"))
                .unwrap_or_else(|error| panic!("{}: {error}", file.display()));
        }
        db.execute_batch("PRAGMA foreign_keys = OFF")
            .expect("rows in any order");
        // Syncular's replica exposes `_sync_version` on every synced table.
        let tables: Vec<String> = db
            .prepare(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
            )
            .and_then(|mut rows| rows.query_map([], |row| row.get(0))?.collect())
            .expect("tables");
        for table in tables {
            db.execute_batch(&format!(
                "ALTER TABLE \"{table}\" ADD COLUMN _sync_version INTEGER DEFAULT 1"
            ))
            .unwrap_or_else(|error| panic!("{table}: {error}"));
        }
        Self {
            db: Mutex::new(db),
            revision: AtomicUsize::new(1),
            remote: Mutex::default(),
            granted: Mutex::default(),
            ungranted: Mutex::default(),
            coming: Mutex::default(),
            is_unheard: AtomicBool::new(false),
            is_behind: AtomicBool::new(false),
            is_asking: AtomicBool::new(false),
            state: watch::Sender::new(ReplicaState {
                link: LinkState::Connected,
                outbox: 0,
                directory: 0,
                rows: 0,
                claims: 0,
                presence: 0,
                presence_known: false,
            }),
        }
    }

    fn moved(&self) {
        self.revision.fetch_add(1, Ordering::SeqCst);
        self.state.send_modify(|state| state.rows += 1);
    }

    /// Insert `row`, every other column that needs a value being `x`.
    pub fn put(&self, table: &str, row: Value) {
        let db = self.db.lock().unwrap_or_else(PoisonError::into_inner);
        let columns: Vec<(String, bool)> = db
            .prepare(&format!(
                "SELECT name, \"notnull\" FROM pragma_table_info('{table}')"
            ))
            .and_then(|mut rows| {
                rows.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect()
            })
            .expect("columns");
        let mut names = Vec::new();
        let mut values: Vec<rusqlite::types::Value> = Vec::new();
        for (name, needed) in columns {
            let value = match row.get(&name) {
                Some(Value::String(text)) => text.clone().into(),
                Some(Value::Number(number)) => number.as_i64().expect("whole").into(),
                Some(Value::Null) => rusqlite::types::Value::Null,
                Some(json) => json.to_string().into(),
                None if needed => "x".to_owned().into(),
                None => continue,
            };
            names.push(name);
            values.push(value);
        }
        let marks = vec!["?"; names.len()].join(", ");
        db.execute(
            &format!(
                "INSERT INTO {table} ({}) VALUES ({marks})",
                names.join(", ")
            ),
            rusqlite::params_from_iter(values),
        )
        .unwrap_or_else(|error| panic!("{table}: {error}"));
        self.moved();
    }

    /// Run `sql` over the rows.
    pub fn run(&self, sql: &str) {
        self.db
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .execute_batch(sql)
            .expect("sql");
        self.moved();
    }
}

impl Default for Tables {
    fn default() -> Self {
        Self::new()
    }
}

fn no<T>() -> Result<T, ReplicaError> {
    Err(ReplicaError::NotSyncing)
}

impl Replica for Tables {
    fn mutate(&self, _: Vec<RowOp>) -> Result<String, ReplicaError> {
        no()
    }
    fn query(&self, sql: &str, params: &[Value]) -> Result<Vec<Row>, ReplicaError> {
        self.query_at(sql, params).map(|(rows, _)| rows)
    }
    fn query_at(
        &self,
        sql: &str,
        params: &[Value],
    ) -> Result<(Vec<Row>, Option<String>), ReplicaError> {
        let failed = |error: rusqlite::Error| ReplicaError::Client(format!("{error}: {sql}"));
        let db = self.db.lock().unwrap_or_else(PoisonError::into_inner);
        let mut statement = db.prepare(sql).map_err(failed)?;
        let names: Vec<String> = statement.column_names().map(str::to_owned).collect();
        let params = params.iter().map(|value| match value {
            Value::String(text) => rusqlite::types::Value::Text(text.clone()),
            Value::Number(number) => {
                rusqlite::types::Value::Integer(number.as_i64().expect("whole"))
            }
            _ => rusqlite::types::Value::Null,
        });
        let rows = statement
            .query_map(rusqlite::params_from_iter(params), |row| {
                let mut read = Row::new();
                for (at, name) in names.iter().enumerate() {
                    let value = match row.get_ref(at)? {
                        ValueRef::Text(text) => json!(String::from_utf8_lossy(text)),
                        ValueRef::Integer(number) => json!(number),
                        _ => Value::Null,
                    };
                    read.insert(name.clone(), value);
                }
                Ok(read)
            })
            .map_err(failed)?
            .collect::<Result<_, _>>()
            .map_err(failed)?;
        Ok((rows, Some(self.revision.load(Ordering::SeqCst).to_string())))
    }
    fn query_covered(
        &self,
        sql: &str,
        params: &[Value],
        _: &WindowBase,
        _: &[String],
    ) -> Result<Covered, ReplicaError> {
        Ok((self.query(sql, params)?, Vec::new()))
    }
    fn subscribe(&self, _: Unit) -> Result<(), ReplicaError> {
        Ok(())
    }
    fn set_window(&self, _: &WindowBase, _: &[String]) -> Result<(), ReplicaError> {
        Ok(())
    }
    fn window_state(&self, _: &WindowBase) -> Result<WindowState, ReplicaError> {
        Ok(WindowState::default())
    }
    fn set_presence(&self, _: &str, _: Option<Value>) -> Result<(), ReplicaError> {
        no()
    }
    fn presence(&self, _: &str) -> Result<Vec<Peer>, ReplicaError> {
        Ok(Vec::new())
    }
    fn commit_with_blobs(&self, _: Vec<BlobBody>, _: Vec<RowOp>) -> Result<String, ReplicaError> {
        no()
    }
    fn fetch_blob(&self, _: &str) -> Result<Vec<u8>, ReplicaError> {
        no()
    }
    fn cached_blob(&self, _: &str) -> Result<Vec<u8>, ReplicaError> {
        no()
    }
    fn delivery(&self, _: &str) -> Result<Delivery, ReplicaError> {
        no()
    }
    fn row_writes(&self, _: &str, _: &str, _: Option<&str>) -> Result<RowWrites, ReplicaError> {
        no()
    }
    fn refused_commits(&self, _: &str) -> Result<Vec<RefusedCommit>, ReplicaError> {
        Ok(Vec::new())
    }
    /// Every unit there is.
    fn granted(&self, table: &str, _: &str) -> Result<Vec<String>, ReplicaError> {
        let ungranted = self.ungranted.lock();
        let ungranted = ungranted.unwrap_or_else(PoisonError::into_inner);
        if ungranted.iter().any(|held| held == table) {
            return Ok(Vec::new());
        }
        Ok(self
            .granted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone())
    }
    fn revoked_units(&self, _: &WindowBase) -> Result<Vec<String>, ReplicaError> {
        Ok(Vec::new())
    }
    fn upload_refusals(&self) -> Vec<UploadRefusal> {
        Vec::new()
    }
    fn blob_cache_bytes(&self) -> Result<u64, ReplicaError> {
        no()
    }
    fn mutate_superseding(&self, _: Vec<RowOp>, _: Vec<String>) -> Result<String, ReplicaError> {
        no()
    }
    fn remote_query(&self, _: &str, _: Value) -> Result<Vec<Row>, ReplicaError> {
        Ok(self
            .remote
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone())
    }
    fn remote_command(&self, _: &str, _: &str, _: Value) -> Result<CommandResult, ReplicaError> {
        no()
    }
    fn sync_now(&self) {}
    fn caught_up(&self, gives_up: &dyn Fn() -> bool) -> Result<bool, ReplicaError> {
        while self.is_unheard.load(Ordering::SeqCst) {
            if gives_up() {
                return Ok(false);
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let mut coming = self.coming.lock().unwrap_or_else(PoisonError::into_inner);
        for (table, row) in coming.drain(..) {
            self.put(&table, row);
        }
        Ok(true)
    }
    fn arrears(&self) -> Arrears {
        let behind = self.is_behind.load(Ordering::SeqCst);
        let asking = self.is_asking.load(Ordering::SeqCst);
        Arrears {
            behind,
            asking,
            turn: u64::from(behind),
        }
    }
    fn state(&self) -> ReplicaState {
        *self.state.borrow()
    }
    fn watch(&self) -> watch::Receiver<ReplicaState> {
        self.state.subscribe()
    }
    fn close(&self) {}
    fn join(&self) -> bool {
        true
    }
}
