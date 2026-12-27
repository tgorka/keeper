//! What a card says of each link, read from this device's replica as the
//! agent's own door (companion E04 S2): `link.resolve` for the reach, then one
//! frame of `graph.river` that stands on the node, and no other operation. A
//! card can so never show more than the agent may read.

use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

use futures_util::stream::{self, StreamExt as _, TryStreamExt as _};
use keeper_graph_api::{GraphRiverFrameVm, GraphRiverNodeVm};
use keeper_link_api::{LinkKind, LinkTargetVm};
use keeper_wire_api::{Code, Detail};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use super::{
    is_node_link, is_plain, node_of, Card, Member, Shown, Stone, ANSWER_BYTES, CARD_VERSION,
    LABEL_CHARS, LATEST_MS, MEMBERS, TITLE_CHARS, WAIT,
};
use crate::mcp::door::{Door, Session, ToolError};

/// The links read at once: a connection's places are shared with the agent's
/// other calls.
const AT_ONCE: usize = 4;
/// A title is cut to no fewer characters than this: twelve of them, four bytes
/// each, fit beside twelve of the longest links, so every stone keeps a name.
const LEAST_TITLE: usize = 18;
/// The characters of a day (`2026-12-21`).
const DAY_CHARS: usize = 10;

/// The card for `links`: 1 to [`super::LINKS`] strings, as the agent gave
/// them, a repeated one too, which is one stone. A `NOT_FOUND` or an
/// `INVALID_ARGUMENT` is about the link, and makes [`Stone::unavailable`]; any
/// other error is keeper not answering, and is the whole call's `Err`, and so
/// is the end of [`WAIT`]. The card must pass [`Card::check`], which allows only
/// [`super::is_plain`] characters.
pub async fn show(door: &Door, links: &[String]) -> Result<Card, ToolError> {
    // Past the deadline the reads are dropped, which cancels each at keeper.
    tokio::time::timeout(WAIT, read_card(door, different(links)))
        .await
        .map_err(|_| ToolError::fixed(Code::DeadlineExceeded))?
}

/// `links` with one string for each node, however it is spelt: the first, at
/// its place. Strings that are no node link are compared as they are.
fn different(links: &[String]) -> Vec<String> {
    let mut seen = HashSet::with_capacity(links.len());
    let first = |link: &&String| seen.insert(node_of(link).ok_or_else(|| (*link).clone()));
    links.iter().filter(first).cloned().collect()
}

async fn read_card(door: &Door, asked: Vec<String>) -> Result<Card, ToolError> {
    // Every link over one connection: a card is one keeper's answer.
    let session = door.session().await?;
    let as_of_ms = now_ms();
    let alone = asked.len() == 1;
    let stones = stream::iter(asked)
        .map(|link| stone(&session, link, alone))
        .buffered(AT_ONCE)
        .try_collect()
        .await?;
    Ok(fit(Card {
        v: CARD_VERSION,
        as_of_ms,
        stones,
    }))
}

fn now_ms() -> u64 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    u64::try_from(now.as_millis()).map_or(LATEST_MS, |ms| ms.min(LATEST_MS))
}

/// The stone of `link`; its members too when it is `alone` on the card.
async fn stone(session: &Session, link: String, alone: bool) -> Result<Stone, ToolError> {
    // The contract's own limits come first: what is no node link is not sent.
    let shown = if is_node_link(&link) {
        shown(session, &link, alone).await?
    } else {
        None
    };
    Ok(shown.map_or_else(|| Stone::unavailable(&link), Stone::Shown))
}

/// The facts of the node `link` names, or `None` where keeper has none to
/// show, for whatever reason.
async fn shown(session: &Session, link: &str, alone: bool) -> Result<Option<Shown>, ToolError> {
    let resolve = json!({"link": link});
    let Some(target) = read::<LinkTargetVm>(session, keeper_link_api::RESOLVE, resolve).await?
    else {
        return Ok(None);
    };
    let (LinkKind::Node, Some(server), Some(domain), Some(node)) =
        (target.kind, target.server, target.domain, target.node)
    else {
        return Ok(None);
    };
    // The view a person keeps on a collection, and the map's lowest priority,
    // hide members; a card lists the first of them all. Beside another stone
    // it lists none, so their names are not read: the node's own row stays.
    let (mode, rows) = if alone {
        ("names", MEMBERS)
    } else {
        ("title", 1)
    };
    let river = json!({
        "target": {"server": server, "domain": domain},
        "focus": node,
        "selected": node,
        "layout": "journey",
        "budget": 1,
        "mode": mode,
        "rows_per_stone": rows,
        "min_priority": "low",
    });
    let Some(frame) = read::<GraphRiverFrameVm>(session, "graph.river", river).await? else {
        return Ok(None);
    };
    // Always `true`, a refusal being an error: else it is no frame to read.
    if !frame.ok {
        return Err(ToolError::fixed(Code::Internal));
    }
    Ok(facts(link, &node, frame, alone))
}

/// One read's answer; `None` for an error that is about the link.
async fn read<T: DeserializeOwned>(
    session: &Session,
    operation: &str,
    input: Value,
) -> Result<Option<T>, ToolError> {
    match session.call(operation, input, Detail::Full).await {
        Ok(answer) => serde_json::from_value(answer)
            .map(Some)
            .map_err(|_| ToolError::fixed(Code::Internal)),
        Err(error)
            if [Code::NotFound, Code::InvalidArgument]
                .iter()
                .any(|code| code.as_str() == error.code)
                || (error.code == Code::Refused.as_str()
                    && error.message == keeper_wire_api::sentence(Code::Refused, "private")) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// What `frame` says of `node`: a collection stands in it as the last step of
/// the path and as a stone, anything else as the selected row.
fn facts(link: &str, node: &str, frame: GraphRiverFrameVm, alone: bool) -> Option<Shown> {
    let own = frame
        .selected
        .as_ref()
        .filter(|own| own.id == node)
        .or_else(|| frame.path.iter().find(|step| step.id == node))?;
    // A note no collection holds is framed in the root, and is not in it. One
    // that is held is always a row there, for being selected.
    let in_path = frame.path.iter().any(|step| step.id == node);
    let rows = frame.stones.iter().flat_map(|stone| &stone.rows);
    let held = in_path || rows.into_iter().any(|row| row.node.id == node);
    // Not the collection that frames a member: its counts are not the node's.
    let stone = frame.stones.iter().find(|stone| stone.node.id == node);
    let members = stone.filter(|_| alone).map(|stone| {
        let rows = stone.rows.iter().map(|row| member(&row.node));
        rows.flatten().take(MEMBERS).collect::<Vec<_>>()
    });
    let more = stone.zip(members.as_ref()).and_then(|(stone, listed)| {
        let all = stone.entries.saturating_add(stone.collections);
        more(all.saturating_sub(count(listed.len())))
    });
    let repeated = repeated_drive(&frame.path);
    Some(Shown {
        link: link.to_owned(),
        kind: kind_of(&own.kind),
        title: plain(&own.title, TITLE_CHARS),
        path: frame
            .path
            .iter()
            .filter(|step| held && step.id != node && Some(step.id.as_str()) != repeated)
            .map(|step| plain(&step.title, LABEL_CHARS))
            .collect(),
        date: own.date.as_deref().and_then(date_of),
        entries: stone.map(|stone| stone.entries),
        collections: stone.map(|stone| stone.collections),
        members,
        more,
    })
}

/// The second step of `path` when it has the title of the first: a drive's main
/// collection, which only says the drive again. A title repeated further down
/// is another collection's, and stays.
///
/// A collection the drive's root does not hold has a path from its topmost
/// holder, and the frame does not say so: two such loose collections of one
/// title are one step too. That rare case is accepted.
fn repeated_drive(path: &[GraphRiverNodeVm]) -> Option<&str> {
    match path {
        [drive, main, ..] if drive.title == main.title => Some(&main.id),
        _ => None,
    }
}

/// A collection's row; `None`, and so one of the `more`, when its link is
/// longer than a card's.
fn member(node: &GraphRiverNodeVm) -> Option<Member> {
    is_node_link(&node.link).then(|| Member {
        link: node.link.clone(),
        kind: kind_of(&node.kind),
        title: plain(&node.title, TITLE_CHARS),
    })
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// How many members are not listed, when any is not.
fn more(n: u32) -> Option<u32> {
    (n > 0).then_some(n)
}

/// `text` as a card may hold it: plain, and its first `chars` characters.
fn plain(text: &str, chars: usize) -> String {
    text.chars().filter(|c| is_plain(*c)).take(chars).collect()
}

/// `text` plain and whole; `None` for more than a label's characters.
fn label(text: &str) -> Option<String> {
    let text: String = text.chars().filter(|c| is_plain(*c)).collect();
    (text.chars().count() <= LABEL_CHARS).then_some(text)
}

/// A kind, whole, or empty: cut, it would be another word.
fn kind_of(kind: &str) -> String {
    label(kind).unwrap_or_default()
}

/// A date, whole, or its day; none where nothing of it is left.
fn date_of(date: &str) -> Option<String> {
    label(date)
        .or_else(|| day(date))
        .filter(|date| !date.is_empty())
}

/// `date` in a day's length: as it is when it is no longer, and the day of an
/// ISO time (`2026-12-21T14:30:00+02:00`). `None` for any other: cut, it would
/// be another time.
fn day(date: &str) -> Option<String> {
    if date.chars().count() <= DAY_CHARS {
        return Some(date.to_owned());
    }
    let (day, time) = date.split_at_checked(DAY_CHARS)?;
    let is_day = day.bytes().enumerate().all(|(at, byte)| match at {
        4 | 7 => byte == b'-',
        _ => byte.is_ascii_digit(),
    });
    let is_time = match time.as_bytes() {
        [b'T' | b't', hour @ ..] => matches!(hour, [b'0'..=b'9', b'0'..=b'9', ..]),
        [b' ', hour @ ..] => matches!(hour, [b'0'..=b'9', b'0'..=b'9', b':', ..]),
        _ => false,
    };
    (is_day && is_time).then(|| day.to_owned())
}

/// How much of a card's dates stays.
#[derive(Clone, Copy)]
enum Dates {
    Whole,
    /// What a day's length holds ([`day`]).
    Days,
    None,
}

/// How much of a card stays.
#[derive(Clone, Copy)]
struct Keep {
    /// The steps of a path, the nearest to the stone.
    path: usize,
    members: usize,
    title: usize,
    dates: Dates,
    /// Whether a stone says its kind.
    kinds: bool,
}

/// `card` within [`ANSWER_BYTES`], as little shorter as that takes: paths,
/// then members, then titles, then a time to its day, then no date, and last
/// no kind. No stone is dropped.
fn fit(card: Card) -> Card {
    let longest = card.stones.iter().map(|stone| match stone {
        Stone::Shown(shown) => shown.path.len(),
        Stone::Unavailable { .. } => 0,
    });
    let whole = Keep {
        path: longest.max().unwrap_or_default(),
        members: MEMBERS,
        title: TITLE_CHARS,
        dates: Dates::Whole,
        kinds: true,
    };
    let no_path = Keep { path: 0, ..whole };
    let no_members = Keep {
        members: 0,
        ..no_path
    };
    let short = Keep {
        title: LEAST_TITLE,
        ..no_members
    };
    let days = Keep {
        dates: Dates::Days,
        ..short
    };
    let no_dates = Keep {
        dates: Dates::None,
        ..short
    };
    let last = Keep {
        kinds: false,
        ..no_dates
    };
    let paths = (0..=whole.path).rev().map(|path| Keep { path, ..whole });
    let members = (0..MEMBERS)
        .rev()
        .map(|members| Keep { members, ..no_path });
    let titles = (LEAST_TITLE..TITLE_CHARS).rev().map(|title| Keep {
        title,
        ..no_members
    });
    paths
        .chain(members)
        .chain(titles)
        .chain([days, no_dates])
        .map(|keep| cut(&card, keep))
        .find(fits)
        .unwrap_or_else(|| cut(&card, last))
}

fn fits(card: &Card) -> bool {
    serde_json::to_vec(card).is_ok_and(|bytes| bytes.len() <= ANSWER_BYTES)
}

fn cut(card: &Card, keep: Keep) -> Card {
    let mut card = card.clone();
    for stone in &mut card.stones {
        let Stone::Shown(shown) = stone else {
            continue;
        };
        let far = shown.path.len().saturating_sub(keep.path);
        shown.path.drain(..far);
        if let Some(members) = &mut shown.members {
            let dropped = members.len().saturating_sub(keep.members);
            members.truncate(keep.members);
            shown.more = more(shown.more.unwrap_or(0).saturating_add(count(dropped)));
        }
        shown.title = plain(&shown.title, keep.title);
        match keep.dates {
            Dates::Whole => {}
            Dates::Days => shown.date = shown.date.as_deref().and_then(day),
            Dates::None => shown.date = None,
        }
        if !keep.kinds {
            shown.kind.clear();
        }
    }
    card
}

#[cfg(test)]
mod tests;
