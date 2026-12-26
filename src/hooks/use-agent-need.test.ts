import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { cleanup, renderHook, waitFor } from "@testing-library/react";
import { toast } from "sonner";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("sonner", () => ({ toast: Object.assign(vi.fn(), { error: vi.fn() }) }));

import { COMPANION_NEED_PRESSED_EVENT } from "@/lib/ipc/companion-inside";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { companionInsideStore, resetCompanionInsideForTest } from "@/lib/stores/companion-inside";
import { COMPANION_VIEW, primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { useAgentNeed } from "./use-agent-need";

let calls: { command: string; input: unknown }[];
let opened: () => unknown;
const commands = () => calls.map(({ command }) => command);

/** keeper's main window on the map, where the view can be made; `window`: the other place was chosen. */
async function keeper({ made = true, window = false } = {}) {
  capabilitiesStore.setState({
    hydrated: true,
    capabilities: { ...DEFAULT_CAPABILITIES, companionInside: made },
  });
  resetCompanionInsideForTest({ main: true, window });
  renderHook(() => useAgentNeed(true));
  await Promise.resolve();
}
const press = (payload: unknown) => emit(COMPANION_NEED_PRESSED_EVENT, payload);

beforeEach(() => {
  calls = [];
  opened = () => true;
  vi.mocked(toast).mockClear();
  primaryViewStore.setState({ view: RIVER_VIEW });
  mockIPC(
    (command, input) => {
      if (!command.startsWith("companion_")) return null;
      calls.push({ command, input });
      return command.endsWith("open") ? opened() : null;
    },
    { shouldMockEvents: true },
  );
});
afterEach(() => {
  cleanup();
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

  it("shows who waits when the notice was of several", async () => {
    await keeper();
    const { needsAsked } = companionInsideStore.getState();
    await press({ threadId: null, environmentId: null });
    await waitFor(() => expect(commands()).toContain("companion_inside_open"));
    expect(companionInsideStore.getState().needsAsked).toBe(needsAsked + 1);
    expect(calls[1].input).toEqual({});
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
