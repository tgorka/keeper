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
import { approveDraft, invoke } from "@/lib/ipc/client";
import type { AddressedRoomVm } from "@/lib/ipc/gen/AddressedRoomVm";
import type { MessagesDraftVm } from "@/lib/ipc/gen/MessagesDraftVm";
import {
  BETWEEN_MS,
  clearDrafted,
  editDrafted,
  followDrafted,
  proposedDraftsStore,
  RIPE_MS,
  resetDraftedForTest,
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
const draft = (id: string, more: Partial<MessagesDraftVm> = {}): MessagesDraftVm => ({
  id,
  room: ROOM,
  text: `text of ${id}`,
  session: null,
  from: null,
  door: "mcp",
  atMs: 5,
  state: "waiting",
  ...more,
});

/** keeper's module: the list, its revision, and every step it was told. */
let list: MessagesDraftVm[];
let revision: number;
let steps: string[];
let refuse: Partial<Record<string, unknown>>;
let waits: ((value: unknown) => void)[];
const answer = () => ({ revision, drafts: list });

const later = (ms = 0) => vi.advanceTimersByTimeAsync(ms);
const state = () => proposedDraftsStore.getState();
const ids = () => state().drafts?.map(({ id }) => id);

function moved(next: MessagesDraftVm[]) {
  list = next;
  revision += 1;
  for (const wake of waits.splice(0)) wake(answer());
}

beforeEach(() => {
  vi.useFakeTimers({ now: 1_000_000 });
  resetDraftedForTest();
  said.mockReset();
  list = [draft("d1"), draft("d2")];
  revision = 1;
  steps = [];
  refuse = {};
  waits = [];
  vi.mocked(approveDraft).mockReset().mockResolvedValue(undefined);
  vi.mocked(invoke)
    .mockReset()
    .mockImplementation(async (command, args) => {
      expect(command).toBe("rooms_at");
      const { addresses } = args as { addresses: string[] };
      return addresses.map((address) => ({
        address,
        uri: address,
        rooms: address === ROOM ? [team] : [],
      }));
    });
  resetCoreClientForTest({
    call: async (operation: string, input: { draft: string; step: string; revision: number }) => {
      const step = operation === "messages.settle" ? input.step : operation;
      if (refuse[step] !== undefined) throw refuse[step];
      if (operation === "messages.drafts") return answer();
      if (operation === "messages.next") {
        if (input.revision !== revision) return answer();
        return await new Promise((resolve) => waits.push(resolve));
      }
      steps.push(`${input.draft} ${step}`);
      const next = list.flatMap((one) => {
        if (one.id !== input.draft) return [one];
        if (step === "sending") return [{ ...one, state: "sending" as const }];
        return step === "failed" ? [{ ...one, state: "waiting" as const }] : [];
      });
      moved(next);
      return { revision };
    },
  } as unknown as CoreClient);
});

afterEach(() => {
  resetDraftedForTest();
  resetCoreClientForTest();
  vi.useRealTimers();
});

describe("reading", () => {
  it("asks once for whoever looks, with the rooms the drafts name, and hears of a new one", async () => {
    const [first, second] = [followDrafted(), followDrafted()];
    await later();
    expect(ids()).toEqual(["d1", "d2"]);
    expect(state().rooms[ROOM]).toEqual([team]);
    expect(invoke).toHaveBeenCalledTimes(1);
    await later(BETWEEN_MS);
    moved([...list, draft("d3", { room: "matrix:roomid/other:h" })]);
    await later();
    expect(ids()).toEqual(["d1", "d2", "d3"]);
    expect(state().rooms["matrix:roomid/other:h"]).toEqual([]);
    first();
    second();
    await later(BETWEEN_MS);
    const waiting = waits.length;
    await later(120_000);
    expect(waits.length).toBe(waiting);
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
    moved(list);
    await later(BETWEEN_MS);
    expect(state()).toMatchObject({ failed: "Not attached." });
    expect(ids()).toEqual(["d1", "d2"]);
    refuse = {};
    await later(60_000);
    expect(state().failed).toBeNull();
    stop();
  });
});

describe("sending", () => {
  it("says that it begins, sends what is shown to the account chosen, and says that it went", async () => {
    const stop = followDrafted();
    await later();
    editDrafted("d1", "my words");
    const order: string[] = [];
    vi.mocked(approveDraft).mockImplementation(async (...args) => {
      order.push(...steps, args.join(" "));
    });
    await sendDrafted("d1", team);
    expect(order).toEqual(["d1 sending", "a !team:h my words"]);
    expect(steps).toEqual(["d1 sending", "d1 sent"]);
    expect(ids()).toEqual(["d2"]);
    expect(state().edits).toEqual({});
    stop();
  });

  it("sends once however often it is pressed", async () => {
    const stop = followDrafted();
    await later();
    await Promise.all([sendDrafted("d1", team), sendDrafted("d1", team)]);
    await sendDrafted("d1", team);
    expect(approveDraft).toHaveBeenCalledTimes(1);
    stop();
  });

  it("does nothing with the draft that takes the place of one that went", async () => {
    const stop = followDrafted();
    await later();
    await sendDrafted("d1", team);
    // The second half of a double click.
    await sendDrafted("d2", team);
    await clearDrafted("d2", "discarded");
    expect(approveDraft).toHaveBeenCalledTimes(1);
    expect(ids()).toEqual(["d2"]);
    await later(RIPE_MS);
    await sendDrafted("d2", team);
    expect(approveDraft).toHaveBeenCalledTimes(2);
    stop();
  });

  it("sends nothing where keeper did not take note of it first", async () => {
    const stop = followDrafted();
    await later();
    refuse.sending = { code: "NOT_FOUND", reason: "unknown_draft", message: "No such draft." };
    await sendDrafted("d1", team);
    expect(approveDraft).not.toHaveBeenCalled();
    expect(said).toHaveBeenCalledWith("No such draft.");
    expect(state().sending).toEqual([]);
    stop();
  });

  it("keeps the draft, with what the person changed, when it could not be sent", async () => {
    const stop = followDrafted();
    await later();
    editDrafted("d1", "my words");
    vi.mocked(approveDraft).mockRejectedValue(new Error("offline"));
    await sendDrafted("d1", team);
    await later(BETWEEN_MS);
    expect(steps).toEqual(["d1 sending", "d1 failed"]);
    expect(ids()).toEqual(["d1", "d2"]);
    expect(state().edits).toEqual({ d1: "my words" });
    expect(said).toHaveBeenCalledTimes(1);
    stop();
  });

  it("asks of one that went but could not be noted, and of one another start was sending", async () => {
    const stop = followDrafted();
    await later();
    refuse.sent = { code: "UNAVAILABLE", reason: "disconnected", message: "gone" };
    await sendDrafted("d1", team);
    await later(BETWEEN_MS);
    const [one] = state().drafts ?? [];
    expect([one.state, standingOf(one, state().sending)]).toEqual(["sending", "maybe_sent"]);
    // Pressed again on purpose, it is sent again: the person was asked.
    refuse = {};
    await sendDrafted("d1", team);
    expect(steps).toEqual(["d1 sending", "d1 failed", "d1 sending", "d1 sent"]);
    stop();
  });

  it("sends nothing empty, and nothing that a composer would run", async () => {
    const stop = followDrafted();
    await later();
    for (const text of ["  \n", "/leave", " /me waves\n"]) {
      editDrafted("d1", text);
      expect(await sendDrafted("d1", team)).toBe(false);
    }
    expect(steps).toEqual([]);
    stop();
  });
});

describe("clearing", () => {
  it("clears one at once, and one that went by saying that it went", async () => {
    const stop = followDrafted();
    await later();
    await clearDrafted("d1", "discarded");
    expect([steps, ids()]).toEqual([["d1 discarded"], ["d2"]]);
    moved([draft("d2", { state: "sending" })]);
    await later(RIPE_MS);
    await clearDrafted("d2", "discarded");
    expect(steps).toEqual(["d1 discarded", "d2 sent"]);
    stop();
  });

  it("clears it once however often it is pressed", async () => {
    const stop = followDrafted();
    await later();
    const pressed = [clearDrafted("d1", "discarded"), clearDrafted("d1", "discarded")];
    expect(await Promise.all(pressed)).toEqual([true, false]);
    expect(steps).toEqual(["d1 discarded"]);
    expect(said).not.toHaveBeenCalled();
    stop();
  });

  it("keeps it on the list when it could not be cleared", async () => {
    const stop = followDrafted();
    await later();
    refuse.discarded = { code: "INTERNAL", reason: "drafts_store", message: "The disk is full." };
    expect(await clearDrafted("d1", "discarded")).toBe(false);
    expect(ids()).toEqual(["d1", "d2"]);
    expect(said).toHaveBeenCalledWith("The disk is full.");
    stop();
  });
});
