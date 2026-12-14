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
}

/// Whether this executable was installed by Nix: it runs from the read-only
/// Nix store, which no updater can write to.
pub fn installed_by_nix(executable: &Path) -> bool {
    executable.starts_with("/nix/store")
}

/// How a Nix-installed keeper learns about and takes a new version.
pub const NIX_UPDATE_HOW: &str =
    "update it through Nix: `nix flake update keeper`, then rebuild your system";

/// About's line on a Nix install, in place of the in-app updater.
pub const NIX_UPDATES: &str = "This copy of keeper was installed by Nix into the read-only Nix \
     store, so it cannot update itself. Check for updates tells you when a new version is out; \
     update it through Nix (`nix flake update keeper`, then rebuild).";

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

/// Whether closing the main window hides it (keeper keeps running) or quits.
/// A Mac always hides: the Dock icon and ⌘Q remain. Linux hides only while
/// the tray icon is present, since nothing else could quit a hidden keeper.
pub fn close_hides(desktop: Desktop, tray_present: bool) -> bool {
    match desktop {
        Desktop::Mac => true,
        Desktop::Linux => tray_present,
    }
}

/// The facts a desktop build writes into its webview.
pub fn desktop_facts(desktop: Desktop, nix: bool) -> DesktopVm {
    match desktop {
        Desktop::Mac => DesktopVm {
            chord: ChordStyle::Apple,
            reveal_label: "Reveal in Finder".to_owned(),
            close_and_quit: MAC_CLOSE_AND_QUIT.to_owned(),
            updates: None,
            shortcut_not_registered: None,
        },
        Desktop::Linux => DesktopVm {
            chord: ChordStyle::Linux,
            reveal_label: "Show in file manager".to_owned(),
            close_and_quit: LINUX_CLOSE_AND_QUIT.to_owned(),
            updates: nix.then(|| NIX_UPDATES.to_owned()),
            shortcut_not_registered: Some(LINUX_SHORTCUT_NOT_REGISTERED.to_owned()),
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
        let mac = desktop_facts(Desktop::Mac, false);
        assert_eq!(mac.chord, ChordStyle::Apple);
        assert_eq!(mac.reveal_label, "Reveal in Finder");
        assert!(mac.updates.is_none());
        let linux = desktop_facts(Desktop::Linux, false);
        assert_eq!(linux.reveal_label, "Show in file manager");
        assert!(!linux.close_and_quit.contains('⌘'));
        assert!(linux.updates.is_none(), "a tarball install is not Nix's");
        let nix = desktop_facts(Desktop::Linux, true);
        assert!(nix
            .updates
            .is_some_and(|line| line.contains("nix flake update")));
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
