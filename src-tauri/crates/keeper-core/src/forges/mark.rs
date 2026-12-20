//! Each repository against the drives already here and on other devices,
//! and the owner groups the sheet shows (AD-335). Pure.

use crate::org_account::manifest::DriveRecord;
use crate::org_account::settings_sync::{normalize_remote, LocalDrive};

/// `(added_as, elsewhere)` for one clone URL: this device's drive names on
/// it, and the other devices' slugs that sync it. Remotes compare in
/// [`normalize_remote`]'s spelling, so `.git`, case and a trailing slash do
/// not matter.
pub fn marks(
    clone_url: &str,
    local: &[LocalDrive],
    records: &[DriveRecord],
    this_device: &str,
) -> (Vec<String>, Vec<String>) {
    let wanted = normalize_remote(clone_url);
    let added_as = local
        .iter()
        .filter(|drive| normalize_remote(&drive.remote_url) == wanted)
        .map(|drive| drive.name.clone())
        .collect();
    let mut elsewhere: Vec<String> = records
        .iter()
        .filter(|record| normalize_remote(&record.remote_url) == wanted)
        .flat_map(|record| &record.devices)
        .filter(|device| device.as_str() != this_device)
        .cloned()
        .collect();
    elsewhere.sort();
    elsewhere.dedup();
    (added_as, elsewhere)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local(name: &str, remote: &str, path: &str) -> LocalDrive {
        LocalDrive {
            profile_id: format!("01{name}"),
            remote_url: remote.to_owned(),
            branch: "main".to_owned(),
            name: name.to_owned(),
            local_path: path.to_owned(),
        }
    }

    fn record(remote: &str, devices: &[&str]) -> DriveRecord {
        DriveRecord {
            remote_url: remote.to_owned(),
            devices: devices.iter().map(|d| (*d).to_owned()).collect(),
            ..DriveRecord::default()
        }
    }

    #[test]
    fn marks_match_every_spelling_of_the_same_remote() {
        let drives = [
            local(
                "Notes",
                "https://GitHub.com/tgorka/notes/",
                "/Users/tg/notes",
            ),
            local(
                "Notes light",
                "https://oauth2:tok@github.com/tgorka/notes",
                "/Users/tg/light",
            ),
            local(
                "Other",
                "https://github.com/tgorka/other.git",
                "/Users/tg/other",
            ),
        ];
        let records = [
            record(
                "https://github.com/tgorka/notes",
                &["mac", "phone", "studio"],
            ),
            record("HTTPS://GITHUB.COM/tgorka/notes.git", &["studio", "ipad"]),
        ];
        let (added_as, elsewhere) = marks(
            "https://github.com/tgorka/notes.git",
            &drives,
            &records,
            "mac",
        );
        assert_eq!(added_as, ["Notes", "Notes light"]);
        assert_eq!(elsewhere, ["ipad", "phone", "studio"]);
        let (added_as, elsewhere) =
            marks("https://github.com/acme/site.git", &drives, &records, "mac");
        assert!(added_as.is_empty() && elsewhere.is_empty());
    }
}
