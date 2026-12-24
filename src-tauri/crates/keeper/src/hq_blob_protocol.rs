//! The `keeper-hq-blob://` custom URI-scheme protocol handler (story 107.1,
//! FR-858; AD-429, AD-433): the only way an agents-session attachment's bytes
//! reach the webview. A chip's URL (`keeper_hq_client::attachments::blob_url`)
//! names a database and a blob; the handler serves it from that database's
//! replica cache, downloading it on the first open, and answers as the
//! `keeper-media://` handler does — 200, 206 for a `Range`, 416 for one that
//! cannot be met, 404 for anything it will not serve.
//! `thumbnail=1` instead serves a bounded PNG from a staged snapshot or an
//! authorized own-person image already in the cache; it never downloads.
//!
//! A fifth handler rather than a wider `keeper-media://`, which resolves
//! against the Matrix media cache: the two caches, their owners and their
//! authorization have nothing in common.
//!
//! **Nothing is decided here.** This crate does not build on Linux, so:
//!
//! | question | answered by |
//! |---|---|
//! | is this URL well formed, which database and blob | `keeper_hq_client::attachments::parse_blob_url` |
//! | does an attachment this replica holds name it; its bytes, cached or downloaded | `Hq::open_blob` (`attachments::open_blob`) |
//! | which `Content-Type` it may be served as (never one that runs) | `attachments::served_mime` |
//! | thumbnail routing, authorization and bounded decoding | `hq::thumbnails`, `Hq::attachment_thumbnail` |
//! | `Range`, statuses | `crate::media_protocol` |
//!
//! Every refusal is one 404; why is in the log, never the blob id.

use keeper_hq_client::attachments::parse_blob_url;
use tauri::http::{header, Request, Response};
use tauri::{AppHandle, Runtime, UriSchemeResponder};

use crate::media_protocol;

/// Entry point from the registered async URI-scheme protocol.
pub fn handle<R: Runtime>(
    _app: AppHandle<R>,
    request: &Request<Vec<u8>>,
    responder: UriSchemeResponder,
) {
    let uri = request.uri().to_string();
    let range = request
        .headers()
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let thumbnail = keeper_hq_client::thumbnails::requested(&uri);
    let parsed = parse_blob_url(&uri);
    if !thumbnail && parsed.is_none() {
        responder.respond(media_protocol::not_found());
        return;
    }
    // Daemon mode (0.14.1 S1): keeperd's agents server authorizes and
    // reads the blob and stages it; the window serves the staged bytes.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        tauri::async_runtime::spawn_blocking(move || {
            let asked = if thumbnail {
                crate::relay::call_blocking_as::<keeper_daemon_api::window::VouchedFileVm>(
                    "hq_blob_thumbnail",
                    serde_json::json!({"uri": uri}),
                )
            } else if let Some((database, blob_id)) = &parsed {
                crate::relay::call_blocking_as(
                    "hq_blob",
                    serde_json::json!({"database": database, "blob_id": blob_id}),
                )
            } else {
                return;
            };
            responder.respond(staged_response(asked, range.as_deref(), thumbnail));
        });
        return;
    }
    let Some(hq) = crate::hq_ipc::service() else {
        tracing::debug!("keeper-hq-blob: {}", crate::hq_ipc::unavailable_sentence());
        responder.respond(crate::hq_ipc::protocol_refusal());
        return;
    };
    // Replica reads and image decoding stay off the webview's thread.
    tauri::async_runtime::spawn_blocking(move || {
        if thumbnail {
            let response = match hq.attachment_thumbnail(&uri) {
                Ok(bytes) => nosniff(media_protocol::full_response(bytes, "image/png")),
                Err(_) => media_protocol::not_found(),
            };
            responder.respond(response);
            return;
        }
        let Some((database, blob_id)) = parsed else {
            return;
        };
        let response = match hq.open_blob(&database, &blob_id) {
            Ok(opened) => nosniff(match range.as_deref() {
                Some(range) => media_protocol::partial_or_full(opened.bytes, opened.mime, range),
                None => media_protocol::full_response(opened.bytes, opened.mime),
            }),
            Err(error) => {
                tracing::info!(%database, %error, "keeper-hq-blob: not served");
                media_protocol::not_found()
            }
        };
        responder.respond(response);
    });
}

/// The answer to one request in daemon mode, from what keeperd staged: its
/// bytes read back (`keeper_daemon::window::drives::read_staged_blob`) and
/// served as the type keeperd's agents server named (a thumbnail is a PNG,
/// whole); every refusal is one 404.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn staged_response(
    asked: Result<keeper_daemon_api::window::VouchedFileVm, keeper_core::vm::IpcError>,
    range: Option<&str>,
    thumbnail: bool,
) -> Response<Vec<u8>> {
    let staged = asked.map_err(|error| error.message).and_then(|vouched| {
        let name = vouched.file.to_str().unwrap_or_default().to_owned();
        let data_dir = keeper_core::platform::Platform::data_dir(&crate::ipc::DesktopPlatform)
            .map_err(|error| error.to_string())?;
        keeper_daemon::window::drives::read_staged_blob(&data_dir, &name)
            .map(|bytes| (bytes, vouched.media_type))
            .map_err(|error| error.to_string())
    });
    match staged {
        Ok((bytes, _)) if thumbnail => nosniff(media_protocol::full_response(bytes, "image/png")),
        Ok((bytes, media_type)) => {
            // keeperd's answer is `served_mime`'s already; served again
            // through it, so a type that could run never does.
            let mime =
                keeper_hq_client::attachments::served_mime(media_type.as_deref().unwrap_or(""));
            nosniff(match range {
                Some(range) => media_protocol::partial_or_full(bytes, mime, range),
                None => media_protocol::full_response(bytes, mime),
            })
        }
        Err(error) => {
            tracing::info!(%error, "keeper-hq-blob: not served");
            media_protocol::not_found()
        }
    }
}

/// The type served is the only type: the webview never sniffs another.
fn nosniff(mut response: Response<Vec<u8>>) -> Response<Vec<u8>> {
    response.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        header::HeaderValue::from_static("nosniff"),
    );
    response
}
