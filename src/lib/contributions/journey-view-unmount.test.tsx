/**
 * The River view left while its chunk is still loading, and the load then fails: no boundary is
 * mounted to see it, so the loader itself must start the next generation — coming back loads the
 * chunk again instead of re-throwing the latched rejection. Its own file: the module's generation
 * is module state, and this case needs the first load of the module to fail.
 */
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { JourneyView } from "./journey-view";

const chunk = vi.hoisted(() => ({ loads: 0, release: null as (() => void) | null }));
vi.mock("@/components/graph-journey/river-view", async () => {
  chunk.loads += 1;
  if (chunk.loads === 1) {
    // The first load waits until the test lets it fail, after the view has left.
    await new Promise<void>((resolve) => {
      chunk.release = resolve;
    });
    throw new Error("chunk failed");
  }
  return { default: () => <p>the map</p> };
});

describe("the River view left while its chunk loads (INV-14)", () => {
  it("loads the chunk again after a failure no boundary saw", async () => {
    render(<JourneyView />);
    await waitFor(() => expect(chunk.release).not.toBeNull());
    // Leave the view, then let the pending load fail.
    cleanup();
    chunk.release?.();
    await new Promise((resolve) => setTimeout(resolve, 0));
    render(<JourneyView />);
    expect(await screen.findByText("the map")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(chunk.loads).toBe(2);
  });
});
