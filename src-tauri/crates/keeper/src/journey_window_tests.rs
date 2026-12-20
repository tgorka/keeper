use std::cell::RefCell;

use keeper_link_api::{LinkKind, LinkTargetVm};

use super::*;

fn target(kind: LinkKind) -> LinkTargetVm {
    LinkTargetVm {
        kind,
        server: None,
        domain: None,
        node: None,
        path: None,
        view: None,
        focus: None,
    }
}

fn node(domain: &str, id: &str) -> LinkTargetVm {
    LinkTargetVm {
        server: Some("https://hq.example".to_owned()),
        domain: Some(domain.to_owned()),
        node: Some(id.to_owned()),
        ..target(LinkKind::Node)
    }
}

fn view(view: &str, focus: Option<LinkTargetVm>) -> LinkTargetVm {
    LinkTargetVm {
        view: Some(view.to_owned()),
        focus: focus.map(Box::new),
        ..target(LinkKind::View)
    }
}

/// E02-REQ-32: a node's label is `journey-` and 16 hex digits of the
/// sha256 of its canonical link — stable, and one per node.
#[test]
fn a_node_link_names_one_label() {
    let link = keeper_link_api::node_link("tgdrive", "n-journal");
    let label = journey_label(&link);
    assert_eq!(label, journey_label(&link));
    assert!(label.starts_with(JOURNEY_LABEL_PREFIX));
    assert_eq!(label.len(), JOURNEY_LABEL_PREFIX.len() + 16);
    assert!(is_journey_label(&label));
    assert_ne!(
        label,
        journey_label(&keeper_link_api::node_link("tgdrive", "n-notes"))
    );
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(link.as_bytes());
    let hex: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(label, format!("journey-{hex}"));
}

#[test]
fn only_a_journey_label_is_one() {
    assert!(is_journey_label("journey-0123456789abcdef"));
    for label in [
        "journey-",
        "journey-0123456789ABCDEF",
        "journey-0123456789abcde",
        "journey-0123456789abcdef0",
        "journey-0123456789abcdeg",
        "Journey-0123456789abcdef",
        "main",
        "print-0a1b",
        "quick-capture-0123456789abcdef",
        "voice",
    ] {
        assert!(!is_journey_label(label), "{label}");
    }
}

/// E02-REQ-32 › title: control characters stripped, 120 characters at
/// most, `keeper` when nothing is left.
#[test]
fn a_title_is_clean_and_capped() {
    assert_eq!(window_title("Journal"), "keeper · Journal");
    assert_eq!(
        window_title("  Jour\u{0}nal\n\u{7}\u{feff} "),
        "keeper · Journal"
    );
    let long = "é".repeat(500);
    let titled = window_title(&long);
    assert_eq!(titled, format!("keeper · {}", "é".repeat(TITLE_MAX)));
    assert_eq!(window_title(""), "keeper");
    assert_eq!(window_title("\u{1}\u{2}\t \n"), "keeper");
}

/// E02-REQ-32: the journey view with a node focus, and only it.
#[test]
fn only_the_journey_view_with_a_node_focus_opens() {
    let opened = journey_focus(&view("journey", Some(node("tgdrive", "n-journal"))))
        .expect("a journey link");
    assert_eq!(opened, ("tgdrive".to_owned(), "n-journal".to_owned()));
    let path = LinkTargetVm {
        domain: Some("tgdrive".to_owned()),
        path: Some("Notes/Journal".to_owned()),
        ..target(LinkKind::Path)
    };
    for refused in [
        view("journey", None),
        view("graph", Some(node("tgdrive", "n-journal"))),
        view("journey", Some(path)),
        view("journey", Some(target(LinkKind::Node))),
        node("tgdrive", "n-journal"),
        target(LinkKind::AppLink),
    ] {
        let error = journey_focus(&refused).expect_err("refused");
        assert_eq!(error.code, "INVALID_ARGUMENT");
        assert_eq!(error.reason, "not_a_journey_link");
    }
}

/// The window loads `journey.html` with the canonical view link, under the
/// label of the canonical node link.
#[test]
fn a_window_loads_its_view_link() {
    let (label, url) = placement("tgdrive", "n journal/1");
    let node_link = keeper_link_api::node_link("tgdrive", "n journal/1");
    assert_eq!(label, journey_label(&node_link));
    let view_link = keeper_link_api::view_link("journey", Some(&node_link));
    assert_eq!(
        url,
        format!("journey.html?link={}", keeper_link_api::encode(&view_link))
    );
    // The query holds one parameter: every reserved byte of the link is escaped.
    let query = url.trim_start_matches("journey.html?link=");
    assert!(!query.contains(['?', '&', '/', ':', '=', ' ']), "{query}");
}

/// A test's windows: what was built, and what was raised.
#[derive(Default)]
struct Record {
    open: RefCell<Vec<String>>,
    built: RefCell<Vec<(String, String, String)>>,
    raised: RefCell<Vec<String>>,
    fail: Option<String>,
}

impl Windows for Record {
    type Window = String;

    fn find(&self, label: &str) -> Option<String> {
        self.open.borrow().iter().find(|l| *l == label).cloned()
    }

    fn raise(&self, window: &String) {
        self.raised.borrow_mut().push(window.clone());
    }

    fn build(&self, label: &str, url: &str, title: &str) -> Result<String, String> {
        if let Some(error) = &self.fail {
            return Err(error.clone());
        }
        self.built
            .borrow_mut()
            .push((label.to_owned(), url.to_owned(), title.to_owned()));
        self.open.borrow_mut().push(label.to_owned());
        Ok(label.to_owned())
    }
}

/// E02-REQ-32 › reuse: the same node twice builds one window and focuses it
/// on the second call.
#[test]
fn the_same_node_twice_is_one_window_focused() {
    let windows = Record::default();
    let (label, url) = placement("tgdrive", "n-journal");
    let title = window_title("Journal");
    assert_eq!(
        get_or_build(&windows, &label, &url, &title).expect("first"),
        Opened::Opened
    );
    assert_eq!(
        get_or_build(&windows, &label, &url, &title).expect("second"),
        Opened::Focused
    );
    assert_eq!(
        *windows.built.borrow(),
        vec![(label.clone(), url, "keeper · Journal".to_owned())]
    );
    assert_eq!(*windows.raised.borrow(), vec![label]);
    assert_eq!(Opened::Opened.as_str(), "opened");
    assert_eq!(Opened::Focused.as_str(), "focused");
}

#[test]
fn a_window_that_cannot_be_built_is_an_error() {
    let windows = Record {
        fail: Some("no display".to_owned()),
        ..Record::default()
    };
    let error = get_or_build(
        &windows,
        "journey-0123456789abcdef",
        "journey.html",
        "keeper",
    )
    .expect_err("failed");
    assert_eq!(error.code, "INTERNAL");
    assert_eq!(error.reason, "window_failed");
}

/// The capability file scopes `core:default`, and nothing else, to the
/// labels `journey_label` makes, on the desktop.
#[test]
fn the_capability_glob_matches_journey_labels() {
    let capability: serde_json::Value =
        serde_json::from_str(include_str!("../capabilities/journey.json")).expect("json");
    let windows = capability["windows"].as_array().expect("windows");
    assert_eq!(windows.len(), 1);
    let glob = windows[0].as_str().expect("glob");
    assert_eq!(glob, format!("{JOURNEY_LABEL_PREFIX}*"));
    let label = journey_label(&keeper_link_api::node_link("tgdrive", "n-journal"));
    assert!(label.starts_with(glob.trim_end_matches('*')));
    assert_eq!(
        capability["permissions"],
        serde_json::json!(["core:default", "opener:default"])
    );
    assert_eq!(
        capability["platforms"],
        serde_json::json!(["macOS", "windows", "linux"])
    );
}

/// Security review H1: a journey window navigates only to its own
/// document at the app's own origin.
#[test]
fn a_journey_window_navigates_only_to_its_document() {
    let parse = |s: &str| url::Url::parse(s).expect(s);
    let dev = parse("http://localhost:1420/");
    for allowed in [
        "tauri://localhost/journey.html?link=keeper%3A%2F%2Fview%2Fjourney",
        "http://tauri.localhost/journey.html",
        "https://tauri.localhost/journey.html?link=x",
        "http://localhost:1420/journey.html?link=x",
    ] {
        assert!(navigation_allowed(&parse(allowed), Some(&dev)), "{allowed}");
    }
    for refused in [
        "tauri://localhost/index.html",
        "tauri://evil/journey.html",
        "https://example.com/journey.html",
        "http://localhost:1421/journey.html",
        "javascript:alert(1)",
        "data:text/html,<script>1</script>",
        "keeper-hq-file://localhost/tgdrive/e1",
        "file:///etc/passwd",
        "about:blank",
        "http://tauri.localhost/journey.html/../index.html",
    ] {
        assert!(
            !navigation_allowed(&parse(refused), Some(&dev)),
            "{refused}"
        );
    }
    assert!(!navigation_allowed(
        &parse("http://localhost:1420/journey.html"),
        None
    ));
}
