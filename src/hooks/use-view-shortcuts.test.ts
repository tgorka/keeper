import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { useViewShortcuts } from "@/hooks/use-view-shortcuts";
import type { DesktopVm, ShellRegistryVm } from "@/lib/ipc/client";
import {
  COMPANION_PLACE_ID,
  requestedPlaceStore,
  resetRequestedPlaceForTest,
} from "@/lib/places/requested-place";
import { riverFailureStore, riverGroundStore } from "@/lib/room/river-state";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { homeStore } from "@/lib/stores/home";
import { platformStore } from "@/lib/stores/platform";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { homeVm } from "@/test/home-vm";

function press(
  key: string,
  opts: { meta?: boolean; ctrl?: boolean; alt?: boolean; target?: EventTarget } = {},
): KeyboardEvent {
  const event = new KeyboardEvent("keydown", {
    key,
    metaKey: opts.meta ?? false,
    ctrlKey: opts.ctrl ?? false,
    altKey: opts.alt ?? false,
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

function setChord(chord: "linux" | "apple" | null) {
  platformStore.setState({ desktop: chord === null ? null : ({ chord } as DesktopVm) });
}

beforeEach(() => {
  resetRequestedPlaceForTest();
  setChord(null);
  riverFailureStore.getState().setFailed(false);
  capabilitiesStore.getState().applySnapshot({ ...DEFAULT_CAPABILITIES, trayIcon: true });
  primaryViewStore.setState({ view: "bridges" });
});

afterEach(() => {
  setChord(null);
  riverFailureStore.getState().setFailed(false);
  homeStore.getState().reset();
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

  it("yields Alt+1 and Alt+2 to the River's flags on Linux when Ground is mounted and River is present, while keeping Alt+7 (AR/AD-9)", () => {
    setChord("linux");
    riverGroundStore.getState().setMounted(true);
    renderHook(() => useViewShortcuts());

    const alt1 = press("1", { alt: true });
    expect(primaryViewStore.getState().view).toBe("bridges");
    expect(alt1.defaultPrevented).toBe(false);

    const alt2 = press("2", { alt: true });
    expect(primaryViewStore.getState().view).toBe("bridges");
    expect(alt2.defaultPrevented).toBe(false);

    const alt7 = press("7", { alt: true });
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
    expect(requestedPlaceStore.getState().placeId).toBe(COMPANION_PLACE_ID);
    expect(alt7.defaultPrevented).toBe(true);

    // Settings in a room keeps Ground mounted: Linux Alt+1..2 still yield to River flags.
    primaryViewStore.setState({ view: "settings" });
    expect(press("1", { alt: true }).defaultPrevented).toBe(false);
    expect(primaryViewStore.getState().view).toBe("settings");

    // Non-room views (Keeperbook/Companion) unmount Ground: Alt+1..2 stay live.
    riverGroundStore.getState().setMounted(false);
    primaryViewStore.setState({ view: "keeperbook" });
    expect(press("1", { alt: true }).defaultPrevented).toBe(true);
    expect(primaryViewStore.getState().view).toBe("inbox");
    expect(press("2", { alt: true }).defaultPrevented).toBe(true);
    expect(primaryViewStore.getState().view).toBe("archive");
  });

  it("keeps Alt+1 and Alt+2 working on Linux when River is hidden, failed, absent, or not yet hydrated", () => {
    setChord("linux");
    riverGroundStore.getState().setMounted(true);
    renderHook(() => useViewShortcuts());

    homeStore.getState().applyHome(homeVm({ hiddenViews: [RIVER_VIEW] }));
    expect(press("1", { alt: true }).defaultPrevented).toBe(true);
    expect(primaryViewStore.getState().view).toBe("inbox");

    homeStore.getState().applyHome(homeVm({ hiddenViews: [] }));
    riverFailureStore.getState().setFailed(true);
    expect(press("2", { alt: true }).defaultPrevented).toBe(true);
    expect(primaryViewStore.getState().view).toBe("archive");

    riverFailureStore.getState().setFailed(false);
    const full = shellRegistryStore.getState().registry as ShellRegistryVm;
    shellRegistryStore.setState({
      registry: { ...full, views: full.views.filter((v) => v.id !== RIVER_VIEW) },
      failed: false,
    });
    expect(press("1", { alt: true }).defaultPrevented).toBe(true);
    expect(primaryViewStore.getState().view).toBe("inbox");

    shellRegistryStore.setState({ registry: null, failed: false });
    expect(press("2", { alt: true }).defaultPrevented).toBe(true);
    expect(primaryViewStore.getState().view).toBe("archive");
  });

  it("keeps ⌘1 and ⌘2 working on macOS when River is present", () => {
    setChord("apple");
    renderHook(() => useViewShortcuts());
    expect(press("1", { meta: true }).defaultPrevented).toBe(true);
    expect(primaryViewStore.getState().view).toBe("inbox");
    expect(press("2", { meta: true }).defaultPrevented).toBe(true);
    expect(primaryViewStore.getState().view).toBe("archive");
  });
});
