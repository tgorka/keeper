//! What the page may use of the device (WebKitGTK only): the microphone, and
//! reading the clipboard. Nothing else is ever allowed: no camera, no screen,
//! no place, no notification.
//!
//! The person is asked in keeper's own dialog, once for each kind. A yes is
//! kept in the window's web data, so it goes with it when the person
//! disconnects; a no holds for as long as this program runs.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

/// What the person can allow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Microphone,
    Clipboard,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Microphone => "microphone",
            Self::Clipboard => "clipboard",
        }
    }

    pub(crate) fn ask_title(self) -> &'static str {
        match self {
            Self::Microphone => "Let T3 Code use the microphone?",
            Self::Clipboard => "Let T3 Code read the clipboard?",
        }
    }

    pub(crate) fn ask_text(self) -> &'static str {
        match self {
            Self::Microphone => {
                "The T3 Code page asks to record sound with the microphone. \
                 A yes holds until you disconnect the companion."
            }
            Self::Clipboard => {
                "The T3 Code page asks to read what you copied, in any program. \
                 A yes holds until you disconnect the companion."
            }
        }
    }
}

pub(crate) const ASK_YES: &str = "Allow";
pub(crate) const ASK_NO: &str = "Not now";

/// What the person said no to since this program started.
static REFUSED: Mutex<Vec<Kind>> = Mutex::new(Vec::new());

/// What the person said, for one web data.
pub(crate) struct Allowed(PathBuf);

impl Allowed {
    pub(crate) fn new(web_data: &Path) -> Self {
        Self(web_data.join("allowed"))
    }

    /// The person's answer for `kind`; `None` when they were not asked.
    pub(crate) fn said(&self, kind: Kind) -> Option<bool> {
        let kept = std::fs::read_to_string(&self.0).unwrap_or_default();
        if kept.lines().any(|line| line == kind.name()) {
            return Some(true);
        }
        let refused = REFUSED.lock().unwrap_or_else(PoisonError::into_inner);
        refused.contains(&kind).then_some(false)
    }

    pub(crate) fn say(&self, kind: Kind, yes: bool) {
        if !yes {
            let mut refused = REFUSED.lock().unwrap_or_else(PoisonError::into_inner);
            refused.push(kind);
            return;
        }
        let mut kept = std::fs::read_to_string(&self.0).unwrap_or_default();
        kept.push_str(kind.name());
        kept.push('\n');
        // Not kept, it is asked again: no more is lost.
        let _ = std::fs::write(&self.0, kept);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A yes is for one kind and one web data, and outlives the view; a no
    /// is for one kind and as long as the program runs.
    #[test]
    fn a_yes_goes_with_the_web_data_and_a_no_with_the_program() {
        let (one, other) = (
            tempfile::tempdir().expect("dir"),
            tempfile::tempdir().expect("dir"),
        );
        let allowed = Allowed::new(one.path());
        assert_eq!(allowed.said(Kind::Microphone), None);
        allowed.say(Kind::Microphone, true);
        assert_eq!(allowed.said(Kind::Microphone), Some(true));
        assert_eq!(Allowed::new(one.path()).said(Kind::Microphone), Some(true));
        assert_eq!(Allowed::new(other.path()).said(Kind::Microphone), None);

        assert_eq!(allowed.said(Kind::Clipboard), None);
        allowed.say(Kind::Clipboard, false);
        assert_eq!(allowed.said(Kind::Clipboard), Some(false));
        assert_eq!(
            Allowed::new(other.path()).said(Kind::Clipboard),
            Some(false)
        );
        assert_eq!(allowed.said(Kind::Microphone), Some(true));
    }
}
