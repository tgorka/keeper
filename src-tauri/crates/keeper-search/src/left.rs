//! What the drive leaves out of the search (D-60): the rules it goes by, and
//! what they leave of its files and of the nodes they are of. A pass compares
//! that as it compares a revision, so what a rule takes away goes with the next
//! one, and comes back with the one after it ends.

use std::collections::HashMap;

use keeper_ports::{LinkState, Replica};
use keeper_settings_api::search::{Reach, SearchDoc, SEARCH_KEY};
use rusqlite::Connection;
use serde_json::{json, Value};

use crate::drive::Drive;
use crate::store::{self, Trouble};
use crate::write::{number, rows, text, Folders, Place, Stopping, PAGE};

/// The document last gone by, for when the drive's own cannot be read.
const LAST: &str = "left out";

const TABLE: &str = "config_values";

/// The rules a drive goes by, as they are known now.
pub struct Told {
    pub rules: SearchDoc,
    /// They are the drive's, now or the last time they could be read. Until they
    /// are nothing is given to the model.
    pub known: bool,
    /// A change made here is on its way, and no row need move when the server
    /// has taken it or not: to be asked again.
    pub again: bool,
}

/// The rules `drive` goes by: its own document, else the general domain's, else
/// none but `temp`. While that cannot be told, those of `last` time: what was
/// left out before still is.
pub fn rules(drive: &Drive, db: &Connection, last: Option<&SearchDoc>) -> Result<Told, Trouble> {
    let found = match said(drive.source.replica.as_ref()) {
        Said::Nothing => match drive.default.as_deref() {
            Some(default) => said(default),
            None if drive.is_default_away => {
                Said::Unsure("the general domain cannot be read here".to_owned())
            }
            None => Said::Nothing,
        },
        own => own,
    };
    let kept = store::get(db, LAST)?;
    let (why, again) = match found {
        Said::Rules(_) | Said::Nothing => {
            let rules = match found {
                Said::Rules(rules) => rules,
                _ => SearchDoc::default(),
            };
            let now = rules.render();
            if kept.as_deref() != Some(&now) {
                store::set(db, LAST, &now)?;
            }
            return Ok(Told {
                rules,
                known: true,
                again: false,
            });
        }
        Said::OnItsWay => ("a change of it is on its way".to_owned(), true),
        Said::Unsure(why) => (why, false),
    };
    tracing::debug!(
        domain = %drive.source.database, %why,
        "search: what the drive leaves out is not known now, and stays as it was"
    );
    // An index made anew has forgotten it, and who writes it may not have.
    let kept = kept.and_then(|kept| SearchDoc::parse(&kept).ok());
    let last = kept.or_else(|| last.cloned());
    Ok(Told {
        known: last.is_some(),
        rules: last.unwrap_or_default(),
        again,
    })
}

/// What a domain's replica says of its document.
#[derive(Debug, PartialEq, Eq)]
enum Said {
    Rules(SearchDoc),
    /// The domain has none.
    Nothing,
    /// The server has not taken a change made here yet, and may not: a folder
    /// left out for a moment would be read anew for hours.
    OnItsWay,
    /// It cannot be read or followed, or is not on this device yet.
    Unsure(String),
}

fn said(replica: &dyn Replica) -> Said {
    // One with no link has all it will have, and nobody to take a change.
    let linked = replica.state().link != LinkState::Local;
    let writes = replica.row_writes(TABLE, SEARCH_KEY, None);
    if linked && writes.is_ok_and(|writes| !writes.pending.is_empty()) {
        return Said::OnItsWay;
    }
    match document(replica) {
        Ok(Some(text)) => match SearchDoc::parse(&text) {
            Ok(rules) => Said::Rules(rules),
            Err(fault) => Said::Unsure(fault.to_string()),
        },
        Ok(None) => match replica.granted(TABLE, "dir") {
            Ok(here) if linked && here.is_empty() => {
                Said::Unsure("it is not on this device yet".to_owned())
            }
            Ok(_) => Said::Nothing,
            Err(error) => Said::Unsure(error.to_string()),
        },
        Err(why) => Said::Unsure(why),
    }
}

/// The text of a domain's document; `None` where it has none.
fn document(replica: &dyn Replica) -> Result<Option<String>, String> {
    let sql = "SELECT key, value, value_blob FROM config_values WHERE key = ?1";
    let found = match replica.query(sql, &[json!(SEARCH_KEY)]) {
        Ok(rows) => rows.into_iter().find(|row| text(row, "key") == SEARCH_KEY),
        // An older schema.
        Err(error) if error.to_string().contains("no such table") => None,
        Err(error) => return Err(error.to_string()),
    };
    let Some(row) = found else {
        return Ok(None);
    };
    let column = |key: &str| serde_json::from_str::<Value>(text(&row, key)).unwrap_or_default();
    if let Value::String(text) = column("value") {
        return Ok(Some(text));
    }
    let blob = column("value_blob");
    let blob = blob.get("blobId").and_then(Value::as_str);
    let blob = blob.ok_or_else(|| "it has no text".to_owned())?;
    let bytes = replica
        .cached_blob(blob)
        .map_err(|error| error.to_string())?;
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|error| error.to_string())
}

/// What is left of the nodes and the files a rule names. What is in neither is
/// all there, but for its size and, a file, its folder.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Left {
    /// By a node's own tags, and by where its file or its folder is.
    pub nodes: HashMap<String, Reach>,
    /// By the tags of a file's node.
    pub files: HashMap<String, Reach>,
}

/// What `rules` leave of the drive, whose folders are `folders`.
pub fn left(
    drive: &Drive,
    rules: &SearchDoc,
    folders: &Folders,
    stopping: Stopping<'_>,
) -> Result<Left, Trouble> {
    if !rules.has_tags() && folders.values().all(|at| at.reach() == Reach::Meaning) {
        return Ok(Left::default());
    }
    let mut tagged: HashMap<String, Reach> = HashMap::new();
    if rules.has_tags() {
        const TAGS: &str = "SELECT nt.id AS id, nt.node_id || ' ' || t.text AS record \
             FROM kg_node_tags nt JOIN kg_tags t ON t.id = nt.tag_id \
             JOIN kg_nodes n ON n.graph = nt.graph AND n.id = nt.node_id \
             WHERE nt.graph = ?1 AND nt.id > ?2 AND n.lifecycle = 'active' \
             AND n.merged_into_id IS NULL ORDER BY nt.id LIMIT ?3";
        records(drive, TAGS, stopping, |record| {
            let Some((node, tag)) = record.split_once(' ') else {
                return;
            };
            let reach = rules.tag(tag);
            if reach < Reach::Meaning {
                let least = tagged.entry(node.to_owned()).or_insert(reach);
                *least = reach.min(*least);
            }
        })?;
    }
    let mut left = Left::default();
    // By where they are; a node of several files is held by the one that is
    // left out least.
    let mut placed: HashMap<String, Reach> = HashMap::new();
    const FILES: &str = "SELECT r.entry_id AS id, r.entry_id || ' ' || r.node_id || ' ' || \
         e.kind || ' ' || e.parent_id AS record \
         FROM kg_file_refs r JOIN files_entries e ON e.id = r.entry_id \
         WHERE r.graph = ?1 AND r.entry_id > ?2 ORDER BY r.entry_id LIMIT ?3";
    records(drive, FILES, stopping, |record| {
        let mut fields = record.splitn(4, ' ');
        let (Some(entry), Some(node), Some(kind), Some(parent)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return;
        };
        let reach = match (kind, folders.get(entry), folders.get(parent)) {
            // `temp` itself is on the map, and its name is found.
            ("dir", Some(Place::Temp), Some(Place::At(..)) | None) => Reach::Name,
            ("dir", Some(place), _) | (_, _, Some(place)) => place.reach(),
            _ => Reach::Meaning,
        };
        let most = placed.entry(node.to_owned()).or_insert(reach);
        *most = reach.max(*most);
        if let Some(reach) = tagged.get(node).filter(|_| kind == "file") {
            left.files.insert(entry.to_owned(), *reach);
        }
    })?;
    left.nodes = tagged;
    for (node, reach) in placed {
        if reach < Reach::Meaning {
            let least = left.nodes.entry(node).or_insert(reach);
            *least = reach.min(*least);
        }
    }
    Ok(left)
}

/// Every `record` of `sql`, which reads at most `?3` rows of the domain `?1`
/// after the one called `?2`, in the order of their `id`. As one text a page: a
/// row of values each would be a dozen small ones.
fn records(
    drive: &Drive,
    sql: &str,
    stopping: Stopping<'_>,
    mut each: impl FnMut(&str),
) -> Result<(), Trouble> {
    let sql = format!(
        "SELECT group_concat(record, char(10)) AS page, max(id) AS last, count(*) AS n FROM ({sql})"
    );
    let mut after = String::new();
    loop {
        stopping()?;
        let asked = [json!(drive.source.database), json!(after), json!(PAGE)];
        let found = rows(&drive.source, &sql, &asked)?;
        let Some(page) = found.first() else {
            return Ok(());
        };
        text(page, "page").lines().for_each(&mut each);
        if number(page, "n").unwrap_or_default() < PAGE as i64 {
            return Ok(());
        }
        after = text(page, "last").to_owned();
    }
}

#[cfg(test)]
mod tests {
    use keeper_ports::Unit;
    use keeper_testkit::hub::Hub;

    use super::*;
    use crate::tests::rules_row;

    const CODE: &str = "version = 1\n[words]\nexclude = [\"files/code\"]\n";

    /// A change counts once the server took it, and one it refuses never did:
    /// what a moment of it took away would be read anew for hours.
    #[test]
    fn a_change_on_its_way_is_not_gone_by() {
        let hub = Hub::new();
        let replica = hub.replica("ana.1");
        replica.subscribe(Unit::of("dir", "own")).expect("a unit");
        replica.sync_now();
        assert_eq!(said(replica.as_ref()), Said::Nothing);
        replica.set_held(true);
        replica.mutate(vec![rules_row("own", CODE)]).expect("a row");
        assert_eq!(said(replica.as_ref()), Said::OnItsWay);
        replica.set_held(false);
        replica.sync_now();
        let rules = SearchDoc::parse(CODE).expect("rules");
        assert_eq!(said(replica.as_ref()), Said::Rules(rules));
    }

    #[test]
    fn no_row_says_nothing_before_the_domain_s_documents_are_here() {
        let hub = Hub::new();
        let replica = hub.replica("ana.1");
        replica.sync_now();
        assert!(matches!(said(replica.as_ref()), Said::Unsure(_)));
        replica.subscribe(Unit::of("dir", "own")).expect("a unit");
        replica.sync_now();
        assert_eq!(said(replica.as_ref()), Said::Nothing);
        replica
            .mutate(vec![rules_row("own", "version = 9")])
            .expect("a row");
        replica.sync_now();
        assert!(matches!(said(replica.as_ref()), Said::Unsure(_)));
    }
}
