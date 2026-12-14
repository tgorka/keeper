import { afterEach, describe, expect, it } from "vitest";
import { readChord } from "@/lib/chord";
import type { DesktopVm } from "@/lib/ipc/client";
import { platformStore } from "@/lib/stores/platform";

const LINUX: DesktopVm = {
  chord: "linux",
  revealLabel: "Show in file manager",
  closeAndQuit: "",
  updates: null,
  shortcutNotRegistered: null,
  launchAtLogin: null,
  encryptionExplanation: "",
  storageHonesty: "",
  storesUnencrypted: "",
  passphraseRefusal: null,
  storePassphraseNote: "",
  launchAtLoginNote: "",
  recoveryKeySave: "",
  recoveryKeySaved: "",
  recoveryKeyNotSaved: "",
  recoveryKeyRefusal: null,
};

function desktop(vm: DesktopVm | undefined) {
  platformStore
    .getState()
    .applySnapshot({ urlForm: "scheme", tablet: false, disclosure: null, desktop: vm });
}

function keys(init: KeyboardEventInit & { altGraph?: boolean }) {
  const event = new KeyboardEvent("keydown", init);
  if (init.altGraph) {
    Object.defineProperty(event, "getModifierState", {
      value: (key: string) => key === "AltGraph",
    });
  }
  return event;
}

afterEach(() => desktop(undefined));

describe("readChord", () => {
  it("keeps the Mac's ⌘ (and its Ctrl twin) and ⌥ when Rust has not said otherwise", () => {
    expect(readChord(keys({ metaKey: true }))).toEqual({ mod: true, option: false });
    expect(readChord(keys({ ctrlKey: true }))).toEqual({ mod: true, option: false });
    expect(readChord(keys({ metaKey: true, altKey: true }))).toEqual({ mod: true, option: true });
    expect(readChord(keys({ altKey: true }))).toEqual({ mod: false, option: true });
  });

  it("binds keeper's chords to Alt on Linux and moves ⌥ to Ctrl", () => {
    desktop(LINUX);
    expect(readChord(keys({ altKey: true }))).toEqual({ mod: true, option: false });
    // ⌘⌥N → Ctrl+Alt+N: distinct from Alt+N (⌘N).
    expect(readChord(keys({ altKey: true, ctrlKey: true }))).toEqual({ mod: true, option: true });
    // Ctrl alone is text editing on Linux, never an app chord.
    expect(readChord(keys({ ctrlKey: true })).mod).toBe(false);
  });

  it("never treats Super or AltGr as keeper's modifier on Linux", () => {
    desktop(LINUX);
    expect(readChord(keys({ metaKey: true })).mod).toBe(false);
    expect(readChord(keys({ metaKey: true, altKey: true })).mod).toBe(false);
    // AltGr types Polish letters (ą, ę, ś…): it must not fire a shortcut.
    expect(readChord(keys({ altKey: true, altGraph: true })).mod).toBe(false);
  });
});
