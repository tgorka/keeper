//! `link_ipc`'s tests: the one listener and its pending target, the resolve
//! step over a real runtime (waiting for the first binding), and the raw
//! string kept for a normalised URL.

use std::sync::{Arc, Mutex};

use keeper_app_api::DomainVm;
use keeper_link_api::{parse, LinkTargetVm};
use keeper_runtime::{AppInfo, LocalDispatcher, Runtime};
use serde_json::json;

use super::{arrive, raw_entry, raw_for, resolve, Delivery, Raw, Sink};

fn target(link: &str) -> LinkTargetVm {
    LinkTargetVm::of(&parse(link).unwrap_or_else(|e| panic!("{link}: {e}")))
}

/// A sink recording what it was sent, answering `ok`.
fn sink(sent: &Arc<Mutex<Vec<LinkTargetVm>>>, ok: bool) -> Sink {
    let sent = Arc::clone(sent);
    Box::new(move |target| {
        sent.lock().expect("sent").push(target.clone());
        ok
    })
}

/// E01-REQ-13: while nothing listens, the latest target is kept and answered
/// on the first `link_listen`, once; then each target goes on the channel.
#[test]
fn the_latest_target_waits_for_the_first_listen() {
    let mut delivery = Delivery::default();
    let latest = target("keeper://view/journey?focus=keeper://d/tgdrive/node/x");
    assert!(!delivery.arrive(target("keeper://view/journey")));
    assert!(!delivery.arrive(latest.clone()));
    let sent = Arc::new(Mutex::new(Vec::new()));
    assert_eq!(
        delivery.listen("main", sink(&sent, true)).expect("main"),
        Some(latest)
    );
    let later = target("keeper://d/tgdrive/node/y");
    assert!(delivery.arrive(later.clone()));
    assert_eq!(*sent.lock().expect("sent"), [later]);
    assert_eq!(
        delivery.listen("main", sink(&sent, true)).expect("main"),
        None,
        "answered once"
    );
}

/// Review (Neon) MED 6: only the main window listens; another window's call
/// is refused and neither drains the pending target nor takes the channel.
#[test]
fn a_window_other_than_main_is_refused_and_takes_nothing() {
    let mut delivery = Delivery::default();
    let pending = target("keeper://view/journey");
    delivery.arrive(pending.clone());
    let stolen = Arc::new(Mutex::new(Vec::new()));
    // A journey window reaches the Core API (journey E02 S4) but never drains
    // an opened link.
    let journey = crate::journey_window::journey_label("keeper://d/tgdrive/node/x");
    for label in ["voice", "print", "quick-capture", "", journey.as_str()] {
        let refused = delivery
            .listen(label, sink(&stolen, true))
            .expect_err("refused");
        assert_eq!(refused.code, "REFUSED", "{label}");
    }
    let sent = Arc::new(Mutex::new(Vec::new()));
    assert_eq!(
        delivery.listen("main", sink(&sent, true)).expect("main"),
        Some(pending)
    );
    delivery.arrive(target("keeper://d/tgdrive/node/x"));
    assert!(stolen.lock().expect("stolen").is_empty());
    assert_eq!(sent.lock().expect("sent").len(), 1);
}

/// A later `link_listen` (a reload) replaces the listener; a send that fails
/// keeps the target pending for the next one.
#[test]
fn a_new_listener_replaces_the_old_and_a_failed_send_falls_back_to_pending() {
    let mut delivery = Delivery::default();
    let old = Arc::new(Mutex::new(Vec::new()));
    let new = Arc::new(Mutex::new(Vec::new()));
    delivery.listen("main", sink(&old, true)).expect("main");
    delivery.listen("main", sink(&new, true)).expect("main");
    assert!(delivery.arrive(target("keeper://view/a")));
    assert!(old.lock().expect("old").is_empty());
    assert_eq!(new.lock().expect("new").len(), 1);

    let failing = Arc::new(Mutex::new(Vec::new()));
    delivery
        .listen("main", sink(&failing, false))
        .expect("main");
    let kept = target("keeper://view/b");
    assert!(!delivery.arrive(kept.clone()));
    // The failed listener is forgotten: the next target is kept too.
    let next = target("keeper://view/c");
    assert!(!delivery.arrive(next.clone()));
    assert_eq!(failing.lock().expect("failing").len(), 1);
    assert_eq!(
        delivery.listen("main", sink(&new, true)).expect("main"),
        Some(next)
    );
}

fn runtime(domains: Vec<DomainVm>) -> LocalDispatcher {
    let info = AppInfo {
        domains,
        ..keeper_daemon::info("test".to_owned(), Vec::new(), Vec::new())
    };
    Runtime::build(
        info,
        vec![keeper_runtime::app_module(), keeper_runtime::link_module()],
    )
    .expect("the composition starts")
    .1
}

fn tgdrive() -> Vec<DomainVm> {
    vec![DomainVm {
        server: "https://hq.example".to_owned(),
        domain: "tgdrive".to_owned(),
    }]
}

/// The resolve step over a real runtime: a bound domain's target carries its
/// server; an unbound one is the module's `unknown_domain`; a refused link
/// is `invalid_link`.
#[tokio::test]
async fn resolve_asks_the_link_module_as_the_person() {
    let local = runtime(tgdrive());
    assert_eq!(
        resolve(&local, "keeper://d/tgdrive/node/x")
            .await
            .expect("resolves"),
        LinkTargetVm {
            server: Some("https://hq.example".to_owned()),
            ..target("keeper://d/tgdrive/node/x")
        }
    );
    let unknown = resolve(&local, "keeper://d/elsewhere/node/x")
        .await
        .expect_err("unknown");
    assert_eq!(
        (unknown.code.as_str(), unknown.reason.as_str()),
        ("NOT_FOUND", "unknown_domain")
    );
    let invalid = resolve(&local, "keeper://d/tgdrive/path/a/../b")
        .await
        .expect_err("refused");
    assert_eq!(invalid.reason, "invalid_link");
}

/// Review (Neon) item 10 b: a link that arrives before the first binding
/// waits for it, then resolves on the runtime the binding made live (not on
/// the start's, which binds no domain), and is delivered.
#[tokio::test]
async fn a_cold_launch_link_waits_for_the_first_binding() {
    let live = Arc::new(Mutex::new(runtime(Vec::new())));
    let (bind, bound) = tokio::sync::oneshot::channel::<()>();
    let delivered = Arc::new(Mutex::new(None));
    let task = {
        let live = Arc::clone(&live);
        let delivered = Arc::clone(&delivered);
        tokio::spawn(async move {
            arrive(
                async { bound.await.is_ok() },
                move || Ok(live.lock().expect("live").clone()),
                "keeper://view/journey?focus=keeper%3A%2F%2Fd%2Ftgdrive%2Fnode%2Fx",
                move |target| {
                    *delivered.lock().expect("delivered") = Some(target);
                    true
                },
            )
            .await
        })
    };
    tokio::task::yield_now().await;
    assert!(delivered.lock().expect("delivered").is_none(), "waiting");
    *live.lock().expect("live") = runtime(tgdrive());
    bind.send(()).expect("bind");
    assert!(
        task.await.expect("no panic").expect("resolved"),
        "sent at once"
    );
    let target = delivered
        .lock()
        .expect("delivered")
        .clone()
        .expect("a target");
    assert_eq!(
        serde_json::to_value(target).expect("json"),
        json!({"kind": "view", "view": "journey",
               "focus": {"kind": "node", "server": "https://hq.example", "domain": "tgdrive", "node": "x"}})
    );

    // Without the wait, the start's runtime answers `unknown_domain` and
    // nothing is delivered.
    let refused = arrive(
        async { true },
        || Ok(runtime(Vec::new())),
        "keeper://d/tgdrive/node/x",
        |_| panic!("nothing is delivered"),
    )
    .await
    .expect_err("unknown");
    assert_eq!(refused.reason, "unknown_domain");
}

/// Review (Neon) LOW 7: the string the OS handed keeper is resolved, not the
/// URL `url::Url` normalised from it: `..` is refused, not collapsed.
#[tokio::test]
async fn the_raw_string_is_resolved_rather_than_the_normalised_url() {
    let raw = "keeper://d/tgdrive/path/a/../b".to_owned();
    let url = url::Url::parse(&raw).expect("parses");
    assert_eq!(url.as_str(), "keeper://d/tgdrive/path/b", "normalised");
    let kept: Vec<(String, Raw)> = ["keeper://view/other", raw.as_str(), "--flag"]
        .into_iter()
        .filter_map(raw_entry)
        .collect();
    assert_eq!(raw_for(&url, kept.iter()), Some(&Raw::Kept(raw.clone())));
    let other = url::Url::parse("keeper://d/tgdrive/path/c").expect("parses");
    assert_eq!(raw_for(&other, kept.iter()), None);

    let local = runtime(tgdrive());
    let refused = resolve(&local, &raw).await.expect_err("refused");
    assert_eq!(refused.reason, "invalid_link");
    let normalised = resolve(&local, url.as_str()).await.expect("resolves");
    assert_eq!(normalised.path.as_deref(), Some("b"));
}

/// Review (Neon re-check) LOW 1A: an argument `url::Url` reads as a keeper
/// URL only after stripping its surrounding whitespace or an inner tab,
/// newline or carriage return is still recorded under that URL, so the raw
/// string — which the grammar refuses — is what is resolved, never the
/// collapsed `a/../` URL.
#[tokio::test]
async fn an_argument_url_trims_is_still_recorded_and_refused() {
    let local = runtime(tgdrive());
    for arg in [
        " keeper://d/tgdrive/path/a/../b ",
        "\tkeeper://d/tgdrive/path/a/../b",
        "keeper://d/tgdrive/path/a/\t../b",
        "keeper://d/tgdrive/path/a/..\n/b",
        "keeper://d/tgdrive/path/a/../\rb",
    ] {
        let url = url::Url::parse(arg).unwrap_or_else(|e| panic!("{arg:?}: {e}"));
        assert_eq!(
            url.as_str(),
            "keeper://d/tgdrive/path/b",
            "{arg:?} normalised"
        );
        let (parsed, kept) = raw_entry(arg).unwrap_or_else(|| panic!("{arg:?} recorded"));
        assert_eq!(parsed, url.as_str());
        assert_eq!(kept, Raw::Kept(arg.to_owned()));
        let entries = [(parsed, kept)];
        let Some(Raw::Kept(link)) = raw_for(&url, entries.iter()) else {
            panic!("{arg:?}: the raw string is what resolves");
        };
        let refused = resolve(&local, link).await.expect_err("refused");
        assert_eq!(refused.reason, "invalid_link", "{arg:?}");
    }
}

/// Review (Neon re-check) LOW 1B: an argument longer than a link may be is
/// refused before any resolve, even though `url::Url` collapses it under the
/// cap and the collapsed URL would resolve.
#[tokio::test]
async fn an_over_long_argument_is_refused_even_when_its_url_fits() {
    let dots = "a/../".repeat(keeper_link_api::MAX_LINK_BYTES / 5 + 1);
    let arg = format!("keeper://d/tgdrive/path/{dots}b");
    assert!(arg.len() > keeper_link_api::MAX_LINK_BYTES);
    let url = url::Url::parse(&arg).expect("parses");
    assert!(url.as_str().len() <= keeper_link_api::MAX_LINK_BYTES);
    let local = runtime(tgdrive());
    assert!(
        resolve(&local, url.as_str()).await.is_ok(),
        "the collapsed URL would resolve"
    );
    let entries: Vec<(String, Raw)> = raw_entry(&arg).into_iter().collect();
    assert_eq!(raw_for(&url, entries.iter()), Some(&Raw::TooLong));
    // Not a keeper URL at all: nothing recorded.
    assert_eq!(raw_entry("--flag"), None);
    assert_eq!(raw_entry("keeper://voice/talk"), None);
}
