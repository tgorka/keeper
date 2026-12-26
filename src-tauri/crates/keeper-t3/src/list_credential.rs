//! The second credential (AA/AD-11, D-124): `orchestration:read` alone, for
//! T3's `/mcp` on this device ([`crate::mcp`]). It is taken only when the person
//! switches the list of their other machines on, and given back by the same
//! switch and by disconnecting.
//!
//! It is kept in a record of its own, `companion/<environment id>/list`, under
//! the same rules, the same lock and the same code as keeper's first
//! ([`crate::credential`]): what it owes, a store that does not keep it, one
//! revoked in T3. That record **is** the person's yes: there is no setting beside
//! it that could say otherwise.
//!
//! T3 gives such a token to an outside program by OAuth with a pairing code, as
//! it links machines itself: `register`, `decision`, `token`. Every step is a
//! request to loopback; nothing is opened and nothing listens at the redirect's
//! address, which T3 only sends back. T3 never renews it, so keeper takes another
//! within its last days and ends the former.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use hyper::body::Bytes;
use hyper::header::{ACCEPT, CONTENT_TYPE};
use keeper_ports::companion::{CompanionError, ListAccess};
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};

use crate::cli::{Issued, LIST_LABEL, LIST_SCOPE};
use crate::credential::{Asked, Credential, Held, Record, Token};
use crate::discover::{plain_id, Found};
use crate::{bounded, http, limits, refused, T3Server};

/// Where T3 would send the person's browser: no program listens there, and none
/// is asked to open it.
const REDIRECT: &str = "http://127.0.0.1/cb";
/// The longest a token of T3's is believed to hold.
pub(crate) const HOLDS_MAX_MS: u64 = 366 * 24 * 60 * 60 * 1000;
/// How long after a renewal failed the next is tried: each runs T3's command line.
const RENEW_AGAIN_MS: u64 = 10 * 60 * 1000;

/// The home the list's record is kept under, beside the first credential's.
pub(crate) fn home(environment_id: &str) -> String {
    format!("{environment_id}/list")
}

/// The session a token is of: T3 writes it into the token's first part. It is
/// what ends the session, and `None` for a token that says none.
pub(crate) fn session_of(token: &str) -> Option<String> {
    let claims = URL_SAFE_NO_PAD.decode(token.split('.').next()?).ok()?;
    let claims: Value = serde_json::from_slice(&claims).ok()?;
    let sid = claims.get("sid").and_then(Value::as_str)?;
    plain_id(sid).then(|| sid.to_owned())
}

fn random() -> String {
    let (one, two) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    format!("{}{}", one.simple(), two.simple())
}

fn text(value: &Value, field: &str) -> Result<String, CompanionError> {
    value
        .get(field)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
        .ok_or(CompanionError::Protocol)
}

impl T3Server {
    /// The server found now, and the list's credential for it. keeper's first is
    /// asked for before it: the second is never used by itself.
    pub(crate) async fn list_connected(&self) -> Result<(Found, Credential), CompanionError> {
        let (found, _) = self.connected().await?;
        let record = self
            .load(&home(&found.facts.environment_id))
            .await?
            .ok_or(CompanionError::NotConnected)?;
        let credential = record.credential(self.now_ms())?;
        Ok((found, credential))
    }

    /// What a call with the list's credential answered: one T3 does not take any
    /// more is dropped, and its tombstone kept.
    pub(crate) async fn list_answered<T>(
        &self,
        found: &Found,
        session_id: &str,
        result: Result<T, CompanionError>,
    ) -> Result<T, CompanionError> {
        self.answered_for(&home(&found.facts.environment_id), session_id, result)
            .await
    }

    async fn oauth(
        &self,
        found: &Found,
        step: &str,
        kind: &str,
        body: String,
    ) -> Result<Value, CompanionError> {
        let url = found.base.url(&["oauth", "mcp", step], None);
        let answer = http::post(
            self.inner(),
            &url,
            None,
            &[(ACCEPT, "application/json"), (CONTENT_TYPE, kind)],
            Bytes::from(body),
            self.inner().timing.mcp,
            limits::SMALL_BODY,
        )
        .await?;
        serde_json::from_slice(&answer.ok()?).map_err(|_| CompanionError::Protocol)
    }

    /// A token for `/mcp` out of a one-time `code`.
    async fn exchange(&self, found: &Found, code: &Token) -> Result<Issued, CompanionError> {
        const JSON: &str = "application/json";
        const FORM: &str = "application/x-www-form-urlencoded";
        // No `software_id`: with T3's own it would be a link between machines.
        let client = json!({ "client_name": LIST_LABEL, "redirect_uris": [REDIRECT] });
        let client = self
            .oauth(found, "register", JSON, client.to_string())
            .await?;
        let client_id = text(&client, "client_id")?;
        let (verifier, state) = (random(), random());
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let resource = format!("{}/mcp", found.base.origin());
        let decision = json!({
            "authorization": {
                "response_type": "code",
                "client_id": client_id,
                "redirect_uri": REDIRECT,
                "code_challenge": challenge,
                "code_challenge_method": "S256",
                "state": state,
                "resource": resource,
            },
            "decision": { "_tag": "pairing-code", "access": "read-only", "code": code.expose() },
        });
        let decided = self
            .oauth(found, "decision", JSON, decision.to_string())
            .await?;
        let back = url::Url::parse(&text(&decided, "redirectTo")?)
            .map_err(|_| CompanionError::Protocol)?;
        let said = |name: &str| {
            back.query_pairs()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.into_owned())
        };
        if said("state").as_deref() != Some(state.as_str()) {
            return Err(CompanionError::Protocol);
        }
        let code = said("code").ok_or(CompanionError::Protocol)?;
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "authorization_code")
            .append_pair("code", &code)
            .append_pair("redirect_uri", REDIRECT)
            .append_pair("client_id", &client_id)
            .append_pair("code_verifier", &verifier)
            .append_pair("resource", &resource)
            .finish();
        let granted = self.oauth(found, "token", FORM, form).await?;
        let token = text(&granted, "access_token")?;
        let Some(session_id) = session_of(&token) else {
            // Without its session keeper could not end it later: end it now.
            self.give_token_back(found, &token).await;
            return Err(CompanionError::Protocol);
        };
        let expires_at_ms = granted
            .get("expires_in")
            .and_then(Value::as_u64)
            .filter(|&seconds| seconds > 0)
            .map(|seconds| {
                let holds_ms = seconds.saturating_mul(1000).min(HOLDS_MAX_MS);
                self.now_ms().saturating_add(holds_ms)
            });
        let scopes = granted.get("scope").and_then(Value::as_str).map(|scope| {
            scope
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        });
        Ok(Issued {
            token: Some(Token::new(token)),
            session_id,
            scopes,
            expires_at_ms,
        })
    }

    /// T3 ends a token of `/mcp` for who holds it. It answers the same whatever
    /// it did, so this is for one that no command could name.
    async fn give_token_back(&self, found: &Found, token: &str) {
        let url = found.base.url(&["oauth", "mcp", "revoke"], None);
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("token", token)
            .finish();
        let kind = [(CONTENT_TYPE, "application/x-www-form-urlencoded")];
        let told = http::post(
            self.inner(),
            &url,
            None,
            &kind,
            Bytes::from(form),
            self.inner().timing.mcp,
            limits::SMALL_BODY,
        )
        .await;
        if !told.is_ok_and(|answer| answer.ok().is_ok()) {
            tracing::warn!("companion: a token for the list could not be given back");
        }
    }

    /// Have T3 issue the list's token: a one-time code of its command line for
    /// reading alone, then its exchange. A code that comes to nothing is ended.
    pub(crate) async fn issue_for_list(&self, found: &Found) -> Result<Issued, CompanionError> {
        let cli = self.cli(found)?;
        let pairing = cli.list_pairing().await?;
        let issued = if pairing.scopes == [LIST_SCOPE] {
            self.exchange(found, &pairing.code).await
        } else {
            Err(refused(
                "T3 made a code with other permissions than keeper asked for, so keeper did not use it",
            ))
        };
        if issued.is_err() && cli.unpair(&pairing.id).await.is_err() {
            tracing::warn!("companion: a one-time code nobody used could not be ended");
        }
        issued
    }

    /// `issue_list`: the person said yes. Only while keeper is connected.
    pub(crate) async fn issue_list_grant(&self) -> Result<(), CompanionError> {
        let held = self.locked().await;
        let (found, _) = self.connected().await?;
        let home = home(&found.facts.environment_id);
        self.invalidate_cache(&home);
        let previous = self.load(&home).await?;
        self.take_whole(&held, &found, Asked::List, previous, None)
            .await
            .map(drop)
    }

    /// `list_access`: what keeper holds for the list. In its last days it is
    /// taken anew; one T3 took back is told as that, and nothing is taken again.
    /// Early returns (including missing primary or expired list) never issue a
    /// new grant, while `settle_again` may still retire pre-existing owed
    /// sessions that could not be revoked earlier.
    pub(crate) async fn list_held(&self) -> Result<ListAccess, CompanionError> {
        let held = self.locked().await;
        let found = self.speaking().await?;
        let home = home(&found.facts.environment_id);
        let record = self.load(&home).await?.unwrap_or_default();
        let (tried, primary_expires_at_ms, access) = self.list_state(&held, &found, record).await;
        // A renewal cut short finishes by itself and settles what is owed: beside
        // it, the record from before would be written over the one it keeps.
        if !tried {
            let limit = self.inner().timing.check / 4;
            self.settle_again(&held, &found, Asked::List, limit).await;
            if let Ok(ListAccess::Holds { expires_at_ms }) = access {
                let now = self.now_ms();
                if primary_expires_at_ms.is_some_and(|exp| exp <= now) {
                    return Err(CompanionError::NotConnected);
                }
                if expires_at_ms <= now {
                    return Err(refused(
                        "keeper's access to your other machines has ended; switch it off and on again to renew it",
                    ));
                }
            }
        }
        access
    }

    /// What is held by `record`, whether a renewal was begun for it, and the
    /// validated primary deadline when returning a provisional `Holds`.
    async fn list_state(
        &self,
        held: &Held,
        found: &Found,
        record: Record,
    ) -> (bool, Option<u64>, Result<ListAccess, CompanionError>) {
        let expired_list = || {
            refused(
                "keeper's access to your other machines has ended; switch it off and on again to renew it",
            )
        };
        if record.revoked {
            return (false, None, Ok(ListAccess::Revoked));
        }
        if record.token.is_none() {
            return (false, None, Ok(ListAccess::None));
        }
        // D-124: the list credential stands on keeper's first and is never used
        // or renewed without a valid primary grant for the same environment.
        // Load the primary before sampling the clock so a slow cold read cannot
        // authorize an already-expired grant.
        let primary_record = self.load(&found.facts.environment_id).await;
        let (now, timing) = (self.now_ms(), &self.inner().timing);
        let primary_expires_at_ms = match primary_record {
            Ok(Some(primary)) => {
                let primary_exp = primary.expires_at_ms;
                if let Err(error) = primary.credential(now) {
                    return (false, None, Err(error));
                }
                primary_exp
            }
            Ok(None) => return (false, None, Err(CompanionError::NotConnected)),
            Err(error) => return (false, None, Err(error)),
        };
        let expires_at_ms = record.expires_at_ms;
        if expires_at_ms > now.saturating_add(timing.renew_within_ms) {
            return (
                false,
                Some(primary_expires_at_ms),
                Ok(ListAccess::Holds { expires_at_ms }),
            );
        }
        // Once the stored list token has expired on the local clock, its standing
        // cannot be distinguished from a session the person ended in T3 while
        // keeper was closed: never silently replace it; require fresh consent.
        if expires_at_ms <= now {
            return (false, None, Err(expired_list()));
        }
        // While it holds it is held, whatever becomes of the next.
        if now < self.inner().renews_list_at() {
            return (
                false,
                Some(primary_expires_at_ms),
                Ok(ListAccess::Holds { expires_at_ms }),
            );
        }
        // Verify the unexpired list session's standing before replacing so an
        // unobserved revocation in T3 is tombstoned rather than undone by renewal.
        if let Ok(current) = record.clone().credential(now) {
            match bounded(timing.check / 4, self.mcp_initialize(found, &current)).await {
                Ok(_) => {}
                Err(CompanionError::Revoked) => {
                    let list_home = home(&found.facts.environment_id);
                    self.tombstone(held, &list_home, &current.session_id).await;
                    return (false, None, Ok(ListAccess::Revoked));
                }
                Err(_) => {
                    let after = self.now_ms();
                    if primary_expires_at_ms <= after {
                        return (false, None, Err(CompanionError::NotConnected));
                    }
                    if expires_at_ms <= after {
                        return (false, None, Err(expired_list()));
                    }
                    self.inner()
                        .renew_list_at(after.saturating_add(RENEW_AGAIN_MS));
                    tracing::warn!(
                        "companion: keeper's access to the list could not be checked before renewal"
                    );
                    return (
                        false,
                        Some(primary_expires_at_ms),
                        Ok(ListAccess::Holds { expires_at_ms }),
                    );
                }
            }
        }
        // Recheck both expiries after awaiting the standing probe so a primary
        // or list that expired while probing never starts issuance.
        let before_renew = self.now_ms();
        if primary_expires_at_ms <= before_renew {
            return (false, None, Err(CompanionError::NotConnected));
        }
        if expires_at_ms <= before_renew {
            return (false, None, Err(expired_list()));
        }
        let renewed = self.take_whole(held, found, Asked::List, Some(record), None);
        // Within what the whole check may take; begun, it finishes all the same.
        let access = match bounded(timing.check / 2, renewed).await {
            Ok(grant) => Ok(ListAccess::Holds {
                expires_at_ms: grant.expires_at_ms,
            }),
            Err(_) => {
                let after = self.now_ms();
                if primary_expires_at_ms <= after {
                    Err(CompanionError::NotConnected)
                } else if expires_at_ms <= after {
                    Err(expired_list())
                } else {
                    self.inner()
                        .renew_list_at(after.saturating_add(RENEW_AGAIN_MS));
                    tracing::warn!("companion: keeper's access to the list could not be renewed");
                    Ok(ListAccess::Holds { expires_at_ms })
                }
            }
        };
        (true, Some(primary_expires_at_ms), access)
    }
}
