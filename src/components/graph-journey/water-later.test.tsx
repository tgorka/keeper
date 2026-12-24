/** The moving water comes once the map has drawn (`water-later.tsx`), and nobody misses it before. */
import { screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { resetCoreClientForTest } from "@/lib/core";
import { enter, opened, rig } from "@/test/river-map-rig";
import { MOVING_WATER } from "./water-later";

const failures = vi.hoisted(() => ({ said: [] as string[] }));
vi.mock("@/lib/failure", async (original) => ({
  ...(await original<typeof import("@/lib/failure")>()),
  logFailure: (source: string) => () => void failures.said.push(source),
}));

const water = () => document.querySelector(".journey-water");

afterEach(() => {
  resetCoreClientForTest();
  vi.restoreAllMocks();
});

it("leaves the map whole when it does not come", async () => {
  vi.spyOn(MOVING_WATER, "load").mockRejectedValue(new Error("no such file"));
  rig();
  await opened();
  await waitFor(() => expect(failures.said).toContain("journey.water"));
  expect(water()).toBeNull();
  expect(screen.queryByRole("alert")).toBeNull();
  await enter("Notes");
});

it("comes by itself after the map", async () => {
  rig();
  await opened();
  await waitFor(() => expect(water()).toBeInTheDocument());
});
