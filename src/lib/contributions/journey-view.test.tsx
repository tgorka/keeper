/**
 * The River view's binding (INV-15): `VIEWS.journey` is the lazy wrapper given keeper's shell
 * (`DesktopJourneyView`, journey E02 S4), which says what is coming while the `graph-journey` chunk
 * loads and then draws the map.
 */
import { render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import { DesktopJourneyView } from "./journey-shell";
import { JOURNEY_LOADING_SENTENCE } from "./journey-view";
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
    expect(VIEWS.journey).toBe(DesktopJourneyView);
    resetCoreClientForTest({
      call: async () => ({ domains: [] }),
      watch: () => ({ started: Promise.resolve(), stop() {} }),
      describe: () => Promise.reject(new Error("unused")),
    } as unknown as CoreClient);
    render(<DesktopJourneyView />);
    expect(screen.getByText(JOURNEY_LOADING_SENTENCE)).toBeInTheDocument();
    expect(await screen.findByText("No drive is on this device.")).toBeInTheDocument();
    expect(screen.getByRole("navigation", { name: "Breadcrumb" })).toBeInTheDocument();
  });
});
