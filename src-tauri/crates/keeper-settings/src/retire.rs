//! The device side of git sync's retirement notice and acknowledgement.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use keeper_settings_api::record::{parse_key, Device, OfferKind, RecordKey};
use keeper_settings_api::retirement::{
    notice, on_acknowledge, on_release, Acknowledgement, DriveOffer, NoticeEntry, OwnDrive,
    RetirementRecord, ACK_KEY, RETIRED_KEY,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::Deserialize;

use crate::{Settings, SettingsError};

/// Decision identifier recording the retirement of git sync.
pub const DECISION: &str = "D-43";

const SYNC_DB_FILE: &str = "sync.db";
const ROLES_DRIVE_PREFIX: &str = "roles:drive:";
const FORGET_TABLES: &[&str] = &[
    "profiles",
    "journal",
    "file_state",
    "activity",
    "materialized",
];

#[derive(Deserialize)]
struct ProfileRow {
    #[serde(default)]
    name: String,
    #[serde(default, rename = "remoteUrl")]
    remote_url: String,
}

#[derive(Deserialize)]
struct DriveOfferPayload {
    #[serde(default)]
    name: String,
    #[serde(default)]
    remote_url: String,
}

/// Extract the lowercase remote host from a git remote URL.
///
/// Handles scheme URLs (`https://`, `ssh://`, `git://`, …) with optional
/// `user@` and `:port`, as well as SCP-like `[user@]host:path` remotes.
/// Local paths and unparseable inputs are returned trimmed.
#[must_use]
pub fn remote_host(url: &str) -> String {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    if let Some((scheme, rest)) = trimmed.split_once("://") {
        if scheme.eq_ignore_ascii_case("file") {
            return trimmed.to_owned();
        }
        let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let authority = &rest[..authority_end];
        let hostport = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        let host = if let Some(after_open) = hostport.strip_prefix('[') {
            match after_open.find(']') {
                Some(end) => &after_open[..end],
                None => return trimmed.to_owned(),
            }
        } else {
            hostport.split_once(':').map_or(hostport, |(h, _)| h)
        };
        if !host.is_empty() && !host.contains(char::is_whitespace) {
            return host.to_ascii_lowercase();
        }
        return trimmed.to_owned();
    }

    if trimmed.starts_with('/')
        || trimmed.starts_with("./")
        || trimmed.starts_with("../")
        || trimmed.starts_with('~')
    {
        return trimmed.to_owned();
    }

    if let Some((left, right)) = trimmed.split_once(':') {
        let is_windows_drive = left.len() == 1
            && left.as_bytes()[0].is_ascii_alphabetic()
            && (right.starts_with('/') || right.starts_with('\\'));
        if !is_windows_drive
            && !right.is_empty()
            && !left.contains('/')
            && !left.contains('\\')
            && !left.contains(char::is_whitespace)
        {
            let host = left.rsplit_once('@').map_or(left, |(_, h)| h);
            if !host.is_empty() {
                return host.to_ascii_lowercase();
            }
        }
    }

    trimmed.to_owned()
}

fn has_table(conn: &Connection, table: &str) -> Result<bool, rusqlite::Error> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [table],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

/// Read this device's own git drives from `data_dir/sync.db` without writing.
///
/// Missing `sync.db` or `profiles` table yields an empty list. Rows with
/// unreadable JSON, an empty `remoteUrl`, or a remote `is_replaced` says a
/// domain the person opens took over (120.2's cut-over: that drive is the
/// domain's now, not a git drive git sync's end retires) are skipped. The
/// result is sorted and deduplicated by `(name, remote_host)`.
///
/// # Errors
///
/// Returns [`SettingsError::Table`] if an existing `sync.db` cannot be opened
/// or queried.
pub fn own_git_drives(
    data_dir: &Path,
    is_replaced: &dyn Fn(&str) -> bool,
) -> Result<Vec<OwnDrive>, SettingsError> {
    let db_path = data_dir.join(SYNC_DB_FILE);
    if !db_path.exists() {
        return Ok(Vec::new());
    }
    let db_err =
        |error: rusqlite::Error| SettingsError::Table(format!("{}: {error}", db_path.display()));
    let conn = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(db_err)?;
    if !has_table(&conn, "profiles").map_err(db_err)? {
        return Ok(Vec::new());
    }

    let mut stmt = conn.prepare("SELECT json FROM profiles").map_err(db_err)?;
    let mut rows = stmt.query([]).map_err(db_err)?;
    let mut seen = BTreeSet::new();
    while let Some(row) = rows.next().map_err(db_err)? {
        let Ok(raw) = row.get::<_, String>(0) else {
            continue;
        };
        let Ok(profile) = serde_json::from_str::<ProfileRow>(&raw) else {
            continue;
        };
        if profile.remote_url.trim().is_empty() || is_replaced(&profile.remote_url) {
            continue;
        }
        seen.insert((profile.name, remote_host(&profile.remote_url)));
    }

    Ok(seen
        .into_iter()
        .map(|(name, remote_host)| OwnDrive { name, remote_host })
        .collect())
}

/// Clear git-sync state tables in `data_dir/sync.db` without touching any
/// working tree on disk or the `device` table.
///
/// # Errors
///
/// Returns [`SettingsError::Table`] if an existing `sync.db` cannot be opened
/// or updated.
pub fn forget_own_drives(data_dir: &Path) -> Result<(), SettingsError> {
    let db_path = data_dir.join(SYNC_DB_FILE);
    if !db_path.exists() {
        return Ok(());
    }
    let db_err =
        |error: rusqlite::Error| SettingsError::Table(format!("{}: {error}", db_path.display()));
    let mut conn =
        Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_WRITE).map_err(db_err)?;
    let tx = conn.transaction().map_err(db_err)?;
    for table in FORGET_TABLES {
        if has_table(&tx, table).map_err(db_err)? {
            tx.execute(&format!("DELETE FROM {table}"), [])
                .map_err(db_err)?;
        }
    }
    tx.commit().map_err(db_err)?;
    Ok(())
}

/// List the person's registered `settings_devices` ids, or empty if unlinked.
///
/// # Errors
///
/// Returns [`SettingsError::Replica`] if querying the replica fails.
pub fn device_records(settings: &Settings) -> Result<BTreeSet<String>, SettingsError> {
    let (Some(source), Some(me)) = (settings.source(), settings.me()) else {
        return Ok(BTreeSet::new());
    };
    let rows = crate::device::devices(&*source.replica, &me.actor)?;
    Ok(rows.into_iter().map(|row| row.device_id).collect())
}

/// Reconcile git-sync retirement on launch and return the notice entries to
/// display on `device`.
///
/// Returns `None` if `device` has already acknowledged retirement (a
/// reinstall adopts its record, so the notice never returns), else the
/// notice's entries, which may be empty when the person had no git drive.
/// Writes the person-level retirement record before deleting any remaining
/// `*/offer:drive:<reference>` records. An offer whose remote `is_replaced`
/// (a cut-over domain took it over, 120.2) is neither listed nor deleted:
/// readers already hide it, and it is offered again if the domain goes back
/// to `shadow`. `own` is [`own_git_drives`] under the same `is_replaced`.
///
/// # Errors
///
/// Returns an error if reading, parsing, or writing settings records fails.
pub fn on_launch(
    settings: &Settings,
    device: &str,
    device_records: &BTreeSet<String>,
    own: &[OwnDrive],
    is_replaced: &dyn Fn(&str) -> bool,
    now_ms: i64,
) -> Result<Option<Vec<NoticeEntry>>, SettingsError> {
    let records = settings.records()?;

    if records
        .iter()
        .any(|r| matches!(&r.device, Device::Device(id) if id == device) && r.key == ACK_KEY)
    {
        return Ok(None);
    }

    let mut existing: Option<RetirementRecord> = None;
    let mut roles_by_ref: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for record in &records {
        match &record.device {
            Device::Person if record.key == RETIRED_KEY => {
                if let Some(raw) = settings.value_of(record)? {
                    let parsed = serde_json::from_str::<RetirementRecord>(&raw)
                        .map_err(|err| SettingsError::Malformed(format!("{RETIRED_KEY}: {err}")))?;
                    existing = Some(parsed);
                }
            }
            Device::Device(dev_id) => {
                if let Some(reference) = record
                    .key
                    .strip_prefix(ROLES_DRIVE_PREFIX)
                    .filter(|rest| !rest.is_empty())
                {
                    roles_by_ref
                        .entry(reference.to_owned())
                        .or_default()
                        .insert(dev_id.clone());
                }
            }
            Device::Person => {}
        }
    }

    let mut offers = Vec::new();
    for record in &records {
        if record.device != Device::Person {
            continue;
        }
        let Ok(RecordKey::Offer {
            kind: OfferKind::Drive,
            reference,
        }) = parse_key(&record.key)
        else {
            continue;
        };
        let Some(raw) = settings.value_of(record)? else {
            continue;
        };
        let payload = serde_json::from_str::<DriveOfferPayload>(&raw)
            .map_err(|err| SettingsError::Malformed(format!("{}: {err}", record.key)))?;
        if is_replaced(&payload.remote_url) {
            continue;
        }
        let devices = roles_by_ref.get(&reference).cloned().unwrap_or_default();
        offers.push(DriveOffer {
            reference,
            name: payload.name,
            remote_host: remote_host(&payload.remote_url),
            devices,
        });
    }

    let plan = on_release(
        existing.as_ref(),
        DECISION,
        device,
        device_records,
        &offers,
        own,
    );

    if let Some(record) = &plan.record {
        let json = serde_json::to_string(record)
            .map_err(|err| SettingsError::Malformed(format!("{RETIRED_KEY}: {err}")))?;
        settings.write(&Device::Person, RETIRED_KEY, Some(&json), now_ms)?;
    }

    for offer_id in &plan.delete_offers {
        let key = offer_id.strip_prefix("*/").unwrap_or(offer_id);
        settings.write(&Device::Person, key, None, now_ms)?;
    }

    let Some(record_after) = plan.record.as_ref().or(existing.as_ref()) else {
        return Ok(Some(Vec::new()));
    };
    Ok(Some(notice(record_after, device, own)))
}

/// Record `device`'s acknowledgement of the retirement notice and delete
/// `*/drives.retired` once every listed device has acknowledged.
///
/// # Errors
///
/// Returns an error if reading, parsing, or writing settings records fails.
pub fn acknowledge(settings: &Settings, device: &str, now_ms: i64) -> Result<(), SettingsError> {
    let records = settings.records()?;

    let mut existing: Option<RetirementRecord> = None;
    let mut acknowledged = BTreeSet::new();

    for record in &records {
        match &record.device {
            Device::Person if record.key == RETIRED_KEY => {
                if let Some(raw) = settings.value_of(record)? {
                    let parsed = serde_json::from_str::<RetirementRecord>(&raw)
                        .map_err(|err| SettingsError::Malformed(format!("{RETIRED_KEY}: {err}")))?;
                    existing = Some(parsed);
                }
            }
            Device::Device(dev_id) if record.key == ACK_KEY => {
                acknowledged.insert(dev_id.clone());
            }
            _ => {}
        }
    }

    let device_scope = Device::Device(device.to_owned());
    let Some(record) = existing else {
        let ack = serde_json::to_string(&Acknowledgement {
            decision: DECISION.to_owned(),
        })
        .map_err(|err| SettingsError::Malformed(format!("{ACK_KEY}: {err}")))?;
        settings.write(&device_scope, ACK_KEY, Some(&ack), now_ms)?;
        return Ok(());
    };

    let plan = on_acknowledge(&record, device, &acknowledged);
    let ack = serde_json::to_string(&Acknowledgement {
        decision: record.decision,
    })
    .map_err(|err| SettingsError::Malformed(format!("{ACK_KEY}: {err}")))?;
    settings.write(&device_scope, ACK_KEY, Some(&ack), now_ms)?;
    if plan.delete_record {
        settings.write(&Device::Person, RETIRED_KEY, None, now_ms)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::remote_host;

    #[test]
    fn extracts_host_from_https_urls() {
        assert_eq!(
            remote_host("https://Git.Example.Org/ana/r-notes.git"),
            "git.example.org"
        );
        assert_eq!(
            remote_host("https://user@Git.Example.Org:8443/ana/r-notes"),
            "git.example.org"
        );
    }

    #[test]
    fn extracts_host_from_ssh_and_git_urls() {
        assert_eq!(
            remote_host("ssh://git@Forge.Example.Net:2222/ana/s-notes.git"),
            "forge.example.net"
        );
        assert_eq!(remote_host("git://GitHub.com/owner/repo.git"), "github.com");
    }

    #[test]
    fn extracts_host_from_scp_form() {
        assert_eq!(remote_host("git@GitHub.com:owner/repo.git"), "github.com");
        assert_eq!(
            remote_host("Forge.Example.Net:ana/notes.git"),
            "forge.example.net"
        );
    }

    #[test]
    fn keeps_local_paths_and_unparseable_inputs_trimmed() {
        assert_eq!(remote_host("  /tmp/local-repo  "), "/tmp/local-repo");
        assert_eq!(remote_host("./relative/repo"), "./relative/repo");
        assert_eq!(remote_host("../parent/repo"), "../parent/repo");
        assert_eq!(remote_host("file:///tmp/repo"), "file:///tmp/repo");
        assert_eq!(remote_host("  not a url  "), "not a url");
    }
}
