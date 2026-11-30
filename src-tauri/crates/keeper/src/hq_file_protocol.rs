//! The `keeper-hq-file://` custom URI-scheme protocol handler (story 118.4):
//! the only way a file of a read-only root reaches the webview. A viewer's
//! URL (`keeper_files::readonly::parse_file_url`) names a domain and an
//! entry; the handler serves that entry's body from the device cache
//! `files_readonly_get` filled, and answers as the `keeper-hq-blob://`
//! handler does — 200, 206 for a `Range`, 416 for one that cannot be met,
//! 404 for anything it will not serve.
//!
//! A sixth handler rather than a wider `keeper-file://`, which is rooted at a
//! sync profile's folder, or `keeper-hq-blob://`, which serves a session's
//! attachments from the replica's blob cache: a manifest file's bytes live in
//! neither place.
//!
//! **Nothing is decided here.** This crate does not build on Linux, so:
//!
//! | question | answered by |
//! |---|---|
//! | is this URL well formed, which domain and entry | `keeper_files::readonly::parse_file_url` |
//! | does this device hold the domain | `Hq::domain_link` |
//! | is the entry a live file, is its body cached and its digest valid | `Files::get` without a transfer (never fetches) |
//! | which `Content-Type` it may be served as (never one that runs) | `keeper_core::hq::attachments::served_mime` |
//! | `Range`, statuses | `crate::note_protocol::read_response` |
//!
//! Every refusal is one 404; why is in the log, never the entry id.

use keeper_core::hq::attachments::served_mime;
use keeper_files::readonly::parse_file_url;
use keeper_files::Target;
use tauri::http::{header, Request};
use tauri::{AppHandle, Runtime, UriSchemeResponder};

use crate::{media_protocol, note_protocol};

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
    let Some((domain, entry_id)) = parse_file_url(&uri) else {
        responder.respond(media_protocol::not_found());
        return;
    };
    let Some(hq) = crate::hq_ipc::service() else {
        tracing::debug!("keeper-hq-file: the agents server is not started yet");
        responder.respond(media_protocol::not_found());
        return;
    };
    // Replica reads and the file read stay off the webview's thread.
    tauri::async_runtime::spawn_blocking(move || {
        let served = crate::files_readonly_ipc::open(&hq, &domain, false).and_then(|files| {
            files
                .get(&Target::Entry(entry_id), &mut |_| {})
                .map_err(|error| error.to_string())
        });
        let response = match served {
            Ok(fetched) => {
                let mime = served_mime(fetched.entry.entry.media_type.as_deref().unwrap_or(""));
                let mut response = note_protocol::read_response(&fetched.file, mime, range);
                response.headers_mut().insert(
                    header::X_CONTENT_TYPE_OPTIONS,
                    header::HeaderValue::from_static("nosniff"),
                );
                response
            }
            Err(error) => {
                tracing::info!(%domain, %error, "keeper-hq-file: not served");
                media_protocol::not_found()
            }
        };
        responder.respond(response);
    });
}
