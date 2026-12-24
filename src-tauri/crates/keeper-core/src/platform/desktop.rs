//! How a desktop build speaks and behaves where macOS and Linux differ (Lane L:
//! keeper on Linux, nixarchy / Omarchy under Hyprland).
//!
//! Every decision here is pure: the shell reads the environment, the
//! executable's path and the tray's presence, and asks this module what they
//! mean. `keeper-core` itself gains no `cfg(target_os)` (AD-26).

use std::path::Path;

use crate::vm::{ChordStyle, DesktopVm};

/// Which desktop family this build is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Desktop {
    /// macOS: ⌘ shortcuts, Finder, the signed in-app updater.
    Mac,
    /// Linux (any distribution, any compositor).
    Linux,
}

/// A Linux graphical session as keeper sees it at start.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Session {
    /// The windows are Wayland surfaces (not XWayland): `WAYLAND_DISPLAY` is
    /// set and GDK was not forced to X11.
    pub wayland: bool,
    /// The compositor tiles windows and draws no title bars of its own
    /// (Hyprland, sway, niri, river).
    pub tiling: bool,
    /// The compositor's name as the session states it, for the log.
    pub compositor: Option<String>,
}

/// Compositors that tile and leave window decorations to nobody.
const TILING: [&str; 4] = ["hyprland", "sway", "niri", "river"];

impl Session {
    /// Read the session from its environment variables. `get` answers one
    /// variable, `None` when unset or empty.
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Self {
        let set = |name: &str| get(name).filter(|value| !value.trim().is_empty());
        let forced_x11 = set("GDK_BACKEND").is_some_and(|backend| {
            backend
                .split(',')
                .next()
                .is_some_and(|first| first.trim() == "x11")
        });
        let wayland = !forced_x11
            && (set("WAYLAND_DISPLAY").is_some()
                || set("XDG_SESSION_TYPE").is_some_and(|kind| kind == "wayland"));
        let compositor = if set("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
            Some("Hyprland".to_owned())
        } else if set("SWAYSOCK").is_some() {
            Some("sway".to_owned())
        } else if set("NIRI_SOCKET").is_some() {
            Some("niri".to_owned())
        } else {
            set("XDG_CURRENT_DESKTOP").map(|desktop| {
                desktop
                    .split(':')
                    .next()
                    .unwrap_or(desktop.as_str())
                    .to_owned()
            })
        };
        let tiling = compositor
            .as_deref()
            .is_some_and(|name| TILING.contains(&name.to_ascii_lowercase().as_str()));
        Self {
            wayland,
            tiling,
            compositor,
        }
    }

    /// Whether keeper's windows carry the toolkit's title bar. A tiling
    /// compositor gives every window its place and size and draws no frame;
    /// the GTK title bar would be a band of dead chrome inside each tile, so
    /// keeper asks for none there. Everywhere else the window keeps its
    /// normal decorations.
    pub fn decorations(&self) -> bool {
        !self.tiling
    }

    /// Whether an OS-global shortcut can be registered in this session, and
    /// if not, the sentence Settings › Shortcuts shows. keeper's global
    /// shortcuts are X11 key grabs; under Wayland a grab through XWayland
    /// registers without error and then never fires while a Wayland window
    /// has focus, so keeper does not register one at all and says so rather
    /// than show a shortcut that silently does nothing.
    pub fn global_shortcuts(&self) -> Result<(), String> {
        if !self.wayland {
            return Ok(());
        }
        let bind = if self.compositor.as_deref() == Some("Hyprland") {
            " Bind a key to `keeper` in your Hyprland config instead (a second launch brings the open window forward)."
        } else {
            " Bind a key to `keeper` in your compositor instead (a second launch brings the open window forward)."
        };
        Err(format!(
            "Global shortcuts are not available on this Wayland desktop: keeper's shortcut \
             would register and never fire.{bind}"
        ))
    }

    /// Wayland refusal for the pinned companion conversation shortcut (story
    /// 2.3, C2-REQ-07): explains how to bind `keeper keeper://companion/pinned`
    /// in the compositor instead of registering a dead X11 grab.
    pub fn pinned_global_shortcut(&self) -> Result<(), String> {
        if !self.wayland {
            return Ok(());
        }
        let bind = if self.compositor.as_deref() == Some("Hyprland") {
            " Bind a key to `keeper keeper://companion/pinned` in your Hyprland config instead."
        } else {
            " Bind a key to `keeper keeper://companion/pinned` in your compositor config instead."
        };
        Err(format!(
            "Global shortcuts are not available on this Wayland desktop: keeper's shortcut \
             would register and never fire.{bind}"
        ))
    }
}

/// Whether this executable was installed by Nix: it runs from the read-only
/// Nix store, which no updater can write to.
pub fn installed_by_nix(executable: &Path) -> bool {
    executable.starts_with("/nix/store")
}

/// How a Nix-installed keeper learns about and takes a new version.
const NIX_UPDATE_HOW: &str =
    "update it through Nix: `nix flake update keeper`, then rebuild your system";

/// About's line on a Nix install, in place of the in-app updater.
const NIX_UPDATES: &str = "This copy of keeper was installed by Nix into the read-only Nix \
     store, so it cannot update itself. Check for updates tells you when a new version is out; \
     update it through Nix (`nix flake update keeper`, then rebuild).";

/// How a keeper unpacked from the Linux release tarball takes a new version.
const TARBALL_UPDATE_HOW: &str = "download its Linux tarball from the release page on GitHub \
     and unpack it in place of this copy";

/// About's line on a tarball install: the Linux release carries no updater
/// artifacts (`tauri.linux.conf.json` turns them off), so nothing could be
/// downloaded and installed in place.
const TARBALL_UPDATES: &str = "This copy of keeper was unpacked from the Linux release \
     tarball, which has no in-app updater. Check for updates tells you when a new version is \
     out; download its tarball from the release page and unpack it in place of this copy.";

/// How a desktop without the signed in-app updater takes a new version — the
/// end of Check for updates' "is available —" sentence. `None` where the
/// updater runs: only the Mac's release carries updater artifacts, so every
/// Linux copy (Nix or tarball) checks the release and is told how instead.
pub fn update_how(desktop: Desktop, nix: bool) -> Option<&'static str> {
    match desktop {
        Desktop::Mac => None,
        Desktop::Linux if nix => Some(NIX_UPDATE_HOW),
        Desktop::Linux => Some(TARBALL_UPDATE_HOW),
    }
}

/// Why a Nix install has no launch-at-login switch, and what starts it at
/// login instead. The autostart plugin writes the running executable's path,
/// which under Nix is the unwrapped binary inside one store generation: it
/// would start without the wrapper's environment (TLS, GStreamer, schemas)
/// and disappear at the next garbage collection.
const NIX_LAUNCH_AT_LOGIN: &str = "keeper was installed by Nix, so Nix starts it at login: set \
     `programs.keeper.autostart = true;` in your NixOS configuration and rebuild.";

/// Whether keeper may write its own launch-at-login entry here; `Some`
/// carries the sentence that says why not and what to do instead.
pub fn launch_at_login_refusal(desktop: Desktop, nix: bool) -> Option<&'static str> {
    (desktop == Desktop::Linux && nix).then_some(NIX_LAUNCH_AT_LOGIN)
}

/// A secret whose loss cannot be undone, so it is kept only where it
/// survives a reboot. Every other secret (a session, a token, a pairing) is
/// got back by signing in or pairing again, and may stay in the kernel
/// session keyring while no Secret Service takes it; these two may not:
///
/// - the at-rest passphrase (`store_passphrase/<account>`), the only key to
///   an account's encrypted Matrix stores;
/// - the saved recovery key (`recovery_key/<account>`), which the person
///   ticks "I've saved my recovery key" against.
///
/// The one decision both the secret store's write and the affordances that
/// offer these secrets read: a store that keeps secrets only until logout
/// refuses them with [`LastingSecret::refusal`], and Settings and the key
/// backup dialog offer them only where it does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LastingSecret {
    /// `store_passphrase/<account>`.
    StorePassphrase,
    /// `recovery_key/<account>`.
    RecoveryKey,
}

impl LastingSecret {
    /// Which lasting secret a keychain key holds, if any.
    pub fn of_key(key: &str) -> Option<Self> {
        if key.starts_with(crate::platform::STORE_PASSPHRASE_KEY_PREFIX) {
            Some(Self::StorePassphrase)
        } else if key.starts_with(crate::platform::RECOVERY_KEY_KEY_PREFIX) {
            Some(Self::RecoveryKey)
        } else {
            None
        }
    }

    /// Why this secret is not kept where secrets last only until logout.
    pub fn refusal(self) -> &'static str {
        match self {
            Self::StorePassphrase => PASSPHRASE_NEEDS_A_LASTING_KEYRING,
            Self::RecoveryKey => RECOVERY_KEY_NEEDS_A_LASTING_KEYRING,
        }
    }

    /// The refusal where `lasting_secrets` is false (the store forgets at
    /// logout); `None` where the secret may be kept.
    pub fn refusal_where(self, lasting_secrets: bool) -> Option<&'static str> {
        (!lasting_secrets).then_some(self.refusal())
    }
}

/// Why the at-rest passphrase cannot be chosen where secrets last only until
/// logout: the passphrase is the only key to the encrypted Matrix stores, and
/// the kernel session keyring (the fallback without a Secret Service) forgets
/// it at logout or reboot.
const PASSPHRASE_NEEDS_A_LASTING_KEYRING: &str = "No keyring that survives a reboot answered on \
     this desktop (no Secret Service), so keeper keeps its secrets only until you log out. A \
     passphrase kept there would be lost at logout, and the encrypted Matrix stores with it, so \
     this choice is off here. Run gnome-keyring or KWallet and restart keeper to have it.";

/// Why the recovery key is not saved where secrets last only until logout:
/// a copy that dies at logout is not a saved recovery key.
const RECOVERY_KEY_NEEDS_A_LASTING_KEYRING: &str = "No keyring that survives a reboot answered \
     on this desktop (no Secret Service), so keeper keeps its secrets only until you log out, \
     and a recovery key kept there would be lost. Copy the key and store it somewhere safe. Run \
     gnome-keyring or KWallet and restart keeper to save it here.";

/// Whether the at-rest passphrase may be chosen; `Some` carries the reason
/// it may not. `lasting_secrets` is whether this process's secret store keeps
/// a secret across a reboot (the Mac's Keychain always does).
pub fn passphrase_refusal(lasting_secrets: bool) -> Option<&'static str> {
    LastingSecret::StorePassphrase.refusal_where(lasting_secrets)
}

/// The first-run explanation of the at-rest passphrase, per desktop.
const MAC_ENCRYPTION_EXPLANATION: &str = "Your Matrix session and crypto state can be encrypted \
     at rest with a passphrase. Turning this on generates a passphrase kept only in your \
     Keychain; it applies to every Account you add.";
const LINUX_ENCRYPTION_EXPLANATION: &str = "Your Matrix session and crypto state can be \
     encrypted at rest with a passphrase. Turning this on generates a passphrase kept only in \
     your desktop's keyring; it applies to every Account you add.";

/// What protects `keeper.db` and `archive.db`, which are never
/// passphrase-encrypted (AD-22): the Mac's FileVault, Linux's disk
/// encryption only where the person set one up.
const MAC_STORAGE_HONESTY: &str = "keeper.db and archive.db are not passphrase-encrypted in \
     this version and rely on your Mac's FileVault.";
const LINUX_STORAGE_HONESTY: &str = "keeper.db and archive.db are not passphrase-encrypted in \
     this version and rely on your disk encryption (for example LUKS), if you set it up.";

/// Settings' status line for Matrix stores without a passphrase.
const MAC_STORES_UNENCRYPTED: &str = "Matrix stores are not encrypted — FileVault only.";
const LINUX_STORES_UNENCRYPTED: &str =
    "Matrix stores are not encrypted — disk encryption only, if you set it up.";

/// What closing the window and quitting do on a Mac.
const MAC_CLOSE_AND_QUIT: &str = "Closing the window with ⌘W keeps keeper running in the \
     background: it stays signed in, keeps syncing, and still shows notifications. Quitting \
     with ⌘Q stops syncing and notifications until you open keeper again. keeper never runs a \
     background push service, so it cannot notify you while it is quit.";

/// The same on Linux, where closing the window hides it only while the tray
/// icon is there to bring it back and to quit from ([`close_hides`]).
const LINUX_CLOSE_AND_QUIT: &str = "With the tray icon on, closing the window keeps keeper \
     running in the background: it stays signed in, keeps syncing, and still shows \
     notifications; choose Quit in the tray menu to stop it. With the tray icon off, closing \
     the window quits keeper. Launching keeper again brings an open window forward. keeper \
     never runs a background push service, so it cannot notify you while it is quit.";

/// Where Settings says the at-rest passphrase is kept (the device notes).
const MAC_STORE_PASSPHRASE_NOTE: &str =
    "The passphrase this device's Matrix stores are encrypted with: it is in this machine's Keychain.";
const LINUX_STORE_PASSPHRASE_NOTE: &str = "The passphrase this device's Matrix stores are \
     encrypted with: it is in this machine's keyring (the Secret Service).";

/// What keeps launch at login (the device notes). On Linux the autostart
/// plugin writes an XDG autostart entry in the person's own config; a Nix
/// install has no switch at all, so this note is not shown there.
const MAC_LAUNCH_AT_LOGIN_NOTE: &str =
    "Launch at login: it is a login item macOS keeps for this Mac, not a keeper setting.";
const LINUX_LAUNCH_AT_LOGIN_NOTE: &str = "Launch at login: it is an autostart entry in this \
     machine's desktop settings, not a keeper setting.";

/// The key backup dialog's save control for the recovery key, its done
/// state and its failure, per desktop.
const MAC_RECOVERY_KEY_SAVE: &str = "Save to Keychain";
const MAC_RECOVERY_KEY_SAVED: &str = "Saved to Keychain";
const MAC_RECOVERY_KEY_NOT_SAVED: &str =
    "Couldn't save to Keychain. Copy the key and store it somewhere safe.";
const LINUX_RECOVERY_KEY_SAVE: &str = "Save to keyring";
const LINUX_RECOVERY_KEY_SAVED: &str = "Saved to keyring";
const LINUX_RECOVERY_KEY_NOT_SAVED: &str =
    "Couldn't save to your keyring. Copy the key and store it somewhere safe.";

/// Whether closing the main window hides it (keeper keeps running) or quits.
/// A Mac always hides: the Dock icon and ⌘Q remain. Linux hides only while
/// the tray icon is present, since nothing else could quit a hidden keeper.
pub fn close_hides(desktop: Desktop, tray_present: bool) -> bool {
    match desktop {
        Desktop::Mac => true,
        Desktop::Linux => tray_present,
    }
}

/// The facts a desktop build writes into its webview. `lasting_secrets` is
/// whether this process's secret store survives a reboot.
pub fn desktop_facts(desktop: Desktop, nix: bool, lasting_secrets: bool) -> DesktopVm {
    let launch_at_login = launch_at_login_refusal(desktop, nix).map(str::to_owned);
    let passphrase_refusal = passphrase_refusal(lasting_secrets).map(str::to_owned);
    let recovery_key_refusal = LastingSecret::RecoveryKey
        .refusal_where(lasting_secrets)
        .map(str::to_owned);
    match desktop {
        Desktop::Mac => DesktopVm {
            chord: ChordStyle::Apple,
            reveal_label: "Reveal in Finder".to_owned(),
            close_and_quit: MAC_CLOSE_AND_QUIT.to_owned(),
            updates: None,
            shortcut_not_registered: None,
            launch_at_login,
            encryption_explanation: MAC_ENCRYPTION_EXPLANATION.to_owned(),
            storage_honesty: MAC_STORAGE_HONESTY.to_owned(),
            stores_unencrypted: MAC_STORES_UNENCRYPTED.to_owned(),
            passphrase_refusal,
            store_passphrase_note: MAC_STORE_PASSPHRASE_NOTE.to_owned(),
            launch_at_login_note: MAC_LAUNCH_AT_LOGIN_NOTE.to_owned(),
            recovery_key_save: MAC_RECOVERY_KEY_SAVE.to_owned(),
            recovery_key_saved: MAC_RECOVERY_KEY_SAVED.to_owned(),
            recovery_key_not_saved: MAC_RECOVERY_KEY_NOT_SAVED.to_owned(),
            recovery_key_refusal,
        },
        Desktop::Linux => DesktopVm {
            chord: ChordStyle::Linux,
            reveal_label: "Show in file manager".to_owned(),
            close_and_quit: LINUX_CLOSE_AND_QUIT.to_owned(),
            updates: Some(if nix { NIX_UPDATES } else { TARBALL_UPDATES }.to_owned()),
            shortcut_not_registered: Some(LINUX_SHORTCUT_NOT_REGISTERED.to_owned()),
            launch_at_login,
            encryption_explanation: LINUX_ENCRYPTION_EXPLANATION.to_owned(),
            storage_honesty: LINUX_STORAGE_HONESTY.to_owned(),
            stores_unencrypted: LINUX_STORES_UNENCRYPTED.to_owned(),
            passphrase_refusal,
            store_passphrase_note: LINUX_STORE_PASSPHRASE_NOTE.to_owned(),
            launch_at_login_note: LINUX_LAUNCH_AT_LOGIN_NOTE.to_owned(),
            recovery_key_save: LINUX_RECOVERY_KEY_SAVE.to_owned(),
            recovery_key_saved: LINUX_RECOVERY_KEY_SAVED.to_owned(),
            recovery_key_not_saved: LINUX_RECOVERY_KEY_NOT_SAVED.to_owned(),
            recovery_key_refusal,
        },
    }
}

/// Settings › Shortcuts under a global shortcut Linux did not register.
const LINUX_SHORTCUT_NOT_REGISTERED: &str =
    "This shortcut isn't registered with the desktop right \
     now. Another app may already own it, or this desktop hands out no global shortcuts; reassign \
     it below, or bind a key to `keeper` in your desktop's own settings.";

/// A shortcut as written for `style`. The registry writes every chord the
/// Mac's way (`⌘⌥N`, `⌘⇧F`, `⌘Enter`); on Linux ⌘ becomes Alt and ⌥ beside
/// it becomes Ctrl (⌥ *is* Alt there), ⌃ is Ctrl and ⇧ Shift, spelled out in
/// the order Ctrl, Alt, Shift. A bare key (`E`) is the same everywhere.
pub fn chord_label(chord: &str, style: ChordStyle) -> String {
    if style == ChordStyle::Apple {
        return chord.to_owned();
    }
    let (mut command, mut option, mut control, mut shift) = (false, false, false, false);
    let mut rest = chord;
    loop {
        let mut chars = rest.chars();
        match chars.next() {
            Some('⌘') => command = true,
            Some('⌥') => option = true,
            Some('⌃') => control = true,
            Some('⇧') => shift = true,
            _ => break,
        }
        rest = chars.as_str();
    }
    if !(command || option || control || shift) {
        return chord.to_owned();
    }
    let key = match rest {
        "⌫" => "Backspace",
        "↑" => "Up",
        "↓" => "Down",
        "←" => "Left",
        "→" => "Right",
        "↩" => "Enter",
        other => other,
    };
    let mut parts: Vec<&str> = Vec::with_capacity(4);
    // ⌥ next to ⌘ is Ctrl; ⌥ alone (no app chord uses it) stays Alt.
    if control || (option && command) {
        parts.push("Ctrl");
    }
    if command || option {
        parts.push("Alt");
    }
    if shift {
        parts.push("Shift");
    }
    parts.push(key);
    parts.join("+")
}

/// A soft warning for a global shortcut on Linux: Super belongs to the
/// compositor (Hyprland binds its whole layer to it), so keeper flags it.
pub fn linux_hotkey_conflict(accelerator: &str) -> Option<String> {
    let lower = accelerator.to_ascii_lowercase();
    lower
        .split('+')
        .any(|token| matches!(token, "super" | "meta" | "command" | "cmd"))
        .then(|| {
            "Super belongs to your desktop (Hyprland binds its own shortcuts to it); pick a chord \
             without it."
                .to_owned()
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn session(vars: &[(&str, &str)]) -> Session {
        let vars: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        Session::from_env(|name| vars.get(name).cloned())
    }

    #[test]
    fn hyprland_is_a_tiling_wayland_session_without_decorations_or_global_shortcuts() {
        let s = session(&[
            ("WAYLAND_DISPLAY", "wayland-1"),
            ("HYPRLAND_INSTANCE_SIGNATURE", "abc"),
            ("XDG_CURRENT_DESKTOP", "Hyprland"),
        ]);
        assert!(s.wayland && s.tiling);
        assert!(!s.decorations());
        let refusal = s.global_shortcuts().expect_err("no grabs under Wayland");
        assert!(refusal.contains("Hyprland config"), "{refusal}");
        let pinned = s
            .pinned_global_shortcut()
            .expect_err("no pinned grab under Wayland");
        assert!(
            pinned.contains("keeper keeper://companion/pinned")
                && pinned.contains("Hyprland config"),
            "{pinned}"
        );
    }

    #[test]
    fn a_stacking_desktop_keeps_decorations_and_x11_keeps_global_shortcuts() {
        let gnome_x11 = session(&[
            ("XDG_SESSION_TYPE", "x11"),
            ("XDG_CURRENT_DESKTOP", "GNOME"),
        ]);
        assert!(gnome_x11.decorations());
        assert_eq!(gnome_x11.global_shortcuts(), Ok(()));
        let kde_wayland = session(&[
            ("WAYLAND_DISPLAY", "wayland-0"),
            ("XDG_CURRENT_DESKTOP", "KDE"),
        ]);
        assert!(kde_wayland.decorations());
        assert!(kde_wayland.global_shortcuts().is_err());
    }

    #[test]
    fn gdk_forced_to_x11_is_not_a_wayland_window() {
        let s = session(&[
            ("WAYLAND_DISPLAY", "wayland-1"),
            ("GDK_BACKEND", "x11"),
            ("HYPRLAND_INSTANCE_SIGNATURE", "abc"),
        ]);
        assert!(!s.wayland, "XWayland windows can grab keys");
        assert!(!s.decorations(), "still tiled");
    }

    #[test]
    fn colon_separated_desktops_read_the_first_and_empty_values_are_unset() {
        let s = session(&[
            ("XDG_CURRENT_DESKTOP", "sway:wlroots"),
            ("WAYLAND_DISPLAY", " "),
        ]);
        assert_eq!(s.compositor.as_deref(), Some("sway"));
        assert!(s.tiling);
        assert!(!s.wayland);
    }

    #[test]
    fn nix_store_executables_are_nix_installs() {
        assert!(installed_by_nix(Path::new(
            "/nix/store/abc-keeper-0.13.1/bin/keeper"
        )));
        assert!(!installed_by_nix(Path::new("/usr/bin/keeper")));
        assert!(!installed_by_nix(Path::new("/home/me/nix/store/keeper")));
    }

    #[test]
    fn linux_close_hides_only_with_a_tray() {
        assert!(close_hides(Desktop::Mac, false));
        assert!(close_hides(Desktop::Linux, true));
        assert!(!close_hides(Desktop::Linux, false));
    }

    #[test]
    fn desktop_facts_name_the_file_manager_and_the_updater() {
        let mac = desktop_facts(Desktop::Mac, false, true);
        assert_eq!(mac.chord, ChordStyle::Apple);
        assert_eq!(mac.reveal_label, "Reveal in Finder");
        assert!(mac.updates.is_none());
        let linux = desktop_facts(Desktop::Linux, false, true);
        assert_eq!(linux.reveal_label, "Show in file manager");
        assert!(!linux.close_and_quit.contains('⌘'));
        assert!(linux
            .updates
            .is_some_and(|line| line.contains("tarball") && !line.contains("Nix")));
        let nix = desktop_facts(Desktop::Linux, true, true);
        assert!(nix
            .updates
            .is_some_and(|line| line.contains("nix flake update")));
    }

    #[test]
    fn only_the_mac_runs_the_in_app_updater() {
        // The Linux release carries no updater artifacts, so a tarball copy
        // offering "Download and install" could only fail.
        assert_eq!(update_how(Desktop::Mac, false), None);
        assert!(update_how(Desktop::Linux, false).is_some_and(|how| how.contains("tarball")));
        assert!(update_how(Desktop::Linux, true).is_some_and(|how| how.contains("nix flake")));
    }

    #[test]
    fn a_nix_install_leaves_launch_at_login_to_the_nixos_module() {
        assert_eq!(launch_at_login_refusal(Desktop::Mac, false), None);
        assert_eq!(launch_at_login_refusal(Desktop::Linux, false), None);
        let nix = desktop_facts(Desktop::Linux, true, true);
        assert!(nix
            .launch_at_login
            .is_some_and(|line| line.contains("programs.keeper.autostart")));
    }

    #[test]
    fn linux_security_copy_names_no_mac_protection() {
        let linux = desktop_facts(Desktop::Linux, false, true);
        for line in [
            &linux.encryption_explanation,
            &linux.storage_honesty,
            &linux.stores_unencrypted,
            &linux.store_passphrase_note,
            &linux.launch_at_login_note,
            &linux.recovery_key_save,
            &linux.recovery_key_saved,
            &linux.recovery_key_not_saved,
        ] {
            assert!(
                !line.contains("Keychain")
                    && !line.contains("FileVault")
                    && !line.contains("Mac")
                    && !line.contains("macOS"),
                "{line}"
            );
        }
        let mac = desktop_facts(Desktop::Mac, false, true);
        assert!(mac.storage_honesty.contains("FileVault"));
        assert!(mac.encryption_explanation.contains("Keychain"));
        assert_eq!(mac.recovery_key_save, "Save to Keychain");
        assert_eq!(mac.recovery_key_saved, "Saved to Keychain");
    }

    #[test]
    fn only_the_passphrase_and_the_recovery_key_must_outlive_the_session() {
        use crate::platform::{
            recovery_key_keychain_key, session_keychain_key, store_passphrase_keychain_key,
        };
        assert_eq!(
            LastingSecret::of_key(&store_passphrase_keychain_key("01A")),
            Some(LastingSecret::StorePassphrase)
        );
        assert_eq!(
            LastingSecret::of_key(&recovery_key_keychain_key("01A")),
            Some(LastingSecret::RecoveryKey)
        );
        // Got back by signing in or pairing again: may wait in the session
        // keyring for a Secret Service.
        for key in [
            session_keychain_key("01A"),
            "agents-server/https://hq.example".to_owned(),
            "sync/p1/credential".to_owned(),
        ] {
            assert_eq!(LastingSecret::of_key(&key), None, "{key}");
        }
    }

    #[test]
    fn the_recovery_key_is_not_offered_where_secrets_end_with_the_session() {
        assert_eq!(
            desktop_facts(Desktop::Linux, false, true).recovery_key_refusal,
            None
        );
        let refused = desktop_facts(Desktop::Linux, false, false).recovery_key_refusal;
        assert_eq!(
            refused.as_deref(),
            LastingSecret::RecoveryKey.refusal_where(false)
        );
        assert!(refused.is_some_and(|line| line.contains("somewhere safe")));
        assert_eq!(
            desktop_facts(Desktop::Mac, false, true).recovery_key_refusal,
            None
        );
    }

    #[test]
    fn the_passphrase_is_refused_while_secrets_end_with_the_session() {
        assert_eq!(
            desktop_facts(Desktop::Linux, false, true).passphrase_refusal,
            None
        );
        assert!(desktop_facts(Desktop::Linux, false, false)
            .passphrase_refusal
            .is_some_and(|line| line.contains("Secret Service")));
        assert_eq!(
            desktop_facts(Desktop::Mac, false, true).passphrase_refusal,
            None
        );
    }

    #[test]
    fn chords_move_from_command_to_alt_and_option_to_ctrl_on_linux() {
        let linux = |c: &str| chord_label(c, ChordStyle::Linux);
        assert_eq!(linux("⌘1"), "Alt+1");
        assert_eq!(linux("⌘K"), "Alt+K");
        assert_eq!(linux("⌘⇧F"), "Alt+Shift+F");
        assert_eq!(linux("⌘⌥N"), "Ctrl+Alt+N");
        assert_eq!(linux("⌥⌘↓"), "Ctrl+Alt+Down");
        assert_eq!(linux("⌘⌫"), "Alt+Backspace");
        assert_eq!(linux("⌘Enter"), "Alt+Enter");
        assert_eq!(linux("⌘?"), "Alt+?");
        assert_eq!(linux("E"), "E");
        assert_eq!(chord_label("⌘⌥N", ChordStyle::Apple), "⌘⌥N");
    }

    #[test]
    fn every_linux_label_of_the_registry_is_distinct() {
        // Two Mac chords that collapse onto one Linux chord would make one of
        // them unreachable there: ⌘N (new chat) and ⌘⌥N (new note) are the
        // pair the Ctrl mapping exists for.
        let mut seen: HashMap<String, String> = HashMap::new();
        for action in crate::palette::palette_actions() {
            let Some(mac) = action.shortcut else { continue };
            let label = chord_label(&mac, ChordStyle::Linux);
            if let Some(previous) = seen.insert(label.clone(), mac.clone()) {
                assert_eq!(previous, mac, "{previous} and {mac} both become {label}");
            }
        }
        assert!(seen.len() >= 10, "scan sanity: {} chords", seen.len());
    }

    #[test]
    fn super_is_flagged_on_linux() {
        assert!(linux_hotkey_conflict("Super+Space").is_some());
        assert!(linux_hotkey_conflict("Control+Alt+Space").is_none());
    }
}
