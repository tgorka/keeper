import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { cleanup, renderHook, waitFor } from "@testing-library/react";
import { toast } from "sonner";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("sonner", () => ({ toast: Object.assign(vi.fn(), { error: vi.fn() }) }));

import { COMPANION_NEED_PRESSED_EVENT } from "@/lib/ipc/companion-inside";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import {
  companionInsideStore,
  companionWhere,
  followCompanionInside,
  resetCompanionInsideForTest,
  shrinkCompanion,
} from "@/lib/stores/companion-inside";
import { COMPANION_VIEW, primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { useAgentNeed } from "./use-agent-need";

let calls: { command: string; input: unknown }[];
let opened: () => unknown;
/** What keeper shows once its window came up. */
let raised: () => void;
let unfollow = () => {};
const commands = () => calls.map(({ command }) => command);

/** keeper's main window on the map, where the view can be made; `window`: the other place was chosen. */
async function keeper({ made = true, window = false } = {}) {
  capabilitiesStore.setState({
    hydrated: true,
    capabilities: { ...DEFAULT_CAPABILITIES, companionInside: made },
  });
  // A map with room for a conversation on its stone.
  const river = { width: 1360, height: 860, inWidth: innerWidth, inHeight: innerHeight };
  resetCompanionInsideForTest({ river });
  unfollow = followCompanionInside();
  companionInsideStore.setState({ window });
  renderHook(() => useAgentNeed(true));
  await waitFor(() => expect(commands()).toContain("companion_inside_state"));
  calls = [];
}
const view = () => primaryViewStore.getState().view;
const press = (payload: unknown) => emit(COMPANION_NEED_PRESSED_EVENT, payload);

beforeEach(() => {
  calls = [];
  opened = () => true;
  raised = () => {};
  vi.mocked(toast).mockClear();
  primaryViewStore.setState({ view: RIVER_VIEW });
  mockIPC(
    (command, input) => {
      if (!command.startsWith("companion_")) return null;
      calls.push({ command, input });
      if (command === "companion_forward") raised();
      return command.endsWith("open") ? opened() : null;
    },
    { shouldMockEvents: true },
  );
});
afterEach(() => {
  cleanup();
  unfollow();
  clearMocks();
  resetCompanionInsideForTest();
});

describe("a press on the notice that an agent needs the person", () => {
  it("opens its conversation here, in keeper's window brought forward", async () => {
    await keeper();
    await press({ threadId: "t1", environmentId: "env-1" });
    await waitFor(() => expect(commands()).toEqual(["companion_forward", "companion_inside_open"]));
    expect(calls[1].input).toEqual({ threadId: "t1", environmentId: "env-1" });
    expect(companionInsideStore.getState().enters, "the keyboard stays with keeper").toBe(false);
    expect(primaryViewStore.getState().view).toBe(COMPANION_VIEW);
  });

  it("opens it in the separate window where that was chosen last, and leaves keeper's be", async () => {
    await keeper({ window: true });
    await press({ threadId: "t1", environmentId: "env-1" });
    await waitFor(() => expect(commands()).toEqual(["companion_open"]));
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
  });

  it("takes the whole window, though a press on the map opens on the stone, now and after", async () => {
    await keeper();
    expect(companionWhere()).toBe("stone");
    await press({ threadId: "t1", environmentId: "env-1" });
    await waitFor(() => expect(commands()).toContain("companion_inside_open"));
    expect(view()).toBe(COMPANION_VIEW);
    shrinkCompanion();
    expect(view()).toBe(RIVER_VIEW);
    expect(companionWhere(), "the person's own choice stands").toBe("stone");
  });

  for (const [what, before, shows] of [
    ["the map was there", RIVER_VIEW, null],
    ["keeper came up at Chats", RIVER_VIEW, "inbox"],
    ["Settings was left open", "settings", null],
  ] as const) {
    it(`leads back to the map: ${what}`, async () => {
      primaryViewStore.setState({ view: before });
      await keeper();
      raised = () => shows !== null && primaryViewStore.getState().setView(shows);
      await press({ threadId: "t1", environmentId: "env-1" });
      await waitFor(() => expect(commands()).toContain("companion_inside_open"));
      expect(view()).toBe(COMPANION_VIEW);
      shrinkCompanion();
      expect(view()).toBe(RIVER_VIEW);
    });
  }

  for (const window of [false, true]) {
    it(`shows who waits, in the whole window, for a notice of several (${window})`, async () => {
      await keeper({ window });
      const { needsAsked } = companionInsideStore.getState();
      await press({ threadId: null, environmentId: null });
      await waitFor(() => expect(view()).toBe(COMPANION_VIEW));
      // The view is loaded only now, and hears nothing that was said before.
      expect(companionInsideStore.getState().needsAsked).toBe(needsAsked);
      const slot = document.body.appendChild(document.createElement("div"));
      slot.dataset.slot = "companion-inside";
      await waitFor(() => expect(companionInsideStore.getState().needsAsked).toBe(needsAsked + 1));
      slot.remove();
      expect(commands(), "no conversation is opened").toEqual(["companion_forward"]);
      shrinkCompanion();
      expect(view()).toBe(RIVER_VIEW);
    });
  }

  it("leaves no button or line of keeper's with the focus, for whoever types on", async () => {
    const line = document.body.appendChild(document.createElement("button"));
    line.focus();
    await keeper();
    await press({ threadId: "t1", environmentId: "env-1" });
    await waitFor(() => expect(commands()).toContain("companion_inside_open"));
    expect(document.activeElement).toBe(document.body);
    line.remove();
  });

  it("says in keeper's window that nothing opened", async () => {
    await keeper({ made: false });
    opened = () => false;
    await press({ threadId: "t1", environmentId: "env-1" });
    await waitFor(() => expect(commands()).toEqual(["companion_open", "companion_forward"]));
    expect(toast).toHaveBeenCalledOnce();
  });

  it("does nothing but open: no answer, no message, whatever the press says", async () => {
    await keeper();
    await press({ threadId: "t1", environmentId: 7, prompt: "yes", approve: true });
    await waitFor(() => expect(commands()).toHaveLength(2));
    expect(calls[1]).toEqual({ command: "companion_inside_open", input: { threadId: "t1" } });
  });
});
