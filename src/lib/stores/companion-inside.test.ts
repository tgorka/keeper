import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as subjectModule from "@/components/companion-chat/subject";
import { desktopJourneyShell, setSubjectLoaderForTest } from "@/lib/contributions/journey-shell";
import { requestedPlaceStore, resetRequestedPlaceForTest } from "@/lib/places/requested-place";
import { homeVm } from "@/test/home-vm";
import { type InsideFake, insideFake } from "../../../dev/companion-inside-fixture";
import { accountsStore } from "./accounts";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "./capabilities";
import { companionStore, resetCompanionForTest } from "./companion";
import {
  afterKeysReleased,
  bringBack,
  COMPANION_VIEW,
  chooseWindow,
  companionInsideStore,
  companionWhere,
  detachCompanion,
  discardPendingCompanionDraft,
  entered,
  enterInside,
  followCompanionInside,
  followKeys,
  inClient,
  onceReleased,
  onInsideHidden,
  openCompanion,
  opensHere,
  otherPlaces,
  placeInside,
  resetCompanionInsideForTest,
  returnToCompanion,
  riverMeasured,
  showCompanion,
  shrinkCompanion,
  standOnStone,
  standsNow,
  stoneAnew,
  toggleCompanion,
  useShrunk,
} from "./companion-inside";
import { homeStore } from "./hidden-views";
import { openPinnedConversation, resetPinnedCompanionForTest } from "./pinned-companion";
import { platformStore } from "./platform";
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
    capabilities: { ...DEFAULT_CAPABILITIES, trayIcon: true, companionInside },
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

  it("defensively hides the inside view when switching from Companion to River without a stone", async () => {
    await follow();
    await openCompanion({ threadId: "t-1" });
    await settle();
    expect(view()).toBe(COMPANION_VIEW);
    let hidden = 0;
    const offHidden = onInsideHidden(() => {
      hidden += 1;
    });
    try {
      placeInside({ x: 355, y: 40, width: 1061, height: 870, shown: true });
      await vi.waitFor(() => expect(fake.place()?.shown).toBe(true));
      primaryViewStore.setState({ view: RIVER_VIEW });
      await vi.waitFor(() => expect(fake.place()?.shown).toBe(false));
      expect(hidden).toBe(1);
    } finally {
      offHidden();
    }
  });

  it("defensively hides the inside view when leaving the conversation stone on River", async () => {
    await follow();
    riverMeasured({ width: 1368, height: 910 });
    const leaveStone = standOnStone();
    await openCompanion({ threadId: "t-1" });
    await settle();
    placeInside({ x: 350, y: 230, width: 685, height: 503, shown: true });
    await vi.waitFor(() => expect(fake.place()?.shown).toBe(true));
    leaveStone();
    await vi.waitFor(() => expect(fake.place()?.shown).toBe(false));
  });

  it("hides the inside view when it reports ready after the person already left for River", async () => {
    await follow();
    placeInside({ x: 355, y: 40, width: 1061, height: 870, shown: true });
    await vi.waitFor(() => expect(fake.place()?.shown).toBe(true));
    fake.say({ state: "ready", place: "inside", threadId: "t-9" });
    await vi.waitFor(() => expect(fake.place()?.shown).toBe(false));
  });
});

describe("the map's stone", () => {
  const measured = (width: number, height = 910) => riverMeasured({ width, height });
  const place = () => requestedPlaceStore.getState();
  let leaves = () => {};
  /** The map stands on it for the request, as the river does. */
  const stands = () => {
    expect(place().placeId).toBe("conversation");
    leaves = standOnStone();
  };
  const full = () => document.cookie.includes("full%3A1");
  beforeEach(() => {
    resetRequestedPlaceForTest();
    measured(1368);
  });
  afterEach(() => leaves());

  it("takes what is opened from the map where it has the room, and the whole window else", async () => {
    await follow();
    measured(1239);
    expect(companionWhere()).toBe("here");
    measured(1368, 779);
    expect(companionWhere()).toBe("here");
    measured(1240, 780);
    expect(companionWhere()).toBe("stone");
    await openCompanion({ threadId: "t-1" });
    expect(view()).toBe(RIVER_VIEW);
    stands();
    expect(fake.vm().threadId).toBe("t-1");

    leaves();
    primaryViewStore.setState({ view: "files" });
    expect(companionWhere()).toBe("here");
    await openCompanion({ threadId: "t-2" });
    expect(view()).toBe(COMPANION_VIEW);
    shrinkCompanion();
    expect(view()).toBe("files");
    // Nothing of that was a choice: from the map it is the stone still.
    primaryViewStore.setState({ view: RIVER_VIEW });
    expect(companionWhere()).toBe("stone");
  });

  it("is no place before the map was drawn, or in a home that hides it", async () => {
    resetCompanionInsideForTest();
    await follow();
    expect(companionWhere()).toBe("here");
    expect(otherPlaces()).toEqual(["window"]);
    measured(1368);
    expect(otherPlaces()).toEqual(["window", "here"]);
    homeStore.setState({ home: homeVm({ hiddenViews: [RIVER_VIEW] }) });
    expect(companionWhere()).toBe("here");
    homeStore.setState({ home: null });
  });

  it("knows its room when keeper's window changed while another view stood", async () => {
    await follow();
    const was = window.innerWidth;
    window.innerWidth = was - 200;
    primaryViewStore.setState({ view: "files" });
    expect(otherPlaces()).toEqual(["window"]);
    window.innerWidth = was;
    expect(otherPlaces()).toEqual(["stone", "window"]);
  });

  it("goes there and back with one key, and the page is loaded once", async () => {
    await follow();
    await openCompanion({ threadId: "t-1" });
    stands();
    const { seq } = place();
    toggleCompanion();
    expect(view()).toBe(COMPANION_VIEW);
    expect(state()).toMatchObject({ fromStone: true, enters: false });
    expect(full()).toBe(true);
    leaves();
    toggleCompanion();
    expect(view()).toBe(RIVER_VIEW);
    expect(place()).toEqual({ placeId: "conversation", seq: seq + 1 });
    expect(full()).toBe(false);
    expect(fake.loads()).toBe(1);
    expect(fake.calls.filter(({ command }) => command === "open")).toHaveLength(1);
  });

  it("keeps the keyboard in the client that said the key, both ways, and in keeper else", async () => {
    await follow();
    await openCompanion({ threadId: "t-1" }, { enters: false });
    stands();
    fake.leave({ shrink: true });
    await vi.waitFor(() => expect(view()).toBe(COMPANION_VIEW));
    expect(state().enters).toBe(true);
    leaves();
    companionInsideStore.setState({ enters: false });
    fake.leave({ shrink: true });
    await vi.waitFor(() => expect(view()).toBe(RIVER_VIEW));
    expect(state().enters).toBe(true);
    // To a view without the client the keyboard goes to keeper, as before.
    companionInsideStore.setState({ enters: false });
    primaryViewStore.setState({ view: "files" });
    toggleCompanion();
    fake.leave({ shrink: true });
    await vi.waitFor(() => expect(view()).toBe("files"));
    expect(state().enters).toBe(false);
  });

  it("is where its flag brings it back, when it stood there last", async () => {
    await follow();
    await openCompanion({ threadId: "t-1" });
    stands();
    leaves();
    const { seq } = place();
    returnToCompanion();
    expect(view()).toBe(RIVER_VIEW);
    expect(place().seq).toBe(seq + 1);
    // From the menu it is the whole window's, and so it is for the flag then.
    showCompanion();
    shrinkCompanion();
    returnToCompanion();
    expect(view()).toBe(COMPANION_VIEW);
  });

  it("is come back to from the whole window however that was reached", async () => {
    await follow();
    await openCompanion({ threadId: "t-1" });
    stands();
    showCompanion();
    expect(state().fromStone).toBe(true);
    // Not a choice of the whole window for the next one.
    expect(full()).toBe(false);
    leaves();
    shrinkCompanion();
    expect(view()).toBe(RIVER_VIEW);
    expect(place().placeId).toBe("conversation");
  });

  it("is chosen by name, and so is the whole window, for the next one", async () => {
    await follow();
    await openCompanion({ threadId: "t-1" }, { where: "here" });
    expect(full()).toBe(true);
    shrinkCompanion();
    expect(companionWhere()).toBe("here");
    await openCompanion({ threadId: "t-2" }, { where: "stone" });
    expect(full()).toBe(false);
    expect(view()).toBe(RIVER_VIEW);
    expect(companionWhere()).toBe("stone");
  });

  it("is not for the companion itself: its list is the whole window's", async () => {
    await follow();
    await openCompanion({ threadId: "t-1" });
    stands();
    await openCompanion();
    expect(view()).toBe(COMPANION_VIEW);
  });

  it("keeps where the person is when a conversation is refused", async () => {
    await follow();
    await openCompanion({ threadId: "t-1" });
    stands();
    fake.handlers.companion_inside_open = () =>
      Promise.reject({
        code: "UNAVAILABLE",
        reason: "asleep",
        message: "Asleep.",
        retryable: true,
      });
    await expect(openCompanion({ threadId: "t-2" })).rejects.toMatchObject({ message: "Asleep." });
    expect(view()).toBe(RIVER_VIEW);
    expect(state()).toMatchObject({ onStone: true, full: false, refusal: null });
  });

  it("is on nobody's stone under a view of keeper's, and one key there changes no preference", async () => {
    await follow();
    await openCompanion({ threadId: "t-1" }, { where: "stone" });
    const off = standOnStone();
    expect(standsNow()).toBe("stone");
    primaryViewStore.setState({ view: "sync" });
    expect(standsNow()).toBe("here");
    const { result } = renderHook(useShrunk);
    expect(result.current).toBe(true);
    toggleCompanion();
    expect(view()).toBe(COMPANION_VIEW);
    expect(state().full).toBe(false);
    // And back to the view it was pressed in.
    toggleCompanion();
    expect(view()).toBe("sync");
    off();
  });

  it("tells a press from a step back, once", async () => {
    await follow();
    // A map that is on screen forgets by itself what it kept of the stone. One nobody came to stand for,
    // as when an open file was not left, changes no later step back.
    await openCompanion({ threadId: "t-1" });
    expect(stoneAnew()).toBe(false);
    // One that is opened with the request stands again where it was first.
    await openCompanion({ threadId: "t-1" }, { where: "here" });
    await openCompanion({ threadId: "t-2" }, { where: "stone" });
    expect(stoneAnew()).toBe(true);
    expect(stoneAnew()).toBe(false);
    // Left before it was answered, the request is nobody's any more.
    await openCompanion({ threadId: "t-1" }, { where: "here" });
    await openCompanion({ threadId: "t-2" }, { where: "stone" });
    requestedPlaceStore.setState(({ seq }) => ({ placeId: null, seq: seq + 1 }));
    expect(stoneAnew()).toBe(false);
    // Under a view of keeper's the stone stands there still: its flag opens nothing with the map.
    const off = standOnStone();
    primaryViewStore.setState({ view: "sync" });
    await openCompanion({ threadId: "t-2" }, { where: "stone" });
    expect(view()).toBe(RIVER_VIEW);
    expect(stoneAnew()).toBe(false);
    off();
  });

  it("has the person in the client in all three, by what stands on the screen", async () => {
    await follow();
    expect(inClient()).toBe(false);
    await openCompanion({ threadId: "t-1" });
    expect(inClient()).toBe(false);
    stands();
    expect(inClient()).toBe(true);
    showCompanion();
    expect(inClient()).toBe(true);
    leaves();
    shrinkCompanion();
    expect(inClient()).toBe(false);
    await openCompanion({ threadId: "t-1" }, { where: "here" });
    expect(inClient()).toBe(true);
    await detachCompanion();
    await vi.waitFor(() => expect(state().vm.place).toBe("window"));
    expect(inClient()).toBe(false);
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

  it("forgets a refusal once a conversation opened in the separate window", async () => {
    shell({ scene: "refused" });
    await follow();
    await expect(openCompanion({ threadId: "t-1" })).rejects.toMatchObject({ reason: "asleep" });
    expect(state().refusal).toContain("asleep");
    expect(await chooseWindow(async () => false)).toBe(false);
    expect(state().refusal).toContain("asleep");
    expect(await chooseWindow(async () => true)).toBe(true);
    expect(state().refusal).toBeNull();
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

describe("presses on the separate window while another is on its way", () => {
  const ASLEEP = { code: "UNAVAILABLE", reason: "asleep", message: "Asleep.", retryable: true };
  /** Presses in this order, each answered after its own time; what then stands, here and kept. */
  const pressed = async (...answers: [ms: number, opened: boolean | "refused"][]) => {
    await Promise.allSettled(
      answers.map(([ms, opened]) =>
        chooseWindow(async () => {
          await new Promise((done) => setTimeout(done, ms));
          if (opened === "refused") throw ASLEEP;
          return opened;
        }),
      ),
    );
    const kept = document.cookie.includes("window%3A1");
    expect(kept).toBe(state().window);
    return state().window;
  };

  it("leave the last confirmed choice when all of them were refused", async () => {
    await follow();
    expect(await pressed([5, "refused"], [10, "refused"])).toBe(false);
    expect(await pressed([10, "refused"], [5, "refused"])).toBe(false);
    expect(await pressed([5, false], [10, false], [1, "refused"])).toBe(false);
    // So the next conversation opens here, as the last one did.
    await openCompanion({ threadId: "t-1" });
    expect(windows).toEqual([]);
  });

  it("choose the window when one of them opened, whichever was answered last", async () => {
    await follow();
    expect(await pressed([5, true], [10, "refused"])).toBe(true);
    await openCompanion({ threadId: "t-1" }, { where: "here" });
    expect(await pressed([10, true], [5, "refused"])).toBe(true);
    // Confirmed once, a refusal takes nothing back.
    expect(await pressed([5, "refused"], [1, "refused"])).toBe(true);
  });

  it("give way to a press that chose here meanwhile", async () => {
    await follow();
    const late = pressed([20, true], [15, "refused"]);
    await openCompanion({ threadId: "t-1" }, { where: "here" });
    expect(await late).toBe(false);
  });

  it("know what an earlier run of keeper kept", async () => {
    await follow();
    expect(await pressed([1, true])).toBe(true);
    stop();
    resetCompanionInsideForTest();
    await follow();
    expect(await pressed([5, "refused"], [10, "refused"])).toBe(true);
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
  let offKeys = () => {};
  beforeEach(() => {
    offKeys = followKeys();
  });
  afterEach(() => {
    offKeys();
    platformStore.setState(platformStore.getInitialState(), true);
  });
  const key = (type: string, code: string, repeat = false, metaKey = false) =>
    window.dispatchEvent(new KeyboardEvent(type, { code, key: code, repeat, metaKey }));

  it("is let go before the client gets the keyboard", () => {
    const run = vi.fn();
    key("keydown", "Enter");
    onceReleased(run);
    key("keydown", "Enter", true);
    expect(run).not.toHaveBeenCalled();
    key("keyup", "Enter");
    expect(run).toHaveBeenCalledTimes(1);
  });

  it("went down in the client: its repeats here hold nothing back", () => {
    key("keydown", "F6", true);
    const run = vi.fn();
    onceReleased(run);
    expect(run).toHaveBeenCalledTimes(1);
  });

  it("went down with Command: a Mac says it is up with Command alone, and Caps Lock never", () => {
    const run = vi.fn();
    key("keydown", "CapsLock");
    key("keydown", "Enter");
    key("keydown", "MetaLeft", false, true);
    key("keydown", "KeyK", false, true);
    onceReleased(run);
    key("keyup", "MetaLeft");
    expect(run, "Enter was down before it, and is").not.toHaveBeenCalled();
    key("keyup", "Enter");
    expect(run).toHaveBeenCalledTimes(1);
  });

  it("keeps other modifiers and a second Command key held on a Mac until they go up", () => {
    const run = vi.fn();
    key("keydown", "MetaLeft", false, true);
    key("keydown", "ShiftLeft", false, true);
    key("keydown", "KeyK", false, true);
    onceReleased(run);
    key("keyup", "MetaLeft");
    expect(run, "Shift is still down").not.toHaveBeenCalled();
    key("keyup", "ShiftLeft");
    expect(run).toHaveBeenCalledTimes(1);

    const run2 = vi.fn();
    key("keydown", "MetaLeft", false, true);
    key("keydown", "MetaRight", false, true);
    key("keydown", "KeyK", false, true);
    onceReleased(run2);
    key("keyup", "MetaLeft");
    expect(run2, "the other Command key is still down").not.toHaveBeenCalled();
    key("keyup", "MetaRight");
    expect(run2).toHaveBeenCalledTimes(1);
  });

  it("went down with the logo key on Linux, which says when each is up", () => {
    platformStore.setState({
      desktop: { chord: "linux" } as NonNullable<
        ReturnType<typeof platformStore.getState>["desktop"]
      >,
    });
    const run = vi.fn();
    key("keydown", "MetaLeft", false, true);
    key("keydown", "KeyK", false, true);
    onceReleased(run);
    key("keyup", "MetaLeft");
    expect(run).not.toHaveBeenCalled();
    key("keyup", "KeyK");
    expect(run).toHaveBeenCalledTimes(1);
  });

  it("afterKeysReleased runs on keyup, cancels on blur without firing, and supports explicit cancel", () => {
    const immediate = vi.fn();
    afterKeysReleased(immediate);
    expect(immediate).toHaveBeenCalledTimes(1);

    const onUp = vi.fn();
    key("keydown", "AltLeft");
    key("keydown", "KeyA");
    afterKeysReleased(onUp);
    key("keyup", "KeyA");
    expect(onUp).not.toHaveBeenCalled();
    key("keyup", "AltLeft");
    expect(onUp).toHaveBeenCalledTimes(1);

    const onBlur = vi.fn();
    key("keydown", "AltLeft");
    afterKeysReleased(onBlur);
    window.dispatchEvent(new Event("blur"));
    key("keyup", "AltLeft");
    expect(onBlur).not.toHaveBeenCalled();

    const cancelled = vi.fn();
    key("keydown", "Enter");
    const cancel = afterKeysReleased(cancelled);
    cancel();
    key("keyup", "Enter");
    expect(cancelled).not.toHaveBeenCalled();
  });
});

describe("the keyboard on its way into the client, with a shell that answers late", () => {
  /** What the shell was told and has not done yet: it does it, and answers, when the test says so. */
  let due: (() => void)[] = [];
  let offKeys = () => {};
  const THERE = { x: 40, y: 0, width: 900, height: 600, shown: true };
  const AWAY = { ...THERE, shown: false };
  const asks = () => fake.calls.filter(({ command }) => command === "focus").length;
  const later = () => new Promise((done) => setTimeout(done, 0));
  const answer = async () => {
    due.shift()?.();
    await later();
  };
  const answerAll = async () => {
    while (due.length > 0) await answer();
  };
  const key = (type: string, code: string, repeat = false) =>
    window.dispatchEvent(new KeyboardEvent(type, { code, key: code, repeat }));
  const put = (html: string) => {
    document.body.innerHTML = html;
    return document.body.querySelector<HTMLElement>("[data-it]") as HTMLElement;
  };

  beforeEach(async () => {
    offKeys = followKeys();
    await follow();
    due = [];
    const place = fake.handlers.companion_inside_place;
    fake.handlers.companion_inside_place = (input) =>
      new Promise((done) => due.push(() => done(place(input))));
  });
  afterEach(() => {
    offKeys();
    document.body.innerHTML = "";
  });

  it("is asked for once the place that shows it is said, and not beside that", async () => {
    placeInside(AWAY);
    placeInside(THERE);
    enterInside();
    await answer();
    expect(asks()).toBe(0);
    await answer();
    expect(asks()).toBe(1);
    expect(fake.focused()).toBe(true);
    // Once: the next place asks for nothing.
    placeInside({ ...THERE, width: 800 });
    await answerAll();
    expect(asks()).toBe(1);
  });

  it("is kept while the client is hidden, and the newest alone", async () => {
    placeInside(AWAY);
    enterInside();
    await answerAll();
    placeInside({ ...AWAY, x: 0 });
    enterInside();
    await answerAll();
    expect(asks()).toBe(0);
    placeInside(THERE);
    expect(asks()).toBe(0);
    await answerAll();
    expect(asks()).toBe(1);
    expect(fake.focused()).toBe(true);
  });

  it("waits for the client that comes back, asked for since that went away", async () => {
    placeInside(THERE);
    enterInside();
    placeInside(AWAY);
    enterInside();
    await answerAll();
    expect(asks()).toBe(0);
    placeInside(THERE);
    await answerAll();
    expect(asks()).toBe(1);
    expect(fake.focused()).toBe(true);
  });

  it.each<[string, () => void]>([
    ["a press or a key in keeper", () => entered()],
    ["F6 out of the client", () => fake.leave()],
    ["the focus on something else", () => put("<button data-it>Elsewhere</button>").focus()],
    ["a field beside the client", () => put('<div data-whole=""><input data-it></div>').focus()],
    ["a question", () => void put('<div data-it role="alertdialog">Leave it?</div>')],
    [
      "the client going away again",
      () => {
        placeInside(AWAY);
        placeInside(THERE);
      },
    ],
  ])("is given up for %s", async (_, goesOn) => {
    placeInside(AWAY);
    placeInside(THERE);
    enterInside();
    await answer();
    goesOn();
    await later();
    await answerAll();
    placeInside({ ...THERE, width: 800 });
    await answerAll();
    expect(asks()).toBe(0);
  });

  it.each([
    ["its bar in the whole window", '<div data-whole=""><button data-it>List</button></div>'],
    [
      "its name on the stone",
      '<div data-place-stone="conversation"><h3 data-it tabindex="-1">A talk</h3></div>',
    ],
  ])("is not given up for what keeper itself gives the focus to: %s", async (_, html) => {
    const it = put(html);
    placeInside(THERE);
    enterInside();
    it.focus();
    await answerAll();
    expect(fake.focused()).toBe(true);
  });

  it("is not given up for a question that was on its way out already", async () => {
    put('<div data-it role="dialog">Go to…</div>');
    placeInside(THERE);
    enterInside();
    await answerAll();
    expect(fake.focused()).toBe(true);
  });

  it("lets no key in that is held, and none that was pressed since", async () => {
    key("keydown", "Enter");
    placeInside(THERE);
    enterInside();
    await answerAll();
    key("keydown", "Enter", true);
    await later();
    expect(asks()).toBe(0);
    key("keyup", "Enter");
    await later();
    expect(asks()).toBe(1);

    placeInside({ ...THERE, width: 800 });
    enterInside();
    key("keydown", "KeyA");
    await answerAll();
    key("keyup", "KeyA");
    placeInside(THERE);
    await answerAll();
    expect(asks()).toBe(1);
  });

  it("is given up for a press while the key that asked for it is still down", async () => {
    placeInside(THERE);
    await answerAll();
    key("keydown", "F6");
    enterInside();
    entered();
    key("keyup", "F6");
    await answerAll();
    expect(asks()).toBe(0);
  });
});

describe("one-shot Ask draft fencing (story 3.4)", () => {
  afterEach(() => {
    resetCompanionForTest();
  });

  it("excludes one-shot Ask prompt from last, bringBack, and detachCompanion while keeping enters=false", async () => {
    await follow();
    const prompt = 'About "Harbor walk" (keeper://d/tgdrive/node/n-1):\n\n';
    await openCompanion({ prompt }, { enters: false, oneShotDraft: true });
    expect(last(fake.calls)?.input).toEqual({ prompt });
    expect(state().enters).toBe(false);
    expect(state().last).toBeNull();

    // Bring it back after failure never replays the one-shot prompt.
    fake.say({ state: "failed", threadId: null });
    await vi.waitFor(() => expect(state().vm.state).toBe("failed"));
    await bringBack();
    expect(last(fake.calls)?.input).toEqual({});

    // Detaching when vm is none never carries the one-shot prompt.
    fake.say({ state: "none", threadId: null });
    await vi.waitFor(() => expect(state().vm.state).toBe("none"));
    await detachCompanion();
    expect(windows).toEqual([{ command: "companion_open", input: {} }]);
  });

  it("does not replay one-shot Ask prompt after refusal while preserving unrelated draft workflows", async () => {
    shell({ scene: "refused" });
    await follow();
    const prompt = 'About "Harbor walk" (keeper://d/tgdrive/node/n-1):\n\n';
    await expect(
      openCompanion({ prompt }, { enters: false, oneShotDraft: true }),
    ).rejects.toMatchObject({ reason: "asleep" });
    expect(state().last).toBeNull();
    await expect(bringBack()).rejects.toMatchObject({ reason: "asleep" });
    expect(last(fake.calls)?.input).toEqual({});

    // Unrelated workflow with threadId + prompt keeps its retry draft on refusal.
    const unrelated = { threadId: "t-keep", prompt: "Unrelated draft" };
    await expect(openCompanion(unrelated)).rejects.toMatchObject({ reason: "asleep" });
    await expect(bringBack()).rejects.toMatchObject({ reason: "asleep" });
    expect(last(fake.calls)?.input).toEqual(unrelated);
  });

  it("discardPendingCompanionDraft fences late resolve/reject and companion disconnect discards pending draft", async () => {
    await follow();
    let resolveOpen!: (ok: boolean) => void;
    fake.handlers.companion_inside_open = () =>
      new Promise<boolean>((resolve) => {
        resolveOpen = resolve;
      });
    const prompt = 'About "Harbor walk" (keeper://d/tgdrive/node/n-1):\n\n';
    const pending = openCompanion({ prompt }, { enters: false, oneShotDraft: true, actionId: 1 });
    expect(state().opening).toEqual({ prompt });

    discardPendingCompanionDraft(1);
    expect(state().opening).toBeNull();
    expect(state().enters).toBe(false);
    expect(state().last).toBeNull();

    // Late resolution after turn fence does not mutate store state or set refusal.
    resolveOpen(false);
    await pending;
    expect(state().refusal).toBeNull();
    expect(state().opening).toBeNull();

    // Disconnect while another one-shot Ask is in flight discards the pending draft automatically.
    let rejectOpen!: (err: unknown) => void;
    fake.handlers.companion_inside_open = () =>
      new Promise<boolean>((_resolve, reject) => {
        rejectOpen = reject;
      });
    const pending2 = openCompanion({ prompt }, { enters: false, oneShotDraft: true, actionId: 2 });
    expect(state().opening).toEqual({ prompt });
    companionStore.setState({ on: false });
    expect(state().opening).toBeNull();
    rejectOpen({ code: "UNAVAILABLE", reason: "off", message: "Off.", retryable: false });
    await expect(pending2).rejects.toMatchObject({ reason: "off" });
    expect(state().refusal).toBeNull();
  });

  it("scopes discardPendingCompanionDraft & isCurrent strictly by actionId and blocks stale IPC in inside & separate-window modes", async () => {
    await follow();
    const p1 = 'About "Old note" (keeper://d/tgdrive/node/n-old):\n\n';
    const p2 = 'About "New note" (keeper://d/tgdrive/node/n-new):\n\n';

    // Stale isCurrent() prevents IPC & store turn in inside mode AND separate-window mode.
    const callsBefore = fake.calls.length;
    const abortedInside = await openCompanion(
      { prompt: p1 },
      { enters: false, oneShotDraft: true, actionId: 10, isCurrent: () => false },
    );
    expect(abortedInside).toBe(false);
    expect(fake.calls).toHaveLength(callsBefore);
    expect(state().opening).toBeNull();

    has(false);
    const abortedWindow = await openCompanion(
      { prompt: p1 },
      { enters: false, oneShotDraft: true, actionId: 11, isCurrent: () => false },
    );
    expect(abortedWindow).toBe(false);
    expect(windows).toHaveLength(0);
    has(true);

    // Discarding expired actionId=20 does NOT disturb a newer in-flight actionId=21.
    let resolveSecond!: (ok: boolean) => void;
    fake.handlers.companion_inside_open = () =>
      new Promise<boolean>((resolve) => {
        resolveSecond = resolve;
      });
    const second = openCompanion(
      { prompt: p2 },
      { enters: false, oneShotDraft: true, actionId: 21, isCurrent: () => true },
    );
    expect(state().opening).toEqual({ prompt: p2 });
    discardPendingCompanionDraft(20);
    expect(state().opening).toEqual({ prompt: p2 });
    resolveSecond(true);
    expect(await second).toBe(true);
    expect(state().opening).toBeNull();
  });

  it("blocks desktopConversation.ask after delayed subject import on expiry, blur-and-refocus, account change, or separate-window supersession", async () => {
    const focusSpy = vi.spyOn(document, "hasFocus").mockReturnValue(true);
    await follow();
    const usableStatus = {
      enabled: true,
      connected: true,
      available: true,
      reason: null,
      version: null,
      protocol: null,
      url: null,
    } as unknown as NonNullable<ReturnType<typeof companionStore.getState>["status"]>;
    companionStore.setState({ on: true, status: usableStatus });

    try {
      // 1. Delay subject.ts import; expire isCurrent before resolving -> ZERO IPC (inside & window).
      for (const separateWindow of [false, true]) {
        has(!separateWindow);
        const insideCallsBefore = fake.calls.length;
        const windowCallsBefore = windows.length;
        let resolveImport!: (mod: typeof subjectModule) => void;
        setSubjectLoaderForTest(
          () =>
            new Promise((resolve) => {
              resolveImport = resolve;
            }),
        );
        let current = true;
        const pending = desktopJourneyShell.conversation?.ask?.(
          { title: "Harbor walk", link: "keeper://d/tgdrive/node/n-1" },
          { actionId: 40, isCurrent: () => current },
        );
        current = false;
        resolveImport(subjectModule);
        expect(await pending).toBe(false);
        expect(fake.calls).toHaveLength(insideCallsBefore);
        expect(windows).toHaveLength(windowCallsBefore);
      }

      // 2. Delay subject.ts import; blur window AND refocus BEFORE resolving -> ZERO IPC, fresh Ask succeeds!
      has(true);
      const callsBeforeBlur = fake.calls.length;
      let resolveImportBlur!: (mod: typeof subjectModule) => void;
      setSubjectLoaderForTest(
        () =>
          new Promise((resolve) => {
            resolveImportBlur = resolve;
          }),
      );
      const pendingBlur = desktopJourneyShell.conversation?.ask?.(
        { title: "Harbor walk", link: "keeper://d/tgdrive/node/n-1" },
        { actionId: 42, isCurrent: () => true },
      );
      focusSpy.mockReturnValue(false);
      window.dispatchEvent(new Event("blur"));
      focusSpy.mockReturnValue(true);
      window.dispatchEvent(new Event("focus"));
      resolveImportBlur(subjectModule);
      expect(await pendingBlur).toBe(false);
      expect(fake.calls).toHaveLength(callsBeforeBlur);

      // Fresh subsequent Ask succeeds cleanly and forwards actionId into requestedPlaceStore!
      setSubjectLoaderForTest(null);
      companionInsideStore.setState({
        window: false,
        full: false,
        river: { width: 1400, height: 900, inWidth: innerWidth, inHeight: innerHeight },
      });
      primaryViewStore.setState({ view: RIVER_VIEW });
      const freshOk = await desktopJourneyShell.conversation?.ask?.(
        { title: "Harbor walk", link: "keeper://d/tgdrive/node/n-1" },
        { actionId: 43, isCurrent: () => true },
      );
      expect(freshOk).toBe(true);
      expect(requestedPlaceStore.getState().actionId).toBe(43);

      // Ordinary Companion open omits actionId from requestedPlaceStore.
      await openCompanion({ threadId: "t-ordinary" }, { where: "stone" });
      expect(requestedPlaceStore.getState().actionId).toBeUndefined();

      // 3. Delay subject.ts import; change account (and flip companion off -> back on) -> ZERO IPC!
      has(true);
      const callsBefore = fake.calls.length;
      let resolveImport2!: (mod: typeof subjectModule) => void;
      setSubjectLoaderForTest(
        () =>
          new Promise((resolve) => {
            resolveImport2 = resolve;
          }),
      );
      const pending2 = desktopJourneyShell.conversation?.ask?.(
        { title: "Harbor walk", link: "keeper://d/tgdrive/node/n-1" },
        { actionId: 41, isCurrent: () => true },
      );
      accountsStore.getState().hydrateAll([
        {
          accountId: "acct-switched",
          userId: "@switched:example.org",
          homeserverUrl: "https://matrix.example.org",
          displayName: "Switched",
          hueIndex: 0,
          provider: "matrix",
        } as unknown as Parameters<ReturnType<typeof accountsStore.getState>["addAccount"]>[0],
      ]);
      // Even though companion is still usable, authority generation advanced!
      resolveImport2(subjectModule);
      expect(await pending2).toBe(false);
      expect(fake.calls).toHaveLength(callsBefore);
    } finally {
      focusSpy.mockRestore();
      setSubjectLoaderForTest(null);
      accountsStore.getState().clear();
    }
  });

  it("preserves an unrelated failed ordinary prompt in last when a subsequent one-shot Ask fails or times out", async () => {
    shell({ scene: "refused" });
    await follow();
    const ordinary = { threadId: "t-ordinary", prompt: "Keep my ordinary draft" };
    await expect(openCompanion(ordinary)).rejects.toMatchObject({ reason: "asleep" });
    expect(state().last).toEqual(ordinary);

    // 1. Subsequent one-shot Ask fails -> ordinary draft MUST remain intact in `last`!
    const oneShot = 'About "Harbor walk" (keeper://d/tgdrive/node/n-1):\n\n';
    await expect(
      openCompanion({ prompt: oneShot }, { enters: false, oneShotDraft: true, actionId: 50 }),
    ).rejects.toMatchObject({ reason: "asleep" });
    expect(state().last).toEqual(ordinary);

    // 2. Subsequent one-shot Ask times out -> discardPendingCompanionDraft(51) MUST preserve `last`!
    let rejectHanging!: (err: unknown) => void;
    fake.handlers.companion_inside_open = () =>
      new Promise<boolean>((_resolve, reject) => {
        rejectHanging = reject;
      });
    const timedOut = openCompanion(
      { prompt: oneShot },
      { enters: false, oneShotDraft: true, actionId: 51 },
    );
    discardPendingCompanionDraft(51);
    expect(state().last).toEqual(ordinary);
    rejectHanging({ code: "TIMEOUT", reason: "timeout", message: "late", retryable: true });
    await expect(timedOut).rejects.toMatchObject({ code: "TIMEOUT", reason: "timeout" });
    expect(state().last).toEqual(ordinary);

    // Retrying via bringBack() retries ONLY the ordinary prompt, never the one-shot prompt!
    shell();
    await follow();
    companionInsideStore.setState({ last: ordinary, refusal: "Previously failed" });
    await bringBack();
    expect(last(fake.calls)?.input).toEqual(ordinary);
  });

  it("logs code-only errors and writes fixed refusal sentences at first catch for oneShotDraft and aboutRow, including stale and separate-window failures", async () => {
    await follow();
    const reported: unknown[] = [];
    const errorSpy = vi.spyOn(console, "error").mockImplementation(() => {});
    const warnSpy = vi.spyOn(console, "warn").mockImplementation(() => {});
    const origHandlers = fake.handlers;
    mockIPC(
      (command, payload) => {
        if (command === "frontend_error_report") {
          reported.push(payload);
          return Promise.resolve(null);
        }
        const input = (payload ?? {}) as Record<string, unknown>;
        if (command in origHandlers) return origHandlers[command](input);
        if (command === "companion_open") {
          const err = new Error("CANARY_WINDOW_MSG_777 http://127.0.0.1:9876/secret");
          err.stack = "Error: CANARY_WINDOW_STACK_888 at /Users/private/secret.ts:42";
          return Promise.reject(
            Object.assign(err, { code: "UNAVAILABLE", reason: "not_running", retryable: false }),
          );
        }
        return Promise.resolve(null);
      },
      { shouldMockEvents: true },
    );

    const makeCanaryError = (tag: string, code = "UNAVAILABLE", reason = "not_running") => {
      const err = new Error(`CANARY_MSG_${tag} keeper://d/secret/node/999`);
      err.stack = `Error: CANARY_STACK_${tag} at /home/private/secret_${tag}.ts:10`;
      return Object.assign(err, { code, reason, retryable: false });
    };

    try {
      // 1. Active oneShotDraft inside failure.
      origHandlers.companion_inside_open = () => Promise.reject(makeCanaryError("ACTIVE_ASK"));
      await expect(
        openCompanion(
          { prompt: 'About "Secret" (keeper://d/tgdrive/node/n-1):\n\n' },
          { enters: false, oneShotDraft: true, actionId: 60 },
        ),
      ).rejects.toMatchObject({ code: "UNAVAILABLE", reason: "not_running" });
      expect(state().refusal).toBe("Companion is not running on this device.");

      // 1b. Unexpected non-CoreError native rejection maps to open_refused with zero canary leakage.
      origHandlers.companion_inside_open = () =>
        Promise.reject("CANARY_RAW_STRING_444 /secret/native/path");
      await expect(
        openCompanion(
          { prompt: 'About "Secret" (keeper://d/tgdrive/node/n-1):\n\n' },
          { enters: false, oneShotDraft: true, actionId: 600 },
        ),
      ).rejects.toMatchObject({ code: "open_refused" });
      expect(state().refusal).toBe("The conversation did not open.");

      // 2. Stale oneShotDraft failure AFTER expiry/discard.
      let rejectStale!: (err: unknown) => void;
      origHandlers.companion_inside_open = () =>
        new Promise<boolean>((_r, reject) => {
          rejectStale = reject;
        });
      const stalePromise = openCompanion(
        { prompt: 'About "Secret" (keeper://d/tgdrive/node/n-1):\n\n' },
        { enters: false, oneShotDraft: true, actionId: 61 },
      );
      discardPendingCompanionDraft(61);
      rejectStale(makeCanaryError("STALE_ASK", "INTERNAL", "disk"));
      await expect(stalePromise).rejects.toMatchObject({ code: "INTERNAL", reason: "disk" });

      // 3. aboutRow inside failure.
      origHandlers.companion_inside_open = () =>
        Promise.reject(makeCanaryError("ABOUT_ROW", "UNAVAILABLE", "off"));
      await expect(
        openCompanion(
          { threadId: "t-1", environmentId: "env-1" },
          { enters: false, aboutRow: true },
        ),
      ).rejects.toMatchObject({ code: "UNAVAILABLE", reason: "off" });
      expect(state().refusal).toBe("Companion is switched off on this device.");

      // 4. Separate-window failure for oneShotDraft & aboutRow.
      has(false);
      await expect(
        openCompanion(
          { prompt: 'About "Secret" (keeper://d/tgdrive/node/n-1):\n\n' },
          { enters: false, oneShotDraft: true, actionId: 62 },
        ),
      ).rejects.toMatchObject({ code: "UNAVAILABLE", reason: "not_running" });

      // Assert ZERO canaries in UI refusal, reported payloads, or console output.
      const serialized = JSON.stringify({
        refusal: state().refusal,
        reported,
        consoleErr: errorSpy.mock.calls,
        consoleWarn: warnSpy.mock.calls,
      });
      expect(serialized).not.toContain("CANARY_");
      expect(serialized).not.toContain("/Users/private");
      expect(serialized).not.toContain("/home/private");
      expect(serialized).not.toContain("127.0.0.1:9876");
      expect(serialized).not.toContain("keeper://d/secret");
    } finally {
      errorSpy.mockRestore();
      warnSpy.mockRestore();
    }
  });
});
