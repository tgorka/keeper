import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { useViewShortcuts } from "@/hooks/use-view-shortcuts";
import {
  COMPANION_PLACE_ID,
  requestedPlaceStore,
  resetRequestedPlaceForTest,
} from "@/lib/places/requested-place";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";

function press(
  key: string,
  opts: { meta?: boolean; ctrl?: boolean; target?: EventTarget } = {},
): KeyboardEvent {
  const event = new KeyboardEvent("keydown", {
    key,
    metaKey: opts.meta ?? false,
    ctrlKey: opts.ctrl ?? false,
    bubbles: true,
    cancelable: true,
  });
  if (opts.target !== undefined) {
    Object.defineProperty(event, "target", { value: opts.target, configurable: true });
  }
  act(() => {
    window.dispatchEvent(event);
  });
  return event;
}

beforeEach(() => {
  resetRequestedPlaceForTest();
  capabilitiesStore.getState().applySnapshot({ ...DEFAULT_CAPABILITIES, trayIcon: true });
  primaryViewStore.setState({ view: "bridges" });
});

afterEach(() => {
  primaryViewStore.setState({ view: "inbox" });
});

describe("useViewShortcuts", () => {
  it("switches to the inbox view on ⌘1 and preventDefaults", () => {
    renderHook(() => useViewShortcuts());
    const event = press("1", { meta: true });
    expect(primaryViewStore.getState().view).toBe("inbox");
    expect(event.defaultPrevented).toBe(true);
  });

  it("switches to the archive view on ⌘2 and preventDefaults", () => {
    renderHook(() => useViewShortcuts());
    const event = press("2", { meta: true });
    expect(primaryViewStore.getState().view).toBe("archive");
    expect(event.defaultPrevented).toBe(true);
  });

  it("switches on Ctrl+1 / Ctrl+2 (non-mac parity)", () => {
    renderHook(() => useViewShortcuts());
    press("1", { ctrl: true });
    expect(primaryViewStore.getState().view).toBe("inbox");
    press("2", { ctrl: true });
    expect(primaryViewStore.getState().view).toBe("archive");
  });

  it("ignores a bare 1/2 with no modifier", () => {
    renderHook(() => useViewShortcuts());
    const event = press("1");
    expect(primaryViewStore.getState().view).toBe("bridges");
    expect(event.defaultPrevented).toBe(false);
  });

  it("does not hijack the chord while typing in an input", () => {
    renderHook(() => useViewShortcuts());
    const input = document.createElement("input");
    const event = press("1", { meta: true, target: input });
    expect(primaryViewStore.getState().view).toBe("bridges");
    expect(event.defaultPrevented).toBe(false);
  });

  it("does not hijack the chord while typing in a textarea", () => {
    renderHook(() => useViewShortcuts());
    const textarea = document.createElement("textarea");
    const event = press("2", { meta: true, target: textarea });
    expect(primaryViewStore.getState().view).toBe("bridges");
    expect(event.defaultPrevented).toBe(false);
  });

  it("ignores an unrelated digit", () => {
    renderHook(() => useViewShortcuts());
    const event = press("5", { meta: true });
    expect(primaryViewStore.getState().view).toBe("bridges");
    expect(event.defaultPrevented).toBe(false);
  });

  it("redirects legacy ⌘7 / Ctrl+7 to the Companion place on the river (C2-REQ-16)", () => {
    renderHook(() => useViewShortcuts());
    const event = press("7", { meta: true });
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
    expect(requestedPlaceStore.getState().placeId).toBe(COMPANION_PLACE_ID);
    expect(event.defaultPrevented).toBe(true);

    resetRequestedPlaceForTest();
    primaryViewStore.setState({ view: "bridges" });
    press("7", { ctrl: true });
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
    expect(requestedPlaceStore.getState().placeId).toBe(COMPANION_PLACE_ID);
  });
});
