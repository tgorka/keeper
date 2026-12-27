/**
 * No feature takes its place off the map while it still reads: its flag would go, the others would move
 * into its room, and move back under the hand of whoever is about to press one. Until a feed knows
 * whether there is anything of it here, its place says that it is loading, as before its code came.
 */
import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

/** Nothing the shell or keeper's core is asked is ever answered. */
vi.mock("@tauri-apps/api/core", async (original) => ({
  ...(await original<typeof import("@tauri-apps/api/core")>()),
  invoke: () => new Promise(() => {}),
  // The real one needs the shell, and would answer with a failure.
  Channel: class {
    onmessage = () => {};
  },
}));
vi.mock("@tauri-apps/api/event", async (original) => ({
  ...(await original<typeof import("@tauri-apps/api/event")>()),
  listen: () => new Promise(() => {}),
}));

import { moduleOf, NODE_SLOTS, NODE_VIEW_SLOT } from "@/lib/contributions/nodes";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import { PLACE_FEEDS } from "./feeds";
import type { NodeAt } from "./module-nodes";
import { drawnStore, publishedStore, showPlaces } from "./published";

const silent = {
  call: () => new Promise(() => {}),
  watch: () => ({ started: new Promise(() => {}), stop: () => {}, done: new Promise(() => {}) }),
} as unknown as CoreClient;

const AT: readonly NodeAt[] = [{ domain: "alpha", server: "https://hq.example", node: "n-1" }];
const NONE: readonly never[] = [];

const VIEWS = Object.entries(NODE_SLOTS[NODE_VIEW_SLOT]).map(([fill, View]) => {
  const module = moduleOf(fill);
  return [module, () => <View module={module} space="stone" settings={NONE} at={AT} />] as const;
});
const FEEDS = PLACE_FEEDS.map(([id, Feed]) => [id, () => <Feed />] as const);

beforeEach(() => {
  drawnStore.setState({ drawn: false });
  resetCoreClientForTest(silent);
});
afterEach(() => {
  cleanup();
  resetCoreClientForTest();
});

describe("while keeper answers nothing yet", () => {
  it.each([...VIEWS, ...FEEDS])("%s stays where it is", async (id, Its) => {
    const place = () => publishedStore.getState().places.find((one) => one.id === id);
    render(<Its />);
    const loading = place()?.reading.text;
    act(() => showPlaces([]));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 5));
      await vi.dynamicImportSettled();
      await new Promise((resolve) => setTimeout(resolve, 30));
    });
    // One that is not wanted on this device said nothing to begin with.
    expect([loading, place() !== undefined]).toEqual([loading, loading !== undefined]);
  });
});
