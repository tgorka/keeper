//! The HTTP reads (protocol note §3): one request on a connection of its
//! own, whose far end is checked before the request is written
//! ([`crate::peer`]). It follows no redirect, uses no proxy and asks for no
//! compression; every request carries `x-t3-orchestration-protocol: 2`, and
//! the credential only when asked.
//!
//! A connection is not kept for the next request: a restarted server is a new
//! one, and is checked anew.

use std::net::SocketAddr;
use std::time::Duration;

use http_body_util::{BodyExt, Empty, Full, LengthLimitError, Limited};
use hyper::body::{Body, Bytes};
use hyper::client::conn::http1;
use hyper::header::{
    HeaderMap, HeaderName, HeaderValue, ACCEPT, ACCEPT_ENCODING, AUTHORIZATION, CONTENT_LENGTH,
    CONTENT_TYPE, HOST,
};
use hyper::Request;
use hyper_util::rt::TokioIo;
use keeper_ports::companion::CompanionError;
use serde_json::Value;
use url::{Position, Url};

use crate::credential::Token;
use crate::{bounded, limits, peer, refused, Inner};

/// The header naming the protocol keeper speaks: without it T3 answers 400.
pub(crate) const PROTOCOL_HEADER: &str = "x-t3-orchestration-protocol";

/// What the server answered, whatever its status.
#[derive(Debug)]
pub(crate) struct Answer {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl Answer {
    /// The body of a success; else the error its status and body name.
    pub fn ok(self) -> Result<Bytes, CompanionError> {
        if (200..300).contains(&self.status) {
            Ok(self.body)
        } else {
            Err(error_of(self.status, &self.body))
        }
    }

    /// This answer, when it is a success; else the error it names.
    pub fn checked(self) -> Result<Self, CompanionError> {
        if (200..300).contains(&self.status) {
            Ok(self)
        } else {
            Err(error_of(self.status, &self.body))
        }
    }
}

/// `GET url`, with `token` when given: from the connection to the last byte
/// of at most `cap` within `limit`.
pub(crate) async fn get(
    inner: &Inner,
    url: &Url,
    token: Option<&Token>,
    limit: Duration,
    cap: usize,
) -> Result<Answer, CompanionError> {
    bounded(limit, async {
        let to = address(url).ok_or(CompanionError::NotYours)?;
        let connection = peer::connect(inner, to).await?;
        exchange(connection, request(url, token)?, cap).await
    })
    .await
}

/// `POST url` carrying raw bytes `body` with `content_type`, on a freshly
/// owner-checked loopback connection, following no redirects and using no
/// proxy. Never logs `body` or the response body.
pub(crate) async fn post_bytes(
    inner: &Inner,
    url: &Url,
    token: Option<&Token>,
    content_type: &str,
    body: Bytes,
    limit: Duration,
    cap: usize,
) -> Result<Answer, CompanionError> {
    let headers = [(ACCEPT, "application/json"), (CONTENT_TYPE, content_type)];
    post(inner, url, token, &headers, body, limit, cap).await
}

/// `POST url` with `body` and `headers`, as [`post_bytes`].
pub(crate) async fn post(
    inner: &Inner,
    url: &Url,
    token: Option<&Token>,
    headers: &[(HeaderName, &str)],
    body: Bytes,
    limit: Duration,
    cap: usize,
) -> Result<Answer, CompanionError> {
    bounded(limit, async {
        let to = address(url).ok_or(CompanionError::NotYours)?;
        let connection = peer::connect(inner, to).await?;
        exchange(connection, post_request(url, token, headers, body)?, cap).await
    })
    .await
}

/// The address `url` names: a number, never a name to look up.
fn address(url: &Url) -> Option<SocketAddr> {
    let port = url.port_or_known_default()?;
    match url.host()? {
        url::Host::Ipv4(ip) => Some((ip, port).into()),
        url::Host::Ipv6(ip) => Some((ip, port).into()),
        url::Host::Domain(_) => None,
    }
}

fn request(url: &Url, token: Option<&Token>) -> Result<Request<Empty<Bytes>>, CompanionError> {
    let mut request = Request::get(&url[Position::BeforePath..Position::AfterQuery])
        .header(HOST, &url[Position::BeforeHost..Position::AfterPort])
        .header(ACCEPT, "*/*")
        .header(ACCEPT_ENCODING, "identity")
        .header(PROTOCOL_HEADER, crate::PROTOCOL);
    if let Some(token) = token {
        let mut value =
            HeaderValue::from_str(&token.bearer()).map_err(|_| CompanionError::NotConnected)?;
        value.set_sensitive(true);
        request = request.header(AUTHORIZATION, value);
    }
    request
        .body(Empty::new())
        .map_err(|_| CompanionError::Protocol)
}

fn post_request(
    url: &Url,
    token: Option<&Token>,
    headers: &[(HeaderName, &str)],
    body: Bytes,
) -> Result<Request<Full<Bytes>>, CompanionError> {
    let mut request = Request::post(&url[Position::BeforePath..Position::AfterQuery])
        .header(HOST, &url[Position::BeforeHost..Position::AfterPort])
        .header(ACCEPT_ENCODING, "identity")
        .header(PROTOCOL_HEADER, crate::PROTOCOL)
        .header(CONTENT_LENGTH, body.len());
    for (name, value) in headers {
        request = request.header(name, *value);
    }
    if let Some(token) = token {
        let mut value =
            HeaderValue::from_str(&token.bearer()).map_err(|_| CompanionError::NotConnected)?;
        value.set_sensitive(true);
        request = request.header(AUTHORIZATION, value);
    }
    request
        .body(Full::new(body))
        .map_err(|_| CompanionError::Protocol)
}

/// `request` on `connection`, and its answer whole. No error's own text is
/// kept.
async fn exchange<B>(
    connection: peer::Checked,
    request: Request<B>,
    cap: usize,
) -> Result<Answer, CompanionError>
where
    B: Body<Data = Bytes> + Send + 'static,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let (mut sender, driving) = http1::Builder::new()
        .max_buf_size(limits::HEAD)
        .handshake(TokioIo::new(connection.into_stream()))
        .await
        .map_err(|_| CompanionError::Unreachable)?;
    let asking = async move {
        let response = sender
            .send_request(request)
            .await
            .map_err(|_| CompanionError::Unreachable)?;
        let status = response.status();
        let headers = response.headers().clone();
        // A refusal is short, whatever was asked for.
        let cap = if status.is_success() {
            cap
        } else {
            limits::SMALL_BODY
        };
        let body = Limited::new(response.into_body(), cap)
            .collect()
            .await
            .map_err(|error| {
                if error.is::<LengthLimitError>() {
                    CompanionError::Protocol
                } else {
                    CompanionError::Unreachable
                }
            })?
            .to_bytes();
        Ok(Answer {
            status: status.as_u16(),
            headers,
            body,
        })
    };
    let mut asking = std::pin::pin!(asking);
    tokio::select! {
        answer = &mut asking => answer,
        // The connection is over: what it brought is there to be read.
        _ = driving => asking.await,
    }
}

/// Why keeper's credential was turned away (a 401's
/// `credentialFailureReason`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Denied {
    Revoked,
    Expired,
    /// Missing, unknown, or not said.
    Other,
}

/// What a 401's body says of the credential.
pub(crate) fn denied(body: &[u8]) -> Denied {
    let body: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    match body.get("credentialFailureReason").and_then(Value::as_str) {
        Some("session_revoked") => Denied::Revoked,
        Some("session_expired") => Denied::Expired,
        _ => Denied::Other,
    }
}

/// The error a status that is not a success names (protocol note §3).
pub(crate) fn error_of(status: u16, body: &[u8]) -> CompanionError {
    let json: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let said = |name: &str| {
        ["reason", "code"]
            .iter()
            .any(|field| json.get(*field).and_then(Value::as_str) == Some(name))
    };
    match status {
        300..=399 => CompanionError::NotYours,
        401 => match denied(body) {
            Denied::Revoked => CompanionError::Revoked,
            Denied::Expired | Denied::Other => CompanionError::NotConnected,
        },
        403 => refused(
            "The companion server refused: keeper's credential lacks a permission this needs",
        ),
        404 if said("thread_not_found") => CompanionError::ThreadNotFound,
        400 if said("thread_transcript_too_large") => {
            refused("The conversation is too large for the companion server to send")
        }
        500..=599 => CompanionError::Unreachable,
        _ => CompanionError::Protocol,
    }
}
