/**
 * The Linux desktop's platform facts for the dev mock shell (`?platform=linux`,
 * Lane L): what `keeper_core::platform::desktop::desktop_facts(Linux, nix)`
 * answers, written where the shell's initialization script writes it —
 * `window.__KEEPER_PLATFORM__` — BEFORE the app's modules load, because the
 * Reveal label and the Settings sentences are read once at module load.
 *
 * Imported first by the mock's injected script (`vite.config.ts`). A viewing
 * aid only: the sentences are copied from Rust and the Rust tests own them.
 * `?platform=linux&nix=1` is a Nix store install (no launch-at-login switch);
 * `&keyring=session` a desktop without a Secret Service (no passphrase choice).
 */
import type { PlatformVm } from "@/lib/ipc/client";

const params = new URLSearchParams(window.location.search);

/** Whether the mock shows the Linux desktop. */
export const MOCK_LINUX = params.get("platform") === "linux";
/** `?inside=1` with it: this shell can lay the companion's client in the window (`companion-inside-fixture.ts`). */
export const MOCK_INSIDE = params.get("inside");
/** Whether the Linux mock is a Nix store install. */
export const MOCK_NIX = MOCK_LINUX && params.get("nix") === "1";
/** Whether the Linux mock found no Secret Service (secrets end with the session). */
const MOCK_SESSION_KEYRING = MOCK_LINUX && params.get("keyring") === "session";

/** How this Linux copy takes a new version (Rust's `update_how`). */
export const MOCK_LINUX_UPDATE_HOW = MOCK_NIX
  ? "update it through Nix: `nix flake update keeper`, then rebuild your system"
  : "download its Linux tarball from the release page on GitHub and unpack it in place of this copy";

/** Registry actions as `palette_query`/`cheat_sheet_sections` answer them on this
 *  build: the Mac's glyph chord, or Rust's `chord_label` for Linux. */
export const MOCK_ACTIONS = (
  [
    ["open-river", "Open River", null, null],
    ["open-home", "Open Home", null, null],
    ["open-inbox", "Open Inbox", "⌘1", "Alt+1"],
    ["open-archive", "Open Archive", "⌘2", "Alt+2"],
    ["open-agents", "Open Agents", null, null],
    ["open-sync", "Open Sync", null, null],
    ["open-files", "Open Files", null, null],
    ["open-notes", "Open Notes", "⌘6", "Alt+6"],
    ["open-keeperbook", "Open Keeperbook", null, null],
    ["open-graph", "Open Graph", null, null],
    ["open-settings", "Open Settings", null, null],
    ["new-chat", "New Chat", "⌘N", "Alt+N"],
    ["notes-new", "New Note", "⌘⌥N", "Ctrl+Alt+N"],
    ["notes-capture", "Quick Capture", "⌘⌥K", "Ctrl+Alt+K"],
    ["notes-search", "Search Notes", "⌘⇧F", "Alt+Shift+F"],
    ["open-tasks", "Open Tasks", "⌘8", "Alt+8"],
    ["a2ui-save-state", "Save State of Agent Surface", null, null],
    ["a2ui-saved-states", "Show Saved States of Agent Surfaces", null, null],
  ] as const
).map(([id, title, mac, linux]) => ({ id, title, shortcut: MOCK_LINUX ? linux : mac }));

export const MOCK_LINUX_FACTS: PlatformVm = {
  urlForm: "scheme",
  tablet: false,
  disclosure: null,
  desktop: {
    chord: "linux",
    revealLabel: "Show in file manager",
    closeAndQuit:
      "With the tray icon on, closing the window keeps keeper running in the background: it stays signed in, keeps syncing, and still shows notifications; choose Quit in the tray menu to stop it. With the tray icon off, closing the window quits keeper. Launching keeper again brings an open window forward. keeper never runs a background push service, so it cannot notify you while it is quit.",
    updates: MOCK_NIX
      ? "This copy of keeper was installed by Nix into the read-only Nix store, so it cannot update itself. Check for updates tells you when a new version is out; update it through Nix (`nix flake update keeper`, then rebuild)."
      : "This copy of keeper was unpacked from the Linux release tarball, which has no in-app updater. Check for updates tells you when a new version is out; download its tarball from the release page and unpack it in place of this copy.",
    shortcutNotRegistered:
      "This shortcut isn't registered with the desktop right now. Another app may already own it, or this desktop hands out no global shortcuts; reassign it below, or bind a key to `keeper` in your desktop's own settings.",
    launchAtLogin: MOCK_NIX
      ? "keeper was installed by Nix, so Nix starts it at login: set `programs.keeper.autostart = true;` in your NixOS configuration and rebuild."
      : null,
    encryptionExplanation:
      "Your Matrix session and crypto state can be encrypted at rest with a passphrase. Turning this on generates a passphrase kept only in your desktop's keyring; it applies to every Account you add.",
    storageHonesty:
      "keeper.db and archive.db are not passphrase-encrypted in this version and rely on your disk encryption (for example LUKS), if you set it up.",
    storesUnencrypted: "Matrix stores are not encrypted — disk encryption only, if you set it up.",
    passphraseRefusal: MOCK_SESSION_KEYRING
      ? "No keyring that survives a reboot answered on this desktop (no Secret Service), so keeper keeps its secrets only until you log out. A passphrase kept there would be lost at logout, and the encrypted Matrix stores with it, so this choice is off here. Run gnome-keyring or KWallet and restart keeper to have it."
      : null,
    storePassphraseNote:
      "The passphrase this device's Matrix stores are encrypted with: it is in this machine's keyring (the Secret Service).",
    launchAtLoginNote:
      "Launch at login: it is an autostart entry in this machine's desktop settings, not a keeper setting.",
    recoveryKeySave: "Save to keyring",
    recoveryKeySaved: "Saved to keyring",
    recoveryKeyNotSaved: "Couldn't save to your keyring. Copy the key and store it somewhere safe.",
    recoveryKeyRefusal: MOCK_SESSION_KEYRING
      ? "No keyring that survives a reboot answered on this desktop (no Secret Service), so keeper keeps its secrets only until you log out, and a recovery key kept there would be lost. Copy the key and store it somewhere safe. Run gnome-keyring or KWallet and restart keeper to save it here."
      : null,
  },
};

const slot = window as { __KEEPER_PLATFORM__?: PlatformVm };
if (MOCK_LINUX && slot.__KEEPER_PLATFORM__ === undefined) {
  slot.__KEEPER_PLATFORM__ = MOCK_LINUX_FACTS;
}
