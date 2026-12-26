//! The desktop's leave to bring a window up (Wayland's `xdg_activation_v1`):
//! a notice's press comes with a token, and a window that asks to come forward
//! without one is only marked by many compositors, or left where it is.
//!
//! GTK 3 hands the display's startup id over as that token with the next window
//! it gives the focus to (`gdk_wayland_window_focus`, read in 3.24.52), and no
//! safe binding sets it: [`hand_over`] is the one audited
//! `#[allow(unsafe_code)]` function of this concern
//! (`docs/constraints-and-limitations.md`, *Audited unsafe FFI*).

use std::ffi::CString;

/// The longest token taken: compositors give some 40 characters.
const TOKEN_MOST: usize = 512;

/// `token` as GDK takes it; `None` for what is none.
fn token_of(token: &str) -> Option<CString> {
    let plain = token.bytes().all(|byte| byte.is_ascii_graphic());
    if token.is_empty() || token.len() > TOKEN_MOST || !plain {
        return None;
    }
    CString::new(token).ok()
}

/// The next window of keeper's that is given the focus comes up by `token`.
/// Called on the GTK thread. Nothing where the desktop is not Wayland, whose
/// windows come up without one.
#[allow(unsafe_code)]
pub(crate) fn hand_over(token: &str) {
    use gtk::gdk::prelude::DisplayExtManual as _;
    use gtk::glib::translate::ToGlibPtr as _;

    if !gtk::is_initialized_main_thread() {
        return;
    }
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    let Some(token) = token_of(token).filter(|_| display.backend().is_wayland()) else {
        return;
    };
    let display: *mut gtk::gdk::ffi::GdkDisplay = display.to_glib_none().0;
    // SAFETY: `gdk_wayland_display_set_startup_notification_id(GdkDisplay *,
    // const char *)` takes a Wayland display and a NUL-terminated string, and
    // copies the string (`g_strdup`). `display` is GDK's default display, which
    // `backend()` has just said is a `GdkWaylandDisplay` and which GDK keeps
    // for as long as the process runs; `token` outlives the call; and GTK says
    // this is its own thread, which GDK asks for.
    unsafe {
        gdk_wayland_sys::gdk_wayland_display_set_startup_notification_id(
            display.cast(),
            token.as_ptr(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_token_is_handed_over() {
        assert!(token_of("8d2f0b8e-51a1-4f7c-9f0d-5f1f6a0d1c2e").is_some());
        let long = "x".repeat(TOKEN_MOST + 1);
        for none in ["", "a b", "a\0b", "a\n", "é", long.as_str()] {
            assert!(token_of(none).is_none(), "{none:?}");
        }
        // Off GTK's thread it does nothing.
        hand_over("token");
    }
}
