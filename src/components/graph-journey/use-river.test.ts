/** What `useRiver` reads again after a decision taken on a stone (all-in-river Story 2.2, E02-REQ-06), and after a journey that did not come. */
import { act, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type {
  GraphFindInput,
  GraphRiverInput,
  GraphWatchOutput,
  ViewNode,
} from "@/lib/core/gen/operations";
import { domainsMoved } from "@/lib/domains-moved";
import {
  findNodes,
  RIVER_DOMAIN,
  RIVER_IDS,
  riverFrame,
  riverViewNode,
} from "../../../dev/river-fixture";
import { driveKey } from "./atlas";
import { BARE_TRIES, FIRST_WAIT_MS, useRiver } from "./use-river";

afterEach(() => resetCoreClientForTest());

/** Frames of the fixture's one drive; `held` is waited for before one is answered, `lookup` before a node is found. */
function river() {
  const asked: GraphRiverInput[] = [];
  let hear = (_: GraphWatchOutput) => {};
  const state = {
    asked,
    /** What this device lists, and whether the drive's graph is on it. */
    domains: () => Promise.resolve([RIVER_DOMAIN]),
    here: true,
    held: Promise.resolve(),
    lookup: Promise.resolve(),
    /** Something of the drive changed. */
    change: () =>
      hear({
        domain: RIVER_DOMAIN.domain,
        revision: `later-${asked.length}`,
        changed: [],
        more: true,
      }),
  };
  resetCoreClientForTest({
    async call(operation: string, input: unknown) {
      if (operation === "app.domains") return { domains: await state.domains() };
      if (operation === "graph.find" || operation === "graph.view_node") {
        await state.lookup;
        return operation === "graph.find"
          ? findNodes(input as GraphFindInput)
          : riverViewNode(input as ViewNode);
      }
      if (operation !== "graph.river") {
        throw { code: "NOT_FOUND", reason: "unknown_operation", message: "no", retryable: false };
      }
      asked.push(input as GraphRiverInput);
      await state.held;
      if (!state.here) {
        throw {
          code: "UNAVAILABLE",
          reason: "graph_unavailable",
          message: "This domain's graph is not on this device yet.",
          retryable: true,
        };
      }
      return riverFrame(input as GraphRiverInput);
    },
    watch: (_: string, __: unknown, { onEvent }: { onEvent(event: GraphWatchOutput): void }) => {
      hear = onEvent;
      return { started: Promise.resolve(), stop() {} };
    },
    describe: () => Promise.reject(new Error("not in this test")),
  } as unknown as CoreClient);
  return state;
}

it("reads the stone shown again after a decision, and lets one on its way land fresh", async () => {
  const state = river();
  const { result } = renderHook(() => useRiver());
  await waitFor(() => expect(result.current).toMatchObject({ status: "ready", error: null }));
  const fresh = () => result.current.isFrameDriveFresh(driveKey(RIVER_DOMAIN));
  await waitFor(() => expect(fresh()).toBe(true));

  const before = state.asked.length;
  await act(async () => result.current.retry(true));
  await waitFor(() => expect(state.asked.length).toBeGreaterThan(before));
  await waitFor(() => expect(fresh()).toBe(true));

  let land = () => {};
  state.held = new Promise((resolve) => {
    land = resolve;
  });
  act(() => result.current.travel(RIVER_IDS.notes, 2));
  const onTheWay = state.asked.length;
  act(() => result.current.retry(true));
  expect(state.asked).toHaveLength(onTheWay);
  await act(async () => land());
  await waitFor(() => expect(result.current.frame?.focus).toBe(RIVER_IDS.notes));
  expect(fresh()).toBe(true);
});

/** The river at its first frame, with what tells whether the stone on screen was read since the last change. */
async function standing() {
  const state = river();
  const { result } = renderHook(() => useRiver());
  await waitFor(() => expect(result.current.frame).not.toBeNull());
  const fresh = () => result.current.isFrameDriveFresh(driveKey(RIVER_DOMAIN));
  await waitFor(() => expect(fresh()).toBe(true));
  const home = result.current.frame?.focus;
  return { state, result, fresh, home };
}
/** What waits until it is told to go on. */
function gate() {
  let open = () => {};
  const shut = new Promise<void>((resolve) => {
    open = resolve;
  });
  return { shut, open: () => act(async () => open()) };
}

it("reads the stone they stay at when it changed during a journey that is stopped", async () => {
  const { state, result, fresh, home } = await standing();
  const { shut, open } = gate();
  state.held = shut;
  act(() => result.current.travel(RIVER_IDS.notes, 2));
  act(() => state.change());
  expect(fresh()).toBe(false);
  act(() => result.current.stay());
  await open();
  await waitFor(() => expect(fresh()).toBe(true));
  expect(result.current.frame?.focus).toBe(home);
  expect(result.current.settled()).toBe(true);
});

it("does not read what they leave over a step that still looks for its stone", async () => {
  const { state, result, fresh } = await standing();
  const { shut, open } = gate();
  state.lookup = shut;
  const { shown } = result.current;
  const became = vi.fn();
  act(() => void result.current.revisit({ ...shown, focus: RIVER_IDS.notes }, 0).then(became));
  const before = state.asked.length;
  act(() => state.change());
  expect(state.asked).toHaveLength(before);
  expect(result.current.settled()).toBe(false);
  await open();
  await waitFor(() => expect(result.current.frame?.focus).toBe(RIVER_IDS.notes));
  expect(became).toHaveBeenCalledWith("landed");
  expect(fresh()).toBe(true);
});

it("reads the stone they stay at when the one a step looked for is gone", async () => {
  const { state, result, fresh, home } = await standing();
  const { shut, open } = gate();
  state.lookup = shut;
  const { shown } = result.current;
  const became = vi.fn();
  act(() => void result.current.revisit({ ...shown, focus: "n-nowhere" }, 0).then(became));
  act(() => state.change());
  await open();
  await waitFor(() => expect(became).toHaveBeenCalledWith("gone"));
  await waitFor(() => expect(fresh()).toBe(true));
  expect(result.current.frame?.focus).toBe(home);
});

it("reads a stone that changed on the way to it, though a step before still looks for its own", async () => {
  const { state, result, fresh } = await standing();
  const lookup = gate();
  state.lookup = lookup.shut;
  const { shown } = result.current;
  act(() => void result.current.revisit({ ...shown, focus: RIVER_IDS.notes }, 0));
  const { shut, open } = gate();
  state.held = shut;
  act(() => result.current.travel(RIVER_IDS.sessions, 2));
  act(() => state.change());
  await open();
  await waitFor(() => expect(result.current.frame?.focus).toBe(RIVER_IDS.sessions));
  await waitFor(() => expect(fresh()).toBe(true));
  expect(result.current.settled()).toBe(true);
  await lookup.open();
  expect(result.current.frame?.focus).toBe(RIVER_IDS.sessions);
});

it("says of a frame whether a step brought it", async () => {
  const { state, result, fresh } = await standing();
  expect(result.current.stepped).toBe(false);
  act(() => result.current.travel(RIVER_IDS.notes, 2));
  act(() => state.change());
  await waitFor(() => expect(result.current.frame?.focus).toBe(RIVER_IDS.notes));
  await waitFor(() => expect(fresh()).toBe(true));
  expect(result.current.stepped).toBe(true);
  const { frame } = result.current;
  act(() => state.change());
  await waitFor(() => expect(result.current.frame).not.toBe(frame));
  expect(result.current.stepped).toBe(false);
});

/** Another drive than the fixture's, of the same server. */
const OTHER = { ...RIVER_DOMAIN, domain: "neuradrive" };

it("has its drive once the device is paired, with no new start", async () => {
  const state = river();
  state.domains = async () => [];
  const { result } = renderHook(() => useRiver());
  await waitFor(() => expect(result.current.status).toBe("no-domain"));

  state.domains = async () => [RIVER_DOMAIN];
  act(() => domainsMoved());
  await waitFor(() => expect(result.current).toMatchObject({ status: "ready", error: null }));
});

it("leaves a map that shows a drive alone, whatever drives there are now", async () => {
  const state = river();
  let reads = 0;
  state.domains = async () => {
    reads += 1;
    return [RIVER_DOMAIN];
  };
  const { result } = renderHook(() => useRiver());
  await waitFor(() => expect(result.current.status).toBe("ready"));
  const { frame } = result.current;
  const before = { asked: state.asked.length, reads };
  for (const now of [[RIVER_DOMAIN], [OTHER], []]) {
    state.domains = async () => {
      reads += 1;
      return now;
    };
    await act(async () => domainsMoved());
  }
  expect(result.current).toMatchObject({ status: "ready", domains: [RIVER_DOMAIN], error: null });
  expect(result.current.frame).toBe(frame);
  expect({ asked: state.asked.length, reads }).toEqual(before);
});

it("goes by the last answer when the drives were asked for twice", async () => {
  const state = river();
  state.domains = async () => [];
  const { result } = renderHook(() => useRiver());
  await waitFor(() => expect(result.current.status).toBe("no-domain"));

  // The first answer comes after the second, and is from before it.
  const answers: ((domains: (typeof RIVER_DOMAIN)[]) => void)[] = [];
  state.domains = () => new Promise((resolve) => answers.push(resolve));
  act(() => {
    domainsMoved();
    domainsMoved();
  });
  expect(answers).toHaveLength(2);
  await act(async () => answers[1]?.([RIVER_DOMAIN]));
  await waitFor(() => expect(result.current.status).toBe("ready"));
  await act(async () => answers[0]?.([]));
  expect(result.current).toMatchObject({ status: "ready", domains: [RIVER_DOMAIN] });
});

it("opens the focus it was asked for once its drive comes", async () => {
  const state = river();
  state.domains = async () => [OTHER];
  const focus = { domain: RIVER_DOMAIN.domain, node: RIVER_IDS.notes };
  const { result } = renderHook(() => useRiver(focus));
  await waitFor(() => expect(result.current.absent).toBe(RIVER_DOMAIN.domain));
  state.domains = async () => [OTHER, RIVER_DOMAIN];
  await act(async () => domainsMoved());
  await waitFor(() => expect(result.current).toMatchObject({ status: "ready", absent: null }));
});

it("asks again when the device was paired while its drives were being read", async () => {
  const state = river();
  let answer = () => {};
  state.domains = () =>
    new Promise((resolve) => {
      answer = () => resolve([]);
    });
  const { result } = renderHook(() => useRiver());
  await waitFor(() => expect(result.current.status).toBe("loading"));
  state.domains = async () => [RIVER_DOMAIN];
  act(() => domainsMoved());
  await act(async () => answer());
  await waitFor(() => expect(result.current.status).toBe("ready"));
});

/** A map of a drive whose graph is not on this device. */
async function bareRiver(asks: boolean) {
  const state = river();
  state.here = false;
  const { result, unmount } = renderHook(() => useRiver(undefined, true, asks));
  await waitFor(() => expect(result.current.status).toBe("unavailable"));
  const goBy = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));
  return { state, result, unmount, goBy };
}

describe("a drive whose graph is not here yet", () => {
  let seen: DocumentVisibilityState = "visible";
  beforeEach(() => {
    seen = "visible";
    vi.useFakeTimers({ shouldAdvanceTime: true });
    vi.spyOn(document, "visibilityState", "get").mockImplementation(() => seen);
  });
  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it("is drawn on a phone once it comes, unasked", async () => {
    const { state, result, goBy } = await bareRiver(true);
    await goBy(FIRST_WAIT_MS);
    expect(result.current.status).toBe("unavailable");
    state.here = true;
    await goBy(FIRST_WAIT_MS * 2);
    await waitFor(() => expect(result.current).toMatchObject({ status: "ready", error: null }));
    const drawn = state.asked.length;
    await goBy(FIRST_WAIT_MS * 100);
    expect(state.asked).toHaveLength(drawn);
  });

  it("is asked for a few times and then no more, and on a computer not at all", async () => {
    const phone = await bareRiver(true);
    const before = phone.state.asked.length;
    await phone.goBy(FIRST_WAIT_MS * 1_000);
    expect(phone.state.asked).toHaveLength(before + BARE_TRIES);
    phone.unmount();

    const computer = await bareRiver(false);
    const once = computer.state.asked.length;
    await computer.goBy(FIRST_WAIT_MS * 1_000);
    expect(computer.state.asked).toHaveLength(once);
  });

  it("is not asked for while nobody sees the map", async () => {
    const { state, goBy } = await bareRiver(true);
    const before = state.asked.length;
    seen = "hidden";
    await goBy(FIRST_WAIT_MS * 1_000);
    expect(state.asked).toHaveLength(before);
    seen = "visible";
    act(() => void document.dispatchEvent(new Event("visibilitychange")));
    await goBy(FIRST_WAIT_MS);
    expect(state.asked).toHaveLength(before + 1);
  });
});
