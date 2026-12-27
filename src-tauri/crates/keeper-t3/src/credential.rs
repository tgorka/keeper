//! keeper's credential (CO/AD-5) and the window's session (CO/AD-8), kept in
//! keeper's secret store under `companion/<environment id>` as one JSON
//! record: `{token, sessionId, scopes, expiresAtMs, window, revoked, owed}`.
//!
//! The token is read from the store at the start of a call and dropped at its
//! end; it is never an argument, a log line, a port type or a `Debug` output.
//! A credential the person revoked in T3 leaves a tombstone, `{revoked:
//! true}` without the token, until keeper connects again.
//!
//! **Every write of the record needs the credentials' lock** ([`Held`]), from
//! what it loads to what it stores: an answer about one session that comes late
//! never changes what is kept of the next. **A session keeper no longer uses
//! is owed an end** (`owed`) until T3 took it or its time is up; one T3 could
//! not be told of is tried again. What is owed while the store keeps nothing is
//! remembered for as long as keeper runs.

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError, Weak};
use std::time::Duration;

use keeper_ports::companion::{
    CompanionError, Grant, GrantState, SecretError, WindowCode, WindowSession,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::OwnedMutexGuard;

use crate::cli::{self, Cli, Issued};
use crate::decode::ms;
use crate::discover::Found;
use crate::http::{self, Denied};
use crate::{limits, list_credential, refused, T3Server};

/// A credential: it prints as `<token>`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Token(String);

impl Token {
    pub fn new(value: String) -> Self {
        Self(value)
    }

    /// The `Authorization` header's value.
    pub fn bearer(&self) -> String {
        format!("Bearer {}", self.0)
    }

    /// The credential itself, for the one place that must hold it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<token>")
    }
}

/// The window's session, as keeper remembers it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WindowRecord {
    pub expires_at_ms: u64,
}

/// A session of keeper's T3 has not ended yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Owed {
    pub session_id: String,
    /// When it ends by itself.
    pub expires_at_ms: u64,
}

/// What the secret store holds for one server home.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Record {
    pub token: Option<Token>,
    pub session_id: Option<String>,
    pub scopes: Vec<String>,
    pub expires_at_ms: u64,
    pub window: Option<WindowRecord>,
    pub revoked: bool,
    pub owed: Vec<Owed>,
}

impl Record {
    /// Whether nothing of it is worth keeping.
    fn is_empty(&self) -> bool {
        self.token.is_none() && self.window.is_none() && !self.revoked && self.owed.is_empty()
    }

    /// Whether keeper wrote it: it holds something, and a token with the
    /// session it is of.
    fn is_whole(&self) -> bool {
        !self.is_empty() && (self.token.is_none() || self.session_id.is_some())
    }

    /// What a call at `now_ms` carries, or why it carries nothing.
    pub fn credential(self, now_ms: u64) -> Result<Credential, CompanionError> {
        if self.revoked {
            return Err(CompanionError::Revoked);
        }
        if self.expires_at_ms <= now_ms {
            return Err(CompanionError::NotConnected);
        }
        match (self.token, self.session_id) {
            (Some(token), Some(session_id)) => Ok(Credential { token, session_id }),
            _ => Err(CompanionError::NotConnected),
        }
    }

    /// The session this record is of, when T3 still has it to end.
    fn session(&self) -> Option<Owed> {
        let session_id = self.session_id.clone().filter(|_| !self.revoked)?;
        Some(Owed {
            session_id,
            expires_at_ms: self.expires_at_ms,
        })
    }
}

/// keeper's credential as a call uses it, and the session it is of.
#[derive(Debug)]
pub(crate) struct Credential {
    pub token: Token,
    pub session_id: String,
}

/// Which of keeper's two credentials: each has a record of its own, and the
/// scopes it must be granted exactly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Asked {
    /// keeper's own (CO/AD-5).
    First,
    /// The one that lists the linked machines (AA/AD-11).
    List,
}

impl Asked {
    /// What its record is kept under for the home `environment_id`.
    pub fn home(self, environment_id: &str) -> String {
        match self {
            Self::First => environment_id.to_owned(),
            Self::List => list_credential::home(environment_id),
        }
    }

    fn scopes(self) -> &'static [&'static str] {
        match self {
            Self::First => &cli::SCOPES,
            Self::List => &[cli::LIST_SCOPE],
        }
    }

    /// Its session's label in T3.
    fn label(self) -> &'static str {
        match self {
            Self::First => cli::LABEL,
            Self::List => cli::LIST_LABEL,
        }
    }
}

/// The credentials' lock, held: every change of the record is made under it.
/// A write takes a share of it along, so one still under way when its caller
/// stops waiting is over before the next change begins.
#[derive(Clone)]
pub(crate) struct Held {
    _lock: Arc<OwnedMutexGuard<()>>,
}

/// How long after a session could not be ended `check` tries it again.
const OWED_AGAIN_MS: u64 = 10 * 60 * 1000;

/// Per-[`T3Server`] in-memory cache of `Option<Record>` by `environment_id`,
/// keyed by a [`Weak`] handle to the server's `Inner::credentials` mutex so
/// dropped servers are automatically pruned with zero ABA address reuse.
/// A monotonic `generation` prevents an in-flight unlocked `load()` from
/// overwriting a concurrent `store()` or invalidation.
struct ServerCache {
    owner: Weak<tokio::sync::Mutex<()>>,
    generation: u64,
    records: BTreeMap<String, Option<Record>>,
}

static RECORD_CACHE: LazyLock<Mutex<Vec<ServerCache>>> = LazyLock::new(|| Mutex::new(Vec::new()));

fn with_server_cache<R>(
    owner: &Arc<tokio::sync::Mutex<()>>,
    f: impl FnOnce(&mut ServerCache) -> R,
) -> R {
    let mut all = RECORD_CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    all.retain(|entry| entry.owner.strong_count() > 0);
    let weak = Arc::downgrade(owner);
    if let Some(index) = all
        .iter()
        .position(|entry| Weak::ptr_eq(&entry.owner, &weak))
    {
        return f(&mut all[index]);
    }
    all.push(ServerCache {
        owner: weak,
        generation: 0,
        records: BTreeMap::new(),
    });
    let last = all.len() - 1;
    f(&mut all[last])
}

/// The key of a home's record.
pub(crate) fn key(environment_id: &str) -> String {
    format!("companion/{environment_id}")
}

fn store_refused() -> CompanionError {
    refused("keeper's secret store did not answer")
}

/// `first` and what `then` has beside it.
fn both(mut first: Vec<Owed>, then: Vec<Owed>) -> Vec<Owed> {
    for owed in then {
        if !first.iter().any(|one| one.session_id == owed.session_id) {
            first.push(owed);
        }
    }
    first
}

/// Whether `scopes` are exactly the ones keeper asked for.
fn as_asked(scopes: &[String], asked: Asked) -> bool {
    let mut granted: Vec<&str> = scopes.iter().map(String::as_str).collect();
    granted.sort_unstable();
    granted.dedup();
    let mut asked = asked.scopes().to_vec();
    asked.sort_unstable();
    granted == asked && scopes.len() == asked.len()
}

impl T3Server {
    fn cached_record(&self, environment_id: &str) -> Result<Option<Record>, u64> {
        with_server_cache(&self.inner().credentials, |cache| {
            cache
                .records
                .get(environment_id)
                .cloned()
                .ok_or(cache.generation)
        })
    }

    fn populate_cache(&self, environment_id: &str, generation: u64, record: Option<Record>) {
        with_server_cache(&self.inner().credentials, |cache| {
            if cache.generation == generation && !cache.records.contains_key(environment_id) {
                cache.records.insert(environment_id.to_owned(), record);
            }
        });
    }

    pub(crate) fn invalidate_cache(&self, environment_id: &str) {
        with_server_cache(&self.inner().credentials, |cache| {
            cache.generation = cache.generation.wrapping_add(1);
            cache.records.remove(environment_id);
        });
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn clear_cache(&self) {
        with_server_cache(&self.inner().credentials, |cache| {
            cache.generation = cache.generation.wrapping_add(1);
            cache.records.clear();
        });
    }

    async fn secrets<T: Send + 'static>(
        &self,
        work: impl FnOnce(&dyn keeper_ports::companion::Secrets) -> Result<T, SecretError>
            + Send
            + 'static,
    ) -> Result<T, SecretError> {
        let secrets = Arc::clone(&self.inner().config.secrets);
        tokio::task::spawn_blocking(move || work(secrets.as_ref()))
            .await
            .unwrap_or_else(|_| Err(SecretError("the store's call did not finish".to_owned())))
    }

    /// The record for `environment_id`. A store that does not answer, and a
    /// record that is not one, are errors and never an absence: a session may
    /// be behind either.
    pub(crate) async fn load(
        &self,
        environment_id: &str,
    ) -> Result<Option<Record>, CompanionError> {
        let generation = match self.cached_record(environment_id) {
            Ok(cached) => return Ok(cached),
            Err(generation) => generation,
        };
        let key = key(environment_id);
        let text = self
            .secrets(move |secrets| secrets.get(&key))
            .await
            .map_err(|_| store_refused())?;
        let record = text
            .map(|text| {
                serde_json::from_str(&text)
                    .ok()
                    .filter(Record::is_whole)
                    .ok_or_else(|| {
                        refused(
                            "What keeper's secret store holds of T3's credential is unreadable, so disconnect and connect again",
                        )
                    })
            })
            .transpose()?;
        self.populate_cache(environment_id, generation, record.clone());
        Ok(record)
    }

    /// Keep `record`, or nothing when it is empty.
    async fn store(
        &self,
        held: &Held,
        environment_id: &str,
        record: &Record,
    ) -> Result<(), CompanionError> {
        let key = key(environment_id);
        let empty = record.is_empty();
        let text = if empty {
            None
        } else {
            Some(serde_json::to_string(record).map_err(|_| CompanionError::Protocol)?)
        };
        // Invalidate before writing so concurrent readers do not observe the
        // pre-write record while the blocking store call runs.
        self.invalidate_cache(environment_id);
        let held = held.clone();
        let credentials = Arc::clone(&self.inner().credentials);
        let env = environment_id.to_owned();
        let next = (!empty).then(|| record.clone());
        let secrets = Arc::clone(&self.inner().config.secrets);
        // Publish or invalidate the cache inside the blocking task before `_held`
        // drops so caller cancellation cannot leave stale active credentials cached.
        tokio::task::spawn_blocking(move || {
            let _held = held;
            let result = match text {
                Some(text) => secrets.set(&key, &text),
                None => secrets.delete(&key),
            };
            with_server_cache(&credentials, |cache| {
                cache.generation = cache.generation.wrapping_add(1);
                match (&result, next) {
                    (Ok(()), Some(record)) => {
                        cache.records.insert(env, Some(record));
                    }
                    _ => {
                        cache.records.remove(&env);
                    }
                }
            });
            result
        })
        .await
        .unwrap_or_else(|_| Err(SecretError("the store's call did not finish".to_owned())))
        .map_err(|_| store_refused())
    }

    /// Forget the window's session kept for `environment_id`.
    async fn forget_window(&self, held: &Held, environment_id: &str) -> Result<(), CompanionError> {
        if let Some(mut record) = self.load(environment_id).await? {
            if record.window.take().is_some() {
                self.store(held, environment_id, &record).await?;
            }
        }
        Ok(())
    }

    /// The server said session `session_id` was revoked: when it is the one
    /// kept, drop its token and keep the tombstone. Whether it was.
    pub(crate) async fn tombstone(
        &self,
        held: &Held,
        environment_id: &str,
        session_id: &str,
    ) -> bool {
        self.invalidate_cache(environment_id);
        let record = match self.load(environment_id).await {
            Ok(Some(record)) if record.session_id.as_deref() == Some(session_id) => record,
            Ok(_) => return false,
            // Not told: the call that was refused stands as it is.
            Err(_) => return true,
        };
        let tombstone = Record {
            token: None,
            revoked: true,
            ..record
        };
        if self.store(held, environment_id, &tombstone).await.is_err() {
            tracing::warn!("companion: the revoked credential could not be dropped from the store");
        }
        self.invalidate_cache(environment_id);
        true
    }

    /// What a call that carried `session_id`'s token answered. A session the
    /// server says was revoked is dropped, its tombstone kept. When keeper has
    /// another by now the answer says nothing of it: the call failed, and the
    /// next one carries the new token.
    pub(crate) async fn answered<T>(
        &self,
        found: &Found,
        session_id: &str,
        result: Result<T, CompanionError>,
    ) -> Result<T, CompanionError> {
        self.answered_for(&found.facts.environment_id, session_id, result)
            .await
    }

    /// [`T3Server::answered`], of the credential whose record is kept under
    /// `home`.
    pub(crate) async fn answered_for<T>(
        &self,
        home: &str,
        session_id: &str,
        result: Result<T, CompanionError>,
    ) -> Result<T, CompanionError> {
        if result.as_ref().err() == Some(&CompanionError::NotConnected) {
            self.invalidate_cache(home);
            return result;
        }
        if result.as_ref().err() != Some(&CompanionError::Revoked) {
            return result;
        }
        let held = self.locked().await;
        if self.tombstone(&held, home, session_id).await {
            result
        } else {
            Err(CompanionError::Unreachable)
        }
    }

    pub(crate) fn cli(&self, found: &Found) -> Result<Cli, CompanionError> {
        let inner = self.inner();
        let program = cli::resolve(&inner.config.environment, &found.home, inner.uid)?;
        Ok(Cli::new(program, found.home.clone(), inner.timing.cli))
    }

    /// End every session of `owed`: those T3 did not end, unless their own
    /// time is up.
    async fn end(&self, asked: Asked, cli: &Cli, owed: &[Owed]) -> Vec<Owed> {
        let now = self.now_ms();
        self.inner()
            .owed_again(asked, now.saturating_add(OWED_AGAIN_MS));
        let mut left = Vec::new();
        for session in owed {
            if !cli.ended(&session.session_id).await && session.expires_at_ms > now {
                left.push(session.clone());
            }
        }
        if !left.is_empty() {
            tracing::warn!(
                sessions = left.len(),
                "companion: keeper's former sessions could not be ended, and will be tried again"
            );
        }
        left
    }

    /// Keep `record`, whose `owed` is all there is to end: what the store does
    /// not keep of it is remembered. Whether the store did.
    async fn keep_owed(&self, held: &Held, environment_id: &str, record: &Record) -> bool {
        let kept = self.store(held, environment_id, record).await.is_ok();
        let unkept = if kept {
            Vec::new()
        } else {
            record.owed.clone()
        };
        self.inner().remember(environment_id, unkept);
        kept
    }

    /// End what `record` owes, and what is remembered beside it, and keep what
    /// is left.
    async fn settle(
        &self,
        held: &Held,
        asked: Asked,
        cli: &Cli,
        environment_id: &str,
        mut record: Record,
    ) {
        let owed = both(record.owed.clone(), self.inner().remembered(environment_id));
        let left = self.end(asked, cli, &owed).await;
        if left == record.owed {
            self.inner().remember(environment_id, Vec::new());
            return;
        }
        record.owed = left;
        self.keep_owed(held, environment_id, &record).await;
    }

    /// [`T3Server::settle`], when something is owed and it was not tried a
    /// moment ago; within `limit`, and nothing when it does not succeed.
    pub(crate) async fn settle_again(
        &self,
        held: &Held,
        found: &Found,
        asked: Asked,
        limit: Duration,
    ) {
        let now = self.now_ms();
        if !self.inner().owed_due(asked, now) {
            return;
        }
        self.inner()
            .owed_again(asked, now.saturating_add(OWED_AGAIN_MS));
        let environment_id = &asked.home(&found.facts.environment_id);
        let record = self
            .load(environment_id)
            .await
            .map(Option::unwrap_or_default);
        let remembered = self.inner().remembered(environment_id);
        if remembered.is_empty()
            && record
                .as_ref()
                .map_or(true, |record| record.owed.is_empty())
        {
            return;
        }
        let Ok(cli) = self.cli(found) else {
            return;
        };
        let settling = async {
            match record {
                Ok(record) => {
                    self.settle(held, asked, &cli, environment_id, record).await;
                }
                // What does not read is not written over: the person is told.
                Err(_) => {
                    let left = self.end(asked, &cli, &remembered).await;
                    self.inner().remember(environment_id, left);
                }
            }
        };
        let _ = tokio::time::timeout(limit, settling).await;
    }

    /// Issue keeper's session and keep it in place of `previous`, whose
    /// session is then ended; the window's record is kept as `window` says.
    async fn take(
        &self,
        held: &Held,
        found: &Found,
        asked: Asked,
        previous: Option<Record>,
        window: Option<WindowRecord>,
    ) -> Result<Grant, CompanionError> {
        let cli = self.cli(found)?;
        let environment_id = &asked.home(&found.facts.environment_id);
        let previous = previous.unwrap_or_default();
        let issued: Issued = match asked {
            Asked::First => cli.issue().await?,
            Asked::List => self.issue_for_list(found).await?,
        };
        let now = self.now_ms();
        let conservative_expiry = || now.saturating_add(list_credential::HOLDS_MAX_MS);
        let usable_expiry = issued.expires_at_ms.filter(|&at| at > now);
        let Some(scopes) = issued.scopes.filter(|scopes| as_asked(scopes, asked)) else {
            let expiry = usable_expiry.unwrap_or_else(conservative_expiry);
            if cli.ended(&issued.session_id).await {
                return Err(refused(
                    "T3 granted keeper other permissions than it asked for, so keeper gave them back",
                ));
            }
            self.owe(held, environment_id, previous, issued.session_id, expiry)
                .await;
            return Err(refused(
                "T3 granted keeper other permissions than it asked for, and could not be told to take them back",
            ));
        };
        let (Some(token), Some(expires_at_ms)) = (issued.token, usable_expiry) else {
            let expiry = usable_expiry.unwrap_or_else(conservative_expiry);
            if !cli.ended(&issued.session_id).await {
                self.owe(held, environment_id, previous, issued.session_id, expiry)
                    .await;
            }
            return Err(CompanionError::Protocol);
        };
        let grant = Grant {
            session_id: issued.session_id.clone(),
            scopes: scopes.clone(),
            expires_at_ms,
        };
        // Owed before the new one is kept: whatever happens next, the former
        // session is not forgotten.
        let former = previous
            .session()
            .filter(|former| former.session_id != grant.session_id);
        let record = Record {
            token: Some(token),
            session_id: Some(issued.session_id),
            scopes,
            expires_at_ms,
            window,
            revoked: false,
            owed: previous.owed.iter().cloned().chain(former).collect(),
        };
        if self.store(held, environment_id, &record).await.is_err() {
            if cli.ended(&grant.session_id).await {
                return Err(refused(
                    "keeper's secret store did not keep the credential, so keeper gave it back",
                ));
            }
            self.owe(
                held,
                environment_id,
                previous,
                grant.session_id,
                grant.expires_at_ms,
            )
            .await;
            return Err(refused(
                "keeper's secret store did not keep the credential, and T3 could not be told to end it, so keeper will try again",
            ));
        }
        self.settle(held, asked, &cli, environment_id, record).await;
        Ok(grant)
    }

    /// A session just issued is not used, and T3 did not end it: `record` is
    /// what stays, and owes it too.
    async fn owe(
        &self,
        held: &Held,
        environment_id: &str,
        mut record: Record,
        session_id: String,
        expires_at_ms: u64,
    ) {
        let new = Owed {
            session_id,
            expires_at_ms,
        };
        let remembered = self.inner().remembered(environment_id);
        record.owed = both(both(record.owed, remembered), vec![new]);
        self.keep_owed(held, environment_id, &record).await;
    }

    /// The one lock every change of the credential holds, from what it
    /// loads to what it stores and ends: two at once would each issue, and
    /// one session would be left in T3, kept by nobody.
    pub(crate) async fn locked(&self) -> Held {
        let credentials = Arc::clone(&self.inner().credentials);
        Held {
            _lock: Arc::new(credentials.lock_owned().await),
        }
    }

    /// [`T3Server::take`], finished even when its caller stops waiting (a
    /// bounded `check`, a switch turned off): once a session is issued it is
    /// kept or ended, never left in T3. It is bounded by the command line's
    /// own limits, and holds the lock to its end.
    pub(crate) async fn take_whole(
        &self,
        held: &Held,
        found: &Found,
        asked: Asked,
        previous: Option<Record>,
        window: Option<WindowRecord>,
    ) -> Result<Grant, CompanionError> {
        let server = self.clone();
        let (held, found) = (held.clone(), found.clone());
        tokio::spawn(async move { server.take(&held, &found, asked, previous, window).await })
            .await
            .unwrap_or(Err(CompanionError::Unreachable))
    }

    /// `issue`: a new credential in place of any; the window's session is
    /// `Never` from now on. A store that cannot say what it holds is told as
    /// that, and nothing is issued: a session it may hold would be left in T3.
    pub(crate) async fn issue_grant(&self) -> Result<Grant, CompanionError> {
        let held = self.locked().await;
        let found = self.speaking().await?;
        self.invalidate_cache(&found.facts.environment_id);
        let previous = self.load(&found.facts.environment_id).await?;
        self.take_whole(&held, &found, Asked::First, previous, None)
            .await
    }

    /// Renew keeper's credential, keeping the window's record.
    async fn renew(
        &self,
        held: &Held,
        found: &Found,
        record: Record,
    ) -> Result<GrantState, CompanionError> {
        let window = record.window;
        let grant = self
            .take_whole(held, found, Asked::First, Some(record), window)
            .await?;
        Ok(GrantState::Valid {
            expires_at_ms: grant.expires_at_ms,
        })
    }

    /// `check`: whether keeper's credential holds. It is renewed only when
    /// it is known to have ended, or T3 says it holds and its last days have
    /// come; a revoked one is told and dropped, and one T3 turns away for any
    /// other reason is left for the person to connect again. A renewal, once
    /// begun, finishes even when `check`'s bound has passed.
    pub(crate) async fn check_grant(&self) -> Result<GrantState, CompanionError> {
        let held = self.locked().await;
        let found = self.speaking().await?;
        let state = self.grant_state(&held, &found).await;
        let limit = self.inner().timing.check / 2;
        self.settle_again(&held, &found, Asked::First, limit).await;
        // Nobody asks for the list's while keeper is disconnected, and what it owes
        // is owed all the same. Known without a look into the store: after a start
        // the list's own check looks there.
        let list = Asked::List.home(&found.facts.environment_id);
        if matches!(self.cached_record(&list), Ok(Some(_)))
            || !self.inner().remembered(&list).is_empty()
        {
            self.settle_again(&held, &found, Asked::List, limit).await;
        }
        state
    }

    async fn grant_state(&self, held: &Held, found: &Found) -> Result<GrantState, CompanionError> {
        let environment_id = &found.facts.environment_id;
        let Some(record) = self.load(environment_id).await? else {
            return Ok(GrantState::None);
        };
        if record.revoked {
            return Ok(GrantState::Revoked);
        }
        let Some(token) = record.token.clone() else {
            return Ok(GrantState::None);
        };
        let now = self.now_ms();
        if record.expires_at_ms <= now {
            drop(token);
            return self.renew(held, found, record).await;
        }
        let inner = self.inner();
        let url = found.base.url(&["api", "auth", "session"], None);
        let answer = http::get(
            inner,
            &url,
            Some(&token),
            inner.timing.request,
            limits::SMALL_BODY,
        )
        .await?;
        drop(token);
        match answer.status {
            200 => {
                let body: Value =
                    serde_json::from_slice(&answer.body).map_err(|_| CompanionError::Protocol)?;
                if body.get("authenticated").and_then(Value::as_bool) != Some(true) {
                    return Ok(GrantState::None);
                }
                let ends = ms(body.get("expiresAt").and_then(Value::as_str))
                    .unwrap_or(record.expires_at_ms);
                if ends <= now.saturating_add(inner.timing.renew_within_ms) {
                    return self.renew(held, found, record).await;
                }
                Ok(GrantState::Valid {
                    expires_at_ms: ends,
                })
            }
            401 => {
                self.invalidate_cache(environment_id);
                match http::denied(&answer.body) {
                    Denied::Revoked => {
                        let session_id = record.session_id.as_deref().unwrap_or_default();
                        self.tombstone(held, environment_id, session_id).await;
                        Ok(GrantState::Revoked)
                    }
                    Denied::Expired => self.renew(held, found, record).await,
                    Denied::Other => Ok(GrantState::None),
                }
            }
            status => Err(http::error_of(status, &answer.body)),
        }
    }

    /// `revoke`: end keeper's session in T3, and forget its token here.
    /// Neither waits for the other or hangs on it, and what did not happen is
    /// said. A session T3 could not be told of stays owed. Only sessions keeper
    /// knows by their id are ended: another keeper's bear the same label, so
    /// when the store does not say which one it holds, the person is told
    /// where to end it.
    pub(crate) async fn revoke_grant(&self) -> Result<(), CompanionError> {
        self.give_back(Asked::First).await
    }

    /// `revoke_list`: the same of the list's. One keeper does not hold is no
    /// failure, whatever T3 does.
    pub(crate) async fn revoke_list_grant(&self) -> Result<(), CompanionError> {
        self.give_back(Asked::List).await
    }

    async fn give_back(&self, asked: Asked) -> Result<(), CompanionError> {
        let held = self.locked().await;
        let found = self.speaking().await;
        // Not found now: forgotten all the same, for the home last found.
        let environment_id = match &found {
            Ok(found) => Some(found.facts.environment_id.clone()),
            Err(_) => self.last_environment(),
        };
        let nothing_held = |found: Result<Found, CompanionError>| match asked {
            Asked::First => found.map(drop),
            Asked::List => Ok(()),
        };
        let Some(environment_id) = environment_id else {
            return nothing_held(found);
        };
        let environment_id = asked.home(&environment_id);
        let label = asked.label();
        self.invalidate_cache(&environment_id);
        let record = self.load(&environment_id).await;
        let read = record.is_ok();
        // What the store does not hold is forgotten already.
        let absent = matches!(record, Ok(None));
        let record = record.ok().flatten().unwrap_or_default();
        let session = record.session().into_iter().collect();
        let remembered = self.inner().remembered(&environment_id);
        let owed = both(both(record.owed, remembered), session);
        if absent && owed.is_empty() {
            return nothing_held(found);
        }
        let ending = async {
            if owed.is_empty() {
                return Some(Vec::new());
            }
            let cli = self.cli(found.as_ref().ok()?).ok()?;
            Some(self.end(asked, &cli, &owed).await)
        };
        let left = Record {
            owed: owed.clone(),
            ..Record::default()
        };
        let (kept, ended) = tokio::join!(self.keep_owed(&held, &environment_id, &left), ending);
        // Not told at all: all of it is owed as before.
        let told = ended.as_ref().is_some_and(Vec::is_empty);
        let mut forgotten = kept || absent;
        if let Some(owed) = ended.filter(|ended| !kept || *ended != left.owed) {
            let left = Record {
                owed,
                ..Record::default()
            };
            forgotten |= self.keep_owed(&held, &environment_id, &left).await;
        }
        match (read, forgotten, told) {
            (false, true, _) => Err(refused(&format!(
                "keeper forgot its credential but could not read which session it was of, so end the one named {label} in T3's settings, which list the sessions",
            ))),
            (false, false, _) => Err(refused(&format!(
                "keeper's secret store does not answer and still holds the credential, so end the session named {label} in T3's settings, which list the sessions",
            ))),
            (true, true, true) => Ok(()),
            (true, true, false) => {
                found?;
                Err(refused(
                    "keeper forgot its credential, but T3 could not be told to end it, and keeper will try again",
                ))
            }
            (true, false, true) => Err(refused(
                "T3 ended keeper's session, but keeper's secret store did not forget the credential",
            )),
            (true, false, false) => Err(refused(
                "keeper's secret store did not forget the credential, and T3 could not be told to end it",
            )),
        }
    }

    /// `window_session`: what keeper remembers of the window's session for a
    /// server already discovered.
    pub(crate) async fn window_state_for(
        &self,
        found: &Found,
    ) -> Result<WindowSession, CompanionError> {
        let window = self
            .load(&found.facts.environment_id)
            .await?
            .and_then(|record| record.window);
        Ok(match window {
            None => WindowSession::Never,
            Some(window) if window.expires_at_ms > self.now_ms() => WindowSession::Holds {
                expires_at_ms: window.expires_at_ms,
            },
            Some(_) => WindowSession::Expired,
        })
    }

    /// `window_session`: what keeper remembers of the window's session.
    pub(crate) async fn window_state(&self) -> Result<WindowSession, CompanionError> {
        let found = self.speaking_uncredentialed().await?;
        self.window_state_for(&found).await
    }

    /// `window_code`: a one-time code that signs the window in at
    /// `<origin>/pair#token=<code>`, remembered for 30 days. The server is
    /// found and checked again once T3 issued it: a code whose server is gone
    /// from that origin is taken back, and never given to who came after.
    pub(crate) async fn window_sign_in(&self) -> Result<WindowCode, CompanionError> {
        let held = self.locked().await;
        let found = self.speaking().await?;
        let environment_id = &found.facts.environment_id;
        let mut record = self
            .load(environment_id)
            .await?
            .ok_or(CompanionError::NotConnected)?;
        if record.revoked {
            return Err(CompanionError::Revoked);
        }
        if record.token.is_none() {
            return Err(CompanionError::NotConnected);
        }
        let cli = self.cli(&found)?;
        let pairing = cli.pairing().await?;
        record.window = Some(WindowRecord {
            expires_at_ms: self.now_ms().saturating_add(self.inner().timing.window_ms),
        });
        let kept = async {
            let again = self.speaking().await?;
            if again.base != found.base || again.facts.environment_id != *environment_id {
                return Err(CompanionError::Unreachable);
            }
            self.store(&held, environment_id, &record).await
        };
        if let Err(error) = kept.await {
            if cli.unpair(&pairing.id).await.is_err() {
                tracing::warn!("companion: a one-time code nobody was given could not be ended");
            }
            return Err(error);
        }
        let origin = found.base.origin();
        let escaped: String =
            url::form_urlencoded::byte_serialize(pairing.code.expose().as_bytes()).collect();
        let url = format!("{origin}/pair#token={escaped}");
        Ok(WindowCode { url, origin })
    }

    /// `window_revoke`: end every session labelled `keeper window` in T3 and
    /// forget the window's here, whatever T3 answered.
    pub(crate) async fn window_end(&self) -> Result<(), CompanionError> {
        let held = self.locked().await;
        let found = match self.speaking().await {
            Ok(found) => found,
            Err(error) => {
                if let Some(environment_id) = self.last_environment() {
                    self.forget_window(&held, &environment_id).await?;
                }
                return Err(error);
            }
        };
        let told = match self.cli(&found) {
            Ok(cli) => cli.end_labelled(cli::WINDOW_LABEL).await,
            Err(error) => Err(error),
        };
        let forgotten = self.forget_window(&held, &found.facts.environment_id).await;
        match (forgotten, told) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(error), Ok(())) => Err(error),
            (Ok(()), Err(_)) => Err(refused(
                "keeper forgot the companion window's session, but T3 could not be told to end it",
            )),
            (Err(_), Err(_)) => Err(refused(
                "keeper's secret store did not forget the companion window's session, and T3 could not be told to end it",
            )),
        }
    }
}

#[cfg(all(test, unix))]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use keeper_ports::companion::{
        CompanionError, CompanionServer as _, GrantState, SecretError, Secrets,
    };
    use keeper_testkit::companion::MemorySecrets;

    use crate::tests::connected;
    use crate::{Config, T3Server, Timing};

    #[derive(Default)]
    struct CountingSecrets {
        inner: MemorySecrets,
        gets: AtomicUsize,
        sets: AtomicUsize,
        deletes: AtomicUsize,
    }

    impl CountingSecrets {
        fn gets(&self) -> usize {
            self.gets.load(Ordering::SeqCst)
        }
        fn sets(&self) -> usize {
            self.sets.load(Ordering::SeqCst)
        }
        fn deletes(&self) -> usize {
            self.deletes.load(Ordering::SeqCst)
        }
    }

    impl Secrets for CountingSecrets {
        fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
            self.gets.fetch_add(1, Ordering::SeqCst);
            self.inner.get(key)
        }
        fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
            self.sets.fetch_add(1, Ordering::SeqCst);
            self.inner.set(key, value)
        }
        fn delete(&self, key: &str) -> Result<(), SecretError> {
            self.deletes.fetch_add(1, Ordering::SeqCst);
            self.inner.delete(key)
        }
    }

    /// Cache hit avoids redundant `Secrets::get` calls across repeated reads,
    /// checks, socket calls, and `window_session`, and reloads cleanly after
    /// `store`, delete (`revoke`), `clear_cache`, and HTTP `401` rejections.
    #[tokio::test]
    async fn credential_cache_avoids_redundant_gets_and_reloads_on_invalidation() {
        let (scene, base) = connected().await;
        let secrets = Arc::new(CountingSecrets::default());
        let config = Config {
            secrets: Arc::clone(&secrets) as Arc<_>,
            ..base.inner().config.clone()
        };
        let provider = T3Server::with(
            config,
            Timing {
                ..base.inner().timing
            },
            base.inner().uid,
            Arc::clone(&base.inner().sockets),
        );

        // Before connecting, `None` is cached after the first `get`.
        assert_eq!(provider.check().await, Ok(GrantState::None));
        assert_eq!(secrets.gets(), 1);
        assert_eq!(provider.check().await, Ok(GrantState::None));
        assert!(provider.window_session().await.is_ok());
        assert_eq!(secrets.gets(), 1);

        // `issue` checks the store once and atomically populates the cache on `store()`.
        let grant = provider.issue().await.expect("issued");
        assert_eq!((secrets.gets(), secrets.sets()), (2, 1));

        // Repeated reads, checks, socket calls, and window_session all hit cache (0 new gets).
        let snap = provider.snapshot().await.expect("snapshot 1");
        provider.snapshot().await.expect("snapshot 2");
        provider.archived().await.expect("archived");
        provider.check().await.expect("check");
        provider.window_session().await.expect("window_session");
        assert_eq!(secrets.gets(), 2, "all hot calls served from memory cache");

        // `clear_cache` invalidates and the very next read reloads cleanly from `Secrets::get`.
        provider.clear_cache();
        provider.snapshot().await.expect("reloaded snapshot");
        assert_eq!(secrets.gets(), 3);
        provider.snapshot().await.expect("cached again");
        assert_eq!(secrets.gets(), 3);

        // An HTTP 401 (`NotConnected` rejection) invalidates the cache so the
        // next call reloads cleanly from `Secrets::get`.
        let found = provider.speaking().await.expect("found");
        let rejected = provider
            .answered::<()>(&found, &grant.session_id, Err(CompanionError::NotConnected))
            .await;
        assert_eq!(rejected, Err(CompanionError::NotConnected));
        provider.snapshot().await.expect("reloaded after 401");
        assert_eq!(secrets.gets(), 4);

        // `revoke` deletes from the store and invalidates the cache; the next read reloads `None`.
        provider.revoke().await.expect("revoked");
        assert_eq!(secrets.deletes(), 1);
        let gets_after_revoke = secrets.gets();
        assert_eq!(provider.load(&snap.environment_id).await, Ok(None));
        assert_eq!(secrets.gets(), gets_after_revoke + 1);
        // And that `None` is now cached again.
        assert_eq!(provider.load(&snap.environment_id).await, Ok(None));
        assert_eq!(secrets.gets(), gets_after_revoke + 1);
        drop(scene);
    }

    /// HTTP 401 `session_revoked` tombstones and invalidates the cache so the
    /// next load reloads the tombstone from `Secrets::get`.
    #[tokio::test]
    async fn credential_cache_invalidates_and_reloads_tombstone_on_401_revoked() {
        let (scene, base) = connected().await;
        let secrets = Arc::new(CountingSecrets::default());
        let config = Config {
            secrets: Arc::clone(&secrets) as Arc<_>,
            ..base.inner().config.clone()
        };
        let provider = T3Server::with(
            config,
            Timing {
                ..base.inner().timing
            },
            base.inner().uid,
            Arc::clone(&base.inner().sockets),
        );
        let grant = provider.issue().await.expect("issued");
        let baseline = secrets.gets();

        let found = provider.speaking().await.expect("found");
        let rejected = provider
            .answered::<()>(&found, &grant.session_id, Err(CompanionError::Revoked))
            .await;
        assert_eq!(rejected, Err(CompanionError::Revoked));
        let after_tombstone = secrets.gets();
        assert!(
            after_tombstone > baseline,
            "tombstone reloaded before writing"
        );

        // Tombstone invalidated the cache at its end, so the next check reloads cleanly once.
        assert_eq!(provider.check().await, Ok(GrantState::Revoked));
        assert_eq!(secrets.gets(), after_tombstone + 1);
        // Subsequent check hits the cached tombstone without hitting `Secrets::get`.
        assert_eq!(provider.check().await, Ok(GrantState::Revoked));
        assert_eq!(secrets.gets(), after_tombstone + 1);
        drop(scene);
    }
}
