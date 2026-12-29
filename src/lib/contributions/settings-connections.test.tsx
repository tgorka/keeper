/** Lazy Connections settings section retries with a fresh lazy() generation on Try again (all-in-river, Story 4.5). */
import { fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";

const state = vi.hoisted(() => ({ fail: true }));
vi.mock("@/components/settings/connections-section", () => ({
  get ConnectionsSection() {
    if (state.fail) {
      throw new Error("chunk failed");
    }
    return () => <p>Connections loaded</p>;
  },
}));

import { SETTINGS_SECTIONS } from "./settings";

afterEach(() => {
  vi.restoreAllMocks();
});

it("shows NotRead with Try again when Connections fails to load, then recovers in place", async () => {
  vi.spyOn(console, "error").mockImplementation(() => {});
  state.fail = true;
  render(
    SETTINGS_SECTIONS.connections.render({
      open: true,
      onOpenChange: () => {},
      deviceRevision: 0,
      deviceRenamed: () => {},
    }),
  );
  expect(await screen.findByRole("alert")).toHaveTextContent("Connections could not be read.");
  state.fail = false;
  fireEvent.click(screen.getByRole("button", { name: "Try again" }));
  expect(await screen.findByText("Connections loaded")).toBeInTheDocument();
  expect(screen.queryByRole("alert")).toBeNull();
});
