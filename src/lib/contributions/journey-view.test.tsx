/**
 * The River view's binding (INV-15): `VIEWS.journey` is the lazy wrapper, which says what is coming
 * while the `graph-journey` chunk loads and then draws the map.
 */
import { fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import { JOURNEY_FAILED_SENTENCE, JOURNEY_LOADING_SENTENCE, JourneyView } from "./journey-view";
import { VIEWS } from "./views";

const failures = vi.hoisted(() => ({ logged: [] as [string, unknown][] }));
vi.mock("@/lib/failure", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/failure")>()),
  logFailure: (source: string) => (raw: unknown) => {
    failures.logged.push([source, raw]);
  },
}));

afterEach(() => {
  resetCoreClientForTest();
  failures.logged.length = 0;
  vi.restoreAllMocks();
});

describe("the River view's binding (E02-REQ-48, INV-15)", () => {
  it("binds `journey` to the lazy wrapper, which loads the map", async () => {
    expect(VIEWS.journey).toBe(JourneyView);
    resetCoreClientForTest({
      call: async () => ({ domains: [] }),
      watch: () => ({ started: Promise.resolve(), stop() {} }),
      describe: () => Promise.reject(new Error("unused")),
    } as unknown as CoreClient);
    render(<JourneyView />);
    expect(screen.getByText(JOURNEY_LOADING_SENTENCE)).toBeInTheDocument();
    expect(await screen.findByText("No drive is on this device.")).toBeInTheDocument();
    expect(screen.getByRole("navigation", { name: "Breadcrumb" })).toBeInTheDocument();
  });

  it("says the map could not open when its chunk fails, logs it, and Retry loads it again", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    let attempts = 0;
    const load = () => {
      attempts += 1;
      if (attempts === 1) return Promise.reject(new Error("chunk failed"));
      return Promise.resolve({ default: () => <p>the map</p> });
    };
    render(<JourneyView load={load} />);
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(JOURNEY_FAILED_SENTENCE);
    expect(failures.logged.map(([source]) => source)).toContain("journey.view");
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByText("the map")).toBeInTheDocument();
    expect(attempts).toBe(2);
  });

  it("keeps a map that throws inside the view", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const Thrower = () => {
      throw new Error("render failed");
    };
    render(<JourneyView load={() => Promise.resolve({ default: Thrower })} />);
    expect(await screen.findByText(JOURNEY_FAILED_SENTENCE)).toBeInTheDocument();
    expect(failures.logged).toHaveLength(1);
  });
});
