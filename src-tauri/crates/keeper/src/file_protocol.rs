//! The `keeper-file://` custom URI-scheme protocol handler.
//!
//! Serves images, audio, video and PDFs from a `keeper-files` drive with
//! `Range` support via [`crate::note_protocol`]. Every refusal collapses to
//! one 404; the distinction survives in the log without the path.

use tauri::http::{header, Request, Response};
use tauri::{AppHandle, Runtime, UriSchemeResponder};

use crate::note_protocol;
/// The URI scheme this handler serves.
///
/// Re-exported from `keeper-core` rather than spelled again: the grammar and
/// the registration have to name the same scheme, and two string literals is
/// how they stop doing so.
pub const SCHEME: &str = keeper_core::file_asset::SCHEME;

/// Entry point invoked from the registered async URI-scheme protocol.
///
/// Runs off the webview thread: resolves the drive folder through
/// `keeper-paths`, fetches an unmaterialized file first, and serves with ranges.
pub fn handle<R: Runtime>(
    _app: AppHandle<R>,
    request: &Request<Vec<u8>>,
    responder: UriSchemeResponder,
) {
    let uri = request.uri().to_string();
    let range = request
        .headers()
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);

    let Some((profile_id, rel)) = keeper_core::file_asset::parse_file_url(&uri) else {
        tracing::debug!("keeper-file: unparsable URL");
        responder.respond(note_protocol::not_found());
        return;
    };

    // Before the engine is even asked for. A name test, no path work, no disk —
    // so it cannot disturb the rule that an unknown profile id is refused
    // before anything is joined or canonicalized, and it means a probe for
    // `/.ssh/id_rsa` never reaches sqlite.
    if !keeper_core::file_asset::is_servable_path(&rel) {
        tracing::debug!(profile = %profile_id, "keeper-file: that format is not served");
        responder.respond(note_protocol::not_found());
        return;
    }

    // A keeper-files drive (119.4): resolved through `keeper-paths` in the
    // drive's folder, fetched first when it is not here (the person opened
    // it, D-2's explicit verb), then served with ranges. No sync engine.
    if profile_id.starts_with(keeper_files_api::roles::DRIVE_ID_PREFIX) {
        tauri::async_runtime::spawn(async move {
            let response = tokio::task::spawn_blocking(move || {
                let Some(held) = crate::files_drives::by_id(&profile_id) else {
                    tracing::info!(profile = %profile_id, "keeper-file: no such drive here");
                    return note_protocol::not_found();
                };
                // Daemon mode: keeperd's replica, asked over the pair.
                match crate::files_drives::replica(&held) {
                    Ok(files) => serve_drive_file(&*files, &held, &rel, range),
                    Err(error) => {
                        tracing::info!(profile = %profile_id, %error, "keeper-file: drive not opened");
                        note_protocol::not_found()
                    }
                }
            })
            .await
            .unwrap_or_else(|error| {
                tracing::debug!(%error, "keeper-file: read task failed");
                note_protocol::not_found()
            });
            responder.respond(response);
        });
        return;
    }
    responder.respond(note_protocol::not_found());
}
/// One request for a `keeper-files` drive's file: the path joined in the
/// drive's folder through `keeper-paths`, fetched first when it is not here
/// (once: every later range request reads the fetched file), then served
/// with ranges. Every refusal is the one 404.
pub(crate) fn serve_drive_file<R: crate::files_drives::DriveReplica + ?Sized>(
    files: &R,
    held: &crate::files_drives::HeldDrive,
    rel: &str,
    range: Option<String>,
) -> Response<Vec<u8>> {
    let Some(mimetype) = note_protocol::mime_for(rel) else {
        return note_protocol::not_found();
    };
    let joined = match keeper_paths::lexical_join(&held.folder, rel) {
        Ok(joined) => joined,
        Err(refusal) => {
            tracing::info!(drive = %held.drive, %refusal, "keeper-file: refused");
            return note_protocol::not_found();
        }
    };
    if !joined.is_file() {
        if let Err(error) = files.fetch(&held.drive, &[rel.to_owned()]) {
            tracing::info!(drive = %held.drive, %error, "keeper-file: not fetched, nothing served");
            return note_protocol::not_found();
        }
    }
    match keeper_paths::resolve(&held.folder, rel) {
        Ok(Some(path)) if path.is_file() => note_protocol::read_response(&path, mimetype, range),
        Ok(_) => note_protocol::not_found(),
        Err(refusal) => {
            tracing::info!(drive = %held.drive, %refusal, "keeper-file: refused");
            note_protocol::not_found()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_format_that_is_not_served_never_reaches_the_resolver() {
        // Asserted through `handle`'s gate rather than `serve`'s, because the
        // gate is the thing being claimed: a `.md` in a real profile at a real
        // path is refused by the format question and not by any later one.
        assert!(!keeper_core::file_asset::is_servable_path("notes.md"));
    }

    #[test]
    fn every_format_this_scheme_serves_has_a_content_type() {
        // The two allow-lists live in different crates and would otherwise be
        // free to disagree, which shows up as a file that resolves and is then
        // 404'd for having no `Content-Type` — a refusal with no reason a reader
        // could act on.
        use keeper_recordings::archive_recordings::recordings_fts::{
            AUDIO_EXTENSIONS, IMAGE_EXTENSIONS, VIDEO_EXTENSIONS,
        };
        for extension in VIDEO_EXTENSIONS
            .iter()
            .chain(IMAGE_EXTENSIONS.iter())
            .chain(AUDIO_EXTENSIONS.iter())
            .chain(["pdf"].iter())
        {
            let name = format!("a.{extension}");
            assert!(
                keeper_core::file_asset::is_servable_path(&name),
                "{extension} is not served"
            );
            assert!(
                note_protocol::mime_for(&name).is_some(),
                "{extension} is served with no Content-Type"
            );
        }
    }
}
