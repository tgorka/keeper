/**
 * Spike comes once the map has drawn (`spike-later.tsx`), over the real River: nobody waits for him,
 * and nobody misses him where he does not come.
 */
import { screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { resetCoreClientForTest } from "@/lib/core";
import { enter, opened, rig, settle } from "@/test/river-map-rig";
import { SPIKE } from "./spike-later";

const failures = vi.hoisted(() => ({ said: [] as string[] }));
vi.mock("@/lib/failure", async (original) => ({
  ...(await original<typeof import("@/lib/failure")>()),
  logFailure: (source: string) => () => void failures.said.push(source),
}));

const spike = () => document.querySelector(".journey-spike");
const bough = () => document.querySelector(".journey-spike-pine");

afterEach(() => {
  resetCoreClientForTest();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("leaves the map whole when he does not come", async () => {
  vi.spyOn(SPIKE, "load").mockRejectedValue(new Error("no such file"));
  rig();
  await opened();
  await waitFor(() => expect(failures.said).toContain("journey.spike"));
  expect(spike()).toBeNull();
  expect(bough()).toBeInTheDocument();
  expect(screen.queryByRole("alert")).toBeNull();
  await enter("Notes");
});

it("is asked for once the map is drawn, never before, and stays", async () => {
  const load = vi.spyOn(SPIKE, "load");
  // No frame is drawn until it is let.
  let frames: FrameRequestCallback[] = [];
  vi.stubGlobal("requestAnimationFrame", (then: FrameRequestCallback) => frames.push(then));
  rig();
  const { view } = await opened();
  await settle();
  expect(load).not.toHaveBeenCalled();
  expect(spike()).toBeNull();
  // His bough is a part of the scene.
  expect(bough()).toBeInTheDocument();
  vi.unstubAllGlobals();
  const drawn = frames;
  frames = [];
  for (const then of drawn) then(performance.now());
  await waitFor(() => expect(spike()).toBeInTheDocument());
  expect(load).toHaveBeenCalledOnce();
  // Opened again, he is there with the map.
  view.unmount();
  rig();
  await opened();
  expect(spike()).toBeInTheDocument();
  expect(load).toHaveBeenCalledOnce();
});
