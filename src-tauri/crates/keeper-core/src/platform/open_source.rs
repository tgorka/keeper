//! Which address of the map may leave keeper for another program, and how
//! (graph-modules E07 S2 and S5, D-89, D-93). Pure: this reads no graph, looks at no disk and
//! opens nothing. The shell's `source_open` does what [`step`] says, and only
//! that.
//!
//! - **An address goes by its node's kind and its own scheme**, both named here
//!   ([`way`]). Whatever is not named, and whatever the contract's grammar does
//!   not take, is copied by the person and opened by nobody. A place in a
//!   program ([`locator::PROGRAM`]) goes by whatever scheme the contract admits
//!   for one, and the grammar is asked again each time.
//! - **A file is never opened.** A path is shown in the file manager.
//! - **The person is asked first**, with the whole address, its scheme and who
//!   wrote it ([`step`]). They may allow a scheme on this device ([`Allowed`]);
//!   that counts for what they wrote themselves and for nothing else.
//! - **A web page is none of this**: the webview hands one to the browser.
//!
//! `src/lib/sources/resolvers.ts` offers a press by the same table, and both are
//! held to `open-source-vectors.json`.

use std::collections::BTreeSet;
use std::path::PathBuf;

use keeper_graph_protocol::locator;
use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

/// The scheme a path goes by, in the question and in what is allowed.
const FILE: &str = "file";

/// Who wrote an address, in the words of `graph.view_node` (`written_by`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum SourceWriter {
    Me,
    Person,
    Agent,
    Tool,
}

/// What a node names outside keeper, as `graph.view_node` answers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    pub kind: String,
    pub address: String,
    /// `None`: not known here, which is as good as somebody else.
    pub written_by: Option<SourceWriter>,
}

impl Named {
    /// The node's `locator` in that answer. What it does not say is empty, and
    /// nothing opens that.
    #[must_use]
    pub fn read(locator: &Value) -> Self {
        let text = |key: &str| locator[key].as_str().unwrap_or_default().to_owned();
        Self {
            kind: text("kind"),
            address: text("locator"),
            written_by: SourceWriter::deserialize(&locator["written_by"]).ok(),
        }
    }
}

/// How an address leaves keeper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Way {
    /// A path of this computer: shown in the file manager, never opened.
    Show(PathBuf),
    /// A path, but none of this computer's.
    Elsewhere,
    /// To the program this computer has for addresses of this scheme.
    HandOver(String),
    /// It does not.
    Copy,
}

/// How the `address` of a node of `kind` leaves keeper.
#[must_use]
pub fn way(kind: &str, address: &str) -> Way {
    // A replica holds what the server took, by the rules it had then.
    if locator::check_address(kind, address).is_err() {
        return Way::Copy;
    }
    let schemes: &[&str] = match kind {
        "local_fs" => return path(address),
        // In small letters already, and none that the contract refuses.
        locator::PROGRAM => {
            return match address.split_once(':') {
                Some((scheme, _)) if scheme != locator::OWN_SCHEME => {
                    Way::HandOver(scheme.to_owned())
                }
                _ => Way::Copy,
            }
        }
        "s3" => &["s3"],
        "ssh_fs" => &["sftp"],
        "relational" => &["postgres", "postgresql"],
        _ => &[],
    };
    let scheme = address.split_once("://").map(|(scheme, _)| scheme);
    schemes
        .iter()
        .find(|known| scheme.is_some_and(|scheme| known.eq_ignore_ascii_case(scheme)))
        .map_or(Way::Copy, |known| Way::HandOver((*known).to_owned()))
}

/// A path as a node may name one: `/srv/a`, `file:///srv/a%20b` or, on another
/// computer, `host:/srv/a`. One from somewhere, `~/a` or `a/b`, names no place.
fn path(address: &str) -> Way {
    let Some((scheme, rest)) = address.split_once("://") else {
        return match address {
            // libpq's words are no path.
            _ if address.contains('=') => Way::Copy,
            _ if address.starts_with('/') => Way::Show(PathBuf::from(address)),
            _ => match address.split_once(":/") {
                Some((host, _)) if !host.contains('/') => Way::Elsewhere,
                _ => Way::Copy,
            },
        };
    };
    if !scheme.eq_ignore_ascii_case(FILE) || rest.contains(['?', '#']) {
        return Way::Copy;
    }
    let (host, path) = rest.find('/').map_or((rest, ""), |at| rest.split_at(at));
    match percent_decode_str(path).decode_utf8() {
        _ if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") => Way::Elsewhere,
        // `//host/share` is another computer's to some systems.
        Ok(path) if path.starts_with('/') && !path.starts_with("//") && !path.contains('\0') => {
            Way::Show(PathBuf::from(path.as_ref()))
        }
        _ => Way::Copy,
    }
}

/// The schemes the person allowed on this device: the setting
/// `sources.allowed_schemes`, which never leaves it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Allowed(BTreeSet<String>);

impl Allowed {
    /// What `stored` says; nothing stored, or nothing legible, allows nothing.
    #[must_use]
    pub fn read(stored: Option<&str>) -> Self {
        Self(
            stored
                .and_then(|text| serde_json::from_str(text).ok())
                .unwrap_or_default(),
        )
    }

    /// As the setting keeps it.
    #[must_use]
    pub fn text(&self) -> String {
        serde_json::json!(self.0).to_string()
    }

    pub fn allow(&mut self, scheme: &str) {
        self.0.insert(scheme.to_owned());
    }

    pub fn ask_again(&mut self, scheme: &str) {
        self.0.remove(scheme);
    }
}

/// What the person said to the question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SourceAgreedVm {
    /// The address they saw and agreed to.
    pub address: String,
    /// `Always on this computer`.
    pub always: bool,
}

/// What is asked before an address leaves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SourceQuestionVm {
    /// The whole address.
    pub address: String,
    pub scheme: String,
    /// The program that will open it, as the system calls it; `null` where the
    /// system does not tell. The shell asks for it: nothing here can.
    pub program: Option<String>,
    /// `null`: keeper does not know.
    pub written_by: Option<SourceWriter>,
    /// Whether `Always on this computer` is theirs to tick.
    pub may_always: bool,
}

/// What came of opening a node that stands for something outside keeper.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[ts(export)]
pub enum SourceOpenedVm {
    /// Nothing yet: the person is asked first.
    Asks { question: SourceQuestionVm },
    /// It was handed on, or shown in the file manager. `always`: the person
    /// allows its scheme here, so the next one goes without a question.
    Opened { scheme: String, always: bool },
    /// The path is none of this computer's.
    NotHere,
    /// This computer has no program for addresses of this scheme.
    NoProgram { scheme: String },
    /// keeper opens nothing for such an address.
    Nothing,
}

/// The next step on the way out of what a node names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// There is none: this is the answer.
    Answer(SourceOpenedVm),
    /// Show this path in the file manager, if it is here.
    Show { path: PathBuf, go: Go },
    /// Hand the address over, whole and as it is, to the program for `go.scheme`.
    HandOver { go: Go },
}

/// What the person's word covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Go {
    pub scheme: String,
    /// The scheme goes without a question on this device.
    pub always: bool,
    /// That is new, and is to be kept.
    pub allow: bool,
}

/// What is done now with what a node names, where `allowed` stands on this
/// device and the person `agreed` to something, or has not been asked.
///
/// Their word counts for the address they saw: one that changed meanwhile is
/// asked about anew. `Always` counts for what they wrote themselves.
#[must_use]
pub fn step(named: &Named, allowed: &Allowed, agreed: Option<&SourceAgreedVm>) -> Step {
    let (scheme, path) = match way(&named.kind, &named.address) {
        Way::Copy => return Step::Answer(SourceOpenedVm::Nothing),
        Way::Elsewhere => return Step::Answer(SourceOpenedVm::NotHere),
        Way::Show(path) => (FILE.to_owned(), Some(path)),
        Way::HandOver(scheme) => (scheme, None),
    };
    let mine = named.written_by == Some(SourceWriter::Me);
    let agreed = agreed.filter(|agreed| agreed.address == named.address);
    let allowed = mine && allowed.0.contains(&scheme);
    if agreed.is_none() && !allowed {
        return Step::Answer(SourceOpenedVm::Asks {
            question: SourceQuestionVm {
                address: named.address.clone(),
                scheme,
                program: None,
                written_by: named.written_by,
                may_always: mine,
            },
        });
    }
    let allow = mine && !allowed && agreed.is_some_and(|agreed| agreed.always);
    let go = Go {
        scheme,
        always: allowed || allow,
        allow,
    };
    match path {
        Some(path) => Step::Show { path, go },
        None => Step::HandOver { go },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const VECTORS: &str = include_str!("open-source-vectors.json");

    fn named(kind: &str, address: &str, written_by: Option<SourceWriter>) -> Named {
        Named {
            kind: kind.to_owned(),
            address: address.to_owned(),
            written_by,
        }
    }

    fn agreed(address: &str, always: bool) -> SourceAgreedVm {
        SourceAgreedVm {
            address: address.to_owned(),
            always,
        }
    }

    fn allowing(scheme: &str) -> Allowed {
        let mut allowed = Allowed::default();
        allowed.allow(scheme);
        allowed
    }

    const TIDES: &str = "s3://tides/2026/";

    /// What the webview offers a press for is what may leave here, and nothing
    /// else: a file, a script in an address, and libpq's words never are.
    #[test]
    fn an_address_leaves_by_its_kind_and_its_scheme() {
        let vectors: Vec<Value> = serde_json::from_str(VECTORS).expect("the vectors");
        assert!(vectors.len() > 20);
        for vector in vectors {
            let field = |key: &str| vector[key].as_str().expect("text");
            let opens = match way(field("kind"), field("address")) {
                Way::Show(_) | Way::Elsewhere => "folder",
                Way::HandOver(_) => "program",
                Way::Copy => "copy",
            };
            assert_eq!(opens, field("opens"), "{vector}");
        }
    }

    /// E07-REQ-10: the four schemes, whatever their letters, each named to the
    /// system in small ones; a web page is the webview's.
    #[test]
    fn four_schemes_are_handed_over() {
        for (kind, address, scheme) in [
            ("s3", "S3://Tides/2026/", "s3"),
            ("ssh_fs", "sftp://harbor.example/srv", "sftp"),
            ("relational", "postgres://db.example/berths", "postgres"),
            ("relational", "postgresql://db.example/berths", "postgresql"),
        ] {
            assert_eq!(way(kind, address), Way::HandOver(scheme.to_owned()));
        }
        for kind in locator::KINDS {
            for address in [
                "https://example.org/a",
                "keeper://d/tgdrive/node/a",
                "file:///srv/a",
                "javascript:alert(1)",
                "host=db.example dbname=berths",
            ] {
                assert!(
                    !matches!(way(kind, address), Way::HandOver(_)),
                    "{kind} {address}"
                );
            }
        }
    }

    /// An address the contract would refuse now, with a sign-in in it above all,
    /// goes nowhere, whatever a replica holds.
    #[test]
    fn what_the_contract_refuses_stays() {
        for (kind, address) in [
            ("relational", "postgres://me:hunter2@db.example/berths"),
            (
                "relational",
                "postgres://db.example/berths?password=hunter2",
            ),
            ("s3", "s3://tides/2026?X-Amz-Signature=abc"),
            ("s3", "s3://tides/a b"),
            ("local_fs", "/srv/tide scans"),
            ("local_fs", "//host/share"),
            ("local_fs", "/srv/scans\n/etc"),
        ] {
            assert_eq!(way(kind, address), Way::Copy, "{address}");
        }
    }

    /// E07-REQ-16: a place in a program goes by its own scheme, whole; one that
    /// the contract refuses, however it is written, goes nowhere, also when the
    /// person agreed to it and allowed its scheme.
    #[test]
    fn a_place_in_a_program_goes_by_its_scheme_unless_the_contract_refuses_it() {
        for (address, scheme) in [
            ("obsidian://open?vault=a%20b&file=%27c%27;d", "obsidian"),
            ("zotero:select/items/1", "zotero"),
            ("a1+b-c.d:e", "a1+b-c.d"),
        ] {
            let hands = Way::HandOver(scheme.to_owned());
            assert_eq!(way(locator::PROGRAM, address), hands, "{address}");
            assert_eq!(way("https", address), Way::Copy, "{address}");
            assert_eq!(way("s3", address), Way::Copy, "{address}");
        }
        let refused = locator::REFUSED_SCHEMES
            .iter()
            .flat_map(|scheme| [format!("{scheme}:a"), format!("{scheme}://a/b")])
            .chain(
                [
                    "Obsidian://open",
                    "JaVaScRiPt:a",
                    "java%73cript:a",
                    " obsidian://open",
                    "obsidian://open?vault=a b",
                    "obsidian://open?vault='a'",
                    "obsidian://open?token=1",
                    "obsidian://me:word%40host/",
                    "dev.tgorka.keeper:/oauth/callback?code=a",
                    "open/vault/a",
                    "",
                ]
                .map(str::to_owned),
            );
        for address in refused {
            assert_eq!(way(locator::PROGRAM, &address), Way::Copy, "{address}");
            let scheme = address.split(':').next().unwrap_or_default();
            let node = named(locator::PROGRAM, &address, Some(SourceWriter::Me));
            assert_eq!(
                step(&node, &allowing(scheme), Some(&agreed(&address, true))),
                Step::Answer(SourceOpenedVm::Nothing),
                "{address}"
            );
        }
    }

    /// E07-REQ-08, E07-REQ-09: a path is one of this computer's or it is not, and
    /// it is only ever shown.
    #[test]
    fn a_path_is_shown_and_one_of_another_computer_is_not_here() {
        let shown = |path: &str| Way::Show(PathBuf::from(path));
        for (address, expected) in [
            ("/srv/scans", shown("/srv/scans")),
            ("/srv/tools/tide.sh", shown("/srv/tools/tide.sh")),
            ("file:///srv/tide%20scans", shown("/srv/tide scans")),
            ("FILE://localhost/srv/scans", shown("/srv/scans")),
            ("file://harbor.example/srv", Way::Elsewhere),
            ("harbor.example:/srv/scans", Way::Elsewhere),
            ("scans/2026", Way::Copy),
            ("~/scans", Way::Copy),
            ("scans/2026:/a", Way::Copy),
            ("file:////harbor.example/scans", Way::Copy),
            ("file:///srv/scans?a=b", Way::Copy),
            ("file:///srv/%00", Way::Copy),
            ("file:///srv/%FF", Way::Copy),
        ] {
            assert_eq!(way("local_fs", address), expected, "{address}");
        }
        let gone = named("local_fs", "harbor.example:/srv", Some(SourceWriter::Me));
        assert_eq!(
            step(&gone, &allowing("file"), None),
            Step::Answer(SourceOpenedVm::NotHere)
        );
    }

    /// E07-REQ-11: nothing leaves before the person said so, and the question has
    /// the whole address, its scheme and who wrote it.
    #[test]
    fn the_person_is_asked_first() {
        for written_by in [
            Some(SourceWriter::Me),
            Some(SourceWriter::Person),
            Some(SourceWriter::Agent),
            Some(SourceWriter::Tool),
            None,
        ] {
            let asked = step(&named("s3", TIDES, written_by), &Allowed::default(), None);
            let question = SourceQuestionVm {
                address: TIDES.to_owned(),
                scheme: "s3".to_owned(),
                program: None,
                written_by,
                may_always: written_by == Some(SourceWriter::Me),
            };
            assert_eq!(asked, Step::Answer(SourceOpenedVm::Asks { question }));
        }
        let path = named("local_fs", "/srv/scans", Some(SourceWriter::Me));
        let Step::Answer(SourceOpenedVm::Asks { question }) =
            step(&path, &Allowed::default(), None)
        else {
            panic!("a path is asked about");
        };
        assert_eq!(question.scheme, "file");
    }

    #[test]
    fn a_yes_counts_once_and_for_the_address_they_saw() {
        let tides = named("s3", TIDES, Some(SourceWriter::Agent));
        let none = Allowed::default();
        let go = Go {
            scheme: "s3".to_owned(),
            always: false,
            allow: false,
        };
        let yes = step(&tides, &none, Some(&agreed(TIDES, false)));
        assert_eq!(yes, Step::HandOver { go: go.clone() });
        let path = named("local_fs", "/srv/scans", None);
        assert_eq!(
            step(&path, &none, Some(&agreed("/srv/scans", false))),
            Step::Show {
                path: PathBuf::from("/srv/scans"),
                go: Go {
                    scheme: "file".to_owned(),
                    ..go
                }
            }
        );
        // The node has another address by now: they have not seen that one.
        let other = step(&tides, &none, Some(&agreed("s3://tides/2025/", true)));
        assert!(matches!(
            other,
            Step::Answer(SourceOpenedVm::Asks { question }) if question.address == TIDES
        ));
    }

    /// `Always` is for one scheme, and for what they wrote themselves.
    #[test]
    fn an_allowed_scheme_is_not_asked_about_unless_somebody_else_wrote_it() {
        let mine = named("s3", TIDES, Some(SourceWriter::Me));
        let always = agreed(TIDES, true);
        let Step::HandOver { go } = step(&mine, &Allowed::default(), Some(&always)) else {
            panic!("they agreed");
        };
        assert!(go.allow && go.always);
        let Step::HandOver { go } = step(&mine, &allowing("s3"), None) else {
            panic!("it is allowed");
        };
        assert!(go.always && !go.allow);
        let asks = |step: Step| matches!(step, Step::Answer(SourceOpenedVm::Asks { .. }));
        assert!(asks(step(&mine, &allowing("sftp"), None)));
        for written_by in [
            Some(SourceWriter::Person),
            Some(SourceWriter::Agent),
            Some(SourceWriter::Tool),
            None,
        ] {
            let theirs = named("s3", TIDES, written_by);
            assert!(asks(step(&theirs, &allowing("s3"), None)));
            // Ticked all the same, it is one yes and allows nothing.
            let Step::HandOver { go } = step(&theirs, &allowing("s3"), Some(&always)) else {
                panic!("they agreed");
            };
            assert!(!go.allow && !go.always);
        }
    }

    #[test]
    fn what_is_allowed_is_read_as_it_was_kept_and_a_damaged_list_allows_nothing() {
        let mut allowed = Allowed::read(Some("[\"s3\"]"));
        assert_eq!(allowed, allowing("s3"));
        allowed.allow("file");
        assert_eq!(Allowed::read(Some(&allowed.text())), allowed);
        allowed.ask_again("s3");
        allowed.ask_again("sftp");
        assert_eq!(allowed.text(), "[\"file\"]");
        for damaged in [None, Some(""), Some("[\"s3\""), Some("\"s3\""), Some("[7]")] {
            assert_eq!(Allowed::read(damaged), Allowed::default(), "{damaged:?}");
        }
    }

    /// What `graph.view_node` leaves out, and a word it does not have yet, is
    /// nobody's word.
    #[test]
    fn a_locator_is_read_as_the_graph_answers_it() {
        let read = |written_by: Value| {
            Named::read(&json!({"kind": "s3", "locator": TIDES, "written_by": written_by}))
        };
        assert_eq!(
            read(json!("me")),
            named("s3", TIDES, Some(SourceWriter::Me))
        );
        assert_eq!(read(json!("tool")).written_by, Some(SourceWriter::Tool));
        assert_eq!(read(json!("harbor")).written_by, None);
        assert_eq!(read(Value::Null).written_by, None);
        assert_eq!(Named::read(&Value::Null), named("", "", None));
    }
}
