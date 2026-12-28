//! What a drive leaves out of the search (D-60), as a person sees and changes
//! it: [`read`] lists the lines of its `drive/search.toml` with how many files
//! each leaves out, and [`change`] writes a line as that person.
//!
//! The index reads the same row itself and goes by it (`keeper_search`): nothing
//! here touches it, or a file. What waits for the link, and what the server
//! refused, is as for every document this device publishes
//! ([`crate::publish`]).

use std::collections::{BTreeMap, HashMap};

use keeper_paths::names::name_fold;
use keeper_ports::outside::{self, Among};
use keeper_ports::{LinkState, Replica, Source, CONFLICT};
use keeper_settings_api::connections::both_ways;
use keeper_settings_api::search::{is_temp, LeftOut, Reach, SearchDoc, SEARCH_KEY, TEMP};
use keeper_settings_api::write::DomainKind;
use keeper_settings_api::Refusal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use ts_rs::TS;

use crate::publish::{connected, held, refusal, save, NotPublished, Row, Target, TABLE};
use crate::seed::row_text;
use crate::SettingsError;

/// What one drive leaves out of the search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SearchLeftOutVm {
    pub domain: String,
    pub display_name: String,
    pub from: SearchLeftOutFrom,
    /// `temp` first, then those of the document.
    pub lines: Vec<SearchLeftOutLineVm>,
    /// The megabytes up to which a file's meaning is read.
    pub max_mb: u32,
    /// Why it cannot be changed here, in a sentence; `null` when it can.
    pub fixed: Option<String>,
    /// What became of the last change, or what is wrong with the document.
    pub said: Option<String>,
    /// A change is on its way: this answer is about to be another.
    pub saving: bool,
    /// The folder that was asked about.
    pub place: Option<SearchPlaceVm>,
}

/// Whose document the lines are of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum SearchLeftOutFrom {
    /// The drive's own.
    Drive,
    /// The general domain's, which holds where a drive has none.
    General,
    /// Nobody's: only `temp` is left out.
    Nobody,
}

/// What is left of a file for the search.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum SearchLeaves {
    Nothing,
    /// Its name alone.
    Name,
    /// Its name and its words, and no meaning.
    Words,
    All,
}

impl From<Reach> for SearchLeaves {
    fn from(reach: Reach) -> Self {
        match reach {
            Reach::Nothing => Self::Nothing,
            Reach::Name => Self::Name,
            Reach::Words => Self::Words,
            Reach::Meaning => Self::All,
        }
    }
}

impl SearchLeaves {
    /// As the document's rules have it.
    #[must_use]
    pub fn reach(self) -> Reach {
        match self {
            Self::Nothing => Reach::Nothing,
            Self::Name => Reach::Name,
            Self::Words => Reach::Words,
            Self::All => Reach::Meaning,
        }
    }
}

/// A folder, by its path in the drive, or a tag, as `tag:life/health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SearchLeftOutLineVm {
    pub line: String,
    pub leaves: SearchLeaves,
    /// The live files it stands for; `null` for a folder the drive does not
    /// have.
    pub files: Option<u32>,
}

/// One folder of the map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SearchPlaceVm {
    /// Its path in the drive, which its line is; empty for the drive itself.
    pub folder: String,
    pub leaves: SearchLeaves,
    /// The folder above it that leaves it out already, and what that leaves.
    pub above: Option<SearchLeftOutLineVm>,
    pub files: u32,
}

/// One change of a drive's document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[ts(export)]
pub enum SearchLeftOutChange {
    /// `line` leaves this from now on; `all` takes the line out.
    Line { line: String, leaves: SearchLeaves },
    /// The largest file whose meaning is read.
    MaxMb { max_mb: u32 },
}

/// The general domain's document, for a drive with none of its own.
pub type General<'a> = Option<&'a dyn Replica>;

/// A document as this device holds it.
struct Held {
    doc: SearchDoc,
    from: SearchLeftOutFrom,
    /// Why `doc` is not what the drive goes by: nothing begins with it then.
    unsure: Option<String>,
}

/// Why a list is not changed on this device yet.
const NOT_HERE: &str =
    "This drive's settings are not on this device yet. They come with its next sync.";

/// Whether a domain's directory unit, which holds its documents, was pulled:
/// before that nothing says that it has none.
#[must_use]
pub fn is_here(replica: &dyn Replica) -> bool {
    let granted = replica.granted(TABLE, "dir");
    granted.is_ok_and(|dirs| !dirs.is_empty())
}

/// Whether the drive has a document of its own, sent or still waiting: then the
/// general domain's says nothing of it. One that cannot be told has none.
#[must_use]
pub fn has_own(target: &Target<'_>) -> bool {
    let is_waiting = held(target.waiting, SEARCH_KEY).is_ok_and(|waiting| waiting.is_some());
    is_waiting || Row::read(target.source, SEARCH_KEY).is_ok_and(|row| row.text.is_some())
}

impl Held {
    /// What a person sees as the drive's: what waits to be sent, else its row,
    /// else the general domain's.
    fn of(target: &Target<'_>, general: General<'_>) -> Result<Self, SettingsError> {
        let own = match held(target.waiting, SEARCH_KEY)? {
            Some(waiting) => Some(waiting.text),
            None => Row::read(target.source, SEARCH_KEY)?.text,
        };
        let from = match own {
            Some(_) => SearchLeftOutFrom::Drive,
            None => SearchLeftOutFrom::General,
        };
        Ok(match text_of(own, general) {
            Ok(Some(text)) => {
                let read = SearchDoc::parse(&text);
                Self {
                    unsure: read.as_ref().err().map(|fault| {
                        format!(
                            "{fault} keeper follows none of it and changes none of it: what was \
                             left out before still is."
                        )
                    }),
                    doc: read.unwrap_or_default(),
                    from,
                }
            }
            missing => Self {
                doc: SearchDoc::default(),
                from: SearchLeftOutFrom::Nobody,
                unsure: missing.is_err().then(|| NOT_HERE.to_owned()),
            },
        })
    }
}

/// The document a drive goes by, of whose `own` there is the text; `Err` where
/// the general domain's is not on this device yet.
fn text_of(own: Option<String>, general: General<'_>) -> Result<Option<String>, ()> {
    match (own, general) {
        (Some(text), _) => Ok(Some(text)),
        (None, None) => Ok(None),
        (None, Some(general)) => match text_in(general, SEARCH_KEY) {
            None if !is_here(general) => Err(()),
            text => Ok(text),
        },
    }
}

/// What keeper's index of a drive's notes goes by, which holds a note by its
/// file and none of the map's tags.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteRules {
    /// The document.
    pub document: String,
    /// The files that a tag of the map leaves out, by their paths in the drive,
    /// and what it leaves of them.
    pub tagged: BTreeMap<String, SearchLeaves>,
}

/// The rules `source`'s drive goes by; `None` where its document cannot be read
/// or followed or is not settled, and what was left out before still is. The
/// index of the map reads them so itself; this is for keeper's other one, of a
/// person's notes.
#[must_use]
pub fn rules(source: &Source, general: General<'_>) -> Option<NoteRules> {
    let (doc, _) = in_force(source, general).ok()?;
    let mut tagged: BTreeMap<String, SearchLeaves> = BTreeMap::new();
    for (line, reach) in doc.lines() {
        let Some(tag) = line.tag() else { continue };
        for row in rows(source, TAGGED, &[json!(source.database), json!(tag)]).ok()? {
            let leaves = tagged
                .entry(text(&row, "path").to_owned())
                .or_insert(SearchLeaves::All);
            *leaves = leaves.reach().min(reach).into();
        }
    }
    Some(NoteRules {
        document: doc.render(),
        tagged,
    })
}

/// The document `source`'s drive goes by now and whose it is, or why that is
/// not known, to stand after a colon.
pub(crate) fn in_force(
    source: &Source,
    general: General<'_>,
) -> Result<(SearchDoc, SearchLeftOutFrom), String> {
    let unread = |_| "this device could not read it".to_owned();
    // The server may not take a change that is on its way to it.
    let writes = source.replica.row_writes(TABLE, SEARCH_KEY, None);
    let changing = !writes.map_err(|e| unread(e.into()))?.pending.is_empty();
    if changing && source.replica.state().link != LinkState::Local {
        return Err("a change of it is on its way to the server".to_owned());
    }
    let own = Row::read(source, SEARCH_KEY).map_err(unread)?.text;
    let from = match own {
        Some(_) => SearchLeftOutFrom::Drive,
        None => SearchLeftOutFrom::General,
    };
    // A row whose text does not read is no missing one.
    let row = |replica: &dyn Replica| {
        let sql = "SELECT key FROM config_values WHERE key = ?1";
        let rows = replica.query(sql, &[json!(SEARCH_KEY)]);
        rows.map_or(true, |rows| !rows.is_empty())
    };
    if own.is_none() && row(source.replica.as_ref()) {
        return Err("its document does not read here".to_owned());
    }
    match text_of(own, general) {
        Err(()) => Err("the organisation's list is not on this device yet".to_owned()),
        Ok(None) if general.is_some_and(row) => {
            Err("the organisation's document does not read here".to_owned())
        }
        Ok(None) => Ok((SearchDoc::default(), SearchLeftOutFrom::Nobody)),
        Ok(Some(text)) => match SearchDoc::parse(&text) {
            Ok(doc) => Ok((doc, from)),
            Err(_) => Err("its document cannot be followed".to_owned()),
        },
    }
}

/// The lines of `doc`, each with how many files of the drive it stands for.
#[cfg(feature = "module")]
pub(crate) fn lines(
    source: &Source,
    doc: &SearchDoc,
) -> Result<Vec<SearchLeftOutLineVm>, SettingsError> {
    let lines: Vec<_> = doc.lines().collect();
    // Every folder of the domain is read to count them.
    if lines.is_empty() {
        return Ok(Vec::new());
    }
    let drive = Drive::of(source)?;
    lines
        .into_iter()
        .map(|(line, reach)| drive.line(source, line, reach))
        .collect()
}

/// The live files whose node has the tag `?2` or one below it, by their paths
/// from their drives' roots, which are their own parents.
const TAGGED: &str = "WITH RECURSIVE above (parent, path, depth) AS ( \
       SELECT f.parent_id, f.name, 0 FROM files_entries f \
         WHERE f.domain = ?1 AND f.kind = 'file' AND f.lifecycle = 'live' AND f.id IN \
         (SELECT r.entry_id FROM kg_node_tags nt JOIN kg_tags t ON t.id = nt.tag_id \
          JOIN kg_file_refs r ON r.graph = nt.graph AND r.node_id = nt.node_id \
          WHERE nt.graph = ?1 \
          AND (t.text = ?2 OR substr(t.text, 1, length(?2) + 1) = ?2 || '/')) \
       UNION ALL \
       SELECT p.parent_id, p.name || '/' || a.path, a.depth + 1 FROM above a \
         JOIN files_entries p ON p.id = a.parent \
         WHERE p.id <> p.parent_id AND a.depth < 256) \
     SELECT a.path AS path FROM above a JOIN files_entries p ON p.id = a.parent \
     WHERE p.id = p.parent_id";

/// The text of the document `key` in the general domain's replica.
pub(crate) fn text_in(replica: &dyn Replica, key: &str) -> Option<String> {
    let sql = "SELECT key, value, value_blob FROM config_values WHERE key = ?1";
    let rows = replica.query(sql, &[json!(key)]).ok()?;
    let row = rows.iter().find(|row| text(row, "key") == key)?;
    row_text(row, |blob| replica.cached_blob(blob)).ok()
}

fn text<'a>(row: &'a Map<String, Value>, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// What `target`, which a person calls `display_name`, leaves out; with `node`,
/// the folder of the map that is its, and how it stands.
///
/// # Errors
///
/// This device's own copy does not read.
pub fn read(
    target: &Target<'_>,
    display_name: &str,
    general: General<'_>,
    node: Option<&str>,
) -> Result<SearchLeftOutVm, SettingsError> {
    let held = Held::of(target, general)?;
    let drive = Drive::of(target.source)?;
    let mut lines: Vec<SearchLeftOutLineVm> = TEMP
        .iter()
        .map(|temp| (temp, drive.under(temp)))
        // What live drives call it is shown where there is one.
        .filter(|(temp, files)| **temp == TEMP[0] || files.is_some())
        .map(|(temp, files)| SearchLeftOutLineVm {
            line: (*temp).to_owned(),
            leaves: SearchLeaves::Nothing,
            files: files.or(Some(0)),
        })
        .collect();
    for (line, reach) in held.doc.lines() {
        lines.push(drive.line(target.source, line, reach)?);
    }
    let (said, saving) = said(target)?;
    let fixed = fixed(target);
    // Said, where it is fixed for another reason.
    let said = held.unsure.clone().filter(|_| fixed.is_some()).or(said);
    let place = match node {
        Some(node) => drive.place(target.source, &held.doc, node)?,
        None => None,
    };
    Ok(SearchLeftOutVm {
        domain: target.source.database.clone(),
        display_name: display_name.to_owned(),
        from: held.from,
        lines,
        max_mb: held.doc.max_mb(),
        fixed: fixed.or(held.unsure),
        said,
        saving,
        place,
    })
}

/// Makes `change` of `target`'s document, which begins as what the drive goes by
/// now. A sentence where nothing was written.
///
/// # Errors
///
/// It could not be written on this device.
pub fn change(
    target: &Target<'_>,
    general: General<'_>,
    change: &SearchLeftOutChange,
    now_ms: i64,
) -> Result<Option<String>, SettingsError> {
    if let Some(fixed) = fixed(target) {
        return Ok(Some(fixed));
    }
    let held = Held::of(target, general)?;
    if let Some(unsure) = held.unsure {
        return Ok(Some(unsure));
    }
    let doc = held.doc;
    let next = match change {
        SearchLeftOutChange::MaxMb { max_mb } => doc
            .with_max_mb(*max_mb)
            .ok_or("Not saved. The size must be a whole number of megabytes, 1 to 1024."),
        SearchLeftOutChange::Line { line, leaves } => match LeftOut::of(line) {
            None => Err(
                "Not saved. Name a folder of the drive, as files/code, or a tag, as \
                 tag:life/health.",
            ),
            Some(line) if line.tag().is_none() && is_temp(line.text()) => {
                Err("temp is never searched, and no setting changes that.")
            }
            Some(line) => doc
                .with(line, leaves.reach())
                .ok_or("Not saved. The list is full."),
        },
    };
    let text = match next {
        Ok(next) => next.render(),
        Err(why) => return Ok(Some(why.to_owned())),
    };
    if let Some(why) = refusal(target, SEARCH_KEY, &text) {
        return Ok(Some(sentence(&why).to_owned()));
    }
    save(target, SEARCH_KEY, &text, now_ms)?;
    Ok(None)
}

/// Whether the last change made here is on its way.
#[must_use]
pub fn saving(target: &Target<'_>) -> bool {
    said(target).is_ok_and(|(_, saving)| saving)
}

/// Why nobody at this device changes `target`'s document.
fn fixed(target: &Target<'_>) -> Option<String> {
    let why = match target.kind {
        _ if target.removed => sentence(&NotPublished::DeviceRemoved),
        DomainKind::General => sentence(&NotPublished::OperatorOnly),
        DomainKind::Personal | DomainKind::Group => return None,
    };
    Some(why.to_owned())
}

/// What became of the last change made here, and whether it is on its way.
fn said(target: &Target<'_>) -> Result<(Option<String>, bool), SettingsError> {
    if held(target.waiting, SEARCH_KEY)?.is_some() {
        return Ok(match connected(target.source) {
            true => (Some("Saving…".to_owned()), true),
            false => (
                Some("Waiting. It is saved when this device is online.".to_owned()),
                false,
            ),
        });
    }
    let writes = target.source.replica.row_writes(TABLE, SEARCH_KEY, None)?;
    if !writes.pending.is_empty() {
        return Ok((Some("Saving…".to_owned()), connected(target.source)));
    }
    let Some(refused) = writes.refused.first() else {
        return Ok((None, false));
    };
    let why = match refused.rejection.code.as_str() {
        CONFLICT => NotPublished::ChangedElsewhere,
        code if code == Refusal::ConfigWriterRefused.code() => NotPublished::NotOwner,
        _ => NotPublished::Refused,
    };
    Ok((Some(sentence(&why).to_owned()), false))
}

/// Why a change was not taken, in the words of this list.
fn sentence(why: &NotPublished) -> &'static str {
    match why {
        NotPublished::NotOwner => {
            "Not saved. Only the owner of this drive can change what it leaves out."
        }
        NotPublished::OperatorOnly => {
            "Only the operator of your keeper server changes this list. It holds for every drive \
             that has none of its own."
        }
        NotPublished::DeviceRemoved => {
            "The server does not recognise this device, so nothing can be changed here."
        }
        NotPublished::NamesDrive => {
            "Not saved. The line names a drive, and shared settings may not."
        }
        NotPublished::ChangedElsewhere => {
            "Not saved. The list was changed elsewhere first. This is how it stands; make your \
             change again."
        }
        NotPublished::TooLong => "Not saved. The list is too long.",
        _ => "Not saved. The server did not accept it.",
    }
}

/// The folders read at once.
const PAGE: usize = 4096;

/// The folders of a domain's drives and how many live files each holds itself.
struct Drive {
    /// Each folder's parent and its name.
    folders: HashMap<String, (String, String)>,
    children: HashMap<String, Vec<String>>,
    files: HashMap<String, u32>,
    /// The texts from outside, each counted with the file it stands beside (D-95).
    outside: Vec<String>,
}

impl Drive {
    fn of(source: &Source) -> Result<Self, SettingsError> {
        let mut drive = Self {
            folders: HashMap::new(),
            children: HashMap::new(),
            files: HashMap::new(),
            outside: Vec::new(),
        };
        // A page at a time: the replica has one reader for everybody.
        let folders = "SELECT id, parent_id, name FROM files_entries \
             WHERE domain = ?1 AND kind = 'dir' AND lifecycle = 'live' AND id > ?2 \
             ORDER BY id LIMIT ?3";
        let mut after = String::new();
        loop {
            let asked = [json!(source.database), json!(after), json!(PAGE)];
            let page = rows(source, folders, &asked)?;
            for row in &page {
                let (id, parent) = (text(row, "id"), text(row, "parent_id"));
                if id != parent {
                    let beside = drive.children.entry(parent.to_owned()).or_default();
                    beside.push(id.to_owned());
                }
                let place = (parent.to_owned(), text(row, "name").to_owned());
                drive.folders.insert(id.to_owned(), place);
            }
            match page.last() {
                Some(last) if page.len() == PAGE => after = text(last, "id").to_owned(),
                _ => break,
            }
        }
        let asked = [json!(source.database)];
        let files = "SELECT parent_id, count(*) AS files FROM files_entries \
             WHERE domain = ?1 AND kind = 'file' AND lifecycle = 'live' GROUP BY parent_id";
        for row in rows(source, files, &asked)? {
            drive
                .files
                .insert(text(&row, "parent_id").to_owned(), number(&row, "files"));
        }
        let replica = source.replica.as_ref();
        let kept = outside::folders(replica, both_ways)?;
        for text in outside::beside(replica, &source.database, &kept, Among::All)? {
            if let Some(files) = drive.files.get_mut(&text.folder) {
                *files = files.saturating_sub(1);
            }
            drive.outside.push(text.text);
        }
        Ok(drive)
    }

    fn below(&self, folder: &str) -> &[String] {
        self.children.get(folder).map_or(&[], Vec::as_slice)
    }

    /// The live files under the folder `path`, in whichever of the domain's
    /// drives has it; `None` where none does.
    fn under(&self, path: &str) -> Option<u32> {
        let roots = self
            .folders
            .iter()
            .filter(|(id, (parent, _))| id == &parent);
        let mut at: Vec<&str> = roots.map(|(id, _)| id.as_str()).collect();
        for name in path.split('/').map(name_fold) {
            at = at
                .iter()
                .flat_map(|folder| self.below(folder))
                .filter(|id| {
                    let own = self.folders.get(*id);
                    own.is_some_and(|(_, own)| name_fold(own) == name)
                })
                .map(String::as_str)
                .collect();
        }
        (!at.is_empty()).then(|| self.count(at))
    }

    fn count<'a>(&'a self, mut at: Vec<&'a str>) -> u32 {
        let mut files = 0_u32;
        // A folder has one parent, so no more are met than there are.
        for _ in 0..self.folders.len() {
            let Some(folder) = at.pop() else { break };
            files = files.saturating_add(self.files.get(folder).copied().unwrap_or_default());
            at.extend(self.below(folder).iter().map(String::as_str));
        }
        files
    }

    fn line(
        &self,
        source: &Source,
        line: &LeftOut,
        reach: Reach,
    ) -> Result<SearchLeftOutLineVm, SettingsError> {
        let files = match line.tag() {
            None => self.under(line.text()),
            Some(tag) => {
                let sql = "SELECT count(*) AS files FROM kg_file_refs r \
                     JOIN files_entries e ON e.id = r.entry_id \
                     WHERE r.graph = ?1 AND e.kind = 'file' AND e.lifecycle = 'live' \
                     AND e.id NOT IN (SELECT value FROM json_each(?3)) AND EXISTS \
                     (SELECT 1 FROM kg_node_tags nt JOIN kg_tags t ON t.id = nt.tag_id \
                      WHERE nt.graph = r.graph AND nt.node_id = r.node_id \
                      AND (t.text = ?2 OR substr(t.text, 1, length(?2) + 1) = ?2 || '/'))";
                let outside = json!(json!(self.outside).to_string());
                let asked = [json!(source.database), json!(tag), outside];
                let found = rows(source, sql, &asked)?;
                Some(found.first().map_or(0, |row| number(row, "files")))
            }
        };
        Ok(SearchLeftOutLineVm {
            line: line.text().to_owned(),
            leaves: reach.into(),
            files,
        })
    }

    /// The folder of the drive that the map's `node` is; `None` where it is
    /// none.
    fn place(
        &self,
        source: &Source,
        doc: &SearchDoc,
        node: &str,
    ) -> Result<Option<SearchPlaceVm>, SettingsError> {
        let sql = "SELECT entry_id FROM kg_file_refs WHERE graph = ?1 AND node_id = ?2";
        let found = rows(source, sql, &[json!(source.database), json!(node)])?;
        let entries = found.iter().map(|row| text(row, "entry_id"));
        let Some(folder) = entries
            .into_iter()
            .find(|id| self.folders.contains_key(*id))
        else {
            return Ok(None);
        };
        let mut names: Vec<&str> = Vec::new();
        let mut at = folder;
        for _ in 0..self.folders.len() {
            match self.folders.get(at) {
                Some((parent, name)) if parent != at => {
                    names.push(name);
                    at = parent;
                }
                _ => break,
            }
        }
        names.reverse();
        let path = names.join("/");
        let above = match doc.above(&path) {
            Some((line, reach)) => Some(self.line(source, line, reach)?),
            None => None,
        };
        Ok(Some(SearchPlaceVm {
            leaves: doc.folder(&path).into(),
            above,
            files: self.count(vec![folder]),
            folder: path,
        }))
    }
}

/// Rows of the replica; a table it has not is one with no rows.
fn rows(
    source: &Source,
    sql: &str,
    params: &[Value],
) -> Result<Vec<Map<String, Value>>, SettingsError> {
    match source.replica.query(sql, params) {
        Err(error) if error.to_string().contains("no such table") => Ok(Vec::new()),
        rows => Ok(rows?),
    }
}

fn number(row: &Map<String, Value>, key: &str) -> u32 {
    let number = row.get(key).and_then(Value::as_u64).unwrap_or_default();
    u32::try_from(number).unwrap_or(u32::MAX)
}
