//! The `keeper-hq-file://` custom URI-scheme protocol handler (story 118.4):
//! the only way a file of a read-only root reaches the webview. A viewer's
//! URL (`keeper_files::readonly::parse_file_url`) names a domain and an
//! entry, or an older content of it; the handler serves that body from the
//! device cache `files_readonly_get` filled, and answers as the `keeper-hq-blob://`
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
//! | is the entry a live file of this domain, is its body in the cache at its size, may this caller read it now | `Files::cached_body` (no re-digest, no byte from the store, no subscription; `files_readonly_get` checked the digest when it filled the cache; the entry's download grant is asked through `files_readonly_ipc::open_served`'s transfer, and only an unreachable server lets the cache answer) |
//! | the response: body or `Range`, `served_mime`, `nosniff`, one 404 | [`response`] (tested below) |
//! | which `Content-Type` it may be served as (never one that runs) | `keeper_hq_client::attachments::served_mime` |
//! | `Range`, statuses | `crate::note_protocol::read_response` |
//!
//! Every refusal is one 404; why is in the log, never the entry id.

use keeper_files::readonly::{parse_file_url, CachedFile, FileUrl};
use keeper_files::FilesError;
use keeper_hq_client::attachments::served_mime;
use tauri::http::{header, Request, Response};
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
    let Some(FileUrl {
        domain,
        entry_id,
        content_id,
    }) = parse_file_url(&uri)
    else {
        responder.respond(media_protocol::not_found());
        return;
    };
    // Daemon mode (0.14.1 S1): keeperd answers where its cache holds the
    // body, after the entry's download grant; the window serves it.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        tauri::async_runtime::spawn_blocking(move || {
            let served = crate::files_readonly_ipc::keeperds_cached_file(
                &domain,
                &entry_id,
                content_id.as_deref(),
            );
            responder.respond(response(served, range));
        });
        return;
    }
    let Some(hq) = crate::hq_ipc::service() else {
        tracing::debug!("keeper-hq-file: {}", crate::hq_ipc::unavailable_sentence());
        responder.respond(crate::hq_ipc::protocol_refusal());
        return;
    };
    // Replica reads and the file read stay off the webview's thread.
    tauri::async_runtime::spawn_blocking(move || {
        let served = crate::files_readonly_ipc::open_served(&hq, &domain)
            .map_err(FilesError::NotFound)
            .and_then(|files| files.cached_body(&domain, &entry_id, content_id.as_deref()));
        responder.respond(response(served, range));
    });
}

/// The answer to one `keeper-hq-file://` request, from what `Files::cached_body` said: the cached body (or the asked `Range` of it) as `served_mime` of its media type, or one 404 for every refusal — why is logged, never the entry id.
pub(crate) fn response(
    served: Result<CachedFile, FilesError>,
    range: Option<String>,
) -> Response<Vec<u8>> {
    match served {
        Ok(cached) => note_protocol::read_response(
            &cached.file,
            served_mime(cached.media_type.as_deref().unwrap_or("")),
            range,
        ),
        Err(error) => {
            tracing::info!(%error, "keeper-hq-file: not served");
            note_protocol::not_found()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_sample_file() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("create tempdir");
        let path = dir.path().join("body");
        let bytes = (0..100u8).collect::<Vec<_>>();
        std::fs::write(&path, bytes).expect("write sample file");
        (dir, path)
    }

    #[test]
    fn a_cached_body_with_a_range_is_a_206_as_its_served_mime() {
        let (_dir, file) = write_sample_file();
        let response = response(
            Ok(CachedFile {
                file,
                media_type: Some("video/mp4".into()),
                unsent: None,
                newer_waits: false,
            }),
            Some("bytes=10-19".into()),
        );

        assert_eq!(response.status().as_u16(), 206);
        assert_eq!(
            response
                .headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok()),
            Some("bytes 10-19/100"),
        );
        assert_eq!(
            response
                .headers()
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("nosniff"),
        );
        assert_eq!(
            response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("video/mp4"),
        );
        assert_eq!(response.body(), &(10..20u8).collect::<Vec<_>>());
    }

    #[test]
    fn a_type_that_could_run_is_served_as_bytes() {
        let (_dir, file) = write_sample_file();
        let response = response(
            Ok(CachedFile {
                file,
                media_type: Some("text/html".into()),
                unsent: None,
                newer_waits: false,
            }),
            None,
        );

        assert_eq!(response.status().as_u16(), 200);
        assert_eq!(
            response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("application/octet-stream"),
        );
        assert_eq!(
            response
                .headers()
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("nosniff"),
        );
        assert_eq!(response.body(), &(0..100u8).collect::<Vec<_>>());
    }

    #[test]
    fn every_refusal_is_one_404() {
        for error in [
            FilesError::Offline("x".into()),
            FilesError::NotFound("y".into()),
        ] {
            let response = response(Err(error), None);

            assert_eq!(response.status().as_u16(), 404);
            assert!(response.body().is_empty());
            assert_eq!(
                response
                    .headers()
                    .get(header::X_CONTENT_TYPE_OPTIONS)
                    .and_then(|v| v.to_str().ok()),
                Some("nosniff"),
            );
        }
    }
}
