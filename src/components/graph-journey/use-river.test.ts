/** What `useRiver` reads again after a decision taken on a stone (all-in-river Story 2.2, E02-REQ-06). */
import { act, renderHook, waitFor } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type { GraphFindInput, GraphRiverInput, ViewNode } from "@/lib/core/gen/operations";
import {
  findNodes,
  RIVER_DOMAIN,
  RIVER_IDS,
  riverFrame,
  riverViewNode,
} from "../../../dev/river-fixture";
import { driveKey } from "./atlas";
import { useRiver } from "./use-river";

afterEach(() => resetCoreClientForTest());

/** Frames of the fixture's one drive; `held` is waited for before one is answered. */
function river() {
  const asked: GraphRiverInput[] = [];
  const state = { asked, held: Promise.resolve() };
  resetCoreClientForTest({
    async call(operation: string, input: unknown) {
      if (operation === "app.domains") return { domains: [RIVER_DOMAIN] };
      if (operation === "graph.find") return findNodes(input as GraphFindInput);
      if (operation === "graph.view_node") return riverViewNode(input as ViewNode);
      if (operation !== "graph.river") {
        throw { code: "NOT_FOUND", reason: "unknown_operation", message: "no", retryable: false };
      }
      asked.push(input as GraphRiverInput);
      await state.held;
      return riverFrame(input as GraphRiverInput);
    },
    watch: () => ({ started: Promise.resolve(), stop() {} }),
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
