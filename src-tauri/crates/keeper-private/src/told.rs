//! Whether a value names something that is left out, and the value without it:
//! for what does not come from the replica's rows, the server's answers and what
//! an operation is asked and answers.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use keeper_graph_protocol::is_ulid;
use keeper_graph_protocol::private::{is_private, judge, Judged};
use serde_json::{json, Map, Value};
use sha2::{Digest as _, Sha256};

use crate::hidden::{EntryMeta, Hidden, Roles};
use crate::judged::Judgements;

/// Where a list goes on: an id there names nothing to a reader.
const PAGING: [&str; 5] = ["after", "before", "cursor", "next", "previous"];

/// Sentences keeper or an agent wrote, which name a file by its path in words.
const SENTENCES: [&str; 6] = [
    "detail",
    "error",
    "error_sentence",
    "note",
    "sentence",
    "summary",
];

/// Lists of words: a tag may be called as a folder is.
const WORDS: [&str; 2] = ["tag", "tags"];

/// Lists of paths, where a file in a drive's root stands by its name alone. In any other list only
/// what looks like a path is taken for one.
const PATHS: [&str; 9] = [
    "arrived",
    "conflict_copies",
    "failed",
    "kept_aside",
    "left_out",
    "local_edits",
    "rehashed",
    "released",
    "removed",
];

/// Those of them that a walk through the drive beside them fills. The others may tell of a file that has
/// left it since, for another drive, so they are judged in every drive.
const STANDING: [&str; 3] = ["arrived", "failed", "left_out"];

/// What became of the saves that waited on this device, a list of reports at the top of an answer. A
/// file of them whose row has not come here, or whose text nobody has read, is one nobody can tell of.
const SENT: &str = "flushed";
/// Why the saves could not be sent, or a round failed, at the top of an answer. Its sentence may be
/// about any file, by its name, its id or a part of its path: the code says enough.
const FAILED: [&str; 2] = ["flush_error", "round_error"];
/// How a save ends that is lost: that is said also where it cannot be said which one it was.
const LOST: [&str; 2] = ["dropped", "refused"];
/// How one is on its way: of a file nobody can tell yet nothing is said before it has come back,
/// for what is silent then would be known to be private.
const UNDER_WAY: [&str; 2] = ["queued", "sent"];

/// The longest text looked at for being a path.
const LONGEST_PATH: usize = 4096;

/// The longest text looked at for an id inside of it: a locator, a link.
const LOCATOR: usize = 512;

/// The longest id.
const LONGEST_ID: usize = 128;

/// What in `text` may be an id: `text` itself, when it is one word, and every ULID
/// in it.
pub(crate) fn ids(text: &str) -> Vec<&str> {
    if text.is_empty() || text.len() > LOCATOR || text.contains(char::is_whitespace) {
        return Vec::new();
    }
    let whole = (text.len() <= LONGEST_ID).then_some(text);
    let parts = text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| part.len() < text.len() && is_ulid(part));
    whole.into_iter().chain(parts).collect()
}

/// Every id in the reports in `answer` of what was sent ([`SENT`]): the file, and the one it is a
/// conflict copy of or was made anew for.
pub(crate) fn sent_ids(answer: &Value) -> HashSet<String> {
    let mut found = HashSet::new();
    if let Some(reports) = answer.get(SENT) {
        all_ids(reports, &mut found);
    }
    found
}

/// Every id anywhere in `value`.
pub(crate) fn all_ids(value: &Value, found: &mut HashSet<String>) {
    match value {
        Value::String(text) => found.extend(ids(text).into_iter().map(str::to_owned)),
        Value::Array(all) => all.iter().for_each(|value| all_ids(value, found)),
        Value::Object(fields) => fields.values().for_each(|value| all_ids(value, found)),
        _ => {}
    }
}

/// Whether a text of a proposal or of the server's own answer has the mark.
fn has_the_mark(text: &str) -> bool {
    let properties = text.starts_with("---\n") || text.starts_with("---\r\n");
    if properties {
        return judge(text) != Judged::Open;
    }
    text.as_bytes()
        .windows(8)
        .any(|part| part.eq_ignore_ascii_case(b"#private"))
        && judge(text) != Judged::Open
}

/// Where a value stands: under which key, and beside which drive's name.
type In<'a> = (&'a str, Option<&'a str>);

/// Looks at values with what is left out of one domain.
pub(crate) struct Sight<'a> {
    pub(crate) hidden: &'a Hidden,
    pub(crate) judged: &'a Judgements,
    /// Relations and texts of the map that belong to what is left out.
    pub(crate) also: HashSet<String>,
    /// The value was made elsewhere: whatever it names that is not known here
    /// is left out as well, and its texts are judged.
    pub(crate) from_elsewhere: bool,
}

impl Sight<'_> {
    fn is_out(&self, id: &str) -> bool {
        self.hidden.nodes.contains(id) || self.hidden.entries.contains(id) || self.also.contains(id)
    }

    /// Whether a text under `key` names something left out.
    fn text(&self, key: &str, text: &str) -> bool {
        if PAGING.contains(&key) {
            return false;
        }
        ids(text).into_iter().any(|id| self.is_out(id))
            || self.hidden.contents.contains(text)
            || (SENTENCES.contains(&key) && self.is_named_in(text))
            || (self.from_elsewhere && has_the_mark(text))
    }

    /// Whether `value`, a member of a list, is the path of what is left out or of something in
    /// it: such a list tells files by their paths alone. A pair, a path and what became of it,
    /// goes whole. A list of [`STANDING`] beside the name of a drive is of that drive.
    fn is_path_out(&self, (key, drive): In<'_>, value: &Value) -> bool {
        let is_paths = PATHS.contains(&key);
        let drive = drive.filter(|_| STANDING.contains(&key));
        let is_out = |value: &Value| {
            value.as_str().is_some_and(|text| {
                text.len() <= LONGEST_PATH
                    && (is_paths || text.contains(['/', '.']))
                    && !text.contains('\n')
                    && self.hidden.at_path(drive, text).is_some()
            })
        };
        match value {
            Value::Array(pair) => pair.iter().any(is_out),
            value => is_out(value),
        }
    }

    /// Whether a sentence names something left out: by its path, its id or its text's.
    fn is_named_in(&self, sentence: &str) -> bool {
        self.hidden.path_in(sentence)
            || sentence.split_whitespace().any(|word| {
                let word = word.trim_matches(|c: char| !c.is_ascii_alphanumeric());
                self.hidden.contents.contains(word)
                    || ids(word).into_iter().any(|id| self.is_out(id))
            })
    }

    /// Whether the fields of one object say something of what is left out,
    /// without its own lists and objects.
    fn object(&self, fields: &Map<String, Value>, inherited_holds_none: bool) -> bool {
        let of = |key: &str| fields.get(key).and_then(Value::as_str);
        for (key, value) in fields {
            match value {
                Value::String(text) if self.text(key, text) => return true,
                Value::Array(tags) if key == "tags" || key == "tag" => {
                    let mut tags = tags.iter().filter_map(Value::as_str);
                    if tags.any(is_private) {
                        return true;
                    }
                }
                _ => {}
            }
        }
        if let Some(path) = of("path") {
            if self.hidden.at_path(of("drive"), path).is_some() {
                return true;
            }
        }
        if self.from_elsewhere {
            let unheard = |key: &str| {
                of(key).is_some_and(|id| is_ulid(id) && !self.hidden.meta.known.contains(id))
            };
            let image = fields.contains_key("title") && fields.contains_key("lifecycle");
            let operation = of("entity_type") == Some("node") && unheard("entity_id");
            if unheard("node_id") || unheard("entry_id") || operation || (image && unheard("id")) {
                return true;
            }
            return self.unread_version(fields, inherited_holds_none);
        }
        false
    }

    /// The known entry's current filename when `fields` names an entry.
    fn entry_name(&self, fields: &Map<String, Value>) -> Option<&str> {
        let of = |key: &str| fields.get(key).and_then(Value::as_str);
        let entry = of("entry_id")
            .or_else(|| of("entity_id"))
            .or_else(|| of("id"))?;
        self.hidden
            .meta
            .entry_meta
            .get(entry)
            .map(|meta| meta.name.as_str())
    }

    /// Whether `fields` names a known non-taggable entry on this device.
    fn entry_holds_none(&self, fields: &Map<String, Value>) -> bool {
        let of = |key: &str| fields.get(key).and_then(Value::as_str);
        let entry = of("entry_id")
            .or_else(|| of("entity_id"))
            .or_else(|| of("id"));
        entry.is_some_and(|entry| {
            self.hidden.meta.known.contains(entry) && !self.hidden.meta.readable.contains(entry)
        })
    }

    /// Whether `content` is blocked given an optional filename, size, and
    /// whether the owning entry cannot hold a tag.
    fn content_blocked(
        &self,
        content: &str,
        name: Option<&str>,
        size: Option<u64>,
        holds_none: bool,
    ) -> bool {
        if self.hidden.contents.contains(content) {
            return true;
        }
        match name {
            Some(name) if crate::hidden::can_hold_a_tag(name) => {
                self.judged.open_for(name, content, size) != Some(true)
            }
            Some(_) => self.judged.is_all_private(content),
            None if holds_none => self.judged.is_all_private(content),
            None => self.judged.open(content) != Some(true),
        }
    }

    /// Whether the object is of a version nobody has judged, of a file that can
    /// hold a tag. A change that says what the file was called before or after
    /// it is judged by that name as well as by today's.
    fn unread_version(&self, fields: &Map<String, Value>, inherited_holds_none: bool) -> bool {
        let of = |key: &str| fields.get(key).and_then(Value::as_str);
        let name = of("name").or_else(|| self.entry_name(fields));
        let size = fields.get("size").and_then(Value::as_u64);
        let holds_none = inherited_holds_none || self.entry_holds_none(fields);
        let named = |side: &str| fields.get(side)?.get("name")?.as_str();
        [
            ("content_id", None),
            ("before_content_id", named("before_value")),
            ("after_content_id", named("after_value")),
        ]
        .into_iter()
        .filter_map(|(key, called)| Some((of(key)?, called)))
        .any(|(content, called)| {
            let blocked = |name| self.content_blocked(content, name, size, holds_none);
            blocked(name) || (called.is_some() && blocked(called))
        })
    }

    /// On a `replace` file-history op whose new `after_content_id` is open,
    /// scrub `before_revision`, `before_content_id`, and `before_value` when
    /// the overwritten prior version was private or unread, so an open file's
    /// current revision stays usable without exposing its private predecessor.
    fn scrub_replaced_before(&self, fields: &mut Map<String, Value>, holds_none: bool) {
        if !self.from_elsewhere {
            return;
        }
        let is_replace = fields.get("operation").and_then(Value::as_str) == Some("replace");
        let Some(after_cid) = fields
            .get("after_content_id")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            return;
        };
        if !is_replace {
            return;
        }
        let fallback_name = self.entry_name(fields);
        let after_name = fields
            .get("after_value")
            .and_then(|v| v.get("name"))
            .and_then(Value::as_str)
            .or(fallback_name);
        let after_size = fields
            .get("after_value")
            .and_then(|v| v.get("size"))
            .and_then(Value::as_u64);
        if self.content_blocked(&after_cid, after_name, after_size, holds_none) {
            return;
        }
        let before_name = fields
            .get("before_value")
            .and_then(|v| v.get("name"))
            .and_then(Value::as_str)
            .or(fallback_name);
        let before_size = fields
            .get("before_value")
            .and_then(|v| v.get("size"))
            .and_then(Value::as_u64);
        let before_cid_blocked = fields
            .get("before_content_id")
            .and_then(Value::as_str)
            .is_some_and(|cid| self.content_blocked(cid, before_name, before_size, holds_none));
        let before_val_blocked = fields
            .get("before_value")
            .is_some_and(|val| !val.is_null() && self.tells_in(("", None), val, holds_none));
        if before_cid_blocked || before_val_blocked {
            if fields.contains_key("before_revision") {
                fields.insert("before_revision".to_owned(), Value::Null);
            }
            if fields.contains_key("before_content_id") {
                fields.insert("before_content_id".to_owned(), Value::Null);
            }
            if fields.contains_key("before_value") {
                fields.insert("before_value".to_owned(), Value::Null);
            }
        }
    }

    /// Whether anything in `value` says something of what is left out.
    pub(crate) fn tells(&self, value: &Value) -> bool {
        self.tells_in(("", None), value, false)
    }

    fn tells_in(&self, at: In<'_>, value: &Value, inherited_holds_none: bool) -> bool {
        match value {
            Value::String(text) => self.text("", text),
            Value::Array(all) => all.iter().any(|value| {
                (!WORDS.contains(&at.0) && self.is_path_out(at, value))
                    || self.tells_in(at, value, inherited_holds_none)
            }),
            Value::Object(fields) => {
                let holds_none = inherited_holds_none || self.entry_holds_none(fields);
                let drive = fields.get("drive").and_then(Value::as_str);
                self.object(fields, holds_none)
                    || fields.iter().any(|(key, value)| match value {
                        Value::String(_) => false,
                        value => {
                            !PAGING.contains(&key.as_str())
                                && self.tells_in((key, drive), value, holds_none)
                        }
                    })
            }
            _ => false,
        }
    }

    /// `value` without the members of its lists that say something of what is
    /// left out; `None` when it is itself about that.
    pub(crate) fn without(&self, value: Value) -> Option<Value> {
        let mut fields = match value {
            Value::Object(fields) if !self.from_elsewhere => fields,
            value => return self.without_in(("", None), value, false),
        };
        let sent = fields.remove(SENT).map(|reports| self.sent(reports));
        let failed = FAILED.map(|key| (key, fields.remove(key)));
        let mut told = self.without_in(("", None), Value::Object(fields), false)?;
        if let Some(fields) = told.as_object_mut() {
            fields.extend(sent.map(|sent| (SENT.to_owned(), sent)));
            let failed = failed.into_iter().filter_map(|(key, why)| {
                let why = match why? {
                    Value::Object(why) => {
                        let said = ["ok", "code"].map(|key| Some((key, why.get(key)?.clone())));
                        json!(said.into_iter().flatten().collect::<BTreeMap<_, _>>())
                    }
                    // The jobs module says a sentence for each domain.
                    Value::Array(mut all) => {
                        all.retain(|one| one.as_str().is_some_and(|one| !self.is_named_in(one)));
                        Value::Array(all)
                    }
                    _ => return None,
                };
                Some((key.to_owned(), why))
            });
            fields.extend(failed);
        }
        Some(told)
    }

    fn without_in(&self, at: In<'_>, value: Value, inherited_holds_none: bool) -> Option<Value> {
        match value {
            Value::String(text) if self.text("", &text) => None,
            Value::Array(all) => Some(Value::Array(
                all.into_iter()
                    .filter(|value| WORDS.contains(&at.0) || !self.is_path_out(at, value))
                    .filter_map(|value| self.without_in(at, value, inherited_holds_none))
                    .collect(),
            )),
            Value::Object(mut fields) => {
                let holds_none = inherited_holds_none || self.entry_holds_none(&fields);
                self.scrub_replaced_before(&mut fields, holds_none);
                if self.object(&fields, holds_none) {
                    return None;
                }
                self.fields(fields, holds_none).map(Value::Object)
            }
            other => Some(other),
        }
    }

    /// The reports of [`SENT`] on files that are known here and open. Of one nobody can tell yet
    /// only how it went, and of a private one nothing, but that it was lost.
    fn sent(&self, reports: Value) -> Value {
        let strict = Sight {
            also: self.also.clone(),
            from_elsewhere: true,
            ..*self
        };
        let how = |report: &Value| {
            let outcome = report.get("outcome")?.as_str()?;
            let why = report.get("dropped").and_then(Value::as_str);
            let mut told = Map::new();
            told.insert("outcome".to_owned(), Value::from(outcome));
            if let Some(why) = why {
                told.insert("dropped".to_owned(), Value::from(why));
            }
            let is_said = LOST.contains(&outcome)
                || !(UNDER_WAY.contains(&outcome) || self.is_known_private(report));
            is_said.then_some(Value::Object(told))
        };
        let Value::Array(reports) = reports else {
            return Value::Array(Vec::new());
        };
        let told = reports.into_iter().filter_map(|report| {
            let how = how(&report);
            strict.without(report).or(how)
        });
        Value::Array(told.collect())
    }

    /// Whether the file a report is of is private, and not only unread or not here yet.
    fn is_known_private(&self, report: &Value) -> bool {
        let of = |key: &str| report.get(key).and_then(Value::as_str);
        of("entry_id").is_some_and(|entry| self.hidden.private.contains(entry))
            || of("content_id").is_some_and(|content| self.judged.open(content) == Some(false))
    }

    fn fields(
        &self,
        fields: Map<String, Value>,
        inherited_holds_none: bool,
    ) -> Option<Map<String, Value>> {
        let of = |key: &str| fields.get(key).and_then(Value::as_str);
        // Generated content owned by a veiled folder (whose members include
        // something private) is left out as a whole.
        if of("owner_node_id").is_some_and(|id| self.hidden.veiled.contains(id))
            && fields.get("generated_by").is_some_and(|v| !v.is_null())
        {
            return None;
        }
        let veiled = of("id")
            .or_else(|| of("node_id"))
            .is_some_and(|id| self.hidden.veiled.contains(id));
        let inspect_veiled = fields
            .get("rows")
            .and_then(|rows| rows.get("image"))
            .and_then(|image| image.get("id"))
            .and_then(Value::as_str)
            .is_some_and(|id| self.hidden.veiled.contains(id));
        let drive = of("drive").map(str::to_owned);
        let mut kept = Map::new();
        // An event is there for its operations, and says how many it has.
        let mut operations = None;
        for (key, value) in fields {
            if PAGING.contains(&key.as_str()) {
                kept.insert(key, value);
                continue;
            }
            if inspect_veiled && key == "generated" {
                kept.insert(key, Value::Null);
                continue;
            }
            if veiled {
                if matches!(key.as_str(), "description" | "summary" | "generated_title") {
                    kept.insert(key, Value::Null);
                    continue;
                }
                if key == "properties" {
                    let stripped = strip_generated_properties(value);
                    let stripped = self.without_in((&key, None), stripped, inherited_holds_none)?;
                    kept.insert(key, stripped);
                    continue;
                }
            }
            let had = value.as_array().map(Vec::len);
            let value = self.without_in((&key, drive.as_deref()), value, inherited_holds_none)?;
            if let (true, Some(had), Some(now)) = (
                key == "ops" || key == "operations",
                had,
                value.as_array().map(Vec::len),
            ) {
                if had > 0 && now == 0 {
                    return None;
                }
                operations = (now < had).then_some(now);
            }
            kept.insert(key, value);
        }
        if let (Some(count), true) = (operations, kept.contains_key("op_count")) {
            kept.insert("op_count".to_owned(), Value::from(count));
        }
        Some(kept)
    }
}

/// Reconstructed historical filename-role decisions for one file entry.
#[derive(Clone, Debug, Default)]
pub(crate) struct EntryHistory {
    /// Every `content_id` held by this entry -> union of filename roles it
    /// stood under and its maximum observed byte size.
    pub(crate) content_roles: HashMap<String, (Roles, Option<u64>)>,
    /// Every revision of this entry -> active `content_id` at that revision
    /// (covering moves and mode changes whose ops omit `content_id`).
    pub(crate) rev_content: HashMap<String, String>,
    /// The folder it lies in at the end of the history.
    pub(crate) parent: Option<String>,
    /// True if full history could not be read completely (fail closed).
    pub(crate) incomplete: bool,
}

/// Deterministic canonical JSON encoder (object keys sorted lexicographically)
/// used to fingerprint an entry's ops per event independently of feature flags.
fn write_canonical_json(value: &Value, out: &mut Vec<u8>) {
    match value {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(true) => out.extend_from_slice(b"true"),
        Value::Bool(false) => out.extend_from_slice(b"false"),
        Value::Number(num) => out.extend_from_slice(num.to_string().as_bytes()),
        Value::String(text) => {
            if let Ok(encoded) = serde_json::to_vec(text) {
                out.extend_from_slice(&encoded);
            }
        }
        Value::Array(items) => {
            out.push(b'[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(b',');
                }
                write_canonical_json(item, out);
            }
            out.push(b']');
        }
        Value::Object(map) => {
            let sorted: BTreeMap<&str, &Value> = map.iter().map(|(k, v)| (k.as_str(), v)).collect();
            out.push(b'{');
            for (idx, (key, val)) in sorted.into_iter().enumerate() {
                if idx > 0 {
                    out.push(b',');
                }
                if let Ok(encoded) = serde_json::to_vec(key) {
                    out.extend_from_slice(&encoded);
                }
                out.push(b':');
                write_canonical_json(val, out);
            }
            out.push(b'}');
        }
    }
}

/// SHA-256 fingerprint of an entry's ordered non-review ops within one event.
pub(crate) fn ops_digest(ops: &[&Map<String, Value>]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    let mut buf = Vec::new();
    hasher.update(b"[");
    for (idx, op) in ops.iter().enumerate() {
        if idx > 0 {
            hasher.update(b",");
        }
        buf.clear();
        let sorted: BTreeMap<&str, &Value> = op.iter().map(|(k, v)| (k.as_str(), v)).collect();
        buf.push(b'{');
        for (k_idx, (key, val)) in sorted.into_iter().enumerate() {
            if k_idx > 0 {
                buf.push(b',');
            }
            if let Ok(encoded) = serde_json::to_vec(key) {
                buf.extend_from_slice(&encoded);
            }
            buf.push(b':');
            write_canonical_json(val, &mut buf);
        }
        buf.push(b'}');
        hasher.update(&buf);
    }
    hasher.update(b"]");
    hasher.finalize().into()
}

/// Whether `raw` is a canonical non-negative decimal integer (`"0"` or `[1-9][0-9]*`),
/// with no fixed integer-width ceiling (matching `keeper-files-api::rules::history`).
pub(crate) fn is_canonical_decimal(raw: &str) -> bool {
    raw == "0"
        || (matches!(raw.as_bytes().first(), Some(b'1'..=b'9'))
            && raw.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether `raw` is a canonical positive decimal integer (`[1-9][0-9]*`).
pub(crate) fn is_positive_decimal(raw: &str) -> bool {
    raw != "0" && is_canonical_decimal(raw)
}

/// Numeric ordering of two canonical decimal strings.
pub(crate) fn cmp_decimal(a: &str, b: &str) -> std::cmp::Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

/// Returns `raw + 1` for a canonical non-negative decimal string.
pub(crate) fn next_decimal(raw: &str) -> String {
    let mut digits = raw.as_bytes().to_vec();
    for b in digits.iter_mut().rev() {
        if *b < b'9' {
            *b += 1;
            return digits.into_iter().map(char::from).collect();
        }
        *b = b'0';
    }
    digits.insert(0, b'1');
    digits.into_iter().map(char::from).collect()
}

/// Returns `raw - 1` for a canonical positive decimal string (`"1"` -> `"0"`).
pub(crate) fn prev_decimal(raw: &str) -> Option<String> {
    if !is_positive_decimal(raw) {
        return None;
    }
    if raw == "1" {
        return Some("0".to_owned());
    }
    let mut digits = raw.as_bytes().to_vec();
    for b in digits.iter_mut().rev() {
        if *b > b'0' {
            *b -= 1;
            break;
        }
        *b = b'9';
    }
    if digits.len() > 1 && digits[0] == b'0' {
        digits.remove(0);
    }
    Some(digits.into_iter().map(char::from).collect())
}

/// Whether `s` is a 64-character lowercase hexadecimal digest.
fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Whether `bv` and `av` form a carried cross-drive descendant `move` value pair:
/// `before_value = {"drive_key": d1}`, `after_value = {"drive_key": d2}`
/// with non-empty `drive_key` strings (decision 15). Note that `d1 == d2` can
/// legitimately occur when the same event also explicitly moves the entry back
/// onto its starting drive (`commit.rs:455-456`).
pub(crate) fn is_carried_move_values(bv: &Map<String, Value>, av: &Map<String, Value>) -> bool {
    bv.len() == 1
        && av.len() == 1
        && bv
            .get("drive_key")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
        && av
            .get("drive_key")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
}

fn carried_drive_keys_differ(bv: &Map<String, Value>, av: &Map<String, Value>) -> bool {
    bv.get("drive_key")
        .and_then(Value::as_str)
        .zip(av.get("drive_key").and_then(Value::as_str))
        .is_some_and(|(b, a)| b != a)
}

fn is_carried_move_op(op: &Map<String, Value>) -> bool {
    op.get("operation").and_then(Value::as_str) == Some("move")
        && op
            .get("before_value")
            .and_then(Value::as_object)
            .zip(op.get("after_value").and_then(Value::as_object))
            .is_some_and(|(bv, av)| is_carried_move_values(bv, av))
}

/// Closed top-level key set of `keeper-files-api::rows::Op`.
pub(crate) const OP_KEYS: [&str; 14] = [
    "id",
    "domain",
    "event_id",
    "ordinal",
    "page_key",
    "entity_type",
    "entity_id",
    "operation",
    "before_revision",
    "after_revision",
    "before_value",
    "after_value",
    "before_content_id",
    "after_content_id",
];

/// Validates required top-level metadata fields of `keeper-files-api::rows::Op`
/// (`rows.rs:148-164`): closed 14-key set, required non-empty strings for
/// `id`/`domain`/`event_id`/`page_key`, required `u32` `ordinal`, and
/// `id == "<event_id>/<ordinal>"`.
fn valid_op_envelope(map: &Map<String, Value>) -> bool {
    if !map.keys().all(|k| OP_KEYS.contains(&k.as_str())) {
        return false;
    }
    let Some(id) = map
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    let Some(event_id) = map
        .get("event_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    if map
        .get("domain")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty)
        || map
            .get("page_key")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
    {
        return false;
    }
    let Some(ordinal) = map
        .get("ordinal")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
    else {
        return false;
    };
    id == format!("{event_id}/{ordinal}")
}

/// Validates field value types inside an entry's `before_value` / `after_value`
/// against `keeper-files-api::rows::Entry` and decision 15.
fn valid_entry_value_types(obj: &Map<String, Value>) -> bool {
    for (key, val) in obj {
        let ok = match key.as_str() {
            "kind" => matches!(val.as_str(), Some("file" | "dir")),
            "drive_key" | "parent_id" | "name" | "name_fold" => {
                val.as_str().is_some_and(|s| !s.is_empty())
            }
            "content_id" | "media_type" => {
                val.is_null() || val.as_str().is_some_and(|s| !s.is_empty())
            }
            "size" => val.is_null() || val.as_u64().is_some(),
            "mtime_ms" => val.is_null() || val.as_i64().is_some(),
            "mode" => matches!(val.as_str(), Some("normal" | "executable")),
            "lifecycle" => matches!(val.as_str(), Some("live" | "deleted")),
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    true
}

/// Whether `map` matches the closed `review` operation schema:
/// - current 6-field `review_image` (`review_common.rs:14-31`), or
/// - legacy 3-field acknowledgement vector (`files.vectors.json:855-864`).
pub(crate) fn is_valid_review_op(map: &Map<String, Value>) -> bool {
    if !valid_op_envelope(map)
        || map.get("entity_type").and_then(Value::as_str) != Some("review")
        || map.get("operation").and_then(Value::as_str) != Some("create")
        || map.get("after_revision").and_then(Value::as_str) != Some("1")
        || map.get("before_revision").is_some_and(|v| !v.is_null())
        || map.get("before_value").is_some_and(|v| !v.is_null())
        || map.get("before_content_id").is_some_and(|v| !v.is_null())
        || map.get("after_content_id").is_some_and(|v| !v.is_null())
    {
        return false;
    }
    let Some(entity_id) = map
        .get("entity_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    let Some(av) = map.get("after_value").and_then(Value::as_object) else {
        return false;
    };
    let base_ok = av
        .get("target_event_id")
        .and_then(Value::as_str)
        .is_some_and(is_ulid)
        && matches!(
            av.get("kind").and_then(Value::as_str),
            Some("acknowledgement" | "reversal")
        )
        && av
            .get("reviewer_actor")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
    if !base_ok {
        return false;
    }
    match av.len() {
        // Legacy 3-field acknowledgement vector (`files.vectors.json:855-864`).
        3 => true,
        // Current 6-field `review_image` (`review_common.rs:14-31`).
        6 => {
            av.get("id").and_then(Value::as_str) == Some(entity_id)
                && av.get("revision").and_then(Value::as_str) == Some("1")
                && av
                    .get("target_delta_digest")
                    .and_then(Value::as_str)
                    .is_some_and(is_hex64)
        }
        _ => false,
    }
}

/// Closed top-level key set of `keeper-files-api::rows::Event` (`rows.rs:97-126`).
const EVENT_KEYS: [&str; 25] = [
    "id",
    "domain",
    "seq",
    "page_key",
    "descriptor",
    "request_id",
    "request_digest",
    "actor_id",
    "client_id",
    "origin_class",
    "origin_actor",
    "origin_chain",
    "context_id",
    "approval_id",
    "approval_basis",
    "proposal_id",
    "change_set_id",
    "job_id",
    "job_ordinal",
    "job_attempt_id",
    "reverses_event_id",
    "event_time_ms",
    "recorded_at_ms",
    "op_count",
    "delta_digest",
];

/// Event-writing command descriptors of the files contract (`wire.rs:12-23`,
/// `commit.rs`, `acknowledge.rs`, `decide.rs`).
const EVENT_DESCRIPTORS: [&str; 9] = [
    "files.change",
    "files.put",
    "files.move",
    "files.delete",
    "files.restore",
    "files.import",
    "files.decide",
    "files.reverse",
    "files.acknowledge",
];

/// Validated `files.history` query parameters (`keeper-files-api::history::HistoryParams`).
pub(crate) struct HistoryQuery<'a> {
    pub(crate) after: &'a str,
    pub(crate) limit: usize,
    pub(crate) entity_id: Option<&'a str>,
    pub(crate) actor_id: Option<&'a str>,
    pub(crate) origin_class: Option<&'a str>,
    pub(crate) change_set_id: Option<&'a str>,
}

impl<'a> HistoryQuery<'a> {
    pub(crate) fn parse(params: &'a Value) -> Option<Self> {
        const HISTORY_LIMIT: usize = 100;
        const PARAMS_KEYS: [&str; 4] = ["version", "after", "limit", "filter"];
        let obj = params.as_object()?;
        if !obj.keys().all(|k| PARAMS_KEYS.contains(&k.as_str())) {
            return None;
        }
        if obj.get("version").and_then(Value::as_u64) != Some(1) {
            return None;
        }
        let after = obj
            .get("after")?
            .as_str()
            .filter(|s| is_canonical_decimal(s))?;
        let limit = obj
            .get("limit")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| (1..=HISTORY_LIMIT).contains(n))?;
        let (entity_id, actor_id, origin_class, change_set_id) = match obj.get("filter") {
            None => (None, None, None, None),
            Some(Value::Object(f)) => {
                const FILTER_KEYS: [&str; 4] =
                    ["entity_id", "actor_id", "origin_class", "change_set_id"];
                if !f.keys().all(|k| FILTER_KEYS.contains(&k.as_str())) {
                    return None;
                }
                let opt = |k: &str| match f.get(k) {
                    None | Some(Value::Null) => Some(None),
                    Some(v) => v.as_str().filter(|s| !s.is_empty()).map(Some),
                };
                let entity_id = opt("entity_id")?;
                let actor_id = opt("actor_id")?;
                let origin_class = opt("origin_class")?;
                if let Some(oc) = origin_class {
                    if !matches!(oc, "human" | "agent" | "tool" | "import" | "job") {
                        return None;
                    }
                }
                let change_set_id = opt("change_set_id")?;
                if let Some(cs) = change_set_id {
                    if !is_ulid(cs) {
                        return None;
                    }
                }
                (entity_id, actor_id, origin_class, change_set_id)
            }
            Some(_) => return None,
        };
        Some(Self {
            after,
            limit,
            entity_id,
            actor_id,
            origin_class,
            change_set_id,
        })
    }
}

/// Validated `files.history` event header metadata extracted by
/// [`validate_history_event`].
pub(crate) struct ValidatedEvent<'a> {
    pub(crate) seq: &'a str,
    pub(crate) id: &'a str,
    pub(crate) domain: &'a str,
    pub(crate) page_key: &'a str,
    pub(crate) descriptor: &'a str,
    pub(crate) actor_id: &'a str,
    pub(crate) origin_class: &'a str,
    pub(crate) change_set_id: Option<&'a str>,
    pub(crate) reverses_event_id: Option<&'a str>,
    pub(crate) op_count: u32,
}

enum ValidBasis<'a> {
    Direct,
    Import,
    Approval(&'a str),
    Proposal(&'a str),
    Grant(&'a str),
    Release,
}

fn valid_approval_basis(val: &Value) -> Option<ValidBasis<'_>> {
    let obj = val.as_object()?;
    let basis = obj.get("basis")?.as_str()?;
    let req_str = |k: &str| obj.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
    match basis {
        "direct" => (obj.len() == 1).then_some(ValidBasis::Direct),
        "import" => (obj.len() == 1).then_some(ValidBasis::Import),
        "approval" => {
            if obj.len() == 2 {
                req_str("approval_id").map(ValidBasis::Approval)
            } else {
                None
            }
        }
        "proposal" => {
            const PROPOSAL_KEYS: [&str; 7] = [
                "basis",
                "proposal_id",
                "proposal_revision",
                "proposal_digest",
                "proposer_actor",
                "proposer_client",
                "proposer_context",
            ];
            let ok = obj.keys().all(|k| PROPOSAL_KEYS.contains(&k.as_str()))
                && req_str("proposal_revision").is_some()
                && req_str("proposal_digest").is_some()
                && req_str("proposer_actor").is_some()
                && req_str("proposer_client").is_some()
                && match obj.get("proposer_context") {
                    None | Some(Value::Null) => true,
                    Some(v) => v.as_str().is_some_and(|s| !s.is_empty()),
                };
            if ok {
                req_str("proposal_id").map(ValidBasis::Proposal)
            } else {
                None
            }
        }
        "grant" => {
            if obj.len() == 4
                && req_str("grant_id").is_some()
                && req_str("grant_revision").is_some()
            {
                obj.get("mode")
                    .and_then(Value::as_str)
                    .filter(|m| matches!(*m, "ask" | "propose" | "apply"))
                    .map(ValidBasis::Grant)
            } else {
                None
            }
        }
        "release" => {
            let ok = obj.len() == 4
                && req_str("release_id").is_some()
                && req_str("released_by_actor").is_some()
                && req_str("released_by_client").is_some();
            ok.then_some(ValidBasis::Release)
        }
        _ => None,
    }
}

/// Validates a `files.history` event header against the closed `rows::Event`
/// schema (`rows.rs:97-126`), `files.decide`/`files.acknowledge`/`files.reverse`
/// contract invariants (`syncular/README.md:2076-2092`), and contract `op_count`
/// bounds (`1..=128`, or `2..=129` on `files.reverse`).
pub(crate) fn validate_history_event(event: &Value) -> Option<ValidatedEvent<'_>> {
    const MAX_CHANGE_OPS: u32 = 128;
    const MAX_REVERSAL_OPS: u32 = 129;

    let ev = event.as_object()?;
    if !ev.keys().all(|k| EVENT_KEYS.contains(&k.as_str())) {
        return None;
    }
    let req_str = |k: &str| ev.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
    let opt_str = |k: &str| match ev.get(k) {
        None | Some(Value::Null) => Some(None),
        Some(v) => v.as_str().filter(|s| !s.is_empty()).map(Some),
    };

    let id = req_str("id")?;
    let domain = req_str("domain")?;
    let seq = req_str("seq").filter(|s| is_positive_decimal(s))?;
    let page_key = req_str("page_key")?;
    let descriptor = req_str("descriptor")?;
    if !EVENT_DESCRIPTORS.contains(&descriptor) {
        return None;
    }
    let request_id = req_str("request_id")?;
    if !is_ulid(request_id) {
        return None;
    }
    let request_digest = req_str("request_digest")?;
    let delta_digest = req_str("delta_digest")?;
    if !is_hex64(request_digest) || !is_hex64(delta_digest) {
        return None;
    }
    let actor_id = req_str("actor_id")?;
    let _client_id = req_str("client_id")?;
    let origin_class = req_str("origin_class")?;
    if !matches!(origin_class, "human" | "agent" | "tool" | "import" | "job") {
        return None;
    }
    let _origin_actor = opt_str("origin_actor")?;
    let has_origin_chain = ev.get("origin_chain").is_some_and(|v| !v.is_null());
    let context_id = opt_str("context_id")?;
    let approval_id = opt_str("approval_id")?;
    let basis = valid_approval_basis(ev.get("approval_basis")?)?;
    let proposal_id = opt_str("proposal_id")?;
    let change_set_id = opt_str("change_set_id")?;
    if let Some(cs) = change_set_id {
        if !is_ulid(cs) {
            return None;
        }
    }
    let job_id = opt_str("job_id")?;
    if let Some(jid) = job_id {
        if !is_ulid(jid) {
            return None;
        }
    }
    let job_ordinal = match ev.get("job_ordinal") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_i64().filter(|n| *n >= 0)?),
    };
    let job_attempt_id = opt_str("job_attempt_id")?;
    if let Some(aid) = job_attempt_id {
        if !is_ulid(aid) {
            return None;
        }
    }
    let has_any_job = job_id.is_some() || job_ordinal.is_some() || job_attempt_id.is_some();
    let has_all_job = job_id.is_some() && job_ordinal.is_some() && job_attempt_id.is_some();
    // Direct job events always carry a complete job triple (`parse.rs:84`).
    // Inherited job columns are allowed only on a person's `files.decide`
    // approval of a job's proposal (`syncular/README.md:2078`).
    if origin_class == "job" {
        if !has_all_job {
            return None;
        }
    } else if has_any_job
        && !(has_all_job
            && descriptor == "files.decide"
            && origin_class == "human"
            && matches!(basis, ValidBasis::Proposal(_)))
    {
        return None;
    }
    let origin_basis_ok = match origin_class {
        "human" => {
            context_id.is_none()
                && matches!(
                    basis,
                    ValidBasis::Direct | ValidBasis::Proposal(_) | ValidBasis::Release
                )
        }
        "import" => context_id.is_none() && matches!(basis, ValidBasis::Import),
        "agent" => match basis {
            ValidBasis::Release => context_id.is_none(),
            ValidBasis::Grant("apply") | ValidBasis::Approval(_) => context_id.is_some_and(is_ulid),
            _ => false,
        },
        "tool" | "job" => {
            context_id.is_none() && matches!(basis, ValidBasis::Grant("ask" | "apply"))
        }
        _ => false,
    };
    if !origin_basis_ok {
        return None;
    }
    match basis {
        ValidBasis::Approval(aid) => {
            if approval_id != Some(aid) || proposal_id.is_some() {
                return None;
            }
        }
        ValidBasis::Proposal(pid) => {
            if proposal_id != Some(pid) || approval_id.is_some() {
                return None;
            }
        }
        ValidBasis::Release => {
            if approval_id.is_some()
                || has_origin_chain
                || context_id.is_some()
                || proposal_id.is_some()
            {
                return None;
            }
        }
        ValidBasis::Direct | ValidBasis::Import | ValidBasis::Grant(_) => {
            if approval_id.is_some() || proposal_id.is_some() {
                return None;
            }
        }
    }
    match ev.get("event_time_ms") {
        None | Some(Value::Null) => {}
        Some(v) if v.as_i64().is_some() => {}
        Some(_) => return None,
    }
    let _recorded_at_ms = ev.get("recorded_at_ms")?.as_i64()?;

    let reverses_event_id = match opt_str("reverses_event_id")? {
        None => None,
        Some(s) if is_ulid(s) => Some(s),
        Some(_) => return None,
    };
    let is_reversal = descriptor == "files.reverse";
    if is_reversal != reverses_event_id.is_some() {
        return None;
    }
    match descriptor {
        "files.acknowledge" => {
            if origin_class != "human" || !matches!(basis, ValidBasis::Direct) {
                return None;
            }
        }
        "files.decide" => {
            if origin_class != "human" || !matches!(basis, ValidBasis::Proposal(_)) {
                return None;
            }
        }
        "files.import" => {
            if origin_class != "import" || !matches!(basis, ValidBasis::Import) {
                return None;
            }
        }
        "files.reverse" => {
            if origin_class == "import"
                || matches!(basis, ValidBasis::Import | ValidBasis::Proposal(_))
            {
                return None;
            }
        }
        _ => {
            if origin_class == "import" || matches!(basis, ValidBasis::Import) {
                return None;
            }
        }
    }
    let op_count = ev
        .get("op_count")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())?;
    let count_ok = if is_reversal {
        (2..=MAX_REVERSAL_OPS).contains(&op_count)
    } else {
        (1..=MAX_CHANGE_OPS).contains(&op_count)
    };
    if !count_ok {
        return None;
    }

    Some(ValidatedEvent {
        seq,
        id,
        domain,
        page_key,
        descriptor,
        actor_id,
        origin_class,
        change_set_id,
        reverses_event_id,
        op_count,
    })
}

/// Validates an event's `ops` slice against its validated header: closed op
/// schemas, matching `event_id`/`domain`/`page_key`, strictly ascending
/// zero-based `ordinal < op_count`, exact `ops.len() == op_count` when
/// unfiltered (`expected_entity.is_none()`), and descriptor-specific entity
/// type, review kind, reviewer identity, unique acknowledgement targets,
/// no-create reversal invariant, reversal target, and reserved trailing review
/// slot rules.
pub(crate) fn validate_event_ops<'a>(
    ev: &ValidatedEvent<'_>,
    ops: &'a [Value],
    expected_entity: Option<&str>,
) -> Option<Vec<&'a Map<String, Value>>> {
    let op_count_usize = usize::try_from(ev.op_count).ok()?;
    if ops.is_empty() {
        return None;
    }
    if expected_entity.is_none() {
        if ops.len() != op_count_usize {
            return None;
        }
    } else if ops.len() > op_count_usize {
        return None;
    }

    let mut out = Vec::with_capacity(ops.len());
    let mut prev_ordinal: Option<u32> = None;
    let mut ack_targets: HashSet<&str> = HashSet::new();
    for op in ops {
        let map = validate_history_op(op, expected_entity)?;
        if map.get("event_id").and_then(Value::as_str) != Some(ev.id)
            || map.get("domain").and_then(Value::as_str) != Some(ev.domain)
            || map.get("page_key").and_then(Value::as_str) != Some(ev.page_key)
        {
            return None;
        }
        let ord = map
            .get("ordinal")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())?;
        if prev_ordinal.is_some_and(|prev| ord <= prev) || ord >= ev.op_count {
            return None;
        }
        prev_ordinal = Some(ord);

        let entity_type = map.get("entity_type").and_then(Value::as_str)?;
        match ev.descriptor {
            "files.acknowledge" => {
                if entity_type != "review" {
                    return None;
                }
                let av = map.get("after_value").and_then(Value::as_object)?;
                let target = av.get("target_event_id").and_then(Value::as_str)?;
                if av.get("kind").and_then(Value::as_str) != Some("acknowledgement")
                    || av.get("reviewer_actor").and_then(Value::as_str) != Some(ev.actor_id)
                    || !ack_targets.insert(target)
                {
                    return None;
                }
            }
            "files.reverse" => {
                let target = ev.reverses_event_id?;
                let review_slot = ev.op_count - 1;
                if entity_type == "entry" {
                    // No inverse operation produces `create` (`commit.rs:87-120`),
                    // and slot `op_count - 1` is reserved for the trailing review op.
                    if ord >= review_slot
                        || map.get("operation").and_then(Value::as_str) == Some("create")
                    {
                        return None;
                    }
                } else if entity_type == "review" {
                    let av = map.get("after_value").and_then(Value::as_object)?;
                    if ord != review_slot
                        || av.get("kind").and_then(Value::as_str) != Some("reversal")
                        || av.get("target_event_id").and_then(Value::as_str) != Some(target)
                        || av.get("reviewer_actor").and_then(Value::as_str) != Some(ev.actor_id)
                    {
                        return None;
                    }
                } else {
                    return None;
                }
            }
            _ => {
                if entity_type != "entry" {
                    return None;
                }
            }
        }
        out.push(map);
    }
    Some(out)
}

/// Validates one `files.history` operation payload against the closed contract
/// schemas (decision 15 & `review_common`) so malformed, unexpected, or
/// stripped fields never enter a cached replay or slip through response
/// filtering (including for directory entries).
pub(crate) fn validate_history_op<'a>(
    op: &'a Value,
    expected_entity: Option<&str>,
) -> Option<&'a Map<String, Value>> {
    const CREATE_KEYS: [&str; 11] = [
        "kind",
        "drive_key",
        "parent_id",
        "name",
        "name_fold",
        "content_id",
        "size",
        "media_type",
        "mtime_ms",
        "mode",
        "lifecycle",
    ];
    const REPLACE_KEYS: [&str; 4] = ["content_id", "size", "mtime_ms", "mode"];
    const MOVE_KEYS: [&str; 5] = ["parent_id", "name", "name_fold", "media_type", "drive_key"];
    const LIFECYCLE_KEYS: [&str; 1] = ["lifecycle"];

    let map = op.as_object()?;
    if !valid_op_envelope(map) {
        return None;
    }
    let entity_type = map.get("entity_type")?.as_str()?;
    let entity_id = map.get("entity_id")?.as_str()?;
    if entity_id.is_empty() {
        return None;
    }
    if let Some(expected) = expected_entity {
        if entity_id != expected {
            return None;
        }
    }
    if entity_type == "review" {
        return is_valid_review_op(map).then_some(map);
    }
    if entity_type != "entry" {
        return None;
    }
    let operation = map.get("operation")?.as_str()?;
    if !matches!(
        operation,
        "create" | "replace" | "move" | "delete" | "restore"
    ) {
        return None;
    }
    for rev_key in ["before_revision", "after_revision"] {
        if let Some(val) = map.get(rev_key) {
            if !val.is_null() {
                let raw = val.as_str()?;
                if !is_positive_decimal(raw) {
                    return None;
                }
            }
        }
    }
    for cid_key in ["before_content_id", "after_content_id"] {
        if let Some(val) = map.get(cid_key) {
            if !val.is_null() && val.as_str().is_none_or(str::is_empty) {
                return None;
            }
        }
    }
    for val_key in ["before_value", "after_value"] {
        if let Some(val) = map.get(val_key) {
            if !val.is_null() {
                let obj = val.as_object()?;
                if !valid_entry_value_types(obj) {
                    return None;
                }
            }
        }
    }

    let rev_str = |key: &str| {
        map.get(key)
            .and_then(Value::as_str)
            .filter(|s| is_positive_decimal(s))
    };
    let keys_within = |obj: &Map<String, Value>, allowed: &[&str]| {
        obj.keys().all(|k| allowed.contains(&k.as_str()))
    };

    match operation {
        "create" => {
            if map.get("before_revision").is_some_and(|v| !v.is_null())
                || map.get("before_content_id").is_some_and(|v| !v.is_null())
                || map.get("before_value").is_some_and(|v| !v.is_null())
                || rev_str("after_revision") != Some("1")
            {
                return None;
            }
            let av = map.get("after_value").and_then(Value::as_object)?;
            // `create_after_value` (`commit.rs:462-476`) always writes all 11 keys.
            if av.len() != CREATE_KEYS.len() || !keys_within(av, &CREATE_KEYS) {
                return None;
            }
            for req in ["drive_key", "parent_id", "name", "name_fold", "mode"] {
                av.get(req).and_then(Value::as_str)?;
            }
            if av.get("lifecycle").and_then(Value::as_str) != Some("live") {
                return None;
            }
            match av.get("kind").and_then(Value::as_str)? {
                "dir" => {
                    // Decisions 9–10 & 16: a directory always has mode `normal`
                    // and null `content_id`, `size`, `media_type`, `mtime_ms`.
                    if av.get("mode").and_then(Value::as_str) != Some("normal")
                        || map.get("after_content_id").is_some_and(|v| !v.is_null())
                        || av.get("content_id").is_some_and(|v| !v.is_null())
                        || av.get("size").is_some_and(|v| !v.is_null())
                        || av.get("media_type").is_some_and(|v| !v.is_null())
                        || av.get("mtime_ms").is_some_and(|v| !v.is_null())
                    {
                        return None;
                    }
                }
                "file" => {
                    let cid = map
                        .get("after_content_id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())?;
                    if av.get("content_id").and_then(Value::as_str) != Some(cid)
                        || av.get("size").and_then(Value::as_u64).is_none()
                        || av
                            .get("media_type")
                            .and_then(Value::as_str)
                            .is_none_or(str::is_empty)
                    {
                        return None;
                    }
                }
                _ => return None,
            }
        }
        "replace" => {
            let (brev, arev) = (rev_str("before_revision")?, rev_str("after_revision")?);
            if arev != next_decimal(brev) {
                return None;
            }
            let before_cid = map
                .get("before_content_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())?;
            let after_cid = map
                .get("after_content_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())?;
            let bv = map.get("before_value").and_then(Value::as_object)?;
            let av = map.get("after_value").and_then(Value::as_object)?;
            if !keys_within(bv, &REPLACE_KEYS) || !keys_within(av, &REPLACE_KEYS) {
                return None;
            }
            if bv.get("content_id").and_then(Value::as_str) != Some(before_cid)
                || av.get("content_id").and_then(Value::as_str) != Some(after_cid)
                || bv.get("size").and_then(Value::as_u64).is_none()
                || av.get("size").and_then(Value::as_u64).is_none()
                || !bv.contains_key("mtime_ms")
                || !av.contains_key("mtime_ms")
                || bv.contains_key("mode") != av.contains_key("mode")
                || (bv.contains_key("mode") && bv.get("mode") == av.get("mode"))
            {
                return None;
            }
        }
        "move" => {
            let bv = map.get("before_value").and_then(Value::as_object)?;
            let av = map.get("after_value").and_then(Value::as_object)?;
            if !keys_within(bv, &MOVE_KEYS) || !keys_within(av, &MOVE_KEYS) {
                return None;
            }
            let carried = is_carried_move_values(bv, av);
            if carried {
                if map.get("before_revision").is_none_or(Value::is_null) {
                    if rev_str("after_revision") != Some("1") {
                        return None;
                    }
                } else {
                    let (brev, arev) = (rev_str("before_revision")?, rev_str("after_revision")?);
                    if arev != next_decimal(brev) {
                        return None;
                    }
                }
                let has_before_cid = map
                    .get("before_content_id")
                    .and_then(Value::as_str)
                    .is_some();
                let has_after_cid = map
                    .get("after_content_id")
                    .and_then(Value::as_str)
                    .is_some();
                if has_before_cid != has_after_cid {
                    return None;
                }
            } else {
                let (brev, arev) = (rev_str("before_revision")?, rev_str("after_revision")?);
                if arev != next_decimal(brev) {
                    return None;
                }
                for req in ["parent_id", "name", "name_fold"] {
                    bv.get(req).and_then(Value::as_str)?;
                    av.get(req).and_then(Value::as_str)?;
                }
                // `move_values` (`commit.rs:497-514`) emits optional `media_type`
                // and `drive_key` symmetrically and only when changed.
                // Decision 16 & `stage.rs:288-290`: dirs never hold or change
                // `media_type`; files always hold a non-empty string `media_type`.
                let is_file_move = map
                    .get("before_content_id")
                    .and_then(Value::as_str)
                    .is_some();
                if bv.contains_key("media_type") != av.contains_key("media_type") {
                    return None;
                }
                if bv.contains_key("media_type") {
                    if !is_file_move {
                        return None;
                    }
                    let bmt = bv
                        .get("media_type")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())?;
                    let amt = av
                        .get("media_type")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())?;
                    if bmt == amt {
                        return None;
                    }
                }
                if bv.contains_key("drive_key") != av.contains_key("drive_key")
                    || (bv.contains_key("drive_key") && bv.get("drive_key") == av.get("drive_key"))
                {
                    return None;
                }
                if map.get("before_content_id").and_then(Value::as_str)
                    != map.get("after_content_id").and_then(Value::as_str)
                {
                    return None;
                }
            }
        }
        "delete" | "restore" => {
            let (brev, arev) = (rev_str("before_revision")?, rev_str("after_revision")?);
            if arev != next_decimal(brev) {
                return None;
            }
            let (want_before, want_after) = if operation == "delete" {
                ("live", "deleted")
            } else {
                ("deleted", "live")
            };
            let bv = map.get("before_value").and_then(Value::as_object)?;
            let av = map.get("after_value").and_then(Value::as_object)?;
            if !keys_within(bv, &LIFECYCLE_KEYS)
                || !keys_within(av, &LIFECYCLE_KEYS)
                || bv.get("lifecycle").and_then(Value::as_str) != Some(want_before)
                || av.get("lifecycle").and_then(Value::as_str) != Some(want_after)
                || map.get("before_content_id").and_then(Value::as_str)
                    != map.get("after_content_id").and_then(Value::as_str)
            {
                return None;
            }
        }
        _ => return None,
    }
    Some(map)
}

/// Chronological replayer that builds an [`EntryHistory`] from `files.history`
/// ops without tainting unrelated revisions of the same entry, enforces
/// continuous revision/name/content/lifecycle transitions (including same-event
/// carried cross-drive moves combined with `create`/`replace`/`move`), and
/// records the exact `(seq, event_id) -> ops_digest` map so caller responses
/// from a pre-restore or divergent timeline cannot be filtered against a
/// rebuilt replay that omits them.
#[derive(Clone, Debug, Default)]
pub(crate) struct HistoryReplay {
    current_revision: Option<String>,
    current_name: Option<String>,
    current_content: Option<String>,
    current_drive_key: Option<String>,
    current_deleted: bool,
    event_digests: HashMap<(String, String), [u8; 32]>,
    history: EntryHistory,
}

/// The folder an image of an entry names.
fn parent_of(image: &Map<String, Value>) -> Option<String> {
    image.get("parent_id")?.as_str().map(str::to_owned)
}

impl HistoryReplay {
    fn record_content(
        content_roles: &mut HashMap<String, (Roles, Option<u64>)>,
        cid: &str,
        roles: Roles,
        size: Option<u64>,
    ) {
        let slot = content_roles
            .entry(cid.to_owned())
            .or_insert((Roles::NONE, None));
        slot.0.union(roles);
        if let Some(bytes) = size {
            slot.1 = Some(slot.1.map_or(bytes, |existing| existing.max(bytes)));
        }
    }

    fn apply_explicit_op(
        &mut self,
        op: &Map<String, Value>,
        event_start_rev: Option<&str>,
    ) -> Option<String> {
        if self.history.incomplete {
            return None;
        }
        let of = |key: &str| op.get(key).and_then(Value::as_str);
        let rev_of = |key: &str| of(key).filter(|s| is_positive_decimal(s));
        let val_u64 = |key: &str, field: &str| {
            op.get(key)
                .and_then(|v| v.get(field))
                .and_then(Value::as_u64)
        };
        let Some(operation) = of("operation") else {
            self.mark_incomplete();
            return None;
        };

        let expected_after = match event_start_rev {
            None => "1".to_owned(),
            Some(prev) => next_decimal(prev),
        };

        match operation {
            "create" => {
                if event_start_rev.is_some()
                    || self.current_revision.is_some()
                    || self.current_name.is_some()
                    || op.get("before_revision").is_some_and(|v| !v.is_null())
                    || rev_of("after_revision") != Some("1")
                {
                    self.mark_incomplete();
                    return None;
                }
                let Some(av) = op.get("after_value").and_then(Value::as_object) else {
                    self.mark_incomplete();
                    return None;
                };
                let Some(name) = av
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                else {
                    self.mark_incomplete();
                    return None;
                };
                let is_dir = av.get("kind").and_then(Value::as_str) == Some("dir");
                let after_cid = of("after_content_id").filter(|s| !s.is_empty());
                if is_dir {
                    if after_cid.is_some() || av.get("content_id").is_some_and(|v| !v.is_null()) {
                        self.mark_incomplete();
                        return None;
                    }
                } else {
                    let Some(cid) = after_cid else {
                        self.mark_incomplete();
                        return None;
                    };
                    if av
                        .get("content_id")
                        .is_some_and(|val_cid| val_cid.as_str() != Some(cid))
                    {
                        self.mark_incomplete();
                        return None;
                    }
                    Self::record_content(
                        &mut self.history.content_roles,
                        cid,
                        Roles::of_name(name),
                        val_u64("after_value", "size"),
                    );
                    self.history
                        .rev_content
                        .insert("1".to_owned(), cid.to_owned());
                    self.current_content = Some(cid.to_owned());
                }
                let Some(drive_key) = av
                    .get("drive_key")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                else {
                    self.mark_incomplete();
                    return None;
                };
                self.current_name = Some(name.to_owned());
                self.history.parent = parent_of(av);
                self.current_drive_key = Some(drive_key.to_owned());
                self.current_deleted = false;
                Some("1".to_owned())
            }
            "replace" => {
                let (Some(prev_rev), Some(active_name), Some(active_cid)) = (
                    event_start_rev,
                    self.current_name.as_deref(),
                    self.current_content.as_deref(),
                ) else {
                    self.mark_incomplete();
                    return None;
                };
                if self.current_deleted {
                    self.mark_incomplete();
                    return None;
                }
                let (Some(brev), Some(arev)) =
                    (rev_of("before_revision"), rev_of("after_revision"))
                else {
                    self.mark_incomplete();
                    return None;
                };
                if brev != prev_rev || arev != expected_after {
                    self.mark_incomplete();
                    return None;
                }
                let (Some(before_cid), Some(after_cid)) = (
                    of("before_content_id").filter(|s| !s.is_empty()),
                    of("after_content_id").filter(|s| !s.is_empty()),
                ) else {
                    self.mark_incomplete();
                    return None;
                };
                if before_cid != active_cid {
                    self.mark_incomplete();
                    return None;
                }
                if op
                    .get("before_value")
                    .and_then(|v| v.get("content_id"))
                    .is_some_and(|val_cid| val_cid.as_str() != Some(before_cid))
                    || op
                        .get("after_value")
                        .and_then(|v| v.get("content_id"))
                        .is_some_and(|val_cid| val_cid.as_str() != Some(after_cid))
                {
                    self.mark_incomplete();
                    return None;
                }
                let roles = Roles::of_name(active_name);
                Self::record_content(
                    &mut self.history.content_roles,
                    before_cid,
                    roles,
                    val_u64("before_value", "size"),
                );
                Self::record_content(
                    &mut self.history.content_roles,
                    after_cid,
                    roles,
                    val_u64("after_value", "size"),
                );
                self.history
                    .rev_content
                    .entry(brev.to_owned())
                    .or_insert_with(|| before_cid.to_owned());
                self.history
                    .rev_content
                    .insert(arev.to_owned(), after_cid.to_owned());
                self.current_content = Some(after_cid.to_owned());
                Some(arev.to_owned())
            }
            "move" => {
                let Some(prev_rev) = event_start_rev else {
                    self.mark_incomplete();
                    return None;
                };
                if self.current_deleted {
                    self.mark_incomplete();
                    return None;
                }
                let (Some(brev), Some(arev)) =
                    (rev_of("before_revision"), rev_of("after_revision"))
                else {
                    self.mark_incomplete();
                    return None;
                };
                if brev != prev_rev || arev != expected_after {
                    self.mark_incomplete();
                    return None;
                }
                if of("before_content_id") != self.current_content.as_deref()
                    || of("after_content_id") != self.current_content.as_deref()
                {
                    self.mark_incomplete();
                    return None;
                }
                let (Some(bv), Some(av)) = (
                    op.get("before_value").and_then(Value::as_object),
                    op.get("after_value").and_then(Value::as_object),
                ) else {
                    self.mark_incomplete();
                    return None;
                };
                let (Some(bname), Some(aname)) = (
                    bv.get("name")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty()),
                    av.get("name")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty()),
                ) else {
                    self.mark_incomplete();
                    return None;
                };
                if self.current_name.as_deref() != Some(bname) {
                    self.mark_incomplete();
                    return None;
                }
                self.current_name = Some(aname.to_owned());
                self.history.parent = parent_of(av);
                if let Some(cid) = self.current_content.as_deref() {
                    Self::record_content(
                        &mut self.history.content_roles,
                        cid,
                        Roles::of_name(aname),
                        None,
                    );
                    self.history
                        .rev_content
                        .insert(arev.to_owned(), cid.to_owned());
                }
                Some(arev.to_owned())
            }
            "delete" | "restore" => {
                let Some(prev_rev) = event_start_rev else {
                    self.mark_incomplete();
                    return None;
                };
                let is_delete = operation == "delete";
                if is_delete == self.current_deleted {
                    self.mark_incomplete();
                    return None;
                }
                let (Some(brev), Some(arev)) =
                    (rev_of("before_revision"), rev_of("after_revision"))
                else {
                    self.mark_incomplete();
                    return None;
                };
                if brev != prev_rev || arev != expected_after {
                    self.mark_incomplete();
                    return None;
                }
                if of("before_content_id") != self.current_content.as_deref()
                    || of("after_content_id") != self.current_content.as_deref()
                {
                    self.mark_incomplete();
                    return None;
                }
                if let Some(cid) = self.current_content.as_deref() {
                    self.history
                        .rev_content
                        .insert(arev.to_owned(), cid.to_owned());
                }
                self.current_deleted = is_delete;
                Some(arev.to_owned())
            }
            _ => {
                self.mark_incomplete();
                None
            }
        }
    }

    pub(crate) fn record_event(&mut self, anchor: (String, String), ops: &[&Map<String, Value>]) {
        if self.history.incomplete || ops.is_empty() {
            self.mark_incomplete();
            return;
        }
        let mut prev_ordinal: Option<u32> = None;
        let mut explicit_ops: Vec<&Map<String, Value>> = Vec::new();
        let mut carried_ops: Vec<&Map<String, Value>> = Vec::new();
        for &op in ops {
            if op.get("event_id").and_then(Value::as_str) != Some(anchor.1.as_str()) {
                self.mark_incomplete();
                return;
            }
            let Some(ord) = op
                .get("ordinal")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
            else {
                self.mark_incomplete();
                return;
            };
            if prev_ordinal.is_some_and(|prev| ord <= prev) {
                self.mark_incomplete();
                return;
            }
            prev_ordinal = Some(ord);
            if is_carried_move_op(op) {
                carried_ops.push(op);
            } else {
                explicit_ops.push(op);
            }
        }
        // At most one explicit operation per entry per event (`parse.rs:279`).
        if explicit_ops.len() > 1 {
            self.mark_incomplete();
            return;
        }

        let event_start_rev = self.current_revision.clone();
        let event_before_content = self.current_content.clone();
        let event_before_drive_key = self.current_drive_key.clone();
        let explicit_op_kind = explicit_ops
            .first()
            .and_then(|op| op.get("operation"))
            .and_then(Value::as_str);

        let next_rev = if let Some(&exp) = explicit_ops.first() {
            let Some(arev) = self.apply_explicit_op(exp, event_start_rev.as_deref()) else {
                self.mark_incomplete();
                return;
            };
            arev
        } else {
            let Some(prev_rev) = event_start_rev.as_deref() else {
                self.mark_incomplete();
                return;
            };
            next_decimal(prev_rev)
        };

        let explicit_before_drive_key = explicit_ops.first().and_then(|exp| {
            exp.get("before_value")
                .and_then(Value::as_object)
                .and_then(|bv| bv.get("drive_key"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
        let explicit_after_drive_key = explicit_ops.first().and_then(|exp| {
            exp.get("after_value")
                .and_then(Value::as_object)
                .and_then(|av| av.get("drive_key"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
        let explicit_ord = explicit_ops
            .first()
            .and_then(|exp| exp.get("ordinal"))
            .and_then(Value::as_u64);
        let explicit_same_parent = explicit_ops.first().is_some_and(|exp| {
            exp.get("before_value")
                .and_then(Value::as_object)
                .and_then(|bv| bv.get("parent_id"))
                .and_then(Value::as_str)
                .zip(
                    exp.get("after_value")
                        .and_then(Value::as_object)
                        .and_then(|av| av.get("parent_id"))
                        .and_then(Value::as_str),
                )
                .is_some_and(|(bp, ap)| bp == ap)
        });
        let carried_before = explicit_ord.map_or(0, |eo| {
            carried_ops
                .iter()
                .filter(|op| {
                    op.get("ordinal")
                        .and_then(Value::as_u64)
                        .is_some_and(|co| co < eo)
                })
                .count()
        });
        let carried_after = explicit_ord.map_or(0, |eo| {
            carried_ops
                .iter()
                .filter(|op| {
                    op.get("ordinal")
                        .and_then(Value::as_u64)
                        .is_some_and(|co| co > eo)
                })
                .count()
        });

        // A newly created entry cannot be carried before it exists (`stage.rs:295`).
        if explicit_op_kind == Some("create") && carried_before > 0 {
            self.mark_incomplete();
            return;
        }

        // Validate every carried cross-drive descendant op against the event's
        // complete `(before -> after)` transition (`commit.rs:423-460`).
        fn rev_of<'a>(op: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
            op.get(key)
                .and_then(Value::as_str)
                .filter(|s| is_positive_decimal(s))
        }
        let want_carried_before_cid = if explicit_op_kind == Some("create") {
            self.current_content.as_deref()
        } else {
            event_before_content.as_deref()
        };
        let want_carried_after_cid = self.current_content.as_deref();
        let mut carried_final_drive_key: Option<String> = None;

        for carried in &carried_ops {
            let rev_ok = match event_start_rev.as_deref() {
                None => {
                    explicit_op_kind == Some("create")
                        && carried.get("before_revision").is_none_or(Value::is_null)
                        && rev_of(carried, "after_revision") == Some("1")
                }
                Some(prev_rev) => {
                    rev_of(carried, "before_revision") == Some(prev_rev)
                        && rev_of(carried, "after_revision") == Some(next_rev.as_str())
                }
            };
            if !rev_ok {
                self.mark_incomplete();
                return;
            }
            let (Some(bv), Some(av)) = (
                carried.get("before_value").and_then(Value::as_object),
                carried.get("after_value").and_then(Value::as_object),
            ) else {
                self.mark_incomplete();
                return;
            };
            let (Some(before_dk), Some(after_dk)) = (
                bv.get("drive_key").and_then(Value::as_str),
                av.get("drive_key").and_then(Value::as_str),
            ) else {
                self.mark_incomplete();
                return;
            };
            // For pre-existing entries, every carried op reads `m.entries[id].drive_key`
            // as `before_drive_key`, and every carried op reads the same final
            // `staged.rows[id].drive_key` as `after_drive_key` (`commit.rs:432-456`).
            if event_start_rev.is_some() && event_before_drive_key.as_deref() != Some(before_dk) {
                self.mark_incomplete();
                return;
            }
            if let Some(expected_final) = &carried_final_drive_key {
                if expected_final != after_dk {
                    self.mark_incomplete();
                    return;
                }
            } else {
                carried_final_drive_key = Some(after_dk.to_owned());
            }
            if let Some(exp_dk) = &explicit_after_drive_key {
                if exp_dk != after_dk {
                    self.mark_incomplete();
                    return;
                }
            }
            // A single carried move must change `drive_key` unless either 2+ nested
            // carried moves (`double-carry`) or an explicit cross-parent `move`
            // (`carry-back`, `move-then-carry-back`) round-trips back to the starting drive.
            // A same-parent rename never changes drives on its own.
            let can_round_trip = carried_ops.len() >= 2
                || (explicit_op_kind == Some("move") && !explicit_same_parent);
            if !can_round_trip && !carried_drive_keys_differ(bv, av) {
                self.mark_incomplete();
                return;
            }
            if carried.get("before_content_id").and_then(Value::as_str) != want_carried_before_cid
                || carried.get("after_content_id").and_then(Value::as_str) != want_carried_after_cid
            {
                self.mark_incomplete();
                return;
            }
        }

        // Verify explicit `move` drive_key consistency against `event_before_drive_key`,
        // `parent_id`, and any carried ops in the same event (`stage.rs:274-303`,
        // `commit.rs:372-382`, `509-512`):
        // - Keeping the same `parent_id` with no subsequent carry cannot change `drive_key`
        //   (drive roots cannot be moved, and `new_drive_key == parent.drive_key`).
        // - If the explicit `move` ran before any carry (`carried_before == 0`), its `before`
        //   is `m.entries[id]` (`event_before_drive_key`) and its `after` is the final
        //   staged drive (`carried_final_drive_key` or `explicit_after_drive_key`).
        // - If exactly one carry ran before the explicit `move` (`carried_before == 1`),
        //   that carry moved the entry off `event_before_drive_key` (`drive_changed == true`),
        //   so the explicit `move`'s `before` drive cannot still equal `event_before_drive_key`;
        //   and if the event's final drive returned to `event_before_drive_key` (`carry-back`),
        //   the explicit `move` must record its `drive_key` transition back.
        if explicit_op_kind == Some("move") {
            if explicit_same_parent
                && carried_after == 0
                && (explicit_before_drive_key.is_some() || explicit_after_drive_key.is_some())
            {
                self.mark_incomplete();
                return;
            }
            if carried_before == 0 {
                let final_dk = carried_final_drive_key
                    .as_deref()
                    .or(explicit_after_drive_key.as_deref())
                    .or(event_before_drive_key.as_deref());
                if event_before_drive_key.as_deref() != final_dk {
                    if explicit_before_drive_key.as_deref() != event_before_drive_key.as_deref()
                        || explicit_after_drive_key.as_deref() != final_dk
                    {
                        self.mark_incomplete();
                        return;
                    }
                } else if explicit_before_drive_key.is_some() || explicit_after_drive_key.is_some()
                {
                    self.mark_incomplete();
                    return;
                }
            } else if carried_before == 1 {
                if explicit_before_drive_key.is_some()
                    && explicit_before_drive_key.as_deref() == event_before_drive_key.as_deref()
                {
                    self.mark_incomplete();
                    return;
                }
                if event_before_drive_key.as_deref() == carried_final_drive_key.as_deref()
                    && (explicit_before_drive_key.is_none()
                        || explicit_after_drive_key.as_deref()
                            != carried_final_drive_key.as_deref())
                {
                    self.mark_incomplete();
                    return;
                }
            }
        }

        if let Some(dk) = explicit_after_drive_key.or(carried_final_drive_key) {
            self.current_drive_key = Some(dk);
        }

        if explicit_ops.is_empty() {
            if let (Some(cid), Some(active_name)) = (
                self.current_content.as_deref(),
                self.current_name.as_deref(),
            ) {
                Self::record_content(
                    &mut self.history.content_roles,
                    cid,
                    Roles::of_name(active_name),
                    None,
                );
                self.history
                    .rev_content
                    .insert(next_rev.clone(), cid.to_owned());
            }
        }

        self.current_revision = Some(next_rev);
        self.event_digests.insert(anchor, ops_digest(ops));
    }

    pub(crate) fn matches_event(
        &self,
        anchor: &(String, String),
        ops: &[&Map<String, Value>],
    ) -> bool {
        self.event_digests.get(anchor) == Some(&ops_digest(ops))
    }

    pub(crate) fn mark_incomplete(&mut self) {
        self.history.incomplete = true;
    }

    pub(crate) fn is_incomplete(&self) -> bool {
        self.history.incomplete
    }

    /// Produce an [`EntryHistory`] snapshot combining replayed server history
    /// with the local replica's current `meta` (without mutating the cached
    /// server replay state).
    pub(crate) fn snapshot(&self, meta: Option<&EntryMeta>) -> EntryHistory {
        let mut out = self.history.clone();
        if let Some(meta) = meta.filter(|m| m.file) {
            if let Some(cid) = &meta.content {
                Self::record_content(
                    &mut out.content_roles,
                    cid,
                    Roles::of_name(&meta.name),
                    meta.size,
                );
            }
        }
        out
    }
}

/// Filter a `files.history` page using exact reconstructed per-entry historical
/// filename-role decisions (`histories`): drops ops referencing private or
/// unreadable contents/revisions (including move and mode-change ops whose
/// active content is private), scrubs `before_*` fields on open `replace` ops,
/// and keeps open saved-panel and pure-binary revisions accessible.
pub(crate) fn filter_files_history(
    mut row: Map<String, Value>,
    params: &Value,
    hidden: &Hidden,
    judged: &Judgements,
    also: &HashSet<String>,
    histories: &HashMap<String, Arc<EntryHistory>>,
) -> Option<Map<String, Value>> {
    let local_sight = Sight {
        hidden,
        judged,
        also: also.clone(),
        from_elsewhere: false,
    };

    let cid_blocked = |entity_id: &str, cid: &str, size: Option<u64>| -> bool {
        if hidden.contents.contains(cid) {
            return true;
        }
        if let Some(hist) = histories.get(entity_id) {
            if hist.incomplete {
                return true;
            }
            if let Some((roles, hist_size)) = hist.content_roles.get(cid) {
                if roles.is_none() {
                    return judged.is_all_private(cid);
                }
                return judged.open_for_roles(*roles, cid, size.or(*hist_size)) != Some(true);
            }
            return true;
        }
        if let Some(meta) = hidden.meta.entry_meta.get(entity_id).filter(|m| m.file) {
            let roles = Roles::of_name(&meta.name);
            if roles.is_none() {
                return judged.is_all_private(cid);
            }
            return judged.open_for_roles(roles, cid, size) != Some(true);
        }
        judged.open(cid) != Some(true)
    };

    let rev_blocked = |entity_id: &str, rev: &str| -> bool {
        histories
            .get(entity_id)
            .and_then(|hist| hist.rev_content.get(rev))
            .is_some_and(|cid| cid_blocked(entity_id, cid, None))
    };

    // A `files.history` response with missing/non-array `events`, extra page
    // keys, invalid query params, out-of-order sequences, or invalid
    // `scanned_through` cursor bounds is rejected whole so callers never
    // advance pagination on a bad cursor (`review.rs:926`).
    let Some(Value::Array(events)) = row.remove("events") else {
        return None;
    };
    let scanned_str = row
        .get("scanned_through")
        .and_then(Value::as_str)
        .filter(|s| is_canonical_decimal(s))
        .map(str::to_owned)?;
    if row.len() != 1 {
        return None;
    }
    let query = HistoryQuery::parse(params)?;
    if cmp_decimal(&scanned_str, query.after).is_lt() || events.len() > query.limit {
        return None;
    }
    let mut prev_seq = query.after;
    for item in &events {
        let seq = item
            .get("event")
            .and_then(|e| e.get("seq"))
            .and_then(Value::as_str)
            .filter(|s| is_positive_decimal(s) && cmp_decimal(s, prev_seq).is_gt())?;
        prev_seq = seq;
    }
    if cmp_decimal(&scanned_str, prev_seq).is_lt() {
        return None;
    }
    if events.len() == query.limit && (events.is_empty() || scanned_str != prev_seq) {
        return None;
    }

    let mut kept_events = Vec::with_capacity(events.len());
    for event_val in events {
        let Value::Object(mut item) = event_val else {
            continue;
        };
        if item.len() != 2 {
            continue;
        }
        let Some(ev) = item.get("event") else {
            continue;
        };
        if local_sight.tells(ev) {
            continue;
        }
        let Some(validated_ev) = validate_history_event(ev) else {
            continue;
        };
        if query.actor_id.is_some_and(|a| validated_ev.actor_id != a)
            || query
                .origin_class
                .is_some_and(|o| validated_ev.origin_class != o)
            || query
                .change_set_id
                .is_some_and(|cs| validated_ev.change_set_id != Some(cs))
        {
            continue;
        }
        let ev_id = validated_ev.id.to_owned();
        let Some(ops_slice) = item.get("ops").and_then(Value::as_array) else {
            continue;
        };
        if validate_event_ops(&validated_ev, ops_slice, query.entity_id).is_none() {
            continue;
        }
        let Some(Value::Array(ops)) = item.remove("ops") else {
            continue;
        };
        let had = ops.len();
        let mut kept_ops = Vec::with_capacity(had);
        for op_val in ops {
            let Value::Object(mut op) = op_val else {
                continue;
            };
            if op.get("entity_type").and_then(Value::as_str) == Some("review") {
                if !local_sight.tells(&Value::Object(op.clone())) {
                    kept_ops.push(Value::Object(op));
                }
                continue;
            }
            if op.get("entity_type").and_then(Value::as_str) != Some("entry") {
                continue;
            }
            let Some(entity_id) = op
                .get("entity_id")
                .and_then(Value::as_str)
                .map(str::to_owned)
            else {
                continue;
            };
            if hidden.entries.contains(&entity_id)
                || hidden.nodes.contains(&entity_id)
                || also.contains(&entity_id)
            {
                continue;
            }
            if histories.get(&entity_id).is_some_and(|h| h.incomplete) {
                continue;
            }
            let after_size = op
                .get("after_value")
                .and_then(|v| v.get("size"))
                .and_then(Value::as_u64);
            let after_cid_blocked = op
                .get("after_content_id")
                .and_then(Value::as_str)
                .is_some_and(|cid| cid_blocked(&entity_id, cid, after_size))
                || op
                    .get("after_value")
                    .and_then(|v| v.get("content_id"))
                    .and_then(Value::as_str)
                    .is_some_and(|cid| cid_blocked(&entity_id, cid, after_size));
            let after_rev_blocked = op
                .get("after_revision")
                .and_then(Value::as_str)
                .is_some_and(|rev| rev_blocked(&entity_id, rev));
            let after_val_blocked = op
                .get("after_value")
                .is_some_and(|v| !v.is_null() && local_sight.tells(v));
            if after_cid_blocked || after_rev_blocked || after_val_blocked {
                continue;
            }
            let before_size = op
                .get("before_value")
                .and_then(|v| v.get("size"))
                .and_then(Value::as_u64);
            let before_cid_blocked = op
                .get("before_content_id")
                .and_then(Value::as_str)
                .is_some_and(|cid| cid_blocked(&entity_id, cid, before_size))
                || op
                    .get("before_value")
                    .and_then(|v| v.get("content_id"))
                    .and_then(Value::as_str)
                    .is_some_and(|cid| cid_blocked(&entity_id, cid, before_size));
            let before_rev_blocked = op
                .get("before_revision")
                .and_then(Value::as_str)
                .is_some_and(|rev| rev_blocked(&entity_id, rev));
            let before_val_blocked = op
                .get("before_value")
                .is_some_and(|v| !v.is_null() && local_sight.tells(v));
            if before_cid_blocked || before_rev_blocked || before_val_blocked {
                if op.get("operation").and_then(Value::as_str) == Some("replace") {
                    for key in ["before_revision", "before_content_id", "before_value"] {
                        if op.contains_key(key) {
                            op.insert(key.to_owned(), Value::Null);
                        }
                    }
                } else {
                    continue;
                }
            }
            if local_sight.tells(&Value::Object(op.clone())) {
                continue;
            }
            kept_ops.push(Value::Object(op));
        }
        if kept_ops.is_empty() {
            continue;
        }
        if kept_ops.len() < had {
            for (idx, op_val) in kept_ops.iter_mut().enumerate() {
                if let Some(op_map) = op_val.as_object_mut() {
                    op_map.insert("ordinal".to_owned(), Value::from(idx));
                    op_map.insert("id".to_owned(), Value::String(format!("{ev_id}/{idx}")));
                }
            }
            if let Some(Value::Object(ev)) = item.get_mut("event") {
                if ev.contains_key("op_count") {
                    ev.insert("op_count".to_owned(), Value::from(kept_ops.len()));
                }
            }
        }
        item.insert("ops".to_owned(), Value::Array(kept_ops));
        kept_events.push(Value::Object(item));
    }
    row.insert("events".to_owned(), Value::Array(kept_events));
    Some(row)
}

/// Filter a `context.evidence_snapshot` row consistently so private nodes,
/// contained children, linked files, dangling edges, and citing memories are
/// removed together while open items remain valid for `evidence::assemble`.
pub(crate) fn filter_evidence_snapshot(
    mut row: Map<String, Value>,
    hidden: &Hidden,
    judged: &Judgements,
    also: &HashSet<String>,
) -> Option<Map<String, Value>> {
    let is_out =
        |id: &str| hidden.nodes.contains(id) || hidden.entries.contains(id) || also.contains(id);

    let mut priv_nodes: HashSet<String> = HashSet::new();
    let mut priv_entries: HashSet<String> = HashSet::new();
    let mut collections: HashSet<String> = HashSet::new();

    if let Some(nodes) = row
        .get("graph")
        .and_then(|g| g.get("nodes"))
        .and_then(Value::as_array)
    {
        for node in nodes {
            let Some(fields) = node.as_object() else {
                continue;
            };
            let Some(id) = fields.get("id").and_then(Value::as_str) else {
                continue;
            };
            if fields.get("kind").and_then(Value::as_str) == Some("Collection") {
                collections.insert(id.to_owned());
            }
            let tagged_private = fields
                .get("tags")
                .and_then(Value::as_array)
                .is_some_and(|tags| tags.iter().filter_map(Value::as_str).any(is_private));
            let words_private = ["title", "description"]
                .into_iter()
                .filter_map(|k| fields.get(k).and_then(Value::as_str))
                .any(|text| judge(text) == Judged::Private);
            if is_out(id) || tagged_private || words_private {
                priv_nodes.insert(id.to_owned());
            }
        }
    }

    if let Some(files) = row.get("files").and_then(Value::as_array) {
        for file in files {
            let Some(fields) = file.as_object() else {
                continue;
            };
            let Some(entry_id) = fields.get("entry_id").and_then(Value::as_str) else {
                continue;
            };
            let node_id = fields.get("node_id").and_then(Value::as_str);
            let excerpt_open = fields
                .get("source")
                .and_then(|s| s.get("excerpt"))
                .and_then(Value::as_str)
                .is_some_and(|text| judge(text) == Judged::Open);
            let content_private = ["source", "manifest"]
                .into_iter()
                .filter_map(|k| fields.get(k)?.get("content_id")?.as_str())
                .any(|cid| hidden.contents.contains(cid) || judged.open(cid) == Some(false));
            let file_private = is_out(entry_id)
                || node_id.is_some_and(|nid| is_out(nid) || priv_nodes.contains(nid))
                || !excerpt_open
                || content_private;
            if file_private {
                priv_entries.insert(entry_id.to_owned());
                if let Some(nid) = node_id {
                    priv_nodes.insert(nid.to_owned());
                }
            }
        }
    }

    // Propagate containment across Collection `contains` edges inside the snapshot.
    if let Some(edges) = row
        .get("graph")
        .and_then(|g| g.get("edges"))
        .and_then(Value::as_array)
    {
        loop {
            let before = priv_nodes.len();
            for edge in edges {
                let Some(fields) = edge.as_object() else {
                    continue;
                };
                if fields.get("type").and_then(Value::as_str) != Some("contains") {
                    continue;
                }
                let (Some(from_id), Some(to_id)) = (
                    fields.get("from_id").and_then(Value::as_str),
                    fields.get("to_id").and_then(Value::as_str),
                ) else {
                    continue;
                };
                if collections.contains(from_id) && priv_nodes.contains(from_id) {
                    priv_nodes.insert(to_id.to_owned());
                }
            }
            if priv_nodes.len() == before {
                break;
            }
        }
    }

    // Drop any file whose linked node was marked private (including via containment).
    if let Some(files) = row.get("files").and_then(Value::as_array) {
        for file in files {
            let Some(fields) = file.as_object() else {
                continue;
            };
            let Some(entry_id) = fields.get("entry_id").and_then(Value::as_str) else {
                continue;
            };
            if fields
                .get("node_id")
                .and_then(Value::as_str)
                .is_some_and(|nid| priv_nodes.contains(nid))
            {
                priv_entries.insert(entry_id.to_owned());
            }
        }
    }

    let mut kept_nodes: HashSet<String> = HashSet::new();
    if let Some(graph) = row.get_mut("graph").and_then(Value::as_object_mut) {
        if let Some(nodes) = graph.get_mut("nodes").and_then(Value::as_array_mut) {
            nodes.retain_mut(|node| {
                let Some(fields) = node.as_object_mut() else {
                    return false;
                };
                let Some(id) = fields.get("id").and_then(Value::as_str).map(str::to_owned) else {
                    return false;
                };
                if priv_nodes.contains(&id) {
                    return false;
                }
                if hidden.veiled.contains(&id) {
                    fields.insert("description".to_owned(), Value::Null);
                }
                kept_nodes.insert(id);
                true
            });
        }
        if let Some(edges) = graph.get_mut("edges").and_then(Value::as_array_mut) {
            edges.retain(|edge| {
                let Some(fields) = edge.as_object() else {
                    return false;
                };
                let edge_id = fields.get("id").and_then(Value::as_str);
                let (Some(from_id), Some(to_id)) = (
                    fields.get("from_id").and_then(Value::as_str),
                    fields.get("to_id").and_then(Value::as_str),
                ) else {
                    return false;
                };
                !edge_id.is_some_and(is_out)
                    && kept_nodes.contains(from_id)
                    && kept_nodes.contains(to_id)
            });
        }
        if let Some(vocab) = graph.get_mut("vocabulary").and_then(Value::as_array_mut) {
            vocab.retain(|def| {
                def.get("id")
                    .and_then(Value::as_str)
                    .is_none_or(|id| !is_out(id))
            });
        }
    }

    let mut kept_entries: HashSet<String> = HashSet::new();
    if let Some(files) = row.get_mut("files").and_then(Value::as_array_mut) {
        files.retain(|file| {
            let Some(fields) = file.as_object() else {
                return false;
            };
            let Some(entry_id) = fields.get("entry_id").and_then(Value::as_str) else {
                return false;
            };
            if priv_entries.contains(entry_id) {
                return false;
            }
            if fields
                .get("node_id")
                .and_then(Value::as_str)
                .is_some_and(|nid| !kept_nodes.contains(nid))
            {
                return false;
            }
            kept_entries.insert(entry_id.to_owned());
            true
        });
    }

    let memories_empty =
        if let Some(memories) = row.get_mut("memories").and_then(Value::as_array_mut) {
            memories.retain(|memory| {
                let Some(citation) = memory.get("citation").and_then(Value::as_object) else {
                    return false;
                };
                let Some(entry_id) = citation.get("entry_id").and_then(Value::as_str) else {
                    return false;
                };
                if !kept_entries.contains(entry_id) {
                    return false;
                }
                if citation
                    .get("content_id")
                    .and_then(Value::as_str)
                    .is_some_and(|cid| hidden.contents.contains(cid))
                {
                    return false;
                }
                true
            });
            memories.is_empty()
        } else {
            false
        };
    // `Snapshot.memories` uses `skip_serializing_if = "Vec::is_empty"`, and
    // `evidence::assemble` requires round-trip equality with the raw row.
    if memories_empty {
        row.remove("memories");
    }

    Some(row)
}

/// Remove model-generated folder summary/title keys from a veiled node's
/// `properties` (whether already parsed as an object or still a JSON string).
fn strip_generated_properties(value: Value) -> Value {
    match value {
        Value::Object(mut map) => {
            map.remove("okf:summary");
            map.remove("okf:generated_title");
            Value::Object(map)
        }
        Value::String(raw) => match serde_json::from_str::<Value>(&raw) {
            Ok(Value::Object(mut map)) => {
                map.remove("okf:summary");
                map.remove("okf:generated_title");
                serde_json::to_string(&Value::Object(map)).map_or(Value::String(raw), Value::String)
            }
            _ => Value::String(raw),
        },
        other => other,
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use serde_json::json;

    use super::*;

    const LEFT: &str = "01J0000000000000000000000A";
    const OPEN: &str = "01J0000000000000000000000B";
    const NEW: &str = "01J0000000000000000000000C";

    fn look(from_elsewhere: bool, check: impl FnOnce(&Sight<'_>)) {
        let hidden = Hidden {
            nodes: HashSet::from([LEFT.to_owned()]),
            meta: std::sync::Arc::new(crate::rows::RowsMeta {
                known: HashSet::from([LEFT.to_owned(), OPEN.to_owned()]),
                ..crate::rows::RowsMeta::default()
            }),
            ..Hidden::default()
        };
        check(&Sight {
            hidden: &hidden,
            judged: &Judgements::at(None),
            also: HashSet::new(),
            from_elsewhere,
        });
    }

    #[test]
    fn an_id_is_found_in_a_link_and_not_in_a_sentence() {
        assert_eq!(ids(LEFT), [LEFT]);
        let has = |text: &str| ids(text).contains(&LEFT);
        assert!(has(&format!("keeper://d/mine/node/{LEFT}")));
        assert!(has(&format!("files:mine/{LEFT}")));
        assert!(!has(&format!("see {LEFT}")) && !has(&format!("X{LEFT}")));
    }

    #[test]
    fn a_list_loses_what_names_it_and_an_answer_about_it_is_none() {
        look(false, |sight| {
            let page = json!({"rows": [{"id": LEFT, "title": "a"}, {"id": OPEN}], "next": LEFT});
            assert_eq!(
                sight.without(page),
                Some(json!({"rows": [{"id": OPEN}], "next": LEFT}))
            );
            assert_eq!(sight.without(json!({"node": {"id": LEFT}})), None);
            assert_eq!(
                sight.without(json!([{"tags": ["work", "Private/a"]}, {"tags": ["work"]}])),
                Some(json!([{"tags": ["work"]}]))
            );
            assert_eq!(sight.without(json!({"id": NEW})), Some(json!({"id": NEW})));
        });
    }

    #[test]
    fn an_event_keeps_the_operations_that_are_shown_and_counts_them() {
        look(true, |sight| {
            let event = |ids: &[&str]| {
                let ops: Vec<Value> = ids
                    .iter()
                    .map(|id| json!({"entity_type": "node", "entity_id": id}))
                    .collect();
                json!({"op_count": ops.len(), "ops": ops})
            };
            assert_eq!(
                sight.without(json!([event(&[LEFT]), event(&[LEFT, OPEN]), event(&[NEW])])),
                Some(json!([event(&[OPEN])]))
            );
        });
    }

    #[test]
    fn a_sentence_that_names_a_place_is_as_private_as_the_place() {
        let hidden = Hidden {
            paths: [(
                "notes".to_owned(),
                [
                    ("folder/plan.md".to_owned(), LEFT.to_owned()),
                    ("folder".to_owned(), NEW.to_owned()),
                ]
                .into(),
            )]
            .into(),
            ..Hidden::default()
        };
        let sight = Sight {
            hidden: &hidden,
            judged: &Judgements::at(None),
            also: HashSet::new(),
            from_elsewhere: false,
        };
        let approvals = json!({"approvals": [
            {"id": "1", "summary": "Write Folder/plan.md in notes"},
            {"id": "2", "summary": "Write other/plan.md in notes"},
            {"id": "3", "scope": {"drive": "Notes", "path": "folder/new.md"}},
            {"id": "4", "scope": {"drive": "Notes", "path": "other/new.md"}},
        ]});
        let told = sight.without(approvals).expect("the list itself");
        let kept: Vec<&str> = told["approvals"]
            .as_array()
            .expect("a list")
            .iter()
            .filter_map(|one| one["id"].as_str())
            .collect();
        assert_eq!(kept, ["2", "4"]);
    }

    #[test]
    fn what_comes_from_elsewhere_is_judged_and_known_here() {
        look(true, |sight| {
            assert!(sight.tells(&json!({"node_id": NEW})));
            assert!(sight.tells(&json!({"description": "Words. #private"})));
            assert!(sight.tells(&json!({"text": "---\ntags: [a\n"})));
            assert!(!sight.tells(&json!({"description": "Words. #privateer"})));
            assert!(!sight.tells(&json!({"node_id": OPEN})));
        });
    }

    #[test]
    fn a_veiled_folder_loses_its_generated_description_and_properties() {
        let hidden = Hidden {
            veiled: HashSet::from([OPEN.to_owned()]),
            meta: std::sync::Arc::new(crate::rows::RowsMeta {
                known: HashSet::from([OPEN.to_owned()]),
                ..crate::rows::RowsMeta::default()
            }),
            ..Hidden::default()
        };
        let sight = Sight {
            hidden: &hidden,
            judged: &Judgements::at(None),
            also: HashSet::new(),
            from_elsewhere: false,
        };
        let inspect = json!({
            "rows": {
                "image": {
                    "id": OPEN,
                    "title": "Folder",
                    "description": "Derived from private descendant",
                    "properties": {
                        "okf:summary": "Secret summary",
                        "okf:generated_title": "Secret title",
                        "okf:directory": "files:mine/01J0000000000000000000000D"
                    }
                },
                "tags": []
            }
        });
        let filtered = sight.without(inspect).expect("veiled node stays");
        assert_eq!(filtered["rows"]["image"]["description"], Value::Null);
        assert_eq!(filtered["rows"]["image"]["title"], "Folder");
        assert!(filtered["rows"]["image"]["properties"]
            .get("okf:summary")
            .is_none());
        assert!(filtered["rows"]["image"]["properties"]
            .get("okf:generated_title")
            .is_none());
        assert_eq!(
            filtered["rows"]["image"]["properties"]["okf:directory"],
            "files:mine/01J0000000000000000000000D"
        );
        // Generated content row owned by a veiled folder is omitted.
        let content = json!({
            "rows": [
                {"id": "c1", "owner_node_id": OPEN, "generated_by": "model", "body": "secret"},
                {"id": "c2", "owner_node_id": OPEN, "generated_by": null, "body": "authored"}
            ]
        });
        let filtered_content = sight.without(content).expect("list stays");
        assert_eq!(filtered_content["rows"].as_array().expect("rows").len(), 1);
        assert_eq!(filtered_content["rows"][0]["id"], "c2");
    }
}
