//! The three levels of a live module (D-78; feature `module`), made of what its
//! parts say at the moment `graph.level` reads them ([`keeper_graph_api::live`]).
//!
//! | level | of `activity` and `settings` | of one part, on a node of its own |
//! | --- | --- | --- |
//! | 0 | the parts, each in a few words | its sentence |
//! | 1 | a line for each part | its sentence and its lines, as far as they fit |
//! | 2 | every part whole | its sentence and all its lines |
//!
//! A part that cannot be read says so in its place, and the others are said all
//! the same. Only where none can be is there no text.

use keeper_graph_api::live::{Live, LivePart, LiveSaid, ACTIVITY, SETTINGS};
use keeper_graph_api::LEVEL_LIMITS;

/// The most characters of level 0, as of every written one.
const SENTENCE: usize = 300;
const NOTHING_READS_IT: &str = "nothing in this program reads it";

/// A module that is told by its parts.
struct Whole<'a> {
    /// What its sentence begins with.
    about: &'static str,
    parts: &'a [LivePart],
    /// What is not in it, and where that is.
    besides: Option<&'static str>,
}

/// The text of `level` of `module` for `domain` now, or why there is none;
/// `None` for a module that is not live here.
pub(crate) fn told(
    live: &Live,
    (server, domain): (&str, &str),
    module: &str,
    level: u32,
) -> Option<Result<String, String>> {
    let whole = match module {
        ACTIVITY => Whole {
            about: "What keeper does here now",
            parts: &live.activity,
            besides: None,
        },
        SETTINGS => Whole {
            about: "What is set for this drive",
            parts: &live.settings,
            besides: Some(
                "What a person set for themselves or for one device is in keeper's own Settings.",
            ),
        },
        _ => {
            let mut parts = live.activity.iter().chain(&live.settings);
            let part = parts.find(|part| part.module == module)?;
            if !part.reads.stands_in(server, domain) {
                return None;
            }
            return Some(part.reads.now(server, domain).map(|said| one(&said, level)));
        }
    };
    let said: Vec<Part> = whole
        .parts
        .iter()
        .filter(|part| part.reads.stands_in(server, domain))
        .map(|part| (part.title, part.reads.now(server, domain)))
        .collect();
    Some(all(&whole, &said, level))
}

type Part = (&'static str, Result<LiveSaid, String>);

fn all(whole: &Whole<'_>, parts: &[Part], level: u32) -> Result<String, String> {
    if !parts.iter().any(|(_, said)| said.is_ok()) {
        let why = parts.iter().find_map(|(_, said)| said.as_ref().err());
        return Err(why.map_or(NOTHING_READS_IT.to_owned(), |why| plain(why)));
    }
    if level == 0 {
        return Ok(briefly(whole.about, parts));
    }
    let not_known = |why: &str| format!("not known here now: {}.", plain(why));
    let mut texts: Vec<String> = parts
        .iter()
        .map(|(title, said)| match said {
            Err(why) => format!("{title}: {}", not_known(why)),
            Ok(said) if level == 1 => format!("{title}: {}", plain(&said.sentence)),
            Ok(said) => format!("{title}: {}", one(said, level)),
        })
        .collect();
    texts.extend(whole.besides.map(str::to_owned));
    Ok(texts.join(if level == 1 { "\n" } else { "\n\n" }))
}

/// One sentence of the parts' few words. What has no room is counted, so that no
/// part is cut in the middle of what it says.
fn briefly(about: &str, parts: &[Part]) -> String {
    let mut text = format!("{about}: ");
    for (n, (title, said)) in parts.iter().enumerate() {
        let brief = match said {
            Ok(said) => plain(&said.brief),
            Err(_) => "not known here".to_owned(),
        };
        let next = format!("{}, {brief}", title.to_lowercase());
        let more = format!("and {} more", parts.len() - n);
        let last = n + 1 == parts.len();
        let room = SENTENCE - if last { 1 } else { more.len() + 3 };
        if text.chars().count() + next.chars().count() > room {
            text.push_str(&more);
            break;
        }
        text.push_str(&next);
        if !last {
            text.push_str("; ");
        }
    }
    text.push('.');
    text
}

/// One part alone.
fn one(said: &LiveSaid, level: u32) -> String {
    let mut text = plain(&said.sentence);
    if level == 0 {
        return text;
    }
    // Room for the last line, which says how many are not there.
    let most = LEVEL_LIMITS.short as usize - 60;
    let mut length = text.chars().count();
    for (n, line) in said.lines.iter().enumerate() {
        let line = format!("\n- {}", plain(line));
        length += line.chars().count();
        if level == 1 && length > most {
            let left = said.lines.len() - n;
            text.push_str(&format!("\n- and {left} more, at level 2"));
            break;
        }
        text.push_str(&line);
    }
    text
}

/// On one line: a name may hold anything.
fn plain(text: &str) -> String {
    text.replace(char::is_control, " ")
}

#[cfg(test)]
#[path = "live_tests.rs"]
mod tests;
