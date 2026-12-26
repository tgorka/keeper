//! Where the companion window's page may take it (CO/AD-8, E01-REQ-13).
//!
//! It stays on the window's origin (scheme, host and port), or on `about:`
//! and a `blob:` of that origin. An http(s) address elsewhere is refused
//! here, and [`crate::companion_process::clicks`] says what becomes of it.
//! Everything else (`keeper:`, `file:`, `data:`, `javascript:`, …) is refused.
//!
//! Pure, so a table proves it; the window applies the verdict.

use url::Url;

/// What becomes of a navigation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// The window goes there.
    Stay,
    /// Refused here: a web address off the window's origin.
    Leaves,
    /// Refused.
    Refuse,
}

pub(crate) fn is_web(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
}

/// Whether `url` is on `origin`: the same scheme, host and port.
pub(crate) fn same_origin(url: &Url, origin: &Url) -> bool {
    is_web(url) && url.origin() == origin.origin()
}

/// The verdict on the page navigating to `to` in a window on `origin`.
pub(crate) fn navigation(to: &Url, origin: &Url) -> Verdict {
    match to.scheme() {
        "about" => Verdict::Stay,
        // A `blob:` address's origin is that of the address inside it.
        "blob" if to.origin() == origin.origin() => Verdict::Stay,
        _ if same_origin(to, origin) => Verdict::Stay,
        _ if is_web(to) => Verdict::Leaves,
        _ => Verdict::Refuse,
    }
}

/// How the window gets to an address keeper sends it to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Way {
    /// It is there.
    There,
    /// Move the loaded client there in place.
    Navigate,
    /// Load it: another document.
    Load,
    /// Load an empty page and then it: the page is that document already, so
    /// going there would change only the fragment, which the companion
    /// server's client reads once, when the document loads.
    Anew,
}

/// The way from `now` to `to`. `broken`: what is at `now` did not load, or
/// its process ended.
pub(crate) fn way(now: Option<&Url>, to: &Url, broken: bool) -> Way {
    let bare = |url: &Url| {
        let mut url = url.clone();
        url.set_fragment(None);
        url
    };
    match now {
        Some(now) if bare(now) == bare(to) => match to.fragment() {
            None if !broken => Way::There,
            _ => Way::Anew,
        },
        Some(now)
            if !broken
                && same_origin(now, to)
                && now.path() != "/pair"
                // The client's first page sends itself on to a new conversation
                // and would overtake a move in place (measured).
                && now.path() != "/"
                && to.path() != "/pair"
                && to.fragment().is_none() =>
        {
            Way::Navigate
        }
        _ => Way::Load,
    }
}

/// The script that moves a loaded client in place to `to`'s path and query.
pub(crate) fn navigate_script(to: &Url) -> Option<String> {
    let target = &to[url::Position::BeforePath..url::Position::AfterQuery];
    let encoded = serde_json::to_string(target).ok()?;
    Some(format!(
        "(() => {{\n  const to = {encoded};\n  if (location.pathname + location.search !== to) {{\n    history.pushState(null, \"\", to);\n    dispatchEvent(new PopStateEvent(\"popstate\"));\n  }}\n}})();"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).expect(s)
    }

    /// Every navigation row of the matrix, and the near misses of an origin.
    #[test]
    fn navigation_stays_on_the_origin() {
        let origin = url("http://127.0.0.1:3773");
        for (to, verdict) in [
            ("http://127.0.0.1:3773/", Verdict::Stay),
            ("http://127.0.0.1:3773/thread/t1?x=1#y", Verdict::Stay),
            (
                "http://127.0.0.1:3773/linked/env-local/env-remote/t1?connect=true",
                Verdict::Stay,
            ),
            (
                "http://127.0.0.1:3773/linked/env-local/env-remote/t1?connect=true&prompt=hello",
                Verdict::Stay,
            ),
            ("http://127.0.0.1:3773/env-remote/t1", Verdict::Stay),
            ("http://127.0.0.1:3773/pair#token=abc", Verdict::Stay),
            ("about:blank", Verdict::Stay),
            ("about:srcdoc", Verdict::Stay),
            ("blob:http://127.0.0.1:3773/0b3c", Verdict::Stay),
            ("blob:http://example.com/0b3c", Verdict::Refuse),
            ("http://127.0.0.1:3774/", Verdict::Leaves),
            (
                "http://192.168.1.5:3773/linked/env-local/env-remote/t1?connect=true",
                Verdict::Leaves,
            ),
            ("https://127.0.0.1:3773/", Verdict::Leaves),
            ("http://localhost:3773/", Verdict::Leaves),
            ("https://example.com/a", Verdict::Leaves),
            ("t3code://threads/env-remote/t1", Verdict::Refuse),
            ("keeper://view/journey", Verdict::Refuse),
            ("dev.tgorka.keeper://setup", Verdict::Refuse),
            ("file:///etc/passwd", Verdict::Refuse),
            ("data:text/html,<b>x</b>", Verdict::Refuse),
            ("javascript:alert(1)", Verdict::Refuse),
            ("ftp://127.0.0.1:3773/", Verdict::Refuse),
            ("mailto:a@example.com", Verdict::Refuse),
            ("tauri://localhost/index.html", Verdict::Refuse),
        ] {
            assert_eq!(navigation(&url(to), &origin), verdict, "{to}");
        }
    }

    /// Only a fragment apart is the same document, a code in one is read only
    /// by a document that loads, and a loaded client moves between places on
    /// its own origin in place.
    #[test]
    fn a_code_always_gets_a_document_that_loads() {
        let at = |path: &str| url(&format!("http://127.0.0.1:3773{path}"));
        for (now, to, broken, way) in [
            (None, "/pair#token=a", false, Way::Load),
            (None, "/thread/t1", false, Way::Load),
            (Some("/"), "/pair#token=a", false, Way::Load),
            (Some("/"), "/pair", false, Way::Load),
            (Some("/pair"), "/thread/t1", false, Way::Load),
            (Some("/pair"), "/pair#token=a", false, Way::Anew),
            (Some("/pair#token=a"), "/pair#token=b", false, Way::Anew),
            (Some("/pair#token=a"), "/pair#token=a", false, Way::Anew),
            (Some("/pair"), "/pair", false, Way::There),
            (Some("/thread/t1"), "/thread/t2", false, Way::Navigate),
            (Some("/"), "/thread/t1", false, Way::Load),
            (Some("/?new=1"), "/thread/t1", false, Way::Load),
            (Some("/draft/d1"), "/thread/t1", false, Way::Navigate),
            (Some("/thread/t1"), "/", false, Way::Navigate),
            (Some("/thread/t1"), "/thread/t2", true, Way::Load),
            (Some("/thread/t1"), "/thread/t2#m", false, Way::Load),
            (Some("/thread/t1"), "/thread/t1", false, Way::There),
            (Some("/thread/t1#m"), "/thread/t1", false, Way::There),
            (Some("/thread/t1"), "/thread/t1#m", false, Way::Anew),
            (Some("/thread/t1"), "/thread/t1", true, Way::Anew),
            (Some("/new"), "/new?prompt=a", false, Way::Navigate),
            (Some("/new?prompt=a"), "/new?prompt=b", false, Way::Navigate),
            (Some("/new?prompt=a"), "/new?prompt=a", false, Way::There),
            (
                Some("/"),
                "/linked/env-local/env-remote/t1?connect=true",
                false,
                Way::Load,
            ),
            (
                Some("/linked/env-local/env-remote/t1?connect=true"),
                "/linked/env-local/env-remote/t1?connect=true",
                false,
                Way::There,
            ),
            (
                Some("/linked/env-local/env-remote/t1?connect=true"),
                "/linked/env-local/env-remote/t1?connect=true&prompt=hi",
                false,
                Way::Navigate,
            ),
        ] {
            assert_eq!(
                super::way(now.map(at).as_ref(), &at(to), broken),
                way,
                "{now:?} {to} broken={broken}"
            );
        }
        assert_eq!(
            super::way(Some(&url("about:blank")), &at("/thread/t1"), false),
            Way::Load
        );
        assert_eq!(
            super::way(
                Some(&url("http://127.0.0.1:3774/thread/t1")),
                &at("/thread/t2"),
                false,
            ),
            Way::Load
        );
    }

    /// Client-side navigation JSON-encodes path and query with no raw
    /// interpolation.
    #[test]
    fn client_navigation_encodes_path_and_query_safely() {
        let plain = url("http://127.0.0.1:3773/env-1/thread-2?prompt=hi+there");
        let script = navigate_script(&plain).expect("a script");
        assert!(script.contains(r#"const to = "/env-1/thread-2?prompt=hi+there";"#));
        assert!(script.contains(r#"history.pushState(null, "", to);"#));
        assert!(script.contains(r#"dispatchEvent(new PopStateEvent("popstate"));"#));

        let tricky = url("http://127.0.0.1:3773/new?prompt=\";alert(1);//</script>");
        let script = navigate_script(&tricky).expect("a script");
        assert!(!script.contains("\";alert(1)"));
    }
}
