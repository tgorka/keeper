//! Whether this Mac is its person's now: their session is the one on the screen, and the screen is not locked.
//!
//! The window server keeps a small dictionary of each login session, and tells a program its own. That the
//! session is on the screen (`kCGSSessionOnConsoleKey`) is documented: it is not while another person is
//! switched to. That the screen is locked (`CGSSessionScreenIsLocked`) stands in no header; on macOS 27.0 it
//! is there and true for as long as the screen is locked. macOS says it in no documented way. Others report
//! it true also as the screen saver starts or the display goes dark, before a password is asked for.

use objc2::runtime::AnyObject;
use objc2_core_graphics::CGSessionCopyCurrentDictionary;
use objc2_foundation::{NSDictionary, NSNumber, NSString};

const ON_SCREEN: &str = "kCGSSessionOnConsoleKey";
const LOCKED: &str = "CGSSessionScreenIsLocked";

type Session = NSDictionary<NSString, AnyObject>;

/// Asked anew each time. A program outside any session on the screen, such as one started over the network,
/// has none, and then it is not theirs.
#[allow(unsafe_code)]
pub fn is_the_persons() -> bool {
    let Some(session) = CGSessionCopyCurrentDictionary() else {
        return false;
    };
    let session: *const _ = &*session;
    // SAFETY: a `CFDictionary` of Core Foundation objects is toll-free bridged to an `NSDictionary`: the same
    // object, by either name. The window server's keys are strings, and its values are read as any object and
    // asked for their class before use. The reference ends with this call, before `session` is let go.
    is_theirs(unsafe { &*session.cast::<Session>() })
}

/// On the screen has to be said. An unlocked screen has no word about a lock, and a word that cannot be read
/// counts as one.
fn is_theirs(session: &Session) -> bool {
    let says = |key: &str| {
        let value = session.objectForKey(&NSString::from_str(key))?;
        Some(value.downcast::<NSNumber>().ok().map(|yes| yes.boolValue()))
    };
    says(ON_SCREEN) == Some(Some(true)) && matches!(says(LOCKED), None | Some(Some(false)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_theirs_on_the_screen_and_unlocked_alone() {
        let (yes, no) = (NSNumber::new_bool(true), NSNumber::new_bool(false));
        let odd = NSString::from_str("odd");
        let (yes, no, odd): (&AnyObject, &AnyObject, &AnyObject) = (&yes, &no, &odd);
        for (on_screen, locked, theirs) in [
            (Some(yes), None, true),
            (Some(yes), Some(no), true),
            (Some(yes), Some(yes), false),
            (Some(yes), Some(odd), false),
            (Some(no), None, false),
            (Some(odd), None, false),
            (None, None, false),
        ] {
            let keys = [ON_SCREEN, LOCKED].map(NSString::from_str);
            let said: Vec<(&NSString, &AnyObject)> = [(&*keys[0], on_screen), (&*keys[1], locked)]
                .into_iter()
                .filter_map(|(key, value)| Some((key, value?)))
                .collect();
            let (keys, values): (Vec<_>, Vec<_>) = said.into_iter().unzip();
            let session = Session::from_slices(&keys, &values);
            assert_eq!(is_theirs(&session), theirs, "{session:?}");
        }
        // Whatever this machine answers, it can be asked.
        is_the_persons();
    }
}
