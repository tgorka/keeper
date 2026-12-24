use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{
    decimal, digest, graph,
    memory::{Approved, Memory},
    rank, result,
    rules::{self, Places, Rule, Stand},
    Encoder, Snapshot, Window, DENIED, MAX_DOCUMENT,
};

const READ_PAGE: usize = 32 * 1024;

// Field order is part of the handle contract with keeper-files-api.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Citation {
    pub(super) entry_id: String,
    revision: String,
    content_id: String,
    byte_start: usize,
    byte_end: usize,
    #[serde(skip)]
    ordinal: usize,
}

pub(super) struct Document {
    pub entry: String,
    pub node: Option<String>,
    pub title: String,
    pub text: String,
    revision: String,
    content_id: String,
}

pub(super) const FILES: &str = "SELECT entry_id,node_id,title,text,revision,content_id FROM files";

impl Document {
    pub fn checked(r: &Row<'_>) -> Result<Self> {
        let doc = Self {
            entry: r.get(0)?,
            node: r.get(1)?,
            title: r.get(2)?,
            text: r.get(3)?,
            revision: r.get(4)?,
            content_id: r.get(5)?,
        };
        ensure!(
            (1..=128).contains(&doc.entry.len())
                && doc
                    .entry
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._:-".contains(&c))
                && (1..=4096).contains(&doc.title.len())
                && doc.text.len() <= MAX_DOCUMENT
                && decimal(&doc.revision)
                && doc.content_id == format!("sha256:{}", digest(&doc.text)),
            DENIED
        );
        Ok(doc)
    }

    pub(super) fn load(db: &Connection, entry: &str) -> Result<Self> {
        let mut stmt = db.prepare(&format!("{FILES} WHERE entry_id=?"))?;
        let mut rows = stmt.query([entry])?;
        let doc = Self::checked(rows.next()?.context(DENIED)?)?;
        ensure!(doc.entry == entry, DENIED);
        Ok(doc)
    }

    pub(super) fn check_pin(&self, c: &Citation) -> Result<()> {
        ensure!(
            c.entry_id == self.entry
                && c.revision.len() <= 64
                && c.revision == self.revision
                && c.content_id == self.content_id
                && c.byte_start < c.byte_end
                && self.text.get(c.byte_start..c.byte_end).is_some(),
            DENIED
        );
        Ok(())
    }

    fn stands(&self, places: &dyn Places) -> Stand {
        Stand {
            node: self.node.clone(),
            folder: places.folder(&self.entry),
        }
    }

    fn citation(&self, ordinal: usize, byte_start: usize, byte_end: usize) -> Citation {
        Citation {
            entry_id: self.entry.clone(),
            revision: self.revision.clone(),
            content_id: self.content_id.clone(),
            byte_start,
            byte_end,
            ordinal,
        }
    }
}

pub(super) fn read(
    (db, places): (&Connection, &dyn Places),
    snapshot: &Snapshot,
    args: &Value,
) -> Result<Value> {
    let doc = Document::load(db, args["entry_id"].as_str().context(DENIED)?)?;
    let start = args["byte_start"].as_u64().unwrap_or(0) as usize;
    ensure!(start == 0 || start < doc.text.len(), DENIED);
    // The rules take their room from the page: what they leave out of the text
    // is on the next one.
    let rules = rules::above((db, places), &[doc.stands(places)])?
        .map(|found| rules::within(found, READ_PAGE / 2))
        .transpose()?;
    let page = READ_PAGE - rules::cost(rules.as_deref().unwrap_or_default())?;
    let mut end = (start + page).min(doc.text.len());
    while !doc.text.is_char_boundary(end) {
        end -= 1;
    }
    let excerpt = doc.text.get(start..end).context(DENIED)?;
    let mut citation = json!(doc.citation(0, start, end));
    citation["domain"] = json!(snapshot.domain);
    let mut row = json!({"excerpt":excerpt,"citation":citation});
    if let Some(rules) = rules {
        row["rules"] = json!(rules);
    }
    result(row, end < doc.text.len())
}

#[derive(Serialize)]
struct Item {
    citation: Citation,
    handle: String,
    title: String,
    reasons: Vec<&'static str>,
    excerpt: Option<String>,
    #[serde(skip)]
    stands: Stand,
}

const RULES_OMITTED: &str = "rules_budget";

#[derive(Serialize)]
pub(super) struct Packet<'a> {
    domain: &'a str,
    revision: &'a str,
    graph_revision: &'a str,
    profile: &'a str,
    budget: usize,
    complete: bool,
    omissions: Vec<&'static str>,
    items: Vec<Item>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    memories: Vec<Memory>,
    /// `None` where the server knows no rules, or none was looked for.
    #[serde(skip_serializing_if = "Option::is_none")]
    rules: Option<Vec<Rule>>,
    exact: Option<Value>,
}

impl<'a> Packet<'a> {
    fn new(snapshot: &'a Snapshot, window: &'a Window, args: &Value) -> Self {
        Self {
            domain: &snapshot.domain,
            revision: &window.revision,
            graph_revision: &window.graph_revision,
            profile: &snapshot.profile,
            budget: args["budget"].as_u64().unwrap_or(8192) as usize,
            complete: true,
            omissions: Vec::new(),
            items: Vec::new(),
            memories: Vec::new(),
            rules: None,
            exact: None,
        }
    }

    pub fn omit(&mut self, reason: &'static str) {
        if !self.omissions.contains(&reason) {
            self.omissions.push(reason);
        }
        self.complete = false;
    }

    fn item(
        &mut self,
        (db, places): (&Connection, &dyn Places),
        entry: &str,
        ordinal: usize,
        reasons: Vec<&'static str>,
        detail: bool,
    ) -> Result<Item> {
        let doc = Document::load(db, entry)?;
        // The replicator already validated the binding. Never infer a new range
        // by splitting a large source again. Title and graph hits use the first.
        let ordinal = ordinal.max(1);
        let range: Option<(usize, usize)> = db
            .query_row(
                "SELECT byte_start,byte_end FROM bindings WHERE entry_id=? AND ordinal=?",
                params![entry, ordinal as i64],
                |r| Ok((r.get::<_, u32>(0)? as usize, r.get::<_, u32>(1)? as usize)),
            )
            .optional()?;
        let (start, end) = match range {
            Some((start, end)) if start < end => (start, end),
            None if ordinal == 1 && doc.text.trim().is_empty() => (0, 0),
            _ => anyhow::bail!(DENIED),
        };
        let text = doc.text.get(start..end).context(DENIED)?;
        let citation = doc.citation(ordinal, start, end);
        let handle = digest(serde_json::to_vec(&(self.revision, &citation))?);
        // An excerpt larger than half the budget cannot fit twice. Avoid
        // copying it and skip lower-ranked excerpts, just as fit would.
        if detail && text.len() > self.budget / 2 {
            self.omit("excerpt_budget");
        }
        let excerpt =
            (detail && !self.omissions.contains(&"excerpt_budget")).then(|| text.to_owned());
        Ok(Item {
            citation,
            handle,
            stands: doc.stands(places),
            title: doc.title,
            reasons,
            excerpt,
        })
    }

    /// The answer as it stands, when it is within the budget.
    fn within(&self, more: bool) -> Result<Option<Value>> {
        // Both wire representations count, including string escaping and
        // the completion discriminator added by an MCP transport.
        let mut answer = result(serde_json::to_value(self)?, more)?;
        answer["resultType"] = json!("complete");
        if serde_json::to_vec(&answer)?.len() > self.budget {
            return Ok(None);
        }
        answer.as_object_mut().context(DENIED)?.remove("resultType");
        Ok(Some(answer))
    }

    /// [`Packet::fit`], and then the rules of what the items give a text of. Their
    /// names have to be there: an excerpt may give way to them, a source does not.
    /// Their texts have the room that is left, the nearest place's first.
    fn fit_with_rules(&mut self, at: (&Connection, &dyn Places), more: bool) -> Result<Value> {
        let (answer, more) = self.fit(more)?;
        let stands: Vec<_> = self.items.iter().map(|item| item.stands.clone()).collect();
        let Some(mut rules) = rules::above(at, &stands)? else {
            return Ok(answer);
        };
        let mut texts = rules::named(&mut rules);
        if !rules.is_empty() {
            self.omit(RULES_OMITTED);
        }
        self.rules = Some(rules);
        let (mut answer, more) = self.fit(more)?;
        let gone = texts.len() - self.rules().len();
        let mut whole = gone == 0;
        for (at, text) in texts.drain(gone..).enumerate().rev() {
            self.rules()[at].text = text;
            if let Some(fuller) = self.within(more)? {
                answer = fuller;
            } else {
                self.rules()[at].text = None;
                whole = false;
            }
        }
        if whole {
            self.omissions.retain(|omitted| *omitted != RULES_OMITTED);
            self.complete = self.omissions.is_empty();
            answer = self.within(more)?.context(DENIED)?;
        }
        Ok(answer)
    }

    fn rules(&mut self) -> &mut [Rule] {
        self.rules.as_deref_mut().unwrap_or_default()
    }

    fn fit(&mut self, mut more: bool) -> Result<(Value, bool)> {
        loop {
            if let Some(answer) = self.within(more)? {
                return Ok((answer, more));
            }
            if let Some(exact) = &mut self.exact {
                ensure!(exact["edge_ids"].get(0).is_some(), DENIED);
                exact["edge_ids"] = json!([]);
                exact["neighbour_ids"] = json!([]);
                self.omit("graph_id_budget");
            } else if let Some(item) = self
                .items
                .iter_mut()
                .rev()
                .find(|item| item.excerpt.is_some())
            {
                item.excerpt = None;
                self.omit("excerpt_budget");
            } else if self.memories.pop().is_some() {
                self.omit("memory_budget");
            } else if let Some(rules) = self.rules.as_mut().filter(|rules| !rules.is_empty()) {
                rules.remove(0);
            } else {
                self.items.pop().context(DENIED)?;
                self.omit("source_budget");
                more = !self.items.is_empty();
            }
        }
    }
}

pub(super) fn discover(
    at @ (db, _): (&Connection, &dyn Places),
    snapshot: &Snapshot,
    window: &mut Window,
    name: &str,
    args: &Value,
    encode: &mut Encoder<'_>,
) -> Result<Value> {
    let mut packet = Packet::new(snapshot, window, args);
    let mut approved = Approved::load(db)?;
    let offset = args["offset"].as_u64().unwrap_or(0) as usize;
    let detail = name == "context_assemble";
    let answer = if let Some(predicate) = args.get("predicate") {
        approved.verify_sources(db)?;
        let (exact, more) = graph::exact(db, predicate, offset)?;
        packet.exact = Some(exact);
        packet.fit(more)?.0
    } else {
        let limit = args["limit"].as_u64().unwrap_or(5) as usize;
        let query = args["query"].as_str().context(DENIED)?;
        let hits = rank::rank(db, query, encode, &mut packet, &mut approved)?;
        packet.memories = approved.finish(detail.then_some(query))?;
        let more = hits.len() > offset + limit;
        if more {
            packet.omit("result_limit");
        }
        for hit in hits.into_iter().skip(offset).take(limit) {
            let item = packet.item(at, &hit.entry, hit.ordinal, hit.reasons, detail)?;
            packet.items.push(item);
        }
        // A search tells where a text is and gives none of it.
        if detail {
            packet.fit_with_rules(at, more)?
        } else {
            packet.fit(more)?.0
        }
    };
    window.citations = packet
        .items
        .into_iter()
        .map(|item| (item.handle, item.citation))
        .collect();
    Ok(answer)
}

pub(super) fn expand(
    at @ (db, _): (&Connection, &dyn Places),
    snapshot: &Snapshot,
    window: &Window,
    name: &str,
    args: &Value,
) -> Result<Value> {
    let handle = args["handle"].as_str().context(DENIED)?;
    let issued = window.citations.get(handle).context(DENIED)?;
    let detail = name == "context_expand";
    if detail {
        Approved::load(db)?.verify_sources(db)?;
    }
    let mut packet = Packet::new(snapshot, window, args);
    let item = packet.item(
        at,
        &issued.entry_id,
        issued.ordinal,
        vec!["expanded"],
        detail,
    )?;
    ensure!(item.citation == *issued && item.handle == handle, DENIED);
    if name == "memory_propose" {
        ensure!(
            args["revision"] == window.revision && args["citation"] == json!(issued),
            DENIED
        );
        return Ok(args.clone());
    }
    packet.items.push(item);
    packet.fit_with_rules(at, false)
}
