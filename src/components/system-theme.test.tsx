import { act, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { SystemTheme } from "./system-theme";

/**
 * A `prefers-color-scheme: dark` query the test can flip, the way the OS does
 * when a person switches appearance while keeper is open. next-themes listens
 * with the legacy `addListener`; both spellings are served so the test does not
 * depend on which one a release of it prefers.
 */
function systemAppearance(initiallyDark: boolean) {
  let dark = initiallyDark;
  const listeners = new Set<(event: MediaQueryListEvent) => void>();
  const query = (media: string): MediaQueryList => {
    const list = {
      media,
      get matches() {
        return media.includes("dark") ? dark : !dark;
      },
      onchange: null,
      addListener: (listener: (event: MediaQueryListEvent) => void) => listeners.add(listener),
      removeListener: (listener: (event: MediaQueryListEvent) => void) =>
        listeners.delete(listener),
      addEventListener: (_: string, listener: (event: MediaQueryListEvent) => void) =>
        listeners.add(listener),
      removeEventListener: (_: string, listener: (event: MediaQueryListEvent) => void) =>
        listeners.delete(listener),
      dispatchEvent: () => true,
    };
    return list as unknown as MediaQueryList;
  };
  return {
    matchMedia: query,
    flip(toDark: boolean) {
      dark = toDark;
      const event = query("(prefers-color-scheme: dark)") as unknown as MediaQueryListEvent;
      for (const listener of [...listeners]) {
        listener(event);
      }
    },
  };
}

const root = document.documentElement;
const original = window.matchMedia;

beforeEach(() => {
  root.className = "";
  root.style.colorScheme = "";
});

afterEach(() => {
  window.matchMedia = original;
  root.className = "";
  root.style.colorScheme = "";
});

describe("SystemTheme", () => {
  it("follows the system appearance live, both ways, without a remount", () => {
    const system = systemAppearance(false);
    window.matchMedia = system.matchMedia;
    const view = render(
      <SystemTheme>
        <p>keeper</p>
      </SystemTheme>,
    );
    expect(root).not.toHaveClass("dark");
    expect(root.style.colorScheme).toBe("light");

    act(() => system.flip(true));
    expect(root).toHaveClass("dark");
    expect(root).not.toHaveClass("light");
    // Native form controls and scrollbars follow too, not only the tokens.
    expect(root.style.colorScheme).toBe("dark");

    act(() => system.flip(false));
    expect(root).not.toHaveClass("dark");
    expect(root.style.colorScheme).toBe("light");
    view.unmount();
  });

  it("starts dark on a dark system", () => {
    window.matchMedia = systemAppearance(true).matchMedia;
    const view = render(
      <SystemTheme>
        <p>keeper</p>
      </SystemTheme>,
    );
    expect(root).toHaveClass("dark");
    view.unmount();
  });
});
