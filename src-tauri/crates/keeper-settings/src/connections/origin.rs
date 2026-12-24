//! Where a file of a drive is from (D-95): whether it is a copy of something in
//! Google, where the original opens, and whether what a person writes here goes
//! back. It is told by the file's own head or by the last run that listed it, and
//! by nothing else: a file somebody put into a connection's folder is their own.

use keeper_settings_api::connections::{below, Direction, Document, Provider};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use super::places::{ConnectionFileVm, Places};
use super::runs::{field, telling_run};
use super::{judged, read, shown, ConnectionFindVm, Known, Target};
use crate::SettingsError;

/// Where a file is from, and the conflict it is in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConnectionOriginVm {
    #[ts(type = "\"github\" | \"google\" | \"omi\"")]
    pub provider: Provider,
    /// The connection that follows it; `null` where none does any more.
    pub connection: Option<String>,
    /// It is a copy of something there; otherwise only its conflict is told.
    pub copy: bool,
    /// Where the original opens.
    pub url: Option<String>,
    /// What a person writes here is sent there with the next run.
    pub sends: bool,
    /// Why it is not, where the connection's own direction does not say so.
    pub stays: Option<String>,
    /// The open conflict it is in.
    pub conflict: Option<ConnectionFindVm>,
}

/// Where the file `entry_id` of `target`'s drive is from; `None` where it is of
/// this drive alone. `head` is the address its own head names as Google's.
///
/// # Errors
///
/// This device's own copy does not read.
pub fn origin(
    target: &Target<'_>,
    known: Known<'_>,
    now_ms: u64,
    entry_id: &str,
    head: Option<&str>,
) -> Result<Option<ConnectionOriginVm>, SettingsError> {
    let places = Places::of(target.source);
    let Some(file) = places.file(entry_id) else {
        return Ok(None);
    };
    let head = head.filter(|url| is_googles(url));
    let documents = judged(&shown(target)?);
    let follows = documents
        .iter()
        .filter_map(|(name, document)| Some((name, document.as_ref().ok()?)))
        .filter(|_| places.is_followed(&file))
        .filter(|(_, document)| below(&document.target, &path_of(&file)).is_some())
        .max_by_key(|(_, document)| document.target.split('/').count());
    let Some((name, document)) = follows else {
        // Its head says so still, though nobody brings it any more.
        return Ok(head.map(|url| ConnectionOriginVm {
            provider: Provider::Google,
            connection: None,
            copy: true,
            url: Some(url.to_owned()),
            sends: false,
            stays: Some("Nothing in this drive follows the original any more.".to_owned()),
            conflict: None,
        }));
    };
    let (vm, _) = read(target, "", known, now_ms)?;
    let connection = vm.connections.into_iter().find(|one| one.name == *name);
    let found = connection.and_then(|one| one.runs?.found);
    let conflict = found.and_then(|found| {
        let mut conflicts = found.conflicts.into_iter();
        conflicts.find(|one| one.entry_id.as_deref() == Some(entry_id))
    });
    let item = item(known, name, document, &file);
    let copy = document.provider == Provider::Google && (item.is_some() || head.is_some());
    if !copy && conflict.is_none() {
        return Ok(None);
    }
    let url = item
        .flatten()
        .filter(|url| is_googles(url))
        .or(head.map(str::to_owned));
    let both = document.direction == Direction::Both;
    let sends = both && goes_back(url.as_deref(), &file.name);
    Ok(Some(ConnectionOriginVm {
        provider: document.provider,
        connection: Some(name.clone()),
        copy,
        url,
        sends,
        stays: (both && !sends).then(|| "This kind of file is changed in Google alone.".to_owned()),
        conflict,
    }))
}

fn path_of(file: &ConnectionFileVm) -> String {
    match file.folder.as_str() {
        "" => file.name.clone(),
        folder => format!("{folder}/{}", file.name),
    }
}

/// Whether the last run that told something listed `file`, and the address it
/// gave it.
fn item(
    known: Known<'_>,
    name: &str,
    document: &Document,
    file: &ConnectionFileVm,
) -> Option<Option<String>> {
    let path = path_of(file);
    let at = below(&document.target, &path)?;
    let run = telling_run(known.runs?, name)?;
    let items = field(&run.job, "items").and_then(Value::as_array)?;
    let word = |one: &Value, key: &str| Some(one.get(key)?.as_str()?.to_owned());
    let item = items
        .iter()
        .find(|one| word(one, "path").as_deref() == Some(at))?;
    Some(word(item, "url"))
}

/// An address of Google's own: what a file's head says may be anybody's words. A
/// browser reads some signs otherwise than this does (`\` ends a host there, and
/// what stands before an `@` is none), so an address with one of them is refused.
fn is_googles(url: &str) -> bool {
    if !url.bytes().all(|byte| byte.is_ascii_graphic()) || url.contains(['\\', '@']) {
        return false;
    }
    let host = url
        .strip_prefix("https://")
        .and_then(|rest| rest.split(['/', '?', '#']).next());
    host.is_some_and(|host| host == "google.com" || host.ends_with(".google.com"))
}

/// Whether an edit of such a file can go back at all: no presentation and no form
/// does, and of a sheet its workbook alone.
fn goes_back(url: Option<&str>, name: &str) -> bool {
    let kind = url
        .and_then(|url| url.strip_prefix("https://docs.google.com/"))
        .and_then(|rest| rest.split('/').next());
    match kind {
        Some("presentation" | "forms") => false,
        Some("spreadsheets") => name.to_lowercase().ends_with(".xlsx"),
        _ => true,
    }
}
