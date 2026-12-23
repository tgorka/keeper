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

/// The capability file scopes the opener's web links, and nothing else, to the labels
/// `journey_label` makes, on the desktop: nothing of Tauri's core, whose commands take
/// the label of any window.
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
        serde_json::json!([{
            "identifier": "opener:allow-open-url",
            "allow": [{"url": "http://*"}, {"url": "https://*"}, {"url": "mailto:*"}]
        }])
    );
    assert_eq!(
        capability["platforms"],
        serde_json::json!(["macOS", "windows", "linux"])
    );
}

/// A map window closes itself and holds its own close: neither command names a window, and
/// no other window may ask, keeper's app window among them.
#[test]
fn a_map_window_speaks_for_itself_alone() {
    let journey = journey_label(&keeper_link_api::node_link("tgdrive", "n-journal"));
    assert!(itself(&journey).is_ok());
    for label in [
        "main",
        "messages",
        "quick-capture",
        "journey-",
        "journey-x",
        "",
    ] {
        assert!(itself(label).is_err(), "{label}");
    }
    let source = include_str!("journey_window.rs");
    for command in ["fn journey_hold_close(", "fn journey_close("] {
        let body = &source[source.find(command).expect(command)..];
        let body = &body[..body.find("\n}\n").expect("its end")];
        let asks = body.find("itself(webview.label())?;").expect("it asks");
        let does = body.find("HOLDING.").or(body.find(".destroy()"));
        assert!(asks < does.expect("it does something"), "{command}");
        assert!(!body.contains("label: "), "{command} names no window");
    }
    // The system closes the window unless its own page holds that, and a page that loads
    // again, or a window that is gone, holds nothing.
    for line in [
        "tauri::WindowEvent::CloseRequested { api, .. } if HOLDING.say_to(&label) => {",
        "HOLDING.ends(window.label());",
        "HOLDING.ends(&label);",
    ] {
        assert!(source.contains(line), "{line}");
    }
}

/// Who listens hears of its own window alone, the last page of it, and until it is gone:
/// a close held by one map window holds no other's.
#[test]
fn a_page_hears_of_its_own_window() {
    let told = std::sync::Arc::new(Mutex::new(Vec::new()));
    let page = |name: &'static str, there: bool| -> Hears {
        let told = std::sync::Arc::clone(&told);
        Box::new(move || {
            told.lock().expect("told").push(name);
            there
        })
    };
    let take = || std::mem::take(&mut *told.lock().expect("told"));
    let pages = Listening::new();
    assert!(!pages.say_to("journey-a"), "nobody holds it");
    pages.listens("journey-a", page("a", true));
    pages.listens("journey-b", page("b, before it loaded again", true));
    pages.listens("journey-b", page("b", true));
    assert!(pages.say_to("journey-a"));
    assert_eq!(take(), ["a"]);
    assert!(!pages.say_to("main"));
    pages.say_to_all();
    assert_eq!(take(), ["a", "b"]);

    pages.ends("journey-a");
    assert!(!pages.say_to("journey-a"), "the system closes it again");
    pages.listens("journey-b", page("b, gone", false));
    assert!(
        !pages.say_to("journey-b"),
        "a page that is gone holds nothing"
    );
    take();
    pages.say_to_all();
    pages.say_to_all();
    assert_eq!(take(), ["b, gone"], "and is forgotten");
}

/// Security review H1, re-check M1: a journey window navigates only to its
/// own document at this platform's app origin — no port, no credentials —
/// and to the dev server only when a dev build passes it.
#[test]
fn a_journey_window_navigates_only_to_its_document() {
    let parse = |s: &str| url::Url::parse(s).expect(s);
    let dev = parse("http://localhost:1420/");
    let refused_everywhere = [
        "tauri://localhost/index.html",
        "tauri://evil/journey.html",
        "tauri://localhost:8080/journey.html",
        "tauri://user:pw@localhost/journey.html",
        "http://user@tauri.localhost/journey.html",
        "http://tauri.localhost:8080/journey.html",
        "https://example.com/journey.html",
        "http://localhost:1421/journey.html",
        "javascript:alert(1)",
        "data:text/html,<script>1</script>",
        "keeper-hq-file://localhost/tgdrive/e1",
        "file:///etc/passwd",
        "about:blank",
        "http://tauri.localhost/journey.html/../index.html",
    ];
    for origin in [AppOrigin::TauriScheme, AppOrigin::HttpLocalhost] {
        for refused in refused_everywhere {
            assert!(
                !navigation_allowed(&parse(refused), origin, Some(&dev)),
                "{origin:?} {refused}"
            );
        }
        // The dev server only when passed (a dev build), never by default.
        let at_dev = parse("http://localhost:1420/journey.html?link=x");
        assert!(
            navigation_allowed(&at_dev, origin, Some(&dev)),
            "{origin:?}"
        );
        assert!(!navigation_allowed(&at_dev, origin, None), "{origin:?}");
    }
    let tauri = parse("tauri://localhost/journey.html?link=keeper%3A%2F%2Fview%2Fjourney");
    let http = parse("http://tauri.localhost/journey.html?link=x");
    let https = parse("https://tauri.localhost/journey.html?link=x");
    // macOS and Linux: the tauri scheme only.
    assert!(navigation_allowed(&tauri, AppOrigin::TauriScheme, None));
    assert!(!navigation_allowed(&http, AppOrigin::TauriScheme, None));
    assert!(!navigation_allowed(&https, AppOrigin::TauriScheme, None));
    // Windows and Android: plain http on tauri.localhost only (no `use_https_scheme`).
    assert!(navigation_allowed(&http, AppOrigin::HttpLocalhost, None));
    assert!(!navigation_allowed(&https, AppOrigin::HttpLocalhost, None));
    assert!(!navigation_allowed(&tauri, AppOrigin::HttpLocalhost, None));
}

/// This platform's origin is the one its build serves pages from.
#[test]
fn the_app_origin_is_this_platforms() {
    #[cfg(any(windows, target_os = "android"))]
    assert_eq!(APP_ORIGIN, AppOrigin::HttpLocalhost);
    #[cfg(not(any(windows, target_os = "android")))]
    assert_eq!(APP_ORIGIN, AppOrigin::TauriScheme);
}

/// 0.14.2 E04-REQ-01: a standalone file viewer window gets its own distinct
/// `journey-<16 hex>` label and loads `journey.html?link=…&mode=file`,
/// independent from any river window for the same node.
#[test]
fn a_file_window_has_its_own_journey_label_and_mode_query() {
    let (river_label, river_url) = placement_for("tgdrive", "f-2026-0", WindowMode::River);
    let (file_label, file_url) = placement_for("tgdrive", "f-2026-0", WindowMode::File);
    assert!(is_journey_label(&river_label));
    assert!(is_journey_label(&file_label));
    assert_ne!(river_label, file_label);
    assert!(!river_url.contains("mode=file"));
    assert!(file_url.starts_with("journey.html?link="));
    assert!(file_url.ends_with("&mode=file"));
    assert_eq!(WindowMode::parse(None).expect("default"), WindowMode::River);
    assert_eq!(
        WindowMode::parse(Some("river")).expect("river"),
        WindowMode::River
    );
    assert_eq!(
        WindowMode::parse(Some("file")).expect("file"),
        WindowMode::File
    );
    let bad = WindowMode::parse(Some("popup")).expect_err("unknown mode refused");
    assert_eq!(bad.code, "INVALID_ARGUMENT");
    assert_eq!(bad.reason, "invalid_window_mode");
}
