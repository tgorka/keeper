//! Non-secret account registry backed by `keeper.db` (AD-3, NFR-8).
//!
//! `keeper.db` is a WAL-mode SQLite database at `<data_dir>/keeper.db` holding
//! the `accounts` registry. It stores **only** non-secret fields — there is no
//! token column. Access tokens live exclusively in the macOS Keychain; the SDK
//! store lives under `accounts/<account_id>/sdk/`.
//!
//! All functions here are synchronous: a rusqlite [`Connection`] is never held
//! across an `.await`. Callers open, operate, and drop the connection within a
//! single synchronous scope.

use std::path::{Path, PathBuf};

use rusqlite::Connection;

use crate::capture::Placement;
use crate::error::{CoreError, PlatformError};
use crate::vm::{DockBadgeMode, HeldStuck};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// How a person reads agents' turns (Story 109.14, Q109-13 a; Claude
/// desktop's transcript modes). What Rust sends follows it: thinking only in
/// `Thinking` and `Verbose`, and only to a reader of the trace; an answer's
/// details only in `Verbose`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum AgentViewModeVm {
    /// Each turn's work folded into one line above its answer.
    #[default]
    Normal,
    /// Folded, plus the agent's thinking.
    Thinking,
    /// Every turn's work open, the thinking, and each answer's details.
    Verbose,
}

impl AgentViewModeVm {
    /// The `agents.view_mode` word; a word keeper does not know is `Normal`.
    pub fn of(word: &str) -> Self {
        match word {
            "thinking" => Self::Thinking,
            "verbose" => Self::Verbose,
            _ => Self::Normal,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Thinking => "thinking",
            Self::Verbose => "verbose",
        }
    }

    /// The agent's thinking is sent (to a reader of the trace).
    pub fn shows_thinking(self) -> bool {
        matches!(self, Self::Thinking | Self::Verbose)
    }

    /// An answer's model, tokens and timings are sent.
    pub fn shows_details(self) -> bool {
        self == Self::Verbose
    }
}

/// Resolve the `keeper.db` path under a data directory.
fn db_path(data_dir: &Path) -> PathBuf {
    data_dir.join("keeper.db")
}

/// Total number of hues on the per-account hue wheel (0..8).
pub const HUE_WHEEL_SIZE: u8 = 8;

/// How long a contended `keeper.db` writer waits for the write lock before
/// giving up. WAL serializes writers, and the debounced draft save now writes at
/// typing cadence alongside pin/settings/account writes; without a busy timeout a
/// contended write returns `SQLITE_BUSY` instantly and the fire-and-forget draft
/// save swallows it, losing the draft. Mirrors the `archive.db` timeout.
const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// The maximum length (in characters) of a stored composer draft body. A draft is
/// rewritten in full on every debounce flush, so an uncapped multi-megabyte paste
/// turns each keystroke into a multi-megabyte row rewrite and grows `keeper.db`
/// without bound. The cap sits well above any body a homeserver would accept as a
/// single event (Matrix caps an event at 64 KiB, and 16,384 characters stay under
/// that even at four bytes per codepoint), so it never clips a sendable message.
pub const MAX_DRAFT_BODY_CHARS: usize = 16_384;

/// Appended to a draft body clipped at [`MAX_DRAFT_BODY_CHARS`] so the stored
/// draft admits what happened. The user reads this back in the composer (and in
/// the approval pane) instead of being handed a partial body presented as whole.
pub const DRAFT_TRUNCATION_MARKER: &str =
    "\n\n[keeper: draft clipped here — the text past the length cap was not saved]";

/// Clip `body` to [`MAX_DRAFT_BODY_CHARS`] characters, appending
/// [`DRAFT_TRUNCATION_MARKER`] when (and only when) it actually clipped. Cuts on a
/// `char` boundary, so a multi-byte grapheme is never split mid-byte.
fn cap_draft_body(body: &str) -> std::borrow::Cow<'_, str> {
    // A byte length within the char cap guarantees the char count is too (bytes ≥
    // chars), so the common short draft skips the O(n) `chars().count()` scan on
    // the per-keystroke save path.
    if body.len() <= MAX_DRAFT_BODY_CHARS || body.chars().count() <= MAX_DRAFT_BODY_CHARS {
        return std::borrow::Cow::Borrowed(body);
    }
    let mut capped: String = body.chars().take(MAX_DRAFT_BODY_CHARS).collect();
    capped.push_str(DRAFT_TRUNCATION_MARKER);
    std::borrow::Cow::Owned(capped)
}

/// What is deleted through `conn` is overwritten in its file. SQLite by itself only
/// forgets where it stands, and a draft, a held message or a conversation would be
/// read from the file for long after it was deleted. Every connection that writes
/// what a person or a program wrote is opened with it: it holds for one connection
/// and not for the file (`every_writer_of_words_overwrites_them`).
pub fn overwrites_what_it_deletes(conn: &Connection) -> rusqlite::Result<()> {
    conn.pragma_update(None, "secure_delete", "ON")
}

/// Schema version stamped on `keeper.db` (`PRAGMA user_version`) once WAL mode,
/// all registry tables, additive column checks, and one-time key retirements have
/// run, so subsequent `open()` calls skip DDL and `table_info` round-trips.
const REGISTRY_SCHEMA_VERSION: i64 = 1;

/// Open `keeper.db` in WAL mode, ensuring the data dir and `accounts` schema
/// exist. Every call is idempotent (`CREATE TABLE IF NOT EXISTS`).
///
/// Runs a non-destructive, idempotent migration that adds the nullable
/// `hue_index` column to a pre-existing `accounts` table (Story 2.1). A row
/// created before this column existed keeps `NULL` until it is backfilled; no
/// existing row is ever dropped or rewritten destructively (spec Block-If).
fn open(data_dir: &Path) -> Result<Connection, CoreError> {
    std::fs::create_dir_all(data_dir).map_err(|e| {
        CoreError::Platform(PlatformError::DirUnavailable(format!(
            "could not create data dir: {e}"
        )))
    })?;
    let mut conn = Connection::open(db_path(data_dir))
        .map_err(|e| CoreError::Internal(format!("could not open keeper.db: {e}")))?;
    // Wait on a briefly-held write lock rather than erroring immediately: WAL
    // serializes writers, and every caller here opens its own short-lived
    // connection, so concurrent draft/pin/settings writes contend routinely.
    conn.busy_timeout(BUSY_TIMEOUT)
        .map_err(|e| CoreError::Internal(format!("could not set busy timeout: {e}")))?;
    overwrites_what_it_deletes(&conn)
        .map_err(|e| CoreError::Internal(format!("could not set secure_delete: {e}")))?;
    if schema_version(&conn)? < REGISTRY_SCHEMA_VERSION {
        keep_a_wal(&conn)?;
        // Two openings may find the base new, or older, at once: of keeper's window and of
        // its background service, or of two tasks of one. One of them sets it up, whole or
        // not at all. The other waits here, looks again and finds it done.
        let failed = |e| CoreError::Internal(format!("could not set keeper.db up: {e}"));
        let setup = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(failed)?;
        if schema_version(&setup)? < REGISTRY_SCHEMA_VERSION {
            set_up(&setup)?;
        }
        setup.commit().map_err(failed)?;
    }
    Ok(conn)
}

/// WAL for crash resilience (NFR-8). SQLite does not wait for another opening as it changes
/// the journal, whatever `busy_timeout` says, so this waits for it.
fn keep_a_wal(conn: &Connection) -> Result<(), CoreError> {
    let until = std::time::Instant::now() + BUSY_TIMEOUT;
    loop {
        // `query_one` steps the PRAGMA to `SQLITE_DONE`, surfacing commit errors rather
        // than swallowing them in `Statement::drop`.
        match conn.query_one("PRAGMA journal_mode = WAL", [], |r| r.get::<_, String>(0)) {
            Err(e)
                if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)
                    && std::time::Instant::now() < until =>
            {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Ok(mode) if mode.eq_ignore_ascii_case("wal") => return Ok(()),
            Ok(mode) => {
                return Err(CoreError::Internal(format!(
                    "could not set WAL mode: journal_mode stayed {mode}"
                )));
            }
            Err(e) => {
                return Err(CoreError::Internal(format!("could not set WAL mode: {e}")));
            }
        }
    }
}

/// Which [`REGISTRY_SCHEMA_VERSION`] the base has; 0 for a new one.
fn schema_version(conn: &Connection) -> Result<i64, CoreError> {
    conn.pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(|e| CoreError::Internal(format!("could not read keeper.db user_version: {e}")))
}

/// Every table and column of `keeper.db`, and what earlier versions kept that goes. Inside
/// the one transaction of [`open`].
fn set_up(conn: &Connection) -> Result<(), CoreError> {
    conn.execute(
        "CREATE TABLE IF NOT EXISTS accounts(\
            account_id TEXT PRIMARY KEY, \
            user_id TEXT NOT NULL, \
            homeserver_url TEXT NOT NULL, \
            device_id TEXT NOT NULL, \
            created_ts INTEGER NOT NULL\
        )",
        [],
    )
    .map_err(|e| CoreError::Internal(format!("could not ensure accounts schema: {e}")))?;
    // App-wide key/value settings (Story 2.6). Holds the non-secret `sdk_encryption`
    // posture; never any secret material (passphrases live only in the Keychain).
    conn.execute(
        "CREATE TABLE IF NOT EXISTS settings(\
            key TEXT PRIMARY KEY, \
            value TEXT NOT NULL\
        )",
        [],
    )
    .map_err(|e| CoreError::Internal(format!("could not ensure settings schema: {e}")))?;
    // Local pin membership + user-controlled order (Story 4.3). Pins have no
    // Matrix representation (no standard *notable* tag), so they persist locally,
    // keyed by (account, room), ordered by `sort_order` ascending across accounts.
    conn.execute(
        "CREATE TABLE IF NOT EXISTS pins(\
            account_id TEXT NOT NULL, \
            room_id TEXT NOT NULL, \
            sort_order INTEGER NOT NULL, \
            PRIMARY KEY(account_id, room_id)\
        )",
        [],
    )
    .map_err(|e| CoreError::Internal(format!("could not ensure pins schema: {e}")))?;
    // Persistent per-chat composer drafts (Story 7.1, AD-15). Unsent text is durable,
    // keyed by (account, room), so switching chats / force-quitting / crashing never
    // loses a half-written message. Never any secret material; draft bodies are never
    // logged. Mirrors the `pins` precedent for per-(account, room) keeper-local state.
    conn.execute(
        "CREATE TABLE IF NOT EXISTS drafts(\
            account_id TEXT NOT NULL, \
            room_id TEXT NOT NULL, \
            body TEXT NOT NULL, \
            updated_ts INTEGER NOT NULL, \
            PRIMARY KEY(account_id, room_id)\
        )",
        [],
    )
    .map_err(|e| CoreError::Internal(format!("could not ensure drafts schema: {e}")))?;
    // Per-chat Incognito override (Story 8.1). Tri-state: a present row's `enabled`
    // (0/1) overrides the account/global scopes for `(account, room)`; an absent row
    // means "inherit the next-broader scope". Mirrors the `drafts`/`pins` precedent
    // for per-(account, room) keeper-local state. Never any secret material.
    conn.execute(
        "CREATE TABLE IF NOT EXISTS chat_incognito(\
            account_id TEXT NOT NULL, \
            room_id TEXT NOT NULL, \
            enabled INTEGER NOT NULL, \
            PRIMARY KEY(account_id, room_id)\
        )",
        [],
    )
    .map_err(|e| CoreError::Internal(format!("could not ensure chat_incognito schema: {e}")))?;
    // Persistent held-send outbox (Story 8.3, Undo-Send Window). An approved send with
    // a positive Undo-Send window is written here instead of the SDK send queue, then
    // dispatched by the per-account scheduler once `dispatch_at_ts` elapses. Durable in
    // WAL so a crash/restart never silently loses a held message (NFR-8). Unlike drafts
    // there can be MANY rows per (account, room), so the primary key is a unique `id`
    // (a fresh `TransactionId`), not `(account, room)`. Bodies are never logged.
    conn.execute(
        "CREATE TABLE IF NOT EXISTS outbox(\
            id TEXT PRIMARY KEY, \
            account_id TEXT NOT NULL, \
            room_id TEXT NOT NULL, \
            body TEXT NOT NULL, \
            held_at_ts INTEGER NOT NULL, \
            dispatch_at_ts INTEGER NOT NULL\
        )",
        [],
    )
    .map_err(|e| CoreError::Internal(format!("could not ensure outbox schema: {e}")))?;
    ensure_outbox_columns(conn)?;
    // Per-Network mute set (Story 10.2, FR-52). A present row mutes every Chat bridged
    // to that Network's label across all accounts; an absent row means "not muted".
    // Matrix has no "network" concept, so this is keeper-local (evaluated in the notify
    // decision and at inbox emit). Keyed by the Network's display label — the same
    // cross-account identifier the Networks sidebar selects on. Never any secret material.
    conn.execute(
        "CREATE TABLE IF NOT EXISTS muted_networks(\
            network_id TEXT PRIMARY KEY\
        )",
        [],
    )
    .map_err(|e| CoreError::Internal(format!("could not ensure muted_networks schema: {e}")))?;
    ensure_hue_index_column(conn)?;
    ensure_provider_column(conn)?;
    ensure_incognito_column(conn)?;
    retire_bots(conn)?;
    retire_view_flags(conn)?;
    conn.pragma_update(None, "user_version", REGISTRY_SCHEMA_VERSION)
        .map_err(|e| CoreError::Internal(format!("could not stamp keeper.db user_version: {e}")))
}

/// Every acknowledged note revision (`notes.read.<note_id>`) stored on this
/// device, keyed by `note_id`, read in one query.
pub fn notes_read_marks_map(
    data_dir: &Path,
) -> Result<std::collections::BTreeMap<String, String>, CoreError> {
    const PREFIX: &str = "notes.read.";
    Ok(stored_settings_by_prefix(data_dir, PREFIX)?
        .into_iter()
        .filter_map(|(key, rev)| {
            let id = key.strip_prefix(PREFIX)?;
            (!id.is_empty() && !rev.trim().is_empty()).then(|| (id.to_owned(), rev))
        })
        .collect())
}

/// The `settings` row that records [`retire_bots`] ran on this install.
const BOTS_RETIRED_KEY: &str = "upgrade.bots_retired";

/// The `keeper.db` tables the ⌘9 bots surface kept, children before parents
/// so no foreign key blocks a drop. `bot_providers` is not among them: notes
/// search keeps its embedding provider there ([`crate::providers::store`]).
const RETIRED_BOT_TABLES: [&str; 6] = [
    "bot_grants",
    "bot_audit",
    "bot_messages",
    "bot_dismissed_remote_sessions",
    "bot_sessions",
    "bots",
];

/// The voice settings that lived under the bots surface's keys, and the keys
/// they live under now (AD-179: voice is not a bot feature).
pub const RETIRED_VOICE_KEYS: [(&str, &str); 5] = [
    ("bots.wake_enabled", VOICE_WAKE_ENABLED_KEY),
    ("bots.wake_phrase", VOICE_WAKE_PHRASE_KEY),
    ("bots.voice_locale", VOICE_LOCALE_KEY),
    ("bots.stop_phrase", VOICE_STOP_PHRASE_KEY),
    ("bots.voice_target", VOICE_TARGET_KEY),
];

/// The setting the bots surface kept that nothing reads any more: an agent's
/// answer details are `agents.view_mode`'s `verbose`.
pub const RETIRED_BOT_SETTING: &str = "bots.message_details";

/// The two answer switches Story 109.14 folded into [`AGENTS_VIEW_MODE_KEY`]
/// (Q109-13 a, R-HQ-76): *Show thinking*, then *Show details*.
pub const RETIRED_VIEW_FLAGS: [&str; 2] = ["agents.show_reasoning", "agents.show_details"];

/// Whether `key` is one Story 108.3a retired: a `bots.*` voice key or
/// [`RETIRED_BOT_SETTING`].
pub fn is_retired_bot_key(key: &str) -> bool {
    key == RETIRED_BOT_SETTING || RETIRED_VOICE_KEYS.iter().any(|(old, _)| *old == key)
}

/// Whether `key` is one a later build retired: [`is_retired_bot_key`], or one
/// of [`RETIRED_VIEW_FLAGS`].
pub fn is_retired_key(key: &str) -> bool {
    is_retired_bot_key(key) || RETIRED_VIEW_FLAGS.contains(&key)
}

/// The view mode one source's retired switches choose: details on gives
/// `verbose`; otherwise thinking on gives `thinking`; otherwise `normal`. A
/// switch the source does not hold, or holds in no boolean spelling, is off.
pub fn view_mode_of_flags(reasoning: Option<bool>, details: Option<bool>) -> AgentViewModeVm {
    if details == Some(true) {
        AgentViewModeVm::Verbose
    } else if reasoning == Some(true) {
        AgentViewModeVm::Thinking
    } else {
        AgentViewModeVm::Normal
    }
}

/// A settings value as one of the places a retired key can live spells it:
/// a TOML file's value, or a stored string (a synced file's base).
pub trait RetiredValue: Sized {
    /// The value as a string, where it is one.
    fn text(&self) -> Option<&str>;
    /// The value as a boolean switch, in a file's or the store's spelling.
    fn flag(&self) -> Option<bool>;
    /// A stored word in this place's spelling.
    fn word(word: &str) -> Self;
}

impl RetiredValue for toml::Value {
    fn text(&self) -> Option<&str> {
        self.as_str()
    }
    fn flag(&self) -> Option<bool> {
        match self {
            toml::Value::Boolean(on) => Some(*on),
            toml::Value::String(raw) => raw.flag(),
            _ => None,
        }
    }
    fn word(word: &str) -> Self {
        toml::Value::String(word.to_owned())
    }
}

impl RetiredValue for String {
    fn text(&self) -> Option<&str> {
        Some(self)
    }
    fn flag(&self) -> Option<bool> {
        match self.as_str() {
            "1" => Some(true),
            "0" => Some(false),
            _ => None,
        }
    }
    fn word(word: &str) -> Self {
        word.to_owned()
    }
}

/// Settings an older build wrote, read under the keys they live under now —
/// the moves [`retire_bots`] and [`retire_view_flags`] make in `keeper.db`,
/// for every other place a value can live: a `keeper.toml` layer, a synced
/// settings file and its base.
///
/// Story 108.3a: each `bots.*` voice key becomes its `voice.*` key unless the
/// same source already holds that one, `bots.voice_target` only when it names
/// an agent room, and `bots.message_details` is dropped. What the renamed key
/// is then allowed to do is the new key's rule: a layer still may not arm the
/// microphone, because `voice.wake_enabled` is refused from files exactly as
/// `bots.wake_enabled` was.
///
/// Story 109.14: `agents.show_reasoning` and `agents.show_details` become one
/// `agents.view_mode` ([`view_mode_of_flags`]) where the first of them stood,
/// unless the same source already holds `agents.view_mode`.
pub fn retire_keys<V: RetiredValue>(entries: Vec<(String, V)>) -> Vec<(String, V)> {
    let present: std::collections::BTreeSet<String> =
        entries.iter().map(|(key, _)| key.clone()).collect();
    let flag = |name: &str| {
        entries
            .iter()
            .find(|(key, _)| key == name)
            .and_then(|(_, value)| value.flag())
    };
    let mode = view_mode_of_flags(flag(RETIRED_VIEW_FLAGS[0]), flag(RETIRED_VIEW_FLAGS[1]));
    let mut mode_held = present.contains(AGENTS_VIEW_MODE_KEY);
    entries
        .into_iter()
        .filter_map(|(key, value)| {
            if RETIRED_VIEW_FLAGS.contains(&key.as_str()) {
                if mode_held {
                    return None;
                }
                mode_held = true;
                return Some((AGENTS_VIEW_MODE_KEY.to_owned(), V::word(mode.word())));
            }
            if key == RETIRED_BOT_SETTING {
                return None;
            }
            let Some(new) = RETIRED_VOICE_KEYS
                .iter()
                .find(|(old, _)| *old == key)
                .map(|(_, new)| *new)
            else {
                return Some((key, value));
            };
            if present.contains(new) {
                return None;
            }
            // Only a choice of an agent moves — or one of the agents' old
            // Matrix rooms, which `clear_old_voice_target` then clears with
            // its notice (108.2); a pinned bot's id names nothing now.
            if new == VOICE_TARGET_KEY
                && !value
                    .text()
                    .is_some_and(|value| value.trim().starts_with(AGENT_TARGET_PREFIX))
            {
                return None;
            }
            Some((new.to_owned(), value))
        })
        .collect()
}

/// Take what the ⌘9 bots surface left in `keeper.db` out, once (Story 108.3a,
/// FR-866): its tables are dropped — `bot_providers` stays — and the voice
/// settings move from the `bots.*` keys to `voice.*`.
///
/// A value already under the new key wins over the old one. `bots.voice_target`
/// moves only when it names an agent room: a pinned bot's id names nothing
/// once the bots are gone, and *Speak to* reads it as unset.
///
/// Once, not on every open: the agent runtime still in keeper until Story
/// 108.3c may create some of these tables again while it runs, and dropping
/// them under it on the next open would be data loss rather than an upgrade.
/// The marker is written in the same transaction as the drops.
fn retire_bots(conn: &Connection) -> Result<(), CoreError> {
    let err = |what: &str, e: rusqlite::Error| {
        CoreError::Internal(format!("could not retire the bots' {what}: {e}"))
    };
    let done: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM settings WHERE key = ?1)",
            rusqlite::params![BOTS_RETIRED_KEY],
            |r| r.get(0),
        )
        .map_err(|e| err("marker", e))?;
    if done {
        return Ok(());
    }
    for table in RETIRED_BOT_TABLES {
        conn.execute_batch(&format!("DROP TABLE IF EXISTS {table}"))
            .map_err(|e| err("tables", e))?;
    }
    for (old, new) in RETIRED_VOICE_KEYS {
        let agent_only = if old == "bots.voice_target" {
            " AND value LIKE 'agent:%'"
        } else {
            ""
        };
        conn.execute(
            &format!(
                "INSERT INTO settings(key, value) SELECT ?2, value FROM settings \
                 WHERE key = ?1{agent_only} ON CONFLICT(key) DO NOTHING"
            ),
            rusqlite::params![old, new],
        )
        .map_err(|e| err("voice settings", e))?;
        conn.execute(
            "DELETE FROM settings WHERE key = ?1",
            rusqlite::params![old],
        )
        .map_err(|e| err("voice settings", e))?;
    }
    conn.execute(
        "DELETE FROM settings WHERE key = ?1",
        rusqlite::params![RETIRED_BOT_SETTING],
    )
    .map_err(|e| err("settings", e))?;
    conn.execute(
        "INSERT INTO settings(key, value) VALUES (?1, '1')",
        rusqlite::params![BOTS_RETIRED_KEY],
    )
    .map_err(|e| err("marker", e))?;
    Ok(())
}

/// Fold the two answer switches an older build kept in `keeper.db` into
/// `agents.view_mode` (Story 109.14, [`view_mode_of_flags`]); a mode already
/// stored wins. Nothing writes the old keys any more, so this does nothing
/// once they are gone and needs no marker.
fn retire_view_flags(conn: &Connection) -> Result<(), CoreError> {
    let err = |e: rusqlite::Error| {
        CoreError::Internal(format!("could not retire the answer switches: {e}"))
    };
    let mut held = [None, None];
    {
        let mut stmt = conn
            .prepare("SELECT key, value FROM settings WHERE key IN (?1, ?2)")
            .map_err(err)?;
        let rows = stmt
            .query_map(
                rusqlite::params![RETIRED_VIEW_FLAGS[0], RETIRED_VIEW_FLAGS[1]],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .map_err(err)?;
        for row in rows {
            let (key, value) = row.map_err(err)?;
            if let Some(at) = RETIRED_VIEW_FLAGS.iter().position(|old| *old == key) {
                held[at] = Some(value);
            }
        }
    }
    if held.iter().all(Option::is_none) {
        return Ok(());
    }
    let [reasoning, details] = held.map(|value| value.as_ref().and_then(RetiredValue::flag));
    conn.execute(
        "INSERT INTO settings(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO NOTHING",
        rusqlite::params![
            AGENTS_VIEW_MODE_KEY,
            view_mode_of_flags(reasoning, details).word()
        ],
    )
    .map_err(err)?;
    conn.execute(
        "DELETE FROM settings WHERE key IN (?1, ?2)",
        rusqlite::params![RETIRED_VIEW_FLAGS[0], RETIRED_VIEW_FLAGS[1]],
    )
    .map_err(err)?;
    Ok(())
}

/// Read a single settings value by key, or `None` when unset.
///
/// Non-secret key/value store in `keeper.db` (Story 2.6). Never holds secret
/// material.
///
/// # The layer stack is consulted first (Story 46.6, AD-98)
///
/// A `keeper.toml` layer resolves **here**, ahead of the table, which is the
/// whole of AD-98: the file keeps winning on every read instead of winning once
/// at boot and being erased by the next UI toggle. Every one of the ~40 typed
/// getters below is built on this function, so they all inherit layering — and
/// they all keep their own parsing and clamping, because what the overlay
/// returns is a string in exactly the convention the table stores.
///
/// The overlay is checked **before** [`open`]. It has to be: `open` is a fresh
/// connection, a WAL pragma and eight `CREATE TABLE IF NOT EXISTS` statements,
/// and a layered read must not pay for a database it is not going to use.
///
/// [`set_setting`] still writes the table under a shadowed key rather than
/// refusing. A refused write would have to be handled by every caller; a write
/// that lands and is reported as shadowed is handled in one place, the settings
/// pane, which reads [`crate::config::overrides`] to say so.
pub fn get_setting(data_dir: &Path, key: &str) -> Result<Option<String>, CoreError> {
    if let Some(resolved) = crate::config::setting_override(key) {
        return Ok(Some(resolved.value));
    }
    let conn = open(data_dir)?;
    let value = conn
        .query_row(
            "SELECT value FROM settings WHERE key = ?1",
            rusqlite::params![key],
            |r| r.get::<_, String>(0),
        )
        .map(Some)
        .or_else(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            other => Err(CoreError::Internal(format!(
                "could not read setting: {other}"
            ))),
        })?;
    Ok(value)
}

/// Write (insert or overwrite) a single settings value by key.
///
/// The installed [`set_setting_observer`] hears `key` after the write lands,
/// unless the write runs inside [`with_observer_suppressed`].
pub fn set_setting(data_dir: &Path, key: &str, value: &str) -> Result<(), CoreError> {
    let conn = open(data_dir)?;
    conn.execute(
        "INSERT INTO settings(key, value) VALUES (?1, ?2) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        rusqlite::params![key, value],
    )
    .map_err(|e| CoreError::Internal(format!("could not write setting: {e}")))?;
    notify_observer(key);
    Ok(())
}

/// Atomically applies a batch of setting writes (`Some(value)`) and deletes
/// (`None`) in a single `IMMEDIATE` SQLite transaction so a crash or error
/// mid-batch can never commit a partial group of coupled keys (such as Story
/// S2 preview opt-in, machine fingerprint, and consenting principal hash).
///
/// The installed [`set_setting_observer`] hears every affected key only after
/// the transaction commits.
pub fn apply_settings_atomic(
    data_dir: &Path,
    changes: &[(&str, Option<&str>)],
) -> Result<(), CoreError> {
    let mut conn = open(data_dir)?;
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| CoreError::Internal(format!("could not begin settings transaction: {e}")))?;
    for (key, value) in changes {
        match value {
            Some(val) => {
                tx.execute(
                    "INSERT INTO settings(key, value) VALUES (?1, ?2) \
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    rusqlite::params![key, val],
                )
                .map_err(|e| CoreError::Internal(format!("could not write setting {key}: {e}")))?;
            }
            None => {
                tx.execute(
                    "DELETE FROM settings WHERE key = ?1",
                    rusqlite::params![key],
                )
                .map_err(|e| CoreError::Internal(format!("could not delete setting {key}: {e}")))?;
            }
        }
    }
    tx.commit()
        .map_err(|e| CoreError::Internal(format!("could not commit settings transaction: {e}")))?;
    for (key, _) in changes {
        notify_observer(key);
    }
    Ok(())
}

/// Write `value` under `key` only if the table has no row for it, in one
/// statement — so a value written by anyone between a caller's decision and
/// this write is never overwritten. Whether it wrote; the installed
/// [`set_setting_observer`] hears `key` only then, after the write landed.
pub fn insert_setting_if_absent(
    data_dir: &Path,
    key: &str,
    value: &str,
) -> Result<bool, CoreError> {
    let conn = open(data_dir)?;
    let inserted = conn
        .execute(
            "INSERT INTO settings(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO NOTHING",
            rusqlite::params![key, value],
        )
        .map_err(|e| CoreError::Internal(format!("could not write setting: {e}")))?
        > 0;
    if inserted {
        notify_observer(key);
    }
    Ok(inserted)
}

/// Told the key of every settings write and delete (Epic 84, AD-325).
type SettingObserver = Box<dyn Fn(&str) + Send + Sync>;

static SETTING_OBSERVER: std::sync::OnceLock<SettingObserver> = std::sync::OnceLock::new();

thread_local! {
    /// How many [`with_observer_suppressed`] scopes this thread is inside.
    static OBSERVER_SUPPRESSED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Install the process-wide observer that hears the key of every settings
/// write and delete — how a synced preference changed in the app gets pushed
/// to the account's repository without a timer. The first call wins; a second
/// is ignored, so a re-run boot step cannot stack observers.
pub fn set_setting_observer(observer: SettingObserver) {
    if SETTING_OBSERVER.set(observer).is_err() {
        tracing::debug!("a settings observer is already installed; keeping the first");
    }
}

/// Run `f` with the observer silenced on this thread: the writes a sync applies
/// from the repository must not look like local changes and kick another sync.
/// Nests; the observer speaks again once the outermost scope ends, even when
/// `f` panics.
pub fn with_observer_suppressed<T>(f: impl FnOnce() -> T) -> T {
    struct Scope;
    impl Drop for Scope {
        fn drop(&mut self) {
            OBSERVER_SUPPRESSED.with(|depth| depth.set(depth.get().saturating_sub(1)));
        }
    }
    OBSERVER_SUPPRESSED.with(|depth| depth.set(depth.get() + 1));
    let _scope = Scope;
    f()
}

fn notify_observer(key: &str) {
    if OBSERVER_SUPPRESSED.with(std::cell::Cell::get) > 0 {
        return;
    }
    if let Some(observer) = SETTING_OBSERVER.get() {
        observer(key);
    }
}

/// The `settings` table's own rows for `keys`, ignoring every layer file —
/// what this device has chosen, as opposed to what it currently reads. Absent
/// keys are absent from the map.
pub fn stored_settings(
    data_dir: &Path,
    keys: &[&str],
) -> Result<std::collections::BTreeMap<String, String>, CoreError> {
    let conn = open(data_dir)?;
    let mut stmt = conn
        .prepare("SELECT value FROM settings WHERE key = ?1")
        .map_err(|e| CoreError::Internal(format!("could not prepare settings read: {e}")))?;
    let mut rows = std::collections::BTreeMap::new();
    for key in keys {
        let value = stmt
            .query_row(rusqlite::params![key], |r| r.get::<_, String>(0))
            .map(Some)
            .or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                other => Err(CoreError::Internal(format!(
                    "could not read setting: {other}"
                ))),
            })?;
        if let Some(value) = value {
            rows.insert((*key).to_owned(), value);
        }
    }
    Ok(rows)
}

/// The `settings` table's own rows whose key starts with `prefix` — a key
/// family, such as the credential-source rows a settings sync carries.
pub fn stored_settings_by_prefix(
    data_dir: &Path,
    prefix: &str,
) -> Result<std::collections::BTreeMap<String, String>, CoreError> {
    let conn = open(data_dir)?;
    let mut stmt = conn
        .prepare("SELECT key, value FROM settings WHERE substr(key, 1, length(?1)) = ?1")
        .map_err(|e| CoreError::Internal(format!("could not prepare settings read: {e}")))?;
    let rows = stmt
        .query_map(rusqlite::params![prefix], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .and_then(Iterator::collect)
        .map_err(|e| CoreError::Internal(format!("could not read settings: {e}")))?;
    Ok(rows)
}

/// Write (`Some`) or remove (`None`) one value a config-repository sync pulled
/// (Epic 84). Refused for any key that does not belong in a synced file, so a
/// repository can never reach session state, a family row or an unknown key.
pub fn apply_synced_setting(
    data_dir: &Path,
    key: &str,
    value: Option<&str>,
) -> Result<(), CoreError> {
    if crate::org_account::settings_sync::synced_file(key).is_none() {
        return Err(CoreError::Internal(format!(
            "{key} is not a synced setting, so a sync may not write it"
        )));
    }
    match value {
        Some(value) => set_setting(data_dir, key, value),
        None => delete_setting(data_dir, key),
    }
}

/// Upsert a pin for `(account_id, room_id)` with the given `sort_order` (Story
/// 4.3). Idempotent per key: a repeated pin overwrites the stored order. Pins are
/// keeper-local because Matrix has no standard *notable* pin tag.
pub fn set_pin(
    data_dir: &Path,
    account_id: &str,
    room_id: &str,
    order: i64,
) -> Result<(), CoreError> {
    let conn = open(data_dir)?;
    conn.execute(
        "INSERT INTO pins(account_id, room_id, sort_order) VALUES (?1, ?2, ?3) \
         ON CONFLICT(account_id, room_id) DO UPDATE SET sort_order = excluded.sort_order",
        rusqlite::params![account_id, room_id, order],
    )
    .map_err(|e| CoreError::Internal(format!("could not write pin: {e}")))?;
    Ok(())
}

/// Rewrite the whole pin order to exactly `order` — `order[i]` gets `sort_order`
/// `i` — in ONE connection and ONE `BEGIN IMMEDIATE` transaction (Story 4.3).
///
/// Each ref is upserted exactly as [`set_pin`] does, so a ref that is not yet
/// pinned is inserted and the caller's order always wins. The difference is
/// atomicity: N independent `set_pin` calls each commit on their own, so a
/// failure (or a process kill) partway through leaves the persisted sequence
/// half-rewritten — duplicated or gapped `sort_order` values that no longer
/// describe any order the user asked for. Here the rewrite commits as a unit or
/// rolls back entirely, leaving the previous order intact.
pub fn reorder_pins(data_dir: &Path, order: &[(String, String)]) -> Result<(), CoreError> {
    let conn = open(data_dir)?;
    conn.execute_batch("BEGIN IMMEDIATE")
        .map_err(|e| CoreError::Internal(format!("could not begin pin reorder: {e}")))?;
    let rewrite = (|| {
        let mut stmt = conn
            .prepare(
                "INSERT INTO pins(account_id, room_id, sort_order) VALUES (?1, ?2, ?3) \
                 ON CONFLICT(account_id, room_id) DO UPDATE SET sort_order = excluded.sort_order",
            )
            .map_err(|e| CoreError::Internal(format!("could not prepare pin reorder: {e}")))?;
        for (index, (account_id, room_id)) in order.iter().enumerate() {
            stmt.execute(rusqlite::params![account_id, room_id, index as i64])
                .map_err(|e| CoreError::Internal(format!("could not write pin: {e}")))?;
        }
        Ok::<(), CoreError>(())
    })();
    match rewrite {
        Ok(()) => conn
            .execute_batch("COMMIT")
            .map_err(|e| CoreError::Internal(format!("could not commit pin reorder: {e}"))),
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

/// Remove the pin for `(account_id, room_id)` if present (Story 4.3). Idempotent —
/// unpinning an unpinned room is not an error.
pub fn remove_pin(data_dir: &Path, account_id: &str, room_id: &str) -> Result<(), CoreError> {
    let conn = open(data_dir)?;
    conn.execute(
        "DELETE FROM pins WHERE account_id = ?1 AND room_id = ?2",
        rusqlite::params![account_id, room_id],
    )
    .map_err(|e| CoreError::Internal(format!("could not remove pin: {e}")))?;
    Ok(())
}

/// List every pin as `(account_id, room_id, sort_order)`, ordered by `sort_order`
/// ascending (Story 4.3). Order is global across accounts — the Pins strip merges
/// pinned rooms from all accounts into one user-controlled sequence. Returns an
/// empty vector when nothing is pinned.
pub fn get_pins(data_dir: &Path) -> Result<Vec<(String, String, i64)>, CoreError> {
    let conn = open(data_dir)?;
    let mut stmt = conn
        .prepare("SELECT account_id, room_id, sort_order FROM pins ORDER BY sort_order ASC")
        .map_err(|e| CoreError::Internal(format!("could not prepare pin list: {e}")))?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })
        .map_err(|e| CoreError::Internal(format!("could not query pin list: {e}")))?;
    let mut pins = Vec::new();
    for row in rows {
        pins.push(row.map_err(|e| CoreError::Internal(format!("could not read pin row: {e}")))?);
    }
    Ok(pins)
}

/// Upsert the composer draft for `(account_id, room_id)` with the given `body` and
/// `updated_ts` (Story 7.1). Idempotent per key: a repeated save overwrites the stored
/// body. Drafts are keeper-local pre-send state (no Matrix representation, no
/// cross-device mirror). The body is never logged.
///
/// The body is clipped to [`MAX_DRAFT_BODY_CHARS`] before the upsert, so a
/// multi-megabyte paste cannot turn every debounce flush into a multi-megabyte row
/// rewrite. A clipped body carries [`DRAFT_TRUNCATION_MARKER`], so what the user
/// reads back never claims to be the whole draft.
pub fn set_draft(
    data_dir: &Path,
    account_id: &str,
    room_id: &str,
    body: &str,
    updated_ts: i64,
) -> Result<(), CoreError> {
    write_draft(data_dir, account_id, room_id, body, updated_ts, false)
}

/// Keep `body` as the draft of `(account_id, room_id)` where none is kept, and leave one
/// that is. Two windows may show one room and keep its draft in this one row (D-53): what a
/// message sent from the one took away is put back for the other, in one statement, so
/// whoever goes has nothing to read first and nothing to wait for.
pub fn keep_draft(
    data_dir: &Path,
    account_id: &str,
    room_id: &str,
    body: &str,
    updated_ts: i64,
) -> Result<(), CoreError> {
    write_draft(data_dir, account_id, room_id, body, updated_ts, true)
}

fn write_draft(
    data_dir: &Path,
    account_id: &str,
    room_id: &str,
    body: &str,
    updated_ts: i64,
    only_where_none: bool,
) -> Result<(), CoreError> {
    let body = cap_draft_body(body);
    let conn = open(data_dir)?;
    // One statement, so no sign-out comes between the question and the write: a composer
    // saves as it goes, also when it goes because its account did, and that text would
    // outlive the account whose drafts were just deleted ([`delete_account`]).
    let written = conn
        .execute(
            "INSERT INTO drafts(account_id, room_id, body, updated_ts) \
             SELECT ?1, ?2, ?3, ?4 WHERE EXISTS (SELECT 1 FROM accounts WHERE account_id = ?1) \
             ON CONFLICT(account_id, room_id) DO UPDATE SET \
                body = CASE WHEN ?5 THEN body ELSE excluded.body END, \
                updated_ts = CASE WHEN ?5 THEN updated_ts ELSE excluded.updated_ts END",
            rusqlite::params![
                account_id,
                room_id,
                body.as_ref(),
                updated_ts,
                only_where_none
            ],
        )
        .map_err(|e| CoreError::Internal(format!("could not write draft: {e}")))?;
    if written == 0 {
        return Err(CoreError::Internal(
            "no draft is kept for an account that is not signed in here".to_owned(),
        ));
    }
    Ok(())
}

/// Read the composer draft body for `(account_id, room_id)`, or `None` when no draft
/// is stored (Story 7.1). The composer seeds its local state from this on mount.
pub fn get_draft(
    data_dir: &Path,
    account_id: &str,
    room_id: &str,
) -> Result<Option<String>, CoreError> {
    let conn = open(data_dir)?;
    let body = conn
        .query_row(
            "SELECT body FROM drafts WHERE account_id = ?1 AND room_id = ?2",
            rusqlite::params![account_id, room_id],
            |r| r.get::<_, String>(0),
        )
        .map(Some)
        .or_else(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            other => Err(CoreError::Internal(format!(
                "could not read draft: {other}"
            ))),
        })?;
    Ok(body)
}

/// Remove the composer draft for `(account_id, room_id)` if present (Story 7.1).
/// Idempotent — deleting an absent draft (send succeeded, or the body trimmed to
/// empty) is not an error.
pub fn delete_draft(data_dir: &Path, account_id: &str, room_id: &str) -> Result<(), CoreError> {
    let conn = open(data_dir)?;
    conn.execute(
        "DELETE FROM drafts WHERE account_id = ?1 AND room_id = ?2",
        rusqlite::params![account_id, room_id],
    )
    .map_err(|e| CoreError::Internal(format!("could not delete draft: {e}")))?;
    Ok(())
}

/// Delete the draft of `(account_id, room_id)` where it reads as one of `own`, and leave
/// any other: two windows may show one room and keep its draft in this one row (D-53),
/// and what the other wrote there is not this one's to take away. Decided in one
/// statement, as [`keep_draft`] is. Whether a draft stays.
pub fn delete_own_draft(
    data_dir: &Path,
    account_id: &str,
    room_id: &str,
    own: &[String],
) -> Result<bool, CoreError> {
    let own: Vec<_> = own.iter().map(|text| cap_draft_body(text)).collect();
    let own = serde_json::to_string(&own)
        .map_err(|e| CoreError::Internal(format!("could not name the draft: {e}")))?;
    let conn = open(data_dir)?;
    conn.execute(
        "DELETE FROM drafts WHERE account_id = ?1 AND room_id = ?2 \
         AND body IN (SELECT value FROM json_each(?3))",
        rusqlite::params![account_id, room_id, own],
    )
    .and_then(|_| {
        conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM drafts WHERE account_id = ?1 AND room_id = ?2)",
            rusqlite::params![account_id, room_id],
            |row| row.get(0),
        )
    })
    .map_err(|e| CoreError::Internal(format!("could not delete draft: {e}")))
}

/// List every draft's `(account_id, room_id)` key (Story 7.1). Presence only — the
/// body is not returned, so the startup marker seed stays small. Cross-account, over
/// the whole table. Returns an empty vector when nothing is drafted.
pub fn list_drafts(data_dir: &Path) -> Result<Vec<(String, String)>, CoreError> {
    let conn = open(data_dir)?;
    let mut stmt = conn
        .prepare("SELECT account_id, room_id FROM drafts")
        .map_err(|e| CoreError::Internal(format!("could not prepare draft list: {e}")))?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(|e| CoreError::Internal(format!("could not query draft list: {e}")))?;
    let mut drafts = Vec::new();
    for row in rows {
        drafts
            .push(row.map_err(|e| CoreError::Internal(format!("could not read draft row: {e}")))?);
    }
    Ok(drafts)
}

/// List every draft as a full row `(account_id, room_id, body, updated_ts)` across
/// all accounts (Story 7.3, approval pane). Unlike [`list_drafts`] (keys only), this
/// carries the authoritative body and timestamp so the approval pane can render each
/// pending draft. Cross-account, over the whole table. Returns an empty vector when
/// nothing is drafted. The body is never logged.
///
/// A deterministic `ORDER BY account_id, updated_ts, room_id` is applied so the
/// grouped pane and its single roving tab-stop keep a stable order across re-queries
/// (a bare `SELECT` has unspecified SQLite row order).
pub fn list_draft_rows(data_dir: &Path) -> Result<Vec<(String, String, String, i64)>, CoreError> {
    let conn = open(data_dir)?;
    let mut stmt = conn
        .prepare(
            "SELECT account_id, room_id, body, updated_ts FROM drafts \
             ORDER BY account_id, updated_ts, room_id",
        )
        .map_err(|e| CoreError::Internal(format!("could not prepare draft-row list: {e}")))?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })
        .map_err(|e| CoreError::Internal(format!("could not query draft-row list: {e}")))?;
    let mut drafts = Vec::new();
    for row in rows {
        drafts
            .push(row.map_err(|e| CoreError::Internal(format!("could not read draft-row: {e}")))?);
    }
    Ok(drafts)
}

/// Add the nullable `hue_index` column to `accounts` if it is not present yet.
///
/// Idempotent and non-destructive: reads the table's column list and only runs
/// `ALTER TABLE ... ADD COLUMN` when `hue_index` is missing, so an install that
/// predates the column upgrades in place without dropping any account row.
fn ensure_hue_index_column(conn: &Connection) -> Result<(), CoreError> {
    let mut stmt = conn
        .prepare("PRAGMA table_info(accounts)")
        .map_err(|e| CoreError::Internal(format!("could not inspect accounts schema: {e}")))?;
    let existing: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(|e| CoreError::Internal(format!("could not read accounts columns: {e}")))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| CoreError::Internal(format!("could not read accounts columns: {e}")))?;
    drop(stmt);
    if !existing.iter().any(|c| c == "hue_index") {
        conn.execute("ALTER TABLE accounts ADD COLUMN hue_index INTEGER", [])
            .map_err(|e| CoreError::Internal(format!("could not add hue_index column: {e}")))?;
    }
    Ok(())
}

/// Add the nullable `provider` column to `accounts` if it is not present yet
/// (Story 2.5).
///
/// Idempotent and non-destructive, exactly like [`ensure_hue_index_column`]:
/// reads the table's column list and only runs `ALTER TABLE ... ADD COLUMN` when
/// `provider` is missing, so an install that predates the column upgrades in
/// place without dropping any account row. A row created before this column
/// existed keeps `NULL` until [`backfill_provider`] infers and persists its tag.
fn ensure_provider_column(conn: &Connection) -> Result<(), CoreError> {
    let mut stmt = conn
        .prepare("PRAGMA table_info(accounts)")
        .map_err(|e| CoreError::Internal(format!("could not inspect accounts schema: {e}")))?;
    let existing: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(|e| CoreError::Internal(format!("could not read accounts columns: {e}")))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| CoreError::Internal(format!("could not read accounts columns: {e}")))?;
    drop(stmt);
    if !existing.iter().any(|c| c == "provider") {
        conn.execute("ALTER TABLE accounts ADD COLUMN provider TEXT", [])
            .map_err(|e| CoreError::Internal(format!("could not add provider column: {e}")))?;
    }
    Ok(())
}

/// Add the nullable `incognito` column to `accounts` if it is not present yet
/// (Story 8.1).
///
/// Idempotent and non-destructive, exactly like [`ensure_hue_index_column`]:
/// reads the table's column list and only runs `ALTER TABLE ... ADD COLUMN` when
/// `incognito` is missing, so an install that predates the column upgrades in place
/// without dropping any account row. The column is tri-state: `NULL` = inherit the
/// global scope, `0`/`1` = a per-Account override.
fn ensure_incognito_column(conn: &Connection) -> Result<(), CoreError> {
    let mut stmt = conn
        .prepare("PRAGMA table_info(accounts)")
        .map_err(|e| CoreError::Internal(format!("could not inspect accounts schema: {e}")))?;
    let existing: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(|e| CoreError::Internal(format!("could not read accounts columns: {e}")))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| CoreError::Internal(format!("could not read accounts columns: {e}")))?;
    drop(stmt);
    if !existing.iter().any(|c| c == "incognito") {
        conn.execute("ALTER TABLE accounts ADD COLUMN incognito INTEGER", [])
            .map_err(|e| CoreError::Internal(format!("could not add incognito column: {e}")))?;
    }
    Ok(())
}

/// Add the nullable `kind` and `line` columns to `outbox` if they are not
/// present yet (Story 100.5): a held `/me` must leave as the action it was, not
/// as text, and an undone send must come back as exactly the line the person
/// typed (R393). Story 101.3 (R432) adds `reply_to` — the event a held reply
/// answers — and `attachment`, a held file's JSON ([`HeldAttachment`]), so a
/// reply or an attachment waits for the same window and comes back whole on
/// Undo; `NULL` in both is a plain message, which every older row is.
/// `stuck` says why an elapsed row has not left ([`HeldStuck`]); `NULL`, nothing.
///
/// Idempotent and non-destructive, exactly like [`ensure_hue_index_column`]. A
/// row held before the columns existed keeps `NULL` in both, which reads as
/// text — the only kind there was ([`MessageKind::from_stored`]) —
/// typed as its body, which is what a line was then.
fn ensure_outbox_columns(conn: &Connection) -> Result<(), CoreError> {
    let mut stmt = conn
        .prepare("PRAGMA table_info(outbox)")
        .map_err(|e| CoreError::Internal(format!("could not inspect outbox schema: {e}")))?;
    let existing: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(|e| CoreError::Internal(format!("could not read outbox columns: {e}")))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| CoreError::Internal(format!("could not read outbox columns: {e}")))?;
    drop(stmt);
    for column in ["kind", "line", "reply_to", "attachment", "stuck"] {
        if !existing.iter().any(|c| c == column) {
            conn.execute(&format!("ALTER TABLE outbox ADD COLUMN {column} TEXT"), [])
                .map_err(|e| {
                    CoreError::Internal(format!("could not add outbox {column} column: {e}"))
                })?;
        }
    }
    ensure_thread_outbox(conn, existing.iter().any(|c| c == "thread_root"))?;
    ensure_sealed_outbox(conn)
}

/// The held sends that go to a thread, or answer a message in one (Companion E05 S3),
/// in a table of their own. A keeper from before threads reads `outbox` and knows no
/// thread: it would send them to the whole room, or a file without what it answers.
/// This table it does not read, so after a step back they wait, and go on when keeper
/// is newer again. For the same reason their files are staged apart.
///
/// `thread_root` is the event the thread begins with; `NULL` for a reply made in the
/// room, whose `reply_to` says where it goes. `taken_back` is 1 for one the person
/// undid: it is never sent, and gives its thread back what it held until something is
/// sent from there.
///
/// `mixed`: `outbox` has a `thread_root`, as in builds that were never released; what
/// is held there for a thread moves here.
fn ensure_thread_outbox(conn: &Connection, mixed: bool) -> Result<(), CoreError> {
    let failed = |e| CoreError::Internal(format!("could not ensure thread outbox schema: {e}"));
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS thread_outbox(\
            id TEXT PRIMARY KEY, \
            account_id TEXT NOT NULL, \
            room_id TEXT NOT NULL, \
            body TEXT NOT NULL, \
            held_at_ts INTEGER NOT NULL, \
            dispatch_at_ts INTEGER NOT NULL, \
            kind TEXT, \
            line TEXT, \
            reply_to TEXT, \
            attachment TEXT, \
            thread_root TEXT, \
            stuck TEXT, \
            taken_back INTEGER NOT NULL DEFAULT 0\
        )",
    )
    .map_err(failed)?;
    if !mixed {
        return Ok(());
    }
    conn.execute_batch(
        "INSERT OR IGNORE INTO thread_outbox(id, account_id, room_id, body, held_at_ts, \
            dispatch_at_ts, kind, line, reply_to, attachment, thread_root) \
            SELECT id, account_id, room_id, body, held_at_ts, dispatch_at_ts, kind, line, \
            reply_to, attachment, thread_root FROM outbox WHERE thread_root IS NOT NULL; \
         DELETE FROM outbox WHERE thread_root IS NOT NULL;",
    )
    .map_err(failed)
}

/// The held sends that must not leave as things are ([`hold_back`], companion E05): their
/// room was made here encrypted and its server says it is none, or keeper cannot make sure
/// of it. In a table of their own for the reason [`ensure_thread_outbox`] has one: an
/// earlier keeper does not know why they wait, and would send them unencrypted.
fn ensure_sealed_outbox(conn: &Connection) -> Result<(), CoreError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS sealed_outbox(\
            id TEXT PRIMARY KEY, \
            account_id TEXT NOT NULL, \
            room_id TEXT NOT NULL, \
            body TEXT NOT NULL, \
            held_at_ts INTEGER NOT NULL, \
            dispatch_at_ts INTEGER NOT NULL, \
            kind TEXT, \
            line TEXT, \
            reply_to TEXT, \
            attachment TEXT, \
            thread_root TEXT, \
            stuck TEXT, \
            taken_back INTEGER NOT NULL DEFAULT 0\
        )",
    )
    .map_err(|e| CoreError::Internal(format!("could not ensure sealed outbox schema: {e}")))?;
    move_sealed_outbox_rows(conn)
}

/// Move any `outbox` or `thread_outbox` rows marked `stuck = 'not encrypted'` by an
/// earlier build into `sealed_outbox`. Uses a read-only `EXISTS` probe first so empty
/// or already-migrated outboxes never take a SQLite write lock.
fn move_sealed_outbox_rows(conn: &Connection) -> Result<(), CoreError> {
    let failed = |e| CoreError::Internal(format!("could not move what is held back: {e}"));
    let marked = "stuck = 'not encrypted'";
    let there = format!(
        "SELECT EXISTS (SELECT 1 FROM outbox WHERE {marked}) \
         OR EXISTS (SELECT 1 FROM thread_outbox WHERE {marked})"
    );
    let there: bool = conn
        .query_row(&there, [], |row| row.get(0))
        .map_err(failed)?;
    if !there {
        return Ok(());
    }
    let moved = MOVED_FROM.map(|(table, of_a_thread)| {
        format!(
            "INSERT OR IGNORE INTO sealed_outbox({HELD}, thread_root, taken_back, stuck) \
                SELECT {HELD}, {of_a_thread}, stuck FROM {table} WHERE {marked}; \
             DELETE FROM {table} WHERE {marked};"
        )
    });
    let moved = moved.concat();
    if conn.is_autocommit() {
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
                .map_err(failed)?;
        tx.execute_batch(&moved).map_err(failed)?;
        tx.commit().map_err(failed)
    } else {
        // Already inside `open()`'s IMMEDIATE set-up transaction.
        conn.execute_batch(&moved).map_err(failed)
    }
}

/// The `settings` key holding the global Incognito default (Story 8.1). Stored as
/// `"1"`/`"0"`; absent = off (Incognito off by default).
const INCOGNITO_GLOBAL_KEY: &str = "incognito.global";

/// Read the global Incognito default (Story 8.1). Absent / unparsable ⇒ `false`
/// (off by default). Stored in the `settings` k/v table under `incognito.global`.
pub fn get_incognito_global(data_dir: &Path) -> Result<bool, CoreError> {
    Ok(get_setting(data_dir, INCOGNITO_GLOBAL_KEY)?.as_deref() == Some("1"))
}

/// Write the global Incognito default (Story 8.1). Persists `"1"`/`"0"` into the
/// `settings` k/v table under `incognito.global`.
pub fn set_incognito_global(data_dir: &Path, enabled: bool) -> Result<(), CoreError> {
    set_setting(
        data_dir,
        INCOGNITO_GLOBAL_KEY,
        if enabled { "1" } else { "0" },
    )
}

/// The `settings` key holding the "message previews" toggle (Story 10.1). Stored as
/// `"1"`/`"0"`; absent = on (previews enabled by default).
const NOTIFY_PREVIEWS_KEY: &str = "notify.previews_enabled";

/// Read the "message previews" toggle (Story 10.1). Absent ⇒ `true` (previews enabled
/// by default). Stored in the `settings` k/v table under `notify.previews_enabled`.
pub fn get_notify_previews(data_dir: &Path) -> Result<bool, CoreError> {
    // Default-on: only an explicit `"0"` disables previews; absent/anything-else is on.
    Ok(get_setting(data_dir, NOTIFY_PREVIEWS_KEY)?.as_deref() != Some("0"))
}

/// Write the "message previews" toggle (Story 10.1). Persists `"1"`/`"0"` into the
/// `settings` k/v table under `notify.previews_enabled`.
pub fn set_notify_previews(data_dir: &Path, enabled: bool) -> Result<(), CoreError> {
    set_setting(
        data_dir,
        NOTIFY_PREVIEWS_KEY,
        if enabled { "1" } else { "0" },
    )
}

/// The `settings` key holding the global Do-Not-Disturb switch (Story 10.2). Stored
/// as `"1"`/`"0"`; absent = off (DND off by default, so notifications post normally).
const NOTIFY_DND_GLOBAL_KEY: &str = "notify.dnd_global";

/// Read the global Do-Not-Disturb switch (Story 10.2). Absent / anything-but-`"1"` ⇒
/// `false` (off by default). Stored in the `settings` k/v table under
/// `notify.dnd_global`. When on, the notify decision silences every account/Chat while
/// unread still accrues everywhere.
pub fn get_dnd_global(data_dir: &Path) -> Result<bool, CoreError> {
    Ok(get_setting(data_dir, NOTIFY_DND_GLOBAL_KEY)?.as_deref() == Some("1"))
}

/// Write the global Do-Not-Disturb switch (Story 10.2). Persists `"1"`/`"0"` into the
/// `settings` k/v table under `notify.dnd_global`.
pub fn set_dnd_global(data_dir: &Path, enabled: bool) -> Result<(), CoreError> {
    set_setting(
        data_dir,
        NOTIFY_DND_GLOBAL_KEY,
        if enabled { "1" } else { "0" },
    )
}

/// The `settings` key holding the dock-badge mode (Story 10.3). Stored as the mode's
/// registry string (`"all"`/`"mentions"`/`"off"`); absent = `all` (badge all unreads
/// by default).
const NOTIFY_DOCK_BADGE_MODE_KEY: &str = "notify.dock_badge_mode";

/// Read the dock-badge mode (Story 10.3, FR-53). Absent / unparsable ⇒
/// [`DockBadgeMode::All`] (badge all unreads by default). Stored in the `settings` k/v
/// table under `notify.dock_badge_mode`.
pub fn get_dock_badge_mode(data_dir: &Path) -> Result<DockBadgeMode, CoreError> {
    match get_setting(data_dir, NOTIFY_DOCK_BADGE_MODE_KEY)? {
        Some(value) => Ok(DockBadgeMode::from_registry_str(&value)),
        None => Ok(DockBadgeMode::All),
    }
}

/// Write the dock-badge mode (Story 10.3, FR-53). Persists the mode's registry string
/// into the `settings` k/v table under `notify.dock_badge_mode`.
pub fn set_dock_badge_mode(data_dir: &Path, mode: DockBadgeMode) -> Result<(), CoreError> {
    set_setting(data_dir, NOTIFY_DOCK_BADGE_MODE_KEY, mode.as_registry_str())
}

/// The `settings` key holding the one-time iOS no-background-sync disclosure latch
/// (Story 14.2). Stored as `"1"` once the card has been shown; absent = not yet shown.
const UI_IOS_SYNC_DISCLOSURE_SHOWN_KEY: &str = "ui.ios_sync_disclosure_shown";

/// Read whether the one-time iOS no-background-sync disclosure has been shown
/// (Story 14.2, FR-61). Present `"1"` ⇒ `true`; absent ⇒ `false` (not yet shown).
/// Device-global — the disclosure is about the platform, not an Account. Stored in
/// the `settings` k/v table under `ui.ios_sync_disclosure_shown`.
pub fn get_ios_sync_disclosure_shown(data_dir: &Path) -> Result<bool, CoreError> {
    Ok(get_setting(data_dir, UI_IOS_SYNC_DISCLOSURE_SHOWN_KEY)?.as_deref() == Some("1"))
}

/// Latch the one-time iOS no-background-sync disclosure as shown (Story 14.2, FR-61).
/// Writes `"1"` into the `settings` k/v table under `ui.ios_sync_disclosure_shown`.
/// One-way — there is no unset; once acknowledged the card never re-appears.
pub fn set_ios_sync_disclosure_shown(data_dir: &Path) -> Result<(), CoreError> {
    set_setting(data_dir, UI_IOS_SYNC_DISCLOSURE_SHOWN_KEY, "1")
}

/// The `settings` key holding the answer to "don't open first-run setup at
/// startup" (spec *Skipping setup can stick*). Stored as `"1"` when the person
/// ticked the box in the wizard's skip-confirm, `"0"` when they cleared it;
/// absent = never asked, so setup is still offered.
const UI_FIRST_RUN_SETUP_SKIPPED_KEY: &str = "ui.first_run_setup_skipped";

/// Read whether the person asked keeper not to open first-run setup at startup
/// (spec *Skipping setup can stick*). `"1"` ⇒ `true`; `"0"` or absent ⇒ `false`.
/// Device-global — it is an answer about this install's startup, not about an
/// Account. Before this key existed the wizard's dismissal lived only in the
/// webview's memory, so every relaunch of an install with no Account — and an
/// update is a relaunch — re-opened onboarding somebody had already skipped.
pub fn get_first_run_setup_skipped(data_dir: &Path) -> Result<bool, CoreError> {
    Ok(get_setting(data_dir, UI_FIRST_RUN_SETUP_SKIPPED_KEY)?.as_deref() == Some("1"))
}

/// Record the answer given in the wizard's skip-confirm (spec *Skipping setup can
/// stick*). Two-way, unlike the one-way [`set_ios_sync_disclosure_shown`] latch:
/// the same checkbox is how the wizard comes back, so clearing it has to be
/// expressible. Written only from that dialog — nothing else in the app decides
/// this for the person.
pub fn set_first_run_setup_skipped(data_dir: &Path, skipped: bool) -> Result<(), CoreError> {
    set_setting(
        data_dir,
        UI_FIRST_RUN_SETUP_SKIPPED_KEY,
        if skipped { "1" } else { "0" },
    )
}

/// The `settings` key holding which primary view keeper starts on when the
/// person has not moved yet (epic-open-and-read, C1-REQ-08, C1-REQ-10).
/// Absent ⇒ `"journey"` (the river).
const UI_START_VIEW_KEY: &str = "ui.start_view";

/// The valid stored spellings for [`UI_START_VIEW_KEY`], matching `keys.rs`.
const START_VIEW_CHOICES: &[&str] = &["journey", "inbox", "home", "agents"];

/// Read which view keeper starts on (C1-REQ-08). A legacy `"sessions"` row is
/// returned verbatim so the launch hook redirects it to the Companion place on
/// the river (C2-REQ-16); absent or any other unrecognised value ⇒ `"journey"`.
pub fn get_start_view(data_dir: &Path) -> Result<String, CoreError> {
    match get_setting(data_dir, UI_START_VIEW_KEY)?.as_deref() {
        Some(value) if START_VIEW_CHOICES.contains(&value) || value == "sessions" => {
            Ok(value.to_owned())
        }
        _ => Ok("journey".to_owned()),
    }
}

/// Persist which view keeper starts on (`journey`, `inbox`, `home`, or
/// `agents`). Refuses any other spelling rather than writing a row the getter
/// would silently ignore.
pub fn set_start_view(data_dir: &Path, view: &str) -> Result<(), CoreError> {
    if !START_VIEW_CHOICES.contains(&view) {
        return Err(CoreError::Internal(format!(
            "ui.start_view expects one of journey, inbox, home, agents; got \"{view}\""
        )));
    }
    set_setting(data_dir, UI_START_VIEW_KEY, view)
}

/// The `settings` key holding whether keeper starts full screen on desktops
/// (epic-open-and-read, C1-REQ-08). Stored as `"1"`/`"0"`; absent ⇒ full screen.
const UI_START_FULLSCREEN_KEY: &str = "ui.start_fullscreen";

/// Read whether keeper starts full screen on desktops (C1-REQ-08). Absent or
/// anything other than `"0"` ⇒ `true`.
pub fn get_start_fullscreen(data_dir: &Path) -> Result<bool, CoreError> {
    Ok(get_setting(data_dir, UI_START_FULLSCREEN_KEY)?.as_deref() != Some("0"))
}

/// Persist whether keeper starts full screen on desktops (`"1"`/`"0"`).
pub fn set_start_fullscreen(data_dir: &Path, enabled: bool) -> Result<(), CoreError> {
    set_setting(
        data_dir,
        UI_START_FULLSCREEN_KEY,
        if enabled { "1" } else { "0" },
    )
}

/// The `settings` key holding whether opening a file from the river map or a
/// search opens a separate window by default (epic-open-and-read, C1-REQ-12).
/// Stored as `"1"`/`"0"`; absent ⇒ inside keeper over the map (`false`).
const UI_OPEN_FILES_IN_WINDOW_KEY: &str = "ui.open_files_in_window";

/// Read whether opening a file from the map or search defaults to a separate
/// window (C1-REQ-12). `"1"` ⇒ `true`; `"0"` or absent ⇒ `false`.
pub fn get_open_files_in_window(data_dir: &Path) -> Result<bool, CoreError> {
    Ok(get_setting(data_dir, UI_OPEN_FILES_IN_WINDOW_KEY)?.as_deref() == Some("1"))
}

/// Persist whether opening a file defaults to a separate window (`"1"`/`"0"`).
pub fn set_open_files_in_window(data_dir: &Path, in_window: bool) -> Result<(), CoreError> {
    set_setting(
        data_dir,
        UI_OPEN_FILES_IN_WINDOW_KEY,
        if in_window { "1" } else { "0" },
    )
}

/// The `settings` key holding the recovered-session acknowledgement seen-set
/// (Story 20.3, FR-73). A JSON array of opaque session **keys** — every
/// crash-recovered session the user has already been shown-and-dismissed. The
/// shell picks the key: since Story 40.3 a session mints an immutable
/// `meta.sessionId` and that is what is stored, so a dismissal survives the
/// folder being moved or retitled; a session without one (recorded before 40.3)
/// is stored as its folder path relative to the destination root, which for a
/// flat pre-40.3 session is exactly its basename — so entries written by older
/// builds keep matching what they were written for. Absent ⇒ nothing
/// acknowledged yet. Mirrors the one-time
/// [`UI_IOS_SYNC_DISCLOSURE_SHOWN_KEY`] latch, but keyed as a set so multiple
/// distinct recovered sessions each surface exactly once without overloading the
/// wire-stable manifest `status`.
const UI_RECOVERED_SESSIONS_ACKNOWLEDGED_KEY: &str = "ui.recovered_sessions_acknowledged";

/// Read the acknowledged recovered-session keys (Story 20.3, FR-73) — session
/// ids, or root-relative folder paths for the sessions that predate Story
/// 40.3's identity. Absent / unparseable ⇒ empty (nothing acknowledged — every
/// recovered session is still due to surface). Stored as a JSON array in the
/// `settings` k/v table under `ui.recovered_sessions_acknowledged`. The
/// recovery-list scan filters these out so each session shows exactly once
/// across restarts.
pub fn get_recovered_sessions_acknowledged(data_dir: &Path) -> Result<Vec<String>, CoreError> {
    match get_setting(data_dir, UI_RECOVERED_SESSIONS_ACKNOWLEDGED_KEY)? {
        Some(raw) => match serde_json::from_str::<Vec<String>>(&raw) {
            Ok(acknowledged) => Ok(acknowledged),
            // A corrupt/legacy value must not silently evaporate the whole
            // seen-set (which would re-surface every recovered notice) without
            // a trace — log and degrade to "nothing acknowledged".
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "recovered-sessions acknowledgement set is malformed; treating as empty"
                );
                Ok(Vec::new())
            }
        },
        None => Ok(Vec::new()),
    }
}

/// Latch a recovered session's `key` into the acknowledgement seen-set (Story
/// 20.3, FR-73). The key is the caller's to choose and opaque here — the shell
/// passes the session's immutable `meta.sessionId` when it has one and its
/// root-relative folder path otherwise, so a dismissal survives the folder being
/// moved or retitled while a pre-40.3 flat session (whose relative path is its
/// basename) keeps the key older builds already wrote.
///
/// Idempotent: a key already present is a no-op (the stored array never
/// accumulates duplicates), and the write is one-way — an acknowledged session
/// never re-surfaces. Reads the current set, adds `key` if absent, and persists
/// the JSON array back under `ui.recovered_sessions_acknowledged`.
pub fn add_recovered_session_acknowledged(data_dir: &Path, key: &str) -> Result<(), CoreError> {
    let mut acknowledged = get_recovered_sessions_acknowledged(data_dir)?;
    if acknowledged.iter().any(|entry| entry == key) {
        return Ok(());
    }
    acknowledged.push(key.to_owned());
    let json = serde_json::to_string(&acknowledged).map_err(|e| {
        CoreError::Internal(format!(
            "could not serialize acknowledged recovered sessions: {e}"
        ))
    })?;
    set_setting(data_dir, UI_RECOVERED_SESSIONS_ACKNOWLEDGED_KEY, &json)
}

/// The `settings` key holding when the recordings index last finished a
/// refresh of every recordings root, in ms since the Unix epoch — what the
/// daily reconcile measures its day from. keeper's own record, never a
/// preference.
const RECORDINGS_LAST_RECONCILE_MS_KEY: &str = "recordings.last_reconcile_ms";

/// When the recordings index last finished a whole refresh. Absent or
/// unparsable ⇒ `None` (never, as far as this install knows).
pub fn get_recordings_last_reconcile_ms(data_dir: &Path) -> Result<Option<i64>, CoreError> {
    Ok(get_setting(data_dir, RECORDINGS_LAST_RECONCILE_MS_KEY)?.and_then(|raw| raw.parse().ok()))
}

/// Record that the recordings index finished a whole refresh at `ms`.
pub fn set_recordings_last_reconcile_ms(data_dir: &Path, ms: i64) -> Result<(), CoreError> {
    set_setting(data_dir, RECORDINGS_LAST_RECONCILE_MS_KEY, &ms.to_string())
}

/// The `settings` key holding the name this device goes by where a person
/// set one (R-HQ-94, [`crate::device_name`]). Kept on this install only: it is
/// session state, so no file sets it and no account sync carries it.
const DEVICE_NAME_KEY: &str = "device.name";

/// The name a person gave this device, as stored; `None` when the system's
/// name is used.
pub fn get_device_name(data_dir: &Path) -> Result<Option<String>, CoreError> {
    get_setting(data_dir, DEVICE_NAME_KEY)
}

/// Store the name a person gave this device.
pub fn set_device_name(data_dir: &Path, name: &str) -> Result<(), CoreError> {
    set_setting(data_dir, DEVICE_NAME_KEY, name)
}

/// Forget the name a person gave this device: the system's is used again.
pub fn clear_device_name(data_dir: &Path) -> Result<(), CoreError> {
    delete_setting(data_dir, DEVICE_NAME_KEY)
}

/// The `settings` key holding the opt-in menu-bar (tray) presence toggle (Story 10.3).
/// Stored as `"1"`/`"0"`; absent = off (no tray by default).
const SYSTEM_MENU_BAR_PRESENCE_KEY: &str = "system.menu_bar_presence";

/// Read the menu-bar presence toggle (Story 10.3, FR-53). Absent / anything-but-`"1"` ⇒
/// `false` (off by default — the tray is opt-in). Stored in the `settings` k/v table
/// under `system.menu_bar_presence`.
pub fn get_menu_bar_presence(data_dir: &Path) -> Result<bool, CoreError> {
    Ok(get_setting(data_dir, SYSTEM_MENU_BAR_PRESENCE_KEY)?.as_deref() == Some("1"))
}

/// Write the menu-bar presence toggle (Story 10.3, FR-53). Persists `"1"`/`"0"` into the
/// `settings` k/v table under `system.menu_bar_presence`.
pub fn set_menu_bar_presence(data_dir: &Path, enabled: bool) -> Result<(), CoreError> {
    set_setting(
        data_dir,
        SYSTEM_MENU_BAR_PRESENCE_KEY,
        if enabled { "1" } else { "0" },
    )
}

/// The `settings` key holding whether the wake phrase is armed (Story 62.5,
/// FR-405). Stored as `"1"`/`"0"`; absent = off — listening is chosen, never
/// found on.
const VOICE_WAKE_ENABLED_KEY: &str = "voice.wake_enabled";

/// The phrase a fresh install listens for once the switch is turned on
/// (Story 62.5, FR-404). Re-exported as `keeper_recordings::voice::DEFAULT_WAKE_PHRASE`.
pub const DEFAULT_WAKE_PHRASE: &str = "nixie";

/// The word that ends an answer mid-sentence (AD-208), on a fresh install.
/// Re-exported as `keeper_recordings::voice::DEFAULT_STOP_PHRASE`.
pub const DEFAULT_STOP_PHRASE: &str = "stop";

/// How `voice.target` names an agent: this prefix and its actor id.
/// Re-exported as `keeper_recordings::voice::target::AGENT_TARGET_PREFIX`.
pub const AGENT_TARGET_PREFIX: &str = "agent:";

/// The notice shown once when *Speak to* named one of the agents' old
/// Matrix rooms (UX-DR-E108-1): the choice is read as unset.
/// Re-exported as `keeper_recordings::voice::target::OLD_ROOM_TARGET_NOTICE`.
pub const OLD_ROOM_TARGET_NOTICE: &str =
    "Speak to named a conversation of your assistant on Matrix, which keeper no longer uses. Choose an agent under Speak to.";

/// The agent a stored `voice.target` value names, when it names one: never
/// one of the agents' old Matrix rooms (`agent:!room…`).
pub fn target_agent(chosen: &str) -> Option<&str> {
    chosen
        .trim()
        .strip_prefix(AGENT_TARGET_PREFIX)
        .map(str::trim)
        .filter(|agent| !agent.is_empty() && !agent.starts_with('!'))
}

/// Whether a stored `voice.target` value names one of the agents' old Matrix
/// rooms, as *Speak to* stored them before 108.2.
pub fn is_old_room_target(chosen: &str) -> bool {
    chosen
        .trim()
        .strip_prefix(AGENT_TARGET_PREFIX)
        .is_some_and(|rest| rest.trim().starts_with('!'))
}

/// The `settings` key holding the wake phrase as typed (Story 62.5, FR-404).
/// Absent or blank = [`DEFAULT_WAKE_PHRASE`]. Stored raw, not
/// normalised: the text box shows back what the person typed, and
/// `WakePhrase::parse` decides matching form every time it is armed.
const VOICE_WAKE_PHRASE_KEY: &str = "voice.wake_phrase";

/// Read whether the wake phrase is armed (Story 62.5, FR-405). Absent /
/// anything-but-`"1"` ⇒ `false`.
///
/// Off is the whole point: an open microphone is a deliberate act, and a
/// fresh install that listened would be the silent always-on listener the
/// epic refuses. The switch, not the phrase, is what a person chooses.
pub fn get_voice_wake_enabled(data_dir: &Path) -> Result<bool, CoreError> {
    Ok(get_setting(data_dir, VOICE_WAKE_ENABLED_KEY)?.as_deref() == Some("1"))
}

/// Write whether the wake phrase is armed (Story 62.5, FR-405). Persists
/// `"1"`/`"0"` under `voice.wake_enabled` — the literal the key is registered
/// with (`Shape::Flag01` in [`keeper_settings_api::keys`]).
pub fn set_voice_wake_enabled(data_dir: &Path, enabled: bool) -> Result<(), CoreError> {
    set_setting(
        data_dir,
        VOICE_WAKE_ENABLED_KEY,
        if enabled { "1" } else { "0" },
    )
}

/// Read the wake phrase as typed (Story 62.5, FR-404). Absent or blank ⇒
/// [`DEFAULT_WAKE_PHRASE`], so the box is never empty and the
/// switch has something to arm on a fresh install.
pub fn get_voice_wake_phrase(data_dir: &Path) -> Result<String, CoreError> {
    Ok(get_setting(data_dir, VOICE_WAKE_PHRASE_KEY)?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_WAKE_PHRASE.to_owned()))
}

/// Write the wake phrase as typed (Story 62.5, FR-404). Stored verbatim under
/// `voice.wake_phrase`; validation is `WakePhrase::parse`'s, run by the caller
/// before this is reached, so the table never holds a phrase that was refused.
pub fn set_voice_wake_phrase(data_dir: &Path, phrase: &str) -> Result<(), CoreError> {
    set_setting(data_dir, VOICE_WAKE_PHRASE_KEY, phrase)
}

/// The `settings` key holding the recogniser's language (Epic 63). Absent or
/// blank = "choose for me": `keeper_core::voice::locale::choose` takes the
/// system locale when it can run on the device and the first that can
/// otherwise. Stored as typed (`pl-PL` or `pl_PL`); the comparison that
/// matters normalises, so the table never needs to.
const VOICE_LOCALE_KEY: &str = "voice.locale";

/// Read the chosen recogniser language (Epic 63). Absent or blank ⇒ `None`,
/// "choose for me".
pub fn get_voice_locale(data_dir: &Path) -> Result<Option<String>, CoreError> {
    Ok(get_setting(data_dir, VOICE_LOCALE_KEY)?
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty()))
}

/// Write the chosen recogniser language (Epic 63): `None` clears the choice
/// back to "choose for me". Stored trimmed under `voice.locale`; whether
/// the locale can run here is `keeper_core::voice::locale::choose`'s answer,
/// given to the caller before this is reached, and a locale that cannot is
/// still stored — the person's choice is recorded and refused, not silently
/// replaced.
pub fn set_voice_locale(data_dir: &Path, locale: Option<&str>) -> Result<(), CoreError> {
    set_setting(
        data_dir,
        VOICE_LOCALE_KEY,
        locale.map(str::trim).unwrap_or_default(),
    )
}

/// The `settings` key holding where a spoken turn goes (Epic 67,
/// Story 67.1, AD-206; AD-384; 108.2): `agent:<agent>` for one of the
/// person's agents, or absent/blank for nothing chosen. What happens
/// with each is `keeper_core::voice::target::resolve`'s answer.
const VOICE_TARGET_KEY: &str = "voice.target";

/// Read the chosen voice target (AD-206). Absent or blank ⇒ `None`, nothing
/// chosen.
pub fn get_voice_target(data_dir: &Path) -> Result<Option<String>, CoreError> {
    Ok(get_setting(data_dir, VOICE_TARGET_KEY)?
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty()))
}

/// Write the chosen voice target (AD-206): `None` clears the choice. Stored
/// trimmed under `voice.target`.
pub fn set_voice_target(data_dir: &Path, target: Option<&str>) -> Result<(), CoreError> {
    set_setting(
        data_dir,
        VOICE_TARGET_KEY,
        target.map(str::trim).unwrap_or_default(),
    )
}

/// The `settings` key naming the default agent (Epic 100, story 100.3,
/// R383): one agent's actor id in the agents' databases (108.2; a Matrix user
/// id stored before reads as its localpart), or absent/blank for none. What
/// Settings shows of it is `keeper_hq_client::default_agent`'s answer.
pub const AGENTS_DEFAULT_KEY: &str = "agents.default";

/// Read the default agent as stored, trimmed. Absent or blank ⇒ `None`. Not
/// checked here: a row that rotted out of shape is the launch's to name.
pub fn get_agents_default(data_dir: &Path) -> Result<Option<String>, CoreError> {
    Ok(get_setting(data_dir, AGENTS_DEFAULT_KEY)?
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty()))
}

/// Write the default agent: `None` clears it. Stored trimmed; the caller
/// checked the shape (`keeper_hq_client::default_agent::store`).
pub fn set_agents_default(data_dir: &Path, agent: Option<&str>) -> Result<(), CoreError> {
    set_setting(
        data_dir,
        AGENTS_DEFAULT_KEY,
        agent.map(str::trim).unwrap_or_default(),
    )
}

/// The `settings` key holding the keeper version in which the person put the
/// launch's default-agent chooser away (story 102.7, R463); absent when they
/// never did. Session state on this device: it never travels.
const UI_DEFAULT_AGENT_CHOOSER_DISMISSED_KEY: &str = "ui.default_agent_chooser_dismissed";

/// Read the keeper version in which the chooser was put away, trimmed;
/// absent or blank ⇒ `None`.
pub fn get_default_agent_chooser_dismissed(data_dir: &Path) -> Result<Option<String>, CoreError> {
    Ok(
        get_setting(data_dir, UI_DEFAULT_AGENT_CHOOSER_DISMISSED_KEY)?
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
    )
}

/// Record that the chooser was put away in keeper `version`
/// (`keeper_hq_client::default_agent::dismiss_chooser`).
pub fn set_default_agent_chooser_dismissed(
    data_dir: &Path,
    version: &str,
) -> Result<(), CoreError> {
    set_setting(data_dir, UI_DEFAULT_AGENT_CHOOSER_DISMISSED_KEY, version)
}

/// The setting this desktop host's claims lease lived in before 108.2
/// (`short` or `quarter-hour`): removed at first launch with the agents'
/// Matrix path ([`crate::agents_cleanup`]).
pub const AGENTS_CLAIMS_LEASE_KEY: &str = "agents.claims_lease";

/// Remove `agents.claims_lease` from this device's table; whether a row was
/// there.
pub fn remove_agents_claims_lease(data_dir: &Path) -> Result<bool, CoreError> {
    let held = stored_settings(data_dir, &[AGENTS_CLAIMS_LEASE_KEY])?
        .contains_key(AGENTS_CLAIMS_LEASE_KEY);
    if held {
        delete_setting(data_dir, AGENTS_CLAIMS_LEASE_KEY)?;
    }
    Ok(held)
}

/// The `settings` key latching the one-time notice that *Speak to* named
/// one of the agents' old Matrix rooms and was read as unset (108.2,
/// UX-DR-E108-1): `1` until the person dismisses it.
const UI_VOICE_OLD_TARGET_NOTICE_KEY: &str = "ui.voice_old_target_notice";

/// When `voice.target` as this device's table holds it names one of
/// the agents' old Matrix rooms (`agent:!room…`), clear it and latch the
/// notice; whether it did. A value a settings file sets is the file's, and
/// is only ever read as no choice.
pub fn clear_old_voice_target(data_dir: &Path) -> Result<bool, CoreError> {
    let stored = stored_settings(data_dir, &[VOICE_TARGET_KEY])?.remove(VOICE_TARGET_KEY);
    if !stored.as_deref().is_some_and(is_old_room_target) {
        return Ok(false);
    }
    delete_setting(data_dir, VOICE_TARGET_KEY)?;
    set_setting(data_dir, UI_VOICE_OLD_TARGET_NOTICE_KEY, "1")?;
    Ok(true)
}

/// The one-time notice *Speak to* shows after an old room target was
/// cleared; `None` once dismissed (or never latched).
pub fn get_voice_old_target_notice(data_dir: &Path) -> Result<Option<String>, CoreError> {
    Ok(
        (get_setting(data_dir, UI_VOICE_OLD_TARGET_NOTICE_KEY)?.as_deref() == Some("1"))
            .then(|| OLD_ROOM_TARGET_NOTICE.to_owned()),
    )
}

/// The person read the notice: it is not shown again.
pub fn dismiss_voice_old_target_notice(data_dir: &Path) -> Result<(), CoreError> {
    delete_setting(data_dir, UI_VOICE_OLD_TARGET_NOTICE_KEY)
}

/// The `settings` key holding the stop phrase as typed (Epic 67, Story 67.3,
/// AD-208) — the word that ends a spoken answer. Absent or blank =
/// [`DEFAULT_STOP_PHRASE`]. Stored raw, like the wake phrase:
/// `WakePhrase::parse_stop` decides matching form every time it is set.
const VOICE_STOP_PHRASE_KEY: &str = "voice.stop_phrase";

/// Read the stop phrase as typed (AD-208). Absent or blank ⇒
/// [`DEFAULT_STOP_PHRASE`], so an answer can always be
/// stopped by a word.
pub fn get_voice_stop_phrase(data_dir: &Path) -> Result<String, CoreError> {
    Ok(get_setting(data_dir, VOICE_STOP_PHRASE_KEY)?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_STOP_PHRASE.to_owned()))
}

/// Write the stop phrase as typed (AD-208). Stored verbatim under
/// `voice.stop_phrase`; validation is `WakePhrase::parse_stop`'s, run by the
/// caller before this is reached.
pub fn set_voice_stop_phrase(data_dir: &Path, phrase: &str) -> Result<(), CoreError> {
    set_setting(data_dir, VOICE_STOP_PHRASE_KEY, phrase)
}

/// The `settings` key holding the push gateway the person runs (Epic 98,
/// story 98.1, Q4; AD-412). Absent or blank = no push. User-global, so both
/// of a person's phones register with the same gateway.
const PUSH_GATEWAY_URL_KEY: &str = "push.gateway_url";

/// Read `push.gateway_url` as stored, trimmed; absent or blank ⇒ `None`.
/// Raw, not parsed: a layer file can set any text, and what Settings shows
/// of a value keeper will not register is `agents::push::PushGatewayVm`'s
/// answer.
pub fn get_push_gateway_url(data_dir: &Path) -> Result<Option<String>, CoreError> {
    Ok(get_setting(data_dir, PUSH_GATEWAY_URL_KEY)?
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty()))
}

/// Write `push.gateway_url`: a parsed gateway, or `None` to clear it — so
/// nothing but an address keeper would register is ever written by keeper.
pub fn set_push_gateway_url(
    data_dir: &Path,
    gateway: Option<&crate::agents::push::Gateway>,
) -> Result<(), CoreError> {
    set_setting(
        data_dir,
        PUSH_GATEWAY_URL_KEY,
        gateway
            .map(crate::agents::push::Gateway::as_str)
            .unwrap_or_default(),
    )
}

/// The agents server's base URL (AD-418, D-4): absent or blank = no server.
/// User-global, so a person's devices name the same server; the token each
/// holds for it is per device and lives in the keychain, never here (AD-422).
const AGENTS_SERVER_URL_KEY: &str = "agents.server_url";

/// Read `agents.server_url` as stored, trimmed; absent or blank ⇒ `None`.
/// Raw, not parsed: a layer file can set any text, and what Settings shows of
/// a value keeper will not contact is `hq::vm::HqStatusVm`'s answer.
pub fn get_agents_server_url(data_dir: &Path) -> Result<Option<String>, CoreError> {
    Ok(get_setting(data_dir, AGENTS_SERVER_URL_KEY)?
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty()))
}

/// Write `agents.server_url`: a parsed address, or `None` to clear it — so
/// keeper never writes an address it would not contact.
pub fn set_agents_server_url(
    data_dir: &Path,
    server: Option<&keeper_ports::server::ServerUrl>,
) -> Result<(), CoreError> {
    set_setting(
        data_dir,
        AGENTS_SERVER_URL_KEY,
        server
            .map(keeper_ports::server::ServerUrl::as_str)
            .unwrap_or_default(),
    )
}

/// Write `agents.server_url` unless one is set by now, by a settings file too;
/// a blank row is none. In one statement, so an address set by anyone between a
/// caller's question and this write stays. Whether it wrote.
pub fn offer_agents_server_url(
    data_dir: &Path,
    server: &keeper_ports::server::ServerUrl,
) -> Result<bool, CoreError> {
    if crate::config::setting_override(AGENTS_SERVER_URL_KEY).is_some() {
        return Ok(false);
    }
    let conn = open(data_dir)?;
    let written = conn
        .execute(
            "INSERT INTO settings(key, value) VALUES (?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value \
             WHERE trim(settings.value) = ''",
            rusqlite::params![AGENTS_SERVER_URL_KEY, server.as_str()],
        )
        .map_err(|e| CoreError::Internal(format!("could not write setting: {e}")))?
        > 0;
    if written {
        notify_observer(AGENTS_SERVER_URL_KEY);
    }
    Ok(written)
}

/// How an agent's turns read (Story 109.14, Q109-13 a): `normal`,
/// `thinking` or `verbose`, absent = `normal`. A person's preference, the
/// same on every device; who may read thinking and tool results at all is the
/// session's reader flag, not this key.
pub const AGENTS_VIEW_MODE_KEY: &str = "agents.view_mode";

/// A stored word keeper does not know reads as `normal`.
pub fn get_agents_view_mode(data_dir: &Path) -> Result<AgentViewModeVm, CoreError> {
    Ok(get_setting(data_dir, AGENTS_VIEW_MODE_KEY)?
        .as_deref()
        .map(AgentViewModeVm::of)
        .unwrap_or_default())
}

pub fn set_agents_view_mode(data_dir: &Path, mode: AgentViewModeVm) -> Result<(), CoreError> {
    set_setting(data_dir, AGENTS_VIEW_MODE_KEY, mode.word())
}

/// The boot-time config-override file's name (Story 22.6, FR-80): lives beside
/// `keeper.db` in the data dir.
pub const CONFIG_FILE_NAME: &str = "config.json";

/// A scalar JSON value in the registry's on-disk string convention, or `None`
/// when the value is not a scalar.
///
/// **The one definition of that convention.** Booleans become `"1"`/`"0"`,
/// numbers their decimal text, strings themselves. [`import_config_file`] and
/// the TOML layer stack ([`crate::config`]) both go through here, so a
/// `config.json` and a `keeper.toml` carrying the same value cannot put
/// different text in the table — which they would if each formatted its own,
/// since `format!("{}", 3.0f64)` is `"3"` and `serde_json`'s is `"3.0"`.
pub fn scalar_setting_text(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(text) => Some(text.clone()),
        serde_json::Value::Bool(flag) => Some((if *flag { "1" } else { "0" }).to_owned()),
        serde_json::Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// Import `config.json` from the data dir into the settings table (Story 22.6,
/// FR-80) — the hand-edited / version-controlled setup that predates the layer
/// stack.
///
/// # Precedence: this is the bottom (Story 46.6, AD-98)
///
/// Superseded by `keeper.toml`, and deliberately kept. This writes *rows*; the
/// layer stack resolves *above* the rows in [`get_setting`], so **every TOML
/// layer outranks this file** and a `config.json` only decides keys no layer
/// mentions. It is still imported because someone may be running one, and
/// deleting it would silently revert their machine to defaults at the next
/// update. It also keeps the flaw that motivated AD-98: the values it writes
/// are rows like any other, so the next UI toggle erases them. A person who
/// wants a setting that *stays* wants `~/.keeper/keeper.toml`.
///
/// Format: one flat JSON object; string, number, and boolean values only,
/// mapped by [`scalar_setting_text`]. Every key is imported verbatim into the
/// k/v table, and the existing typed getters keep clamping/normalizing on read,
/// so an out-of-range hand-edit degrades to the documented default rather than
/// misbehaving.
///
/// A key a config repository syncs is only filled when its row is absent: the
/// file is a first-run seed, not a pin, and rewriting the row at every launch
/// would undo what the person chose on another device and push it back.
///
/// Returns the keys written (empty when the file is absent — the normal
/// case). A malformed file or a non-scalar value is an `Err` — the caller
/// reports it loudly and skips the import; it must never abort startup.
pub fn import_config_file(data_dir: &Path) -> Result<Vec<String>, CoreError> {
    let path = data_dir.join(CONFIG_FILE_NAME);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(CoreError::Internal(format!(
                "could not read {}: {error}",
                path.display()
            )));
        }
    };
    let parsed: serde_json::Value = serde_json::from_str(&text)
        .map_err(|error| CoreError::Internal(format!("malformed {}: {error}", path.display())))?;
    let object = parsed.as_object().ok_or_else(|| {
        CoreError::Internal(format!(
            "malformed {}: expected one flat JSON object",
            path.display()
        ))
    })?;
    let mut imported = Vec::with_capacity(object.len());
    for (key, value) in object {
        let Some(text) = scalar_setting_text(value) else {
            return Err(CoreError::Internal(format!(
                "malformed {}: key {key:?} must be a string, number, or boolean",
                path.display()
            )));
        };
        if crate::org_account::settings_sync::synced_file(key).is_some()
            && !stored_settings(data_dir, &[key.as_str()])?.is_empty()
        {
            continue;
        }
        set_setting(data_dir, key, &text)?;
        imported.push(key.clone());
    }
    Ok(imported)
}

/// The debug-mode toggle's settings key (Story 22.5).
const DEBUG_MODE_KEY: &str = "debug.mode";

/// Read the debug-mode toggle (Story 22.5, FR-79). Absent / anything-but-`"1"` ⇒
/// `false` (off by default — on-disk event/error logs are strictly opt-in).
pub fn get_debug_mode(data_dir: &Path) -> Result<bool, CoreError> {
    Ok(get_setting(data_dir, DEBUG_MODE_KEY)?.as_deref() == Some("1"))
}

/// Write the debug-mode toggle (Story 22.5, FR-79).
pub fn set_debug_mode(data_dir: &Path, enabled: bool) -> Result<(), CoreError> {
    set_setting(data_dir, DEBUG_MODE_KEY, if enabled { "1" } else { "0" })
}

/// The background-update toggle's settings key.
const AUTO_UPDATE_KEY: &str = "update.auto";

/// Read the background-update toggle. **Absent ⇒ on**
/// ([`crate::update::DEFAULT_ENABLED`]): an install that has never answered
/// gets the behaviour every other app of this shape has, and only an explicit
/// `"0"` turns it off. That asymmetry is deliberate — `debug.mode` defaults off
/// because it writes files nobody asked for, and this defaults on because the
/// endpoint it contacts is the one already disclosed in About and the artifact
/// is signature-verified before it installs.
pub fn get_auto_update(data_dir: &Path) -> Result<bool, CoreError> {
    Ok(match get_setting(data_dir, AUTO_UPDATE_KEY)?.as_deref() {
        Some("0") => false,
        Some("1") => true,
        _ => crate::update::DEFAULT_ENABLED,
    })
}

/// Write the background-update toggle.
pub fn set_auto_update(data_dir: &Path, enabled: bool) -> Result<(), CoreError> {
    set_setting(data_dir, AUTO_UPDATE_KEY, if enabled { "1" } else { "0" })
}

/// The daily log upload's settings key.
const LOG_UPLOAD_KEY: &str = "diagnostics.log_upload";

/// Read whether this device's log goes to the config repository daily.
/// **Absent ⇒ on** ([`crate::org_account::log_upload::DEFAULT_ENABLED`]), and
/// a layer file's pin wins, as for every key read through [`get_setting`].
pub fn get_log_upload(data_dir: &Path) -> Result<bool, CoreError> {
    Ok(match get_setting(data_dir, LOG_UPLOAD_KEY)?.as_deref() {
        Some("0") => false,
        Some("1") => true,
        _ => crate::org_account::log_upload::DEFAULT_ENABLED,
    })
}

/// Write whether this device's log goes to the config repository daily.
pub fn set_log_upload(data_dir: &Path, enabled: bool) -> Result<(), CoreError> {
    set_setting(data_dir, LOG_UPLOAD_KEY, if enabled { "1" } else { "0" })
}

/// Diagnostics consent (R462): a person's choice, synced to every device of
/// the account in `<login>/settings.toml`.
pub const TELEMETRY_DIAGNOSTICS_KEY: &str = "telemetry.diagnostics";

/// Product-analytics consent (R462), synced like diagnostics.
pub const TELEMETRY_PRODUCT_ANALYTICS_KEY: &str = "telemetry.product_analytics";

/// Read the two account-wide observability consents, `(diagnostics,
/// product_analytics)`. Fail-closed: absent or anything but `"1"` is off, and
/// a layer file's pin wins, as for every key read through [`get_setting`].
pub fn get_telemetry_consent(data_dir: &Path) -> Result<(bool, bool), CoreError> {
    let diagnostics = get_setting(data_dir, TELEMETRY_DIAGNOSTICS_KEY)?.as_deref() == Some("1");
    let product = get_setting(data_dir, TELEMETRY_PRODUCT_ANALYTICS_KEY)?.as_deref() == Some("1");
    Ok((diagnostics, product))
}

/// Write the two account-wide observability consents; the settings observer
/// carries each write to the account's repository.
pub fn set_telemetry_consent(
    data_dir: &Path,
    diagnostics: bool,
    product_analytics: bool,
) -> Result<(), CoreError> {
    set_setting(
        data_dir,
        TELEMETRY_DIAGNOSTICS_KEY,
        if diagnostics { "1" } else { "0" },
    )?;
    set_setting(
        data_dir,
        TELEMETRY_PRODUCT_ANALYTICS_KEY,
        if product_analytics { "1" } else { "0" },
    )
}

/// Whether a settings file — `~/.keeper`, a folder's, or the account's own
/// `keeper.toml` — sets either consent, so a save here does not decide it.
pub fn telemetry_consent_pinned() -> bool {
    crate::config::setting_override(TELEMETRY_DIAGNOSTICS_KEY).is_some()
        || crate::config::setting_override(TELEMETRY_PRODUCT_ANALYTICS_KEY).is_some()
}

/// The adoption of a per-installation "on" (R462, R495 07), run only once
/// the account's settings are known here: each consent the old store had on
/// becomes this device's row **only when the account has no value for it**
/// — no row (a pulled one, or a choice saved here meanwhile) and no settings
/// file pinning it. The row is inserted only if absent, in one statement
/// ([`insert_setting_if_absent`], R515): a choice made anywhere, even after
/// the caller decided to adopt, is never overwritten by the old file.
pub fn adopt_installation_telemetry_consent(
    data_dir: &Path,
    diagnostics: bool,
    product_analytics: bool,
) -> Result<(), CoreError> {
    for (adopt, key) in [
        (diagnostics, TELEMETRY_DIAGNOSTICS_KEY),
        (product_analytics, TELEMETRY_PRODUCT_ANALYTICS_KEY),
    ] {
        if adopt && crate::config::setting_override(key).is_none() {
            insert_setting_if_absent(data_dir, key, "1")?;
        }
    }
    Ok(())
}

/// List every muted Network label (Story 10.2, FR-52). Returns the `network_id`
/// (display-label) of each present row; an empty vector means no Network is muted.
/// Sorted ascending for determinism. Keeper-local — Matrix has no Network concept.
pub fn get_muted_networks(data_dir: &Path) -> Result<Vec<String>, CoreError> {
    let conn = open(data_dir)?;
    let mut stmt = conn
        .prepare("SELECT network_id FROM muted_networks ORDER BY network_id ASC")
        .map_err(|e| CoreError::Internal(format!("could not prepare muted-networks list: {e}")))?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| CoreError::Internal(format!("could not query muted-networks list: {e}")))?;
    let mut networks = Vec::new();
    for row in rows {
        networks.push(
            row.map_err(|e| CoreError::Internal(format!("could not read muted-network row: {e}")))?,
        );
    }
    Ok(networks)
}

/// Set (or clear) the muted state for a Network label (Story 10.2, FR-52). `true`
/// inserts the row (idempotent — re-muting is a no-op via `OR IGNORE`); `false`
/// deletes it (idempotent — unmuting an unmuted Network is not an error). Keyed by the
/// Network's display label in `muted_networks`.
pub fn set_network_muted(data_dir: &Path, network_id: &str, muted: bool) -> Result<(), CoreError> {
    let conn = open(data_dir)?;
    if muted {
        conn.execute(
            "INSERT OR IGNORE INTO muted_networks(network_id) VALUES (?1)",
            rusqlite::params![network_id],
        )
        .map_err(|e| CoreError::Internal(format!("could not mute network: {e}")))?;
    } else {
        conn.execute(
            "DELETE FROM muted_networks WHERE network_id = ?1",
            rusqlite::params![network_id],
        )
        .map_err(|e| CoreError::Internal(format!("could not unmute network: {e}")))?;
    }
    Ok(())
}

/// Whether a single Network label is currently muted (Story 10.2). A thin
/// convenience over [`get_muted_networks`] for the per-Network IPC getter.
pub fn is_network_muted(data_dir: &Path, network_id: &str) -> Result<bool, CoreError> {
    Ok(get_muted_networks(data_dir)?
        .iter()
        .any(|n| n == network_id))
}

/// Read the per-Account Incognito override for `account_id` (Story 8.1). `None` =
/// inherit the global scope; `Some(bool)` = an explicit per-Account override. Reads
/// the nullable `accounts.incognito` column; a missing account row also reads `None`.
pub fn get_incognito_account(data_dir: &Path, account_id: &str) -> Result<Option<bool>, CoreError> {
    let conn = open(data_dir)?;
    let value = conn
        .query_row(
            "SELECT incognito FROM accounts WHERE account_id = ?1",
            rusqlite::params![account_id],
            |r| r.get::<_, Option<i64>>(0),
        )
        .or_else(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            other => Err(CoreError::Internal(format!(
                "could not read account incognito: {other}"
            ))),
        })?;
    Ok(value.map(|v| v != 0))
}

/// Write the per-Account Incognito override for `account_id` (Story 8.1). `Some(bool)`
/// sets an explicit override; `None` clears it back to inherit (writes `NULL`).
/// Updates the `accounts.incognito` column; a no-op when the account row is absent.
pub fn set_incognito_account(
    data_dir: &Path,
    account_id: &str,
    value: Option<bool>,
) -> Result<(), CoreError> {
    let conn = open(data_dir)?;
    let stored: Option<i64> = value.map(|b| if b { 1 } else { 0 });
    conn.execute(
        "UPDATE accounts SET incognito = ?2 WHERE account_id = ?1",
        rusqlite::params![account_id, stored],
    )
    .map_err(|e| CoreError::Internal(format!("could not write account incognito: {e}")))?;
    Ok(())
}

/// Read the per-Chat Incognito override for `(account_id, room_id)` (Story 8.1).
/// `None` = inherit the account/global scope (no row); `Some(bool)` = an explicit
/// per-Chat override. Reads the `chat_incognito` table.
pub fn get_incognito_chat(
    data_dir: &Path,
    account_id: &str,
    room_id: &str,
) -> Result<Option<bool>, CoreError> {
    let conn = open(data_dir)?;
    let value = conn
        .query_row(
            "SELECT enabled FROM chat_incognito WHERE account_id = ?1 AND room_id = ?2",
            rusqlite::params![account_id, room_id],
            |r| r.get::<_, i64>(0),
        )
        .map(|v| Some(v != 0))
        .or_else(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            other => Err(CoreError::Internal(format!(
                "could not read chat incognito: {other}"
            ))),
        })?;
    Ok(value)
}

/// Write the per-Chat Incognito override for `(account_id, room_id)` (Story 8.1).
/// `Some(bool)` upserts an explicit override; `None` clears it back to inherit
/// (deletes the row). Keyed by `(account_id, room_id)` in `chat_incognito`.
pub fn set_incognito_chat(
    data_dir: &Path,
    account_id: &str,
    room_id: &str,
    value: Option<bool>,
) -> Result<(), CoreError> {
    let conn = open(data_dir)?;
    match value {
        Some(enabled) => {
            conn.execute(
                "INSERT INTO chat_incognito(account_id, room_id, enabled) VALUES (?1, ?2, ?3) \
                 ON CONFLICT(account_id, room_id) DO UPDATE SET enabled = excluded.enabled",
                rusqlite::params![account_id, room_id, i64::from(enabled)],
            )
            .map_err(|e| CoreError::Internal(format!("could not write chat incognito: {e}")))?;
        }
        None => {
            conn.execute(
                "DELETE FROM chat_incognito WHERE account_id = ?1 AND room_id = ?2",
                rusqlite::params![account_id, room_id],
            )
            .map_err(|e| CoreError::Internal(format!("could not clear chat incognito: {e}")))?;
        }
    }
    Ok(())
}

/// Read all three Incognito scope values for `(account_id, room_id)` in one call
/// (Story 8.1), returning `(chat, account, global)` ready to feed
/// `signals::resolve_incognito`. `chat`/`account` are tri-state (`None` = inherit);
/// `global` is the plain default. Read at receipt-emission time so the effective
/// policy is resolved from live state.
pub fn incognito_scopes(
    data_dir: &Path,
    account_id: &str,
    room_id: &str,
) -> Result<(Option<bool>, Option<bool>, bool), CoreError> {
    let chat = get_incognito_chat(data_dir, account_id, room_id)?;
    let account = get_incognito_account(data_dir, account_id)?;
    let global = get_incognito_global(data_dir)?;
    Ok((chat, account, global))
}

/// The `settings` key holding the OS-global summon hotkey accelerator (Story 9.4).
/// Stored as an opaque accelerator string (e.g. `"Control+Alt+Space"`); absent ⇒
/// [`DEFAULT_GLOBAL_HOTKEY`]. `keeper-core` never parses this string — accelerator
/// parsing/registration lives only in the `keeper` shell crate (core stays Tauri-free).
const HOTKEY_GLOBAL_KEY: &str = "hotkey.global";

/// The default OS-global summon hotkey accelerator when the setting is absent
/// (Story 9.4). `⌃⌥Space`. An opaque string to `keeper-core` — the shell parses it.
pub const DEFAULT_GLOBAL_HOTKEY: &str = "Control+Alt+Space";

/// Read the OS-global summon hotkey accelerator (Story 9.4). Absent ⇒ the default
/// [`DEFAULT_GLOBAL_HOTKEY`]. Stored in the `settings` k/v table under `hotkey.global`.
/// The value is an opaque accelerator string; `keeper-core` never parses it.
pub fn get_global_hotkey(data_dir: &Path) -> Result<String, CoreError> {
    Ok(get_setting(data_dir, HOTKEY_GLOBAL_KEY)?
        .unwrap_or_else(|| DEFAULT_GLOBAL_HOTKEY.to_owned()))
}

/// Write the OS-global summon hotkey accelerator (Story 9.4). Persists the opaque
/// accelerator string into the `settings` k/v table under `hotkey.global`. The shell
/// crate validates + registers with the OS *before* calling this; core only stores it.
pub fn set_global_hotkey(data_dir: &Path, accelerator: &str) -> Result<(), CoreError> {
    set_setting(data_dir, HOTKEY_GLOBAL_KEY, accelerator)
}

/// The `settings` key holding the optional OS-global Start/Stop Recording hotkey
/// accelerator (Story 20.4, FR-50). A **second, independent** binding — it never
/// touches the summon binding's `hotkey.global` key. Stored as an opaque
/// accelerator string; absent ⇒ the empty string = **unset** (the shell registers
/// nothing). `keeper-core` never parses it — parsing/registration live only in
/// the `keeper` shell crate (core stays Tauri-free).
const HOTKEY_RECORDING_KEY: &str = "hotkey.recording";

/// Read the OS-global Start/Stop Recording hotkey accelerator (Story 20.4).
/// Absent ⇒ the empty string, meaning **unset by default** — unlike the summon
/// hotkey there is no shipped default chord. Stored in the `settings` k/v table
/// under `hotkey.recording`; the value is opaque to core.
pub fn get_recording_hotkey(data_dir: &Path) -> Result<String, CoreError> {
    Ok(get_setting(data_dir, HOTKEY_RECORDING_KEY)?.unwrap_or_default())
}

/// Write the OS-global Start/Stop Recording hotkey accelerator (Story 20.4).
/// Persists the opaque accelerator string under `hotkey.recording`; the empty
/// string persists "unset" (the shell's clear path). The shell validates +
/// registers with the OS *before* calling this; core only stores it.
pub fn set_recording_hotkey(data_dir: &Path, accelerator: &str) -> Result<(), CoreError> {
    set_setting(data_dir, HOTKEY_RECORDING_KEY, accelerator)
}

/// The `settings` key holding the optional OS-global Quick Capture hotkey
/// accelerator (Phase 5, FR-101). A **third, independent** binding beside the
/// summon and recording ones — it never touches either of their keys. Stored as
/// an opaque accelerator string; absent ⇒ the empty string = **unset** (the
/// shell registers nothing). `keeper-core` never parses it.
const HOTKEY_CAPTURE_KEY: &str = "hotkey.capture";

/// Read the OS-global Quick Capture hotkey accelerator (Phase 5, FR-101).
/// Absent ⇒ the empty string, meaning **unset by default**: capture is a
/// second-long interaction that only earns a global chord once the user asks
/// for one, and a shipped default would be a chord stolen from whatever else
/// the user had bound to it.
pub fn get_capture_hotkey(data_dir: &Path) -> Result<String, CoreError> {
    Ok(get_setting(data_dir, HOTKEY_CAPTURE_KEY)?.unwrap_or_default())
}

/// Write the OS-global Quick Capture hotkey accelerator (Phase 5, FR-101).
/// Persists the opaque accelerator string under `hotkey.capture`; the empty
/// string persists "unset" (the shell's clear path). The shell validates +
/// registers with the OS *before* calling this; core only stores it.
pub fn set_capture_hotkey(data_dir: &Path, accelerator: &str) -> Result<(), CoreError> {
    set_setting(data_dir, HOTKEY_CAPTURE_KEY, accelerator)
}

/// The `settings` key holding the optional OS-global voice hotkey accelerator
/// (Epic 63, Story 63.5, FR-420, AD-174). A **fourth, independent** binding
/// beside summon, recording and capture — it never touches their keys. Stored
/// as an opaque accelerator string; absent ⇒ the empty string = **unset** (the
/// shell registers nothing). `keeper-core` never parses it.
const HOTKEY_VOICE_KEY: &str = "hotkey.voice";

/// Read the OS-global voice hotkey accelerator (Story 63.5). Absent ⇒ the
/// empty string, meaning **unset by default**, for the capture chord's reason:
/// a shipped default would be a chord stolen from whatever else the user had
/// bound to it, and a turn is started by a person, so the chord is theirs to
/// choose.
pub fn get_voice_hotkey(data_dir: &Path) -> Result<String, CoreError> {
    Ok(get_setting(data_dir, HOTKEY_VOICE_KEY)?.unwrap_or_default())
}

/// Write the OS-global voice hotkey accelerator (Story 63.5). Persists the
/// opaque accelerator string under `hotkey.voice`; the empty string persists
/// "unset" (the shell's clear path). The shell validates + registers with the
/// OS *before* calling this; core only stores it.
pub fn set_voice_hotkey(data_dir: &Path, accelerator: &str) -> Result<(), CoreError> {
    set_setting(data_dir, HOTKEY_VOICE_KEY, accelerator)
}

/// The `settings` key holding the optional OS-global shortcut that opens the
/// pinned companion conversation (Story 2.3, C2-REQ-07). Unset by default
/// (empty string); `keeper-core` never parses accelerators.
const HOTKEY_PINNED_KEY: &str = "hotkey.pinned";

/// Read the OS-global pinned-conversation hotkey accelerator (Story 2.3).
/// Absent ⇒ empty string (unset).
pub fn get_pinned_hotkey(data_dir: &Path) -> Result<String, CoreError> {
    Ok(get_setting(data_dir, HOTKEY_PINNED_KEY)?.unwrap_or_default())
}

/// Write the OS-global pinned-conversation hotkey accelerator (Story 2.3).
pub fn set_pinned_hotkey(data_dir: &Path, accelerator: &str) -> Result<(), CoreError> {
    set_setting(data_dir, HOTKEY_PINNED_KEY, accelerator)
}

/// The `settings` key holding this device's pinned companion conversation
/// (Story 2.3, CV/AD-5, C2-REQ-06): JSON of [`crate::vm::PinnedConversationVm`],
/// or empty when nothing is pinned.
const COMPANION_PINNED_KEY: &str = "companion.pinned";

/// Fallback name when a person leaves the pinned conversation's name blank.
pub const DEFAULT_PINNED_LABEL: &str = "Pinned conversation";
/// Most characters allowed in a pinned conversation's display name.
const PINNED_LABEL_MAX: usize = 120;
/// Most characters allowed in a T3 thread id.
const PINNED_THREAD_ID_MAX: usize = 512;
/// Most characters allowed in a T3 environment id.
const PINNED_ENV_ID_MAX: usize = 128;

fn valid_pinned_env_id(id: &str) -> bool {
    !matches!(id, "" | "." | "..")
        && id.len() <= PINNED_ENV_ID_MAX
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn valid_pinned_thread_id(id: &str) -> bool {
    !matches!(id, "" | "." | "..")
        && id.chars().count() <= PINNED_THREAD_ID_MAX
        && !id.chars().any(char::is_control)
}

/// Validate and normalize a pinned conversation before storing it.
pub fn normalize_pinned_conversation(
    label: &str,
    thread_id: &str,
    environment_id: Option<&str>,
) -> Result<crate::vm::PinnedConversationVm, CoreError> {
    let thread_id = thread_id.trim();
    if !valid_pinned_thread_id(thread_id) {
        return Err(CoreError::Internal(
            "That is not a valid conversation id.".to_owned(),
        ));
    }
    let environment_id = match environment_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(env) if valid_pinned_env_id(env) => Some(env.to_owned()),
        Some(_) => {
            return Err(CoreError::Internal(
                "That is not a valid environment id.".to_owned(),
            ));
        }
        None => None,
    };
    let clean_label: String = label
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(PINNED_LABEL_MAX)
        .collect();
    let label = if clean_label.is_empty() {
        DEFAULT_PINNED_LABEL.to_owned()
    } else {
        clean_label
    };
    Ok(crate::vm::PinnedConversationVm {
        label,
        thread_id: thread_id.to_owned(),
        environment_id,
    })
}

/// Percent-decode one URL path segment into UTF-8 text.
fn decode_segment(raw: &str) -> Result<String, CoreError> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(CoreError::Internal(
                    "The thread link has an incomplete percent-escape.".to_owned(),
                ));
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).map_err(|_| {
                CoreError::Internal("The thread link has an invalid percent-escape.".to_owned())
            })?;
            let byte = u8::from_str_radix(hex, 16).map_err(|_| {
                CoreError::Internal("The thread link has an invalid percent-escape.".to_owned())
            })?;
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out)
        .map_err(|_| CoreError::Internal("The thread link is not valid UTF-8.".to_owned()))
}

/// Parse a T3 Code thread link pasted into Settings (Story 2.3, C2-REQ-06,
/// CO/AD-2): extracts `(environment_id, thread_id)` and discards any host,
/// port, origin, query or fragment so keeper always opens it on the local
/// loopback T3 server.
///
/// Accepts:
/// - `http(s)://<host>/linked/<via>/<environment>/<thread>[?...]`
/// - `http(s)://<host>/threads/<environment>/<thread>[?...]`
/// - `http(s)://<host>/<environment>/<thread>[?...]`
/// - `t3code://threads/<environment>/<thread>[?...]` (and `t3code-<variant>://…`)
/// - `t3code://linked/<via>/<environment>/<thread>[?...]`
/// - bare paths `/linked/<via>/<environment>/<thread>`, `/threads/<environment>/<thread>`, `/<environment>/<thread>`
pub fn parse_t3_thread_link(raw: &str) -> Result<(String, String), CoreError> {
    let bad = || {
        CoreError::Internal(
            "That does not look like a T3 thread link. Copy a conversation link from T3 Code \
             (for example http://127.0.0.1:3773/<environment>/<thread> or \
             /linked/<via>/<environment>/<thread>)."
                .to_owned(),
        )
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(bad());
    }
    let segments: Vec<String> = if trimmed.starts_with('/') {
        let path = trimmed.split(['?', '#']).next().unwrap_or(trimmed);
        path.split('/')
            .filter(|s| !s.is_empty())
            .map(decode_segment)
            .collect::<Result<Vec<_>, _>>()?
    } else {
        let parsed = url::Url::parse(trimmed).map_err(|_| bad())?;
        let scheme = parsed.scheme();
        let is_http = matches!(scheme, "http" | "https");
        let is_t3_app = scheme == "t3code"
            || (scheme.starts_with("t3code-")
                && scheme["t3code-".len()..]
                    .chars()
                    .all(|c| c.is_ascii_lowercase()));
        if !is_http && !is_t3_app {
            return Err(bad());
        }
        let mut parts = Vec::new();
        if is_t3_app {
            if let Some(host) = parsed.host_str() {
                parts.push(host.to_owned());
            }
        }
        if let Some(iter) = parsed.path_segments() {
            for seg in iter.filter(|s| !s.is_empty()) {
                parts.push(decode_segment(seg)?);
            }
        }
        parts
    };

    let reserved = [
        "new", "pair", "linked", "threads", "api", "guest", "settings",
    ];
    let (env, thread) = match segments.as_slice() {
        [first, via, env, thread] if first == "linked" => {
            if !valid_pinned_env_id(via) {
                return Err(bad());
            }
            (env.as_str(), thread.as_str())
        }
        [first, env, thread] if first == "threads" => (env.as_str(), thread.as_str()),
        [env, thread] if !reserved.contains(&env.as_str()) => (env.as_str(), thread.as_str()),
        _ => return Err(bad()),
    };
    if !valid_pinned_env_id(env) || !valid_pinned_thread_id(thread) {
        return Err(bad());
    }
    Ok((env.to_owned(), thread.to_owned()))
}

/// Read the device's pinned companion conversation (`companion.pinned`).
/// Absent, empty or corrupt JSON reads as `None`.
pub fn get_pinned_conversation(
    data_dir: &Path,
) -> Result<Option<crate::vm::PinnedConversationVm>, CoreError> {
    let Some(raw) = get_setting(data_dir, COMPANION_PINNED_KEY)? else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let parsed: crate::vm::PinnedConversationVm = match serde_json::from_str(trimmed) {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(%error, "settings: ignoring malformed companion.pinned JSON");
            return Ok(None);
        }
    };
    normalize_pinned_conversation(
        &parsed.label,
        &parsed.thread_id,
        parsed.environment_id.as_deref(),
    )
    .map(Some)
    .or(Ok(None))
}

/// Write the device's pinned companion conversation (`companion.pinned`).
pub fn set_pinned_conversation(
    data_dir: &Path,
    pinned: &crate::vm::PinnedConversationVm,
) -> Result<crate::vm::PinnedConversationVm, CoreError> {
    let normalized = normalize_pinned_conversation(
        &pinned.label,
        &pinned.thread_id,
        pinned.environment_id.as_deref(),
    )?;
    let encoded = serde_json::to_string(&normalized).map_err(|error| {
        CoreError::Internal(format!("could not encode pinned conversation: {error}"))
    })?;
    set_setting(data_dir, COMPANION_PINNED_KEY, &encoded)?;
    Ok(normalized)
}

/// Clear the device's pinned companion conversation (`companion.pinned`).
pub fn clear_pinned_conversation(data_dir: &Path) -> Result<(), CoreError> {
    set_setting(data_dir, COMPANION_PINNED_KEY, "")
}

/// The `settings` key holding the id of the vault the notes surface is currently
/// showing (Phase 5, FR-95). Every notes-flagged profile is resident at once, so
/// this is a *selection*, not a mount point: switching vaults is a filter change
/// in Rust and performs no filesystem work at all.
const NOTES_ACTIVE_VAULT_KEY: &str = "notes.active_vault";

/// Read the active vault id (Phase 5, FR-95). `None` when nothing has been
/// selected yet, or when the stored value is blank — the shell then picks a
/// default rather than showing an empty surface for a vault that is not there.
/// A stale id for a profile that has since been unflagged also resolves to
/// nothing on lookup, which is why this is not validated on read.
pub fn get_active_vault(data_dir: &Path) -> Result<Option<String>, CoreError> {
    Ok(get_setting(data_dir, NOTES_ACTIVE_VAULT_KEY)?.filter(|value| !value.trim().is_empty()))
}

/// Write the active vault id (Phase 5, FR-95). Stored in the `settings` k/v table
/// under `notes.active_vault`; the empty string persists "no selection".
pub fn set_active_vault(data_dir: &Path, vault_id: &str) -> Result<(), CoreError> {
    set_setting(data_dir, NOTES_ACTIVE_VAULT_KEY, vault_id)
}

const TASKS_LEDGER_VAULT_KEY: &str = "tasks.ledger_vault";

/// The machine's chosen ledger profile; an empty value lets the engine decide.
pub fn get_ledger_vault(data_dir: &Path) -> Result<Option<String>, CoreError> {
    Ok(get_setting(data_dir, TASKS_LEDGER_VAULT_KEY)?.filter(|value| !value.trim().is_empty()))
}

pub fn set_ledger_vault(data_dir: &Path, profile_id: &str) -> Result<(), CoreError> {
    set_setting(data_dir, TASKS_LEDGER_VAULT_KEY, profile_id)
}

const NOTES_SERVICE_FILE_NAMES_KEY: &str = "notes.service_file_names";
const NOTES_HIDE_SERVICE_FILES_KEY: &str = "notes.hide_service_files";
const NOTES_EMBEDDING_MODEL_KEY: &str = "notes.embedding_model";

fn normalized_service_file_names(names: &[String]) -> Vec<String> {
    let mut result = Vec::new();
    for name in names {
        let name = name.trim();
        if name.is_empty() || name.contains(['/', '\\']) {
            continue;
        }
        let name = name.to_lowercase();
        if !result.contains(&name) {
            result.push(name);
        }
    }
    result
}

/// Service-file basenames (AD-267). Absent or corrupt ⇒ the documented defaults;
/// an explicitly empty array remains empty, so hiding can match nothing.
pub fn get_service_file_names(data_dir: &Path) -> Result<Vec<String>, CoreError> {
    if let Some(raw) = get_setting(data_dir, NOTES_SERVICE_FILE_NAMES_KEY)? {
        match serde_json::from_str::<Vec<String>>(&raw) {
            Ok(names) => return Ok(normalized_service_file_names(&names)),
            Err(error) => {
                tracing::warn!(%error, "service-file names are malformed; using defaults")
            }
        }
    }
    Ok(keeper_notes::service_files::DEFAULT_SERVICE_FILE_NAMES
        .iter()
        .map(|name| (*name).to_owned())
        .collect())
}

/// Store names, not paths: trim, lowercase and keep each basename once.
pub fn set_service_file_names(data_dir: &Path, names: &[String]) -> Result<(), CoreError> {
    let raw = serde_json::to_string(&normalized_service_file_names(names))
        .map_err(|error| CoreError::Internal(error.to_string()))?;
    set_setting(data_dir, NOTES_SERVICE_FILE_NAMES_KEY, &raw)
}

/// The last visibility choice, initially hiding service files.
pub fn get_hide_service_files(data_dir: &Path) -> Result<bool, CoreError> {
    Ok(get_setting(data_dir, NOTES_HIDE_SERVICE_FILES_KEY)?.as_deref() != Some("0"))
}

pub fn set_hide_service_files(data_dir: &Path, hidden: bool) -> Result<(), CoreError> {
    set_setting(
        data_dir,
        NOTES_HIDE_SERVICE_FILES_KEY,
        if hidden { "1" } else { "0" },
    )
}

/// Private notes are withheld until the person explicitly includes them.
pub fn get_include_private(data_dir: &Path) -> Result<bool, CoreError> {
    Ok(get_setting(data_dir, "notes.include_private")?.as_deref() == Some("1"))
}

pub fn set_include_private(data_dir: &Path, include: bool) -> Result<(), CoreError> {
    set_setting(
        data_dir,
        "notes.include_private",
        if include { "1" } else { "0" },
    )
}

/// A configured provider's model, never a model downloaded by keeper (AD-264).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EmbeddingModel {
    pub provider: String,
    pub model: String,
}

/// Blank or corrupt means words only; the provider is resolved by the caller.
pub fn get_embedding_model(data_dir: &Path) -> Result<Option<EmbeddingModel>, CoreError> {
    let Some(raw) =
        get_setting(data_dir, NOTES_EMBEDDING_MODEL_KEY)?.filter(|raw| !raw.trim().is_empty())
    else {
        return Ok(None);
    };
    match serde_json::from_str::<EmbeddingModel>(&raw) {
        Ok(model) => Ok(Some(model).filter(valid_embedding_model)),
        Err(error) => {
            tracing::warn!(%error, "embedding model is malformed; using words only");
            Ok(None)
        }
    }
}

pub fn set_embedding_model(
    data_dir: &Path,
    model: Option<EmbeddingModel>,
) -> Result<(), CoreError> {
    let raw = match model.filter(valid_embedding_model) {
        Some(model) => {
            serde_json::to_string(&model).map_err(|error| CoreError::Internal(error.to_string()))?
        }
        None => String::new(),
    };
    set_setting(data_dir, NOTES_EMBEDDING_MODEL_KEY, &raw)
}

fn valid_embedding_model(model: &EmbeddingModel) -> bool {
    !model.provider.trim().is_empty() && !model.model.trim().is_empty()
}

/// The `settings` key prefix recording which note one quick-capture window is
/// holding (Phase 5, FR-101; Story 45.14): `notes.capture_draft.<key>`.
///
/// This replaced `notes.capture_buffer`, and the replacement is the whole of
/// Story 45.14 in one line. The old key held the panel's unsent **text**,
/// because the panel was a textarea and the note did not exist until Escape.
/// Quick capture now mounts the note editor (AD-93), so the durable thing is
/// the note file itself — strictly more durable than a debounced settings row,
/// and the only place a tag or an attachment can be written, neither of which
/// can be applied to a String.
///
/// **Keyed, not global.** One slot for "the capture buffer" is an assumption
/// that exactly one capture window exists; two windows sharing it would clobber
/// each other. Story 45.15 opens several, so the key is a parameter from the
/// first commit rather than a retrofit.
const NOTES_CAPTURE_DRAFT_PREFIX: &str = "notes.capture_draft.";

/// The note a capture window is holding, and the body it was created with.
///
/// `pristine` exists so "has anybody written in this note?" is answered by
/// comparing bytes to what creation produced, rather than by trusting the
/// window to say so or by testing the body for emptiness — a capture template
/// (Story 45.16) makes a brand-new draft non-empty, so emptiness would tear off
/// a fresh page on every dismissal and litter the vault with untouched notes.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureDraft {
    /// The note's stable id, not its path: a draft the user renames by typing a
    /// first line must stay the same draft.
    pub note_id: String,
    /// The body `create_note` wrote — a template's scaffold, or the empty string.
    pub pristine: String,
}

impl CaptureDraft {
    /// Whether nobody has written in this draft since creation.
    ///
    /// The question a capture window asks when a thought is finished: an
    /// untouched page is handed back for the next summon, a written-on one is
    /// torn off and the next summon gets a fresh note. Getting it wrong in
    /// either direction is visible — reuse a written note and the next thought
    /// lands on top of the last one; tear off an untouched one and every idle
    /// press of the hotkey leaves an empty file in the vault.
    ///
    /// Compared with the surrounding whitespace trimmed off both sides,
    /// because the round trip through the editor and `notes_save` is entitled
    /// to settle a trailing newline that nobody typed — and a draft that
    /// differs from its scaffold by one `\n` is not a thought anybody had.
    /// Interior whitespace is never touched: two blank lines a person put
    /// between two paragraphs are writing.
    pub fn is_untouched(&self, body: &str) -> bool {
        self.pristine.trim() == body.trim()
    }
}

/// The `settings` key for one capture window's draft pointer.
fn capture_draft_key(key: &str) -> String {
    format!("{NOTES_CAPTURE_DRAFT_PREFIX}{key}")
}

/// Read which note a capture window is holding (Story 45.14).
///
/// Three ways to get `None`, and they are deliberately one answer to the
/// caller — a window opening for the first time, a window whose page was torn
/// off, and a pointer keeper cannot read all mean "make a fresh page", and a
/// capture that refused because a settings row rotted would lose the thought it
/// exists to catch.
///
/// They are **not** one answer to the log. A cleared pointer is the ordinary
/// end of every capture, so it returns silently; only genuinely unreadable
/// content warns. Writing the clear as something the reader then calls
/// malformed would put a warning in the log every time somebody filed a note,
/// which is how a real warning becomes invisible.
pub fn get_capture_draft(data_dir: &Path, key: &str) -> Result<Option<CaptureDraft>, CoreError> {
    let Some(raw) = get_setting(data_dir, &capture_draft_key(key))? else {
        return Ok(None);
    };
    if raw.trim().is_empty() {
        return Ok(None);
    }
    match serde_json::from_str::<CaptureDraft>(&raw) {
        Ok(draft) if !draft.note_id.trim().is_empty() => Ok(Some(draft)),
        Ok(_) => Ok(None),
        Err(error) => {
            tracing::warn!(
                %error,
                %key,
                "notes: capture draft pointer is malformed; the next capture gets a fresh note"
            );
            Ok(None)
        }
    }
}

/// Write, or clear with `None`, which note a capture window is holding
/// (Story 45.14). Clearing is how a finished thought is torn off the pad.
///
/// The empty string is the cleared value, matching [`set_active_vault`] and
/// [`set_capture_hotkey`], and [`get_capture_draft`] reads it back silently.
/// The pair has to agree: any other spelling of "cleared" would be read as
/// corruption and warn on every capture.
pub fn set_capture_draft(
    data_dir: &Path,
    key: &str,
    draft: Option<&CaptureDraft>,
) -> Result<(), CoreError> {
    let value = match draft {
        Some(draft) => serde_json::to_string(draft).map_err(|error| {
            CoreError::Internal(format!(
                "could not serialise the capture draft pointer: {error}"
            ))
        })?,
        None => String::new(),
    };
    set_setting(data_dir, &capture_draft_key(key), &value)
}

/// The `settings` key prefix listing the notes keeper created in one drive that
/// nobody has written in yet, as far as this device knows (AD-304):
/// `notes.pristine.<vault_id>`.
///
/// **One row per drive holding a list**, not a row per note: the settings table
/// cannot enumerate a prefix, so the next start could not find per-note rows a
/// crash left behind, and every note ever created would leave a cleared row.
const NOTES_PRISTINE_PREFIX: &str = "notes.pristine.";

/// A new note nobody has written in yet, and what creation wrote into it.
///
/// The whole file is kept, read back from disk, rather than recomposed: a
/// template's `{{now}}` makes creation's bytes unrepeatable.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PristineNote {
    /// The note's stable id: a rename keeps it.
    pub note_id: String,
    /// The vault-relative path creation wrote.
    pub path: String,
    /// The whole file creation wrote, frontmatter included.
    pub document: String,
}

impl PristineNote {
    /// Whether `on_disk`, read at `path`, is still what creation wrote.
    ///
    /// `false` when the path moved (a rename is somebody's act), when the
    /// frontmatter block differs once `updated` is taken out of both — a tag, a
    /// pin, a property, or a DIFFERENT note that reused the freed filename and
    /// so carries another `id` — or when the body differs beyond surrounding
    /// whitespace ([`CaptureDraft::is_untouched`]'s rule: a save may settle a
    /// trailing newline nobody typed). `updated` is the one field every save
    /// restamps, so a note typed in and typed back to nothing still counts as
    /// nothing written.
    pub fn is_untouched(&self, path: &str, on_disk: &str) -> bool {
        use keeper_notes::frontmatter::Frontmatter;

        if path != self.path {
            return false;
        }
        let was = Frontmatter::remove_in(&self.document, "updated");
        let now = Frontmatter::remove_in(on_disk, "updated");
        let (_, was_at) = Frontmatter::parse(&was);
        let (_, now_at) = Frontmatter::parse(&now);
        was[..was_at] == now[..now_at] && was[was_at..].trim() == now[now_at..].trim()
    }
}

/// The `settings` key for one drive's pristine notes.
fn pristine_notes_key(vault_id: &str) -> String {
    format!("{NOTES_PRISTINE_PREFIX}{vault_id}")
}

/// Read the pristine notes recorded for one drive (AD-304).
///
/// Absent, cleared and unreadable all read as an empty list: the worst a lost
/// row costs is an empty note that stays. Only unreadable content warns, as
/// [`get_capture_draft`] does, because the cleared value is the ordinary state.
pub fn get_pristine_notes(data_dir: &Path, vault_id: &str) -> Result<Vec<PristineNote>, CoreError> {
    let Some(raw) = get_setting(data_dir, &pristine_notes_key(vault_id))? else {
        return Ok(Vec::new());
    };
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    match serde_json::from_str::<Vec<PristineNote>>(&raw) {
        Ok(notes) => Ok(notes),
        Err(error) => {
            tracing::warn!(
                %error,
                %vault_id,
                "notes: the list of untouched new notes is malformed; they will be kept"
            );
            Ok(Vec::new())
        }
    }
}

/// Write one drive's pristine notes; an empty slice writes the cleared value
/// `""`, which [`get_pristine_notes`] reads back silently.
pub fn set_pristine_notes(
    data_dir: &Path,
    vault_id: &str,
    notes: &[PristineNote],
) -> Result<(), CoreError> {
    let value = if notes.is_empty() {
        String::new()
    } else {
        serde_json::to_string(notes).map_err(|error| {
            CoreError::Internal(format!(
                "could not serialise the untouched new notes: {error}"
            ))
        })?
    };
    set_setting(data_dir, &pristine_notes_key(vault_id), &value)
}

/// The `settings` key prefix for one capture window's remembered placement
/// (Story 45.15, FR-192).
///
/// Keyed by the same capture key as the draft pointer above, and for the same
/// reason: what a person moved is *this note's window*, not "the third window
/// that happened to open". A key derived from the target survives a restart,
/// an OS window-id change and a reordering; a label or an index survives none
/// of them.
const NOTES_CAPTURE_PLACEMENT_PREFIX: &str = "notes.capture_placement.";

/// The `settings` key for one capture window's placement.
fn capture_placement_key(key: &str) -> String {
    format!("{NOTES_CAPTURE_PLACEMENT_PREFIX}{key}")
}

/// Read where a capture window sits and who decides (Story 45.15, FR-192).
///
/// Absent or unreadable ⇒ [`Placement::default`], which is keeper's own
/// placement — exactly what every capture window did before this story. A
/// person who has never touched the lock must not be able to tell this feature
/// was added, so "no row" and "the default" are deliberately the same picture.
///
/// Never an error for a bad value: [`Placement::decode`] is total. A settings
/// row a future build wrote in a spelling this one does not know costs the user
/// their remembered position for one session and never their window.
pub fn get_capture_placement(data_dir: &Path, key: &str) -> Result<Placement, CoreError> {
    Ok(get_setting(data_dir, &capture_placement_key(key))?
        .map_or_else(Placement::default, |raw| Placement::decode(&raw)))
}

/// Write where a capture window sits (Story 45.15, FR-192).
///
/// Called when a window is dismissed rather than on every `Moved` event: a drag
/// emits one event per compositor frame, and a settings write per frame would
/// put a sqlite transaction on the path of a gesture. The cost of the choice is
/// stated where it lands — a position moved and then lost to `kill -9` is not
/// remembered — and that is the right trade for a window whose default
/// placement is already good.
pub fn set_capture_placement(
    data_dir: &Path,
    key: &str,
    placement: &Placement,
) -> Result<(), CoreError> {
    set_setting(data_dir, &capture_placement_key(key), &placement.encode())
}

/// Build the `settings` key that records the revision of one note this device has
/// acknowledged (Phase 5, FR-113): `notes.read.<note_id>`.
///
/// Keyed by the note's stable id rather than its path, so acknowledging a note
/// and then renaming it does not resurrect the unread dot. It lives in the
/// existing k/v table rather than a new one because an acknowledgement is a
/// device-local opinion — it must never sync, and the `settings` table is
/// already the place keeper keeps opinions the other machine does not share.
fn notes_read_mark_key(note_id: &str) -> String {
    format!("notes.read.{note_id}")
}

/// Read the revision of `note_id` this device has acknowledged (Phase 5, FR-113).
/// `None` means never acknowledged, which is what makes a note that arrives from
/// an agent or another device unread on first sight.
pub fn notes_read_mark_get(data_dir: &Path, note_id: &str) -> Result<Option<String>, CoreError> {
    Ok(get_setting(data_dir, &notes_read_mark_key(note_id))?.filter(|rev| !rev.trim().is_empty()))
}

/// Record `rev` as the acknowledged revision of `note_id` (Phase 5, FR-113).
///
/// The caller passes the head revision the unread state was computed against, not
/// "now": acknowledging anything else would clear the dot for bytes the user has
/// not seen, and silently swallow the next agent edit that lands in the gap.
pub fn notes_read_mark_set(data_dir: &Path, note_id: &str, rev: &str) -> Result<(), CoreError> {
    set_setting(data_dir, &notes_read_mark_key(note_id), rev)
}

/// Remove a settings row. Idempotent: an absent key is not an error. The
/// observer hears it exactly as it hears [`set_setting`].
pub fn delete_setting(data_dir: &Path, key: &str) -> Result<(), CoreError> {
    let conn = open(data_dir)?;
    conn.execute(
        "DELETE FROM settings WHERE key = ?1",
        rusqlite::params![key],
    )
    .map_err(|e| CoreError::Internal(format!("could not delete setting: {e}")))?;
    notify_observer(key);
    Ok(())
}

/// The stored credential-source value: `account:<account id>` (Epic 82,
/// AD-315). The id ties the opt-in to the account it was made for, so a later,
/// different account never answers for a drive or provider set up under the
/// first. Absence means the keychain, so a drive or provider that never opted
/// in reads exactly as it did before the account existed.
pub fn credential_source_value(account_id: &str) -> String {
    format!("account:{account_id}")
}

/// The row to write for a requested credential source: `None` or `"keychain"`
/// ⇒ `None` (the row is deleted), `"account"` ⇒ the value bound to
/// `account_id`, and — for a drive only — `"forge:<source id>"` stored
/// verbatim (a repository source's own connection, Epic 86; it needs no
/// account). Anything else — or `"account"` with no account — is refused
/// rather than stored as a third state.
fn credential_source_row(
    source: Option<&str>,
    account_id: Option<&str>,
    forge_allowed: bool,
) -> Result<Option<String>, CoreError> {
    match (source, account_id) {
        (None | Some("keychain"), _) => Ok(None),
        (Some("account"), Some(id)) if !id.is_empty() => Ok(Some(credential_source_value(id))),
        (Some("account"), _) => Err(CoreError::Internal(
            "no account is set up to use as a credential".to_owned(),
        )),
        (Some(forge), _)
            if forge_allowed && crate::forges::forge_credential_id(forge).is_some() =>
        {
            Ok(Some(forge.to_owned()))
        }
        (Some(other), _) => Err(CoreError::Internal(format!(
            "unknown credential source {other:?}; expected \"keychain\", \"account\"{}",
            if forge_allowed {
                " or \"forge:<source id>\""
            } else {
                ""
            }
        ))),
    }
}

/// `Some("account")` when a stored row is bound to `account_id`.
fn bound_to(row: Option<&str>, account_id: &str) -> Option<String> {
    (row == Some(credential_source_value(account_id).as_str()))
        .then(|| ACCOUNT_CREDENTIAL_SOURCE.to_owned())
}

const SYNC_CREDENTIAL_SOURCE_PREFIX: &str = "sync.credential_source.";
const BOTS_CREDENTIAL_SOURCE_PREFIX: &str = "bots.provider_credential_source.";

/// `sync.credential_source.<profile_id>`: where a drive's git credential comes
/// from (Epic 82, AD-315).
fn sync_credential_source_key(profile_id: &str) -> String {
    format!("{SYNC_CREDENTIAL_SOURCE_PREFIX}{profile_id}")
}

/// `bots.provider_credential_source.<provider_id>`: where a provider's
/// bearer token comes from (Epic 82, AD-315).
fn bots_provider_credential_source_key(provider_id: &str) -> String {
    format!("{BOTS_CREDENTIAL_SOURCE_PREFIX}{provider_id}")
}

/// Where drive `profile_id`'s git credential comes from: the configured
/// account's access token (`Some("account")`), a repository source's
/// connection (`Some("forge:<id>")`, with or without an account), or its own
/// keychain item (`None`). `account_id` is the configured account: a row
/// bound to any other account reads as the keychain.
pub fn get_sync_credential_source(
    data_dir: &Path,
    profile_id: &str,
    account_id: Option<&str>,
) -> Result<Option<String>, CoreError> {
    let row = get_setting(data_dir, &sync_credential_source_key(profile_id))?;
    if let Some(forge) = row
        .as_deref()
        .filter(|row| crate::forges::forge_credential_id(row).is_some())
    {
        return Ok(Some(forge.to_owned()));
    }
    Ok(account_id.and_then(|account_id| bound_to(row.as_deref(), account_id)))
}

/// The credential source of every drive on the configured account, as
/// [`get_sync_credential_source`] answers it.
pub const ACCOUNT_CREDENTIAL_SOURCE: &str = "account";

/// Whether drive `profile_id` takes its git credential from `recovered` —
/// [`ACCOUNT_CREDENTIAL_SOURCE`] after a person signed in to the account, or
/// a repository source's `forge:<id>` after they reconnected it (Story 102.2,
/// R503).
///
/// The scope of the re-arm a recovered credential triggers: only these
/// drives' stopped work runs again. A drive on another source, or on its own
/// keychain token, is untouched — that credential has not come back, and
/// re-arming its work would only spend its few automatic retries. A setting
/// that cannot be read answers `false`: the drive's own next accepted round
/// trip re-arms it instead.
pub fn uses_sync_credential_source(
    data_dir: &Path,
    profile_id: &str,
    account_id: Option<&str>,
    recovered: &str,
) -> bool {
    get_sync_credential_source(data_dir, profile_id, account_id)
        .ok()
        .flatten()
        .is_some_and(|source| source == recovered)
}

/// Opt drive `profile_id` into the account credential (`Some("account")`,
/// bound to `account_id`), a repository source (`Some("forge:<id>")`), or
/// back to its own keychain item (`None` / `Some("keychain")`).
pub fn set_sync_credential_source(
    data_dir: &Path,
    profile_id: &str,
    source: Option<&str>,
    account_id: Option<&str>,
) -> Result<(), CoreError> {
    match credential_source_row(source, account_id, true)? {
        Some(value) => set_setting(data_dir, &sync_credential_source_key(profile_id), &value),
        None => delete_setting(data_dir, &sync_credential_source_key(profile_id)),
    }
}

/// Whether provider `provider_id` sends the configured account's access
/// token (`Some("account")`) or its own keychain item (`None`), by the same
/// rule as [`get_sync_credential_source`].
pub fn get_bots_provider_credential_source(
    data_dir: &Path,
    provider_id: &str,
    account_id: Option<&str>,
) -> Result<Option<String>, CoreError> {
    let Some(account_id) = account_id else {
        return Ok(None);
    };
    Ok(bound_to(
        get_setting(data_dir, &bots_provider_credential_source_key(provider_id))?.as_deref(),
        account_id,
    ))
}

/// Opt provider `provider_id` into or out of the account credential.
pub fn set_bots_provider_credential_source(
    data_dir: &Path,
    provider_id: &str,
    source: Option<&str>,
    account_id: Option<&str>,
) -> Result<(), CoreError> {
    match credential_source_row(source, account_id, false)? {
        Some(value) => set_setting(
            data_dir,
            &bots_provider_credential_source_key(provider_id),
            &value,
        ),
        None => delete_setting(data_dir, &bots_provider_credential_source_key(provider_id)),
    }
}

/// Delete every drive and provider credential-source row bound to
/// `account_id` — on forget, and when another account replaces it — so those
/// drives and providers fall back to their own keychain items.
pub fn clear_credential_sources(data_dir: &Path, account_id: &str) -> Result<(), CoreError> {
    let conn = open(data_dir)?;
    conn.execute(
        "DELETE FROM settings WHERE value = ?1 \
         AND (substr(key, 1, length(?2)) = ?2 OR substr(key, 1, length(?3)) = ?3)",
        rusqlite::params![
            credential_source_value(account_id),
            SYNC_CREDENTIAL_SOURCE_PREFIX,
            BOTS_CREDENTIAL_SOURCE_PREFIX
        ],
    )
    .map_err(|e| CoreError::Internal(format!("could not clear credential sources: {e}")))?;
    Ok(())
}

/// When account `account_id`'s config repository last synced, ms since the
/// Unix epoch (Epic 82). What "Offline — using settings from 14:02" reads.
fn account_last_synced_ms_key(account_id: &str) -> String {
    format!("account.{account_id}.last_synced_ms")
}

/// Read the last successful config-repository sync. Absent or unparsable ⇒ `None`.
pub fn get_account_last_synced_ms(
    data_dir: &Path,
    account_id: &str,
) -> Result<Option<i64>, CoreError> {
    Ok(
        get_setting(data_dir, &account_last_synced_ms_key(account_id))?
            .and_then(|raw| raw.parse().ok()),
    )
}

/// Record a successful config-repository sync at `ms`.
pub fn set_account_last_synced_ms(
    data_dir: &Path,
    account_id: &str,
    ms: i64,
) -> Result<(), CoreError> {
    set_setting(
        data_dir,
        &account_last_synced_ms_key(account_id),
        &ms.to_string(),
    )
}

/// This install's device slug in account `account_id`'s config repository
/// (Epic 82, AD-314) — persisted because on iOS it carries a random suffix
/// that must not change.
fn account_device_slug_key(account_id: &str) -> String {
    format!("account.{account_id}.device_slug")
}

/// Read this install's device slug. Absent or blank ⇒ `None`.
pub fn get_account_device_slug(
    data_dir: &Path,
    account_id: &str,
) -> Result<Option<String>, CoreError> {
    Ok(get_setting(data_dir, &account_device_slug_key(account_id))?
        .filter(|slug| !slug.trim().is_empty()))
}

/// Record this install's device slug.
pub fn set_account_device_slug(
    data_dir: &Path,
    account_id: &str,
    slug: &str,
) -> Result<(), CoreError> {
    set_setting(data_dir, &account_device_slug_key(account_id), slug)
}

/// Which synced file a settings base is for, as its key segment.
fn settings_base_segment(file: crate::org_account::settings_sync::SyncedFile) -> &'static str {
    match file {
        crate::org_account::settings_sync::SyncedFile::Shared => "shared",
        crate::org_account::settings_sync::SyncedFile::Device => "device",
    }
}

/// `account.<id>.settings_base.{shared,device}`: the synced file's values as
/// this device last agreed them with the repository (Epic 84, AD-320) — what
/// tells a local change from a remote one on the next sync.
fn account_settings_base_key(
    account_id: &str,
    file: crate::org_account::settings_sync::SyncedFile,
) -> String {
    let segment = settings_base_segment(file);
    format!("account.{account_id}.settings_base.{segment}")
}

/// Read the base of one synced file. Absent ⇒ `None`, "never synced"; a row
/// that no longer parses is treated the same way (and logged), which makes the
/// next sync a first sync that pulls rather than one that deletes.
pub fn get_account_settings_base(
    data_dir: &Path,
    account_id: &str,
    file: crate::org_account::settings_sync::SyncedFile,
) -> Result<Option<crate::org_account::settings_sync::Values>, CoreError> {
    let Some(raw) = get_setting(data_dir, &account_settings_base_key(account_id, file))? else {
        return Ok(None);
    };
    let base = crate::org_account::settings_sync::Values::from_base_json(&raw);
    if base.is_none() {
        tracing::warn!("a stored settings base is malformed; the next sync starts over");
    }
    Ok(base)
}

/// Record the base of one synced file.
pub fn set_account_settings_base(
    data_dir: &Path,
    account_id: &str,
    file: crate::org_account::settings_sync::SyncedFile,
    base: &crate::org_account::settings_sync::Values,
) -> Result<(), CoreError> {
    set_setting(
        data_dir,
        &account_settings_base_key(account_id, file),
        &base.to_base_json(),
    )
}

/// The three offer manifests a base is kept for.
const MANIFESTS: [&str; 3] = ["drives", "bots", "matrix"];

/// `account.<id>.manifest_base.<which>`: this device's own list for one offer
/// manifest as it last pushed it (Epic 84) — what tells a record this device
/// changed from one it merely describes differently.
fn account_manifest_base_key(account_id: &str, which: &str) -> String {
    format!("account.{account_id}.manifest_base.{which}")
}

fn known_manifest(which: &str) -> Result<(), CoreError> {
    if MANIFESTS.contains(&which) {
        Ok(())
    } else {
        Err(CoreError::Internal(format!(
            "{which:?} is not an offer manifest; expected drives, bots or matrix"
        )))
    }
}

/// Read the base of one offer manifest (`"drives"`, `"bots"` or `"matrix"`)
/// as the JSON the shell stored. Absent ⇒ `None`, "never pushed".
pub fn get_account_manifest_base(
    data_dir: &Path,
    account_id: &str,
    which: &str,
) -> Result<Option<String>, CoreError> {
    known_manifest(which)?;
    get_setting(data_dir, &account_manifest_base_key(account_id, which))
}

/// Record the base of one offer manifest.
pub fn set_account_manifest_base(
    data_dir: &Path,
    account_id: &str,
    which: &str,
    json: &str,
) -> Result<(), CoreError> {
    known_manifest(which)?;
    set_setting(
        data_dir,
        &account_manifest_base_key(account_id, which),
        json,
    )
}

/// `account.<id>.restored`: `1` once this install's first sync ran the
/// restore from `device.<me>.toml` (Epic 85, AD-329). From then on this
/// device's own state is the truth, so it never restores again.
fn account_restored_key(account_id: &str) -> String {
    format!("account.{account_id}.restored")
}

/// Whether this install already restored itself from the account.
pub fn get_account_restored(data_dir: &Path, account_id: &str) -> Result<bool, CoreError> {
    Ok(get_setting(data_dir, &account_restored_key(account_id))?.as_deref() == Some("1"))
}

/// Record that this install restored itself from the account.
pub fn set_account_restored(data_dir: &Path, account_id: &str) -> Result<(), CoreError> {
    set_setting(data_dir, &account_restored_key(account_id), "1")
}

/// `account.<id>.restore_pending`: what a restore could not create yet — a
/// drive whose folder's parent is missing (an unmounted volume) — as JSON, retried on every later sync.
fn account_restore_pending_key(account_id: &str) -> String {
    format!("account.{account_id}.restore_pending")
}

/// What is still waiting to be restored; empty when nothing is. A row that
/// no longer parses is an error rather than an empty answer, because an
/// empty answer would be written back and lose what was waiting.
pub fn get_account_restore_pending(
    data_dir: &Path,
    account_id: &str,
) -> Result<crate::org_account::device_state::RestorePending, CoreError> {
    let Some(raw) = get_setting(data_dir, &account_restore_pending_key(account_id))? else {
        return Ok(crate::org_account::device_state::RestorePending::default());
    };
    serde_json::from_str(&raw).map_err(|e| {
        CoreError::Internal(format!("what is waiting to be restored is unreadable: {e}"))
    })
}

/// Record what is still waiting to be restored; nothing removes the row.
pub fn set_account_restore_pending(
    data_dir: &Path,
    account_id: &str,
    pending: &crate::org_account::device_state::RestorePending,
) -> Result<(), CoreError> {
    if pending.is_empty() {
        return delete_setting(data_dir, &account_restore_pending_key(account_id));
    }
    let json = serde_json::to_string(pending)
        .map_err(|e| CoreError::Internal(format!("could not record what is waiting: {e}")))?;
    set_setting(data_dir, &account_restore_pending_key(account_id), &json)
}

/// `account.<id>.restore_matrix_started`: `1` once a restore started the one
/// single-sign-on Matrix sign-in it may start on this install.
fn account_restore_matrix_started_key(account_id: &str) -> String {
    format!("account.{account_id}.restore_matrix_started")
}

/// Whether a restore already started its Matrix sign-in on this install.
pub fn get_account_restore_matrix_started(
    data_dir: &Path,
    account_id: &str,
) -> Result<bool, CoreError> {
    Ok(
        get_setting(data_dir, &account_restore_matrix_started_key(account_id))?.as_deref()
            == Some("1"),
    )
}

/// Record that a restore started its Matrix sign-in on this install.
pub fn set_account_restore_matrix_started(
    data_dir: &Path,
    account_id: &str,
) -> Result<(), CoreError> {
    set_setting(
        data_dir,
        &account_restore_matrix_started_key(account_id),
        "1",
    )
}

/// Forget what this install recorded about account `account_id` — its device
/// slug, last sync, settings bases, manifest bases and restore progress — so
/// setting it (or another account) up again starts clean rather than claiming
/// a registration that is gone. `account.<id>.restored` stays: this install
/// already came back once, and signing in again must not recreate what the
/// person removed meanwhile.
pub fn forget_account_state(data_dir: &Path, account_id: &str) -> Result<(), CoreError> {
    use crate::org_account::settings_sync::SyncedFile;
    delete_setting(data_dir, &account_last_synced_ms_key(account_id))?;
    delete_setting(data_dir, &account_device_slug_key(account_id))?;
    for file in [SyncedFile::Shared, SyncedFile::Device] {
        delete_setting(data_dir, &account_settings_base_key(account_id, file))?;
    }
    for which in MANIFESTS {
        delete_setting(data_dir, &account_manifest_base_key(account_id, which))?;
    }
    delete_setting(data_dir, &account_restore_pending_key(account_id))?;
    delete_setting(data_dir, &account_restore_matrix_started_key(account_id))?;
    Ok(())
}

/// The `settings` key holding the Undo-Send window in whole seconds (Story 8.3).
/// Stored as a decimal string; absent / unparsable ⇒ the default of 2 s.
const UNDO_SEND_WINDOW_KEY: &str = "undo_send.window";

/// The default Undo-Send window in seconds when the setting is absent or
/// unparsable: long enough to catch a slip, short enough not to read as a
/// delay (Story 101.3, R418; it was 10 s).
pub const UNDO_SEND_WINDOW_DEFAULT: u16 = 2;

/// The maximum Undo-Send window in seconds; values are clamped to `0..=60`.
pub const UNDO_SEND_WINDOW_MAX: u16 = 60;

/// Read the Undo-Send window in seconds (Story 8.3). Absent / unparsable ⇒ the
/// default of 2 s; a stored value is clamped to `0..=60` defensively. Stored in the
/// `settings` k/v table under `undo_send.window`.
pub fn get_undo_send_window(data_dir: &Path) -> Result<u16, CoreError> {
    let raw = get_setting(data_dir, UNDO_SEND_WINDOW_KEY)?;
    Ok(window_of(raw.as_deref(), UNDO_SEND_WINDOW_DEFAULT))
}

/// Write the Undo-Send window in seconds (Story 8.3), clamping to `0..=60` before
/// persisting. Persists a decimal string into the `settings` k/v table under
/// `undo_send.window`.
pub fn set_undo_send_window(data_dir: &Path, secs: u16) -> Result<(), CoreError> {
    let clamped = secs.min(UNDO_SEND_WINDOW_MAX);
    set_setting(data_dir, UNDO_SEND_WINDOW_KEY, &clamped.to_string())
}

/// The `settings` key holding the Undo-Send window of agent rooms in whole
/// seconds (Story 101.3, R418): a message to an agent is a turn it starts on,
/// so by default it leaves at once.
const UNDO_SEND_AGENT_WINDOW_KEY: &str = "undo_send.agent_window";

/// The default Undo-Send window of agent rooms in seconds: none.
pub const UNDO_SEND_AGENT_WINDOW_DEFAULT: u16 = 0;

/// Read the agent rooms' Undo-Send window in seconds (Story 101.3). Absent /
/// unparsable ⇒ 0; a stored value is clamped to `0..=60`, as the chats' is.
pub fn get_undo_send_agent_window(data_dir: &Path) -> Result<u16, CoreError> {
    let raw = get_setting(data_dir, UNDO_SEND_AGENT_WINDOW_KEY)?;
    Ok(window_of(raw.as_deref(), UNDO_SEND_AGENT_WINDOW_DEFAULT))
}

/// Write the agent rooms' Undo-Send window in seconds (Story 101.3), clamped
/// to `0..=60` before persisting.
pub fn set_undo_send_agent_window(data_dir: &Path, secs: u16) -> Result<(), CoreError> {
    let clamped = secs.min(UNDO_SEND_WINDOW_MAX);
    set_setting(data_dir, UNDO_SEND_AGENT_WINDOW_KEY, &clamped.to_string())
}

/// Which room a send leaves for, as far as the Undo-Send window cares
/// (Story 101.3, R418).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UndoRoom {
    /// Any room that is not an agent's.
    Chat,
    /// An agent's session room: the person's DM or a conversation with
    /// their agent, or a session they watch.
    Agent,
}

/// The Undo-Send window, in seconds, for a send into a room of `room`'s kind:
/// `undo_send.agent_window` in an agent room, `undo_send.window` anywhere else.
pub fn undo_send_window_for(data_dir: &Path, room: UndoRoom) -> Result<u16, CoreError> {
    match room {
        UndoRoom::Chat => get_undo_send_window(data_dir),
        UndoRoom::Agent => get_undo_send_agent_window(data_dir),
    }
}

/// A window key's stored value in whole seconds: `default` when absent or
/// unparsable, clamped to `0..=60`.
fn window_of(raw: Option<&str>, default: u16) -> u16 {
    raw.and_then(|v| v.parse::<u16>().ok())
        .unwrap_or(default)
        .min(UNDO_SEND_WINDOW_MAX)
}

/// The `settings` key holding the recording segment size in decimal MB (Story
/// 17.5, FR-72). Stored as a decimal string; absent / unparsable ⇒ the default of
/// 500 MB. Passed to the `keeper-rec` sidecar as `segmentMB` on every `start`.
const RECORDING_SEGMENT_MB_KEY: &str = "recording.segment_mb";

/// The default recording segment size in MB when the setting is absent or
/// unparsable (Epic 17's authored default; the sidecar's own fallback matches).
pub const RECORDING_SEGMENT_MB_DEFAULT: u32 = 500;

/// The smallest accepted recording segment size in MB; values are clamped to
/// `100..=5000` (authored bounds, adjustable on dogfooding evidence).
pub const RECORDING_SEGMENT_MB_MIN: u32 = 100;

/// The largest accepted recording segment size in MB; values are clamped to
/// `100..=5000` (authored bounds, adjustable on dogfooding evidence).
pub const RECORDING_SEGMENT_MB_MAX: u32 = 5000;

/// Read the recording segment size in MB (Story 17.5, FR-72). Absent /
/// unparsable ⇒ the default of 500; a stored value is clamped to `100..=5000`
/// defensively (a hand-edited row can never surface out of range). Stored in the
/// `settings` k/v table under `recording.segment_mb`.
pub fn get_recording_segment_mb(data_dir: &Path) -> Result<u32, CoreError> {
    let raw = get_setting(data_dir, RECORDING_SEGMENT_MB_KEY)?;
    let mb = raw
        .as_deref()
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(RECORDING_SEGMENT_MB_DEFAULT);
    Ok(mb.clamp(RECORDING_SEGMENT_MB_MIN, RECORDING_SEGMENT_MB_MAX))
}

/// Write the recording segment size in MB (Story 17.5, FR-72), clamping to
/// `100..=5000` before persisting a decimal string under
/// `recording.segment_mb`. Applies to the next Recording Session only — a
/// running session's params are read once at start.
pub fn set_recording_segment_mb(data_dir: &Path, mb: u32) -> Result<(), CoreError> {
    let clamped = mb.clamp(RECORDING_SEGMENT_MB_MIN, RECORDING_SEGMENT_MB_MAX);
    set_setting(data_dir, RECORDING_SEGMENT_MB_KEY, &clamped.to_string())
}

/// The `settings` key holding the recording duration-cap fallback in whole
/// minutes (Story 17.5, FR-72). Stored as a decimal string; absent / unparsable
/// ⇒ the default of 30 min. Converted to seconds (`× 60`) and passed to the
/// sidecar as `maxSegmentSeconds` on every `start`.
const RECORDING_DURATION_CAP_MINUTES_KEY: &str = "recording.duration_cap_minutes";

/// The default recording duration cap in minutes when the setting is absent or
/// unparsable (30 min → the sidecar's own 1800 s fallback).
pub const RECORDING_DURATION_CAP_MINUTES_DEFAULT: u16 = 30;

/// The smallest accepted recording duration cap in minutes; values are clamped
/// to `1..=600` (authored bounds, adjustable on dogfooding evidence).
pub const RECORDING_DURATION_CAP_MINUTES_MIN: u16 = 1;

/// The largest accepted recording duration cap in minutes; values are clamped
/// to `1..=600` (authored bounds, adjustable on dogfooding evidence).
pub const RECORDING_DURATION_CAP_MINUTES_MAX: u16 = 600;

/// Read the recording duration cap in minutes (Story 17.5, FR-72). Absent /
/// unparsable ⇒ the default of 30; a stored value is clamped to `1..=600`
/// defensively. Stored in the `settings` k/v table under
/// `recording.duration_cap_minutes`.
pub fn get_recording_duration_cap_minutes(data_dir: &Path) -> Result<u16, CoreError> {
    let raw = get_setting(data_dir, RECORDING_DURATION_CAP_MINUTES_KEY)?;
    let minutes = raw
        .as_deref()
        .and_then(|v| v.parse::<u16>().ok())
        .unwrap_or(RECORDING_DURATION_CAP_MINUTES_DEFAULT);
    Ok(minutes.clamp(
        RECORDING_DURATION_CAP_MINUTES_MIN,
        RECORDING_DURATION_CAP_MINUTES_MAX,
    ))
}

/// Write the recording duration cap in minutes (Story 17.5, FR-72), clamping to
/// `1..=600` before persisting a decimal string under
/// `recording.duration_cap_minutes`. Applies to the next Recording Session only.
pub fn set_recording_duration_cap_minutes(data_dir: &Path, minutes: u16) -> Result<(), CoreError> {
    let clamped = minutes.clamp(
        RECORDING_DURATION_CAP_MINUTES_MIN,
        RECORDING_DURATION_CAP_MINUTES_MAX,
    );
    set_setting(
        data_dir,
        RECORDING_DURATION_CAP_MINUTES_KEY,
        &clamped.to_string(),
    )
}

/// The `settings` keys holding how many rows a folder card's lists show folded
/// and unfolded.
///
/// One pair for every list on the card — Activity, Pending and Problems — rather
/// than three pairs. A user setting this is answering "how much of this card do I
/// want to read", not making three independent decisions, and three sliders for
/// one intent is how a settings pane becomes unusable.
const SYNC_LIST_FOLDED_KEY: &str = "sync.list_folded";
const SYNC_LIST_UNFOLDED_KEY: &str = "sync.list_unfolded";

/// Rows shown before the fold when the setting is absent.
pub const SYNC_LIST_FOLDED_DEFAULT: u32 = 10;

/// Rows shown after unfolding when the setting is absent.
pub const SYNC_LIST_UNFOLDED_DEFAULT: u32 = 100;

/// Bounds for the folded count. One row is a defensible choice; past a few dozen
/// the fold has stopped folding anything.
pub const SYNC_LIST_FOLDED_MIN: u32 = 1;
pub const SYNC_LIST_FOLDED_MAX: u32 = 50;

/// Bounds for the unfolded count.
///
/// The ceiling is a real limit, not a formality: the unfolded count is the
/// `LIMIT` on the activity query and the length of a list React reconciles on
/// every 5 s detail poll, so a user who typed 100000 would be asking for a frozen
/// window rather than a longer list.
pub const SYNC_LIST_UNFOLDED_MIN: u32 = 10;
pub const SYNC_LIST_UNFOLDED_MAX: u32 = 1000;

/// Read the folded row count (default 10), clamped defensively on read so a
/// hand-edited row can never surface out of range.
pub fn get_sync_list_folded(data_dir: &Path) -> Result<u32, CoreError> {
    let raw = get_setting(data_dir, SYNC_LIST_FOLDED_KEY)?;
    let n = raw
        .as_deref()
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(SYNC_LIST_FOLDED_DEFAULT);
    Ok(n.clamp(SYNC_LIST_FOLDED_MIN, SYNC_LIST_FOLDED_MAX))
}

/// Read the unfolded row count (default 100), clamped as above.
///
/// Never returns less than the folded count: the two settings are independent
/// rows and nothing stops a user from saving 40 and 20, which would leave an
/// "unfold" that showed *fewer* rows than the fold it opened.
pub fn get_sync_list_unfolded(data_dir: &Path) -> Result<u32, CoreError> {
    let raw = get_setting(data_dir, SYNC_LIST_UNFOLDED_KEY)?;
    let n = raw
        .as_deref()
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(SYNC_LIST_UNFOLDED_DEFAULT);
    let folded = get_sync_list_folded(data_dir)?;
    Ok(n.clamp(SYNC_LIST_UNFOLDED_MIN, SYNC_LIST_UNFOLDED_MAX)
        .max(folded))
}

/// Write the folded row count, clamping before it is persisted.
pub fn set_sync_list_folded(data_dir: &Path, rows: u32) -> Result<(), CoreError> {
    let clamped = rows.clamp(SYNC_LIST_FOLDED_MIN, SYNC_LIST_FOLDED_MAX);
    set_setting(data_dir, SYNC_LIST_FOLDED_KEY, &clamped.to_string())
}

/// Write the unfolded row count, clamping before it is persisted.
///
/// The folded-count floor is applied on *read* rather than here, so saving the
/// two in either order can never leave a stored pair the reader has to distrust.
pub fn set_sync_list_unfolded(data_dir: &Path, rows: u32) -> Result<(), CoreError> {
    let clamped = rows.clamp(SYNC_LIST_UNFOLDED_MIN, SYNC_LIST_UNFOLDED_MAX);
    set_setting(data_dir, SYNC_LIST_UNFOLDED_KEY, &clamped.to_string())
}

/// The `settings` key holding the user-chosen recording destination folder
/// (Story 19.5, AD-25). Stored as the raw absolute path string; absent / empty ⇒
/// no explicit choice — the SHELL resolves the effective default
/// (`dirs::video_dir()/keeper`, falling back to the app data dir) because that
/// resolution needs a platform probe this core crate must not hold.
const RECORDING_DESTINATION_DIR_KEY: &str = "recording.destination_dir";

/// Read the user-chosen recording destination folder (Story 19.5). `None` when
/// the setting is absent or empty — the caller (shell) resolves the effective
/// default. No validation here: the path is validated at Start time by the
/// `recording_start` pre-flight (probe → `evaluate_destination`), never on read.
pub fn get_recording_destination_dir(data_dir: &Path) -> Result<Option<String>, CoreError> {
    let raw = get_setting(data_dir, RECORDING_DESTINATION_DIR_KEY)?;
    Ok(raw.filter(|v| !v.trim().is_empty()))
}

/// Write the user-chosen recording destination folder (Story 19.5) verbatim
/// under `recording.destination_dir`. Applies to the next Recording Session
/// only — `recording_start` reads it once at Start and never mid-session.
pub fn set_recording_destination_dir(data_dir: &Path, dir: &str) -> Result<(), CoreError> {
    set_setting(data_dir, RECORDING_DESTINATION_DIR_KEY, dir)
}

/// Where drives added from the person's repositories go (Epic 86), until
/// they choose otherwise: `~/keeper/git`.
pub const DEFAULT_DRIVE_FOLDER: &[&str] = &["keeper", "git"];

const SYNC_DRIVE_FOLDER_KEY: &str = "sync.drive_folder";

/// The folder new drives go in, and whether the person chose it: the stored
/// `sync.drive_folder`, else [`DEFAULT_DRIVE_FOLDER`] under `home`. `None`
/// when nothing is stored and there is no home to put the default in.
pub fn sync_drive_folder(
    data_dir: &Path,
    home: Option<&Path>,
) -> Result<Option<(PathBuf, bool)>, CoreError> {
    let stored = get_setting(data_dir, SYNC_DRIVE_FOLDER_KEY)?.filter(|v| !v.trim().is_empty());
    Ok(match stored {
        Some(path) => Some((PathBuf::from(path), true)),
        None => home.map(|home| {
            let default = DEFAULT_DRIVE_FOLDER
                .iter()
                .fold(home.to_path_buf(), |path, part| path.join(part));
            (default, false)
        }),
    })
}

/// Choose the folder new drives go in; `None` goes back to the default. A
/// relative path is refused: it would resolve against wherever keeper was
/// started, which is no folder the person picked.
pub fn set_sync_drive_folder(data_dir: &Path, folder: Option<&str>) -> Result<(), CoreError> {
    match folder.map(str::trim).filter(|f| !f.is_empty()) {
        None => delete_setting(data_dir, SYNC_DRIVE_FOLDER_KEY),
        Some(folder) if Path::new(folder).is_absolute() => {
            set_setting(data_dir, SYNC_DRIVE_FOLDER_KEY, folder)
        }
        Some(_) => Err(CoreError::Internal(
            "Choose a full folder path for new drives.".to_owned(),
        )),
    }
}

/// The `settings` key holding the id of the sync profile that holds this
/// machine's recordings (Story 41.2, FR-131). Stored as the profile's opaque
/// ULID; absent / empty ⇒ no profile choice, and the plain
/// `recording.destination_dir` above is the one in force.
///
/// **Why the id and never the resolved path.** The destination is a DECISION,
/// and a profile's name, its `local_path` and its recordings subfolder can all
/// change under it — a cached string would name yesterday's folder after a
/// rename. Resolving the id to an absolute root needs the sync engine, so, for
/// exactly the reason the destination folder above needs a platform probe, the
/// resolution happens in the SHELL: this crate stores which folder the user
/// chose, not where it is today.
const RECORDING_DESTINATION_PROFILE_KEY: &str = "recording.destination_profile_id";

/// Read the chosen recordings sync profile id (Story 41.2). `None` when the
/// setting is absent or empty — "cleared" and "never chosen" are one state, the
/// same rule [`get_recording_destination_dir`] and
/// [`get_recording_path_template`] follow.
///
/// No validation here, and none is possible: whether the id still names a
/// profile that exists, is enabled and says it holds recordings is a `sync.db`
/// fact this crate cannot see (AD-40 keeps `keeper-core` and `keeper-sync`
/// apart). The shell answers it and degrades to the plain-path answer when it
/// cannot, so a read of a stale id never fails — a machine with no `git` still
/// records.
pub fn get_recording_destination_profile(data_dir: &Path) -> Result<Option<String>, CoreError> {
    let raw = get_setting(data_dir, RECORDING_DESTINATION_PROFILE_KEY)?;
    Ok(raw.filter(|v| !v.trim().is_empty()))
}

/// Write the chosen recordings sync profile id (Story 41.2) verbatim under
/// `recording.destination_profile_id`; a blank value CLEARS the choice, which is
/// how the shell puts a plain folder back in force — the same convention
/// [`set_recording_path_template`] uses.
///
/// Nothing here touches the sibling `recording.destination_dir` row. "Exactly
/// one key in force" is the settings command's invariant, enforced in one place
/// together with the refusals that belong to it (a profile that does not hold
/// recordings, a plain folder inside a synced tree); a setter that quietly
/// cleared its neighbour would make that one rule into two, in two crates.
pub fn set_recording_destination_profile(
    data_dir: &Path,
    profile_id: &str,
) -> Result<(), CoreError> {
    set_setting(data_dir, RECORDING_DESTINATION_PROFILE_KEY, profile_id)
}

/// The `settings` key holding the user's recording path template (Story 40.2,
/// AD-65). Stored as the raw template string; absent / empty ⇒ no explicit
/// choice — the SHELL resolves the effective default
/// (`keeper_recordings::recording::path_template::DEFAULT_TEMPLATE`),
/// exactly as it resolves the destination folder above.
const RECORDING_PATH_TEMPLATE_KEY: &str = "recording.path_template";

/// Read the user's recording path template (Story 40.2). `None` when the
/// setting is absent or empty — "cleared" and "never set" are one state, and
/// the caller (shell) resolves the effective default.
///
/// Deliberately no `PathTemplate::parse` here: the value is returned exactly as
/// stored, and the shell decides what an unparseable one means. That keeps this
/// getter total over a hand-edited `config.json` row (see
/// [`import_config_file`], which writes every key verbatim), which is the same
/// rule the fps and codec getters follow — a corrupted row degrades to the
/// documented default on read, it never errors the settings surface.
pub fn get_recording_path_template(data_dir: &Path) -> Result<Option<String>, CoreError> {
    let raw = get_setting(data_dir, RECORDING_PATH_TEMPLATE_KEY)?;
    Ok(raw.filter(|v| !v.trim().is_empty()))
}

/// Write the user's recording path template (Story 40.2) verbatim under
/// `recording.path_template`. Validation is the caller's: the settings command
/// parses and REJECTS before it ever reaches this function, so a template that
/// is stored is a template that parsed — and nothing is rewritten on the way in.
pub fn set_recording_path_template(data_dir: &Path, template: &str) -> Result<(), CoreError> {
    set_setting(data_dir, RECORDING_PATH_TEMPLATE_KEY, template)
}

/// The `settings` key holding the recording frame rate (Story 19.5). Stored as
/// a decimal string; absent / unparsable / out-of-set ⇒ the default of 30.
/// Passed to the `keeper-rec` sidecar as `fps` on every `start`.
const RECORDING_FPS_KEY: &str = "recording.fps";

/// The default recording frame rate when the setting is absent, unparsable, or
/// out of the legal set (the epic's authored default; the sidecar's own
/// `normalizeFps` fallback matches).
pub const RECORDING_FPS_DEFAULT: u32 = 30;

/// The legal recording frame rates (the collapsed Advanced control offers
/// exactly {10, 15, 30, 60}; 30 stays the authored default).
pub const RECORDING_FPS_ALLOWED: [u32; 4] = [10, 15, 30, 60];

/// Normalize a frame-rate value to the legal set {10, 15, 30, 60}: anything
/// out of the set becomes the default of 30 — a corrupted persisted value can
/// never surface as a degenerate `timescale` downstream (the sidecar
/// normalizes again defensively with the identical rule).
pub fn normalize_recording_fps(fps: u32) -> u32 {
    if RECORDING_FPS_ALLOWED.contains(&fps) {
        fps
    } else {
        RECORDING_FPS_DEFAULT
    }
}

/// Read the recording frame rate (Story 19.5). Absent / unparsable ⇒ the
/// default of 30; a stored value is normalized to {10, 15, 30, 60} defensively
/// (a hand-edited row can never surface out of the set). Stored in the `settings`
/// k/v table under `recording.fps`.
pub fn get_recording_fps(data_dir: &Path) -> Result<u32, CoreError> {
    let raw = get_setting(data_dir, RECORDING_FPS_KEY)?;
    let fps = raw
        .as_deref()
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(RECORDING_FPS_DEFAULT);
    Ok(normalize_recording_fps(fps))
}

/// Write the recording frame rate (Story 19.5), normalizing to {10, 15, 30, 60}
/// before
/// persisting a decimal string under `recording.fps`. Applies to the next
/// Recording Session only — a running session's params are read once at start.
pub fn set_recording_fps(data_dir: &Path, fps: u32) -> Result<(), CoreError> {
    set_setting(
        data_dir,
        RECORDING_FPS_KEY,
        &normalize_recording_fps(fps).to_string(),
    )
}

/// The `settings` key holding the recording video codec (Story 21.1). Stored
/// as `"h264"` / `"hevc"`; absent / anything else ⇒ the default of `"h264"`.
/// Passed to the `keeper-rec` sidecar as the additive `codec` param on start.
const RECORDING_CODEC_KEY: &str = "recording.codec";

/// The maximum-compatibility default codec (Story 21.1).
pub const RECORDING_CODEC_DEFAULT: &str = "h264";

/// The opt-in hardware-efficient codec (Story 21.1; VideoToolbox hardware
/// encode on Apple Silicon).
pub const RECORDING_CODEC_HEVC: &str = "hevc";

/// Normalize a codec string to the legal set {"h264", "hevc"}: anything that is
/// not exactly `"hevc"` becomes the `"h264"` default (the sidecar normalizes
/// again defensively with the identical rule).
pub fn normalize_recording_codec(codec: &str) -> &'static str {
    if codec == RECORDING_CODEC_HEVC {
        RECORDING_CODEC_HEVC
    } else {
        RECORDING_CODEC_DEFAULT
    }
}

/// Read the recording codec (Story 21.1). Absent / unrecognized ⇒ `"h264"`.
pub fn get_recording_codec(data_dir: &Path) -> Result<String, CoreError> {
    let raw = get_setting(data_dir, RECORDING_CODEC_KEY)?;
    Ok(normalize_recording_codec(raw.as_deref().unwrap_or(RECORDING_CODEC_DEFAULT)).to_owned())
}

/// Write the recording codec (Story 21.1), normalized to {"h264", "hevc"}.
/// Applies to the next Recording Session only.
pub fn set_recording_codec(data_dir: &Path, codec: &str) -> Result<(), CoreError> {
    set_setting(
        data_dir,
        RECORDING_CODEC_KEY,
        normalize_recording_codec(codec),
    )
}

/// The `settings` key holding the capture scale percent (Story 21.2). Stored as
/// a decimal string; absent / unparsable / out-of-set ⇒ the default of 100.
/// Passed to the sidecar as the additive `scalePercent` start param.
const RECORDING_SCALE_KEY: &str = "recording.scale_percent";

/// The full-resolution default capture scale (Story 21.2).
pub const RECORDING_SCALE_DEFAULT: u32 = 100;

/// Normalize a capture scale to the legal set {100, 75, 50, 25} (Story 22.1):
/// anything else becomes the 100 default (the sidecar normalizes again
/// defensively and also rounds the scaled dimensions to even pixels).
pub fn normalize_recording_scale(percent: u32) -> u32 {
    match percent {
        75 => 75,
        50 => 50,
        25 => 25,
        _ => RECORDING_SCALE_DEFAULT,
    }
}

/// Read the capture scale percent (Story 21.2). Absent / unparsable ⇒ 100.
pub fn get_recording_scale_percent(data_dir: &Path) -> Result<u32, CoreError> {
    let raw = get_setting(data_dir, RECORDING_SCALE_KEY)?;
    let percent = raw
        .as_deref()
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(RECORDING_SCALE_DEFAULT);
    Ok(normalize_recording_scale(percent))
}

/// Write the capture scale percent (Story 21.2), normalized to {100, 75, 50}.
/// Applies to the next Recording Session only.
pub fn set_recording_scale_percent(data_dir: &Path, percent: u32) -> Result<(), CoreError> {
    set_setting(
        data_dir,
        RECORDING_SCALE_KEY,
        &normalize_recording_scale(percent).to_string(),
    )
}

/// The `settings` key holding the acoustic-echo-cancellation switch (Story
/// 22.7). Stored with the registry's `"1"`/`"0"` boolean convention; absent /
/// unrecognized ⇒ the default of **OFF** — only a literal `"1"` turns it on.
///
/// Off by default on the owner's decision (2026-08-05) after five recordings on
/// hesperia. The cancellation itself is real — measured, the far end drops ~24 dB
/// out of the microphone track — but it costs a mono track and voice-band noise
/// suppression that cannot be turned off separately, and on that hardware the
/// unprocessed microphone was preferred. So the processing is opt-IN: the reverb
/// only happens on speakers, and headphones remove it without any processing at
/// all. Passed to the sidecar as the additive `echoCancellation` start param,
/// emitted only inside the mic block.
const RECORDING_ECHO_CANCELLATION_KEY: &str = "recording.echo_cancellation";

/// The default acoustic-echo-cancellation state (Story 22.7): OFF.
pub const RECORDING_ECHO_CANCELLATION_DEFAULT: bool = false;

/// Read the acoustic-echo-cancellation switch (Story 22.7). Only a literal `"1"`
/// reads as on; absent, empty, or anything else ⇒ `false` — the same read-side
/// normalization every other recording setting applies, so a hand-edited
/// `config.json` with a garbage value degrades to the documented default instead
/// of erroring.
pub fn get_recording_echo_cancellation(data_dir: &Path) -> Result<bool, CoreError> {
    Ok(get_setting(data_dir, RECORDING_ECHO_CANCELLATION_KEY)?.as_deref() == Some("1"))
}

/// Write the acoustic-echo-cancellation switch (Story 22.7), persisting the
/// registry's `"1"`/`"0"` convention. Applies to the next Recording Session
/// only — the sidecar binds the voice-processing unit once, at Start.
pub fn set_recording_echo_cancellation(data_dir: &Path, enabled: bool) -> Result<(), CoreError> {
    set_setting(
        data_dir,
        RECORDING_ECHO_CANCELLATION_KEY,
        if enabled { "1" } else { "0" },
    )
}

/// The `settings` keys holding which capture sources the next Recording Session
/// starts with (spec *Recording remembers which sources are on*). Stored with
/// the registry's `"1"`/`"0"` convention; absent or unrecognized ⇒ the default
/// of **ON** for all three.
///
/// On by default on the owner's decision (2026-09-13). Until then the
/// microphone and the camera were off on every launch and the choice was never
/// written anywhere, because off-by-default was what made AD-36's lazy
/// permission contract true. The half of that contract that survives is the
/// load-bearing half — nothing is ever requested from render — and the cost is
/// named where it lands: a source that is on without its TCC grant blocks Start
/// and names itself (Story 20.2), and turning it off now sticks.
const RECORDING_SYSTEM_AUDIO_KEY: &str = "recording.system_audio";
const RECORDING_MICROPHONE_KEY: &str = "recording.microphone";
const RECORDING_CAMERA_KEY: &str = "recording.camera";

/// The default capture state of each source: ON (owner decision, 2026-09-13).
pub const RECORDING_SYSTEM_AUDIO_DEFAULT: bool = true;
pub const RECORDING_MICROPHONE_DEFAULT: bool = true;
pub const RECORDING_CAMERA_DEFAULT: bool = true;

/// How a default-ON capture flag reads: `"1"` ⇒ on, `"0"` ⇒ off, absent or
/// anything else ⇒ the default. Unlike the default-OFF flags (where only `"1"`
/// counts), a default-ON flag has to read its OFF value explicitly — otherwise a
/// person who turned a source off would have it turned back on by the next
/// launch, which is the bug this whole spec exists to end.
///
/// Written out at each of the three call sites rather than behind a helper
/// taking a `&str`, because the settings-key scanner (`config/key_coverage.rs`) resolves the key of every
/// `get_setting` call statically: a helper makes all three keys invisible to it
/// and the classification guard then has nothing to check.
fn capture_flag(stored: Option<&str>, default: bool) -> bool {
    match stored {
        Some("1") => true,
        Some("0") => false,
        _ => default,
    }
}

/// Read whether the next session captures system audio (default ON).
pub fn get_recording_system_audio(data_dir: &Path) -> Result<bool, CoreError> {
    let stored = get_setting(data_dir, RECORDING_SYSTEM_AUDIO_KEY)?;
    Ok(capture_flag(
        stored.as_deref(),
        RECORDING_SYSTEM_AUDIO_DEFAULT,
    ))
}

/// Write whether the next session captures system audio.
pub fn set_recording_system_audio(data_dir: &Path, enabled: bool) -> Result<(), CoreError> {
    set_setting(
        data_dir,
        RECORDING_SYSTEM_AUDIO_KEY,
        if enabled { "1" } else { "0" },
    )
}

/// Read whether the next session captures the microphone (default ON). The
/// device itself stays an in-session choice — absent means the system default
/// input, never a remembered id that may no longer be plugged in.
pub fn get_recording_microphone(data_dir: &Path) -> Result<bool, CoreError> {
    let stored = get_setting(data_dir, RECORDING_MICROPHONE_KEY)?;
    Ok(capture_flag(
        stored.as_deref(),
        RECORDING_MICROPHONE_DEFAULT,
    ))
}

/// Write whether the next session captures the microphone.
pub fn set_recording_microphone(data_dir: &Path, enabled: bool) -> Result<(), CoreError> {
    set_setting(
        data_dir,
        RECORDING_MICROPHONE_KEY,
        if enabled { "1" } else { "0" },
    )
}

/// Read whether the next session records the camera (default ON). Like the
/// microphone, the camera *device* is an in-session choice defaulting to the
/// system default camera.
pub fn get_recording_camera(data_dir: &Path) -> Result<bool, CoreError> {
    let stored = get_setting(data_dir, RECORDING_CAMERA_KEY)?;
    Ok(capture_flag(stored.as_deref(), RECORDING_CAMERA_DEFAULT))
}

/// Write whether the next session records the camera.
pub fn set_recording_camera(data_dir: &Path, enabled: bool) -> Result<(), CoreError> {
    set_setting(
        data_dir,
        RECORDING_CAMERA_KEY,
        if enabled { "1" } else { "0" },
    )
}

/// The `settings` key holding whether a finished Recording Session is
/// transcribed (AD-348). Stored with the registry's `"1"`/`"0"` convention;
/// default **ON** — the owner asked for transcription "by default when it is
/// possible", and whether it is possible (capability, models, a voices drive)
/// is decided at finalize, not here.
const TRANSCRIPTION_AFTER_RECORDING_KEY: &str = "transcription.after_recording";

/// The default after-recording transcription state: ON (AD-348).
pub const TRANSCRIPTION_AFTER_RECORDING_DEFAULT: bool = true;

/// Read whether a finished session is transcribed (default ON). A default-ON
/// flag reads its `"0"` explicitly, so turning it off sticks.
pub fn get_transcription_after_recording(data_dir: &Path) -> Result<bool, CoreError> {
    let stored = get_setting(data_dir, TRANSCRIPTION_AFTER_RECORDING_KEY)?;
    Ok(capture_flag(
        stored.as_deref(),
        TRANSCRIPTION_AFTER_RECORDING_DEFAULT,
    ))
}

/// Write whether a finished session is transcribed.
pub fn set_transcription_after_recording(data_dir: &Path, enabled: bool) -> Result<(), CoreError> {
    set_setting(
        data_dir,
        TRANSCRIPTION_AFTER_RECORDING_KEY,
        if enabled { "1" } else { "0" },
    )
}

/// The `settings` key holding the language transcription expects: `"auto"`,
/// `"en"` or `"pl"`; absent or anything else ⇒ `auto`.
const TRANSCRIPTION_LANGUAGE_KEY: &str = "transcription.language";

/// Read the transcription language. Absent / unrecognized ⇒ `Auto`, so a
/// hand-edited value degrades to the documented default instead of erroring.
pub fn get_transcription_language(
    data_dir: &Path,
) -> Result<keeper_notes::transcription::TranscriptionLanguage, CoreError> {
    let stored = get_setting(data_dir, TRANSCRIPTION_LANGUAGE_KEY)?;
    Ok(stored
        .as_deref()
        .and_then(keeper_notes::transcription::TranscriptionLanguage::from_wire)
        .unwrap_or_default())
}

/// Write the transcription language in its wire spelling.
pub fn set_transcription_language(
    data_dir: &Path,
    language: keeper_notes::transcription::TranscriptionLanguage,
) -> Result<(), CoreError> {
    set_setting(data_dir, TRANSCRIPTION_LANGUAGE_KEY, language.as_wire())
}

/// The `settings` keys holding the speech and speaker model picked in
/// Settings: a folder name under the hydrated models, or blank for the
/// config repository's choice.
const TRANSCRIPTION_ASR_MODEL_KEY: &str = "transcription.asr_model";
const TRANSCRIPTION_DIARIZATION_MODEL_KEY: &str = "transcription.diarization_model";

/// The picked speech and speaker model, each `""` when the config
/// repository's choice stands. Surrounding whitespace is not part of a name.
pub fn get_transcription_models(data_dir: &Path) -> Result<(String, String), CoreError> {
    let name = |raw: Option<String>| raw.map(|raw| raw.trim().to_owned()).unwrap_or_default();
    Ok((
        name(get_setting(data_dir, TRANSCRIPTION_ASR_MODEL_KEY)?),
        name(get_setting(data_dir, TRANSCRIPTION_DIARIZATION_MODEL_KEY)?),
    ))
}

/// Write the picked speech model; `""` returns to the repository's choice.
pub fn set_transcription_asr_model(data_dir: &Path, id: &str) -> Result<(), CoreError> {
    set_setting(data_dir, TRANSCRIPTION_ASR_MODEL_KEY, id.trim())
}

/// Write the picked speaker model; `""` returns to the repository's choice.
pub fn set_transcription_diarization_model(data_dir: &Path, id: &str) -> Result<(), CoreError> {
    set_setting(data_dir, TRANSCRIPTION_DIARIZATION_MODEL_KEY, id.trim())
}

/// The `settings` keys holding the turn models picked in Settings (D-36),
/// shaped like the speech and speaker model's.
pub const TRANSCRIPTION_VAD_MODEL_KEY: &str = "transcription.vad_model";
pub const TRANSCRIPTION_SMART_TURN_MODEL_KEY: &str = "transcription.smart_turn_model";

/// The picked voice activity and end-of-turn model, each `""` when the
/// config repository's choice stands. Surrounding whitespace is not part of
/// a name.
pub fn get_turn_models(data_dir: &Path) -> Result<(String, String), CoreError> {
    let name = |raw: Option<String>| raw.map(|raw| raw.trim().to_owned()).unwrap_or_default();
    Ok((
        name(get_setting(data_dir, TRANSCRIPTION_VAD_MODEL_KEY)?),
        name(get_setting(data_dir, TRANSCRIPTION_SMART_TURN_MODEL_KEY)?),
    ))
}

/// The `settings` key holding an explicit path to the `git` binary folder sync
/// drives (Story 34.14). Stored as the raw absolute path string; absent / empty
/// ⇒ automatic resolution, which is the default and what almost every install
/// wants.
///
/// Per **installation**, not per profile: every profile shares one engine and
/// one binary (`Engine::open` resolves it once and holds a single `GitCli`), so
/// a per-profile knob would offer a choice the engine has no way to honour.
/// It sits in the same k/v table as `recording.destination_dir` for the same
/// reason — a user-chosen absolute path whose validity is a runtime fact this
/// core crate must not probe.
const SYNC_GIT_PATH_KEY: &str = "sync.git_path";

/// Read the explicitly chosen `git` binary (Story 34.14). `None` when the
/// setting is absent or empty — the caller (shell) then searches `PATH`.
///
/// No validation here, exactly as [`get_recording_destination_dir`] does none:
/// whether the path is a git that clears the engine's version floor is answered
/// by probing it, which needs a subprocess this crate does not spawn.
pub fn get_sync_git_path(data_dir: &Path) -> Result<Option<String>, CoreError> {
    Ok(get_setting(data_dir, SYNC_GIT_PATH_KEY)?.filter(|value| !value.trim().is_empty()))
}

/// Write the explicitly chosen `git` binary (Story 34.14) verbatim under
/// `sync.git_path`. An empty string clears the choice back to automatic
/// resolution — the shell's "use whichever git is on PATH" path.
pub fn set_sync_git_path(data_dir: &Path, path: &str) -> Result<(), CoreError> {
    set_setting(data_dir, SYNC_GIT_PATH_KEY, path)
}

/// What a new message is (Story 100.5): ordinary text, or an action — the
/// `m.emote` a `/me` line sends.
///
/// **Not a trigger.** It says what the content is, never who caused the send:
/// a `/me` from the composer is still `SendTrigger::ComposerSend`, held for
/// Undo-Send like any composer send (the kind travels with the held row), and
/// the AD-13 accounting of `SendTrigger` is unchanged by it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MessageKind {
    /// An ordinary `m.text` message.
    #[default]
    Text,
    /// An action, `m.emote` ("* Ana waves").
    Emote,
}

impl MessageKind {
    /// How a held row stores the kind (`outbox.kind`).
    pub fn as_stored(self) -> &'static str {
        match self {
            MessageKind::Text => "text",
            MessageKind::Emote => "emote",
        }
    }

    /// The kind a held row stored. A row written before the column existed
    /// (`NULL`) is text, which is the only kind that existed then; a value this
    /// build does not know is text too, so a held message is never dropped.
    pub fn from_stored(stored: Option<&str>) -> Self {
        match stored {
            Some("emote") => MessageKind::Emote,
            _ => MessageKind::Text,
        }
    }
}

/// A single held-send row from the `outbox` table (Story 8.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxRow {
    /// Opaque unique row id (a fresh `TransactionId`).
    pub id: String,
    /// Owning keeper account id.
    pub account_id: String,
    /// Target room id.
    pub room_id: String,
    /// The held message body (never logged).
    pub body: String,
    /// When the send was held, in milliseconds since the Unix epoch (UTC).
    pub held_at_ts: i64,
    /// When the hold elapses and the row must dispatch, in ms since the Unix epoch.
    pub dispatch_at_ts: i64,
    /// What the held message is: text, or a `/me` action (Story 100.5).
    pub kind: MessageKind,
    /// The composer line the person typed to make it — `/me waves`, `//etc`
    /// — or `None` for a row held before keeper kept it (Story 100.5, R393).
    pub line: Option<String>,
    /// The message a held reply answers (Story 101.3, R432, R447); `None` for a
    /// message that answers none.
    pub reply_to: Option<HeldReply>,
    /// A held attachment (Story 101.3, R432): `body` is then its caption.
    pub attachment: Option<HeldAttachment>,
    /// The event at the root of the thread it was written in, which it goes to
    /// when the window elapses; `None` for a message of the room (D-53).
    pub thread_root: Option<String>,
    /// Why it did not leave when its window passed ([`set_outbox_stuck`]).
    pub stuck: Option<HeldStuck>,
}

/// A file held for Undo-Send (Story 101.3, R432): a copy keeper staged
/// under its data directory when the send was held — what is sent when the
/// window elapses, and what Undo hands back to the composer — with the name
/// and type it is sent under.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HeldAttachment {
    /// The staged copy's absolute path.
    pub path: String,
    pub filename: String,
    pub mime: String,
}

/// The message a held reply answers (Story 101.3, R432, R447): its event — what
/// the reply names when it is sent, and what Undo gives back so the restored
/// draft is still a reply even when the original is no longer loaded — and its
/// sender and body as the timeline showed them when the reply was held, so the
/// reply banner can say what it answers. Sender and body are empty when the
/// timeline did not show the original.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HeldReply {
    pub event_id: String,
    #[serde(default)]
    pub sender: String,
    #[serde(default)]
    pub sender_display_name: Option<String>,
    #[serde(default)]
    pub body: String,
    /// Where the original was when the reply was made, which is where the reply
    /// goes: by the time it does, the original may be deleted and say nothing.
    #[serde(default)]
    pub within: ReplyWithin,
}

/// Where a message that is answered stands (D-53).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReplyWithin {
    /// keeper did not see it: a row held before keeper kept this, or a message
    /// deleted before it was answered. Nothing goes to the room on a guess.
    #[default]
    Unknown,
    /// In the room, in no thread.
    Room,
    /// In the thread that begins with this event.
    Thread(String),
}

impl HeldReply {
    /// A reply to `event_id` whose original the timeline did not show.
    pub fn unshown(event_id: &str) -> Self {
        Self {
            event_id: event_id.to_owned(),
            sender: String::new(),
            sender_display_name: None,
            body: String::new(),
            within: ReplyWithin::Unknown,
        }
    }
}

impl OutboxRow {
    /// Whether only a keeper that knows threads can send it where it belongs
    /// ([`ensure_thread_outbox`]).
    pub fn needs_thread(&self) -> bool {
        let answers = self.reply_to.as_ref().map(|reply| &reply.within);
        self.thread_root.is_some() || matches!(answers, Some(ReplyWithin::Thread(_)))
    }

    /// What an undo puts back in the composer, and what the held bubble reads:
    /// the line exactly as typed, never one rebuilt from the body. A row from
    /// before the column is text whose line was its body.
    pub fn typed_line(&self) -> &str {
        self.line.as_deref().unwrap_or(&self.body)
    }
}

/// Insert a held-send row into the `outbox` (Story 8.3). Keyed by the unique `id`, so
/// many rows may coexist for one `(account_id, room_id)`. The body is never logged.
// One argument per column: a row type here would only rename the table.
#[allow(clippy::too_many_arguments)]
pub fn insert_outbox(
    data_dir: &Path,
    id: &str,
    account_id: &str,
    room_id: &str,
    body: &str,
    kind: MessageKind,
    line: &str,
    held_at_ts: i64,
    dispatch_at_ts: i64,
) -> Result<(), CoreError> {
    insert_held(
        data_dir,
        &OutboxRow {
            id: id.to_owned(),
            account_id: account_id.to_owned(),
            room_id: room_id.to_owned(),
            body: body.to_owned(),
            held_at_ts,
            dispatch_at_ts,
            kind,
            line: Some(line.to_owned()),
            reply_to: None,
            attachment: None,
            thread_root: None,
            stuck: None,
        },
    )
}

/// Insert `row` into the `outbox` whole, in one statement (Stories 8.3,
/// 101.3): a held reply never waits as a plain message, nor an attachment as
/// its caption, not even for a moment. The body is never logged.
pub fn insert_held(data_dir: &Path, row: &OutboxRow) -> Result<(), CoreError> {
    let attachment = row
        .attachment
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|e| CoreError::Internal(format!("could not write a held attachment: {e}")))?;
    let reply_to = row
        .reply_to
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|e| CoreError::Internal(format!("could not write a held reply: {e}")))?;
    let conn = open(data_dir)?;
    let held = rusqlite::params![
        row.id,
        row.account_id,
        row.room_id,
        row.body,
        row.held_at_ts,
        row.dispatch_at_ts,
        row.kind.as_stored(),
        row.line,
        reply_to,
        attachment
    ];
    if row.needs_thread() {
        let mut held = held.to_vec();
        held.push(&row.thread_root);
        conn.execute(
            "INSERT INTO thread_outbox(id, account_id, room_id, body, held_at_ts, \
             dispatch_at_ts, kind, line, reply_to, attachment, thread_root) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            held.as_slice(),
        )
    } else {
        conn.execute(
            "INSERT INTO outbox(id, account_id, room_id, body, held_at_ts, dispatch_at_ts, \
             kind, line, reply_to, attachment) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            held,
        )
    }
    .map_err(|e| CoreError::Internal(format!("could not insert outbox row: {e}")))?;
    Ok(())
}

/// Keep why the elapsed row `id` has not left, or that nothing holds it any more, so
/// the person is told also after a restart (D-53).
pub fn set_outbox_stuck(
    data_dir: &Path,
    id: &str,
    stuck: Option<HeldStuck>,
) -> Result<(), CoreError> {
    let stored = stuck.map(stored_stuck);
    let conn = open(data_dir)?;
    for table in HELD_IN {
        conn.execute(
            &format!("UPDATE {table} SET stuck = ?2 WHERE id = ?1"),
            rusqlite::params![id, stored],
        )
        .map_err(|e| CoreError::Internal(format!("could not mark outbox row: {e}")))?;
    }
    Ok(())
}

fn stored_stuck(stuck: HeldStuck) -> &'static str {
    match stuck {
        HeldStuck::AnsweredGone => "gone",
        HeldStuck::AnsweredUnread => "unread",
        HeldStuck::NotEncrypted => "not encrypted",
        HeldStuck::NotSure => "not sure",
    }
}

/// The row `id` must not leave, for `why`, and an earlier keeper would send it: it goes to
/// the table that one does not read ([`ensure_sealed_outbox`]), with its file where
/// `attachment` says that is now. In one transaction: it is never in both, nor in none.
pub fn hold_back(
    data_dir: &Path,
    id: &str,
    why: HeldStuck,
    attachment: Option<&HeldAttachment>,
) -> Result<(), CoreError> {
    let failed = |e| CoreError::Internal(format!("could not hold back outbox row: {e}"));
    let attachment = attachment
        .map(serde_json::to_string)
        .transpose()
        .map_err(|e| CoreError::Internal(format!("could not write a held attachment: {e}")))?;
    let mut conn = open(data_dir)?;
    let moving = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(failed)?;
    for (table, of_a_thread) in MOVED_FROM {
        let copy = format!(
            "INSERT INTO sealed_outbox({HELD}, thread_root, taken_back) \
             SELECT {HELD}, {of_a_thread} FROM {table} WHERE id = ?1"
        );
        moving
            .execute(&copy, rusqlite::params![id])
            .map_err(failed)?;
        moving
            .execute(
                &format!("DELETE FROM {table} WHERE id = ?1"),
                rusqlite::params![id],
            )
            .map_err(failed)?;
    }
    moving
        .execute(
            "UPDATE sealed_outbox SET stuck = ?2, attachment = ?3 WHERE id = ?1",
            rusqlite::params![id, stored_stuck(why), attachment],
        )
        .map_err(failed)?;
    moving.commit().map_err(failed)
}

/// Remove a held-send row by its unique `id` (Story 8.3). Idempotent — deleting an
/// already-dispatched or absent row is not an error (cancel and scheduler both rely on
/// this).
pub fn delete_outbox(data_dir: &Path, id: &str) -> Result<(), CoreError> {
    let conn = open(data_dir)?;
    for table in HELD_IN {
        let delete = format!("DELETE FROM {table} WHERE id = ?1");
        conn.execute(&delete, rusqlite::params![id])
            .map_err(|e| CoreError::Internal(format!("could not delete outbox row: {e}")))?;
    }
    Ok(())
}

/// The person took back the row `id` of a thread: it is not held any more, and keeps
/// its words, its file and what it answers for the thread's composer
/// ([`list_taken_back`]).
pub fn take_back(data_dir: &Path, id: &str) -> Result<(), CoreError> {
    let conn = open(data_dir)?;
    for table in OF_THREADS {
        conn.execute(
            &format!("UPDATE {table} SET taken_back = 1 WHERE id = ?1"),
            rusqlite::params![id],
        )
        .map_err(|e| CoreError::Internal(format!("could not take back outbox row: {e}")))?;
    }
    Ok(())
}

/// What the person took back in the thread at `root` and did not send since, oldest
/// first.
pub fn list_taken_back(
    data_dir: &Path,
    account_id: &str,
    room_id: &str,
    root: &str,
) -> Result<Vec<OutboxRow>, CoreError> {
    let asked = rusqlite::params![account_id, room_id, root];
    let only = "taken_back = 1 AND account_id = ?1 AND room_id = ?2 AND thread_root = ?3";
    let of = OF_THREADS
        .map(|table| format!("SELECT {HELD}, thread_root, stuck FROM {table} WHERE {only}"));
    list_held(data_dir, &of.join(" UNION ALL "), asked)
}

/// Delete every row held for `account_id`, in each table and taken back or not, and
/// answer their ids: their staged files are named by them.
pub fn delete_held_of(data_dir: &Path, account_id: &str) -> Result<Vec<String>, CoreError> {
    let failed = |e| CoreError::Internal(format!("could not delete account outbox rows: {e}"));
    let conn = open(data_dir)?;
    let mut ids = Vec::new();
    for table in HELD_IN {
        let delete = format!("DELETE FROM {table} WHERE account_id = ?1 RETURNING id");
        let mut stmt = conn.prepare(&delete).map_err(failed)?;
        let rows = stmt.query_map(rusqlite::params![account_id], |row| row.get(0));
        for id in rows.map_err(failed)? {
            ids.push(id.map_err(failed)?);
        }
    }
    Ok(ids)
}

/// Drop what is held, for threads or held back, of accounts that are not here any more: one
/// signed out by a keeper that did not know the table. No text of an account outlives it.
pub fn forget_strange_threads(data_dir: &Path) -> Result<(), CoreError> {
    let conn = open(data_dir)?;
    for table in OF_THREADS {
        let strange = "account_id NOT IN (SELECT account_id FROM accounts)";
        conn.execute(&format!("DELETE FROM {table} WHERE {strange}"), [])
            .map_err(|e| CoreError::Internal(format!("could not clear held rows: {e}")))?;
    }
    Ok(())
}

/// Where held sends are: `outbox`, which every keeper reads, what needs a thread, and what
/// is held back ([`hold_back`]).
const HELD_IN: [&str; 3] = ["outbox", "thread_outbox", "sealed_outbox"];

/// Where a row that is held back comes from, and its thread there and whether the person
/// took it back: one that was is never sent, wherever it is.
const MOVED_FROM: [(&str, &str); 2] = [
    ("outbox", "NULL, 0"),
    ("thread_outbox", "thread_root, taken_back"),
];

/// Those of them that name a thread, and keep what the person took back there.
const OF_THREADS: [&str; 2] = ["thread_outbox", "sealed_outbox"];

/// The columns all have, in the order [`map_outbox_row`] reads them.
const HELD: &str = "id, account_id, room_id, body, held_at_ts, dispatch_at_ts, kind, line, \
                    reply_to, attachment";

/// The rows still held, those of every table, that `only` leaves.
fn select_held(only: &str) -> String {
    let [threads, sealed] = OF_THREADS.map(|table| {
        format!("SELECT {HELD}, thread_root, stuck FROM {table} WHERE taken_back = 0 AND {only}")
    });
    format!(
        "SELECT {HELD}, NULL, stuck FROM outbox WHERE {only} \
         UNION ALL {threads} UNION ALL {sealed}"
    )
}

fn list_held(
    data_dir: &Path,
    select: &str,
    params: &[&dyn rusqlite::ToSql],
) -> Result<Vec<OutboxRow>, CoreError> {
    let conn = open(data_dir)?;
    move_sealed_outbox_rows(&conn)?;
    let mut stmt = conn
        .prepare(&format!("{select} ORDER BY held_at_ts ASC"))
        .map_err(|e| CoreError::Internal(format!("could not prepare outbox list: {e}")))?;
    let rows = stmt
        .query_map(params, map_outbox_row)
        .map_err(|e| CoreError::Internal(format!("could not query outbox list: {e}")))?;
    rows.map(|row| row.map_err(|e| CoreError::Internal(format!("could not read outbox row: {e}"))))
        .collect()
}

/// List every held-send row for `account_id`, oldest first (ordered by `held_at_ts`
/// ascending), so the scheduler dispatches and the UI stacks oldest-first (Story 8.3).
pub fn list_outbox_rows_for_account(
    data_dir: &Path,
    account_id: &str,
) -> Result<Vec<OutboxRow>, CoreError> {
    let select = select_held("account_id = ?1");
    list_held(data_dir, &select, rusqlite::params![account_id])
}

/// The held row `id` as it is now, or `None` once it was sent or taken back.
pub fn held_row(data_dir: &Path, id: &str) -> Result<Option<OutboxRow>, CoreError> {
    let rows = list_held(data_dir, &select_held("id = ?1"), rusqlite::params![id])?;
    Ok(rows.into_iter().next())
}

/// List every held-send row across all accounts, oldest first (Story 8.3), with what
/// was taken back in threads: whose staged files are still needed.
pub fn list_outbox_rows(data_dir: &Path) -> Result<Vec<OutboxRow>, CoreError> {
    let [threads, sealed] =
        OF_THREADS.map(|table| format!("SELECT {HELD}, thread_root, stuck FROM {table}"));
    let select =
        format!("SELECT {HELD}, NULL, stuck FROM outbox UNION ALL {threads} UNION ALL {sealed}");
    list_held(data_dir, &select, &[])
}

/// Map a `SELECT id, account_id, room_id, body, held_at_ts, dispatch_at_ts, kind, line,
/// reply_to, attachment, thread_root, stuck` row into an [`OutboxRow`]. Shared by the two outbox list
/// queries. An attachment or a reply keeper cannot read fails the read rather than
/// letting the row leave as its bare caption or as a plain message. A `reply_to`
/// holding a bare event id — how a build before R447 kept it — is a reply to that
/// event whose original was not shown.
fn map_outbox_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<OutboxRow> {
    let unreadable = |column: usize, e: serde_json::Error| {
        rusqlite::Error::FromSqlConversionFailure(column, rusqlite::types::Type::Text, Box::new(e))
    };
    let attachment = r
        .get::<_, Option<String>>(9)?
        .map(|json| serde_json::from_str::<HeldAttachment>(&json))
        .transpose()
        .map_err(|e| unreadable(9, e))?;
    let reply_to = r
        .get::<_, Option<String>>(8)?
        .map(|stored| {
            if stored.starts_with('{') {
                serde_json::from_str::<HeldReply>(&stored)
            } else {
                Ok(HeldReply::unshown(&stored))
            }
        })
        .transpose()
        .map_err(|e| unreadable(8, e))?;
    Ok(OutboxRow {
        id: r.get(0)?,
        account_id: r.get(1)?,
        room_id: r.get(2)?,
        body: r.get(3)?,
        held_at_ts: r.get(4)?,
        dispatch_at_ts: r.get(5)?,
        kind: MessageKind::from_stored(r.get::<_, Option<String>>(6)?.as_deref()),
        line: r.get(7)?,
        reply_to,
        attachment,
        thread_root: r.get(10)?,
        stuck: match r.get::<_, Option<String>>(11)?.as_deref() {
            Some("gone") => Some(HeldStuck::AnsweredGone),
            Some("unread") => Some(HeldStuck::AnsweredUnread),
            Some("not encrypted") => Some(HeldStuck::NotEncrypted),
            Some("not sure") => Some(HeldStuck::NotSure),
            _ => None,
        },
    })
}

/// A single non-secret account row from the registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountRow {
    /// Opaque keeper account id (ULID).
    pub account_id: String,
    /// Matrix user id.
    pub user_id: String,
    /// Resolved homeserver base URL.
    pub homeserver_url: String,
    /// Matrix device id issued at login.
    pub device_id: String,
    /// Creation time in milliseconds since the Unix epoch (UTC).
    pub created_ts: i64,
    /// Per-account hue index (0..8), or `None` for a legacy row created before
    /// the hue column existed and not yet backfilled.
    pub hue_index: Option<u8>,
    /// The login-mechanism tag (`"password" | "oidc" | "beeper"`), or `None` for
    /// a legacy row created before the provider column existed and not yet
    /// backfilled by inference.
    pub provider: Option<String>,
}

/// Insert one account row with its assigned hue index and login-mechanism
/// `provider` tag. Fails if `account_id` already exists (PRIMARY KEY).
///
/// Takes each non-secret column positionally (one flat registry row); grouping
/// them into a struct would add a layer without changing the single call site in
/// `add_account`.
#[allow(clippy::too_many_arguments)]
pub fn insert_account(
    data_dir: &Path,
    account_id: &str,
    user_id: &str,
    homeserver_url: &str,
    device_id: &str,
    created_ts: i64,
    hue_index: u8,
    provider: &str,
) -> Result<(), CoreError> {
    let conn = open(data_dir)?;
    conn.execute(
        "INSERT INTO accounts(account_id, user_id, homeserver_url, device_id, created_ts, hue_index, provider) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        rusqlite::params![
            account_id,
            user_id,
            homeserver_url,
            device_id,
            created_ts,
            hue_index as i64,
            provider
        ],
    )
    .map_err(|e| CoreError::Internal(format!("could not insert account row: {e}")))?;
    Ok(())
}

/// Choose the hue index to assign to a new account: the lowest index in
/// `0..HUE_WHEEL_SIZE` not currently in use, or — when all eight are taken —
/// `total_count % HUE_WHEEL_SIZE` (spec I/O matrix). Pure over the set of
/// already-used indices and the current account count.
fn choose_hue_index(used: &[u8], total_count: usize) -> u8 {
    for candidate in 0..HUE_WHEEL_SIZE {
        if !used.contains(&candidate) {
            return candidate;
        }
    }
    (total_count % HUE_WHEEL_SIZE as usize) as u8
}

/// Assign the next hue index for a new account: read the hue indices already in
/// use, pick the lowest unused in `0..8`, else `count % 8`. Reads the registry
/// (creating it if absent), so it is safe to call before the new row is written.
pub fn next_hue_index(data_dir: &Path) -> Result<u8, CoreError> {
    let rows = list_accounts(data_dir)?;
    let used: Vec<u8> = rows.iter().filter_map(|r| r.hue_index).collect();
    Ok(choose_hue_index(&used, rows.len()))
}

/// Backfill a `NULL` hue index for a legacy account row, assigning it the next
/// available hue (idempotent: a row that already has a hue is left untouched).
/// Returns the row's effective hue index.
pub fn backfill_hue_index(data_dir: &Path, account_id: &str) -> Result<u8, CoreError> {
    if let Some(row) = get_account(data_dir, account_id)? {
        if let Some(hue) = row.hue_index {
            return Ok(hue);
        }
    }
    let hue = next_hue_index(data_dir)?;
    let conn = open(data_dir)?;
    conn.execute(
        "UPDATE accounts SET hue_index = ?1 WHERE account_id = ?2 AND hue_index IS NULL",
        rusqlite::params![hue as i64, account_id],
    )
    .map_err(|e| CoreError::Internal(format!("could not backfill hue_index: {e}")))?;
    Ok(hue)
}

/// Give account `account_id` hue `hue` on the wheel — a restored account
/// takes the hue it had before. A hue off the wheel is refused; an absent
/// row is left alone.
pub fn set_account_hue_index(data_dir: &Path, account_id: &str, hue: u8) -> Result<(), CoreError> {
    if hue >= HUE_WHEEL_SIZE {
        return Err(CoreError::Internal(format!(
            "hue {hue} is not on the {HUE_WHEEL_SIZE}-hue wheel"
        )));
    }
    let conn = open(data_dir)?;
    conn.execute(
        "UPDATE accounts SET hue_index = ?1 WHERE account_id = ?2",
        rusqlite::params![i64::from(hue), account_id],
    )
    .map_err(|e| CoreError::Internal(format!("could not set hue_index: {e}")))?;
    Ok(())
}

/// Backfill a `NULL` `provider` for a legacy account row with an inferred tag
/// (Story 2.5). Idempotent: a row that already has a provider is left untouched
/// (the `UPDATE ... WHERE provider IS NULL` guard makes a second call a no-op).
/// The caller performs the inference (stored-session shape + homeserver host);
/// this only persists it once so the inference never runs again.
pub fn backfill_provider(
    data_dir: &Path,
    account_id: &str,
    provider: &str,
) -> Result<(), CoreError> {
    let conn = open(data_dir)?;
    conn.execute(
        "UPDATE accounts SET provider = ?1 WHERE account_id = ?2 AND provider IS NULL",
        rusqlite::params![provider, account_id],
    )
    .map_err(|e| CoreError::Internal(format!("could not backfill provider: {e}")))?;
    Ok(())
}

/// Delete an account row by id. Idempotent — deleting a missing row is not an
/// error, so this is safe to call from the login rollback path.
pub fn delete_account(data_dir: &Path, account_id: &str) -> Result<(), CoreError> {
    let conn = open(data_dir)?;
    conn.execute(
        "DELETE FROM accounts WHERE account_id = ?1",
        rusqlite::params![account_id],
    )
    .map_err(|e| CoreError::Internal(format!("could not delete account row: {e}")))?;
    // Drop any pins the signed-out account owned (Story 4.3): a pin has no meaning
    // once its account is gone. Idempotent — an account with no pins deletes zero.
    conn.execute(
        "DELETE FROM pins WHERE account_id = ?1",
        rusqlite::params![account_id],
    )
    .map_err(|e| CoreError::Internal(format!("could not delete account pins: {e}")))?;
    // Drop any composer drafts the signed-out account owned (Story 7.1): a draft has
    // no meaning once its account is gone, leaving no orphaned draft or inbox marker.
    // Idempotent — an account with no drafts deletes zero.
    conn.execute(
        "DELETE FROM drafts WHERE account_id = ?1",
        rusqlite::params![account_id],
    )
    .map_err(|e| CoreError::Internal(format!("could not delete account drafts: {e}")))?;
    // Which of its chats were read in Incognito names each of those rooms.
    conn.execute(
        "DELETE FROM chat_incognito WHERE account_id = ?1",
        rusqlite::params![account_id],
    )
    .map_err(|e| CoreError::Internal(format!("could not delete account incognito: {e}")))?;
    // Drop any held-send outbox rows the signed-out account owned (Story 8.3): a held
    // send has no meaning once its account is gone. Idempotent — an account with no
    // held sends deletes zero.
    drop(conn);
    delete_held_of(data_dir, account_id)?;
    Ok(())
}

/// List every account row in the registry, in insertion order.
///
/// Returns an empty vector when the registry has no rows (a cold, never-signed-in
/// install). Used by the session-restore path to find a persisted account.
pub fn list_accounts(data_dir: &Path) -> Result<Vec<AccountRow>, CoreError> {
    let conn = open(data_dir)?;
    let mut stmt = conn
        .prepare(
            "SELECT account_id, user_id, homeserver_url, device_id, created_ts, hue_index, provider \
             FROM accounts ORDER BY created_ts ASC",
        )
        .map_err(|e| CoreError::Internal(format!("could not prepare account list: {e}")))?;
    let rows = stmt
        .query_map([], |r| {
            Ok(AccountRow {
                account_id: r.get(0)?,
                user_id: r.get(1)?,
                homeserver_url: r.get(2)?,
                device_id: r.get(3)?,
                created_ts: r.get(4)?,
                hue_index: r.get::<_, Option<i64>>(5)?.map(|h| h as u8),
                provider: r.get::<_, Option<String>>(6)?,
            })
        })
        .map_err(|e| CoreError::Internal(format!("could not query account list: {e}")))?;
    let mut accounts = Vec::new();
    for row in rows {
        accounts.push(
            row.map_err(|e| CoreError::Internal(format!("could not read account row: {e}")))?,
        );
    }
    Ok(accounts)
}

/// The homeserver of `account_id`, read without writing anything: `None`
/// when there is no `keeper.db` in `data_dir` or no such account. The
/// notification extension reads it this way — it is a second process beside
/// the app, so it neither creates the registry nor runs [`open`]'s
/// migrations (98.1).
pub fn homeserver_of_existing(
    data_dir: &Path,
    account_id: &str,
) -> Result<Option<String>, CoreError> {
    let path = db_path(data_dir);
    if !path.is_file() {
        return Ok(None);
    }
    let conn = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| CoreError::Internal(format!("could not read keeper.db: {e}")))?;
    conn.busy_timeout(BUSY_TIMEOUT)
        .map_err(|e| CoreError::Internal(format!("could not set busy timeout: {e}")))?;
    match conn.query_row(
        "SELECT homeserver_url FROM accounts WHERE account_id = ?1",
        rusqlite::params![account_id],
        |r| r.get::<_, String>(0),
    ) {
        Ok(url) => Ok(Some(url)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(CoreError::Internal(format!(
            "could not read the account row: {e}"
        ))),
    }
}

/// Fetch a single account row by id, if present.
pub fn get_account(data_dir: &Path, account_id: &str) -> Result<Option<AccountRow>, CoreError> {
    let conn = open(data_dir)?;
    let row = conn
        .query_row(
            "SELECT account_id, user_id, homeserver_url, device_id, created_ts, hue_index, provider \
             FROM accounts WHERE account_id = ?1",
            rusqlite::params![account_id],
            |r| {
                Ok(AccountRow {
                    account_id: r.get(0)?,
                    user_id: r.get(1)?,
                    homeserver_url: r.get(2)?,
                    device_id: r.get(3)?,
                    created_ts: r.get(4)?,
                    hue_index: r.get::<_, Option<i64>>(5)?.map(|h| h as u8),
                    provider: r.get::<_, Option<String>>(6)?,
                })
            },
        )
        .map(Some)
        .or_else(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            other => Err(CoreError::Internal(format!(
                "could not read account row: {other}"
            ))),
        })?;
    Ok(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// R10914-06: a mode the same source holds wins over the old switches in
    /// any order — not only because today's callers sort `agents.show_*`
    /// before `agents.view_mode`.
    #[test]
    fn a_held_view_mode_wins_over_the_old_switches_in_either_order() {
        let mode_first = vec![
            ("agents.view_mode".to_owned(), "normal".to_owned()),
            ("agents.show_details".to_owned(), "1".to_owned()),
        ];
        let mode_last: Vec<_> = mode_first.iter().rev().cloned().collect();
        for entries in [mode_first, mode_last] {
            assert_eq!(
                retire_keys(entries.clone()),
                vec![("agents.view_mode".to_owned(), "normal".to_owned())],
                "{entries:?}"
            );
        }
    }

    #[test]
    fn service_file_names_default_corrupt_and_normalized_round_trip() {
        let dir = temp_dir();
        let defaults = keeper_notes::service_files::DEFAULT_SERVICE_FILE_NAMES.map(str::to_owned);
        assert_eq!(get_service_file_names(&dir).expect("default"), defaults);
        for raw in ["{not-json", "[1]", "null"] {
            set_setting(&dir, NOTES_SERVICE_FILE_NAMES_KEY, raw).expect("seed corrupt");
            assert_eq!(get_service_file_names(&dir).expect("fallback"), defaults);
        }
        let names = [
            " Log.MD ",
            "log.md",
            "",
            "   ",
            "docs/log.md",
            "docs\\log.md",
            "Agents.md",
        ]
        .map(str::to_owned);
        set_service_file_names(&dir, &names).expect("set names");
        assert_eq!(
            get_service_file_names(&dir).expect("read names"),
            ["log.md", "agents.md"]
        );
        set_service_file_names(&dir, &[]).expect("empty names");
        assert!(get_service_file_names(&dir).expect("read empty").is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hide_service_files_defaults_on_and_remembers_both_choices() {
        let dir = temp_dir();
        assert!(get_hide_service_files(&dir).expect("default"));
        set_hide_service_files(&dir, false).expect("show");
        assert!(!get_hide_service_files(&dir).expect("reopen hidden setting"));
        set_hide_service_files(&dir, true).expect("hide");
        assert!(get_hide_service_files(&dir).expect("reopen hidden setting"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn embedding_model_round_trips_and_clears_to_words_only() {
        let dir = temp_dir();
        assert_eq!(get_embedding_model(&dir).expect("default"), None);
        let model = EmbeddingModel {
            provider: "local".into(),
            model: "bge-m3".into(),
        };
        set_embedding_model(&dir, Some(model.clone())).expect("choose");
        assert_eq!(get_embedding_model(&dir).expect("read"), Some(model));
        set_embedding_model(&dir, None).expect("clear");
        assert_eq!(get_embedding_model(&dir).expect("cleared"), None);
        set_setting(&dir, NOTES_EMBEDDING_MODEL_KEY, "{bad").expect("corrupt");
        assert_eq!(get_embedding_model(&dir).expect("corrupt fallback"), None);
        for (provider, model) in [("", "m"), ("p", " \n"), (" ", "")] {
            let blank = EmbeddingModel {
                provider: provider.into(),
                model: model.into(),
            };
            set_setting(
                &dir,
                NOTES_EMBEDDING_MODEL_KEY,
                &serde_json::to_string(&blank).expect("json"),
            )
            .expect("raw blank");
            assert_eq!(get_embedding_model(&dir).expect("blank read"), None);
            set_embedding_model(&dir, Some(blank)).expect("blank write");
            assert_eq!(get_embedding_model(&dir).expect("blank roundtrip"), None);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A scratch directory no other test can land in.
    ///
    /// The pid plus a nanosecond stamp is NOT enough: two test threads that ask
    /// inside the same clock tick get the same name, open the same SQLite file,
    /// and then fail on whichever collision they reach first — a duplicate
    /// migration column or a UNIQUE violation on a fixture inserted twice. Both
    /// were observed on macOS under `cargo test --workspace`. The process-wide
    /// counter is what makes the name unique per CALL, the way
    /// `recording.rs`'s helper already does it.
    fn temp_dir() -> PathBuf {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "keeper-registry-test-{}-{}-{n}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        dir
    }

    #[test]
    fn insert_read_back_and_delete_round_trip() {
        let dir = temp_dir();

        insert_account(
            &dir,
            "01ARZ3NDEKTSV4RRFFQ69G5FAV",
            "@alice:example.org",
            "https://matrix.example.org/",
            "DEVID123",
            1_720_000_000_000,
            0,
            "password",
        )
        .expect("insert should succeed");

        let row = get_account(&dir, "01ARZ3NDEKTSV4RRFFQ69G5FAV")
            .expect("read should succeed")
            .expect("row should exist");
        assert_eq!(row.user_id, "@alice:example.org");
        assert_eq!(row.homeserver_url, "https://matrix.example.org/");
        assert_eq!(row.device_id, "DEVID123");
        assert_eq!(row.created_ts, 1_720_000_000_000);
        assert_eq!(row.hue_index, Some(0));
        assert_eq!(row.provider.as_deref(), Some("password"));

        delete_account(&dir, "01ARZ3NDEKTSV4RRFFQ69G5FAV").expect("delete should succeed");
        let gone = get_account(&dir, "01ARZ3NDEKTSV4RRFFQ69G5FAV").expect("read after delete");
        assert!(gone.is_none(), "row should be gone after delete");

        // Cleanup best-effort.
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_missing_row_is_not_an_error() {
        let dir = temp_dir();
        // No insert; deleting a non-existent row must succeed (rollback safety).
        delete_account(&dir, "does-not-exist").expect("delete of missing row should be ok");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_accounts_empty_then_returns_inserted_rows() {
        let dir = temp_dir();

        // Empty registry lists nothing.
        let empty = list_accounts(&dir).expect("list on empty registry");
        assert!(empty.is_empty(), "fresh registry should list no accounts");

        insert_account(
            &dir,
            "01ARZ3NDEKTSV4RRFFQ69G5FAV",
            "@alice:example.org",
            "https://matrix.example.org/",
            "DEVID123",
            1,
            0,
            "password",
        )
        .expect("insert first");
        insert_account(
            &dir,
            "01BX5ZZKBKACTAV9WEVGEMMVRZ",
            "@bob:example.org",
            "https://matrix.example.org/",
            "DEVID456",
            2,
            1,
            "oidc",
        )
        .expect("insert second");

        let rows = list_accounts(&dir).expect("list two rows");
        assert_eq!(rows.len(), 2);
        // Ordered by created_ts ascending.
        assert_eq!(rows[0].account_id, "01ARZ3NDEKTSV4RRFFQ69G5FAV");
        assert_eq!(rows[0].user_id, "@alice:example.org");
        assert_eq!(rows[1].account_id, "01BX5ZZKBKACTAV9WEVGEMMVRZ");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn choose_hue_picks_lowest_unused_then_wraps_when_full() {
        // Lowest unused with a gap.
        assert_eq!(choose_hue_index(&[0, 1, 3], 3), 2);
        // Empty registry → 0.
        assert_eq!(choose_hue_index(&[], 0), 0);
        // All eight in use → total_count % 8 (9 accounts → hue 1).
        assert_eq!(choose_hue_index(&[0, 1, 2, 3, 4, 5, 6, 7], 9), 1);
    }

    #[test]
    fn next_hue_index_assigns_lowest_unused_across_inserts() {
        let dir = temp_dir();
        // Fresh registry → hue 0.
        assert_eq!(next_hue_index(&dir).expect("next"), 0);
        insert_account(
            &dir,
            "a",
            "@a:e.org",
            "https://e.org/",
            "D",
            1,
            0,
            "password",
        )
        .expect("insert a");
        // hue 0 in use → next is 1.
        assert_eq!(next_hue_index(&dir).expect("next"), 1);
        insert_account(&dir, "b", "@b:e.org", "https://e.org/", "D", 2, 1, "oidc")
            .expect("insert b");
        assert_eq!(next_hue_index(&dir).expect("next"), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hue_assignment_reuses_freed_index_after_removal() {
        let dir = temp_dir();
        insert_account(
            &dir,
            "a",
            "@a:e.org",
            "https://e.org/",
            "D",
            1,
            0,
            "password",
        )
        .expect("insert a");
        insert_account(&dir, "b", "@b:e.org", "https://e.org/", "D", 2, 1, "oidc")
            .expect("insert b");
        // Free hue 0.
        delete_account(&dir, "a").expect("delete a");
        // The lowest unused is now 0 again.
        assert_eq!(next_hue_index(&dir).expect("next"), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migration_adds_hue_column_to_legacy_table_without_dropping_rows() {
        let dir = temp_dir();
        std::fs::create_dir_all(&dir).expect("create dir");
        // Create a pre-hue `accounts` table and a row, exactly as an Epic 1
        // install would have on disk (no hue_index column).
        {
            let conn = Connection::open(db_path(&dir)).expect("open legacy db");
            conn.execute(
                "CREATE TABLE accounts(\
                    account_id TEXT PRIMARY KEY, \
                    user_id TEXT NOT NULL, \
                    homeserver_url TEXT NOT NULL, \
                    device_id TEXT NOT NULL, \
                    created_ts INTEGER NOT NULL\
                )",
                [],
            )
            .expect("create legacy table");
            conn.execute(
                "INSERT INTO accounts(account_id, user_id, homeserver_url, device_id, created_ts) \
                 VALUES ('legacy', '@old:e.org', 'https://e.org/', 'DEV', 1)",
                [],
            )
            .expect("insert legacy row");
        }

        // The next `open` (via list) migrates in place: the legacy row survives
        // with a NULL hue.
        let rows = list_accounts(&dir).expect("list after migration");
        assert_eq!(rows.len(), 1, "legacy row must survive migration");
        assert_eq!(rows[0].account_id, "legacy");
        assert_eq!(rows[0].hue_index, None, "legacy row hue starts NULL");

        // Backfill assigns the next hue and is idempotent.
        let hue = backfill_hue_index(&dir, "legacy").expect("backfill");
        assert_eq!(hue, 0);
        let again = backfill_hue_index(&dir, "legacy").expect("backfill idempotent");
        assert_eq!(again, 0);
        let row = get_account(&dir, "legacy")
            .expect("get")
            .expect("row present");
        assert_eq!(row.hue_index, Some(0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migration_adds_provider_column_to_legacy_table_without_dropping_rows() {
        let dir = temp_dir();
        std::fs::create_dir_all(&dir).expect("create dir");
        // Create a pre-provider `accounts` table (it has hue_index but no
        // provider) and a row, as a Story-2.1/2.4 install would have on disk.
        {
            let conn = Connection::open(db_path(&dir)).expect("open legacy db");
            conn.execute(
                "CREATE TABLE accounts(\
                    account_id TEXT PRIMARY KEY, \
                    user_id TEXT NOT NULL, \
                    homeserver_url TEXT NOT NULL, \
                    device_id TEXT NOT NULL, \
                    created_ts INTEGER NOT NULL, \
                    hue_index INTEGER\
                )",
                [],
            )
            .expect("create legacy table");
            conn.execute(
                "INSERT INTO accounts(account_id, user_id, homeserver_url, device_id, created_ts, hue_index) \
                 VALUES ('legacy', '@old:e.org', 'https://matrix.beeper.com/', 'DEV', 1, 0)",
                [],
            )
            .expect("insert legacy row");
        }

        // The next `open` (via list) migrates in place: the legacy row survives
        // with a NULL provider.
        let rows = list_accounts(&dir).expect("list after migration");
        assert_eq!(rows.len(), 1, "legacy row must survive migration");
        assert_eq!(rows[0].account_id, "legacy");
        assert_eq!(rows[0].provider, None, "legacy row provider starts NULL");

        // Backfill persists the inferred tag and is idempotent.
        backfill_provider(&dir, "legacy", "beeper").expect("backfill");
        let row = get_account(&dir, "legacy")
            .expect("get")
            .expect("row present");
        assert_eq!(row.provider.as_deref(), Some("beeper"));
        // A second call with a different value is a no-op (WHERE provider IS NULL).
        backfill_provider(&dir, "legacy", "password").expect("backfill idempotent");
        let row = get_account(&dir, "legacy")
            .expect("get")
            .expect("row present");
        assert_eq!(
            row.provider.as_deref(),
            Some("beeper"),
            "backfill must not overwrite an already-tagged provider"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn setting_roundtrip_and_overwrite() {
        let dir = temp_dir();
        // Unset key reads as None.
        assert_eq!(
            get_setting(&dir, "sdk_encryption").expect("get unset"),
            None
        );
        // Write then read back.
        set_setting(&dir, "sdk_encryption", "on").expect("set on");
        assert_eq!(
            get_setting(&dir, "sdk_encryption").expect("get on"),
            Some("on".to_owned())
        );
        // Overwrite replaces the value (ON CONFLICT DO UPDATE).
        set_setting(&dir, "sdk_encryption", "off").expect("set off");
        assert_eq!(
            get_setting(&dir, "sdk_encryption").expect("get off"),
            Some("off".to_owned())
        );
        // An unrelated key is independent.
        assert_eq!(get_setting(&dir, "other").expect("get other"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dnd_global_defaults_off_and_round_trips() {
        let dir = temp_dir();
        // Absent = off (DND off by default; notifications post normally).
        assert!(!get_dnd_global(&dir).expect("get default"));
        set_dnd_global(&dir, true).expect("set on");
        assert!(get_dnd_global(&dir).expect("get on"));
        set_dnd_global(&dir, false).expect("set off");
        assert!(!get_dnd_global(&dir).expect("get off"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn muted_networks_crud_and_idempotent() {
        let dir = temp_dir();
        // Fresh registry mutes nothing.
        assert!(get_muted_networks(&dir).expect("get empty").is_empty());
        assert!(!is_network_muted(&dir, "Telegram").expect("is_muted empty"));

        // Mute two Networks; list is sorted ascending and deduped.
        set_network_muted(&dir, "Telegram", true).expect("mute telegram");
        set_network_muted(&dir, "Signal", true).expect("mute signal");
        // Re-muting is idempotent (no duplicate row via OR IGNORE).
        set_network_muted(&dir, "Telegram", true).expect("re-mute telegram");
        assert_eq!(
            get_muted_networks(&dir).expect("list"),
            vec!["Signal".to_owned(), "Telegram".to_owned()]
        );
        assert!(is_network_muted(&dir, "Telegram").expect("is_muted telegram"));
        assert!(!is_network_muted(&dir, "WhatsApp").expect("is_muted whatsapp"));

        // Unmute is idempotent — clearing an unmuted Network is not an error.
        set_network_muted(&dir, "Telegram", false).expect("unmute telegram");
        set_network_muted(&dir, "Telegram", false).expect("unmute again ok");
        assert_eq!(
            get_muted_networks(&dir).expect("list after unmute"),
            vec!["Signal".to_owned()]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pins_crud_upsert_and_order() {
        let dir = temp_dir();
        // Empty registry has no pins.
        assert!(get_pins(&dir).expect("get empty").is_empty());

        // Insert three pins out of order; get_pins returns them sorted by order asc.
        set_pin(&dir, "acctA", "!r1", 2).expect("set r1");
        set_pin(&dir, "acctA", "!r2", 0).expect("set r2");
        set_pin(&dir, "acctB", "!r3", 1).expect("set r3");
        let pins = get_pins(&dir).expect("list pins");
        assert_eq!(
            pins,
            vec![
                ("acctA".to_owned(), "!r2".to_owned(), 0),
                ("acctB".to_owned(), "!r3".to_owned(), 1),
                ("acctA".to_owned(), "!r1".to_owned(), 2),
            ]
        );

        // Upsert overwrites the stored order for an existing key (no duplicate row).
        set_pin(&dir, "acctA", "!r2", 5).expect("re-set r2");
        let pins = get_pins(&dir).expect("list after upsert");
        assert_eq!(pins.len(), 3, "upsert must not add a row");
        // r2 now sorts last (order 5).
        assert_eq!(
            pins.last().expect("last"),
            &("acctA".to_owned(), "!r2".to_owned(), 5)
        );

        // Remove is idempotent. After the upsert the order is r3(1), r2(5), so
        // removing r1 leaves [r3, r2] in ascending-order sequence.
        remove_pin(&dir, "acctA", "!r1").expect("remove r1");
        remove_pin(&dir, "acctA", "!r1").expect("remove missing r1 is ok");
        let ids: Vec<String> = get_pins(&dir)
            .expect("list")
            .into_iter()
            .map(|(_, r, _)| r)
            .collect();
        assert_eq!(ids, vec!["!r3".to_owned(), "!r2".to_owned()]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reorder_pins_rewrites_every_position_to_the_given_contiguous_sequence() {
        let dir = temp_dir();
        set_pin(&dir, "acctA", "!r1", 7).expect("pin r1");
        set_pin(&dir, "acctB", "!r2", 3).expect("pin r2");

        // The caller's order is authoritative — including a ref that is not pinned
        // yet (upserted, like `set_pin`) — and lands as contiguous 0..n.
        reorder_pins(
            &dir,
            &[
                ("acctB".to_owned(), "!r2".to_owned()),
                ("acctA".to_owned(), "!r3".to_owned()),
                ("acctA".to_owned(), "!r1".to_owned()),
            ],
        )
        .expect("reorder");
        assert_eq!(
            get_pins(&dir).expect("list after reorder"),
            vec![
                ("acctB".to_owned(), "!r2".to_owned(), 0),
                ("acctA".to_owned(), "!r3".to_owned(), 1),
                ("acctA".to_owned(), "!r1".to_owned(), 2),
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_reorder_that_fails_partway_leaves_no_position_rewritten() {
        let dir = temp_dir();
        set_pin(&dir, "acctA", "!r1", 0).expect("pin r1");
        set_pin(&dir, "acctA", "!r2", 1).expect("pin r2");

        // Abort the rewrite on its middle row, standing in for the disk error or
        // kill this transaction exists for: the first row is already written by
        // then, so a sequence that committed row-by-row would strand `!r2` at 0
        // next to `!r1` at 0 — a duplicated order describing nothing the user asked
        // for. `!r3` is not pinned yet, so the abort lands on a plain INSERT.
        let conn = open(&dir).expect("open to arm the failure");
        conn.execute_batch(
            "CREATE TRIGGER reorder_fails BEFORE INSERT ON pins WHEN NEW.room_id = '!r3' \
             BEGIN SELECT RAISE(ABORT, 'injected reorder failure'); END",
        )
        .expect("arm the failure");
        drop(conn);

        let outcome = reorder_pins(
            &dir,
            &[
                ("acctA".to_owned(), "!r2".to_owned()),
                ("acctA".to_owned(), "!r3".to_owned()),
                ("acctA".to_owned(), "!r1".to_owned()),
            ],
        );
        assert!(
            outcome.is_err(),
            "a rewrite that could not complete must be reported, never swallowed"
        );
        assert_eq!(
            get_pins(&dir).expect("list after the failed reorder"),
            vec![
                ("acctA".to_owned(), "!r1".to_owned(), 0),
                ("acctA".to_owned(), "!r2".to_owned(), 1),
            ],
            "the previous order must survive whole — no half-applied positions"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_account_drops_its_pins() {
        let dir = temp_dir();
        set_pin(&dir, "acctA", "!r1", 0).expect("pin A r1");
        set_pin(&dir, "acctA", "!r2", 1).expect("pin A r2");
        set_pin(&dir, "acctB", "!r3", 2).expect("pin B r3");

        delete_account(&dir, "acctA").expect("delete acctA");
        let pins = get_pins(&dir).expect("list after account delete");
        // Only acctB's pin survives.
        assert_eq!(pins, vec![("acctB".to_owned(), "!r3".to_owned(), 2)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The accounts a test's drafts are of: an account that is not there keeps none.
    fn signed_in(dir: &Path, accounts: &[&str]) {
        for (n, account) in accounts.iter().enumerate() {
            let user = format!("@{account}:example.org");
            let created = i64::try_from(n).expect("a few");
            insert_account(
                dir,
                account,
                &user,
                "https://example.org",
                "DEV",
                created,
                0,
                "password",
            )
            .expect("account");
        }
    }

    /// Each file of keeper-core that opens a database to write it has what it deletes
    /// overwritten, but for those that hold no word a person or a program wrote for
    /// somebody: they are named here, with what they hold.
    #[test]
    fn every_writer_of_words_overwrites_them() {
        const OTHERS: [&str; 2] = [
            "keeper-sessions/index.rs",     // an index made of a zone's own files
            "keeper-notes/search_index.rs", // an index made of a drive's own notes
        ];
        let mut sources = crate::forges::testing::sources();
        for sibling in [
            "keeper-notes",
            "keeper-agents",
            "keeper-recordings",
            "keeper-sessions",
            "keeper-matrix",
            "keeper-hq-client",
            "keeper-oidc",
            "keeper-telemetry",
            "keeper-document",
            "keeper-recorder",
        ] {
            let dir =
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../{sibling}/src"));
            assert!(dir.is_dir(), "expected {}", dir.display());
            sources.extend(crate::forges::testing::sources_in(&dir, sibling));
        }
        let mut writers = 0;
        for (name, code) in sources {
            if !code.contains("Connection::open(") || OTHERS.contains(&&*name) {
                continue;
            }
            writers += 1;
            assert!(
                code.contains("overwrites_what_it_deletes("),
                "{name} opens a database and does not overwrite what it deletes"
            );
        }
        assert!(writers >= 6, "the scan still finds them: {writers}");
    }

    /// A signed-out account is in no table any more, whichever keeps something by
    /// account: each one there is gets a row of it, made of the table's own columns.
    #[test]
    fn a_signed_out_account_is_in_no_table() {
        let dir = temp_dir();
        signed_in(&dir, &["gone", "kept"]);
        let conn = open(&dir).expect("keeper.db");
        let names = |sql: &str| -> Vec<String> {
            let mut asked = conn.prepare(sql).expect("a query");
            let rows = asked.query_map([], |row| row.get(0)).expect("rows");
            rows.map(|row| row.expect("a name")).collect()
        };
        let mut by_account = names("SELECT name FROM sqlite_master WHERE type = 'table'");
        by_account.retain(|table| {
            let columns = names(&format!("SELECT name FROM pragma_table_info('{table}')"));
            columns.iter().any(|column| column == "account_id")
        });
        assert!(by_account.len() >= 6, "{by_account:?}");
        let count = |table: &str, account: &str| -> i64 {
            let sql = format!("SELECT COUNT(*) FROM {table} WHERE account_id = ?1");
            conn.query_row(&sql, [account], |row| row.get(0))
                .expect("a count")
        };
        for table in by_account.iter().filter(|table| *table != "accounts") {
            let columns = names(&format!("SELECT name FROM pragma_table_info('{table}')"));
            for account in ["gone", "kept"] {
                let held = columns.iter().map(|column| match column.as_str() {
                    "account_id" => format!("'{account}'"),
                    "id" => format!("'{table}-{account}'"),
                    _ => "'1'".to_owned(),
                });
                let held = held.collect::<Vec<_>>().join(", ");
                let row = format!(
                    "INSERT INTO {table}({}) VALUES ({held})",
                    columns.join(", ")
                );
                conn.execute(&row, []).expect("a row");
            }
        }
        delete_account(&dir, "gone").expect("signed out");
        for table in &by_account {
            assert_eq!(count(table, "gone"), 0, "{table}");
            assert_eq!(count(table, "kept"), 1, "{table}");
        }
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What was deleted is in no file of the folder any more, not even as bytes
    /// nobody points at: a draft and a held message of an account that signed out.
    #[test]
    fn what_a_signed_out_account_did_not_send_is_overwritten() {
        let dir = temp_dir();
        signed_in(&dir, &["acctA"]);
        let unsent = ["the draft of a letter", "an answer nobody undid"];
        set_draft(&dir, "acctA", "!r:example.org", unsent[0], 1).expect("draft");
        let row = OutboxRow {
            id: "held".to_owned(),
            account_id: "acctA".to_owned(),
            room_id: "!r:example.org".to_owned(),
            body: unsent[1].to_owned(),
            held_at_ts: 1,
            dispatch_at_ts: 2,
            kind: MessageKind::Text,
            line: Some(unsent[1].to_owned()),
            reply_to: None,
            attachment: None,
            thread_root: None,
            stuck: None,
        };
        insert_held(&dir, &row).expect("held");
        delete_account(&dir, "acctA").expect("signed out");
        for file in std::fs::read_dir(&dir).expect("the folder").flatten() {
            let held = std::fs::read(file.path()).expect("a file");
            let held = String::from_utf8_lossy(&held);
            for words in unsent {
                assert!(!held.contains(words), "{words:?} in {:?}", file.path());
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Companion E05 S2: a composer that goes with its account saves as it goes. What
    /// the sign-out deleted does not come back, nor does an account that was never here.
    #[test]
    fn an_account_that_is_not_there_keeps_no_draft() {
        let dir = temp_dir();
        assert!(set_draft(&dir, "acctA", "!r1", "too early", 1).is_err());
        signed_in(&dir, &["acctA", "acctB"]);
        set_draft(&dir, "acctA", "!r1", "written here", 2).expect("kept");
        delete_account(&dir, "acctA").expect("signed out");
        assert!(set_draft(&dir, "acctA", "!r1", "written here", 3).is_err());
        assert_eq!(get_draft(&dir, "acctA", "!r1").expect("read"), None);
        assert!(list_drafts(&dir).expect("list").is_empty());
        set_draft(&dir, "acctB", "!r1", "another's", 4).expect("kept");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn drafts_crud_roundtrip_and_upsert() {
        let dir = temp_dir();
        signed_in(&dir, &["acctA", "acctB"]);
        // Absent draft reads as None; list is empty.
        assert_eq!(get_draft(&dir, "acctA", "!r1").expect("get absent"), None);
        assert!(list_drafts(&dir).expect("list empty").is_empty());

        // Write then read back.
        set_draft(&dir, "acctA", "!r1", "half a message", 100).expect("set r1");
        assert_eq!(
            get_draft(&dir, "acctA", "!r1").expect("get r1"),
            Some("half a message".to_owned())
        );

        // Upsert overwrites the stored body (no duplicate row).
        set_draft(&dir, "acctA", "!r1", "revised message", 200).expect("re-set r1");
        assert_eq!(
            get_draft(&dir, "acctA", "!r1").expect("get r1 after upsert"),
            Some("revised message".to_owned())
        );
        assert_eq!(
            list_drafts(&dir).expect("list after upsert").len(),
            1,
            "upsert must not add a row"
        );

        // Idempotent delete: removing twice is not an error, and the draft is gone.
        delete_draft(&dir, "acctA", "!r1").expect("delete r1");
        delete_draft(&dir, "acctA", "!r1").expect("delete missing r1 is ok");
        assert_eq!(
            get_draft(&dir, "acctA", "!r1").expect("get after delete"),
            None
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Companion E05 S2: text put back where another window's message took it away, and
    /// nowhere else.
    #[test]
    fn a_draft_is_kept_only_where_there_is_none() {
        let dir = temp_dir();
        assert!(keep_draft(&dir, "acctA", "!r1", "nobody's", 1).is_err());
        signed_in(&dir, &["acctA"]);
        let kept = || get_draft(&dir, "acctA", "!r1").expect("read");
        keep_draft(&dir, "acctA", "!r1", "stood here", 1).expect("kept");
        assert_eq!(kept().as_deref(), Some("stood here"));
        keep_draft(&dir, "acctA", "!r1", "not this", 2).expect("left");
        assert_eq!(kept().as_deref(), Some("stood here"));
        set_draft(&dir, "acctA", "!r1", "written since", 3).expect("saved");
        assert_eq!(kept().as_deref(), Some("written since"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Companion E05 S5: a window that sent its text takes that away, however long it
    /// was, and never what another window wrote there since.
    #[test]
    fn a_window_deletes_only_its_own_draft() {
        let dir = temp_dir();
        signed_in(&dir, &["acctA"]);
        let kept = || get_draft(&dir, "acctA", "!r1").expect("read");
        let deletes = |own: &[&str]| {
            let own: Vec<_> = own.iter().map(|text| (*text).to_owned()).collect();
            delete_own_draft(&dir, "acctA", "!r1", &own).expect("answered")
        };
        assert!(!deletes(&["mine"]), "nothing is there");
        set_draft(&dir, "acctA", "!r1", "theirs", 1).expect("saved");
        for own in [&[][..], &["mine", "their", "theirs!"]] {
            assert!(deletes(own));
            assert_eq!(kept().as_deref(), Some("theirs"));
        }
        let long = "x".repeat(MAX_DRAFT_BODY_CHARS + 9);
        for mine in ["mine", "it's \"mine\" \u{1f600}\n", long.as_str()] {
            set_draft(&dir, "acctA", "!r1", mine, 2).expect("saved");
            assert!(!deletes(&["older", mine]));
            assert_eq!(kept(), None);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_drafts_spans_accounts() {
        let dir = temp_dir();
        signed_in(&dir, &["acctA", "acctB"]);
        set_draft(&dir, "acctA", "!r1", "a1", 1).expect("set A r1");
        set_draft(&dir, "acctA", "!r2", "a2", 2).expect("set A r2");
        set_draft(&dir, "acctB", "!r3", "b3", 3).expect("set B r3");

        let mut keys = list_drafts(&dir).expect("list across accounts");
        keys.sort();
        assert_eq!(
            keys,
            vec![
                ("acctA".to_owned(), "!r1".to_owned()),
                ("acctA".to_owned(), "!r2".to_owned()),
                ("acctB".to_owned(), "!r3".to_owned()),
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn incognito_global_round_trips_and_defaults_off() {
        let dir = temp_dir();
        // Absent global setting defaults off (Incognito off by default).
        assert!(!get_incognito_global(&dir).expect("get absent global"));
        set_incognito_global(&dir, true).expect("set global on");
        assert!(get_incognito_global(&dir).expect("get global on"));
        set_incognito_global(&dir, false).expect("set global off");
        assert!(!get_incognito_global(&dir).expect("get global off"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn notify_previews_round_trips_and_defaults_on() {
        let dir = temp_dir();
        // Absent setting defaults ON (previews enabled by default, Story 10.1).
        assert!(get_notify_previews(&dir).expect("get absent previews"));
        set_notify_previews(&dir, false).expect("set previews off");
        assert!(!get_notify_previews(&dir).expect("get previews off"));
        set_notify_previews(&dir, true).expect("set previews on");
        assert!(get_notify_previews(&dir).expect("get previews on"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn global_hotkey_defaults_and_round_trips() {
        let dir = temp_dir();
        // Absent setting reads the default accelerator (Story 9.4).
        assert_eq!(
            get_global_hotkey(&dir).expect("get absent hotkey"),
            DEFAULT_GLOBAL_HOTKEY
        );
        // Set then read back an opaque accelerator string (core never parses it).
        set_global_hotkey(&dir, "Control+Shift+K").expect("set hotkey");
        assert_eq!(
            get_global_hotkey(&dir).expect("get set hotkey"),
            "Control+Shift+K"
        );
        // Overwrite replaces the stored accelerator.
        set_global_hotkey(&dir, DEFAULT_GLOBAL_HOTKEY).expect("reset hotkey");
        assert_eq!(
            get_global_hotkey(&dir).expect("get reset hotkey"),
            DEFAULT_GLOBAL_HOTKEY
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recording_hotkey_defaults_unset_and_round_trips() {
        let dir = temp_dir();
        // Absent setting reads the empty string — unset by default (Story 20.4),
        // never the summon default chord.
        assert_eq!(get_recording_hotkey(&dir).expect("get absent hotkey"), "");
        // Set then read back an opaque accelerator string (core never parses it).
        set_recording_hotkey(&dir, "Control+Alt+R").expect("set hotkey");
        assert_eq!(
            get_recording_hotkey(&dir).expect("get set hotkey"),
            "Control+Alt+R"
        );
        // Overwrite replaces the stored accelerator.
        set_recording_hotkey(&dir, "Control+Shift+R").expect("overwrite hotkey");
        assert_eq!(
            get_recording_hotkey(&dir).expect("get overwritten hotkey"),
            "Control+Shift+R"
        );
        // Persisting the empty string clears the binding back to unset.
        set_recording_hotkey(&dir, "").expect("clear hotkey");
        assert_eq!(get_recording_hotkey(&dir).expect("get cleared hotkey"), "");
        // The independent summon binding is untouched throughout.
        assert_eq!(
            get_global_hotkey(&dir).expect("summon binding untouched"),
            DEFAULT_GLOBAL_HOTKEY
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn capture_hotkey_is_a_third_independent_binding() {
        let dir = temp_dir();
        // Unset by default, like the recording chord and unlike the summon one.
        assert_eq!(get_capture_hotkey(&dir).expect("get absent hotkey"), "");
        set_capture_hotkey(&dir, "Control+Alt+K").expect("set hotkey");
        assert_eq!(
            get_capture_hotkey(&dir).expect("get set hotkey"),
            "Control+Alt+K"
        );
        // The empty string clears it back to unset.
        set_capture_hotkey(&dir, "").expect("clear hotkey");
        assert_eq!(get_capture_hotkey(&dir).expect("get cleared hotkey"), "");
        // Neither of the other two bindings moved — three keys, three chords.
        set_capture_hotkey(&dir, "Control+Alt+K").expect("set hotkey again");
        assert_eq!(get_recording_hotkey(&dir).expect("recording untouched"), "");
        assert_eq!(
            get_global_hotkey(&dir).expect("summon untouched"),
            DEFAULT_GLOBAL_HOTKEY
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn voice_hotkey_is_a_fourth_independent_binding() {
        let dir = temp_dir();
        // Unset by default, like the recording and capture chords.
        assert_eq!(get_voice_hotkey(&dir).expect("get absent hotkey"), "");
        set_voice_hotkey(&dir, "Control+Alt+V").expect("set hotkey");
        assert_eq!(
            get_voice_hotkey(&dir).expect("get set hotkey"),
            "Control+Alt+V"
        );
        // The empty string clears it back to unset.
        set_voice_hotkey(&dir, "").expect("clear hotkey");
        assert_eq!(get_voice_hotkey(&dir).expect("get cleared hotkey"), "");
        // None of the other three bindings moved — four keys, four chords.
        set_voice_hotkey(&dir, "Control+Alt+V").expect("set hotkey again");
        assert_eq!(get_capture_hotkey(&dir).expect("capture untouched"), "");
        assert_eq!(get_recording_hotkey(&dir).expect("recording untouched"), "");
        assert_eq!(
            get_global_hotkey(&dir).expect("summon untouched"),
            DEFAULT_GLOBAL_HOTKEY
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn active_vault_is_absent_until_chosen_and_blank_reads_as_absent() {
        let dir = temp_dir();
        assert_eq!(get_active_vault(&dir).expect("get absent vault"), None);
        set_active_vault(&dir, "vault-1").expect("set vault");
        assert_eq!(
            get_active_vault(&dir).expect("get set vault").as_deref(),
            Some("vault-1")
        );
        // Clearing the selection reads as "nothing chosen", not as a vault whose
        // id happens to be blank — the shell must fall back to a default rather
        // than render an empty surface.
        set_active_vault(&dir, "").expect("clear vault");
        assert_eq!(get_active_vault(&dir).expect("get cleared vault"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ledger_vault_selection_round_trips_and_clears() {
        let dir = temp_dir();
        assert_eq!(get_ledger_vault(&dir).expect("absent"), None);
        set_ledger_vault(&dir, "ledger").expect("choose");
        assert_eq!(
            get_ledger_vault(&dir).expect("read").as_deref(),
            Some("ledger")
        );
        set_ledger_vault(&dir, "").expect("clear");
        assert_eq!(get_ledger_vault(&dir).expect("cleared"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn including_private_notes_is_an_explicit_persisted_choice() {
        let dir = temp_dir();
        assert!(!get_include_private(&dir).expect("default"));
        set_include_private(&dir, true).expect("include");
        assert!(get_include_private(&dir).expect("included"));
        set_include_private(&dir, false).expect("withhold");
        assert!(!get_include_private(&dir).expect("withheld"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_capture_draft_pointer_is_per_window_and_clears_to_absent() {
        let dir = temp_dir();
        // Two keys, because one global slot is the Story 45.15 defect this
        // signature exists to make unrepresentable. Both windows must be able
        // to hold a DIFFERENT note at the same time.
        assert_eq!(
            get_capture_draft(&dir, "draft").expect("get absent draft"),
            None
        );
        let first = CaptureDraft {
            note_id: "01FIRSTNOTE".to_owned(),
            pristine: "# Standup\n\n## Agenda\n".to_owned(),
        };
        let second = CaptureDraft {
            note_id: "01SECONDNOTE".to_owned(),
            pristine: String::new(),
        };
        set_capture_draft(&dir, "draft", Some(&first)).expect("set first");
        set_capture_draft(&dir, "note:v1/n1", Some(&second)).expect("set second");
        assert_eq!(
            get_capture_draft(&dir, "draft").expect("get first"),
            Some(first.clone()),
            "the scaffold is stored verbatim, newlines and all — it is what an \
             untouched draft is compared against"
        );
        assert_eq!(
            get_capture_draft(&dir, "note:v1/n1").expect("get second"),
            Some(second),
            "a second window holds its own note; writing one must not move the other"
        );

        // Tearing off a finished thought clears only the window that finished it.
        set_capture_draft(&dir, "note:v1/n1", None).expect("clear second");
        assert_eq!(
            get_capture_draft(&dir, "note:v1/n1").expect("get cleared"),
            None
        );
        assert_eq!(
            get_capture_draft(&dir, "draft").expect("get first again"),
            Some(first),
            "clearing one window's draft must not tear off another's"
        );
        // The stored spelling of "cleared", not just the answer read back
        // through the same module. The writer and the reader have to agree on
        // it: any other value — `null`, `{}`, a space — reads back as `None`
        // just the same, and would ALSO take the malformed branch and log a
        // warning every single time somebody filed a thought. A warning that
        // fires on the ordinary path is a warning nobody will ever read.
        assert_eq!(
            get_setting(&dir, "notes.capture_draft.note:v1/n1").expect("read the raw row"),
            Some(String::new()),
            "a torn-off page is stored as the empty string, the same clear \
             `set_active_vault` and `set_capture_hotkey` use"
        );

        // A pointer keeper cannot read costs one fresh note, never a refusal:
        // capture that returns an error because a settings row rotted is
        // capture that loses the thought it exists to catch.
        set_setting(&dir, "notes.capture_draft.draft", "{ not json").expect("corrupt");
        assert_eq!(
            get_capture_draft(&dir, "draft").expect("malformed reads as absent"),
            None
        );
        // And so does a pointer that parses but names no note. Built through
        // `to_string` rather than written as a literal: a hand-typed literal
        // that does not match the field naming would take the malformed arm
        // above and pass this assertion for the wrong reason.
        let blank = serde_json::to_string(&CaptureDraft {
            note_id: "  ".to_owned(),
            pristine: "x".to_owned(),
        })
        .expect("serialise blank id");
        set_setting(&dir, "notes.capture_draft.draft", &blank).expect("blank id");
        assert_eq!(
            get_capture_draft(&dir, "draft").expect("blank id reads as absent"),
            None
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_untouched_draft_is_the_scaffold_and_nothing_else() {
        // A capture template (Story 45.16) makes a brand-new draft non-empty,
        // so "is this page blank?" is the wrong question and "does it still say
        // what creation put in it?" is the right one.
        let scaffolded = CaptureDraft {
            note_id: "01SCAFFOLD".to_owned(),
            pristine: "# Standup\n\n## Agenda\n".to_owned(),
        };
        assert!(
            scaffolded.is_untouched("# Standup\n\n## Agenda\n"),
            "the page the template made is a page nobody has written on"
        );
        assert!(
            !scaffolded.is_untouched("# Standup\n\n## Agenda\n- ring the dentist\n"),
            "one line under the scaffold is a thought, and the page is torn off"
        );
        assert!(
            !scaffolded.is_untouched(""),
            "a scaffold somebody deleted is an edit, not a blank page"
        );

        // The round trip through the editor and `notes_save` is entitled to
        // settle a trailing newline nobody typed. Without this, a vault with a
        // capture template would accumulate one untouched note per dismissal.
        assert!(
            scaffolded.is_untouched("# Standup\n\n## Agenda"),
            "a trailing newline that came back different is not writing"
        );
        assert!(
            scaffolded.is_untouched("\n # Standup\n\n## Agenda\n\n\n"),
            "nor is surrounding whitespace at either end"
        );
        // But interior blank lines are: two paragraphs a person separated are
        // not the same document as one.
        assert!(
            !scaffolded.is_untouched("# Standup\n## Agenda\n"),
            "the blank line between the heading and the section is content"
        );

        // The template-less case, which is every capture until 45.16 lands.
        let blank = CaptureDraft {
            note_id: "01BLANK".to_owned(),
            pristine: String::new(),
        };
        assert!(blank.is_untouched(""), "nothing typed into nothing");
        assert!(blank.is_untouched("\n\n"), "and neither is a stray newline");
        assert!(
            !blank.is_untouched("ring the dentist"),
            "a thought, however short, is a page of its own"
        );
    }

    #[test]
    fn pristine_notes_are_per_drive_and_clear_to_absent() {
        let dir = temp_dir();
        assert_eq!(get_pristine_notes(&dir, "v1").expect("absent"), Vec::new());
        let one = PristineNote {
            note_id: "01ONE".to_owned(),
            path: "2026-09-23-untitled.md".to_owned(),
            document: "---\nid: 01ONE\n---\n".to_owned(),
        };
        let two = PristineNote {
            note_id: "01TWO".to_owned(),
            path: "inbox/2026-09-23-untitled.md".to_owned(),
            document: "---\nid: 01TWO\n---\n# Daily\n".to_owned(),
        };
        set_pristine_notes(&dir, "v1", std::slice::from_ref(&one)).expect("set v1");
        set_pristine_notes(&dir, "v2", std::slice::from_ref(&two)).expect("set v2");
        assert_eq!(get_pristine_notes(&dir, "v1").expect("v1"), vec![one]);
        assert_eq!(
            get_pristine_notes(&dir, "v2").expect("v2"),
            vec![two.clone()],
            "one drive's row must not move another's"
        );

        set_pristine_notes(&dir, "v1", &[]).expect("clear v1");
        assert_eq!(get_pristine_notes(&dir, "v1").expect("cleared"), Vec::new());
        assert_eq!(
            get_setting(&dir, "notes.pristine.v1").expect("raw row"),
            Some(String::new()),
            "the cleared value is the empty string, read back silently"
        );
        assert_eq!(get_pristine_notes(&dir, "v2").expect("v2 kept"), vec![two]);

        // A row keeper cannot read keeps every note: nothing is removed on a guess.
        set_setting(&dir, "notes.pristine.v2", "{ not json").expect("corrupt");
        assert_eq!(
            get_pristine_notes(&dir, "v2").expect("malformed"),
            Vec::new()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pristine_note_is_untouched_until_somebody_writes_or_names_it() {
        use keeper_notes::frontmatter::{FieldValue, Frontmatter};

        let path = "2026-09-23-untitled.md";
        let document = "---\nid: 01NEW\ncreated: 2026-09-23T10:00:00+02:00\n\
                        updated: 2026-09-23T10:00:00+02:00\n---\n# Daily\n";
        let pristine = PristineNote {
            note_id: "01NEW".to_owned(),
            path: path.to_owned(),
            document: document.to_owned(),
        };
        assert!(pristine.is_untouched(path, document), "as created");

        // Every save restamps `updated` and may settle a trailing newline: a
        // note typed in and typed back to nothing is still nothing written.
        let saved = Frontmatter::set_in(
            document,
            "updated",
            FieldValue::Str("2026-09-23T10:05:00+02:00".to_owned()),
        );
        assert_ne!(saved, document);
        assert!(
            pristine.is_untouched(path, &format!("{saved}\n\n")),
            "restamped"
        );
        assert!(
            pristine.is_untouched(path, &saved.replace("# Daily\n", "# Daily  \n \n")),
            "whitespace around the body is not writing"
        );

        assert!(
            !pristine.is_untouched(path, &format!("{document}ring the dentist\n")),
            "a word in the body"
        );
        let tagged = Frontmatter::set_in(
            document,
            "tags",
            FieldValue::List(vec![FieldValue::Str("work".to_owned())]),
        );
        assert!(
            !pristine.is_untouched(path, &tagged),
            "a tag is somebody's act"
        );
        let pinned = Frontmatter::set_in(document, "pinned", FieldValue::Bool(true));
        assert!(!pristine.is_untouched(path, &pinned), "so is a pin");
        let property = Frontmatter::set_in(document, "status", FieldValue::Str("draft".to_owned()));
        assert!(!pristine.is_untouched(path, &property), "and a property");

        // The filename a removed note freed is reused by the next untitled note:
        // the same bytes but another id is somebody else's note.
        let other = document.replace("01NEW", "01OTHER");
        assert!(
            !pristine.is_untouched(path, &other),
            "a different note at the same path"
        );
        assert!(
            !pristine.is_untouched("renamed.md", document),
            "a rename is somebody's act"
        );
    }

    /// Story 45.15's acceptance, on the value this module owns: **two capture
    /// windows, two placements, and moving one does not move the other** —
    /// asserted on both rows after each write, because a store that returns the
    /// right answer for the row you just wrote and the wrong one for its
    /// neighbour is precisely the single-global-slot defect wearing a key.
    #[test]
    fn two_capture_windows_remember_two_placements_independently() {
        let dir = temp_dir();
        // Untouched is keeper's own placement, for every key, including ones
        // nothing has ever written.
        assert_eq!(
            get_capture_placement(&dir, "draft").expect("get absent draft placement"),
            Placement::default()
        );
        assert_eq!(
            get_capture_placement(&dir, "note:v1/n1").expect("get absent note placement"),
            Placement::default()
        );

        let dragged = Placement {
            locked: false,
            position: Some((1_200, 40)),
            // Dragged *and* resized: the two travel under one key, so a store
            // that round-trips the position and drops the size would look
            // correct here without one of these fields.
            size: Some((900, 600)),
            always_on_top: true,
        };
        let pinned = Placement {
            locked: true,
            position: Some((-15, 900)),
            size: None,
            always_on_top: true,
        };
        set_capture_placement(&dir, "draft", &dragged).expect("place draft");
        assert_eq!(
            get_capture_placement(&dir, "draft").expect("read draft"),
            dragged
        );
        assert_eq!(
            get_capture_placement(&dir, "note:v1/n1").expect("read untouched neighbour"),
            Placement::default(),
            "moving one window must not place a window nobody has moved"
        );

        set_capture_placement(&dir, "note:v1/n1", &pinned).expect("place note window");
        assert_eq!(
            get_capture_placement(&dir, "note:v1/n1").expect("read note window"),
            pinned
        );
        assert_eq!(
            get_capture_placement(&dir, "draft").expect("read draft again"),
            dragged,
            "placing the second window must not move the first"
        );

        // A negative coordinate is ordinary: a second monitor to the left of
        // the primary one has negative x, and a row that could not hold one
        // would send the window back to the main screen on every restart.
        assert_eq!(
            get_capture_placement(&dir, "note:v1/n1")
                .expect("read note window")
                .position,
            Some((-15, 900))
        );

        // A row keeper cannot read costs the position and never the window. A
        // half-readable one is the interesting case and it is asserted field by
        // field: the readable half is kept, the unreadable half is *absent*
        // rather than zero, because a window at (12, 0) is a window that moved
        // somewhere the user never put it.
        set_setting(&dir, "notes.capture_placement.draft", "free 12 banana")
            .expect("half-readable placement");
        let salvaged = get_capture_placement(&dir, "draft").expect("read half-readable");
        assert!(!salvaged.locked, "the readable half is still readable");
        assert_eq!(
            salvaged.position, None,
            "a fabricated axis is worse than none"
        );

        // The same for the size: unreadable costs the size and nothing else.
        // Asserted through the store rather than only in `capture.rs`, because
        // the settings row is where a hand edit actually lands.
        set_setting(
            &dir,
            "notes.capture_placement.draft",
            "free 12 34 size 0 600",
        )
        .expect("zero-width placement");
        let salvaged = get_capture_placement(&dir, "draft").expect("read zero-width");
        assert_eq!(
            salvaged.position,
            Some((12, 34)),
            "the readable half is kept"
        );
        assert_eq!(
            salvaged.size, None,
            "a window with no width cannot be seen, focused or closed"
        );

        // A row that says nothing keeper understands is keeper's own placement,
        // whole — not an error, and not a window at the origin.
        set_setting(
            &dir,
            "notes.capture_placement.draft",
            "written by a later build",
        )
        .expect("unreadable placement");
        assert_eq!(
            get_capture_placement(&dir, "draft").expect("unreadable reads as default"),
            Placement::default()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_read_mark_is_per_note_and_absent_until_acknowledged() {
        let dir = temp_dir();
        // Never acknowledged is what makes an agent's note unread on first sight.
        assert_eq!(
            notes_read_mark_get(&dir, "note-a").expect("get absent mark"),
            None
        );
        notes_read_mark_set(&dir, "note-a", "rev-1").expect("set mark");
        assert_eq!(
            notes_read_mark_get(&dir, "note-a")
                .expect("get set mark")
                .as_deref(),
            Some("rev-1")
        );
        // Marks do not bleed between notes.
        assert_eq!(
            notes_read_mark_get(&dir, "note-b").expect("sibling untouched"),
            None
        );
        // A later revision overwrites the acknowledgement.
        notes_read_mark_set(&dir, "note-a", "rev-2").expect("advance mark");
        assert_eq!(
            notes_read_mark_get(&dir, "note-a")
                .expect("get advanced mark")
                .as_deref(),
            Some("rev-2")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn incognito_account_round_trips_tristate() {
        let dir = temp_dir();
        insert_account(
            &dir,
            "acctA",
            "@a:e.org",
            "https://e.org/",
            "D",
            1,
            0,
            "password",
        )
        .expect("insert acctA");
        // A fresh account inherits (NULL column) — absent account also reads None.
        assert_eq!(
            get_incognito_account(&dir, "acctA").expect("get inherit"),
            None
        );
        assert_eq!(
            get_incognito_account(&dir, "nope").expect("get missing"),
            None
        );
        // Set explicit true, then false, then clear back to inherit.
        set_incognito_account(&dir, "acctA", Some(true)).expect("set true");
        assert_eq!(
            get_incognito_account(&dir, "acctA").expect("get true"),
            Some(true)
        );
        set_incognito_account(&dir, "acctA", Some(false)).expect("set false");
        assert_eq!(
            get_incognito_account(&dir, "acctA").expect("get false"),
            Some(false)
        );
        set_incognito_account(&dir, "acctA", None).expect("clear");
        assert_eq!(
            get_incognito_account(&dir, "acctA").expect("get cleared"),
            None
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn incognito_chat_round_trips_and_clears() {
        let dir = temp_dir();
        // Absent row = inherit.
        assert_eq!(
            get_incognito_chat(&dir, "acctA", "!r1").expect("get absent"),
            None
        );
        set_incognito_chat(&dir, "acctA", "!r1", Some(true)).expect("set true");
        assert_eq!(
            get_incognito_chat(&dir, "acctA", "!r1").expect("get true"),
            Some(true)
        );
        // Upsert overwrites (no duplicate row).
        set_incognito_chat(&dir, "acctA", "!r1", Some(false)).expect("set false");
        assert_eq!(
            get_incognito_chat(&dir, "acctA", "!r1").expect("get false"),
            Some(false)
        );
        // None deletes the row back to inherit; idempotent.
        set_incognito_chat(&dir, "acctA", "!r1", None).expect("clear");
        set_incognito_chat(&dir, "acctA", "!r1", None).expect("clear again is ok");
        assert_eq!(
            get_incognito_chat(&dir, "acctA", "!r1").expect("get cleared"),
            None
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn incognito_scopes_reads_all_three() {
        let dir = temp_dir();
        insert_account(
            &dir,
            "acctA",
            "@a:e.org",
            "https://e.org/",
            "D",
            1,
            0,
            "password",
        )
        .expect("insert acctA");
        // Defaults: chat inherit, account inherit, global off.
        assert_eq!(
            incognito_scopes(&dir, "acctA", "!r1").expect("scopes default"),
            (None, None, false)
        );
        set_incognito_global(&dir, true).expect("global on");
        set_incognito_account(&dir, "acctA", Some(false)).expect("account off");
        set_incognito_chat(&dir, "acctA", "!r1", Some(true)).expect("chat on");
        assert_eq!(
            incognito_scopes(&dir, "acctA", "!r1").expect("scopes set"),
            (Some(true), Some(false), true)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_draft_rows_round_trips_full_rows() {
        let dir = temp_dir();
        signed_in(&dir, &["acctA", "acctB"]);
        assert!(
            list_draft_rows(&dir).expect("list empty rows").is_empty(),
            "empty registry yields no draft rows"
        );

        // Insert deliberately out of the ORDER BY key (account_id, updated_ts,
        // room_id) so a passing assertion proves the query orders, not insertion luck.
        set_draft(&dir, "acctB", "!r3", "b3 body", 300).expect("set B r3");
        set_draft(&dir, "acctA", "!r2", "a2 body", 200).expect("set A r2");
        set_draft(&dir, "acctA", "!r1", "a1 body", 100).expect("set A r1");
        // Same account + same timestamp → room_id breaks the tie deterministically.
        set_draft(&dir, "acctA", "!r0", "a0 body", 100).expect("set A r0");

        // The query returns a deterministic ORDER BY account_id, updated_ts, room_id —
        // no local sort. This keeps the grouped pane + single roving tab-stop stable
        // across re-queries.
        let rows = list_draft_rows(&dir).expect("list draft rows");
        assert_eq!(
            rows,
            vec![
                (
                    "acctA".to_owned(),
                    "!r0".to_owned(),
                    "a0 body".to_owned(),
                    100
                ),
                (
                    "acctA".to_owned(),
                    "!r1".to_owned(),
                    "a1 body".to_owned(),
                    100
                ),
                (
                    "acctA".to_owned(),
                    "!r2".to_owned(),
                    "a2 body".to_owned(),
                    200
                ),
                (
                    "acctB".to_owned(),
                    "!r3".to_owned(),
                    "b3 body".to_owned(),
                    300
                ),
            ],
            "rows must come back in the deterministic ORDER BY order"
        );

        // Ordering is stable across a re-query (identical vector, no reshuffle).
        let rows_again = list_draft_rows(&dir).expect("re-list draft rows");
        assert_eq!(rows, rows_again, "row order is stable across re-queries");

        // Upsert is reflected in the projected body + timestamp (no duplicate row).
        set_draft(&dir, "acctA", "!r1", "a1 revised", 150).expect("re-set A r1");
        let rows = list_draft_rows(&dir).expect("list draft rows after upsert");
        assert_eq!(rows.len(), 4, "upsert must not add a row");
        let a1 = rows
            .iter()
            .find(|r| r.0 == "acctA" && r.1 == "!r1")
            .expect("acctA r1 present");
        assert_eq!(a1.2, "a1 revised");
        assert_eq!(a1.3, 150);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_account_drops_its_drafts() {
        let dir = temp_dir();
        signed_in(&dir, &["acctA", "acctB"]);
        set_draft(&dir, "acctA", "!r1", "a1", 1).expect("draft A r1");
        set_draft(&dir, "acctA", "!r2", "a2", 2).expect("draft A r2");
        set_draft(&dir, "acctB", "!r3", "b3", 3).expect("draft B r3");

        delete_account(&dir, "acctA").expect("delete acctA");
        let keys = list_drafts(&dir).expect("list after account delete");
        // Only acctB's draft survives.
        assert_eq!(keys, vec![("acctB".to_owned(), "!r3".to_owned())]);
        assert_eq!(get_draft(&dir, "acctA", "!r1").expect("get gone"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Story 101.3 (R418): an agent room's send is held for
    /// `undo_send.agent_window` (none by default), every other room's for
    /// `undo_send.window` (2 s by default) — two keys that never stand in for
    /// each other.
    #[test]
    fn the_undo_window_is_chosen_by_the_room_kind() {
        let dir = temp_dir();
        assert_eq!(undo_send_window_for(&dir, UndoRoom::Chat).expect("chat"), 2);
        assert_eq!(
            undo_send_window_for(&dir, UndoRoom::Agent).expect("agent"),
            0
        );
        set_undo_send_window(&dir, 5).expect("set chat 5");
        assert_eq!(undo_send_window_for(&dir, UndoRoom::Chat).expect("chat"), 5);
        assert_eq!(
            undo_send_window_for(&dir, UndoRoom::Agent).expect("agent"),
            0
        );
        set_undo_send_agent_window(&dir, 7).expect("set agent 7");
        assert_eq!(
            undo_send_window_for(&dir, UndoRoom::Agent).expect("agent"),
            7
        );
        assert_eq!(undo_send_window_for(&dir, UndoRoom::Chat).expect("chat"), 5);
        set_undo_send_agent_window(&dir, 99).expect("set agent 99");
        assert_eq!(get_undo_send_agent_window(&dir).expect("clamped"), 60);
        set_setting(&dir, UNDO_SEND_AGENT_WINDOW_KEY, "soon").expect("set garbage");
        assert_eq!(get_undo_send_agent_window(&dir).expect("garbage"), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn undo_send_window_defaults_and_clamps() {
        let dir = temp_dir();
        // Absent setting reads the default of 2.
        assert_eq!(
            get_undo_send_window(&dir).expect("get default"),
            UNDO_SEND_WINDOW_DEFAULT
        );
        // Round-trip an in-range value.
        set_undo_send_window(&dir, 25).expect("set 25");
        assert_eq!(get_undo_send_window(&dir).expect("get 25"), 25);
        // 0 disables and round-trips.
        set_undo_send_window(&dir, 0).expect("set 0");
        assert_eq!(get_undo_send_window(&dir).expect("get 0"), 0);
        // Out-of-range clamps to 60 on write.
        set_undo_send_window(&dir, 99).expect("set 99");
        assert_eq!(get_undo_send_window(&dir).expect("get clamped"), 60);
        // A stored garbage value falls back to the default on read.
        set_setting(&dir, UNDO_SEND_WINDOW_KEY, "not-a-number").expect("set garbage");
        assert_eq!(
            get_undo_send_window(&dir).expect("get garbage"),
            UNDO_SEND_WINDOW_DEFAULT
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_list_sizes_default_and_clamp() {
        let dir = temp_dir();
        assert_eq!(
            get_sync_list_folded(&dir).expect("folded default"),
            SYNC_LIST_FOLDED_DEFAULT
        );
        assert_eq!(
            get_sync_list_unfolded(&dir).expect("unfolded default"),
            SYNC_LIST_UNFOLDED_DEFAULT
        );

        set_sync_list_folded(&dir, 25).expect("set 25");
        set_sync_list_unfolded(&dir, 400).expect("set 400");
        assert_eq!(get_sync_list_folded(&dir).expect("folded 25"), 25);
        assert_eq!(get_sync_list_unfolded(&dir).expect("unfolded 400"), 400);

        // Clamp, never reject — the same contract the recording settings use.
        set_sync_list_folded(&dir, 0).expect("set 0");
        assert_eq!(
            get_sync_list_folded(&dir).expect("folded floor"),
            SYNC_LIST_FOLDED_MIN
        );
        set_sync_list_unfolded(&dir, 100_000).expect("set 100000");
        assert_eq!(
            get_sync_list_unfolded(&dir).expect("unfolded ceiling"),
            SYNC_LIST_UNFOLDED_MAX
        );

        // Garbage falls back to the default rather than to zero rows.
        set_setting(&dir, SYNC_LIST_FOLDED_KEY, "abc").expect("set garbage");
        assert_eq!(
            get_sync_list_folded(&dir).expect("folded garbage"),
            SYNC_LIST_FOLDED_DEFAULT
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unfold_never_reveals_fewer_rows_than_the_fold_it_opens() {
        let dir = temp_dir();
        // Two independent rows, so nothing stops this pair being stored — and an
        // "unfold" that showed 20 rows where the fold showed 40 would be a
        // control that visibly does the opposite of its label.
        set_sync_list_folded(&dir, 40).expect("set folded 40");
        set_sync_list_unfolded(&dir, 20).expect("set unfolded 20");
        assert_eq!(get_sync_list_unfolded(&dir).expect("unfolded"), 40);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recording_segment_mb_defaults_and_clamps() {
        let dir = temp_dir();
        // Absent setting reads the default of 500.
        assert_eq!(
            get_recording_segment_mb(&dir).expect("get default"),
            RECORDING_SEGMENT_MB_DEFAULT
        );
        // Round-trip an in-range value.
        set_recording_segment_mb(&dir, 800).expect("set 800");
        assert_eq!(get_recording_segment_mb(&dir).expect("get 800"), 800);
        // Below the floor clamps to 100 on write.
        set_recording_segment_mb(&dir, 10).expect("set 10");
        assert_eq!(
            get_recording_segment_mb(&dir).expect("get floor"),
            RECORDING_SEGMENT_MB_MIN
        );
        // Above the ceiling clamps to 5000 on write.
        set_recording_segment_mb(&dir, 99_999).expect("set 99999");
        assert_eq!(
            get_recording_segment_mb(&dir).expect("get ceiling"),
            RECORDING_SEGMENT_MB_MAX
        );
        // A stored garbage value falls back to the default on read.
        set_setting(&dir, RECORDING_SEGMENT_MB_KEY, "abc").expect("set garbage");
        assert_eq!(
            get_recording_segment_mb(&dir).expect("get garbage"),
            RECORDING_SEGMENT_MB_DEFAULT
        );
        // A hand-edited out-of-range row clamps on read too.
        set_setting(&dir, RECORDING_SEGMENT_MB_KEY, "7").expect("set raw 7");
        assert_eq!(
            get_recording_segment_mb(&dir).expect("get raw clamped"),
            RECORDING_SEGMENT_MB_MIN
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recording_duration_cap_minutes_defaults_and_clamps() {
        let dir = temp_dir();
        // Absent setting reads the default of 30.
        assert_eq!(
            get_recording_duration_cap_minutes(&dir).expect("get default"),
            RECORDING_DURATION_CAP_MINUTES_DEFAULT
        );
        // Round-trip an in-range value.
        set_recording_duration_cap_minutes(&dir, 45).expect("set 45");
        assert_eq!(
            get_recording_duration_cap_minutes(&dir).expect("get 45"),
            45
        );
        // Below the floor clamps to 1 on write (0 never disables the cap).
        set_recording_duration_cap_minutes(&dir, 0).expect("set 0");
        assert_eq!(
            get_recording_duration_cap_minutes(&dir).expect("get floor"),
            RECORDING_DURATION_CAP_MINUTES_MIN
        );
        // Above the ceiling clamps to 600 on write.
        set_recording_duration_cap_minutes(&dir, 5000).expect("set 5000");
        assert_eq!(
            get_recording_duration_cap_minutes(&dir).expect("get ceiling"),
            RECORDING_DURATION_CAP_MINUTES_MAX
        );
        // A stored garbage value falls back to the default on read.
        set_setting(&dir, RECORDING_DURATION_CAP_MINUTES_KEY, "abc").expect("set garbage");
        assert_eq!(
            get_recording_duration_cap_minutes(&dir).expect("get garbage"),
            RECORDING_DURATION_CAP_MINUTES_DEFAULT
        );
        // A hand-edited out-of-range row clamps on read too.
        set_setting(&dir, RECORDING_DURATION_CAP_MINUTES_KEY, "0").expect("set raw 0");
        assert_eq!(
            get_recording_duration_cap_minutes(&dir).expect("get raw clamped"),
            RECORDING_DURATION_CAP_MINUTES_MIN
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recording_destination_dir_defaults_to_none_and_round_trips() {
        let dir = temp_dir();
        // Absent setting reads `None` — the shell resolves the effective default.
        assert_eq!(
            get_recording_destination_dir(&dir).expect("get default"),
            None
        );
        // Round-trip a chosen folder verbatim (no clamp, no normalization).
        set_recording_destination_dir(&dir, "/Users/x/Recordings").expect("set folder");
        assert_eq!(
            get_recording_destination_dir(&dir).expect("get folder"),
            Some("/Users/x/Recordings".to_owned())
        );
        // An empty (or whitespace-only) stored value reads `None` — "cleared"
        // and "never set" are the same effective-default state.
        set_recording_destination_dir(&dir, "").expect("set empty");
        assert_eq!(
            get_recording_destination_dir(&dir).expect("get empty"),
            None
        );
        set_recording_destination_dir(&dir, "   ").expect("set blank");
        assert_eq!(
            get_recording_destination_dir(&dir).expect("get blank"),
            None
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_drives_go_to_keeper_git_until_the_person_chooses_a_folder() {
        let dir = temp_dir();
        let home = Path::new("/Users/x");
        assert_eq!(
            sync_drive_folder(&dir, Some(home)).expect("default"),
            Some((PathBuf::from("/Users/x/keeper/git"), false))
        );
        assert_eq!(sync_drive_folder(&dir, None).expect("no home"), None);

        set_sync_drive_folder(&dir, Some("/Volumes/data/repos")).expect("choose");
        assert_eq!(
            sync_drive_folder(&dir, Some(home)).expect("chosen"),
            Some((PathBuf::from("/Volumes/data/repos"), true))
        );
        // A relative folder would land wherever keeper was started.
        assert!(set_sync_drive_folder(&dir, Some("repos")).is_err());
        assert_eq!(
            sync_drive_folder(&dir, Some(home))
                .expect("unchanged")
                .map(|(_, chosen)| chosen),
            Some(true)
        );
        set_sync_drive_folder(&dir, None).expect("back to the default");
        assert_eq!(
            sync_drive_folder(&dir, Some(home)).expect("reset"),
            Some((PathBuf::from("/Users/x/keeper/git"), false))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Story 41.2: the profile choice is a sibling key of the destination folder
    /// and behaves exactly like it — verbatim round trip, blank ⇒ unset — and it
    /// is deliberately INDEPENDENT of it: "exactly one key in force" is the
    /// settings command's invariant, so neither setter here may clear the other.
    #[test]
    fn recording_destination_profile_defaults_to_none_and_round_trips() {
        let dir = temp_dir();
        assert_eq!(
            get_recording_destination_profile(&dir).expect("get default"),
            None,
            "a fresh install has chosen no synced folder"
        );
        // Round-trip an opaque profile id verbatim: it is a ULID, not a path,
        // and nothing here interprets it.
        set_recording_destination_profile(&dir, "01J000000000000000000TGD").expect("set id");
        assert_eq!(
            get_recording_destination_profile(&dir).expect("get id"),
            Some("01J000000000000000000TGD".to_owned())
        );
        // Blank clears the choice, which is how the shell puts a plain folder
        // back in force.
        set_recording_destination_profile(&dir, "").expect("set empty");
        assert_eq!(
            get_recording_destination_profile(&dir).expect("get empty"),
            None
        );
        set_recording_destination_profile(&dir, "   ").expect("set blank");
        assert_eq!(
            get_recording_destination_profile(&dir).expect("get blank"),
            None
        );
        // Both keys can be stored at once — a hand-edited `config.json` is
        // exactly that state, and the getters must report it faithfully so the
        // shell can resolve it profile-first out loud rather than guess.
        set_recording_destination_dir(&dir, "/Users/x/Recordings").expect("set folder");
        set_recording_destination_profile(&dir, "01J000000000000000000TGD").expect("set id again");
        assert_eq!(
            get_recording_destination_dir(&dir).expect("get folder"),
            Some("/Users/x/Recordings".to_owned())
        );
        assert_eq!(
            get_recording_destination_profile(&dir).expect("get id again"),
            Some("01J000000000000000000TGD".to_owned())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Story 40.2: the template is a sibling key of the destination folder and
    /// behaves exactly like it — verbatim round trip, blank ⇒ unset.
    #[test]
    fn recording_path_template_defaults_to_none_and_round_trips() {
        let dir = temp_dir();
        // Absent ⇒ `None`; the shell resolves `DEFAULT_TEMPLATE`.
        assert_eq!(
            get_recording_path_template(&dir).expect("get default"),
            None
        );
        // Stored verbatim: the settings command already parsed it, and a
        // template the user typed is a specification, not data to normalize.
        set_recording_path_template(&dir, "{yyyy}/{mm}/{dd} {slug}").expect("set template");
        assert_eq!(
            get_recording_path_template(&dir).expect("get template"),
            Some("{yyyy}/{mm}/{dd} {slug}".to_owned())
        );
        // "Cleared" and "never set" are one state, or a user who emptied the
        // field would be left with an explicit empty template that renders
        // nothing at all.
        set_recording_path_template(&dir, "").expect("set empty");
        assert_eq!(get_recording_path_template(&dir).expect("get empty"), None);
        set_recording_path_template(&dir, "   ").expect("set blank");
        assert_eq!(get_recording_path_template(&dir).expect("get blank"), None);
        // A hand-edited `config.json` row that does not parse is still returned
        // as stored: this getter is total, and the shell decides what an
        // unparseable template means (it degrades to the default on read).
        set_recording_path_template(&dir, "../escape").expect("set garbage");
        assert_eq!(
            get_recording_path_template(&dir).expect("get garbage"),
            Some("../escape".to_owned()),
            "the getter must never fail on a value the config import wrote unvalidated"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_git_path_defaults_to_none_and_round_trips() {
        let dir = temp_dir();
        // Absent ⇒ automatic resolution: the shell searches PATH.
        assert_eq!(get_sync_git_path(&dir).expect("get default"), None);
        // Stored verbatim — the shell probes it, this crate never rewrites it.
        set_sync_git_path(&dir, "/opt/homebrew/bin/git").expect("set path");
        assert_eq!(
            get_sync_git_path(&dir).expect("get path"),
            Some("/opt/homebrew/bin/git".to_owned())
        );
        // "Cleared" and "never set" must be the same state, or a user who
        // emptied the field would be left with an explicit empty path that
        // resolves to nothing.
        set_sync_git_path(&dir, "").expect("set empty");
        assert_eq!(get_sync_git_path(&dir).expect("get empty"), None);
        set_sync_git_path(&dir, "   ").expect("set blank");
        assert_eq!(get_sync_git_path(&dir).expect("get blank"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recording_fps_defaults_and_normalizes() {
        let dir = temp_dir();
        // Absent setting reads the default of 30.
        assert_eq!(
            get_recording_fps(&dir).expect("get default"),
            RECORDING_FPS_DEFAULT
        );
        // Round-trip every non-default legal value.
        for legal in [10_u32, 15, 60] {
            set_recording_fps(&dir, legal).expect("set legal fps");
            assert_eq!(get_recording_fps(&dir).expect("get legal fps"), legal);
        }
        // An out-of-set value normalizes to 30 on write.
        set_recording_fps(&dir, 45).expect("set 45");
        assert_eq!(
            get_recording_fps(&dir).expect("get normalized"),
            RECORDING_FPS_DEFAULT
        );
        // A stored garbage value falls back to the default on read.
        set_setting(&dir, RECORDING_FPS_KEY, "abc").expect("set garbage");
        assert_eq!(
            get_recording_fps(&dir).expect("get garbage"),
            RECORDING_FPS_DEFAULT
        );
        // A hand-edited out-of-set row normalizes on read too — never a
        // degenerate frame rate downstream.
        for raw in ["0", "45", "120", "4294967295"] {
            set_setting(&dir, RECORDING_FPS_KEY, raw).expect("set raw");
            assert_eq!(
                get_recording_fps(&dir).expect("get raw normalized"),
                RECORDING_FPS_DEFAULT,
                "raw {raw:?} must normalize to the default"
            );
        }
        set_setting(&dir, RECORDING_FPS_KEY, "60").expect("set raw 60");
        assert_eq!(get_recording_fps(&dir).expect("get raw 60"), 60);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn normalize_recording_fps_maps_out_of_set_to_30() {
        for legal in RECORDING_FPS_ALLOWED {
            assert_eq!(normalize_recording_fps(legal), legal);
        }
        for out_of_set in [0, 1, 9, 11, 14, 16, 29, 31, 45, 59, 61, 120, u32::MAX] {
            assert_eq!(normalize_recording_fps(out_of_set), 30);
        }
    }

    #[test]
    fn recording_echo_cancellation_defaults_off_and_round_trips() {
        // Story 22.7, owner decision 2026-08-05: the processing is opt-IN. The
        // cancellation works (~24 dB off the far end, measured on hesperia) but it
        // costs a mono track and non-defeatable voice-band noise suppression, so a
        // fresh install records the microphone as it always did. Only a literal
        // `"1"` turns it on; every other stored value reads as off.
        let dir = temp_dir();
        assert_eq!(
            get_recording_echo_cancellation(&dir).expect("fresh install default"),
            RECORDING_ECHO_CANCELLATION_DEFAULT,
            "no stored row must read as the documented default"
        );
        assert!(
            !get_recording_echo_cancellation(&dir).expect("fresh install default"),
            "and that default is OFF"
        );

        set_recording_echo_cancellation(&dir, true).expect("set on");
        assert!(get_recording_echo_cancellation(&dir).expect("read on"));
        set_recording_echo_cancellation(&dir, false).expect("set off");
        assert!(!get_recording_echo_cancellation(&dir).expect("read off"));

        // Read-side normalization, like fps/codec: a hand-edited `config.json`
        // (which imports verbatim) can leave anything here — everything but
        // `"1"` degrades to the documented default rather than erroring.
        for garbage in ["maybe", "", "true", "false", "0", "2", "on"] {
            set_setting(&dir, RECORDING_ECHO_CANCELLATION_KEY, garbage).expect("set garbage");
            assert!(
                !get_recording_echo_cancellation(&dir).expect("read garbage"),
                "stored {garbage:?} must read as off"
            );
        }
        set_setting(&dir, RECORDING_ECHO_CANCELLATION_KEY, "1").expect("set raw 1");
        assert!(
            get_recording_echo_cancellation(&dir).expect("read raw 1"),
            "only a literal \"1\" turns echo cancellation on"
        );
    }

    #[test]
    fn recording_capture_sources_default_on_and_remember_being_turned_off() {
        // Owner decision 2026-09-13: a fresh install records the screen with
        // system audio, the microphone and the camera on.
        let dir = temp_dir();
        assert!(get_recording_system_audio(&dir).expect("fresh system audio"));
        assert!(get_recording_microphone(&dir).expect("fresh microphone"));
        assert!(get_recording_camera(&dir).expect("fresh camera"));

        // The half that matters for the report this came from: OFF is written,
        // read back, and survives — a default-ON flag that only recognized "1"
        // would turn the source back on at the next launch.
        set_recording_system_audio(&dir, false).expect("turn system audio off");
        set_recording_microphone(&dir, false).expect("turn the mic off");
        set_recording_camera(&dir, false).expect("turn the camera off");
        assert!(!get_recording_system_audio(&dir).expect("read system audio off"));
        assert!(!get_recording_microphone(&dir).expect("read mic off"));
        assert!(!get_recording_camera(&dir).expect("read camera off"));

        set_recording_camera(&dir, true).expect("turn the camera back on");
        assert!(get_recording_camera(&dir).expect("read camera on"));

        // Read-side normalization, like every other recording setting: a
        // hand-edited `config.json` value that is neither "1" nor "0" degrades
        // to the documented default instead of erroring.
        for garbage in ["", "maybe", "true", "false", "2", "on"] {
            set_setting(&dir, "recording.microphone", garbage).expect("store garbage");
            assert!(
                get_recording_microphone(&dir).expect("read garbage"),
                "stored {garbage:?} must read as the default (on)"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn transcription_after_recording_defaults_on_and_remembers_off() {
        let dir = temp_dir();
        assert!(get_transcription_after_recording(&dir).expect("fresh install"));
        set_transcription_after_recording(&dir, false).expect("turn off");
        assert!(
            !get_transcription_after_recording(&dir).expect("read off"),
            "off must survive the next read, not fall back to the default"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn transcription_language_defaults_to_auto_and_degrades_to_it() {
        use keeper_notes::transcription::TranscriptionLanguage;
        let dir = temp_dir();
        assert_eq!(
            get_transcription_language(&dir).expect("fresh install"),
            TranscriptionLanguage::Auto
        );
        set_transcription_language(&dir, TranscriptionLanguage::Polish).expect("choose pl");
        assert_eq!(
            get_setting(&dir, "transcription.language")
                .expect("raw")
                .as_deref(),
            Some("pl"),
            "stored in the spelling a keeper.toml layer uses"
        );
        assert_eq!(
            get_transcription_language(&dir).expect("read pl"),
            TranscriptionLanguage::Polish
        );
        set_setting(&dir, "transcription.language", "klingon").expect("garbage");
        assert_eq!(
            get_transcription_language(&dir).expect("read garbage"),
            TranscriptionLanguage::Auto
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A held `/me` leaves as the action it was (Story 100.5): the kind survives
    /// the row, and a row held by a build that predates the column — `NULL`
    /// after the in-place upgrade — is the text it was then.
    /// Story 101.3 (R432, R447): a held reply keeps the event it answers and the
    /// sender and body it showed, and a held attachment its staged file, across a
    /// re-read; a plain row has neither.
    #[test]
    fn a_held_reply_and_attachment_keep_what_they_carry() {
        let dir = temp_dir();
        let row = |id: &str| OutboxRow {
            id: id.to_owned(),
            account_id: "acctA".to_owned(),
            room_id: "!r1".to_owned(),
            body: "caption".to_owned(),
            held_at_ts: 1,
            dispatch_at_ts: 2,
            kind: MessageKind::Text,
            line: Some("caption".to_owned()),
            reply_to: None,
            attachment: None,
            thread_root: None,
            stuck: None,
        };
        let reply = OutboxRow {
            reply_to: Some(HeldReply {
                event_id: "$original".to_owned(),
                sender: "@tola:example.org".to_owned(),
                sender_display_name: Some("Tola".to_owned()),
                body: "Which trip first?".to_owned(),
                within: ReplyWithin::Thread("$root".to_owned()),
            }),
            ..row("reply")
        };
        let file = OutboxRow {
            attachment: Some(HeldAttachment {
                path: "/data/outbox-files/file/a.pdf".to_owned(),
                filename: "a.pdf".to_owned(),
                mime: "application/pdf".to_owned(),
            }),
            held_at_ts: 3,
            ..row("file")
        };
        let threaded = OutboxRow {
            thread_root: Some("$root".to_owned()),
            held_at_ts: 4,
            ..row("threaded")
        };
        let plain = OutboxRow {
            held_at_ts: 5,
            ..row("plain")
        };
        for held in [&reply, &file, &threaded, &plain] {
            insert_held(&dir, held).expect("insert");
        }
        assert_eq!(
            list_outbox_rows_for_account(&dir, "acctA").expect("list"),
            vec![reply, file, threaded, plain]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn outbox_keeps_a_held_rows_kind_and_line_and_reads_a_pre_kind_row_as_typed_text() {
        let dir = temp_dir();
        insert_outbox(
            &dir,
            "e1",
            "acctA",
            "!r1",
            "waves",
            MessageKind::Emote,
            "/me waves",
            1,
            2,
        )
        .expect("insert emote");
        insert_outbox(
            &dir,
            "t1",
            "acctA",
            "!r1",
            "hello",
            MessageKind::Text,
            "hello",
            3,
            4,
        )
        .expect("insert text");
        // A row as an older build wrote it: no kind at all.
        open(&dir)
            .expect("open")
            .execute(
                "INSERT INTO outbox(id, account_id, room_id, body, held_at_ts, dispatch_at_ts) \
                 VALUES ('old', 'acctA', '!r1', 'before', 5, 6)",
                [],
            )
            .expect("insert a pre-kind row");
        // The typed line rides with the row; a row from before the column was typed
        // as its body (R393).
        let kinds: Vec<(String, MessageKind, String)> = list_outbox_rows_for_account(&dir, "acctA")
            .expect("list")
            .into_iter()
            .map(|row| (row.typed_line().to_owned(), row.kind, row.id))
            .collect();
        assert_eq!(
            kinds,
            [
                ("/me waves".to_owned(), MessageKind::Emote, "e1".to_owned()),
                ("hello".to_owned(), MessageKind::Text, "t1".to_owned()),
                ("before".to_owned(), MessageKind::Text, "old".to_owned()),
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn outbox_crud_insert_list_for_account_and_delete() {
        let dir = temp_dir();
        // Empty outbox lists nothing.
        assert!(
            list_outbox_rows(&dir).expect("list empty").is_empty(),
            "fresh outbox lists no rows"
        );
        assert!(list_outbox_rows_for_account(&dir, "acctA")
            .expect("list empty for account")
            .is_empty());

        // Insert three rows out of held-at order; list returns oldest-first.
        insert_outbox(
            &dir,
            "id2",
            "acctA",
            "!r1",
            "second",
            MessageKind::Text,
            "second",
            200,
            210_000,
        )
        .expect("ins id2");
        insert_outbox(
            &dir,
            "id1",
            "acctA",
            "!r1",
            "first",
            MessageKind::Text,
            "first",
            100,
            110_000,
        )
        .expect("ins id1");
        insert_outbox(
            &dir,
            "id3",
            "acctB",
            "!r9",
            "other",
            MessageKind::Text,
            "other",
            150,
            160_000,
        )
        .expect("ins id3");

        let a = list_outbox_rows_for_account(&dir, "acctA").expect("list acctA");
        assert_eq!(a.len(), 2, "acctA has two held rows");
        assert_eq!(a[0].id, "id1", "oldest (held_at 100) first");
        assert_eq!(a[1].id, "id2");
        assert_eq!(a[0].body, "first");
        assert_eq!(a[0].dispatch_at_ts, 110_000);

        // The cross-account list spans accounts, still oldest-first.
        let all = list_outbox_rows(&dir).expect("list all");
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].id, "id1", "held_at 100");
        assert_eq!(all[1].id, "id3", "held_at 150");
        assert_eq!(all[2].id, "id2", "held_at 200");

        // Idempotent delete removes one row; deleting again is a no-op.
        delete_outbox(&dir, "id1").expect("delete id1");
        delete_outbox(&dir, "id1").expect("delete missing id1 is ok");
        let a = list_outbox_rows_for_account(&dir, "acctA").expect("list after delete");
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].id, "id2");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unelapsed_outbox_row_survives_restart_read() {
        // Simulate crash/restart: a row written now with a future dispatch_at_ts must
        // be readable back from a freshly opened db (WAL durability), preserving its
        // countdown target so the scheduler waits and the UI resumes.
        let dir = temp_dir();
        insert_outbox(
            &dir,
            "held1",
            "acctA",
            "!r1",
            "surviving",
            MessageKind::Text,
            "surviving",
            1_000,
            9_999_999_999,
        )
        .expect("insert held");
        // A second `open` (implicit in every registry call) reads the same durable row.
        let rows = list_outbox_rows_for_account(&dir, "acctA").expect("re-read after restart");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "held1");
        assert_eq!(rows[0].body, "surviving");
        assert_eq!(rows[0].dispatch_at_ts, 9_999_999_999);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_account_drops_its_outbox_rows() {
        let dir = temp_dir();
        insert_outbox(
            &dir,
            "o1",
            "acctA",
            "!r1",
            "a1",
            MessageKind::Text,
            "a1",
            1,
            2,
        )
        .expect("outbox A o1");
        insert_outbox(
            &dir,
            "o2",
            "acctA",
            "!r2",
            "a2",
            MessageKind::Text,
            "a2",
            3,
            4,
        )
        .expect("outbox A o2");
        insert_outbox(
            &dir,
            "o3",
            "acctB",
            "!r3",
            "b3",
            MessageKind::Text,
            "b3",
            5,
            6,
        )
        .expect("outbox B o3");

        delete_account(&dir, "acctA").expect("delete acctA");
        let all = list_outbox_rows(&dir).expect("list after account delete");
        assert_eq!(all.len(), 1, "only acctB's held row survives");
        assert_eq!(all[0].id, "o3");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// keeper's window and its background service start together, on a machine that has no
    /// base yet. One found a column missing that the other was just adding, and the whole
    /// opening failed with "duplicate column name".
    #[test]
    fn openings_that_all_find_the_base_new_set_it_up_once() {
        for _ in 0..25 {
            let dir = temp_dir();
            let together = std::sync::Barrier::new(8);
            std::thread::scope(|threads| {
                let openings: Vec<_> = (0..8)
                    .map(|_| {
                        threads.spawn(|| {
                            together.wait();
                            open(&dir).map(drop)
                        })
                    })
                    .collect();
                for opening in openings {
                    opening.join().expect("ran").expect("opened");
                }
            });
            let conn = open(&dir).expect("open");
            assert_eq!(
                schema_version(&conn).expect("read"),
                REGISTRY_SCHEMA_VERSION
            );
            let columns: i64 = conn
                .query_row(
                    "SELECT count(*) FROM pragma_table_info('accounts') \
                     WHERE name IN ('hue_index', 'provider', 'incognito')",
                    [],
                    |r| r.get(0),
                )
                .expect("columns");
            assert_eq!(columns, 3);
            let mode: String = conn
                .query_row("PRAGMA journal_mode", [], |r| r.get(0))
                .expect("journal_mode");
            assert_eq!(mode.to_lowercase(), "wal");
            drop(conn);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn concurrent_openings_upgrade_and_seal_a_legacy_base_once() {
        for _ in 0..10 {
            let dir = temp_dir();
            std::fs::create_dir_all(&dir).expect("mkdir");
            {
                let seed = Connection::open(db_path(&dir)).expect("seed open");
                seed.execute_batch(
                    "CREATE TABLE accounts(\
                        account_id TEXT PRIMARY KEY, \
                        user_id TEXT NOT NULL, \
                        homeserver_url TEXT NOT NULL, \
                        device_id TEXT NOT NULL, \
                        created_ts INTEGER NOT NULL\
                     ); \
                     CREATE TABLE settings(\
                        key TEXT PRIMARY KEY, \
                        value TEXT NOT NULL\
                     ); \
                     CREATE TABLE bots(id TEXT PRIMARY KEY); \
                     CREATE TABLE outbox(\
                        id TEXT PRIMARY KEY, \
                        account_id TEXT NOT NULL, \
                        room_id TEXT NOT NULL, \
                        body TEXT NOT NULL, \
                        held_at_ts INTEGER NOT NULL, \
                        dispatch_at_ts INTEGER NOT NULL, \
                        thread_root TEXT, \
                        stuck TEXT\
                     ); \
                     INSERT INTO settings(key, value) VALUES \
                        ('bots.wake_phrase', 'hey keeper'), \
                        ('agents.show_reasoning', '1'); \
                     INSERT INTO outbox(id, account_id, room_id, body, held_at_ts, dispatch_at_ts, thread_root, stuck) \
                     VALUES \
                        ('legacy-sealed', 'acct1', '!r:x', 'sealed body', 1, 2, NULL, 'not encrypted'), \
                        ('legacy-thread', 'acct1', '!r:x', 'thread body', 3, 4, '$root', NULL);",
                )
                .expect("seed legacy schema");
            }
            let together = std::sync::Barrier::new(8);
            std::thread::scope(|threads| {
                let openings: Vec<_> = (0..8)
                    .map(|_| {
                        threads.spawn(|| {
                            together.wait();
                            open(&dir).map(drop)
                        })
                    })
                    .collect();
                for opening in openings {
                    opening.join().expect("ran").expect("opened");
                }
            });
            let conn = open(&dir).expect("open");
            assert_eq!(
                schema_version(&conn).expect("schema_version"),
                REGISTRY_SCHEMA_VERSION
            );
            let mode: String = conn
                .query_row("PRAGMA journal_mode", [], |r| r.get(0))
                .expect("journal_mode");
            assert_eq!(mode.to_lowercase(), "wal");
            let in_outbox: i64 = conn
                .query_row("SELECT count(*) FROM outbox", [], |r| r.get(0))
                .expect("outbox count");
            let (sealed_id, sealed_body): (String, String) = conn
                .query_row("SELECT id, body FROM sealed_outbox", [], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .expect("sealed_outbox row");
            let (thread_id, thread_root): (String, String) = conn
                .query_row("SELECT id, thread_root FROM thread_outbox", [], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .expect("thread_outbox row");
            let bots_table: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'bots'",
                    [],
                    |r| r.get(0),
                )
                .expect("bots table gone");
            let wake_phrase: String = conn
                .query_row(
                    "SELECT value FROM settings WHERE key = ?1",
                    rusqlite::params![VOICE_WAKE_PHRASE_KEY],
                    |r| r.get(0),
                )
                .expect("migrated wake phrase");
            let view_mode: String = conn
                .query_row(
                    "SELECT value FROM settings WHERE key = ?1",
                    rusqlite::params![AGENTS_VIEW_MODE_KEY],
                    |r| r.get(0),
                )
                .expect("migrated view mode");
            assert_eq!(in_outbox, 0);
            assert_eq!(
                (sealed_id.as_str(), sealed_body.as_str()),
                ("legacy-sealed", "sealed body")
            );
            assert_eq!(
                (thread_id.as_str(), thread_root.as_str()),
                ("legacy-thread", "$root")
            );
            assert_eq!(bots_table, 0);
            assert_eq!(wake_phrase, "hey keeper");
            assert_eq!(view_mode, "thinking");
            drop(conn);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn concurrent_outbox_lists_move_legacy_sealed_rows_once() {
        for _ in 0..10 {
            let dir = temp_dir();
            let conn = open(&dir).expect("init");
            conn.execute(
                "INSERT INTO outbox(id, account_id, room_id, body, held_at_ts, dispatch_at_ts, stuck) \
                 VALUES ('legacy-2', 'acct1', '!r:x', 'hi', 1, 2, 'not encrypted')",
                [],
            )
            .expect("seed unsealed row");
            drop(conn);

            let together = std::sync::Barrier::new(8);
            std::thread::scope(|threads| {
                let reads: Vec<_> = (0..8)
                    .map(|_| {
                        threads.spawn(|| {
                            together.wait();
                            list_outbox_rows(&dir)
                        })
                    })
                    .collect();
                for read in reads {
                    let rows = read.join().expect("ran").expect("listed");
                    assert_eq!(rows.len(), 1);
                    assert_eq!(rows[0].id, "legacy-2");
                    assert_eq!(rows[0].stuck, Some(HeldStuck::NotEncrypted));
                }
            });

            let conn = open(&dir).expect("reopen");
            let in_outbox: i64 = conn
                .query_row("SELECT count(*) FROM outbox", [], |r| r.get(0))
                .expect("outbox count");
            let in_sealed: i64 = conn
                .query_row("SELECT count(*) FROM sealed_outbox", [], |r| r.get(0))
                .expect("sealed_outbox count");
            assert_eq!(in_outbox, 0);
            assert_eq!(in_sealed, 1);
            drop(conn);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn db_uses_wal_journal_mode() {
        let dir = temp_dir();
        insert_account(
            &dir,
            "01BX5ZZKBKACTAV9WEVGEMMVRZ",
            "@bob:example.org",
            "https://matrix.example.org/",
            "DEVID456",
            1,
            0,
            "password",
        )
        .expect("insert should succeed");

        let conn = Connection::open(db_path(&dir)).expect("reopen db");
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .expect("read journal_mode");
        assert_eq!(mode.to_lowercase(), "wal");
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dock_badge_mode_defaults_all_and_round_trips() {
        let dir = temp_dir();
        // Absent ⇒ the honest default (badge all unreads).
        assert_eq!(
            get_dock_badge_mode(&dir).expect("read default"),
            DockBadgeMode::All
        );
        // Every mode persists and reads back identically.
        for mode in [
            DockBadgeMode::All,
            DockBadgeMode::Mentions,
            DockBadgeMode::Off,
        ] {
            set_dock_badge_mode(&dir, mode).expect("persist mode");
            assert_eq!(get_dock_badge_mode(&dir).expect("read back"), mode);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ios_sync_disclosure_shown_defaults_false_and_round_trips() {
        let dir = temp_dir();
        // Absent ⇒ not yet shown (the card is due on the reduced tier).
        assert!(!get_ios_sync_disclosure_shown(&dir).expect("read default"));
        // Latching persists and reads back true; re-latching stays true (one-way).
        set_ios_sync_disclosure_shown(&dir).expect("persist latch");
        assert!(get_ios_sync_disclosure_shown(&dir).expect("read back"));
        set_ios_sync_disclosure_shown(&dir).expect("re-latch");
        assert!(get_ios_sync_disclosure_shown(&dir).expect("read after re-latch"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn first_run_setup_skipped_defaults_false_and_round_trips_both_ways() {
        let dir = temp_dir();
        // Never asked ⇒ setup is still offered.
        assert!(!get_first_run_setup_skipped(&dir).expect("read default"));
        set_first_run_setup_skipped(&dir, true).expect("persist the answer");
        assert!(get_first_run_setup_skipped(&dir).expect("read back"));
        // The stored bytes, not just the round trip: `docs/settings-keys.md`
        // publishes this key as `Flag01`, and a reader with a config file in
        // hand is entitled to the value the table names.
        assert_eq!(
            get_setting(&dir, UI_FIRST_RUN_SETUP_SKIPPED_KEY).expect("read raw"),
            Some("1".to_owned())
        );
        // Clearing the box is the half a one-way latch could not express: after
        // it, startup offers setup again.
        set_first_run_setup_skipped(&dir, false).expect("clear the answer");
        assert!(!get_first_run_setup_skipped(&dir).expect("read after clearing"));
        assert_eq!(
            get_setting(&dir, UI_FIRST_RUN_SETUP_SKIPPED_KEY).expect("read raw"),
            Some("0".to_owned())
        );
        // Anything else is not an answer: offering setup is the safe reading, and
        // it is the one a hand-edited or truncated row gets.
        set_setting(&dir, UI_FIRST_RUN_SETUP_SKIPPED_KEY, "yes").expect("write a stray value");
        assert!(!get_first_run_setup_skipped(&dir).expect("read a stray value"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn credential_source_is_account_only_when_opted_in_and_keychain_clears_it() {
        let dir = temp_dir();
        let acme = Some("acme");
        // Never opted in ⇒ the keychain, exactly as before the account existed.
        assert_eq!(
            get_sync_credential_source(&dir, "p1", acme).expect("read"),
            None
        );
        set_sync_credential_source(&dir, "p1", Some("account"), acme).expect("opt in");
        assert_eq!(
            get_sync_credential_source(&dir, "p1", acme).expect("read"),
            Some("account".to_owned())
        );
        // Per profile: a sibling drive is untouched, and so is the bots family.
        assert_eq!(
            get_sync_credential_source(&dir, "p2", acme).expect("read"),
            None
        );
        assert_eq!(
            get_bots_provider_credential_source(&dir, "p1", acme).expect("read"),
            None
        );
        // "keychain" deletes the row rather than storing a second spelling.
        set_sync_credential_source(&dir, "p1", Some("keychain"), acme).expect("opt out");
        assert_eq!(
            get_setting(&dir, "sync.credential_source.p1").expect("read raw"),
            None
        );
        // A third value is refused, "account" needs an account, and a stray
        // stored value is not the account.
        assert!(set_bots_provider_credential_source(&dir, "b", Some("vault"), acme).is_err());
        assert!(set_bots_provider_credential_source(&dir, "b", Some("account"), None).is_err());
        set_setting(&dir, "bots.provider_credential_source.b", "account").expect("stray");
        assert_eq!(
            get_bots_provider_credential_source(&dir, "b", acme).expect("read"),
            None
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Keys the observer heard on this test's thread.
    fn heard_here() -> Vec<String> {
        static HEARD: std::sync::Mutex<Vec<(std::thread::ThreadId, String)>> =
            std::sync::Mutex::new(Vec::new());
        set_setting_observer(Box::new(|key| {
            if let Ok(mut heard) = HEARD.lock() {
                heard.push((std::thread::current().id(), key.to_owned()));
            }
        }));
        let me = std::thread::current().id();
        let mut heard = HEARD.lock().expect("heard");
        let mine = heard
            .iter()
            .filter(|(thread, _)| *thread == me)
            .map(|(_, key)| key.clone())
            .collect();
        heard.retain(|(thread, _)| *thread != me);
        mine
    }

    #[test]
    fn the_observer_hears_writes_and_deletes_unless_suppressed() {
        let dir = temp_dir();
        heard_here();
        set_setting(&dir, "recording.codec", "hevc").expect("set");
        apply_synced_setting(&dir, "recording.codec", None).expect("delete");
        assert_eq!(heard_here(), ["recording.codec", "recording.codec"]);

        let answer = with_observer_suppressed(|| {
            with_observer_suppressed(|| {
                set_setting(&dir, "recording.fps", "30").expect("nested set");
            });
            apply_synced_setting(&dir, "recording.fps", None).expect("still suppressed");
            7
        });
        assert_eq!(answer, 7);
        assert!(
            heard_here().is_empty(),
            "suppressed writes are not local changes"
        );

        set_setting(&dir, "recording.fps", "60").expect("set again");
        assert_eq!(
            heard_here(),
            ["recording.fps"],
            "the observer speaks again after the scope"
        );

        assert!(
            apply_synced_setting(&dir, "notes.read.01ABC", Some("r")).is_err(),
            "a sync may not write a key that is not synced"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_bases_are_per_file_and_forgotten_with_the_account() {
        use crate::org_account::settings_sync::{SyncedFile, Values};
        let dir = temp_dir();
        let mut base = Values::default();
        base.values
            .insert("recording.codec".to_owned(), "hevc".to_owned());
        assert_eq!(
            get_account_settings_base(&dir, "acme", SyncedFile::Shared).expect("read"),
            None
        );
        set_account_settings_base(&dir, "acme", SyncedFile::Shared, &base).expect("set");
        assert_eq!(
            get_account_settings_base(&dir, "acme", SyncedFile::Shared).expect("read"),
            Some(base.clone())
        );
        assert_eq!(
            get_account_settings_base(&dir, "acme", SyncedFile::Device).expect("read"),
            None
        );
        set_account_settings_base(&dir, "acme", SyncedFile::Device, &base).expect("set");
        for which in ["drives", "bots", "matrix"] {
            assert_eq!(
                get_account_manifest_base(&dir, "acme", which).expect("read"),
                None
            );
            set_account_manifest_base(&dir, "acme", which, "[]").expect("set");
            assert_eq!(
                get_account_manifest_base(&dir, "acme", which).expect("read"),
                Some("[]".to_owned())
            );
        }
        assert!(set_account_manifest_base(&dir, "acme", "notes", "[]").is_err());
        set_account_manifest_base(&dir, "globex", "drives", "[1]").expect("set");
        forget_account_state(&dir, "acme").expect("forget");
        for file in [SyncedFile::Shared, SyncedFile::Device] {
            assert_eq!(
                get_account_settings_base(&dir, "acme", file).expect("read"),
                None
            );
        }
        for which in ["drives", "bots", "matrix"] {
            assert_eq!(
                get_account_manifest_base(&dir, "acme", which).expect("read"),
                None
            );
        }
        assert_eq!(
            get_account_manifest_base(&dir, "globex", "drives").expect("read"),
            Some("[1]".to_owned())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_credential_source_answers_only_for_the_account_it_was_set_for() {
        let dir = temp_dir();
        set_sync_credential_source(&dir, "p1", Some("account"), Some("acme")).expect("opt in");
        set_bots_provider_credential_source(&dir, "b1", Some("account"), Some("acme"))
            .expect("opt in");
        set_sync_credential_source(&dir, "p2", Some("account"), Some("globex")).expect("opt in");
        assert_eq!(
            get_setting(&dir, "sync.credential_source.p1").expect("raw"),
            Some("account:acme".to_owned())
        );

        // Another account configured, or none: the Acme drive is not theirs.
        assert_eq!(
            get_sync_credential_source(&dir, "p1", Some("globex")).expect("read"),
            None
        );
        assert_eq!(
            get_sync_credential_source(&dir, "p1", None).expect("read"),
            None
        );

        // Forgetting Acme clears exactly Acme's rows, in both families.
        clear_credential_sources(&dir, "acme").expect("clear");
        assert_eq!(
            get_setting(&dir, "sync.credential_source.p1").expect("raw"),
            None
        );
        assert_eq!(
            get_setting(&dir, "bots.provider_credential_source.b1").expect("raw"),
            None
        );
        assert_eq!(
            get_sync_credential_source(&dir, "p2", Some("globex")).expect("read"),
            Some("account".to_owned())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A recovered credential re-arms the drives that use it and no other
    /// (Story 102.2, R503): the account's sign-in is not a GitHub source's
    /// reconnect, nor a keychain token's, nor another account's.
    #[test]
    fn a_recovered_credential_scopes_to_the_drives_that_use_it() {
        let dir = temp_dir();
        let acme = Some("acme");
        set_sync_credential_source(&dir, "on-account", Some("account"), acme).expect("opt in");
        set_sync_credential_source(&dir, "on-github", Some("forge:github"), acme).expect("opt in");
        // "own-token" keeps its keychain item: no row at all.
        let uses = |profile: &str, recovered: &str| {
            uses_sync_credential_source(&dir, profile, acme, recovered)
        };
        assert!(uses("on-account", ACCOUNT_CREDENTIAL_SOURCE));
        assert!(!uses("on-github", ACCOUNT_CREDENTIAL_SOURCE));
        assert!(!uses("own-token", ACCOUNT_CREDENTIAL_SOURCE));
        assert!(uses("on-github", "forge:github"));
        assert!(!uses("on-account", "forge:github"));
        assert!(!uses("on-github", "forge:gitlab"));
        // Bound to Acme: Globex's sign-in is not this drive's credential.
        assert!(!uses_sync_credential_source(
            &dir,
            "on-account",
            Some("globex"),
            ACCOUNT_CREDENTIAL_SOURCE
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_account_reads_no_bot_credential_source_row() {
        // A data dir that is a file: any database access fails.
        let dir = temp_dir();
        std::fs::create_dir_all(&dir).expect("dir");
        let file = dir.join("not-a-dir");
        std::fs::write(&file, "x").expect("file");
        assert_eq!(
            get_bots_provider_credential_source(&file, "b1", None).expect("no read"),
            None
        );
        assert!(get_sync_credential_source(&file, "p1", Some("acme")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_drive_may_use_a_forge_connection_without_an_account_but_a_bot_may_not() {
        let dir = temp_dir();
        set_sync_credential_source(&dir, "p1", Some("forge:github"), None).expect("forge");
        assert_eq!(
            get_setting(&dir, "sync.credential_source.p1").expect("raw"),
            Some("forge:github".to_owned())
        );
        for account in [None, Some("acme")] {
            assert_eq!(
                get_sync_credential_source(&dir, "p1", account).expect("read"),
                Some("forge:github".to_owned()),
                "{account:?}"
            );
        }
        for bad in ["forge:", "forge:GitHub", "forge:a/b"] {
            assert!(
                set_sync_credential_source(&dir, "p2", Some(bad), None).is_err(),
                "{bad}"
            );
        }
        assert!(set_bots_provider_credential_source(
            &dir,
            "b1",
            Some("forge:github"),
            Some("acme")
        )
        .is_err());
        // Forgetting the account leaves the forge choice alone.
        clear_credential_sources(&dir, "acme").expect("clear");
        assert_eq!(
            get_sync_credential_source(&dir, "p1", None).expect("read"),
            Some("forge:github".to_owned())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn account_state_is_kept_per_account_and_forgotten_with_it() {
        let dir = temp_dir();
        set_account_device_slug(&dir, "acme", "work-mac").expect("slug");
        set_account_last_synced_ms(&dir, "acme", 42).expect("synced");
        set_account_restored(&dir, "acme").expect("restored");
        set_account_restore_matrix_started(&dir, "acme").expect("matrix");
        set_account_device_slug(&dir, "globex", "den").expect("slug");

        assert_eq!(
            get_account_device_slug(&dir, "acme").expect("read"),
            Some("work-mac".to_owned())
        );
        assert_eq!(
            get_account_last_synced_ms(&dir, "globex").expect("read"),
            None
        );

        forget_account_state(&dir, "acme").expect("forget");
        assert_eq!(get_account_device_slug(&dir, "acme").expect("read"), None);
        assert_eq!(
            get_account_last_synced_ms(&dir, "acme").expect("read"),
            None
        );
        assert!(
            get_account_restored(&dir, "acme").expect("read"),
            "an install that came back once is never restored over again"
        );
        assert!(!get_account_restore_matrix_started(&dir, "acme").expect("read"));
        assert_eq!(
            get_account_device_slug(&dir, "globex").expect("read"),
            Some("den".to_owned())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recovered_sessions_acknowledged_round_trips_and_is_idempotent() {
        let dir = temp_dir();
        // Absent ⇒ nothing acknowledged (every recovered session still due).
        assert!(get_recovered_sessions_acknowledged(&dir)
            .expect("read default")
            .is_empty());
        // Latching one basename persists and reads back.
        add_recovered_session_acknowledged(&dir, "keeper-rec a").expect("ack a");
        assert_eq!(
            get_recovered_sessions_acknowledged(&dir).expect("read a"),
            vec!["keeper-rec a".to_owned()]
        );
        // A distinct session adds a second entry (a set of many).
        add_recovered_session_acknowledged(&dir, "keeper-rec b").expect("ack b");
        assert_eq!(
            get_recovered_sessions_acknowledged(&dir).expect("read a+b"),
            vec!["keeper-rec a".to_owned(), "keeper-rec b".to_owned()]
        );
        // Re-acknowledging an already-present basename is a no-op (no dup).
        add_recovered_session_acknowledged(&dir, "keeper-rec a").expect("re-ack a");
        assert_eq!(
            get_recovered_sessions_acknowledged(&dir).expect("read after re-ack"),
            vec!["keeper-rec a".to_owned(), "keeper-rec b".to_owned()]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recovered_sessions_acknowledged_degrades_to_empty_on_corrupt_value() {
        let dir = temp_dir();
        // A corrupt/legacy stored value (not a JSON string array) must not error
        // — it degrades to "nothing acknowledged" (and logs a warning) so a
        // later `add_` can re-establish the set rather than propagating.
        set_setting(&dir, UI_RECOVERED_SESSIONS_ACKNOWLEDGED_KEY, "{not-json")
            .expect("seed corrupt");
        assert!(get_recovered_sessions_acknowledged(&dir)
            .expect("corrupt value reads as empty, not an error")
            .is_empty());
        // Recovery from the corrupt state: a fresh latch persists and reads back.
        add_recovered_session_acknowledged(&dir, "keeper-rec c").expect("ack after corrupt");
        assert_eq!(
            get_recovered_sessions_acknowledged(&dir).expect("read after recovery"),
            vec!["keeper-rec c".to_owned()]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_file_import_seeds_synced_keys_and_reports_malformed_loudly() {
        let dir = temp_dir();
        // Absent file ⇒ clean no-op (the normal case).
        assert!(
            import_config_file(&dir).expect("absent is fine").is_empty(),
            "absent config.json imports nothing"
        );
        // A row the person (or a sync) already set for a synced key stays…
        set_recording_codec(&dir, "h264").expect("seed codec");
        set_debug_mode(&dir, false).expect("seed debug");
        // …while a key that never syncs is still decided by the file.
        set_setting(&dir, "ui.first_run_setup_skipped", "0").expect("seed latch");
        std::fs::write(
            dir.join(CONFIG_FILE_NAME),
            r#"{"recording.codec":"hevc","recording.scale_percent":50,"debug.mode":true,"ui.first_run_setup_skipped":"1"}"#,
        )
        .expect("write config");
        let mut imported = import_config_file(&dir).expect("import");
        imported.sort();
        assert_eq!(
            imported,
            vec!["recording.scale_percent", "ui.first_run_setup_skipped"]
        );
        assert_eq!(get_recording_codec(&dir).expect("codec"), "h264");
        assert_eq!(get_recording_scale_percent(&dir).expect("scale"), 50);
        assert!(!get_debug_mode(&dir).expect("debug"));
        assert_eq!(
            get_setting(&dir, "ui.first_run_setup_skipped").expect("latch"),
            Some("1".to_owned())
        );
        // Every launch imports again, and still changes nothing synced.
        assert_eq!(
            import_config_file(&dir).expect("again"),
            vec!["ui.first_run_setup_skipped"]
        );
        assert_eq!(get_recording_codec(&dir).expect("codec"), "h264");
        // Malformed JSON ⇒ a loud Err, and the prior imports stay intact.
        std::fs::write(dir.join(CONFIG_FILE_NAME), "{not json").expect("write bad");
        assert!(import_config_file(&dir).is_err(), "malformed is an Err");
        assert_eq!(get_recording_scale_percent(&dir).expect("scale intact"), 50);
        // A nested value is rejected too (flat scalars only).
        std::fs::write(
            dir.join(CONFIG_FILE_NAME),
            r#"{"recording":{"codec":"h264"}}"#,
        )
        .expect("write nested");
        assert!(import_config_file(&dir).is_err(), "non-scalar is an Err");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn debug_mode_defaults_off_and_round_trips() {
        let dir = temp_dir();
        // Absent ⇒ off (on-disk logs are opt-in).
        assert!(!get_debug_mode(&dir).expect("read default"));
        set_debug_mode(&dir, true).expect("enable");
        assert!(get_debug_mode(&dir).expect("read back on"));
        set_debug_mode(&dir, false).expect("disable");
        assert!(!get_debug_mode(&dir).expect("read back off"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The one setting in this table that defaults **on**, and the reason it
    /// needs its own test: a reader that fell back to `== Some("1")` like its
    /// neighbours would leave every existing install — none of which has this
    /// row — with background updates off, which is exactly the behaviour the
    /// feature replaces. An explicit `"0"` must be the only way to get there.
    #[test]
    fn auto_update_defaults_on_and_round_trips() {
        let dir = temp_dir();
        assert!(
            get_auto_update(&dir).expect("read default"),
            "an install that never answered updates in the background"
        );
        set_auto_update(&dir, false).expect("disable");
        assert!(!get_auto_update(&dir).expect("read back off"));
        set_auto_update(&dir, true).expect("enable");
        assert!(get_auto_update(&dir).expect("read back on"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Absent must read as on: the daily log upload is default-on, and every
    /// install that predates the key has no row. An explicit `"0"` is the
    /// only way off.
    #[test]
    fn log_upload_defaults_on_and_round_trips() {
        let dir = temp_dir();
        assert!(
            get_log_upload(&dir).expect("read default"),
            "an install that never answered uploads its log daily"
        );
        set_log_upload(&dir, false).expect("disable");
        assert!(!get_log_upload(&dir).expect("read back off"));
        set_log_upload(&dir, true).expect("enable");
        assert!(get_log_upload(&dir).expect("read back on"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn menu_bar_presence_defaults_off_and_round_trips() {
        let dir = temp_dir();
        // Absent ⇒ off (the tray is opt-in).
        assert!(!get_menu_bar_presence(&dir).expect("read default"));
        set_menu_bar_presence(&dir, true).expect("enable");
        assert!(get_menu_bar_presence(&dir).expect("read back on"));
        set_menu_bar_presence(&dir, false).expect("disable");
        assert!(!get_menu_bar_presence(&dir).expect("read back off"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn start_view_defaults_to_journey_and_round_trips() {
        let dir = temp_dir();
        assert_eq!(get_start_view(&dir).expect("read default"), "journey");
        for view in ["inbox", "home", "agents", "journey"] {
            set_start_view(&dir, view).expect("persist valid view");
            assert_eq!(get_start_view(&dir).expect("read back"), view);
        }
        assert!(set_start_view(&dir, "unknown").is_err());
        assert!(set_start_view(&dir, "sessions").is_err());
        // Legacy sessions board row is preserved on read so startup redirects to Companion on the river.
        set_setting(&dir, "ui.start_view", "sessions").expect("seed legacy sessions");
        assert_eq!(get_start_view(&dir).expect("legacy sessions"), "sessions");
        // Stray row falls back to journey.
        set_setting(&dir, "ui.start_view", "stray").expect("seed stray");
        assert_eq!(get_start_view(&dir).expect("stray fallback"), "journey");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn start_fullscreen_defaults_on_and_round_trips() {
        let dir = temp_dir();
        assert!(get_start_fullscreen(&dir).expect("read default"));
        set_start_fullscreen(&dir, false).expect("disable");
        assert!(!get_start_fullscreen(&dir).expect("read back off"));
        assert_eq!(
            get_setting(&dir, "ui.start_fullscreen").expect("raw off"),
            Some("0".to_owned())
        );
        set_start_fullscreen(&dir, true).expect("enable");
        assert!(get_start_fullscreen(&dir).expect("read back on"));
        assert_eq!(
            get_setting(&dir, "ui.start_fullscreen").expect("raw on"),
            Some("1".to_owned())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_files_in_window_defaults_off_and_round_trips() {
        let dir = temp_dir();
        assert!(!get_open_files_in_window(&dir).expect("read default"));
        set_open_files_in_window(&dir, true).expect("enable");
        assert!(get_open_files_in_window(&dir).expect("read back on"));
        assert_eq!(
            get_setting(&dir, "ui.open_files_in_window").expect("raw on"),
            Some("1".to_owned())
        );
        set_open_files_in_window(&dir, false).expect("disable");
        assert!(!get_open_files_in_window(&dir).expect("read back off"));
        assert_eq!(
            get_setting(&dir, "ui.open_files_in_window").expect("raw off"),
            Some("0".to_owned())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn voice_wake_enabled_defaults_off_and_round_trips() {
        let dir = temp_dir();
        // Absent ⇒ off: an open microphone is chosen, never found on.
        assert!(!get_voice_wake_enabled(&dir).expect("read default"));
        set_voice_wake_enabled(&dir, true).expect("arm");
        assert!(get_voice_wake_enabled(&dir).expect("read back on"));
        assert_eq!(
            get_setting(&dir, "voice.wake_enabled").expect("read raw"),
            Some("1".to_owned())
        );
        set_voice_wake_enabled(&dir, false).expect("disarm");
        assert!(!get_voice_wake_enabled(&dir).expect("read back off"));
        assert_eq!(
            get_setting(&dir, "voice.wake_enabled").expect("read raw"),
            Some("0".to_owned())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn voice_wake_phrase_defaults_to_nixie_and_round_trips_verbatim() {
        let dir = temp_dir();
        assert_eq!(
            get_voice_wake_phrase(&dir).expect("read default"),
            DEFAULT_WAKE_PHRASE
        );
        set_voice_wake_phrase(&dir, "Hej Keeper").expect("write");
        // Verbatim: the box shows back what was typed; matching form is
        // `WakePhrase::parse`'s business at arm time.
        assert_eq!(
            get_voice_wake_phrase(&dir).expect("read back"),
            "Hej Keeper"
        );
        // Blank falls back to the default rather than arming nothing.
        set_voice_wake_phrase(&dir, "   ").expect("write blank");
        assert_eq!(
            get_voice_wake_phrase(&dir).expect("read blank"),
            DEFAULT_WAKE_PHRASE
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn voice_locale_defaults_to_unset_and_clears_to_unset() {
        let dir = temp_dir();
        // Absent ⇒ "choose for me".
        assert_eq!(get_voice_locale(&dir).expect("read default"), None);
        set_voice_locale(&dir, Some(" pl_PL ")).expect("write");
        // Trimmed, otherwise as typed: the comparison normalises, the table
        // does not.
        assert_eq!(
            get_voice_locale(&dir).expect("read back"),
            Some("pl_PL".to_owned())
        );
        set_voice_locale(&dir, None).expect("clear");
        assert_eq!(get_voice_locale(&dir).expect("read cleared"), None);
        assert_eq!(
            get_setting(&dir, "voice.locale").expect("read raw"),
            Some(String::new())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn voice_target_defaults_to_unset_and_clears_to_unset() {
        let dir = temp_dir();
        // Absent ⇒ nothing chosen.
        assert_eq!(get_voice_target(&dir).expect("read default"), None);
        set_voice_target(&dir, Some(" agent:nixie ")).expect("write");
        assert_eq!(
            get_voice_target(&dir).expect("read back"),
            Some("agent:nixie".to_owned())
        );
        set_voice_target(&dir, None).expect("clear");
        assert_eq!(get_voice_target(&dir).expect("read cleared"), None);
        assert_eq!(
            get_setting(&dir, "voice.target").expect("read raw"),
            Some(String::new())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn voice_stop_phrase_defaults_to_stop_and_round_trips_verbatim() {
        let dir = temp_dir();
        assert_eq!(
            get_voice_stop_phrase(&dir).expect("read default"),
            DEFAULT_STOP_PHRASE
        );
        set_voice_stop_phrase(&dir, "Dość").expect("write");
        assert_eq!(get_voice_stop_phrase(&dir).expect("read back"), "Dość");
        // Blank falls back to the default rather than leaving an answer
        // nothing can stop.
        set_voice_stop_phrase(&dir, "   ").expect("write blank");
        assert_eq!(
            get_voice_stop_phrase(&dir).expect("read blank"),
            DEFAULT_STOP_PHRASE
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // -----------------------------------------------------------------
    // The layer stack in front of the table (Story 46.6, AD-98)
    // -----------------------------------------------------------------

    use crate::config::{self, LayerTier};

    /// AD-98 in one assertion: the file keeps winning on every read. Before this
    /// story `config.json` won once at boot and the next `set_setting` erased
    /// it — so the write here, AFTER the layer is in place, must not change what
    /// the reader sees, and must still be there when the layer goes away.
    #[test]
    fn a_layer_beats_the_table_and_the_table_is_still_written() {
        let dir = temp_dir();
        set_setting(&dir, RECORDING_CODEC_KEY, "h264").expect("seed the table");
        {
            let _layers = config::install_for_test(config::layers_from(&[(
                RECORDING_CODEC_KEY,
                "hevc",
                LayerTier::UserGlobal,
            )]));
            assert_eq!(
                get_setting(&dir, RECORDING_CODEC_KEY).expect("read"),
                Some("hevc".to_owned())
            );
            // A shadowed write lands rather than being refused; the settings
            // pane reports it instead.
            set_setting(&dir, RECORDING_CODEC_KEY, "prores").expect("shadowed write");
            assert_eq!(
                get_setting(&dir, RECORDING_CODEC_KEY).expect("still the file"),
                Some("hevc".to_owned())
            );
        }
        assert_eq!(
            get_setting(&dir, RECORDING_CODEC_KEY).expect("the table underneath"),
            Some("prores".to_owned())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Story 121.2 (121.1's closure note): the record path reads the table's
    /// own row through [`stored_settings`], never the layer file's override,
    /// so a value pinned by `keeper.<host>.toml` or a folder never becomes
    /// the person's record. Read through [`get_setting`] it would.
    #[test]
    fn a_layer_files_override_never_reaches_the_record_paths_read() {
        let dir = temp_dir();
        set_setting(&dir, RECORDING_CODEC_KEY, "h264").expect("seed the table");
        {
            let _layers = config::install_for_test(config::layers_from(&[(
                RECORDING_CODEC_KEY,
                "hevc",
                LayerTier::UserGlobal,
            )]));
            assert_eq!(
                get_setting(&dir, RECORDING_CODEC_KEY).expect("layered read"),
                Some("hevc".to_owned())
            );
            assert_eq!(
                stored_settings(&dir, &[RECORDING_CODEC_KEY])
                    .expect("the table's row")
                    .get(RECORDING_CODEC_KEY)
                    .map(String::as_str),
                Some("h264")
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The ordering claim, proved rather than asserted: with a `data_dir` that
    /// cannot be opened at all, a layered read still succeeds. It can only do
    /// that if the overlay is consulted BEFORE [`open`] — which is the point,
    /// since `open` is a connection, a WAL pragma and eight `CREATE TABLE IF NOT
    /// EXISTS` statements that a layered read must not pay for.
    ///
    /// Move the overlay check below `open` and this fails with the
    /// `DirUnavailable` the unlayered read below already proves is waiting.
    #[test]
    fn the_overlay_is_consulted_before_the_database_is_opened() {
        let dir = temp_dir();
        std::fs::create_dir_all(&dir).expect("create the scratch dir");
        // A FILE where the data dir should be: `create_dir_all` cannot succeed.
        let blocked = dir.join("not-a-directory");
        std::fs::write(&blocked, b"x").expect("write the blocker");
        // Proof the probe is real: an unlayered read of the same path fails.
        assert!(
            get_setting(&blocked, RECORDING_CODEC_KEY).is_err(),
            "the probe must be a path the database layer genuinely cannot use"
        );
        let _layers = config::install_for_test(config::layers_from(&[(
            RECORDING_CODEC_KEY,
            "hevc",
            LayerTier::UserGlobal,
        )]));
        assert_eq!(
            get_setting(&blocked, RECORDING_CODEC_KEY).expect("resolved without a database"),
            Some("hevc".to_owned())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Layering lands in `get_setting`, so all ~40 typed getters inherit it —
    /// **with their clamping intact**, because what the overlay hands back is a
    /// string in exactly the convention the table stores and the getter parses.
    ///
    /// Three of them here, each with a different shape of guard: a two-sided
    /// `clamp`, a one-sided `min`, and a normalize-to-a-legal-set. An
    /// out-of-range hand-edit degrades to the documented default rather than
    /// reaching the sidecar.
    #[test]
    fn a_layer_value_out_of_range_still_clamps_in_the_typed_getter() {
        let dir = temp_dir();
        let _layers = config::install_for_test(config::layers_from(&[
            // clamp(100, 5000)
            (RECORDING_SEGMENT_MB_KEY, "99999", LayerTier::UserGlobal),
            // clamp(1, 600)
            (
                RECORDING_DURATION_CAP_MINUTES_KEY,
                "0",
                LayerTier::UserGlobal,
            ),
            // min(60)
            (UNDO_SEND_WINDOW_KEY, "99", LayerTier::UserGlobal),
            // not a number at all ⇒ the documented default
            (RECORDING_FPS_KEY, "banana", LayerTier::MainMachine),
        ]));
        assert_eq!(
            get_recording_segment_mb(&dir).expect("segment"),
            RECORDING_SEGMENT_MB_MAX
        );
        assert_eq!(
            get_recording_duration_cap_minutes(&dir).expect("cap"),
            RECORDING_DURATION_CAP_MINUTES_MIN
        );
        assert_eq!(
            get_undo_send_window(&dir).expect("undo"),
            UNDO_SEND_WINDOW_MAX
        );
        assert_eq!(get_recording_fps(&dir).expect("fps"), RECORDING_FPS_DEFAULT);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An in-range layer value passes through the same getters unchanged — the
    /// clamp test above would also pass if layering did nothing at all.
    #[test]
    fn a_layer_value_in_range_reaches_the_typed_getter_unchanged() {
        let dir = temp_dir();
        let _layers = config::install_for_test(config::layers_from(&[
            (RECORDING_SEGMENT_MB_KEY, "800", LayerTier::UserGlobal),
            (UNDO_SEND_WINDOW_KEY, "3", LayerTier::UserGlobal),
            (RECORDING_FPS_KEY, "30", LayerTier::UserGlobal),
        ]));
        assert_eq!(get_recording_segment_mb(&dir).expect("segment"), 800);
        assert_eq!(get_undo_send_window(&dir).expect("undo"), 3);
        assert_eq!(get_recording_fps(&dir).expect("fps"), 30);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The un-namespaced keys that predate the `recording.*` / `notify.*`
    /// namespaces resolve through the overlay like any other — nothing in the
    /// lookup is keyed on a dot.
    #[test]
    fn the_legacy_un_namespaced_keys_resolve_through_a_layer() {
        let dir = temp_dir();
        set_setting(&dir, "honor_remote_deletions", "off").expect("seed");
        // The spellings a layer FILE actually produces (`Shape::coerce`), not
        // the `"1"`/`"0"` a convention-blind mapping would have written: these
        // two keys predate that convention and their readers compare against
        // `"on"` and `"true"`. Asserted through the real getter, because
        // "resolves to a string" is not the promise — "the setting is on" is.
        let _layers = config::install_for_test(config::layers_from(&[
            ("honor_remote_deletions", "on", LayerTier::UserGlobal),
            ("favorites_collapsed", "true", LayerTier::MainShared),
        ]));
        assert!(
            crate::archive::get_honor_remote_deletions(&dir).expect("policy"),
            "a layer saying on must read as on"
        );
        assert_eq!(
            get_setting(&dir, "favorites_collapsed").expect("read"),
            Some("true".to_owned()),
            "the shell's getter compares against \"true\""
        );
    }

    /// A key no layer mentions still comes from the table, and an unset key is
    /// still `None`. The overlay adds a lookup; it does not replace one.
    #[test]
    fn an_unlayered_key_still_comes_from_the_table() {
        let dir = temp_dir();
        set_setting(&dir, RECORDING_CODEC_KEY, "h264").expect("seed");
        let _layers = config::install_for_test(config::layers_from(&[(
            RECORDING_FPS_KEY,
            "60",
            LayerTier::UserGlobal,
        )]));
        assert_eq!(
            get_setting(&dir, RECORDING_CODEC_KEY).expect("table"),
            Some("h264".to_owned())
        );
        assert_eq!(get_setting(&dir, "nothing.sets.this").expect("unset"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `config.json` is the bottom of the stack: it writes rows, and any TOML
    /// layer outranks the rows. Both stores name the same key here, and the file
    /// layer wins.
    #[test]
    fn a_toml_layer_outranks_an_imported_config_json() {
        let dir = temp_dir();
        std::fs::create_dir_all(&dir).expect("create the data dir");
        std::fs::write(
            dir.join(CONFIG_FILE_NAME),
            br#"{"recording.codec": "h264", "recording.fps": 15}"#,
        )
        .expect("write config.json");
        let imported = import_config_file(&dir).expect("import");
        assert_eq!(imported.len(), 2);
        let _layers = config::install_for_test(config::layers_from(&[(
            RECORDING_CODEC_KEY,
            "hevc",
            LayerTier::UserGlobal,
        )]));
        assert_eq!(
            get_setting(&dir, RECORDING_CODEC_KEY).expect("layer wins"),
            Some("hevc".to_owned())
        );
        // A key config.json sets and no layer mentions still decides.
        assert_eq!(get_recording_fps(&dir).expect("fps from json"), 15);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_t3_thread_link_accepts_local_linked_and_app_links_and_drops_host() {
        for (raw, expected_env, expected_thread) in [
            ("http://127.0.0.1:3773/env-local/t-1", "env-local", "t-1"),
            (
                "https://example.invalid/threads/env-1/t-2?prompt=ignored#top",
                "env-1",
                "t-2",
            ),
            (
                "http://127.0.0.1:3773/linked/env-via/env-peer/t-3?connect=true",
                "env-peer",
                "t-3",
            ),
            (
                "t3code://threads/env-2/mcp%3Alaunch%3Aabc",
                "env-2",
                "mcp:launch:abc",
            ),
            (
                "t3code-dev://linked/env-via/env-peer/t-4",
                "env-peer",
                "t-4",
            ),
            (
                "/linked/env-via/env-peer/t-5?connect=true",
                "env-peer",
                "t-5",
            ),
            ("/env-local/t-6", "env-local", "t-6"),
        ] {
            let (env, thread) = parse_t3_thread_link(raw).expect(raw);
            assert_eq!(env, expected_env, "{raw}");
            assert_eq!(thread, expected_thread, "{raw}");
        }

        for invalid in [
            "",
            "   ",
            "http://127.0.0.1:3773/",
            "http://127.0.0.1:3773/new?prompt=hi",
            "http://127.0.0.1:3773/pair#token=abc",
            "http://127.0.0.1:3773/env-local",
            "http://127.0.0.1:3773/../t-1",
            "http://127.0.0.1:3773/env/..",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "not a url",
        ] {
            assert!(
                parse_t3_thread_link(invalid).is_err(),
                "must reject {invalid:?}"
            );
        }
    }

    #[test]
    fn pinned_conversation_and_hotkey_round_trip_and_clear() {
        let dir = temp_dir();
        assert_eq!(get_pinned_conversation(&dir).expect("empty"), None);
        assert_eq!(get_pinned_hotkey(&dir).expect("empty hotkey"), "");

        let saved = set_pinned_conversation(
            &dir,
            &crate::vm::PinnedConversationVm {
                label: "  Harbor guide  ".to_owned(),
                thread_id: "t-42".to_owned(),
                environment_id: Some("env-peer".to_owned()),
            },
        )
        .expect("save");
        assert_eq!(saved.label, "Harbor guide");
        assert_eq!(saved.thread_id, "t-42");
        assert_eq!(saved.environment_id.as_deref(), Some("env-peer"));
        assert_eq!(get_pinned_conversation(&dir).expect("read"), Some(saved));

        // Blank label falls back to the neutral default, never a hardcoded name.
        let fallback = set_pinned_conversation(
            &dir,
            &crate::vm::PinnedConversationVm {
                label: "   ".to_owned(),
                thread_id: "t-local".to_owned(),
                environment_id: None,
            },
        )
        .expect("fallback label");
        assert_eq!(fallback.label, DEFAULT_PINNED_LABEL);

        clear_pinned_conversation(&dir).expect("clear");
        assert_eq!(get_pinned_conversation(&dir).expect("cleared"), None);

        set_pinned_hotkey(&dir, "Control+Alt+P").expect("set hotkey");
        assert_eq!(
            get_pinned_hotkey(&dir).expect("read hotkey"),
            "Control+Alt+P"
        );
        set_pinned_hotkey(&dir, "").expect("clear hotkey");
        assert_eq!(get_pinned_hotkey(&dir).expect("cleared hotkey"), "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_settings_atomic_commits_group_and_deletes_in_one_transaction() {
        let dir = temp_dir();
        apply_settings_atomic(
            &dir,
            &[
                ("account.settings_preview_opt_in", Some("1")),
                ("account.settings_preview_machine", Some("fp-a")),
                ("account.settings_preview_subject", Some("subj-a")),
            ],
        )
        .expect("atomic write");
        let rows = stored_settings(
            &dir,
            &[
                "account.settings_preview_opt_in",
                "account.settings_preview_machine",
                "account.settings_preview_subject",
            ],
        )
        .expect("read");
        assert_eq!(
            rows.get("account.settings_preview_opt_in")
                .map(String::as_str),
            Some("1")
        );
        assert_eq!(
            rows.get("account.settings_preview_machine")
                .map(String::as_str),
            Some("fp-a")
        );
        assert_eq!(
            rows.get("account.settings_preview_subject")
                .map(String::as_str),
            Some("subj-a")
        );

        apply_settings_atomic(
            &dir,
            &[
                ("account.settings_preview_opt_in", Some("0")),
                ("account.settings_preview_machine", None),
                ("account.settings_preview_subject", None),
            ],
        )
        .expect("atomic clear");
        let rows = stored_settings(
            &dir,
            &[
                "account.settings_preview_opt_in",
                "account.settings_preview_machine",
                "account.settings_preview_subject",
            ],
        )
        .expect("read after clear");
        assert_eq!(
            rows.get("account.settings_preview_opt_in")
                .map(String::as_str),
            Some("0")
        );
        assert!(!rows.contains_key("account.settings_preview_machine"));
        assert!(!rows.contains_key("account.settings_preview_subject"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
