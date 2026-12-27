/** What follows the nodes of the modules in each drive, while it is quiet and after it. */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import { keepQuiet } from "@/lib/quiet";
import { CHANGED_WAIT_MS } from "./drive-folders";
import { followNodes } from "./follow-nodes";
import type { ModuleNodes } from "./module-nodes";

const pass = (ms: number) => vi.advanceTimersByTimeAsync(ms);
let ticks: Map<string, () => void>;
let asked: string[];
let node: string;
let stop: () => void;
let over = () => {};
const say = vi.fn<(nodes: ModuleNodes) => void>();

beforeEach(async () => {
  vi.useFakeTimers();
  ticks = new Map();
  asked = [];
  node = "j1";
  say.mockClear();
  resetCoreClientForTest({
    call: async (operation: string, input: { target?: { domain: string } }) => {
      if (operation === "app.domains") {
        return { domains: ["harbor", "highlands"].map((domain) => ({ domain, server: "s" })) };
      }
      asked.push(input.target?.domain ?? "");
      return { groups: [{ hits: [{ node: { id: node } }] }] };
    },
    watch: (_: string, input: { target: { domain: string } }, on: { onEvent(): void }) => {
      ticks.set(input.target.domain, on.onEvent);
      return { started: Promise.resolve(), stop: () => {} };
    },
  } as unknown as CoreClient);
  stop = followNodes(["jobs"], say);
  await pass(0);
  asked = [];
});
afterEach(() => {
  over();
  stop();
  resetCoreClientForTest();
  vi.useRealTimers();
});

it("only notes what moved while it is quiet, and reads each such drive once after it", async () => {
  over = keepQuiet();
  for (let i = 0; i < 4; i += 1) {
    ticks.get("harbor")?.();
    await pass(CHANGED_WAIT_MS);
  }
  expect(asked).toEqual([]);
  node = "j2";
  over();
  await pass(0);
  expect(asked).toEqual(["harbor"]);
  expect(say.mock.lastCall?.[0].get("jobs")?.[0]).toMatchObject({ domain: "harbor", node: "j2" });
  // It hears again.
  ticks.get("harbor")?.();
  await pass(CHANGED_WAIT_MS);
  expect(asked).toEqual(["harbor", "harbor"]);
});

it("reads nothing any more once it was stopped in the quiet", async () => {
  over = keepQuiet();
  ticks.get("harbor")?.();
  await pass(CHANGED_WAIT_MS);
  stop();
  over();
  await pass(CHANGED_WAIT_MS);
  expect(asked).toEqual([]);
});
