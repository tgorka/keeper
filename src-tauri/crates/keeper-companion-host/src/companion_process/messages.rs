//! What keeper and the companion window's process say to each other
//! (CO/AD-8): two closed lists of messages, one JSON object a line, over the
//! process's standard input and output. Nothing else passes between them. The
//! view inside keeper's own window (AA/AD-2) takes and says the same lists, in
//! one process.
//!
//! An address travels to the window whole (a one-time code sits in the
//! fragment of one) and comes back as a path alone. No `Debug` prints one.

use std::io::BufRead;

use serde::{Deserialize, Serialize};

/// The longest line either side reads: a new conversation's text travels in
/// an address, percent-encoded.
pub(crate) const LINE_MAX: usize = 64 * 1024;
/// The longest path told: longer than any conversation's, whose id may be 512
/// characters and each of them twelve in an address. A page may give itself any.
const PATH_MAX: usize = 8 * 1024;

/// Which appearance the window follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Look {
    Light,
    Dark,
    /// The desktop's, as keeper's own windows do.
    System,
}

/// What keeper tells the window.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ToWindow {
    /// Go to this address. The first one opens the window, and its origin is
    /// the one the window stays on.
    Go {
        url: String,
    },
    /// Come forward.
    Raise {},
    Theme {
        look: Look,
    },
    /// Stand inside keeper's own window, or in a window of one's own. Only the
    /// view in keeper's process can do either: a window of a process of its
    /// own stands where it does.
    Stand {
        inside: bool,
    },
    /// Close, and end.
    Close {},
}

impl std::fmt::Debug for ToWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Go { .. } => "Go",
            Self::Raise {} => "Raise",
            Self::Theme { .. } => "Theme",
            Self::Stand { .. } => "Stand",
            Self::Close {} => "Close",
        })
    }
}

/// The window's size and place, in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Geometry {
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// Where it stands; `None` where a window does not know (Wayland).
    pub(crate) place: Option<(i32, i32)>,
    pub(crate) maximized: bool,
}

/// What the window tells keeper.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum FromWindow {
    /// The window is there.
    Ready {},
    /// It came forward, as it was told to.
    Raised {},
    /// The page stands at this path of the window's origin. Never the query
    /// or the fragment.
    At { path: String },
    /// The page loaded: there is something to see.
    Drawn {},
    /// The page ended, hangs or did not load. Taken somewhere, it is made
    /// again.
    Failed {},
    /// The person pressed a key that leaves the view inside keeper's window,
    /// whose page has the focus by now: to what comes before the view
    /// (`back`), or with the view made smaller (`shrink`).
    Leave { back: bool, shrink: bool },
    /// The person pressed the key for full screen in it.
    FullScreen {},
    /// The window has the focus now, or not. Of the view in keeper's own
    /// process keeper knows it.
    Focus { on: bool },
    /// Open this http(s) address in the browser: the person clicked it, or
    /// said yes to it.
    External { url: String },
    /// The window's size and place now.
    Geometry(Geometry),
    /// The person closed the window; it is hidden and stays ready to show again.
    Hidden {},
    /// The window was ended; the process ends.
    Closed {},
}

impl std::fmt::Debug for FromWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Ready {} => "Ready",
            Self::Raised {} => "Raised",
            Self::At { .. } => "At",
            Self::Drawn {} => "Drawn",
            Self::Failed {} => "Failed",
            Self::Leave { .. } => "Leave",
            Self::FullScreen {} => "FullScreen",
            Self::Focus { .. } => "Focus",
            Self::External { .. } => "External",
            Self::Geometry(_) => "Geometry",
            Self::Hidden {} => "Hidden",
            Self::Closed {} => "Closed",
        })
    }
}

impl FromWindow {
    /// The page stands at `path`; one too long to be a place of the server's
    /// is told as its first page.
    pub(crate) fn at(path: &str) -> Self {
        let path = if path.len() > PATH_MAX { "/" } else { path };
        Self::At {
            path: path.to_owned(),
        }
    }
}

/// `message` as its line, the line's end included; one longer than
/// [`LINE_MAX`] is an error and never written.
pub(crate) fn line(message: &impl Serialize) -> std::io::Result<Vec<u8>> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    if line.len() > LINE_MAX {
        return Err(std::io::Error::other("longer than the other side reads"));
    }
    Ok(line)
}

/// What a line says; an error for one longer than [`LINE_MAX`] or outside the
/// closed list. What follows such a line cannot be trusted.
pub(crate) fn read<T: serde::de::DeserializeOwned>(line: &[u8]) -> std::io::Result<T> {
    if line.len() > LINE_MAX {
        return Err(std::io::Error::other("longer than either side writes"));
    }
    Ok(serde_json::from_slice(line)?)
}

/// The next message of `from`; `None` at its end.
pub(crate) fn next<T: serde::de::DeserializeOwned>(
    from: &mut impl BufRead,
) -> std::io::Result<Option<T>> {
    let mut line = Vec::new();
    let most = LINE_MAX as u64 + 1;
    if std::io::Read::take(&mut *from, most).read_until(b'\n', &mut line)? == 0 {
        return Ok(None);
    }
    read(&line).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The messages as they are written: a change here is a change of the
    /// contract between two processes of one build.
    #[test]
    fn the_messages_are_a_closed_list() {
        let go = ToWindow::Go {
            url: "http://127.0.0.1:1/pair#token=SECRET".to_owned(),
        };
        let written: Vec<String> = [
            &go,
            &ToWindow::Raise {},
            &ToWindow::Theme { look: Look::Dark },
            &ToWindow::Stand { inside: true },
            &ToWindow::Close {},
        ]
        .into_iter()
        .map(|m| String::from_utf8(line(m).expect("written")).expect("UTF-8"))
        .collect();
        assert_eq!(
            written,
            [
                "{\"do\":\"go\",\"url\":\"http://127.0.0.1:1/pair#token=SECRET\"}\n",
                "{\"do\":\"raise\"}\n",
                "{\"do\":\"theme\",\"look\":\"dark\"}\n",
                "{\"do\":\"stand\",\"inside\":true}\n",
                "{\"do\":\"close\"}\n",
            ]
        );
        assert!(!format!("{go:?}").contains("SECRET"));

        let geometry = Geometry {
            width: 1200,
            height: 800,
            place: Some((3, 4)),
            maximized: false,
        };
        for (message, text) in [
            (FromWindow::Ready {}, r#"{"is":"ready"}"#),
            (FromWindow::Raised {}, r#"{"is":"raised"}"#),
            (
                FromWindow::At {
                    path: "/pair".to_owned(),
                },
                r#"{"is":"at","path":"/pair"}"#,
            ),
            (FromWindow::Drawn {}, r#"{"is":"drawn"}"#),
            (FromWindow::Failed {}, r#"{"is":"failed"}"#),
            (
                FromWindow::Leave {
                    back: true,
                    shrink: false,
                },
                r#"{"is":"leave","back":true,"shrink":false}"#,
            ),
            (FromWindow::FullScreen {}, r#"{"is":"full_screen"}"#),
            (
                FromWindow::Focus { on: true },
                r#"{"is":"focus","on":true}"#,
            ),
            (
                FromWindow::External {
                    url: "https://example.com/".to_owned(),
                },
                r#"{"is":"external","url":"https://example.com/"}"#,
            ),
            (
                FromWindow::Geometry(geometry),
                r#"{"is":"geometry","width":1200,"height":800,"place":[3,4],"maximized":false}"#,
            ),
            (FromWindow::Hidden {}, r#"{"is":"hidden"}"#),
            (FromWindow::Closed {}, r#"{"is":"closed"}"#),
        ] {
            let written = line(&message).expect("written");
            assert_eq!(String::from_utf8_lossy(&written).trim_end(), text);
            let read: FromWindow = serde_json::from_str(text).expect("read");
            assert_eq!(read, message);
        }
    }

    /// A line outside the list ends the reading, as an over-long one does; and
    /// the end is the end.
    #[test]
    fn only_the_list_is_read() {
        let first = |text: &str| next::<FromWindow>(&mut std::io::Cursor::new(text.to_owned()));
        for (text, message) in [
            ("{\"is\":\"ready\"}\n", Some(FromWindow::Ready {})),
            ("{\"is\":\"closed\"}", Some(FromWindow::Closed {})),
            ("", None),
        ] {
            assert_eq!(first(text).expect("read"), message);
        }
        for text in [
            "noise\n",
            "\n",
            "{\"is\":\"run\"}\n",
            "{\"is\":\"ready\",\"more\":1}\n",
            &"x".repeat(LINE_MAX + 10),
        ] {
            assert!(first(text).is_err());
        }
    }

    /// Neither side writes what the other does not read: a path of any length
    /// is told, one no server has as the first page.
    #[test]
    fn nothing_is_written_that_is_not_read() {
        let at = |path: &str| FromWindow::At {
            path: path.to_owned(),
        };
        assert_eq!(FromWindow::at("/thread/t1"), at("/thread/t1"));
        // The longest id a conversation can have, each character of it twelve
        // in an address.
        let longest = format!("/{}/{}", "e".repeat(128), "%F0%9F%9A%A2".repeat(512));
        assert_eq!(FromWindow::at(&longest), at(&longest));
        assert_eq!(
            FromWindow::at(&format!("/{}", "x".repeat(200_000))),
            at("/")
        );
        let url = format!("https://example.com/{}", "x".repeat(LINE_MAX));
        assert!(line(&FromWindow::External { url }).is_err());
    }
}
