//! A node that stands for something outside keeper (graph-modules E07 S1 and
//! S5, D-83, D-93): the address a person gives a new one, a web page's or that
//! of a place in a program, and why another is refused.
//!
//! The address is the locator's own text: nothing is added to it and nothing
//! is taken out. What it may be is the contract's grammar
//! ([`locator::check_address`]); here is only said which of its rules an
//! address breaks. No sentence repeats the address: it may hold a secret.
//!
//! A program's address is taken only where the domain's server says that it
//! takes one ([`Graph::taking_programs`](super::Graph::taking_programs)): an
//! older keeper's map of a drive stops at such a node.

use serde_json::{json, Map, Value};

use super::{find, text, Graph, Overlay, ReadError, CONTAINS};
use crate::protocol::change::{Change, ChangeOp};
use crate::protocol::locator::{
    self, credential_named, CREDENTIAL_PARAMETERS, DSN_PASSWORD_KEYS, MAX_LOCATOR_BYTES,
    MAX_PROGRAM_BYTES, MEMBER, OWN_SCHEME, PROGRAM, REFUSED_SCHEMES,
};

/// Said of an address its place has already: nothing is made, and the answer
/// names the node that stands there.
pub const STANDS: &str = "This address stands here already.";
/// Said where an address is given to what is no page of a place.
pub(crate) const NO_PLACE: &str = "An address is added to a place: a collection that holds it.";
/// Said of a program's address where the domain does not take one.
pub(crate) const WEB_ALONE: &str = "This drive takes web addresses alone.";

const EMPTY: &str = "This needs an address.";
const NOT_WEB: &str = "Only a web address that begins with https:// can be added.";
const NEITHER: &str = "Only a web address that begins with https://, or the address of a place in \
     a program, as obsidian://open, can be added.";
const SMALL_LETTERS: &str = "A program's address begins in small letters, as obsidian: does.";
const BEFORE_AT: &str = "This address holds a sign-in before its @. Take it out: whoever has \
     this drive could read it.";
const NO_SITE: &str = "This address names no site after its https://.";
const NO_NAME: &str =
    "keeper cannot keep this address: after its ? or # it has a name with a sign \
     that a drive's graph does not take, encoded or not, as in #/settings or ?filter[]=1. If the \
     page opens without that part, add it without.";
const NO_PROGRAM_NAME: &str =
    "keeper cannot keep this address: after its ? or #, or before a =, it has a name with a sign \
     that a drive's graph does not take, encoded or not. A space is one.";
const BROKEN: &str = "keeper cannot keep this address as it is written. A space, and any sign an \
     address may not have, is written encoded: a space is %20.";

/// Whether a node with `properties` stands for something outside keeper: its
/// `$locator` is of any kind but `internal`.
pub(crate) fn outside(properties: &Map<String, Value>) -> bool {
    properties.get(MEMBER).is_some_and(outside_kind)
}

/// Whether the `$locator` `envelope` names something outside keeper.
pub(super) fn outside_kind(envelope: &Value) -> bool {
    envelope
        .get("kind")
        .and_then(Value::as_str)
        .is_some_and(|kind| kind != "internal")
}

/// The member of a `$locator` that names a sign-in kept elsewhere.
const SIGN_IN: &str = "credential_ref";

/// Whether what the `$locator` `envelope` names needs a sign-in of its own.
pub(crate) fn needs_sign_in(envelope: &Value) -> bool {
    envelope.get(SIGN_IN).is_some_and(|named| !named.is_null())
}

/// The `$locator` `envelope` as a person is shown it: that a sign-in is named,
/// and never by what (D-89).
pub(super) fn shown(envelope: &Value) -> Value {
    let mut envelope = envelope.clone();
    if needs_sign_in(&envelope) {
        envelope[SIGN_IN] = Value::Bool(true);
    }
    envelope
}

/// The `$locator` of what is at `address`, a web page or, where the domain
/// takes `programs`, a place in a program; or why no node may have it.
pub(super) fn named(address: &str, programs: bool) -> Result<Value, String> {
    let address = address.trim();
    match program_scheme(address) {
        Some(_) if !programs => Err(WEB_ALONE.to_owned()),
        Some(scheme) => program(address, scheme),
        None => web_page(address).map_err(|why| match refused_scheme(address) {
            _ if !programs || why != NOT_WEB => why,
            // The web's own, whose better half is `https`.
            Some("http") => why,
            Some(scheme) => format!("An address that begins with “{scheme}:” cannot be added."),
            None => NEITHER.to_owned(),
        }),
    }
}

/// What stands before the first `:` of `address`, where that may be a scheme
/// by its letters.
fn scheme_of(address: &str) -> Option<&str> {
    let (scheme, _) = address.split_once(':')?;
    let letters = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.');
    let named = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && (2..=32).contains(&scheme.len())
        && scheme.bytes().all(letters);
    named.then_some(scheme)
}

/// The scheme of `address` that no program's address may have: the contract's,
/// and keeper's own.
fn refused_scheme(address: &str) -> Option<&'static str> {
    let scheme = scheme_of(address)?;
    let mut refused = REFUSED_SCHEMES.iter().chain([&OWN_SCHEME]);
    refused
        .find(|refused| refused.eq_ignore_ascii_case(scheme))
        .copied()
}

/// The scheme by which `address` is a program's, right or not.
fn program_scheme(address: &str) -> Option<&str> {
    scheme_of(address).filter(|_| refused_scheme(address).is_none())
}

/// The `$locator` of the place in a program at `address`, whose `scheme` is
/// none that is refused; or why no node may have it.
fn program(address: &str, scheme: &str) -> Result<Value, String> {
    if locator::check_address(PROGRAM, address).is_ok() {
        return Ok(external(PROGRAM, address));
    }
    let rest = &address[scheme.len() + 1..];
    let path = rest.split(['?', '#']).next().unwrap_or_default();
    let in_path = path
        .split(['/', '&', ';'])
        .filter(|part| part.contains('='));
    let before_at = |part: &str| part.rfind('@').is_some_and(|at| part[..at].contains(':'));
    Err(if scheme.bytes().any(|b| b.is_ascii_uppercase()) {
        SMALL_LETTERS.to_owned()
    } else if rest.is_empty() {
        EMPTY.to_owned()
    } else if rest.len() > MAX_PROGRAM_BYTES {
        too_long(MAX_PROGRAM_BYTES)
    } else if decoded(path).split('/').any(before_at) {
        BEFORE_AT.to_owned()
    } else if let Some(key) = secret(in_path.clone().map(key_of).chain(names(rest))) {
        signs_in(&key)
    } else if !rest
        .bytes()
        .all(|b| b.is_ascii_graphic() && !b"\"'\\@".contains(&b))
    {
        BROKEN.to_owned()
    } else if in_path
        .map(key_of)
        .chain(names(rest))
        .any(|name| !taken(&format!("h/?{name}=")))
    {
        NO_PROGRAM_NAME.to_owned()
    } else {
        BROKEN.to_owned()
    })
}

/// The envelope of something outside keeper of `kind` at `address`.
fn external(kind: &str, address: &str) -> Value {
    json!({
        "kind": kind, "management": "external", "locator": address,
        "selector": null, "version": null, "format": null,
    })
}

fn too_long(most: usize) -> String {
    format!("This address is too long: {most} characters at most.")
}

/// Said of a parameter named `key`, decoded, that names a credential. What has
/// a sign no name has may be more than a name, and is not repeated.
fn signs_in(key: &str) -> String {
    let sign = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~');
    let place = if key.bytes().all(sign) {
        format!("“{key}”")
    } else {
        "one of its names".to_owned()
    };
    format!(
        "This address holds a sign-in in {place}. Take it out: whoever has this drive could read \
         it."
    )
}

/// The `$locator` of the web page at `address`, or why no node may have it.
fn web_page(address: &str) -> Result<Value, String> {
    let address = address.trim();
    if address.is_empty() {
        return Err(EMPTY.to_owned());
    }
    if address.len() > MAX_LOCATOR_BYTES {
        return Err(too_long(MAX_LOCATOR_BYTES));
    }
    if !address.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(BROKEN.to_owned());
    }
    let web = address
        .split_once("://")
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("https"));
    let Some((_, rest)) = web else {
        return Err(NOT_WEB.to_owned());
    };
    if locator::check_text(address).is_err() {
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        return Err(if host.contains('@') {
            BEFORE_AT.to_owned()
        } else if let Some(key) = secret(names(rest)) {
            signs_in(&key)
        } else if !taken(host) {
            NO_SITE.to_owned()
        } else if names(rest).any(|name| !taken(&format!("h/?{name}="))) {
            NO_NAME.to_owned()
        } else {
            BROKEN.to_owned()
        });
    }
    Ok(external("https", address))
}

/// The names in the query and the fragment of an address's `rest`, as the
/// grammar divides them.
fn names(rest: &str) -> impl Iterator<Item = &str> {
    let (before, fragment) = match rest.split_once('#') {
        Some((before, fragment)) => (before, Some(fragment)),
        None => (rest, None),
    };
    let query = before.split_once('?').map(|(_, query)| query);
    query
        .into_iter()
        .chain(fragment)
        .flat_map(|part| part.split(['&', ';']))
        .map(key_of)
}

/// The name of one parameter, `name` or `name=value`.
fn key_of(pair: &str) -> &str {
    pair.split('=').next().unwrap_or_default()
}

/// The first of `names` that the grammar takes for a credential's.
fn secret<'a>(names: impl Iterator<Item = &'a str>) -> Option<String> {
    names.map(decoded).find(|key| {
        CREDENTIAL_PARAMETERS.contains(&key.as_str())
            || DSN_PASSWORD_KEYS.contains(&key.as_str())
            || credential_named(key)
    })
}

/// Whether the grammar takes `text` after an `https://`.
fn taken(text: &str) -> bool {
    locator::check_text(&format!("https://{text}")).is_ok()
}

/// `key` percent-decoded once and in lower case, as the grammar compares it.
fn decoded(key: &str) -> String {
    let mut bytes = Vec::with_capacity(key.len());
    let mut rest = key.as_bytes();
    while let Some((&first, more)) = rest.split_first() {
        let escaped = more
            .get(..2)
            .filter(|_| first == b'%')
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        bytes.push(escaped.unwrap_or(first));
        rest = if escaped.is_some() { &more[2..] } else { more };
    }
    String::from_utf8_lossy(&bytes).to_ascii_lowercase()
}

/// The node `place` holds that has `address` already, whatever its kind, as
/// this device's waiting edits leave it: one that an edit makes, brings there
/// or takes up again counts, and one that an edit takes away does not.
pub(crate) fn standing(
    graph: &Graph<'_>,
    overlay: &Overlay,
    place: &str,
    address: &str,
) -> Result<Option<String>, ReadError> {
    let address = address.trim();
    let (gone, back) = (overlay.archived_edges(), overlay.restored_edges());
    let mut held: Vec<String> = graph
        .query(
            "SELECT e.id AS edge, e.lifecycle AS lifecycle, n.id AS node FROM kg_edges e \
             JOIN kg_nodes n ON n.graph = e.graph AND n.id = e.to_id \
             WHERE e.graph = ? AND e.from_id = ? AND e.type = ? AND json_valid(n.properties) \
               AND json_extract(n.properties, '$.\"$locator\".locator') = ? \
             ORDER BY n.id",
            &[
                json!(graph.domain),
                json!(place),
                json!(CONTAINS),
                json!(address),
            ],
        )?
        .iter()
        .filter(|row| {
            let edge = text(row, "edge").unwrap_or_default();
            let active = text(row, "lifecycle").as_deref() == Some("active");
            back.contains(edge.as_str()) || (active && !gone.contains(edge.as_str()))
        })
        .filter_map(|row| text(row, "node"))
        .collect();
    let made = overlay.created_edges().into_iter();
    held.extend(
        made.filter(|edge| edge.from == place && edge.relation == CONTAINS)
            .map(|edge| edge.to),
    );
    for id in held {
        let Some(node) = find(graph, overlay, &id)? else {
            continue;
        };
        let named = node.properties.get(MEMBER).and_then(|l| l.get("locator"));
        let stands =
            restoring(overlay, &id) || (node.lifecycle == "active" && !overlay.archiving(&id));
        if stands && node.merged_into.is_none() && named.and_then(Value::as_str) == Some(address) {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

/// Whether an edit waiting to sync takes node `id` up again.
fn restoring(overlay: &Overlay, id: &str) -> bool {
    overlay
        .open_changes()
        .flat_map(Change::ops)
        .any(|op| matches!(op, ChangeOp::UnarchiveNode { id: back, .. } if back == id))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every address keeper refuses is refused with the reason, and none of
    /// the sentences holds the address or a secret's value.
    #[test]
    fn an_address_no_node_may_have_is_refused_by_the_rule_it_breaks() {
        for (address, said) in [
            ("", "needs an address"),
            ("   ", "needs an address"),
            ("http://example.org/a", "begins with https://"),
            ("example.org/a", "begins with https://"),
            ("s3://bucket/key", "begins with https://"),
            ("https://me:hunter2@host.example/", "before its @"),
            ("https://me@host.example/", "before its @"),
            (
                "https://host.example/?access_token=hunter2",
                "“access_token”",
            ),
            ("https://host.example/#x=1&Password=hunter2", "“password”"),
            ("https://host.example/?%74oken=hunter2", "“token”"),
            (
                "https://host.example/?a=1;my-api-key=hunter2",
                "“my-api-key”",
            ),
            ("https://host.example/a b", "a space is %20"),
            ("harbor notes", "a space is %20"),
            ("https://host.example/zażółć", "a space is %20"),
            ("https://host.example/a=b", "a space is %20"),
            ("https://host.example/?q=a@b", "a space is %20"),
            ("https://host.example/?next=/a?b[]=1", "a space is %20"),
            ("https:///a", "names no site"),
            ("https://%41.example/", "names no site"),
            ("https://host.example/#/settings", "encoded or not"),
            ("https://host.example/?filter[]=1", "encoded or not"),
            ("https://host.example/?a=1&filter%5B%5D=1", "encoded or not"),
        ] {
            let refused = web_page(address).expect_err(address);
            assert!(refused.contains(said), "{address}: {refused}");
            assert!(!refused.contains("hunter2"), "{address}: {refused}");
            assert!(address.trim().is_empty() || !refused.contains(address));
        }
        let long = format!("https://host.example/{}", "a".repeat(MAX_LOCATOR_BYTES));
        assert!(web_page(&long).expect_err("long").contains("too long"));
    }

    /// What a sentence tells a person to write is taken then.
    #[test]
    fn an_address_encoded_as_told_is_taken() {
        for address in [
            "https://host.example/a%20b",
            "https://host.example/a%3Db",
            "https://host.example/?q=a%40b",
            "https://host.example/?next=/a?b%5B%5D=1",
        ] {
            web_page(address).expect(address);
        }
    }

    /// An address stands as it was given, and its envelope is the contract's.
    #[test]
    fn a_web_page_s_locator_is_its_address_and_no_more() {
        for address in [
            "https://example.org",
            "https://example.org/a?b=c#d",
            "HTTPS://Example.org:8443/a/?utm_source=x&tokens=2",
            "https://[2001:db8::1]/za%C5%BC",
        ] {
            let made = web_page(&format!(" {address}\n")).expect(address);
            assert_eq!(made["locator"], address);
            assert_eq!(made["kind"], "https");
            assert_eq!(made["management"], "external");
            assert_eq!(made["version"], Value::Null);
            locator::check(&made).expect("the contract's");
            let properties = Map::from_iter([(MEMBER.to_owned(), made)]);
            assert!(outside(&properties));
        }
        let own = json!({"kind": "internal", "locator": "files:tgdrive/x"});
        assert!(!outside(&Map::from_iter([(MEMBER.to_owned(), own)])));
        assert!(!outside(&Map::new()));
    }
    /// Where the domain takes them, a program's address stands as it was given
    /// under its own kind, and a web page's is a web page's still.
    #[test]
    fn a_program_s_locator_is_its_address_where_the_domain_takes_one() {
        for address in [
            "obsidian://open?vault=a%20b&file=%27c%27;d",
            "zotero:select/items/1",
            "things:///show?id=today#part",
            "ab://%3Cc%40example.com%3E",
        ] {
            let made = named(&format!(" {address}\n"), true).expect(address);
            assert_eq!(
                (&made["kind"], &made["locator"]),
                (&json!(PROGRAM), &json!(address))
            );
            locator::check(&made).expect("the contract's");
            assert!(outside_kind(&made));
            assert_eq!(named(address, false).expect_err(address), WEB_ALONE);
        }
        for programs in [true, false] {
            let page = named("https://example.org/a", programs).expect("a page");
            assert_eq!(page["kind"], "https");
        }
    }

    /// A program's address is refused by the rule it breaks as a page's is, and
    /// only a scheme of the contract's own list is ever named.
    #[test]
    fn a_program_s_address_is_refused_by_the_rule_it_breaks() {
        for (address, said) in [
            ("", "needs an address"),
            ("obsidian:", "needs an address"),
            ("Obsidian://open", "small letters"),
            ("obsidian://open?vault=a b", "a space is %20"),
            ("obsidian://open?vault='a'", "a space is %20"),
            ("obsidian://me@host/", "a space is %20"),
            ("obsidian://a#b=1#c=2", "a space is %20"),
            ("obsidian://me:hunter2@host/", "before its @"),
            ("obsidian://me:hunter2%40host/", "before its @"),
            ("sip:me:hunter2%40host", "before its @"),
            ("obsidian://a?token=hunter2", "“token”"),
            ("obsidian://a#b=1&%74oken=hunter2", "“token”"),
            ("ab://c/d;api_key=hunter2", "“api_key”"),
            ("ab:password=hunter2", "“password”"),
            ("ab:me:hunter2,token=x", "in one of its names"),
            (
                "ab://c/run%20-p%20hunter2%20--token=x",
                "in one of its names",
            ),
            (
                "https://host.example/?me:hunter2,token=x",
                "in one of its names",
            ),
            ("ab:c:d=1", "encoded or not"),
            ("obsidian://open?vault=a#Heading%201", "after its ? or #"),
            ("ab://c?d/e=1", "encoded or not"),
            ("javascript:alert(1)", "“javascript:” cannot be added"),
            ("JavaScript:alert(1)", "“javascript:” cannot be added"),
            ("keeper://d/tgdrive/node/a", "“keeper:” cannot be added"),
            (
                "dev.tgorka.keeper:/oauth/callback?code=a",
                "“dev.tgorka.keeper:” cannot",
            ),
            ("s3://bucket/key", "“s3:” cannot be added"),
            ("http://example.org/a", "begins with https://"),
            ("https://host.example/?token=hunter2", "“token”"),
            ("example.org/a", "a place in a program"),
            ("harbor notes", "a space is %20"),
        ] {
            let refused = named(address, true).expect_err(address);
            assert!(refused.contains(said), "{address}: {refused}");
            assert!(!refused.contains("hunter2"), "{address}: {refused}");
            assert!(address.is_empty() || !refused.contains(address));
        }
        let long = format!("ab:{}", "c".repeat(MAX_PROGRAM_BYTES + 1));
        assert!(named(&long, true).expect_err("long").contains("2048"));
    }

    /// Every program's address of the contract's vectors is kept or refused here
    /// as it is there, and without the domain's word none is kept.
    #[test]
    fn a_program_s_address_goes_by_the_contract_s_vectors() {
        const CORPUS: &str = include_str!("../../../../syncular/knowledge-graph.vectors.json");
        let corpus: Value = serde_json::from_str(CORPUS).expect("corpus");
        let mut kept = 0;
        for vector in corpus["locators"].as_array().expect("locators") {
            let envelope: Value =
                serde_json::from_str(vector["json"].as_str().expect("json")).expect("an envelope");
            let Some(address) = envelope["locator"].as_str() else {
                continue;
            };
            // `web_page` takes the space around what a person typed.
            if envelope["kind"] != PROGRAM
                || address.contains("{FILL}")
                || address != address.trim()
            {
                continue;
            }
            let ok = locator::check_address(PROGRAM, address).is_ok();
            let made = named(address, true);
            let program = made.as_ref().is_ok_and(|made| made["kind"] == PROGRAM);
            assert_eq!(program, ok, "{address}: {made:?}");
            let without = named(address, false);
            assert!(
                without.is_err() || address.starts_with("https://"),
                "{address}"
            );
            kept += u32::from(ok);
        }
        assert!(kept > 10, "{kept}");
    }
}
