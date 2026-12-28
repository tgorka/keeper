import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Cypher, GraphCypherOutput } from "@/lib/core/gen/operations";
import { askGraph, BUSY } from "./ask-graph";

beforeEach(() => void vi.useFakeTimers());
afterEach(() => void vi.useRealTimers());

const QUESTION: Cypher = { target: { server: "s", domain: "harbor" }, query: "RETURN 1", limit: 1 };
const said = (message?: string) =>
  ({ ok: true, rows: [], problem: message && { message } }) as unknown as GraphCypherOutput;
function graph(...answers: GraphCypherOutput[]) {
  const call = vi.fn(async () => answers.shift() ?? said());
  return { call, client: { call } as unknown as Parameters<typeof askGraph>[0] };
}

it("asks again a moment after the graph was busy, and not at once", async () => {
  const { call, client } = graph(said(BUSY), said(BUSY), said());
  const answer = askGraph(client, QUESTION);
  await vi.advanceTimersByTimeAsync(900);
  expect(call).toHaveBeenCalledTimes(1);
  await vi.advanceTimersByTimeAsync(200);
  expect(call).toHaveBeenCalledTimes(2);
  await vi.advanceTimersByTimeAsync(3_000);
  expect((await answer).problem).toBeUndefined();
  expect(call.mock.calls).toEqual(Array(3).fill(["graph.cypher", QUESTION]));
});

it("gives the answer that it is busy after the third, and any other problem at once", async () => {
  const busy = graph(said(BUSY), said(BUSY), said(BUSY), said());
  const answer = askGraph(busy.client, QUESTION);
  await vi.advanceTimersByTimeAsync(60_000);
  expect((await answer).problem?.message).toBe(BUSY);
  expect(busy.call).toHaveBeenCalledTimes(3);

  const wrong = graph(said("Unknown name."), said());
  expect((await askGraph(wrong.client, QUESTION)).problem?.message).toBe("Unknown name.");
  expect(wrong.call).toHaveBeenCalledOnce();
});

it("knows the sentence as keeper-graph writes it", () => {
  const rust = resolve(
    import.meta.dirname,
    "../../src-tauri/crates/keeper-graph/src/cypher/asked.rs",
  );
  expect(readFileSync(rust, "utf8")).toContain(`"${BUSY}"`);
});
