//! The window's process, without a window: its arguments, what it keeps of
//! its size and place, and what its sources may name. What needs a display is
//! `companion_window`'s live tests'.

use std::path::Path;

use super::*;

const PLACED: Geometry = Geometry {
    width: 900,
    height: 700,
    place: Some((-20, 40)),
    maximized: true,
};

/// The arguments say where the web data is and how the window stood, and are
/// read back as they were; an address is no argument, and what is not one of
/// them starts nothing.
#[test]
fn the_arguments_carry_no_address() {
    for (geometry, decorated) in [(None, true), (Some(PLACED), false)] {
        let start = Start {
            web_data: PathBuf::from("/data/companion/window"),
            geometry,
            decorated,
        };
        let arguments = start.arguments();
        assert_eq!(arguments[0], ARGUMENT);
        assert_eq!(Start::read(arguments.into_iter().skip(1)), Some(start));
    }
    let read = |arguments: &[&str]| Start::read(arguments.iter().map(|a| (*a).into()));
    for wrong in [
        &[][..],
        &["--web-data"],
        &["--web-data", "relative"],
        &["--web-data", "/d", "http://127.0.0.1:1/"],
        &["--web-data", "/d", "--geometry", "{}"],
        &["--web-data", "/d", "--url", "http://127.0.0.1:1/"],
    ] {
        assert_eq!(read(wrong), None, "{wrong:?}");
    }
}

/// The process leaves no core dump and cannot be looked into, and that is
/// done before keeper's first word is read.
#[test]
fn the_process_keeps_to_itself() {
    use rustix::process::{getrlimit, Resource};
    keep_to_itself().expect("kept");
    let core = getrlimit(Resource::Core);
    assert_eq!((core.current, core.maximum), (Some(0), Some(0)));
    #[cfg(target_os = "linux")]
    assert_eq!(
        rustix::process::dumpable_behavior().expect("said"),
        rustix::process::DumpableBehavior::NotDumpable
    );
    let source = include_str!("mod.rs");
    let body = &source[source.find("pub fn run_if_asked()").expect("it")..];
    let at = |what: &str| body.find(what).expect("in it");
    assert!(
        at("keep_to_itself()") < at("Start::read(") && at("keep_to_itself()") < at("channel()")
    );
}

/// The name of the web data directory is the data store's identifier where
/// WebKit takes one.
#[test]
fn a_web_data_directory_names_its_data_store() {
    let id = |name: &str| data_store(&Path::new("/data/companion/window").join(name));
    assert_eq!(
        id("000102030405060708090a0b0c0d0eff"),
        Some([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 255])
    );
    for name in [
        "",
        "window",
        "+0102030405060708090a0b0c0d0eff",
        "000102030405060708090A0B0C0D0EFF",
    ] {
        assert_eq!(id(name), None, "{name}");
    }
}

/// Any other start of keeper is not this process's (this test's own
/// arguments are one).
#[test]
fn another_start_of_keeper_is_not_the_windows() {
    assert_eq!(run_if_asked(), None);
}

/// A remembered window has a size a window can have, and its place only
/// while it shows on a screen there is.
#[test]
fn a_remembered_window_shows() {
    let odd = within(Geometry {
        width: 3,
        height: 999_999,
        ..PLACED
    });
    assert_eq!((odd.width, odd.height), (MIN_SIZE.0, MAX_SIZE.1));
    assert_eq!(within(PLACED), PLACED);

    let screens = [(0, 0, 1920, 1080), (1920, 0, 1280, 1024)];
    for (place, there) in [
        ((0, 0), true),
        ((-20, 40), true),
        ((3000, 900), true),
        ((3190, 10), false),
        ((-400, 40), false),
        ((100, 1400), false),
    ] {
        assert_eq!(shows(place, screens.into_iter()), there, "{place:?}");
    }
    assert!(!shows((0, 0), std::iter::empty()));
}

/// A no holds for a while, for that host alone.
#[test]
fn a_refused_host_is_not_asked_about_again_at_once() {
    let mut refused = Refused::default();
    let start = Instant::now();
    refused.add("example.com".to_owned(), start);
    assert!(refused.holds("example.com", start + Duration::from_secs(59)));
    assert!(!refused.holds("example.org", start));
    assert!(!refused.holds("example.com", start + Duration::from_secs(61)));
}

/// After a no every host waits, unless the person clicked something in the page
/// since: each click brings one question, and the host they said no to none.
#[test]
fn after_a_no_each_click_brings_one_question() {
    let start = Instant::now();
    let soon = start + Duration::from_secs(1);
    let mut refused = Refused::default();
    assert!(!refused.waits("example.com", None, start), "the first one");
    refused.asks(None, start);
    refused.said_no("example.com".to_owned(), start);
    assert!(
        refused.waits("example.org", None, soon),
        "by the page itself"
    );
    assert!(refused.waits("example.com", Some("c1"), soon));
    assert!(!refused.waits("example.org", Some("c1"), soon));

    refused.asks(Some("c1"), soon);
    assert!(
        refused.waits("example.net", Some("c1"), soon),
        "the same click"
    );
    refused.said_no("example.org".to_owned(), soon);
    assert!(refused.waits("example.net", Some("c1"), soon));
    assert!(refused.waits("example.net", None, soon));
    assert!(!refused.waits("example.net", Some("c2"), soon), "a new one");
    let later = start + Duration::from_secs(62);
    assert!(!refused.waits("example.org", None, later), "not for ever");

    // After Yes (no refusal recorded), the same click still cannot ask again.
    let mut accepted = Refused::default();
    assert!(!accepted.waits("example.com", Some("c1"), start));
    accepted.asks(Some("c1"), start);
    assert!(
        accepted.waits("example.org", Some("c1"), soon),
        "same click after Yes"
    );
    assert!(
        accepted.waits("example.com", Some("c1"), soon),
        "same click and host after Yes"
    );
    assert!(
        !accepted.waits("example.org", Some("c2"), soon),
        "a new click after Yes"
    );
}

/// keeper's own page is in `inside_linux.rs` alone, which runs one script in it,
/// for its scale, and hands it to nobody.
fn keepers_own_page_is_held_in_one_place(module: &Path) {
    let read = |name: &str| std::fs::read_to_string(module.join(name)).expect(name);
    let inside = read("inside_linux.rs");
    let code: String = inside
        .lines()
        .map(|line| line.split("//").next().unwrap_or_default().trim())
        .collect();
    let runs: Vec<&str> = code.split("evaluate_javascript(").skip(1).collect();
    assert_eq!(runs.len(), 1, "one script");
    assert!(
        runs[0].starts_with("\"devicePixelRatio\",Some(WORLD),"),
        "{}",
        &runs[0][..60]
    );
    for (at, _) in code.match_indices("main.") {
        let used = &code[at + "main.".len()..];
        let known = [
            "parent()",
            "toplevel()",
            "show()",
            "clone()",
            "grab_focus()",
            "scale_factor()",
            "connect_button_press_event(",
            "evaluate_javascript(",
        ];
        assert!(
            known.iter().any(|one| used.starts_with(one)),
            "{}",
            &used[..40]
        );
    }
    for name in ["view_linux.rs", "engine.rs", "keys.rs", "placement.rs"] {
        assert!(
            !read(name).contains("inside::"),
            "{name} knows of the ground"
        );
    }
}

/// This module is the process that holds nothing of keeper's (E01-REQ-13):
/// its sources name no crate of keeper's, no Tauri, no log and no module of
/// the shell but this one, and nothing by which a page could call the program:
/// no listener to its messages, no scheme, and no web context but its own. Its
/// page inside keeper's window rests on that alone (AA/AD-2). And `main`
/// reaches it before anything else.
#[test]
fn the_window_process_holds_nothing_of_keepers() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut read = 0;
    for entry in std::fs::read_dir(src.join("companion_process")).expect("the module") {
        let path = entry.expect("an entry").path();
        let name = path
            .file_name()
            .expect("a name")
            .to_string_lossy()
            .into_owned();
        if !name.ends_with(".rs") || name == "tests.rs" {
            continue;
        }
        read += 1;
        let text = std::fs::read_to_string(&path).expect("read");
        for (at, line) in text.lines().enumerate() {
            let code = line.split("//").next().unwrap_or_default();
            for named in [
                "keeper_",
                "tauri::",
                "tauri_",
                "use tauri",
                "tracing",
                "println!",
                "dbg!",
                "ipc_handler",
                "script_message",
                "uri_scheme",
                "WebContext::default",
                "send_message_to",
                "connect_user_message",
            ] {
                assert!(!code.contains(named), "{name}:{}: {named}", at + 1);
            }
            for (_, after) in code
                .match_indices("crate::")
                .map(|(i, m)| (i, &code[i + m.len()..]))
            {
                assert!(after.starts_with("companion_process"), "{name}:{}", at + 1);
            }
        }
    }
    assert!(read >= 5, "{read}");
    keepers_own_page_is_held_in_one_place(&src.join("companion_process"));

    let main = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../keeper/src/main.rs"),
    )
    .expect("main");
    let body = &main[main.find("fn main() {").expect("main")..];
    let first = body
        .lines()
        .skip(1)
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("//") && !line.starts_with("#["));
    assert_eq!(
        first,
        Some("if let Some(code) = keeper_lib::companion_process::run_if_asked() {")
    );
}
