import { render } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { DesktopVm } from "@/lib/ipc/client";
import { platformStore } from "@/lib/stores/platform";
import { Calico } from "./ambience.tsx";
import { artSources, preferWebpArt, preloadArt } from "./art";
import { Boulder } from "./stone-face";

const BASE_DESKTOP: Omit<DesktopVm, "chord"> = {
  revealLabel: "Show in file manager",
  closeAndQuit: "Closing hides keeper.",
  updates: null,
  shortcutNotRegistered: null,
  launchAtLogin: null,
  encryptionExplanation: "Keyring",
  storageHonesty: "SQLCipher",
  storesUnencrypted: "Unencrypted",
  passphraseRefusal: null,
  storePassphraseNote: "Keyring",
  launchAtLoginNote: "Autostart",
  recoveryKeySave: "Save",
  recoveryKeySaved: "Saved",
  recoveryKeyNotSaved: "Not saved",
  recoveryKeyRefusal: null,
};

function setDesktopChord(chord: DesktopVm["chord"] | null): void {
  platformStore.getState().applySnapshot({
    urlForm: "scheme",
    tablet: false,
    disclosure: null,
    desktop: chord === null ? undefined : { ...BASE_DESKTOP, chord },
  });
}

describe("journey art format selection", () => {
  afterEach(() => {
    setDesktopChord(null);
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  it("keeps AVIF sources and AVIF preloading outside Linux desktop", () => {
    setDesktopChord("apple");
    expect(preferWebpArt()).toBe(false);

    const sources = artSources("bend");
    expect(sources).not.toBeNull();
    expect(sources?.avif).toContain(".avif");
    expect(sources?.webp).toContain(".webp");
    expect(sources?.fallback).toContain(".webp");

    const loadedSrcs: string[] = [];
    vi.stubGlobal(
      "Image",
      class FakeImage {
        decoding = "";
        set src(value: string) {
          loadedSrcs.push(value);
        }
      },
    );
    preloadArt("bend");
    expect(loadedSrcs).toHaveLength(1);
    expect(loadedSrcs[0]).toContain(".avif");
  });

  it("omits AVIF sources and preloads WebP on Linux desktop to avoid WebKitGTK AVIF heap leak", () => {
    setDesktopChord("linux");
    expect(preferWebpArt()).toBe(true);

    const sources = artSources("bend");
    expect(sources).not.toBeNull();
    expect(sources?.avif).toBe("");
    expect(sources?.webp).toContain(".webp");
    expect(sources?.fallback).toContain(".webp");

    const loadedSrcs: string[] = [];
    vi.stubGlobal(
      "Image",
      class FakeImage {
        decoding = "";
        set src(value: string) {
          loadedSrcs.push(value);
        }
      },
    );
    preloadArt("bridge");
    expect(loadedSrcs).toHaveLength(1);
    expect(loadedSrcs[0]).toContain(".webp");
    expect(loadedSrcs[0]).not.toContain(".avif");
  });

  it("renders no <source type='image/avif'> elements in picture art on Linux desktop", () => {
    setDesktopChord("linux");
    const { container } = render(
      <>
        <Boulder cutout="rock-fern" />
        <Calico at={{ x: 10, y: 20 }} pose={1} />
      </>,
    );

    expect(container.querySelectorAll('source[type="image/avif"]')).toHaveLength(0);
    expect(container.querySelectorAll('source[type="image/webp"]').length).toBeGreaterThanOrEqual(
      4,
    );
  });

  it("keeps <source type='image/avif'> elements in picture art on macOS", () => {
    setDesktopChord("apple");
    const { container } = render(<Boulder cutout="rock-fern" />);

    expect(container.querySelectorAll('source[type="image/avif"]')).toHaveLength(1);
    expect(container.querySelectorAll('source[type="image/webp"]')).toHaveLength(1);
  });
});
