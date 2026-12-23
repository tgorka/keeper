/** keeper says that it quits, and every composer writes what it waits with. */
import { act, renderHook } from "@testing-library/react";
import { expect, it, vi } from "vitest";

const heard = vi.hoisted(() => ({ said: new Map<string, () => void>(), left: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (event: string, on: () => void) => {
    heard.said.set(event, on);
    return heard.left;
  }),
}));

import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { QUITTING_EVENT, useQuitting } from "@/hooks/use-quitting";
import { writesWhenAsked } from "@/lib/draft-writes";

it("writes on keeper's word, under the name keeper says it by, until the page is left", async () => {
  const write = vi.fn();
  writesWhenAsked(write);
  const { unmount } = renderHook(() => useQuitting());
  await act(async () => {});
  expect(write).not.toHaveBeenCalled();
  heard.said.get(QUITTING_EVENT)?.();
  expect(write).toHaveBeenCalledTimes(1);
  unmount();
  expect(heard.left).toHaveBeenCalledTimes(1);
  const rust = resolve(import.meta.dirname, "../../src-tauri/crates/keeper/src/quitting.rs");
  expect(readFileSync(rust, "utf8")).toContain(`"${QUITTING_EVENT}"`);
});
