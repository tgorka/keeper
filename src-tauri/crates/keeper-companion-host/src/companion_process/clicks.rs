//! Who asked for a web address elsewhere (CO/AD-8, E01-REQ-13): the person,
//! the page by itself, or a frame in it.
//!
//! What the person clicked opens in the browser at once: a click opens one
//! address, and only one that comes soon after it. What the page asks for by
//! itself, later or beyond that is asked of the person first; a frame gets
//! nothing.
//!
//! WebKitGTK says of a navigation whether it came of a person's gesture, and
//! WebKit on macOS does not say; neither says whether it is the page's or a
//! frame's. So `clicks.js` keeps, in a script world the page cannot reach,
//! the last real click in the page's own document and the last address the
//! page itself set out for, and [`verdict`] joins them with what WebKit says.
//!
//! Pure, so a table proves it; the window reads and applies it.

use std::time::{Duration, Instant};

use serde::Deserialize;
use url::Url;

/// The document-start script, and the world it runs in.
pub(crate) const SCRIPT: &str = include_str!("clicks.js");
pub(crate) const WORLD: &str = "keeper";
/// What answers [`Seen`] in that world, and where a new window came from.
pub(crate) const SEEN: &str = "keeperSeen()";
pub(crate) const ORIGIN: &str = "self.origin";

/// How long after a click an address may come that opens without a question:
/// the page may ask its server before it opens a window, or before it sends
/// one it opened empty on.
const CLICK_MS: u64 = 10_000;
/// How long an address the page set out for stands for the navigation WebKit
/// asks about.
const LEFT_MS: u64 = 3_000;

/// The last real click in the page's own document.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct Click {
    id: String,
    ago_ms: u64,
    /// The link it was on.
    href: Option<String>,
}

/// The last address the page itself set out for.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct Left {
    url: String,
    ago_ms: u64,
}

/// What `clicks.js` saw.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct Seen {
    click: Option<Click>,
    left: Option<Left>,
    /// How many frames the page holds.
    frames: u32,
}

impl Seen {
    /// What the person clicked a moment ago, `after` which the page asked,
    /// whatever that click opened: what is asked of them then is not the page's
    /// own idea alone.
    pub(crate) fn clicked(&self, after: Duration) -> Option<&str> {
        let after = u64::try_from(after.as_millis()).unwrap_or(u64::MAX);
        let click = self.click.as_ref();
        let soon = click.filter(|click| click.ago_ms.saturating_add(after) <= CLICK_MS);
        soon.map(|click| click.id.as_str())
    }

    /// From what the script answers, `None` when it did not.
    pub(crate) fn parse(answer: &str) -> Option<Self> {
        serde_json::from_str(answer).ok()
    }
}

/// How the page asks for the address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum How {
    /// The window, or a frame in it, goes there.
    Goes {
        /// A server sent it on.
        redirect: bool,
    },
    /// In a new window: at once, or opened empty and sent there later.
    Opens {
        /// The new window is of the page's own origin, as one a frame of
        /// another origin opens is not; `None` when that was not asked.
        own: Option<bool>,
    },
}

/// A web address the page asks for, off the window's origin.
#[derive(Clone, Debug)]
pub(crate) struct Asked<'a> {
    pub(crate) to: &'a Url,
    pub(crate) how: How,
    /// How long after the page was looked at ([`Seen`]) the address came.
    pub(crate) after: Duration,
    /// WebKit's word that it came of a person's gesture, where it says.
    pub(crate) gesture: Option<bool>,
}

/// What becomes of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// The browser opens it now, for this click, which opens nothing else.
    Browser { click: String },
    /// keeper asks the person first.
    Ask,
    /// It is a frame's, or may be: nothing.
    Nothing,
    /// Where the new window came from decides: ask it ([`ORIGIN`]) and say
    /// it in [`How::Opens`].
    WhoseWindow,
}

/// The clicks that opened the browser, or that the person was asked something
/// for: each does so once, whatever is clicked after it.
#[derive(Default)]
pub(crate) struct Spent(Vec<(String, Instant)>);

impl Spent {
    pub(crate) fn add(&mut self, click: String, now: Instant) {
        // One this old opens nothing any more.
        let stands = Duration::from_millis(2 * CLICK_MS);
        self.0.retain(|(_, at)| now.duration_since(*at) <= stands);
        self.0.push((click, now));
    }

    pub(crate) fn holds(&self, click: &str) -> bool {
        self.0.iter().any(|(spent, _)| spent == click)
    }
}

fn same(a: &str, b: &Url) -> bool {
    Url::parse(a).is_ok_and(|a| a == *b)
}

/// What becomes of `asked`, on a page that `saw`; `spent` are the clicks that
/// opened the browser.
pub(crate) fn verdict(asked: &Asked<'_>, saw: &Seen, spent: &Spent) -> Verdict {
    let after = u64::try_from(asked.after.as_millis()).unwrap_or(u64::MAX);
    let click = saw
        .click
        .as_ref()
        .filter(|click| click.ago_ms.saturating_add(after) <= CLICK_MS)
        .filter(|click| !spent.holds(&click.id));
    let on_link = |click: &&Click| {
        click
            .href
            .as_deref()
            .is_some_and(|href| same(href, asked.to))
    };
    match asked.how {
        How::Goes { redirect } => {
            let clicked = click.filter(|_| asked.gesture != Some(false) && !redirect);
            if let Some(click) = clicked.filter(on_link) {
                return Verdict::Browser {
                    click: click.id.clone(),
                };
            }
            // Sent on by a server, it is another address than the page's own.
            let pages = saw.left.as_ref().is_some_and(|left| {
                left.ago_ms <= LEFT_MS && (redirect || same(&left.url, asked.to))
            });
            if pages || saw.frames == 0 {
                Verdict::Ask
            } else {
                Verdict::Nothing
            }
        }
        How::Opens { own } => {
            // A click on something that is no link (a button) may open one; a
            // click on a link opens what the link says.
            if let Some(click) = click.filter(|click| click.href.is_none() || on_link(click)) {
                // A frame may open one by itself after a click in the page.
                // Where WebKit names no gesture (it forgets one in a second)
                // the window must be the page's, or the link's own.
                if asked.gesture == Some(true)
                    || saw.frames == 0
                    || own == Some(true)
                    || on_link(&click)
                {
                    return Verdict::Browser {
                        click: click.id.clone(),
                    };
                }
                return match (own, asked.gesture) {
                    (None, _) => Verdict::WhoseWindow,
                    // WebKit never says here, and a window without an opener
                    // is of no origin either.
                    (Some(_), None) => Verdict::Ask,
                    (Some(_), Some(_)) => Verdict::Nothing,
                };
            }
            match own {
                _ if saw.frames == 0 => Verdict::Ask,
                None => Verdict::WhoseWindow,
                Some(true) => Verdict::Ask,
                Some(false) => Verdict::Nothing,
            }
        }
    }
}

/// The host keeper names when it asks: with its port when the scheme does
/// not imply it.
pub(crate) fn host(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    }
}

/// keeper's question about an address nobody clicked.
pub(crate) const ASK_TITLE: &str = "Open this in your browser?";
pub(crate) const ASK_YES: &str = "Open";
pub(crate) const ASK_NO: &str = "Not now";

pub(crate) fn ask_text(url: &Url) -> String {
    format!(
        "The page in the companion window wants to open {} in your browser. You did not click a link to it.",
        host(url)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const TO: &str = "https://example.com/a?b=c";
    const OTHER: &str = "http://127.0.0.1:1/thread/t2";

    /// What the page saw: a click so long ago on such a link, the address it
    /// set out for so long ago, its frames.
    fn seen(click: Option<(u64, Option<&str>)>, left: Option<(u64, &str)>, frames: u32) -> Seen {
        Seen {
            click: click.map(|(ago_ms, href)| Click {
                id: "c1".to_owned(),
                ago_ms,
                href: href.map(str::to_owned),
            }),
            left: left.map(|(ago_ms, url)| Left {
                url: url.to_owned(),
                ago_ms,
            }),
            frames,
        }
    }

    fn browser() -> Verdict {
        Verdict::Browser {
            click: "c1".to_owned(),
        }
    }

    /// The address came `after` this many milliseconds; these clicks opened
    /// the browser.
    fn at(how: How, gesture: Option<bool>, saw: &Seen, after: u64, clicks: &[&str]) -> Verdict {
        let mut spent = Spent::default();
        let now = Instant::now();
        clicks
            .iter()
            .for_each(|id| spent.add((*id).to_owned(), now));
        let asked = Asked {
            to: &Url::parse(TO).expect("u"),
            how,
            after: Duration::from_millis(after),
            gesture,
        };
        verdict(&asked, saw, &spent)
    }

    fn of(how: How, gesture: Option<bool>, saw: &Seen, spent: Option<&str>) -> Verdict {
        at(how, gesture, saw, 0, spent.as_slice())
    }

    /// The window's own navigations: only a clicked link opens at once; a
    /// script's, a redirect's and an unrelated click's are asked; a frame's,
    /// or what may be one's, is nothing.
    #[test]
    fn a_navigation_opens_only_the_link_the_person_clicked() {
        let goes = |gesture, saw: &Seen| of(How::Goes { redirect: false }, gesture, saw, None);
        let sent_on = |gesture, saw: &Seen| of(How::Goes { redirect: true }, gesture, saw, None);
        let (yes, no, set_out) = (Some(true), Some(false), Some((9, TO)));
        let clicked = seen(Some((20, Some(TO))), set_out, 0);
        assert_eq!(goes(yes, &clicked), browser(), "a clicked link");
        assert_eq!(goes(None, &clicked), browser(), "WebKit does not say");
        let framed = seen(Some((20, Some(TO))), set_out, 3);
        assert_eq!(goes(yes, &framed), browser(), "beside frames");
        let again = of(How::Goes { redirect: false }, yes, &clicked, Some("c1"));
        assert_eq!(again, Verdict::Ask, "the same click again");

        assert_eq!(goes(no, &seen(None, set_out, 0)), Verdict::Ask, "a script");
        assert_eq!(
            goes(no, &seen(None, set_out, 2)),
            Verdict::Ask,
            "and frames"
        );
        for (case, click) in [
            ("a click long ago", (10_001, Some(TO))),
            ("a click on another link", (20, Some(OTHER))),
            ("a click on no link", (20, None)),
        ] {
            let saw = seen(Some(click), set_out, 0);
            assert_eq!(goes(yes, &saw), Verdict::Ask, "{case}");
        }
        let saw = seen(Some((20, Some(TO))), None, 0);
        assert_eq!(sent_on(yes, &saw), Verdict::Ask, "a redirect to it");
        let saw = seen(Some((20, Some(OTHER))), Some((9, OTHER)), 1);
        assert_eq!(sent_on(yes, &saw), Verdict::Ask, "a redirect, and a frame");

        let framed = seen(None, None, 1);
        assert_eq!(goes(no, &framed), Verdict::Nothing, "a frame by itself");
        assert_eq!(goes(yes, &framed), Verdict::Nothing, "a link in a frame");
        assert_eq!(sent_on(no, &framed), Verdict::Nothing, "a frame sent on");
        let saw = seen(None, Some((9, OTHER)), 1);
        assert_eq!(goes(no, &saw), Verdict::Nothing, "the page went elsewhere");
    }

    /// New windows, at once or handed over later: one per click, on a link to
    /// it or on no link; by itself the page is asked, a frame gets nothing.
    #[test]
    fn a_new_window_opens_for_one_click() {
        let opens = |own, gesture, saw: &Seen| of(How::Opens { own }, gesture, saw, None);
        let (yes, no) = (Some(true), Some(false));
        let button = seen(Some((400, None)), None, 0);
        assert_eq!(opens(None, yes, &button), browser(), "a button");
        let framed = seen(Some((400, None)), None, 2);
        assert_eq!(opens(None, yes, &framed), browser(), "beside frames");
        let link = seen(Some((20, Some(TO))), None, 0);
        assert_eq!(opens(None, yes, &link), browser(), "a link");
        let second = of(How::Opens { own: None }, yes, &button, Some("c1"));
        assert_eq!(second, Verdict::Ask, "a second window for one click");
        let other = seen(Some((20, Some(OTHER))), None, 0);
        assert_eq!(opens(None, yes, &other), Verdict::Ask, "another link");
        assert_eq!(opens(None, no, &button), browser(), "a while after it");
        assert_eq!(opens(None, no, &seen(None, None, 0)), Verdict::Ask);

        let framed = seen(None, None, 1);
        assert_eq!(opens(None, yes, &framed), Verdict::WhoseWindow);
        assert_eq!(opens(yes, yes, &framed), Verdict::Ask, "the page's own");
        assert_eq!(opens(no, yes, &framed), Verdict::Nothing, "a frame's");

        // After a click in the page a frame may open one by itself: what no
        // gesture led to is asked whose it is, unless the click says.
        let beside = seen(Some((400, None)), None, 1);
        let linked = seen(Some((400, Some(TO))), None, 1);
        for gesture in [no, None] {
            assert_eq!(opens(None, gesture, &beside), Verdict::WhoseWindow);
            assert_eq!(opens(yes, gesture, &beside), browser(), "the page's");
            assert_eq!(opens(None, gesture, &linked), browser(), "that link");
        }
        assert_eq!(opens(no, no, &beside), Verdict::Nothing, "a frame's");
        let unsaid = opens(no, None, &beside);
        assert_eq!(unsaid, Verdict::Ask, "or one that has no opener");
    }

    /// A click opens one address, and only one that comes within ten seconds
    /// of it: a later one is asked about, and so is a second, however many
    /// other clicks opened something since.
    #[test]
    fn a_click_opens_one_address_that_comes_soon() {
        let opens = How::Opens { own: None };
        let button = seen(Some((400, None)), None, 0);
        for (after, spent, expected) in [
            (0, &[][..], browser()),
            (9_600, &[], browser()),
            (9_601, &[], Verdict::Ask),
            (110_000, &[], Verdict::Ask),
            (2_000, &["c0", "c2"], browser()),
            (2_000, &["c1", "c2", "c3"], Verdict::Ask),
        ] {
            let verdict = at(opens, Some(true), &button, after, spent);
            assert_eq!(verdict, expected, "{after} {spent:?}");
        }
        for (ago, expected) in [
            (4_000, browser()),
            (10_000, browser()),
            (10_001, Verdict::Ask),
        ] {
            // The page asked its server first, and only then for the window.
            let button = seen(Some((ago, None)), None, 0);
            assert_eq!(of(opens, Some(true), &button, None), expected, "{ago}");
            assert_eq!(of(opens, Some(false), &button, None), expected, "{ago}");
        }
        let link = seen(Some((20, Some(TO))), Some((9, TO)), 0);
        let goes = How::Goes { redirect: false };
        assert_eq!(at(goes, Some(true), &link, 0, &["c1"]), Verdict::Ask);

        let mut spent = Spent::default();
        let now = Instant::now();
        spent.add("old".to_owned(), now);
        spent.add("new".to_owned(), now + Duration::from_secs(60));
        assert!(
            !spent.holds("old") && spent.holds("new"),
            "none is kept for ever"
        );
    }

    /// A click counts for a while, spent or not; without one the page asks by
    /// itself.
    #[test]
    fn a_click_a_moment_ago_is_the_persons() {
        for (ago, after, clicked) in [(20, 0, true), (9_000, 1_000, true), (9_000, 1_001, false)] {
            let saw = seen(Some((ago, None)), None, 0);
            assert_eq!(
                saw.clicked(Duration::from_millis(after)).is_some(),
                clicked,
                "{ago} {after}"
            );
        }
        assert_eq!(seen(None, Some((9, TO)), 0).clicked(Duration::ZERO), None);
    }

    /// What the script answers is read, and nothing else is.
    #[test]
    fn the_scripts_answer_is_read() {
        let answer = r#"{"click":{"id":"1:2","ago_ms":7,"href":null},"left":null,"frames":1}"#;
        let seen = Seen::parse(answer).expect("read");
        assert_eq!((seen.frames, seen.click.map(|c| c.ago_ms)), (1, Some(7)));
        assert_eq!(Seen::parse("undefined"), None);
        assert!(SCRIPT.contains("globalThis.keeperSeen"));
        assert!(
            !SCRIPT.contains("webkit.messageHandlers"),
            "it calls nothing"
        );
    }

    /// The question names the host, as the address spells it, and nothing
    /// more of the address.
    #[test]
    fn the_question_names_the_host() {
        for (url, named) in [
            ("https://example.com/secret?q=1", "example.com"),
            ("https://example.com:8443/", "example.com:8443"),
            ("https://user:pw@example.com/", "example.com"),
            ("https://ex\u{e4}mple.com/", "xn--exmple-cua.com"),
            ("http://[::1]:9/", "[::1]:9"),
        ] {
            let url = Url::parse(url).expect("u");
            assert_eq!(host(&url), named);
            let text = ask_text(&url);
            assert!(text.contains(named) && !text.contains("secret") && !text.contains("pw"));
        }
    }
}
