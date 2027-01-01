/**
 * Other programs' drafts as a window holds them (Companion E05 S5): read once for whoever looks, sent
 * only by a press, once, and never in place of another.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  invoke: vi.fn(),
  approveDraft: vi.fn(),
  frontendErrorReport: vi.fn(async () => undefined),
}));
const said = vi.hoisted(() => vi.fn());
vi.mock("sonner", () => ({ toast: Object.assign(said, { error: said }) }));

import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type { HomeVm } from "@/lib/ipc/client";
import { approveDraft, invoke } from "@/lib/ipc/client";
import type { AddressedRoomVm } from "@/lib/ipc/gen/AddressedRoomVm";
import type { InboxRoomVm } from "@/lib/ipc/gen/InboxRoomVm";
import type { MessagesDraftVm } from "@/lib/ipc/gen/MessagesDraftVm";
import { accountsStore } from "@/lib/stores/accounts";
import { homeStore } from "@/lib/stores/hidden-views";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { roomsStore } from "@/lib/stores/rooms";
import { draftFixture, draftsFake } from "../../../dev/messenger/drafts";
import {
  BETWEEN_MS,
  discardDrafted,
  editDrafted,
  followDrafted,
  openInApprovals,
  proposedDraftsStore,
  RIPE_MS,
  resetDraftedForTest,
  restForTest,
  sendDrafted,
  standingOf,
} from "./proposed-drafts";

const ROOM = "matrix:roomid/team:h";
const team: AddressedRoomVm = {
  accountId: "a",
  roomId: "!team:h",
  name: "Team",
  network: "Slack",
  members: 12,
};
const draft = (id: string, more: Partial<MessagesDraftVm> = {}) =>
  draftFixture(id, { room: ROOM, text: `text of ${id}`, ...more });

let keeper: ReturnType<typeof draftsFake>;
/** What the operation, or the step of `messages.settle`, is refused with. */
let refuse: Partial<Record<string, unknown>>;
/** The person's accounts in each room now, and how an answer about them comes. */
let rooms: Record<string, AddressedRoomVm[]>;
let looked: string[][];
let answering: <T>(answer: T) => Promise<T>;
let polls: number;

const later = (ms = 0) => vi.advanceTimersByTimeAsync(ms);
const state = () => proposedDraftsStore.getState();
const ids = () => state().drafts?.map(({ id }) => id);
/** The list is read and its rooms are looked up, and the rows came to rest. */
async function followed() {
  const stop = followDrafted();
  await later();
  restForTest();
  return stop;
}

beforeEach(() => {
  vi.useFakeTimers({ now: 1_000_000 });
  resetDraftedForTest();
  said.mockReset();
  keeper = draftsFake([draft("d1"), draft("d2")]);
  refuse = {};
  rooms = { [ROOM]: [team] };
  looked = [];
  answering = async (answer) => answer;
  polls = 0;
  vi.mocked(approveDraft).mockReset().mockResolvedValue(undefined);
  vi.mocked(invoke)
    .mockReset()
    .mockImplementation(async (command, args) => {
      expect(command).toBe("rooms_at");
      const { addresses } = args as { addresses: string[] };
      looked.push(addresses);
      return await answering(
        addresses.map((address) => ({ address, uri: address, rooms: rooms[address] ?? [] })),
      );
    });
  resetCoreClientForTest({
    call: async (operation: string, input: { step: string }) => {
      if (operation === "messages.next") polls += 1;
      const refused = refuse[operation === "messages.settle" ? input.step : operation];
      if (refused !== undefined) throw refused;
      const answer = await keeper.operations[operation](input);
      if (refuse[operation] !== undefined) throw refuse[operation];
      return answer;
    },
  } as unknown as CoreClient);
});

afterEach(() => {
  resetDraftedForTest();
  resetCoreClientForTest();
  accountsStore.getState().clear();
  roomsStore.getState().clear();
  vi.useRealTimers();
});

describe("reading", () => {
  it("asks once for whoever looks, with the rooms the drafts name, and hears of a new one", async () => {
    const [first, second] = [followDrafted(), followDrafted()];
    await later();
    expect(ids()).toEqual(["d1", "d2"]);
    expect(state().rooms[ROOM]).toEqual([team]);
    expect(looked).toEqual([[ROOM]]);
    await later(BETWEEN_MS);
    keeper.leave(draft("d3", { room: "matrix:roomid/other:h" }));
    await later();
    expect(ids()).toEqual(["d1", "d2", "d3"]);
    expect(state().rooms["matrix:roomid/other:h"]).toEqual([]);
    first();
    second();
    await later(BETWEEN_MS);
    const before = polls;
    await later(120_000);
    expect(polls).toBe(before);
  });

  it("holds nothing where keeper has no drafts, and says nothing of it", async () => {
    refuse["messages.drafts"] = {
      code: "NOT_FOUND",
      reason: "unknown_operation",
      message: "no",
      retryable: false,
    };
    const stop = followDrafted();
    await later();
    expect(state()).toMatchObject({ drafts: [], failed: null });
    stop();
  });

  it("keeps the last list when it cannot be read, says so, and asks again", async () => {
    const stop = followDrafted();
    await later(BETWEEN_MS);
    const lost = { code: "UNAVAILABLE", reason: "core_not_attached", message: "Not attached." };
    refuse["messages.next"] = lost;
    refuse["messages.drafts"] = lost;
    keeper.leave(draft("d3"));
    await later(BETWEEN_MS);
    expect(state()).toMatchObject({ failed: "Not attached." });
    expect(ids()).toEqual(["d1", "d2"]);
    refuse = {};
    await later(60_000);
    expect(state().failed).toBeNull();
    expect(ids()).toEqual(["d1", "d2", "d3"]);
    stop();
  });

  it("shows the newest lookup of a room, whichever answer comes last", async () => {
    const stop = await followed();
    const waits: (() => void)[] = [];
    answering = (answer) => new Promise((resolve) => waits.push(() => resolve(answer)));
    accountsStore.setState({ accounts: [] });
    rooms[ROOM] = [{ ...team, accountId: "b" }];
    accountsStore.setState({ accounts: [] });
    expect(waits).toHaveLength(2);
    waits[1]();
    await later();
    waits[0]();
    await later();
    expect(state().rooms[ROOM].map(({ accountId }) => accountId)).toEqual(["b"]);
    stop();
  });

  it("looks a room up again once the inbox names it otherwise, and for nothing less", async () => {
    const stop = await followed();
    const row = (displayName: string, lastMessage: string) =>
      ({
        accountId: "a",
        roomId: "!team:h",
        displayName,
        network: "Slack",
        lastMessage,
      }) as InboxRoomVm;
    roomsStore.setState({ rooms: [row("Team", "one")] });
    await later(1_000);
    const before = looked.length;
    roomsStore.setState({ rooms: [row("Team", "two")] });
    await later(1_000);
    expect(looked).toHaveLength(before);
    rooms[ROOM] = [{ ...team, name: "Everybody" }];
    roomsStore.setState({ rooms: [row("Everybody", "two")] });
    await later(1_000);
    expect(state().rooms[ROOM][0].name).toBe("Everybody");
    stop();
  });

  it("keeps drafts and rooms references stable when an idle messages.next poll returns the same revision", async () => {
    const stop = await followed();
    const initialDrafts = state().drafts;
    const initialRooms = state().rooms;
    const looksBefore = looked.length;
    const snapshot = (initialDrafts ?? []).map((item) => ({ ...item }));
    // Simulate a server long-poll timeout returning cloned identical drafts at the same revision.
    keeper.operations["messages.next"] = async () => {
      await new Promise<void>((resolve) => setTimeout(resolve, 27_000));
      return { revision: 1, drafts: snapshot.map((item) => ({ ...item })) };
    };
    let notifications = 0;
    const unsub = proposedDraftsStore.subscribe(() => {
      notifications += 1;
    });
    // Advance across two full idle long-poll round trips so `heard()` actually runs twice.
    await later(2 * (BETWEEN_MS + 27_000) + 1_000);
    unsub();
    expect(polls).toBeGreaterThanOrEqual(2);
    expect(state().drafts).toBe(initialDrafts);
    expect(state().rooms).toBe(initialRooms);
    expect(looked).toHaveLength(looksBefore);
    expect(notifications).toBe(0);
    stop();
  });

  it("preserves the rooms reference when rooms_at returns identical room entries", async () => {
    const stop = await followed();
    const initialRooms = state().rooms;
    const looksBefore = looked.length;
    let notifications = 0;
    const unsub = proposedDraftsStore.subscribe(() => {
      notifications += 1;
    });
    accountsStore.setState({ accounts: [] });
    await later();
    unsub();
    expect(looked.length).toBeGreaterThan(looksBefore);
    expect(state().rooms).toBe(initialRooms);
    expect(notifications).toBe(0);
    stop();
  });
});

describe("the rows under the pointer", () => {
  /** Whether a press of Send on the first draft does anything now. */
  const pressed = async () => {
    const before = keeper.steps.length;
    const { rooms: held } = state();
    await sendDrafted("d1", held[ROOM][0]);
    return keeper.steps.length > before;
  };

  it("rest for a moment after a draft came, went, or its room said more", async () => {
    const stop = await followed();
    keeper.leave(draft("d3"));
    await later(BETWEEN_MS);
    expect(ids()).toEqual(["d1", "d2", "d3"]);
    expect(await pressed()).toBe(false);
    await later(RIPE_MS);
    await discardDrafted("d3");
    expect(await pressed()).toBe(false);
    await later(RIPE_MS);
    rooms[ROOM] = [{ ...team, name: "A much longer name than before" }];
    accountsStore.setState({ accounts: [] });
    await later();
    expect(await pressed()).toBe(false);
    await later(RIPE_MS);
    expect(await pressed()).toBe(true);
    stop();
  });

  it("rest when a draft begins to be sent, waits again or may have gone: its card says more", async () => {
    const stop = await followed();
    const { hold } = (await keeper.operations["messages.settle"]({
      draft: "d2",
      step: "sending",
    })) as { hold: string };
    await later(BETWEEN_MS);
    expect(state().drafts?.[1].state).toBe("sending");
    expect(await pressed()).toBe(false);
    await later(RIPE_MS);
    await keeper.operations["messages.settle"]({ draft: "d2", step: "failed", hold });
    await later(BETWEEN_MS);
    expect(await pressed()).toBe(false);
    await later(RIPE_MS);
    await keeper.operations["messages.settle"]({ draft: "d2", step: "sending" });
    await later(BETWEEN_MS + RIPE_MS);
    keeper.lapse("d2");
    await later(BETWEEN_MS);
    expect(await pressed()).toBe(false);
    await later(RIPE_MS);
    expect(await pressed()).toBe(true);
    stop();
  });

  it("rest when the line that says the list was not read comes or goes", async () => {
    const stop = await followed();
    refuse["messages.next"] = { code: "UNAVAILABLE", reason: "x", message: "Not attached." };
    refuse["messages.drafts"] = refuse["messages.next"];
    keeper.leave(draft("d3"));
    await later(BETWEEN_MS);
    expect(state().failed).toBe("Not attached.");
    expect(await pressed()).toBe(false);
    stop();
  });

  const key = (type: "keydown" | "keyup", name: string, repeat = false) =>
    document.dispatchEvent(new KeyboardEvent(type, { key: name, repeat }));
  const pointer = (type: string, buttons = 1) =>
    document.dispatchEvent(Object.assign(new Event(type), { pointerId: 1, buttons }));

  it.each([
    ["a pointer", () => pointer("pointerdown"), () => pointer("pointerup", 0)],
    ["Enter", () => key("keydown", "Enter"), () => key("keyup", "Enter")],
    ["Space", () => key("keydown", " "), () => key("keyup", " ")],
  ])("take no press that began before they moved, however long it is held: %s", async (_, down, up) => {
    const stop = await followed();
    down();
    await later(100);
    keeper.leave(draft("d3"));
    await later(BETWEEN_MS);
    // Held until long after the rows came to rest.
    await later(RIPE_MS * 10);
    up();
    expect(await pressed()).toBe(false);
    await later(RIPE_MS);
    // The next one was made at what stands there now.
    down();
    up();
    expect(await pressed()).toBe(true);
    stop();
  });

  it.each([
    [" ", "held since before", () => key("keydown", " ")],
    ["Enter", "held since before", () => key("keydown", "Enter")],
    // It went down in another window.
    [" ", "never seen to go down", () => {}],
    ["Enter", "never seen to go down", () => {}],
  ])("take no %j that repeats, %s they moved", async (name, _, down) => {
    const stop = await followed();
    down();
    await later(100);
    keeper.leave(draft("d3"));
    await later(BETWEEN_MS + RIPE_MS);
    key("keydown", name, true);
    expect(await pressed()).toBe(false);
    await later(RIPE_MS);
    key("keydown", name, true);
    expect(await pressed()).toBe(false);
    key("keyup", name);
    await later(RIPE_MS);
    key("keydown", name);
    expect(await pressed()).toBe(true);
    stop();
  });

  it("take none while anything is held since before they moved, whatever was pressed after it", async () => {
    const stop = await followed();
    pointer("pointerdown");
    // Still held: it only moves.
    pointer("pointermove", 1);
    await later(100);
    keeper.leave(draft("d3"));
    await later(BETWEEN_MS + RIPE_MS);
    key("keydown", "Enter");
    expect(await pressed()).toBe(false);
    stop();
  });

  /** A press, or what is none, that is never heard to end; and what tells of it. */
  const unended: [string, () => void][] = [
    // Some systems tell only every other time.
    ["Caps Lock", () => key("keydown", "CapsLock")],
    ["another key", () => key("keydown", "v")],
    [
      "a pointer let go outside the window",
      () => {
        pointer("pointerdown");
        pointer("pointermove", 0);
      },
    ],
    [
      "a pointer that began to drag",
      () => {
        pointer("pointerdown");
        document.dispatchEvent(new Event("dragstart"));
      },
    ],
    [
      "a pointer that asked for a menu of the system",
      () => {
        pointer("pointerdown");
        document.dispatchEvent(new Event("contextmenu"));
      },
    ],
    [
      "a key let go in another window",
      () => {
        key("keydown", "Enter");
        window.dispatchEvent(new Event("blur"));
      },
    ],
    [
      "a key let go while the page was hidden",
      () => {
        key("keydown", "Enter");
        const hidden = vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
        document.dispatchEvent(new Event("visibilitychange"));
        hidden.mockRestore();
      },
    ],
    [
      "a key let go while a Mac's ⌘ was held",
      () => {
        key("keydown", "Meta");
        key("keydown", "Enter");
        key("keyup", "Meta");
      },
    ],
  ];
  it.each(unended)("lock nobody out after %s", async (_, begin) => {
    const stop = await followed();
    begin();
    keeper.leave(draft("d3"));
    await later(BETWEEN_MS);
    expect(await pressed()).toBe(false);
    await later(RIPE_MS);
    // Also for a click that nobody pressed for, a screen reader's.
    expect(await pressed()).toBe(true);
    stop();
  });

  it("rest when this window begins to send one, and when it no longer does: its card says more", async () => {
    const stop = await followed();
    let answer = () => {};
    answering = (rooms) => new Promise((resolve) => (answer = () => resolve(rooms)));
    // The room is not what was read: keeper never hears of it.
    const sent = sendDrafted("d2", { ...team, name: "As it was" });
    answering = async (rooms) => rooms;
    expect(await pressed()).toBe(false);
    await later(RIPE_MS);
    answer();
    expect(await sent).toBe(false);
    expect([keeper.steps, state().sending]).toEqual([[], []]);
    expect(await pressed()).toBe(false);
    await later(RIPE_MS);
    expect(await pressed()).toBe(true);
    stop();
  });

  it("do not rest again for an answer that says what is there", async () => {
    const stop = await followed();
    accountsStore.setState({ accounts: [] });
    await later();
    expect(await pressed()).toBe(true);
    stop();
  });
});

describe("sending", () => {
  it("says that it begins, sends what is shown to the account chosen, and says that it went", async () => {
    const stop = await followed();
    editDrafted("d1", "my words");
    const order: string[] = [];
    vi.mocked(approveDraft).mockImplementation(async (...args) => {
      order.push(...keeper.steps, args.join(" "));
    });
    expect(await sendDrafted("d1", team)).toBe(true);
    // The address goes along: Rust looks once more whether it leads there.
    expect(order).toEqual(["d1 sending", `a !team:h my words ${ROOM}`]);
    expect(keeper.steps).toEqual(["d1 sending", "d1 sent"]);
    expect(ids()).toEqual(["d2"]);
    expect(state().edits).toEqual({});
    stop();
  });

  it("sends once however often it is pressed", async () => {
    const stop = await followed();
    await Promise.all([sendDrafted("d1", team), sendDrafted("d1", team)]);
    await sendDrafted("d1", team);
    expect(approveDraft).toHaveBeenCalledTimes(1);
    stop();
  });

  it("does nothing with the draft that takes the place of one that went", async () => {
    const stop = await followed();
    await sendDrafted("d1", team);
    // The second half of a double click.
    await sendDrafted("d2", team);
    await discardDrafted("d2");
    expect(approveDraft).toHaveBeenCalledTimes(1);
    expect(ids()).toEqual(["d2"]);
    await later(RIPE_MS);
    await sendDrafted("d2", team);
    expect(approveDraft).toHaveBeenCalledTimes(2);
    stop();
  });

  it.each([
    ["the account left it", []],
    ["another account is in it now", [{ ...team, accountId: "b" }]],
    ["it has another name", [{ ...team, name: "Everybody" }]],
    ["more people read it", [{ ...team, members: 400 }]],
  ])("sends nothing where the room is not what the person read: %s", async (_, now) => {
    const stop = await followed();
    // Nobody told this window yet.
    rooms[ROOM] = now;
    expect(await sendDrafted("d1", team)).toBe(false);
    expect([keeper.steps, vi.mocked(approveDraft).mock.calls]).toEqual([[], []]);
    // The card has the new answer to say.
    expect(state().rooms[ROOM]).toEqual(now);
    stop();
  });

  it("sends nothing where the room cannot be looked at", async () => {
    const stop = await followed();
    answering = async () => {
      throw { code: "internal", message: "Locked." };
    };
    expect(await sendDrafted("d1", team)).toBe(false);
    expect([keeper.steps, said.mock.calls]).toEqual([[], [["Locked."]]]);
    stop();
  });

  it("sends nothing where keeper did not take note of it first", async () => {
    const stop = await followed();
    refuse.sending = { code: "NOT_FOUND", reason: "unknown_draft", message: "No such draft." };
    await sendDrafted("d1", team);
    expect(approveDraft).not.toHaveBeenCalled();
    expect(said).toHaveBeenCalledWith("No such draft.");
    expect(state().sending).toEqual([]);
    stop();
  });

  it("keeps the draft, with what the person changed, when it could not be sent", async () => {
    const stop = await followed();
    editDrafted("d1", "my words");
    vi.mocked(approveDraft).mockRejectedValue(new Error("offline"));
    await sendDrafted("d1", team);
    await later(BETWEEN_MS);
    expect(keeper.steps).toEqual(["d1 sending", "d1 failed"]);
    expect(ids()).toEqual(["d1", "d2"]);
    expect(state().edits).toEqual({ d1: "my words" });
    expect(said).toHaveBeenCalledTimes(1);
    stop();
  });

  it("is being sent until keeper says otherwise, and asks once nobody ended it", async () => {
    const stop = await followed();
    refuse.sent = { code: "UNAVAILABLE", reason: "disconnected", message: "gone" };
    await sendDrafted("d1", team);
    await later(BETWEEN_MS);
    const stands = () => standingOf(state().drafts?.[0] as MessagesDraftVm, state().sending);
    expect(stands()).toBe("sending");
    // Nothing is done with it meanwhile: whoever began may still be about it.
    await sendDrafted("d1", team);
    expect(approveDraft).toHaveBeenCalledTimes(1);
    keeper.lapse("d1");
    await later(BETWEEN_MS);
    expect(stands()).toBe("maybe_sent");
    // Pressed again on purpose, it is sent again: the person was asked.
    refuse = {};
    restForTest();
    await sendDrafted("d1", team);
    expect(approveDraft).toHaveBeenCalledTimes(2);
    expect(ids()).toEqual(["d2"]);
    stop();
  });

  it("sends nothing empty, and nothing that a composer would run", async () => {
    const stop = await followed();
    for (const text of ["  \n", "/leave", " /me waves\n"]) {
      editDrafted("d1", text);
      expect(await sendDrafted("d1", team)).toBe(false);
    }
    expect(keeper.steps).toEqual([]);
    stop();
  });
});

describe("a window that stalled", () => {
  /** This window held the draft, and another began anew before it went on. */
  const overtaken = async () => {
    keeper.lapse("d1");
    return (await keeper.operations["messages.settle"]({ draft: "d1", step: "sending" })) as {
      hold: string;
    };
  };

  it("frees nothing of the window that holds the draft now", async () => {
    const stop = await followed();
    let second = { hold: "" };
    vi.mocked(approveDraft).mockImplementation(async () => {
      second = await overtaken();
      throw new Error("offline");
    });
    await sendDrafted("d1", team);
    await later(BETWEEN_MS);
    expect(state().drafts?.[0]).toMatchObject({ id: "d1", state: "sending" });
    await keeper.operations["messages.settle"]({ draft: "d1", step: "sent", hold: second.hold });
    stop();
  });

  it("removes nothing of it either, and the draft asks once that one fails", async () => {
    const stop = await followed();
    let second = { hold: "" };
    vi.mocked(approveDraft).mockImplementation(async () => {
      second = await overtaken();
    });
    await sendDrafted("d1", team);
    await later(BETWEEN_MS);
    expect(ids()).toEqual(["d1", "d2"]);
    await keeper.operations["messages.settle"]({ draft: "d1", step: "failed", hold: second.hold });
    await later(BETWEEN_MS);
    expect(state().drafts?.[0]).toMatchObject({ id: "d1", state: "maybe_sent" });
    stop();
  });

  it("does not send what it no longer surely holds", async () => {
    const stop = await followed();
    const settle = keeper.operations["messages.settle"];
    // The yes came, and the window slept before it heard it.
    keeper.operations["messages.settle"] = async (input) => {
      const answer = await settle(input);
      if ((input as { step: string }).step === "sending") vi.setSystemTime(Date.now() + 25_000);
      return answer;
    };
    expect(await sendDrafted("d1", team)).toBe(false);
    expect(approveDraft).not.toHaveBeenCalled();
    expect(keeper.steps).toEqual(["d1 sending", "d1 failed"]);
    stop();
  });
});

describe("opening one in Approvals", () => {
  afterEach(() => {
    primaryViewStore.getState().setView("inbox");
    homeStore.getState().reset();
  });

  it("goes there, and does nothing with it", async () => {
    const stop = await followed();
    openInApprovals("d2");
    expect(primaryViewStore.getState().view).toBe("approval");
    expect(state().opened).toBe("d2");
    expect(keeper.steps).toEqual([]);
    stop();
  });

  it.each([
    ["leaves the open chat where only one column is there", true, null],
    [
      "keeps the chat open where Approvals takes its place",
      false,
      { accountId: "a", roomId: "!team:h" },
    ],
  ])("%s", (_, narrow, selected) => {
    vi.stubGlobal("matchMedia", () => ({ matches: narrow }));
    roomsStore.getState().selectRoom({ accountId: "a", roomId: "!team:h" });
    openInApprovals("d2");
    expect(roomsStore.getState().selected).toEqual(selected);
    vi.unstubAllGlobals();
  });

  it("stays, and says why, where Approvals is hidden", () => {
    homeStore.getState().applyHome({ hiddenViews: ["approval"] } as unknown as HomeVm);
    openInApprovals("d2");
    expect([primaryViewStore.getState().view, state().opened]).toEqual(["inbox", null]);
    expect(said).toHaveBeenCalledTimes(1);
  });
});

describe("discarding", () => {
  it("takes it off at once, and once however often it is pressed", async () => {
    const stop = await followed();
    const pressed = [discardDrafted("d1"), discardDrafted("d1")];
    expect(await Promise.all(pressed)).toEqual([true, false]);
    expect([keeper.steps, ids()]).toEqual([["d1 discarded"], ["d2"]]);
    expect(said).not.toHaveBeenCalled();
    stop();
  });

  it("keeps it on the list when it could not be taken off", async () => {
    const stop = await followed();
    refuse.discarded = { code: "INTERNAL", reason: "drafts_store", message: "The disk is full." };
    expect(await discardDrafted("d1")).toBe(false);
    expect(ids()).toEqual(["d1", "d2"]);
    expect(said).toHaveBeenCalledWith("The disk is full.");
    stop();
  });
});
