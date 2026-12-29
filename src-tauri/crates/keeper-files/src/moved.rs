//! What stands on this device under a folder's name, once the folder is
//! called or lies otherwise in the drive (D-100).
//!
//! Two things name a folder here: the folder on this disk, with all that is
//! in it, and what the person chose by its path — the drive's roles and its
//! pin rules. Both are of the folder and not of its name, so both follow the
//! drive's entry: the folder on the disk is renamed whole, what keeper does
//! not send included, and the roles and rules are written anew.
//!
//! A folder on the disk is known by its device and inode ([`FolderId`]) and
//! by the place a pass last found it at; a named place by the entry that was
//! there when a round last looked. Without either nothing follows, and what
//! was before this holds: each file by itself
//! ([`Files::follow_remote`]), and a role that stays as it was written.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsStr;
use std::path::Path;

use keeper_files_api::roles::{DriveRoles, SESSIONS};
use keeper_files_api::rows::Lifecycle;

use crate::folder::{DirHandle, ItemKind};
use crate::local::store::FolderId;
use crate::tree::Folders;
use crate::writeback::{fold_path, leaf_of, parent_of, prune, under, DeviceOnly};
use crate::{Files, FilesError};

/// The entry each path this device names a folder by stood for, and where that
/// entry lay then.
pub type NamedPlaces = BTreeMap<String, (String, String)>;

/// `rel` as its names.
fn names(rel: &str) -> Vec<&str> {
    rel.split('/').filter(|name| !name.is_empty()).collect()
}

/// `rel`, which is `from` or lies below it, where that is when `from` is at
/// `to`. By names and not by letters: one name may be spelled in two ways.
pub(crate) fn carried(rel: &str, from: &str, to: &str) -> String {
    let below = names(rel).split_off(names(from).len());
    let mut at = names(to);
    at.extend(below);
    at.join("/")
}

/// The place in the drive the pin rule `rule` begins at, where it names one:
/// `10-notes` of `10-notes/**`. None for a rule that finds its files by a name
/// anywhere (`*.md`).
pub(crate) fn begins_at(rule: &str) -> Option<String> {
    let rule = rule.trim();
    if !rule.contains('/') {
        return None;
    }
    let plain: Vec<&str> = rule.split('/').take_while(|name| is_plain(name)).collect();
    (!plain.is_empty()).then(|| plain.join("/"))
}

/// Whether a glob reads `name` as itself.
pub(crate) fn is_plain(name: &str) -> bool {
    !name.is_empty() && !name.contains(['*', '?', '[', ']', '{', '}', '\\', '!'])
}

/// The folders above `rel`, the nearest first.
fn above(rel: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(parent_of(rel)), |rel| Some(parent_of(rel)))
        .take_while(|rel| !rel.is_empty())
}

/// A drive's folder on this disk, proven to be its bound one.
#[derive(Clone, Copy)]
struct Here<'a> {
    drive: &'a str,
    folder: &'a Path,
    generation: &'a str,
    root: &'a DirHandle,
    /// The device and inode each folder is known by.
    ids: &'a HashMap<String, FolderId>,
}

impl Files {
    /// What stays on this device of `drive`, by its roles now and by the
    /// sessions folders it had before.
    pub(crate) fn device_only(&self, drive: &str) -> Result<DeviceOnly, FilesError> {
        let roles = self.local.roles(drive)?;
        Ok(DeviceOnly::of(&roles, &self.local.former_zones(drive)?))
    }

    /// Remember the sessions folder of `before` where `after` names another, or
    /// none: the next one to be named has it behind it all the same.
    pub(crate) fn keep_former_zone(
        &self,
        drive: &str,
        before: &DriveRoles,
        after: &DriveRoles,
    ) -> Result<(), FilesError> {
        match before.get(SESSIONS) {
            Some(zone) if after.get(SESSIONS) != Some(zone) => {
                self.local.add_former_zone(drive, zone)
            }
            _ => Ok(()),
        }
    }

    /// What names a folder of `drive` by its path follows the folder: its
    /// roles and its pin rules, when the entry that was there is live and lies
    /// or is called otherwise in the drive now, whoever moved it. Whether
    /// anything was written anew.
    ///
    /// A place whose entry is gone, or went to another drive, keeps its name,
    /// and so do roles that could not stand beside each other at the new
    /// places.
    pub(crate) fn follow_places(&self, drive: &str) -> Result<bool, FilesError> {
        if self.awaits_file_list(drive)? {
            return Ok(false);
        }
        let roles = self.local.roles(drive)?;
        let rules = self.local.pin_rules(drive)?;
        let known = self.local.named_places(drive)?;
        let mut held: NamedPlaces = BTreeMap::new();
        let mut moved: BTreeMap<String, String> = BTreeMap::new();
        let places = roles
            .0
            .values()
            .filter(|folder| !folder.is_empty())
            .cloned()
            .chain(rules.iter().filter_map(|rule| begins_at(rule)));
        for place in places {
            if held.contains_key(&place) {
                continue;
            }
            let was = known.get(&place);
            let entry = match was {
                Some((id, _)) => self.entry(id)?.filter(|e| e.lifecycle == Lifecycle::Live),
                None => None,
            };
            if let (Some(entry), Some((id, at))) = (entry, was) {
                match self.path_of(&entry) {
                    Ok((there, now)) if there == drive && now != *at => {
                        moved.insert(place.clone(), now);
                    }
                    Ok(_) | Err(FilesError::Row(_)) => {}
                    Err(error) => return Err(error),
                }
                held.insert(place, (id.clone(), at.clone()));
                continue;
            }
            // Not known yet, or no more: whatever is there now.
            match self.resolve_path(drive, &place) {
                Ok(entry) => match self.path_of(&entry) {
                    Ok((_, at)) => {
                        held.insert(place, (entry.id, at));
                    }
                    Err(FilesError::Row(_)) => {}
                    Err(error) => return Err(error),
                },
                Err(
                    FilesError::NotFound(_)
                    | FilesError::PathRefused(_)
                    | FilesError::NoFileList(_),
                ) => {
                    // One that was deleted may come back, or its list may have left mid-call.
                    if let Some(was) = was {
                        held.insert(place, was.clone());
                    }
                }
                Err(error) => return Err(error),
            }
        }
        let mut asked = roles.clone();
        for folder in asked.0.values_mut() {
            if let Some(to) = moved.get(folder) {
                folder.clone_from(to);
            }
        }
        if asked.check().is_err() {
            asked.clone_from(&roles);
        }
        let written: Vec<String> = rules
            .iter()
            .map(|rule| {
                begins_at(rule)
                    .and_then(|from| {
                        let to = moved.get(&from)?;
                        let rest = &rule.trim()[from.len()..];
                        let plain = names(to).into_iter().all(is_plain);
                        plain.then(|| format!("{to}{rest}"))
                    })
                    .unwrap_or_else(|| rule.clone())
            })
            .collect();
        // A place followed is known by its new name; one that something still
        // calls by the old, for a rule cannot spell the new, is asked again.
        let called: Vec<String> = asked
            .0
            .values()
            .cloned()
            .chain(written.iter().filter_map(|rule| begins_at(rule)))
            .collect();
        for (from, to) in &moved {
            if let Some((id, _)) = held.get(from).cloned() {
                if called.contains(to) {
                    held.insert(to.clone(), (id, to.clone()));
                }
            }
            if !called.contains(from) {
                held.remove(from);
            }
        }
        let differs = asked != roles || written != rules;
        if !differs && held == known {
            return Ok(false);
        }
        // Before the roles: what stays on this device stays, whatever follows.
        self.keep_former_zone(drive, &roles, &asked)?;
        // What the person chose meanwhile stands, and a later round looks at
        // that.
        let done = self
            .local
            .rename_places(drive, (&roles, &rules), (&asked, &written), &held)?;
        if done && differs {
            tracing::info!(
                roles = asked != roles,
                rules = written != rules,
                "files: what this device names by a folder's path followed the folder"
            );
        }
        Ok(done && differs)
    }

    /// The folders of `drive` in its folder `root` that lie elsewhere in the
    /// drive now are renamed whole to where they lie, with all that is in
    /// them: what keeper does not send, and what the person has not sent yet.
    ///
    /// Only a folder this device knows, by its device and inode, as the entry
    /// that moved, and that is still where a pass last found it: one the
    /// person moved here is theirs, and write-back's to send. Never over
    /// anything, and never into keeper's own folder. What stays is followed
    /// file by file, as it was before.
    pub(crate) fn follow_folders(
        &self,
        drive: &str,
        folder: &Path,
        generation: &str,
        root: &DirHandle,
        placed: &mut Folders,
    ) -> Result<(), FilesError> {
        let Ok((dev, _)) = root.id() else {
            return Ok(());
        };
        let mut here = self.local.folder_places(drive)?;
        if here.is_empty() {
            return Ok(());
        }
        let ids = self.local.folder_ids(drive, dev)?;
        let mut away: Vec<(String, String)> = Vec::new();
        for (id, at) in &here {
            let Some((there, to)) = self.placed_through(id, placed)? else {
                continue;
            };
            let kept = names(&to)
                .first()
                .is_none_or(|top| crate::folder::is_marker_dir(top));
            if there == drive && !kept && fold_path(&to) != fold_path(at) {
                away.push((id.clone(), to));
            }
        }
        // From the top down, so that a folder carries what is below it; one that
        // goes into a folder still on its way, or onto a name somebody is about
        // to leave, waits for it.
        let mut coming: HashSet<String> = away.iter().map(|(_, to)| fold_path(to)).collect();
        while !away.is_empty() {
            let depth = |id: &String| here.get(id).map_or(0, |at| names(at).len());
            away.sort_by(|a, b| (depth(&a.0), &a.0).cmp(&(depth(&b.0), &b.0)));
            let mut waiting = Vec::new();
            let mut any = false;
            for (id, to) in std::mem::take(&mut away) {
                let from = here.get(&id).cloned().unwrap_or_default();
                if fold_path(&from) == fold_path(&to) {
                    coming.remove(&fold_path(&to));
                    continue;
                }
                if above(&to).any(|above| coming.contains(&fold_path(above))) {
                    waiting.push((id, to));
                    continue;
                }
                let disk = Here {
                    drive,
                    folder,
                    generation,
                    root,
                    ids: &ids,
                };
                if self.follow_folder(&disk, &here, &id, &to)? {
                    coming.remove(&fold_path(&to));
                    for at in here.values_mut() {
                        if under(&fold_path(at), &fold_path(&from)) {
                            *at = carried(at, &from, &to);
                        }
                    }
                    any = true;
                } else {
                    waiting.push((id, to));
                }
            }
            if !any {
                break;
            }
            away = waiting;
        }
        Ok(())
    }

    /// The drive and the path of the live folder `id`, read once.
    fn placed_through(
        &self,
        id: &str,
        placed: &mut Folders,
    ) -> Result<Option<(String, String)>, FilesError> {
        if let Some(place) = placed.of(id) {
            return Ok(Some(place));
        }
        let Some(entry) = self.entry(id)? else {
            return Ok(None);
        };
        if entry.lifecycle != Lifecycle::Live || entry.is_root() {
            return Ok(None);
        }
        match self.path_through(&entry, placed) {
            Ok(place) => Ok(Some(place)),
            // Rows that make no path yet: a later round looks again.
            Err(FilesError::Row(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Rename the folder `id` from where it is known to lie to `to`; whether it
    /// is there now.
    fn follow_folder(
        &self,
        disk: &Here<'_>,
        here: &HashMap<String, String>,
        id: &str,
        to: &str,
    ) -> Result<bool, FilesError> {
        let Here {
            drive,
            folder,
            generation,
            root,
            ids,
        } = *disk;
        let (Some(from), Some(known)) = (here.get(id), ids.get(id).filter(|id| **id != (0, 0)))
        else {
            return Ok(false);
        };
        let (old_above, old_leaf) = (names(parent_of(from)), OsStr::new(leaf_of(from)));
        let (new_above, new_leaf) = (names(parent_of(to)), OsStr::new(leaf_of(to)));
        let is_it = |above: &DirHandle, leaf: &OsStr| {
            above
                .child(leaf)
                .and_then(|dir| dir.id())
                .is_ok_and(|found| found == *known)
        };
        let old = root.descend(old_above.iter().copied(), false).ok();
        let Some(old) = old.filter(|old| is_it(old, old_leaf)) else {
            // Renamed, and the record of it was cut off.
            let there = root
                .descend(new_above.iter().copied(), false)
                .is_ok_and(|new| is_it(&new, new_leaf));
            return Ok(there && self.local.carry_below(drive, from, to, generation)?);
        };
        // Another folder is there yet that the drive has elsewhere: it leaves
        // first.
        for above in above(to) {
            let key = fold_path(above);
            if here
                .iter()
                .any(|(other, at)| fold_path(at) == key && !self.lies_at(drive, other, above))
            {
                return Ok(false);
            }
        }
        if self.would_be_sent(disk, from, to)? {
            return Ok(false);
        }
        let new = match root.descend(new_above.iter().copied(), true) {
            Ok(new) => new,
            Err(error) => {
                tracing::debug!(%error, "files: a moved folder has nowhere to go yet");
                return Ok(false);
            }
        };
        if let Err(error) = old.rename_if_absent(old_leaf, &new, new_leaf) {
            tracing::debug!(%error, "files: a moved folder is followed file by file");
            return Ok(false);
        }
        self.local.carry_below(drive, from, to, generation)?;
        if let (Some(entry), Ok(at)) = (
            self.entry(id)?,
            keeper_paths::lexical_join(folder, parent_of(to)),
        ) {
            self.record_folders(drive, &entry.parent_id, &at)?;
        }
        self.tap(drive, from);
        self.tap(drive, to);
        prune(root, &old_above);
        Ok(true)
    }

    /// Whether something in the folder at `from` stays on this device there and
    /// would not at `to`: a session's workspace when the session leaves the
    /// sessions folder, or what is in `temp`. Then the folder is not taken along
    /// whole. So it is where that cannot be told.
    fn would_be_sent(&self, disk: &Here<'_>, from: &str, to: &str) -> Result<bool, FilesError> {
        let device_only = self.device_only(disk.drive)?;
        let mut look = vec![from.to_owned()];
        while let Some(at) = look.pop() {
            if device_only.holds(&at, true) {
                if !device_only.holds(&carried(&at, from, to), true) {
                    return Ok(true);
                }
                continue;
            }
            if !device_only.may_be_in(&at) {
                continue;
            }
            let Ok((items, false)) = disk
                .root
                .descend(names(&at), false)
                .and_then(|dir| dir.items())
            else {
                return Ok(true);
            };
            for item in items.iter().filter(|item| item.kind == ItemKind::Dir) {
                // A name that is not text is never sent.
                if let Some(name) = item.name.to_str() {
                    look.push(format!("{at}/{name}"));
                }
            }
        }
        Ok(false)
    }

    /// Whether `drive` has the entry `id` at `place`.
    pub(crate) fn lies_at(&self, drive: &str, id: &str, place: &str) -> bool {
        self.entry(id)
            .ok()
            .flatten()
            .and_then(|entry| self.path_of(&entry).ok())
            .is_some_and(|(at, path)| at == drive && fold_path(&path) == fold_path(place))
    }

    /// Whether the entry `id` is one of a drive now. One that cannot be read is
    /// taken for one.
    pub(crate) fn is_live(&self, id: &str) -> bool {
        match self.entry(id) {
            Ok(entry) => entry.is_some_and(|entry| entry.lifecycle == Lifecycle::Live),
            Err(_) => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{begins_at, carried};

    #[test]
    fn a_rule_begins_where_its_plain_names_do() {
        for (rule, at) in [
            ("10-notes/**", Some("10-notes")),
            (" 10-notes/** ", Some("10-notes")),
            (
                "40-media/recordings/**/manifest.json",
                Some("40-media/recordings"),
            ),
            (".keeper/keeper.toml", Some(".keeper/keeper.toml")),
            ("10-notes/", Some("10-notes")),
            ("10-*/a.md", None),
            ("**/a.md", None),
            ("*.md", None),
            ("_drive.toml", None),
            ("", None),
        ] {
            assert_eq!(begins_at(rule).as_deref(), at, "{rule:?}");
        }
    }

    #[test]
    fn what_lies_below_is_carried_by_its_names() {
        assert_eq!(carried("a/b/c.md", "a", "x/y"), "x/y/b/c.md");
        assert_eq!(carried("a", "a", "x"), "x");
        // One name in two spellings, of other lengths.
        assert_eq!(carried("e\u{301}/b", "\u{e9}", "x"), "x/b");
    }
}
