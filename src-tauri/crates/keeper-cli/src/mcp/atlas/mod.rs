//! The atlas card (companion E04 S1, CO/AD-14, D-51): two tools and one page
//! of keeper's own that an MCP client may draw in a conversation. An agent
//! passes only `keeper://` node links; keeper writes every fact, and nothing
//! an agent wrote is ever a text, an address or HTML on the card.
//!
//! This file is the contract: names, shapes, limits and the page. The
//! page's twin is `src/atlas-card/contract.ts`, and both are held to
//! `src/atlas-card/card.vectors.json`. [`facts`] reads what a card says;
//! [`open`] brings keeper's window to a stone.

mod facts;
mod open;

use std::time::Duration;

use keeper_wire_api::Code;
use rmcp::model::{
    CacheScope, JsonObject, ListResourcesResult, MetaObject, ReadResourceResult, Resource,
    ResourceContents, Tool, ToolAnnotations,
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Map, Value};

use super::door::{Door, ToolError};
use super::surface::{object, reads, TTL_LISTENER_MS};
use super::{invalid, required};

/// The model's tool: show stones as a card.
pub const SHOW_ATLAS: &str = "show_atlas";
/// The card's tool: open one of its stones in keeper.
pub const OPEN_IN_ATLAS: &str = "open_in_atlas";
/// The operations both tools read with, `link.resolve` for the reach and
/// `graph.river` for the node; a listener that does not offer both to this
/// door has no card.
pub const NEEDS: [&str; 2] = [keeper_link_api::RESOLVE, "graph.river"];

/// The page's address, and the only one this door serves.
pub const PAGE_URI: &str = "ui://keeper/atlas/v1";
/// The media type an MCP Apps host draws (MCP Apps 2026-01-26).
pub const PAGE_MIME: &str = "text/html;profile=mcp-app";
/// The page, built from `src/atlas-card/` by `bun run build:atlas-card`.
/// Committed, because cargo builds this program without bun; `bun run
/// check:atlas-card` holds it to its source.
const PAGE: &str = include_str!("../../../assets/atlas-v1.html");

/// How long one call of either tool waits for keeper: connecting and all it
/// asks, together.
const WAIT: Duration = Duration::from_secs(10);

/// The version of a card's answer.
pub const CARD_VERSION: u8 = 1;
/// The most links one card is asked for.
pub const LINKS: usize = 12;
/// The most bytes a link has.
pub const LINK_BYTES: usize = 400;
/// The most members a collection shown alone lists.
pub const MEMBERS: usize = 8;
/// The most characters (Unicode scalar values) a title has.
pub const TITLE_CHARS: usize = 120;
/// The most characters a path step has; a kind and a date too, which are never
/// cut to it: a longer kind is left empty, a longer time says its day.
pub const LABEL_CHARS: usize = 60;
/// The latest time a card holds, in milliseconds since 1970: the last one a
/// page's `Date` can show.
pub const LATEST_MS: u64 = 8_640_000_000_000_000;
/// The most bytes an answer has, as compact JSON. A card over it is made
/// shorter, never a stone fewer: first paths, then members, then titles are
/// cut; then a time is only its day, then there is no date; last, kinds are
/// empty. Twelve of the longest links with their counts still fit then, and
/// nothing before that step is sure to (`card.vectors.json` holds both).
pub const ANSWER_BYTES: usize = 7_000;
/// The most bytes the page has: a host keeps a copy with every card.
pub const PAGE_BYTES: usize = 64 * 1024;

const _: () = assert!(PAGE.len() <= PAGE_BYTES, "the atlas card's page is too big");

/// What `show_atlas` answers: a dated record, never read again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Card {
    /// [`CARD_VERSION`].
    pub v: u8,
    /// When keeper read the facts, in milliseconds since 1970.
    pub as_of_ms: u64,
    /// One stone for each link, in the agent's order.
    pub stones: Vec<Stone>,
}

/// One stone of a card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum Stone {
    Shown(Shown),
    /// keeper cannot show the link, and does not say why.
    Unavailable {
        /// The link asked for, or empty when it is no node link.
        link: String,
    },
}

/// A stone keeper shows, every text of it keeper's own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Shown {
    pub link: String,
    /// Whole, or empty where [`ANSWER_BYTES`] or [`LABEL_CHARS`] left no room.
    pub kind: String,
    pub title: String,
    /// The titles from the domain's root to the stone, itself not included.
    pub path: Vec<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub date: Option<String>,
    /// A collection's members that are not collections.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub entries: Option<u32>,
    /// A collection's members that are collections.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub collections: Option<u32>,
    /// A collection's first members, when it is the card's only stone.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub members: Option<Vec<Member>>,
    /// How many members there are beyond `members`.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub more: Option<u32>,
}

/// One member in a collection's list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Member {
    pub link: String,
    pub kind: String,
    pub title: String,
}

/// The domain and the id of the node `link` names, when it is a node link a
/// card takes: `keeper://d/<domain>/node/<id>` in keeper's one grammar, within
/// [`LINK_BYTES`]. Two spellings of one link give the same two.
#[must_use]
pub fn node_of(link: &str) -> Option<(String, String)> {
    use keeper_link_api::{Link, Resource};
    if link.len() > LINK_BYTES {
        return None;
    }
    match keeper_link_api::parse(link) {
        Ok(Link::Resource(Resource::Node { domain, node })) => Some((domain, node)),
        _ => None,
    }
}

/// Whether `link` is a node link a card takes ([`node_of`]).
#[must_use]
pub fn is_node_link(link: &str) -> bool {
    node_of(link).is_some()
}

/// An optional field that is there has a value: a `null` is refused, as the
/// page refuses it.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(from: D) -> Result<Option<T>, D::Error> {
    T::deserialize(from).map(Some)
}

/// Whether a card's text may hold `c`: no control character, no line or
/// paragraph separator, and none that turns the direction of the text.
#[must_use]
pub fn is_plain(c: char) -> bool {
    !c.is_control()
        && !matches!(
            c,
            '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
        )
}

/// Whether `text` is one of a card's: plain, and of at most `chars`.
fn within(text: &str, chars: usize) -> bool {
    text.chars().count() <= chars && text.chars().all(is_plain)
}

impl Stone {
    /// The one answer for a link keeper cannot show, whatever the cause. The
    /// agent's string comes back only when it reads as a node link.
    #[must_use]
    pub fn unavailable(asked: &str) -> Self {
        let link = if is_node_link(asked) { asked } else { "" };
        Self::Unavailable {
            link: link.to_owned(),
        }
    }
}

impl Card {
    /// Whether the card keeps to the contract; the rule it breaks if not.
    pub fn check(&self) -> Result<(), &'static str> {
        if self.v != CARD_VERSION {
            return Err("version");
        }
        if self.as_of_ms > LATEST_MS {
            return Err("time");
        }
        if self.stones.is_empty() || self.stones.len() > LINKS {
            return Err("stones");
        }
        for stone in &self.stones {
            match stone {
                Stone::Unavailable { link } => {
                    if !link.is_empty() && !is_node_link(link) {
                        return Err("link");
                    }
                }
                Stone::Shown(shown) => shown.check(self.stones.len() == 1)?,
            }
        }
        let bytes = serde_json::to_vec(self).map_err(|_| "json")?.len();
        if bytes > ANSWER_BYTES {
            return Err("answer bytes");
        }
        Ok(())
    }
}

impl Shown {
    fn check(&self, alone: bool) -> Result<(), &'static str> {
        let members = self.members.as_deref().unwrap_or_default();
        if self.members.is_some() && !alone {
            return Err("members beside another stone");
        }
        if self.more.is_some() && self.members.is_none() {
            return Err("more without members");
        }
        if members.len() > MEMBERS {
            return Err("members");
        }
        let own = (&self.link, &self.kind, &self.title);
        let theirs = members.iter().map(|m| (&m.link, &m.kind, &m.title));
        for (link, kind, title) in std::iter::once(own).chain(theirs) {
            if !is_node_link(link) {
                return Err("link");
            }
            if !within(kind, LABEL_CHARS) {
                return Err("kind");
            }
            if !within(title, TITLE_CHARS) {
                return Err("title");
            }
        }
        if !self.path.iter().all(|step| within(step, LABEL_CHARS)) {
            return Err("path");
        }
        if !self.date.as_deref().is_none_or(|d| within(d, LABEL_CHARS)) {
            return Err("date");
        }
        Ok(())
    }
}

fn ui(value: Value) -> MetaObject {
    let mut meta = Map::new();
    meta.insert("ui".to_owned(), value);
    MetaObject(meta)
}

/// `tool`, for the model alone: the card may not call it (E04-REQ-10).
#[must_use]
pub fn for_model(tool: Tool) -> Tool {
    tool.with_meta(ui(json!({"visibility": ["model"]})))
}

fn show_atlas_tool() -> Tool {
    Tool::new(
        SHOW_ATLAS,
        "Show the person stones of keeper's map as a card in this conversation. Pass the links \
         keeper's answers carry (graph.search, graph.find, graph.river). keeper itself writes \
         each stone's title, kind, path and counts; one collection alone also lists its first \
         members. A stone the person picks reaches you as keeper_picked with their next message.",
        object(json!({
            "type": "object",
            "properties": {
                "links": {
                    "type": "array",
                    "items": {"type": "string"},
                    "minItems": 1,
                    "maxItems": LINKS,
                    "description": "keeper://d/<domain>/node/<id>"
                }
            },
            "required": ["links"],
            "additionalProperties": false
        })),
    )
    .with_raw_output_schema(object(json!({
        "type": "object",
        "properties": {
            "v": {"const": CARD_VERSION},
            "as_of_ms": {"type": "integer"},
            "stones": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "link": {"type": "string"},
                        "state": {"enum": ["shown", "unavailable"]},
                        "kind": {"type": "string"},
                        "title": {"type": "string"},
                        "path": {"type": "array", "items": {"type": "string"}},
                        "date": {"type": "string"},
                        "entries": {"type": "integer"},
                        "collections": {"type": "integer"},
                        "members": {"type": "array", "items": {"type": "object"}},
                        "more": {"type": "integer"}
                    },
                    "required": ["link", "state"]
                }
            }
        },
        "required": ["v", "as_of_ms", "stones"]
    })))
    .with_annotations(reads())
    .with_meta(ui(
        json!({"resourceUri": PAGE_URI, "visibility": ["model"]}),
    ))
}

/// Read-only: it changes no data, and any program of the person's can open
/// keeper's window at a link already.
fn open_in_atlas_tool() -> Tool {
    Tool::new(
        OPEN_IN_ATLAS,
        "For keeper's card: open one of its stones in keeper's window, when the person asks.",
        object(json!({
            "type": "object",
            "properties": {"link": {"type": "string"}},
            "required": ["link"],
            "additionalProperties": false
        })),
    )
    .with_raw_output_schema(object(json!({
        "type": "object",
        "properties": {"opened": {"const": true}},
        "required": ["opened"]
    })))
    .with_annotations(ToolAnnotations::new().read_only(true).open_world(false))
    .with_meta(ui(json!({"visibility": ["app"]})))
}

/// The card's two tools, in the list's order.
#[must_use]
pub fn tools() -> [Tool; 2] {
    [show_atlas_tool(), open_in_atlas_tool()]
}

/// How a host frames the page. It names no origin and no permission, so the
/// host's policy lets its frame reach no network.
fn page_meta() -> MetaObject {
    ui(json!({"prefersBorder": true}))
}

/// `resources/list`: the page alone.
#[must_use]
pub fn resources() -> ListResourcesResult {
    ListResourcesResult::with_all_items(vec![Resource::new(PAGE_URI, "atlas")
        .with_title("keeper's atlas card")
        .with_mime_type(PAGE_MIME)
        .with_meta(page_meta())])
    .with_ttl_ms(TTL_LISTENER_MS)
    .with_cache_scope(CacheScope::Private)
}

/// `resources/read`: the page's committed bytes; `None` for any address but
/// [`PAGE_URI`].
#[must_use]
pub fn read(uri: &str) -> Option<ReadResourceResult> {
    (uri == PAGE_URI).then(|| {
        ReadResourceResult::new(vec![ResourceContents::text(PAGE, PAGE_URI)
            .with_mime_type(PAGE_MIME)
            .with_meta(page_meta())])
        .with_ttl_ms(TTL_LISTENER_MS)
        .with_cache_scope(CacheScope::Private)
    })
}

/// Refuse an argument that is not `known`, by name.
fn only(args: &JsonObject, known: &str) -> Result<(), ToolError> {
    match args.keys().find(|key| *key != known) {
        Some(other) => Err(invalid(other, "not an argument of this tool")),
        None => Ok(()),
    }
}

/// `show_atlas`'s links: 1 to [`LINKS`] strings. What a string is worth is
/// [`facts`]' to say, one stone at a time.
fn links_of(args: &JsonObject) -> Result<Vec<String>, ToolError> {
    only(args, "links")?;
    let refused = || invalid("links", "1 to 12 keeper:// node links");
    let links = args
        .get("links")
        .and_then(Value::as_array)
        .ok_or_else(refused)?;
    if links.is_empty() || links.len() > LINKS {
        return Err(refused());
    }
    links
        .iter()
        .map(|link| link.as_str().map(str::to_owned).ok_or_else(refused))
        .collect()
}

/// `show_atlas`: the card's answer. One that breaks the contract is an
/// error, never a card cut short without saying so.
pub async fn show_atlas(door: &Door, args: &JsonObject) -> Result<Value, ToolError> {
    let links = links_of(args)?;
    let card = facts::show(door, &links).await?;
    card.check().map_err(|rule| {
        ToolError::new(
            Code::Internal,
            format!("keeper could not make the card ({rule})"),
        )
    })?;
    serde_json::to_value(card).map_err(|_| ToolError::fixed(Code::Internal))
}

/// `open_in_atlas`: that it opened, and nothing else.
pub async fn open_in_atlas(door: &Door, args: &JsonObject) -> Result<Value, ToolError> {
    only(args, "link")?;
    open::open(door, required(args, "link")?).await?;
    Ok(json!({"opened": true}))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const VECTORS: &str = include_str!("../../../../../../src/atlas-card/card.vectors.json");

    fn vectors() -> Value {
        serde_json::from_str(VECTORS).expect("the vectors are JSON")
    }

    fn read_card(value: &Value) -> Result<Card, String> {
        let card: Card = serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
        card.check().map_err(str::to_owned)?;
        Ok(card)
    }

    #[test]
    fn the_limits_are_the_vectors() {
        assert_eq!(
            vectors()["limits"],
            json!({
                "links": LINKS,
                "link_bytes": LINK_BYTES,
                "members": MEMBERS,
                "title_chars": TITLE_CHARS,
                "label_chars": LABEL_CHARS,
                "answer_bytes": ANSWER_BYTES,
                "latest_ms": LATEST_MS,
                "page_bytes": PAGE_BYTES,
            })
        );
        assert_eq!(
            vectors()["page"],
            json!({"uri": PAGE_URI, "mime": PAGE_MIME})
        );
        assert_eq!(vectors()["tools"], json!([SHOW_ATLAS, OPEN_IN_ATLAS]));
    }

    #[test]
    fn every_card_of_the_vectors_reads_and_writes_back_as_it_is() {
        for case in vectors()["cards"].as_array().expect("cards") {
            let name = &case["name"];
            let card = read_card(&case["card"]).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(serde_json::to_value(card).unwrap(), case["card"], "{name}");
        }
    }

    #[test]
    fn every_refused_card_of_the_vectors_is_refused() {
        for case in vectors()["refused"].as_array().expect("refused") {
            assert!(read_card(&case["card"]).is_err(), "{}", case["name"]);
        }
    }

    #[test]
    fn only_a_node_link_is_a_cards_link() {
        for case in vectors()["links"].as_array().expect("links") {
            let link = case["link"].as_str().expect("a link");
            assert_eq!(json!(is_node_link(link)), case["node"], "{link}");
            let echoed = if is_node_link(link) { link } else { "" };
            assert_eq!(
                serde_json::to_value(Stone::unavailable(link)).unwrap(),
                json!({"state": "unavailable", "link": echoed})
            );
        }
        let long = keeper_link_api::node_link("harbor", &"a".repeat(LINK_BYTES));
        assert!(!is_node_link(&long));
    }
}
