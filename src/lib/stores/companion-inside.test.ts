import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { type InsideFake, insideFake } from "../../../dev/companion-inside-fixture";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "./capabilities";
import {
  bringBack,
  COMPANION_VIEW,
  companionInsideStore,
  detachCompanion,
  followCompanionInside,
  onceReleased,
  openCompanion,
  opensHere,
  resetCompanionInsideForTest,
  shrinkCompanion,
  toggleCompanion,
} from "./companion-inside";
import { openPinnedConversation, resetPinnedCompanionForTest } from "./pinned-companion";
import { primaryViewStore, RIVER_VIEW } from "./primary-view";

const last = <T>(all: readonly T[]): T | undefined => all[all.length - 1];
let fake: InsideFake;
let windows: { command: string; input: unknown }[];
let refuseWindow = false;
let stop = () => {};
const state = () => companionInsideStore.getState();
const view = () => primaryViewStore.getState().view;
const settle = () => vi.waitFor(() => expect(state().opening).toBeNull());

const has = (companionInside: boolean) =>
  capabilitiesStore.setState({
    hydrated: true,
    capabilities: { ...DEFAULT_CAPABILITIES, trayIcon: true, companionInside } as never,
  });

const shell = (options?: Parameters<typeof insideFake>[1]) => {
  fake = insideFake((event, payload) => void emit(event, payload), options);
  windows = [];
  mockIPC(
    (command, payload) => {
      const input = (payload ?? {}) as Record<string, unknown>;
      if (command in fake.handlers) return fake.handlers[command](input);
      if (command.startsWith("companion_open")) {
        if (refuseWindow) {
          return Promise.reject({
            code: "UNAVAILABLE",
            reason: "off",
            message: "No.",
            retryable: false,
          });
        }
        windows.push({ command, input });
        return true;
      }
      return null;
    },
    { shouldMockEvents: true },
  );
};
const follow = async () => {
  stop = followCompanionInside();
  await vi.waitFor(() => expect(fake.calls.some(({ command }) => command === "state")).toBe(true));
  await Promise.resolve();
};

beforeEach(() => {
  // biome-ignore lint/suspicious/noDocumentCookie: the jar is a test's own.
  document.cookie = "keeper_companion_view=; path=/; max-age=0";
  refuseWindow = false;
  resetCompanionInsideForTest();
  primaryViewStore.setState({ view: RIVER_VIEW });
  has(true);
  shell();
});
afterEach(() => {
  stop();
  stop = () => {};
  clearMocks();
});

describe("where a conversation opens", () => {
  it("opens in the separate window as before, where the shell cannot make the view", async () => {
    has(false);
    await follow();
    expect(opensHere()).toBe(false);
    await openCompanion({ threadId: "t-1" });
    expect(windows).toEqual([{ command: "companion_open", input: { threadId: "t-1" } }]);
    expect(view()).toBe(RIVER_VIEW);
  });

  it("opens in the separate window from a page that is not keeper's main one", async () => {
    await openCompanion({ threadId: "t-1" }, { where: "here" });
    expect(windows).toHaveLength(1);
    expect(fake.calls).toEqual([]);
  });

  it("opens here, and the place a press chose is the next one's, after a restart too", async () => {
    await follow();
    await openCompanion({ threadId: "t-1" });
    expect(view()).toBe(COMPANION_VIEW);
    expect(windows).toEqual([]);

    await openCompanion({ threadId: "t-2" }, { where: "window" });
    await openCompanion({ threadId: "t-3" });
    expect(windows.map(({ input }) => input)).toEqual([{ threadId: "t-2" }, { threadId: "t-3" }]);

    stop();
    resetCompanionInsideForTest();
    await follow();
    await openCompanion({ threadId: "t-4" });
    expect(windows).toHaveLength(3);
    await openCompanion({ threadId: "t-5" }, { where: "here" });
    expect(windows).toHaveLength(3);
    expect(fake.vm().threadId).toBe("t-5");
  });

  it("says what it opens before the view is there, which else asks for it as it was", async () => {
    await follow();
    const seen: unknown[] = [];
    const off = primaryViewStore.subscribe(({ view: now }) => {
      if (now === COMPANION_VIEW) seen.push(state().opening);
    });
    await openCompanion({ threadId: "t-1" });
    off();
    expect(seen).toEqual([{ threadId: "t-1" }]);
  });

  it("opens the pinned conversation at the same place, with its draft", async () => {
    resetPinnedCompanionForTest({ label: "Guide", threadId: "t-9", environmentId: "env-b" }, true);
    await follow();
    expect(await openPinnedConversation("Look at this")).toBeNull();
    expect(last(fake.calls)?.input).toEqual({
      threadId: "t-9",
      environmentId: "env-b",
      prompt: "Look at this",
    });
    expect(await openPinnedConversation(undefined, { where: "window" })).toBeNull();
    expect(windows).toEqual([{ command: "companion_open_pinned", input: {} }]);
  });
});

describe("going away and coming back", () => {
  it("goes back to the view the person came from, and loads nothing again", async () => {
    await follow();
    primaryViewStore.setState({ view: "files" });
    await openCompanion({ threadId: "t-1" });
    await settle();
    shrinkCompanion();
    expect(view()).toBe("files");
    primaryViewStore.setState({ view: "notes" });
    toggleCompanion();
    expect(view()).toBe(COMPANION_VIEW);
    // As it was: the view stands there, and nobody asks the shell for anything.
    await openCompanion();
    toggleCompanion();
    expect(view()).toBe("notes");
    expect(fake.loads()).toBe(1);
    expect(fake.calls.filter(({ command }) => command === "open")).toHaveLength(1);
  });

  it("shrinks when the client says Shift+F11, and says how the person left it with F6", async () => {
    await follow();
    await openCompanion({ threadId: "t-1" });
    fake.leave({ back: true });
    await vi.waitFor(() => expect(state().left).toEqual({ back: true }));
    expect(view()).toBe(COMPANION_VIEW);
    fake.leave({ shrink: true });
    await vi.waitFor(() => expect(view()).toBe(RIVER_VIEW));
  });

  it("hides a view that a page loaded again finds, for it would lie over the map", async () => {
    await fake.handlers.companion_inside_open({ threadId: "t-1" });
    await fake.handlers.companion_inside_place({ x: 9, y: 9, width: 9, height: 9, shown: true });
    await follow();
    await vi.waitFor(() => expect(fake.place()?.shown).toBe(false));
    expect(state().vm.threadId).toBe("t-1");
  });

  it("hides that view also when it says something before it is asked", async () => {
    await fake.handlers.companion_inside_open({ threadId: "t-1" });
    await fake.handlers.companion_inside_place({ x: 9, y: 9, width: 9, height: 9, shown: true });
    const answer = fake.handlers.companion_inside_state;
    fake.handlers.companion_inside_state = async (input) => {
      const vm = answer(input);
      fake.say({ threadId: "t-2" });
      await vi.waitFor(() => expect(state().vm.threadId).toBe("t-2"));
      return vm;
    };
    await follow();
    await vi.waitFor(() => expect(fake.place()?.shown).toBe(false));
    expect(state().vm.threadId).toBe("t-2");
  });
});

describe("what goes wrong", () => {
  it("keeps the place of the last one when the separate window did not open", async () => {
    await follow();
    await openCompanion({ threadId: "t-1" });
    fake.handlers.companion_inside_detach = () => false;
    expect(await detachCompanion()).toBe(false);
    expect(state().window).toBe(false);
    refuseWindow = true;
    await expect(openCompanion({ threadId: "t-2" }, { where: "window" })).rejects.toBeDefined();
    expect(state().window).toBe(false);
    await openCompanion({ threadId: "t-3" });
    expect(fake.vm().threadId).toBe("t-3");
  });

  it("keeps the sentence of a refusal and goes to the same place, with the draft, again", async () => {
    shell({ scene: "refused" });
    await follow();
    const asked = { threadId: "t-1", prompt: "Unsent" };
    await expect(openCompanion(asked)).rejects.toMatchObject({ reason: "asleep" });
    expect(state()).toMatchObject({ opening: null, enters: false });
    expect(state().refusal).toContain("asleep");
    await expect(bringBack()).rejects.toMatchObject({ reason: "asleep" });
    expect(last(fake.calls)?.input).toEqual(asked);
  });

  it("keeps to the live conversation when another one was refused", async () => {
    await follow();
    await openCompanion({ threadId: "t-1" });
    const open = fake.handlers.companion_inside_open;
    fake.handlers.companion_inside_open = () =>
      Promise.reject({
        code: "UNAVAILABLE",
        reason: "asleep",
        message: "It is asleep.",
        retryable: true,
      });
    await expect(openCompanion({ threadId: "t-2" })).rejects.toMatchObject({
      message: "It is asleep.",
    });
    expect(state().refusal).toBeNull();
    fake.handlers.companion_inside_open = open;
    fake.say({ state: "failed" });
    await vi.waitFor(() => expect(state().vm.state).toBe("failed"));
    await bringBack();
    expect(last(fake.calls)?.input).toMatchObject({ threadId: "t-1" });
  });

  it("never writes a draft twice that the client had", async () => {
    await follow();
    await openCompanion({ threadId: "t-1", prompt: "Unsent" });
    fake.say({ state: "failed" });
    await vi.waitFor(() => expect(state().vm.state).toBe("failed"));
    await bringBack();
    expect(last(fake.calls)?.input).toEqual({ threadId: "t-1", environmentId: "env-fixture" });
  });

  it("reads anything but the contract as no view", async () => {
    await follow();
    await emit("companion://inside", { state: "elsewhere", threadId: 7 });
    expect(state().vm).toEqual({
      state: "none",
      place: "inside",
      threadId: null,
      environmentId: null,
    });
  });
});

it("gives the conversation a window of its own and takes it back", async () => {
  await follow();
  await openCompanion({ threadId: "t-1" });
  expect(await detachCompanion()).toBe(true);
  await vi.waitFor(() => expect(state().vm.place).toBe("window"));
  await openCompanion({}, { where: "here" });
  await vi.waitFor(() => expect(state().vm.place).toBe("inside"));
  expect(fake.loads()).toBe(1);
});

describe("a key that is held", () => {
  const key = (type: string, code: string, repeat = false) =>
    window.dispatchEvent(new KeyboardEvent(type, { code, key: code, repeat }));

  it("is let go before the client gets the keyboard", async () => {
    await follow();
    const run = vi.fn();
    key("keydown", "Enter");
    onceReleased(run);
    key("keydown", "Enter", true);
    expect(run).not.toHaveBeenCalled();
    key("keyup", "Enter");
    expect(run).toHaveBeenCalledTimes(1);
  });

  it("went down in the client: its repeats here hold nothing back", async () => {
    await follow();
    key("keydown", "F6", true);
    const run = vi.fn();
    onceReleased(run);
    expect(run).toHaveBeenCalledTimes(1);
  });
});
