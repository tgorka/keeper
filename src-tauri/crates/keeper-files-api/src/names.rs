//! Names, folds, media types and modes (decisions 5, 9, 10, 14).

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::refusal::{Code, Refusal};
use crate::MAX_NAME_BYTES;

/// Admits `name` as one entry's name: exactly one `keeper-paths` plain
/// segment (so no `/`, `.`, `..`, empty name or U+FFFD), no NUL, at most
/// [`MAX_NAME_BYTES`] bytes. Otherwise `invalid_name`.
pub fn admit_name(name: &str) -> Result<(), Refusal> {
    let refused = || Refusal::new(Code::InvalidName);
    if name.len() > MAX_NAME_BYTES || name.contains('\0') {
        return Err(refused());
    }
    match keeper_paths::plain_segments(name) {
        Ok(segments) if segments.len() == 1 => Ok(()),
        _ => Err(refused()),
    }
}

/// The stored caseless fold of a name (`name_fold`): two live entries of
/// one folder never share it.
#[must_use]
pub fn fold(name: &str) -> String {
    keeper_paths::names::name_fold(name)
}

/// Conflict-copy name for a file whose `files.put` replace was refused with
/// `conflict` (`revision`), given UTC stamp `now_utc`, `device` label and the
/// `name_fold`s of the parent folder's live children (`taken`).
///
/// Delegates to `keeper_paths::conflict::conflict_name` and then
/// `conflict_name_numbered` for ordinals `2..=1000`, returning the first
/// candidate whose [`fold`] is not in `taken` and that passes [`admit_name`].
/// Returns `None` if a candidate is not valid UTF-8, fails [`admit_name`], or
/// no ordinal up to 1000 is free.
#[must_use]
pub fn conflict_copy_name(
    name: &str,
    now_utc: &str,
    device: &str,
    taken: &[String],
) -> Option<String> {
    let path = Path::new(name);
    let first = keeper_paths::conflict::conflict_name(path, now_utc, device)
        .into_string()
        .ok()?;
    admit_name(&first).ok()?;
    let first_fold = fold(&first);
    if !taken.iter().any(|existing| existing == &first_fold) {
        return Some(first);
    }
    for ordinal in 2..=1000 {
        let candidate =
            keeper_paths::conflict::conflict_name_numbered(path, now_utc, device, ordinal)
                .into_string()
                .ok()?;
        admit_name(&candidate).ok()?;
        let candidate_fold = fold(&candidate);
        if !taken.iter().any(|existing| existing == &candidate_fold) {
            return Some(candidate);
        }
    }
    None
}

/// `name` as long as a conflict copy of it made on `device` leaves it room, whatever its number: so
/// long a name is shortened before its ending, for words without a place are found by nobody.
#[must_use]
pub fn with_room_for_a_copy<'a>(name: &'a str, device: &str) -> std::borrow::Cow<'a, str> {
    let longest = "00000000-000000";
    let marked =
        keeper_paths::conflict::conflict_name_numbered(Path::new("a"), longest, device, 1000);
    // All of it but the `a`.
    let room = MAX_NAME_BYTES.saturating_sub(marked.len() - 1);
    if name.len() <= room {
        return name.into();
    }
    let (stem, ending) = split_ending(name);
    // An ending that alone is too long is none.
    let (stem, ending) = if ending.len() < room {
        (stem, ending)
    } else {
        (name, "")
    };
    let end = stem.floor_char_boundary(room - ending.len());
    format!("{}{ending}", stem[..end].trim_end()).into()
}

/// The ending of a page of Keeperbook: two dots, and one ending.
const PAGE: &str = ".page.html";
/// What stands for it in the name of a conflict copy of one
/// (`keeper_paths::conflict`), before the stamp, the device and `.html`.
const PAGE_COPY: &str = ".page.sync-conflict-";

/// Where the ending of a page begins in `name`; `None` for any other file. The
/// window has the same rule (`src/lib/keeperbook/page-naming.ts`).
fn page_ending(name: &str) -> Option<usize> {
    let lower = name.to_ascii_lowercase();
    let at = match lower.strip_suffix(PAGE) {
        Some(stem) => stem.len(),
        None => {
            let at = lower.rfind(PAGE_COPY)?;
            lower[at + PAGE_COPY.len()..]
                .ends_with(".html")
                .then_some(at)?
        }
    };
    (at > 0).then_some(at)
}

/// Whether the file `name` is a page of Keeperbook, a conflict copy of one too.
#[must_use]
pub fn is_page(name: &str) -> bool {
    page_ending(name).is_some()
}

/// `name` before its ending, and the ending with its dot. A name begins with no
/// ending (`.env`), and the whole ending of a page is one: whoever numbers or
/// changes a name between the two leaves the file what it is.
#[must_use]
pub fn split_ending(name: &str) -> (&str, &str) {
    match page_ending(name).or_else(|| name.rfind('.').filter(|at| *at > 0)) {
        Some(at) => name.split_at(at),
        None => (name, ""),
    }
}

/// `syncular/files.media-types.json`, the one table a name's media type
/// comes from (decision 9, option b).
pub const MEDIA_TYPES_JSON: &str = include_str!("../../../../syncular/files.media-types.json");

/// The type a name without a known extension gets.
pub const DEFAULT_MEDIA_TYPE: &str = "application/octet-stream";

/// The media type of a file named `name`: its extension's — the text after
/// the last `.` when that `.` is not the first character, ASCII-lowercased —
/// in [`MEDIA_TYPES`], else [`DEFAULT_MEDIA_TYPE`]. The server computes it;
/// a client never declares it, and a rename recomputes it.
#[must_use]
pub fn media_type(name: &str) -> &'static str {
    let Some(dot) = name.rfind('.').filter(|&dot| dot > 0) else {
        return DEFAULT_MEDIA_TYPE;
    };
    let extension = name[dot + 1..].to_ascii_lowercase();
    MEDIA_TYPES
        .iter()
        .find(|(ext, _)| *ext == extension)
        .map_or(DEFAULT_MEDIA_TYPE, |(_, media)| media)
}

/// The extension table, equal to `files.media-types.json`'s `extensions`
/// (a test holds them equal).
pub const MEDIA_TYPES: &[(&str, &str)] = &[
    ("7z", "application/x-7z-compressed"),
    ("aac", "audio/aac"),
    ("avif", "image/avif"),
    ("bmp", "image/bmp"),
    ("css", "text/css"),
    ("csv", "text/csv"),
    ("doc", "application/msword"),
    (
        "docx",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    ),
    ("epub", "application/epub+zip"),
    ("flac", "audio/flac"),
    ("gif", "image/gif"),
    ("gz", "application/gzip"),
    ("heic", "image/heic"),
    ("heif", "image/heif"),
    ("htm", "text/html"),
    ("html", "text/html"),
    ("ics", "text/calendar"),
    ("jpeg", "image/jpeg"),
    ("jpg", "image/jpeg"),
    ("js", "text/javascript"),
    ("json", "application/json"),
    ("m4a", "audio/mp4"),
    ("md", "text/markdown"),
    ("mkv", "video/x-matroska"),
    ("mov", "video/quicktime"),
    ("mp3", "audio/mpeg"),
    ("mp4", "video/mp4"),
    ("odt", "application/vnd.oasis.opendocument.text"),
    ("ogg", "audio/ogg"),
    ("opus", "audio/opus"),
    ("pdf", "application/pdf"),
    ("png", "image/png"),
    (
        "pptx",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    ),
    ("py", "text/x-python"),
    ("rtf", "application/rtf"),
    ("sh", "application/x-sh"),
    ("svg", "image/svg+xml"),
    ("tar", "application/x-tar"),
    ("tif", "image/tiff"),
    ("tiff", "image/tiff"),
    ("toml", "application/toml"),
    ("ts", "text/x-typescript"),
    ("txt", "text/plain"),
    ("wav", "audio/wav"),
    ("webm", "video/webm"),
    ("webp", "image/webp"),
    (
        "xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ),
    ("xml", "application/xml"),
    ("yaml", "application/yaml"),
    ("yml", "application/yaml"),
    ("zip", "application/zip"),
];

/// What `mode` holds (decision 10): git's executable bit, nothing more. It
/// never makes a webview run a file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileMode {
    #[default]
    Normal,
    Executable,
}

impl FileMode {
    /// The mode of a git tree entry's file mode: `100644` normal, `100755`
    /// executable; any other (a symlink, a submodule) is `invalid_change`.
    pub fn from_git(git_mode: &str) -> Result<Self, Refusal> {
        match git_mode {
            "100644" => Ok(Self::Normal),
            "100755" => Ok(Self::Executable),
            _ => Err(Refusal::new(Code::InvalidChange)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_of_the_longest_name_has_one() {
        let device = "a-device-with-quite-a-long-name-indeed";
        let stamp = "20261226-184000";
        let taken: Vec<String> = Vec::new();
        for (letter, ending) in [("a", ".md"), ("ż", ".page.html"), ("🙂", ""), ("a", ".gz")] {
            let room = MAX_NAME_BYTES - ending.len();
            let name = format!("{}{ending}", letter.repeat(room / letter.len()));
            admit_name(&name).expect("a name");
            let short = with_room_for_a_copy(&name, device);
            assert!(
                short.ends_with(ending) && short.starts_with(letter),
                "{short}"
            );
            let mut taken = taken.clone();
            for _ in 0..3 {
                let copy = conflict_copy_name(&short, stamp, device, &taken).expect("a name");
                admit_name(&copy).expect("a name");
                assert_eq!(is_page(&copy), is_page(&name), "{copy}");
                taken.push(fold(&copy));
            }
        }
        // The thousandth fits as well.
        let name = "a".repeat(MAX_NAME_BYTES);
        let short = with_room_for_a_copy(&name, device);
        let last =
            keeper_paths::conflict::conflict_name_numbered(Path::new(&*short), stamp, device, 1000);
        assert_eq!(last.len(), MAX_NAME_BYTES);
        // One that has room is as it was.
        assert_eq!(with_room_for_a_copy("plan.md", device), "plan.md");
    }

    /// The window's `page-name.test.ts` holds the same names.
    #[test]
    fn the_whole_ending_of_a_page_is_one() {
        let copy = "Tuesday.page.sync-conflict-20261225-101112-tablet.html";
        for (name, stem) in [
            ("North ridge.page.html", "North ridge"),
            ("NORTH RIDGE.PAGE.HTML", "NORTH RIDGE"),
            ("Łąka v1.2.page.html", "Łąka v1.2"),
            (copy, "Tuesday"),
        ] {
            assert!(is_page(name), "{name}");
            assert_eq!(split_ending(name), (stem, &name[stem.len()..]));
        }
        for (name, stem) in [
            ("report.pdf", "report"),
            ("South ridge.html", "South ridge"),
            ("a.page.html.md", "a.page.html"),
            ("a.page.htm", "a.page"),
            (".page.html", ".page"),
            (
                "a.sync-conflict-20261225-101112-tablet.html",
                "a.sync-conflict-20261225-101112-tablet",
            ),
            ("notes", "notes"),
            (".env", ".env"),
        ] {
            assert!(!is_page(name), "{name}");
            assert_eq!(split_ending(name), (stem, &name[stem.len()..]));
        }
    }
}
