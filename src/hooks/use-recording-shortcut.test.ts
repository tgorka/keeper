import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { useRecordingShortcut } from "@/hooks/use-recording-shortcut";
import type { DesktopVm, ShellRegistryVm } from "@/lib/ipc/client";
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
  setChord(null);
  riverFailureStore.getState().setFailed(false);
  capabilitiesStore.getState().applySnapshot({
    ...DEFAULT_CAPABILITIES,
    trayIcon: true,
    recording: true,
  });
  primaryViewStore.setState({ view: "inbox" });
});

afterEach(() => {
  setChord(null);
  riverFailureStore.getState().setFailed(false);
  homeStore.getState().reset();
  capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: false });
  primaryViewStore.setState({ view: "inbox" });
});

describe("useRecordingShortcut", () => {
  it("switches to the recording view on ⌘5 when recording capability is on", () => {
    renderHook(() => useRecordingShortcut());
    const event = press("5", { meta: true });
    expect(primaryViewStore.getState().view).toBe("recording");
    expect(event.defaultPrevented).toBe(true);
  });

  it("is a no-op when the recording capability is off", () => {
    capabilitiesStore.getState().applySnapshot({
      ...DEFAULT_CAPABILITIES,
      trayIcon: true,
      recording: false,
    });
    renderHook(() => useRecordingShortcut());
    const event = press("5", { meta: true });
    expect(primaryViewStore.getState().view).toBe("inbox");
    expect(event.defaultPrevented).toBe(false);
  });

  it("does not hijack the chord while typing in an input or textarea", () => {
    renderHook(() => useRecordingShortcut());
    const input = document.createElement("input");
    const textarea = document.createElement("textarea");
    expect(press("5", { meta: true, target: input }).defaultPrevented).toBe(false);
    expect(press("5", { meta: true, target: textarea }).defaultPrevented).toBe(false);
    expect(primaryViewStore.getState().view).toBe("inbox");
  });

  it("yields Alt+5 to the River's flags on Linux when Ground is mounted and River is present (AR/AD-9)", () => {
    setChord("linux");
    riverGroundStore.getState().setMounted(true);
    renderHook(() => useRecordingShortcut());
    const event = press("5", { alt: true });
    expect(primaryViewStore.getState().view).toBe("inbox");
    expect(event.defaultPrevented).toBe(false);

    // Non-room views unmount Ground: Alt+5 stays live.
    riverGroundStore.getState().setMounted(false);
    expect(press("5", { alt: true }).defaultPrevented).toBe(true);
    expect(primaryViewStore.getState().view).toBe("recording");
  });

  it("keeps Alt+5 working on Linux when River is hidden, failed, or absent", () => {
    setChord("linux");
    riverGroundStore.getState().setMounted(true);
    renderHook(() => useRecordingShortcut());

    homeStore.getState().applyHome(homeVm({ hiddenViews: [RIVER_VIEW] }));
    const hiddenEvent = press("5", { alt: true });
    expect(primaryViewStore.getState().view).toBe("recording");
    expect(hiddenEvent.defaultPrevented).toBe(true);

    homeStore.getState().applyHome(homeVm({ hiddenViews: [] }));
    primaryViewStore.setState({ view: "inbox" });
    riverFailureStore.getState().setFailed(true);
    expect(press("5", { alt: true }).defaultPrevented).toBe(true);
    expect(primaryViewStore.getState().view).toBe("recording");

    riverFailureStore.getState().setFailed(false);
    primaryViewStore.setState({ view: "inbox" });
    const full = shellRegistryStore.getState().registry as ShellRegistryVm;
    shellRegistryStore.setState({
      registry: { ...full, views: full.views.filter((v) => v.id !== RIVER_VIEW) },
      failed: false,
    });
    expect(press("5", { alt: true }).defaultPrevented).toBe(true);
    expect(primaryViewStore.getState().view).toBe("recording");
  });

  it("keeps ⌘5 working on macOS when River is present", () => {
    setChord("apple");
    renderHook(() => useRecordingShortcut());
    const event = press("5", { meta: true });
    expect(primaryViewStore.getState().view).toBe("recording");
    expect(event.defaultPrevented).toBe(true);
  });
});
