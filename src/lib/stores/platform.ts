/**
 * Platform-facts mirror store (Epic 98, story 98.3 #3, #4, #5).
 *
 * Holds the Rust-authored {@link PlatformVm}: the spelling keeper's
 * custom-scheme URLs take on this build, whether the device is a tablet, and
 * the phone's or tablet's "On this …" disclosure. The front composes no
 * platform fact of its own — no user agent, no build flag (the
 * `no-user-agent-gating` convention test), no viewport — it reads this mirror.
 *
 * Rust writes the facts into the webview before the bundle runs (the shell's
 * `ipc::platform_plugin` initialization script sets `window.__KEEPER_PLATFORM__`),
 * so the store starts from them and no frame, URL or layout is ever composed
 * from a guess. Every fact is fixed for the process; nothing asks again.
 * Without the script (the test runner, a page the shell did not load) the
 * store starts at the Apple spelling, no tablet and no disclosure; the dev mock
 * shell applies its own facts before the app mounts.
 *
 * A desktop build also says how it names and binds things (`desktop`, Lane L):
 * the app-shortcut modifier (⌘ on a Mac, Alt on Linux — `@/lib/chord`), the
 * file manager's reveal label, what closing and quitting do, and who updates
 * keeper. Without an answer the front behaves as the Mac does.
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import type {
  AndroidVm,
  DesktopVm,
  PlatformDisclosureVm,
  PlatformVm,
  UrlForm,
} from "@/lib/ipc/client";

declare global {
  interface Window {
    /** The shell's platform facts, written before the bundle runs. */
    __KEEPER_PLATFORM__?: PlatformVm;
  }
}

export interface PlatformState {
  /** The spelling of keeper's custom-scheme URLs on this build. */
  urlForm: UrlForm;
  /** This device is a tablet by Android's smallest-width rule — never the viewport's. */
  tablet: boolean;
  /** The reduced build's disclosure; `null` on a desktop. */
  disclosure: PlatformDisclosureVm | null;
  /** How this desktop names and binds things; `null` on a phone or before Rust answered. */
  desktop: DesktopVm | null;
  /** Replace the mirror from a {@link PlatformVm}. */
  applySnapshot: (vm: PlatformVm) => void;
}

const BEFORE_RUST: PlatformVm = { urlForm: "scheme", tablet: false, disclosure: null };

/** The facts Rust wrote into this webview, read once as the module loads. */
const initial: PlatformVm =
  (typeof window !== "undefined" && window.__KEEPER_PLATFORM__) || BEFORE_RUST;

export const platformStore = createStore<PlatformState>()((set) => ({
  urlForm: initial.urlForm,
  tablet: initial.tablet,
  disclosure: initial.disclosure,
  desktop: initial.desktop ?? null,
  applySnapshot: (vm) =>
    set({
      urlForm: vm.urlForm,
      tablet: vm.tablet,
      disclosure: vm.disclosure,
      desktop: vm.desktop ?? null,
    }),
}));
/**
 * This desktop's facts as Rust wrote them before the bundle ran; `null` on a
 * phone, in tests and before any shell. Fixed for the process, so module-level
 * constants may read it.
 */
export const DESKTOP_FACTS: DesktopVm | null = initial.desktop ?? null;

/**
 * This Android device's sentences as Rust wrote them before the bundle ran;
 * `null` on a desktop, on an iPhone, in tests and before any shell.
 */
export const ANDROID_FACTS: AndroidVm | null = initial.android ?? null;

/**
 * The label of every "show this file in the file manager" control, as this
 * build's Rust words it ("Reveal in Finder" on a Mac, "Show in file manager"
 * on Linux). The one place every Reveal label reads.
 */
export const REVEAL_LABEL: string = DESKTOP_FACTS?.revealLabel ?? "Reveal in Finder";

/** React selector hook over {@link platformStore}. */
export function usePlatformStore<T>(selector: (state: PlatformState) => T): T {
  return useStore(platformStore, selector);
}

/**
 * Whether this is a phone, by Rust's facts: a reduced build that is no tablet. An iPad counts as one,
 * as it does for the phone tier (docs/ios.md, "Orientation").
 */
export function isPhone(): boolean {
  const { disclosure, tablet } = platformStore.getState();
  return disclosure !== null && !tablet;
}
