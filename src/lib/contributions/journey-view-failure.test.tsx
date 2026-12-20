/**
 * The River view's boundary against the shell's own binding (no injected loader): the journey's
 * chunk is mocked to fail its first load, or its map to throw. A failed `lazy` must never latch —
 * Retry, and leaving the view and coming back, load the chunk again.
 */
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { JOURNEY_FAILED_SENTENCE, JourneyView } from "./journey-view";

const chunk = vi.hoisted(() => ({ loads: 0, failNext: 0, throwRender: false }));
vi.mock("@/components/graph-journey/river-view", () => {
  chunk.loads += 1;
  if (chunk.failNext > 0) {
    chunk.failNext -= 1;
    throw new Error("chunk failed");
  }
  return {
    default: function MockRiver() {
      if (chunk.throwRender) throw new Error("render failed");
      return <p>the map</p>;
    },
  };
});

const failures = vi.hoisted(() => ({ logged: [] as string[] }));
vi.mock("@/lib/failure", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/failure")>()),
  logFailure: (source: string) => () => {
    failures.logged.push(source);
  },
}));

afterEach(() => {
  failures.logged.length = 0;
  chunk.throwRender = false;
  vi.restoreAllMocks();
});

describe("the River view's boundary (INV-14, E02-REQ-22)", () => {
  it("says the map could not open when its chunk fails, and loads it again after leaving and coming back", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    chunk.failNext = 1;
    render(<JourneyView />);
    expect(await screen.findByRole("alert")).toHaveTextContent(JOURNEY_FAILED_SENTENCE);
    expect(failures.logged).toContain("journey.view");
    // Leave the view and come back: a fresh load, not the latched rejection.
    cleanup();
    render(<JourneyView />);
    expect(await screen.findByText("the map")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(chunk.loads).toBe(2);
  });

  it("contains a map that throws, and Retry draws it again", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    chunk.throwRender = true;
    render(<JourneyView />);
    expect(await screen.findByText(JOURNEY_FAILED_SENTENCE)).toBeInTheDocument();
    expect(failures.logged).toEqual(["journey.view"]);
    chunk.throwRender = false;
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByText("the map")).toBeInTheDocument();
  });
});
