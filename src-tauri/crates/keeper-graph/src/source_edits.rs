//! A node that stands for something outside keeper (graph-modules E07 S1,
//! D-83): the address a person gives a new one, and why another is refused.
//!
//! The address is the locator's own text: nothing is added to it and nothing
//! is taken out. What it may be is the contract's grammar
//! ([`locator::check_text`]); here is only said which of its rules an address
//! breaks. No sentence repeats the address: it may hold a secret.

use serde_json::{json, Map, Value};

use super::{find, text, Graph, Overlay, ReadError, CONTAINS};
use crate::protocol::change::{Change, ChangeOp};
use crate::protocol::locator::{
    self, credential_named, CREDENTIAL_PARAMETERS, DSN_PASSWORD_KEYS, MAX_LOCATOR_BYTES, MEMBER,
};

/// Said of an address its place has already: nothing is made, and the answer
/// names the node that stands there.
pub const STANDS: &str = "This address stands here already.";
/// Said where an address is given to what is no page of a place.
pub(crate) const NO_PLACE: &str = "A web page is added to a place: a collection that holds it.";

const EMPTY: &str = "A web page needs an address.";
const NOT_WEB: &str = "Only a web address that begins with https:// can be added.";
const BEFORE_AT: &str = "This address holds a sign-in before its @. Take it out: whoever has \
     this drive could read it.";
const NO_SITE: &str = "This address names no site after its https://.";
const NO_NAME: &str =
    "keeper cannot keep this address: after its ? or # it has a name with a sign \
     that a drive's graph does not take, encoded or not, as in #/settings or ?filter[]=1. If the \
     page opens without that part, add it without.";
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

/// The `$locator` of the web page at `address`, or why no node may have it.
pub(super) fn web_page(address: &str) -> Result<Value, String> {
    let address = address.trim();
    if address.is_empty() {
        return Err(EMPTY.to_owned());
    }
    if address.len() > MAX_LOCATOR_BYTES {
        return Err(format!(
            "This address is too long: {MAX_LOCATOR_BYTES} characters at most."
        ));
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
        } else if let Some(key) = secret(rest) {
            format!(
                "This address holds a sign-in in “{key}”. Take it out: whoever has this drive \
                 could read it."
            )
        } else if !taken(host) {
            NO_SITE.to_owned()
        } else if names(rest).any(|name| !taken(&format!("h/?{name}="))) {
            NO_NAME.to_owned()
        } else {
            BROKEN.to_owned()
        });
    }
    Ok(json!({
        "kind": "https", "management": "external", "locator": address,
        "selector": null, "version": null, "format": null,
    }))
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
        .map(|pair| pair.split('=').next().unwrap_or_default())
}

/// The first of those names that the grammar takes for a credential's.
fn secret(rest: &str) -> Option<String> {
    names(rest).map(decoded).find(|key| {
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
}
