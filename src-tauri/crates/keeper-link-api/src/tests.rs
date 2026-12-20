#![allow(clippy::expect_used, clippy::panic)]

use serde_json::Value;

use super::*;

/// E01-REQ-16: the shared vectors, read from the repository at build.
const VECTORS: &str = include_str!("../../../../syncular/link.vectors.json");

fn vectors() -> Value {
    serde_json::from_str(VECTORS).expect("syncular/link.vectors.json")
}

fn entries<'a>(vectors: &'a Value, group: &str) -> &'a Vec<Value> {
    vectors[group]
        .as_array()
        .unwrap_or_else(|| panic!("the vectors' {group} group"))
}

fn text(entry: &Value, key: &str) -> String {
    entry[key]
        .as_str()
        .unwrap_or_else(|| panic!("{key} of {entry}"))
        .to_owned()
}

/// E01-REQ-10, E01-REQ-16: every accepted link reads as its target.
#[test]
fn every_accepted_vector_reads_as_its_target() {
    let vectors = vectors();
    let accept = entries(&vectors, "accept");
    assert!(
        accept.len() >= 30,
        "the accept group is the hand-written one"
    );
    for entry in accept {
        let link = text(entry, "link");
        let parsed = parse(&link).unwrap_or_else(|e| panic!("{link}: refused ({e})"));
        let target = serde_json::to_value(LinkTargetVm::of(&parsed)).expect("serialises");
        assert_eq!(target, entry["target"], "{link}");
        let new_form = target["kind"] != "app_link";
        assert_eq!(is_new_form(&link), new_form, "{link}");
    }
}

/// E01-REQ-10, E01-REQ-16: every refused link is refused.
#[test]
fn every_refused_vector_is_refused() {
    let vectors = vectors();
    let refuse = entries(&vectors, "refuse");
    assert!(
        refuse.len() >= 40,
        "the refuse group is the hand-written one"
    );
    for entry in refuse {
        let link = text(entry, "link");
        assert!(parse(&link).is_err(), "{link}: {:?}", parse(&link));
    }
}

/// E01-REQ-16: each builder writes its vector's link, and the link reads
/// back as what was built.
#[test]
fn every_builder_vector_is_what_the_builder_writes_and_reads_back() {
    let vectors = vectors();
    for entry in entries(&vectors, "builders") {
        let args = entry["args"].as_array().expect("args");
        let arg = |i: usize| args[i].as_str();
        let first = arg(0).expect("a first argument");
        let built = match entry["builder"].as_str() {
            Some("node_link") => node_link(first, arg(1).expect("an id")),
            Some("path_link") => path_link(first, arg(1).expect("a path")),
            Some("view_link") => view_link(first, arg(1)),
            other => panic!("unknown builder {other:?}"),
        };
        assert_eq!(built, text(entry, "link"), "{entry}");
        let parsed = parse(&built).unwrap_or_else(|e| panic!("{built}: {e}"));
        match (entry["builder"].as_str(), parsed) {
            (Some("node_link"), Link::Resource(Resource::Node { domain, node })) => {
                assert_eq!((domain.as_str(), Some(node.as_str())), (first, arg(1)));
            }
            (Some("path_link"), Link::Resource(Resource::Path { domain, path })) => {
                assert_eq!((domain.as_str(), Some(path.as_str())), (first, arg(1)));
            }
            (Some("view_link"), Link::View { view, focus }) => {
                assert_eq!(view, first);
                let expected = arg(1).map(|f| match parse(f) {
                    Ok(Link::Resource(resource)) => resource,
                    other => panic!("{f}: {other:?}"),
                });
                assert_eq!(focus, expected);
            }
            (builder, parsed) => panic!("{builder:?} built {built}, read as {parsed:?}"),
        }
    }
}

/// A small deterministic generator: no new dependency for a property.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    fn below(&mut self, n: u64) -> usize {
        usize::try_from(self.next() % n).unwrap_or(0)
    }

    /// A non-empty string over every ASCII byte (NUL, the controls, DEL and
    /// the reserved ones included), two- three- and four-byte characters,
    /// U+FFFD and U+FEFF.
    fn string(&mut self) -> String {
        const WIDE: [char; 7] = ['ż', 'é', '€', '日', '\u{1F30A}', '\u{FFFD}', '\u{FEFF}'];
        let len = 1 + self.next() % 12;
        (0..len)
            .map(|_| {
                let pick = self.next();
                if pick.is_multiple_of(4) {
                    WIDE[self.below(7)]
                } else {
                    char::from(u8::try_from(pick % 128).unwrap_or(b'a'))
                }
            })
            .collect()
    }

    /// A domain name: a lowercase letter, then 2 to 55 lowercase letters
    /// and digits.
    fn domain(&mut self) -> String {
        const LETTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyz";
        const TAIL: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
        let mut name = String::from(char::from(LETTERS[self.below(26)]));
        for _ in 0..2 + self.below(54) {
            name.push(char::from(TAIL[self.below(36)]));
        }
        name
    }
}

/// What the grammar refuses in a decoded name.
fn refused_char(c: char) -> bool {
    c.is_ascii_control() || c == '\u{FEFF}'
}

/// E01-REQ-10: `node_link`'s output parses back to its arguments for any
/// domain name and any non-empty id over every byte, exactly when the id
/// holds no control character and no byte-order mark (unreserved bytes
/// verbatim, the rest `%XX` uppercase).
#[test]
fn a_node_link_of_any_id_reads_back_unless_it_holds_a_refused_character() {
    let mut gen = Lcg(0x5eed_1ce5);
    let (mut accepted, mut refused) = (0, 0);
    for _ in 0..5000 {
        let (domain, id) = (gen.domain(), gen.string());
        let link = node_link(&domain, &id);
        assert!(
            link.bytes().all(|b| b.is_ascii_alphanumeric()
                || matches!(b, b'-' | b'.' | b'_' | b'~' | b'%' | b'/' | b':')),
            "{link}"
        );
        let view = view_link("journey", Some(&link));
        if id.chars().any(refused_char) {
            refused += 1;
            assert_eq!(parse(&link), Err(LinkError::Control), "{id:?}");
            assert!(parse(&view).is_err(), "{id:?}");
            continue;
        }
        accepted += 1;
        assert_eq!(
            parse(&link),
            Ok(Link::Resource(Resource::Node {
                domain: domain.clone(),
                node: id.clone()
            })),
            "{domain:?} {id:?}"
        );
        // As a view's focus too.
        assert_eq!(
            parse(&view),
            Ok(Link::View {
                view: "journey".to_owned(),
                focus: Some(Resource::Node { domain, node: id })
            }),
            "{view}"
        );
    }
    assert!(accepted > 1000 && refused > 1000, "{accepted} {refused}");
}

/// A focus never re-enters the grammar: a view nested in a focus as deep as
/// a link may be is refused, not followed.
#[test]
fn a_nested_focus_is_refused_however_deep() {
    let mut link = view_link("v", Some(&node_link("tgdrive", "x")));
    assert!(parse(&link).is_ok(), "one level is a view with a focus");
    let mut depth = 1;
    while link.len() <= MAX_LINK_BYTES {
        let raw = format!("keeper://view/v?focus={link}");
        link = view_link("v", Some(&link));
        depth += 1;
        assert!(parse(&raw).is_err(), "raw, depth {depth}");
        assert!(parse(&link).is_err(), "encoded, depth {depth}");
    }
    assert_eq!(parse(&link), Err(LinkError::TooLong));
    assert_eq!(
        parse(&format!(
            "keeper://d/tgdrive/node/{}",
            "a".repeat(MAX_LINK_BYTES)
        )),
        Err(LinkError::TooLong)
    );
}

/// Each refusal names a kind, never the link.
#[test]
fn a_refusal_says_what_kind_it_is_and_never_the_link() {
    for (link, error) in [
        ("https://x", LinkError::Scheme),
        ("keeper://voice-wake", LinkError::Form),
        ("keeper://d/tgdrive/node/x#f", LinkError::Fragment),
        ("keeper://d/tgdrive/node/x?y", LinkError::Query),
        ("keeper://d//node/x", LinkError::Empty),
        ("keeper://d/tgdrive/node/a b", LinkError::Byte),
        ("keeper://d/tgdrive/node/%zz", LinkError::Escape),
        ("keeper://d/tgdrive/node/%FF", LinkError::Utf8),
        ("keeper://d/tgdrive/path/a/../b", LinkError::Path),
        ("keeper://d/tgdrive/node/%00", LinkError::Control),
        ("keeper://d/tg/node/x", LinkError::Domain),
        ("keeper://view/v?focus=keeper://view/w", LinkError::Focus),
    ] {
        assert_eq!(parse(link), Err(error), "{link}");
        assert!(!error.to_string().contains("://"), "{error}");
    }
}

/// The catalogue: one `read` query of scope `App`, its CLI verb taking the
/// link as a positional value.
#[test]
fn the_catalogue_is_one_read() {
    assert_eq!(OPERATIONS.len(), 1);
    let spec = &OPERATIONS[0];
    assert_eq!(spec.id, RESOLVE);
    assert_eq!(spec.module(), MODULE);
    assert_eq!(spec.effect, Effect::Read);
    assert_eq!(spec.kind, Kind::Query);
    assert_eq!(spec.scope, Scope::App);
    assert_eq!(spec.cli.words, ["link", "resolve"]);
    assert_eq!(spec.cli.positional, ["/link"]);
    let output = (spec.output)().to_value();
    assert_eq!(output["required"], serde_json::json!(["kind"]), "{output}");
}
