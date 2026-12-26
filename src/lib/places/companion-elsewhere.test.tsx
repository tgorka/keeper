import { afterEach, beforeEach, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  companionOpen: vi.fn(async () => true),
}));

import { companionOpen } from "@/lib/ipc/client";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { resetCompanionInsideForTest, riverMeasured } from "@/lib/stores/companion-inside";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { companionElsewhere } from "./companion-elsewhere";

const REF = { threadId: "t-1", environmentId: "env-1" };
const labels = (docked: boolean) =>
  companionElsewhere(REF, docked).map((entry) => (entry.kind === "item" ? entry.label : ""));
const has = (companionInside: boolean) =>
  capabilitiesStore.setState({
    capabilities: { ...DEFAULT_CAPABILITIES, companionInside },
  });

beforeEach(() => {
  has(true);
  resetCompanionInsideForTest({ main: true });
});
afterEach(() => {
  resetCompanionInsideForTest();
  has(false);
});

it("offers a node the place its own press does not take, and both beside keeper's chat", () => {
  expect(labels(false)).toEqual(["Open in a separate window"]);
  expect(labels(true)).toEqual(["Open in full screen", "Open in a separate window"]);
  resetCompanionInsideForTest({ main: true, window: true });
  expect(labels(false)).toEqual(["Open in full screen"]);
});

it("offers the map's stone where that has the room", () => {
  primaryViewStore.setState({ view: RIVER_VIEW });
  riverMeasured({ width: 1368, height: 910 });
  expect(labels(false)).toEqual(["Open in a separate window", "Open in full screen"]);
  expect(labels(true)[0]).toBe("Open on the stone");
  resetCompanionInsideForTest({ main: true, window: true });
  riverMeasured({ width: 1368, height: 910 });
  expect(labels(false)).toEqual(["Open on the stone", "Open in full screen"]);
});

it("offers nothing more where there is only the separate window", () => {
  has(false);
  expect(labels(true)).toEqual([]);
  has(true);
  resetCompanionInsideForTest();
  expect(labels(true)).toEqual([]);
});

it("opens the conversation of the node there", () => {
  const [entry] = companionElsewhere(REF, false);
  if (entry.kind === "item") entry.onSelect();
  expect(companionOpen).toHaveBeenCalledWith(REF);
});
