//! What keeper's core lends the messages module (D-53): its one state per
//! [`crate::Core`], the table it keeps drafts in, beside the wire's switch in
//! `wire/state.db`, the time and keeper's redactor. Composed where the socket is:
//! `keeperd`, headless or with its window, and the desktop app; never on a phone
//! and never in `keeper-cli serve`.
//!
//! [`MessagesHost`] is made once, when the core starts; every composition of the
//! module is over its one [`Messages`], so a new binding loses no draft and
//! nobody who waits for one.
//!
//! A draft stays in that table until the person decides: nothing here has a way to
//! a homeserver, a drive or another device.

use std::sync::Arc;

use keeper_messages::module::MessagesModule;
use keeper_messages::{Clock, Lent, Messages, Redactor, Store, StoreError};
use keeper_messages_api::{MessagesDoor, MessagesDraftState, MessagesDraftVm};
use keeper_runtime_api::Module;
use rusqlite::types::Type;
use rusqlite::{params, Row};

use crate::desktop::StateHandle;

/// The module's table, made when the store opens. What was being sent when keeper
/// stopped may have gone: every opening is a start, so it says so before anybody
/// reads it.
pub(crate) const TABLES: &str = "
    CREATE TABLE IF NOT EXISTS messages_drafts(
        id TEXT PRIMARY KEY NOT NULL,
        room TEXT NOT NULL,
        body TEXT NOT NULL,
        session TEXT,
        name TEXT,
        door TEXT NOT NULL,
        at_ms INTEGER NOT NULL,
        state TEXT NOT NULL) WITHOUT ROWID;
    UPDATE messages_drafts SET state = 'maybe_sent' WHERE state = 'sending';";

/// The messages module's one state.
pub(crate) struct MessagesHost {
    messages: Arc<Messages>,
}

impl MessagesHost {
    /// The module over `state`'s store. A process with no store of its own
    /// (keeper's window attached to `keeperd`) keeps no draft: `keeperd` does.
    pub(crate) fn new(state: Option<StateHandle>) -> Self {
        Self {
            messages: Messages::new(Lent {
                store: Arc::new(StateDrafts(state)),
                clock: Arc::new(SystemClock),
                redactor: Arc::new(KeeperRedactor),
            }),
        }
    }

    /// The module for one composition.
    pub(crate) fn module(&self) -> Arc<dyn Module> {
        Arc::new(MessagesModule::new(Arc::clone(&self.messages)))
    }
}

struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        keeper_runtime::system_now_ms()
    }
}

/// keeper's redactor: an implementation crate may not import keeper-core.
struct KeeperRedactor;

impl Redactor for KeeperRedactor {
    fn finds_a_secret(&self, text: &str) -> bool {
        !keeper_agents::redact::redact_secrets(text).found.is_empty()
    }
}

/// The drafts in `wire/state.db`.
struct StateDrafts(Option<StateHandle>);

impl StateDrafts {
    fn sql<T>(
        &self,
        f: impl FnOnce(&rusqlite::Connection) -> rusqlite::Result<T>,
    ) -> Result<T, StoreError> {
        let store = self
            .0
            .as_ref()
            .and_then(StateHandle::get)
            .ok_or(StoreError::Closed)?;
        store
            .sql(f)
            .map_err(|error| StoreError::Failed(error.to_string()))
    }
}

const fn door_word(door: MessagesDoor) -> &'static str {
    match door {
        MessagesDoor::Cli => "cli",
        MessagesDoor::Mcp => "mcp",
    }
}

const fn state_word(state: MessagesDraftState) -> &'static str {
    match state {
        MessagesDraftState::Waiting => "waiting",
        MessagesDraftState::Sending => "sending",
        MessagesDraftState::MaybeSent => "maybe_sent",
    }
}

/// The one of `all` that `column` of `row` says. A word this keeper does not know
/// is an error and never a guess: a guessed state could send a message again.
fn one_of<T: Copy>(
    row: &Row<'_>,
    column: usize,
    all: &[T],
    word: fn(T) -> &'static str,
) -> rusqlite::Result<T> {
    let said: String = row.get(column)?;
    let one = all.iter().copied().find(|one| word(*one) == said);
    one.ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            column,
            Type::Text,
            "a word of another keeper's".into(),
        )
    })
}

fn draft(row: &Row<'_>) -> rusqlite::Result<MessagesDraftVm> {
    use MessagesDraftState::{MaybeSent, Sending, Waiting};
    Ok(MessagesDraftVm {
        id: row.get(0)?,
        room: row.get(1)?,
        text: row.get(2)?,
        session: row.get(3)?,
        from: row.get(4)?,
        door: one_of(row, 5, &[MessagesDoor::Cli, MessagesDoor::Mcp], door_word)?,
        // Before all dates is as old as can be.
        at_ms: u64::try_from(row.get::<_, i64>(6)?).unwrap_or(0),
        state: one_of(row, 7, &[Waiting, Sending, MaybeSent], state_word)?,
    })
}

impl Store for StateDrafts {
    fn all(&self) -> Result<Vec<MessagesDraftVm>, StoreError> {
        self.sql(|conn| {
            conn.prepare_cached(
                "SELECT id, room, body, session, name, door, at_ms, state \
                 FROM messages_drafts ORDER BY at_ms, id",
            )?
            .query_map([], draft)?
            .collect()
        })
    }

    fn add(&self, draft: &MessagesDraftVm) -> Result<(), StoreError> {
        let at_ms = i64::try_from(draft.at_ms).unwrap_or(i64::MAX);
        self.sql(|conn| {
            conn.execute(
                "INSERT INTO messages_drafts \
                 (id, room, body, session, name, door, at_ms, state) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    draft.id,
                    draft.room,
                    draft.text,
                    draft.session,
                    draft.from,
                    door_word(draft.door),
                    at_ms,
                    state_word(draft.state)
                ],
            )
        })
        .map(drop)
    }

    fn stands(&self, id: &str, state: MessagesDraftState) -> Result<(), StoreError> {
        self.sql(|conn| {
            conn.execute(
                "UPDATE messages_drafts SET state = ?2 WHERE id = ?1",
                [id, state_word(state)],
            )
        })
        .map(drop)
    }

    fn remove(&self, id: &str) -> Result<(), StoreError> {
        self.sql(|conn| conn.execute("DELETE FROM messages_drafts WHERE id = ?1", [id]))
            .map(drop)
    }
}

#[cfg(test)]
#[path = "tests_drafts.rs"]
mod tests;
