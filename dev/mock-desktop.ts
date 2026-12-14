/**
 * The Linux desktop's platform facts for the dev mock shell (`?platform=linux`,
 * Lane L): what `keeper_core::platform::desktop::desktop_facts(Linux, nix)`
 * answers, written where the shell's initialization script writes it —
 * `window.__KEEPER_PLATFORM__` — BEFORE the app's modules load, because the
 * Reveal label and the Settings sentences are read once at module load.
 *
 * Imported first by the mock's injected script (`vite.config.ts`). A viewing
 * aid only: the sentences are copied from Rust and the Rust tests own them.
 * `?platform=linux&nix=1` is a Nix store install (no in-app updater).
 */
import type { PlatformVm } from "@/lib/ipc/client";

const params = new URLSearchParams(window.location.search);

/** Whether the mock shows the Linux desktop. */
export const MOCK_LINUX = params.get("platform") === "linux";
/** Whether the Linux mock is a Nix store install. */
export const MOCK_NIX = MOCK_LINUX && params.get("nix") === "1";

/** Registry actions as `palette_query`/`cheat_sheet_sections` answer them on this
 *  build: the Mac's glyph chord, or Rust's `chord_label` for Linux. */
export const MOCK_ACTIONS = (
  [
    ["open-inbox", "Open Inbox", "⌘1", "Alt+1"],
    ["open-archive", "Open Archive", "⌘2", "Alt+2"],
    ["new-chat", "New Chat", "⌘N", "Alt+N"],
    ["notes-new", "New Note", "⌘⌥N", "Ctrl+Alt+N"],
    ["notes-capture", "Quick Capture", "⌘⌥K", "Ctrl+Alt+K"],
    ["notes-search", "Search Notes", "⌘⇧F", "Alt+Shift+F"],
    ["open-tasks", "Open Tasks", "⌘8", "Alt+8"],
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
      : null,
    shortcutNotRegistered:
      "This shortcut isn't registered with the desktop right now. Another app may already own it, or this desktop hands out no global shortcuts; reassign it below, or bind a key to `keeper` in your desktop's own settings.",
  },
};

const slot = window as { __KEEPER_PLATFORM__?: PlatformVm };
if (MOCK_LINUX && slot.__KEEPER_PLATFORM__ === undefined) {
  slot.__KEEPER_PLATFORM__ = MOCK_LINUX_FACTS;
}
