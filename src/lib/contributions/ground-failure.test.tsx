/** A room whose code does not come takes only itself away, and only for once. */
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { type PrimaryView, primaryViewStore } from "@/lib/stores/primary-view";
import { Ground } from "./ground";

const chunk = vi.hoisted(() => ({ loads: 0 }));
vi.mock("@/components/room/room", async (original) => {
  chunk.loads += 1;
  if (chunk.loads === 1) throw new Error("chunk failed");
  return await original<object>();
});
vi.mock("@/lib/contributions/journey-shell", () => ({
  DesktopJourneyView: () => <section aria-label="River" />,
}));
vi.mock("@/lib/failure", async (original) => ({
  ...(await original<object>()),
  logFailure: () => () => {},
}));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  primaryViewStore.setState({ view: "inbox" as PrimaryView });
});

const pane = <section aria-label="Queue">The queue</section>;
const sync = <Ground view={{ id: "sync", title: "Sync" }} pane={pane} />;

it("draws the view without a room when that did not load, and asks for it again the next time", async () => {
  vi.spyOn(console, "error").mockImplementation(() => {});
  const view = render(sync);
  expect(await screen.findByText("The queue")).toBeInTheDocument();
  expect(document.querySelector(".room")).toBeNull();
  await act(async () => view.rerender(<Ground view={null} pane={null} />));
  view.rerender(sync);
  await waitFor(() => expect(document.querySelector(".room")).not.toBeNull());
  expect(chunk.loads).toBe(2);
});
