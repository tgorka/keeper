import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { useApprovalShortcut } from "@/hooks/use-approval-shortcut";
import type { DesktopVm, ShellRegistryVm } from "@/lib/ipc/client";
import { riverFailureStore, riverGroundStore } from "@/lib/room/river-state";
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
  primaryViewStore.setState({ view: "inbox" });
});

afterEach(() => {
  setChord(null);
  riverFailureStore.getState().setFailed(false);
  homeStore.getState().reset();
  primaryViewStore.setState({ view: "inbox" });
});

describe("useApprovalShortcut", () => {
  it("switches to the approval view on ⌘3 and preventDefaults", () => {
    renderHook(() => useApprovalShortcut());
    const event = press("3", { meta: true });
    expect(primaryViewStore.getState().view).toBe("approval");
    expect(event.defaultPrevented).toBe(true);
  });

  it("switches to the approval view on Ctrl+3 (non-mac parity)", () => {
    renderHook(() => useApprovalShortcut());
    press("3", { ctrl: true });
    expect(primaryViewStore.getState().view).toBe("approval");
  });

  it("ignores a bare 3 with no modifier", () => {
    renderHook(() => useApprovalShortcut());
    const event = press("3");
    expect(primaryViewStore.getState().view).toBe("inbox");
    expect(event.defaultPrevented).toBe(false);
  });

  it("does not hijack the chord while typing in an input", () => {
    renderHook(() => useApprovalShortcut());
    const input = document.createElement("input");
    const event = press("3", { meta: true, target: input });
    expect(primaryViewStore.getState().view).toBe("inbox");
    expect(event.defaultPrevented).toBe(false);
  });

  it("does not hijack the chord while typing in a textarea", () => {
    renderHook(() => useApprovalShortcut());
    const textarea = document.createElement("textarea");
    const event = press("3", { meta: true, target: textarea });
    expect(primaryViewStore.getState().view).toBe("inbox");
    expect(event.defaultPrevented).toBe(false);
  });

  it("yields Alt+3 to the River's flags on Linux when Ground is mounted and River is present (AR/AD-9)", () => {
    setChord("linux");
    riverGroundStore.getState().setMounted(true);
    renderHook(() => useApprovalShortcut());
    const event = press("3", { alt: true });
    expect(primaryViewStore.getState().view).toBe("inbox");
    expect(event.defaultPrevented).toBe(false);

    // Non-room views unmount Ground: Alt+3 stays live.
    riverGroundStore.getState().setMounted(false);
    expect(press("3", { alt: true }).defaultPrevented).toBe(true);
    expect(primaryViewStore.getState().view).toBe("approval");
  });

  it("keeps Alt+3 working on Linux when River is hidden, failed, or absent", () => {
    setChord("linux");
    riverGroundStore.getState().setMounted(true);
    renderHook(() => useApprovalShortcut());

    homeStore.getState().applyHome(homeVm({ hiddenViews: [RIVER_VIEW] }));
    expect(press("3", { alt: true }).defaultPrevented).toBe(true);
    expect(primaryViewStore.getState().view).toBe("approval");

    homeStore.getState().applyHome(homeVm({ hiddenViews: [] }));
    primaryViewStore.setState({ view: "inbox" });
    riverFailureStore.getState().setFailed(true);
    expect(press("3", { alt: true }).defaultPrevented).toBe(true);
    expect(primaryViewStore.getState().view).toBe("approval");

    riverFailureStore.getState().setFailed(false);
    primaryViewStore.setState({ view: "inbox" });
    const full = shellRegistryStore.getState().registry as ShellRegistryVm;
    shellRegistryStore.setState({
      registry: { ...full, views: full.views.filter((v) => v.id !== RIVER_VIEW) },
      failed: false,
    });
    expect(press("3", { alt: true }).defaultPrevented).toBe(true);
    expect(primaryViewStore.getState().view).toBe("approval");
  });

  it("keeps ⌘3 working on macOS when River is present", () => {
    setChord("apple");
    renderHook(() => useApprovalShortcut());
    const event = press("3", { meta: true });
    expect(primaryViewStore.getState().view).toBe("approval");
    expect(event.defaultPrevented).toBe(true);
  });
});
