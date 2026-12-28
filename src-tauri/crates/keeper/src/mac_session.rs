//! Whether this Mac is its person's now: their session is the one on the screen, and the screen is not locked.
//!
//! The window server keeps a small dictionary of each login session, and tells a program its own. That the
//! session is on the screen (`kCGSSessionOnConsoleKey`) is documented: it is not while another person is
//! switched to. That the screen is locked (`CGSSessionScreenIsLocked`) stands in no header; on macOS 27.0 it
//! is there and true for as long as the screen is locked. macOS says it in no documented way.

use std::ffi::c_void;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_foundation::{NSDictionary, NSNumber, NSString};

const ON_SCREEN: &str = "kCGSSessionOnConsoleKey";
const LOCKED: &str = "CGSSessionScreenIsLocked";

type Session = NSDictionary<NSString, AnyObject>;

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGSessionCopyCurrentDictionary() -> *mut c_void;
}

/// Asked anew each time. A program outside any session on the screen, such as one started over the network,
/// has none, and then it is not theirs.
pub fn is_the_persons() -> bool {
    let Some(session) = session() else {
        return false;
    };
    let says = |key: &str| {
        let value = session.objectForKey(&NSString::from_str(key))?;
        Some(value.downcast::<NSNumber>().ok()?.boolValue())
    };
    is_theirs(says(ON_SCREEN), says(LOCKED))
}

/// An unlocked screen has no word about a lock.
fn is_theirs(on_screen: Option<bool>, locked: Option<bool>) -> bool {
    on_screen == Some(true) && locked != Some(true)
}

#[allow(unsafe_code)]
fn session() -> Option<Retained<Session>> {
    // SAFETY: `CGSessionCopyCurrentDictionary(void)` takes nothing, may be called on any thread, and answers
    // NULL or a `CFDictionaryRef` the caller owns (the Copy rule). That is toll-free bridged to an
    // `NSDictionary`, whose keys are strings and whose values are read as objects and checked before use.
    // `from_raw` takes over that one reference and lets it go.
    unsafe { Retained::from_raw(CGSessionCopyCurrentDictionary().cast::<Session>()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_theirs_on_the_screen_and_unlocked_alone() {
        for (on_screen, locked, theirs) in [
            (Some(true), None, true),
            (Some(true), Some(false), true),
            (Some(true), Some(true), false),
            (Some(false), None, false),
            (Some(false), Some(true), false),
            (None, None, false),
        ] {
            assert_eq!(
                is_theirs(on_screen, locked),
                theirs,
                "{on_screen:?} {locked:?}"
            );
        }
        // Whatever this machine answers, it can be asked again and again.
        assert_eq!(is_the_persons(), is_the_persons());
    }
}
