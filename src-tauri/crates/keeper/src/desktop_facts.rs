//! The shell's half of `keeper_core::platform::desktop` (Lane L): it reads
//! this process's environment and executable path once and hands them to the
//! pure decisions there. Nothing here decides a sentence or a binding.

use std::sync::LazyLock;

use keeper_core::platform::desktop::{self, Desktop};
use keeper_core::vm::{ChordStyle, DesktopVm, MenuSectionVm, PaletteActionVm};

/// Which desktop family this build is; `None` on a phone.
pub fn desktop() -> Option<Desktop> {
    if !cfg!(desktop) {
        None
    } else if cfg!(target_os = "macos") {
        Some(Desktop::Mac)
    } else {
        Some(Desktop::Linux)
    }
}

/// Whether this process runs from the Nix store (read once).
pub fn nix_install() -> bool {
    static NIX: LazyLock<bool> = LazyLock::new(|| {
        cfg!(target_os = "linux")
            && std::env::current_exe().is_ok_and(|exe| desktop::installed_by_nix(&exe))
    });
    *NIX
}

/// Whether this process's secret store keeps a secret across a reboot: the
/// Mac's Keychain always; Linux only when a Secret Service answered
/// (`linux_secrets`), not the kernel session keyring it falls back to.
fn lasting_secrets() -> bool {
    #[cfg(target_os = "linux")]
    {
        keeper_daemon::linux_secrets::persistent()
    }
    #[cfg(not(target_os = "linux"))]
    {
        true
    }
}

/// The desktop facts written into the webview; `None` on a phone.
pub fn facts() -> Option<DesktopVm> {
    desktop().map(|desktop| desktop::desktop_facts(desktop, nix_install(), lasting_secrets()))
}

/// How this copy takes a new version when it has no in-app updater; `None`
/// where the signed updater runs, and on a phone (its own `release_check`).
pub fn update_how() -> Option<&'static str> {
    desktop().and_then(|desktop| desktop::update_how(desktop, nix_install()))
}

/// Why keeper does not write its own launch-at-login entry here (a Nix
/// install), or `None` where the autostart plugin's switch works.
pub fn launch_at_login_refusal() -> Option<&'static str> {
    desktop().and_then(|desktop| desktop::launch_at_login_refusal(desktop, nix_install()))
}

/// Why the at-rest passphrase cannot be chosen on this desktop, if it cannot.
pub fn passphrase_refusal() -> Option<&'static str> {
    desktop().and_then(|_| desktop::passphrase_refusal(lasting_secrets()))
}

/// How chords are written on this build.
pub fn chord_style() -> ChordStyle {
    match desktop() {
        Some(Desktop::Linux) => ChordStyle::Linux,
        _ => ChordStyle::Apple,
    }
}

/// Rewrite the registry's Mac-written shortcut labels for this build.
pub fn relabel_actions(actions: &mut [PaletteActionVm]) {
    let style = chord_style();
    if style == ChordStyle::Apple {
        return;
    }
    for action in actions {
        if let Some(chord) = action.shortcut.as_mut() {
            *chord = desktop::chord_label(chord, style);
        }
    }
}

/// [`relabel_actions`] over the cheat sheet's sections.
pub fn relabel_sections(sections: &mut [MenuSectionVm]) {
    let style = chord_style();
    if style == ChordStyle::Apple {
        return;
    }
    for item in sections
        .iter_mut()
        .flat_map(|section| section.items.iter_mut())
    {
        if let Some(chord) = item.shortcut.as_mut() {
            *chord = desktop::chord_label(chord, style);
        }
    }
}

/// The Linux graphical session, read once at first use.
#[cfg(target_os = "linux")]
pub fn session() -> &'static desktop::Session {
    static SESSION: LazyLock<desktop::Session> =
        LazyLock::new(|| desktop::Session::from_env(|name| std::env::var(name).ok()));
    &SESSION
}

/// Shape the main window for this session (Linux): no toolkit title bar
/// under a tiling compositor. The 960-pixel minimum stays: it is the
/// layout's floor (`window-minimum.test.ts`), not the Mac's taste.
/// Logged once so a report from the owner's machine says what keeper saw.
#[cfg(target_os = "linux")]
pub fn adapt_main_window(app: &tauri::AppHandle) {
    use tauri::Manager as _;
    let session = session();
    tracing::info!(
        compositor = session.compositor.as_deref().unwrap_or("unknown"),
        wayland = session.wayland,
        tiling = session.tiling,
        nix = nix_install(),
        "desktop: Linux session"
    );
    let Some(window) = app.get_webview_window("main") else {
        tracing::warn!("desktop: main window not found; left as configured");
        return;
    };
    if !session.decorations() {
        if let Err(error) = window.set_decorations(false) {
            tracing::warn!(%error, "desktop: could not drop the title bar under a tiling compositor");
        }
    }
}
