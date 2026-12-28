/**
 * Another program's draft above the composer (Companion E05 S5): it says that there is one, and leads to
 * it on the Drafts stone of the map, or in Approvals without one. Nothing here does anything with it or
 * with the person's message.
 */
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  invoke: vi.fn(),
  approveDraft: vi.fn(),
  listPendingDrafts: vi.fn(async () => []),
  frontendErrorReport: vi.fn(async () => undefined),
}));

import { ApprovalPane } from "@/components/approval/approval-pane";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import { invoke } from "@/lib/ipc/client";
import type { MessagesDraftVm } from "@/lib/ipc/gen/MessagesDraftVm";
import { requestedPlaceStore, resetRequestedPlaceForTest } from "@/lib/places/requested-place";
import { riverFailureStore } from "@/lib/room/river-state";
import { primaryViewStore, RIVER_VIEW, usePrimaryView } from "@/lib/stores/primary-view";
import { resetDraftedForTest, restForTest, useHasApprovals } from "@/lib/stores/proposed-drafts";
import { draftFixture, draftsFake } from "../../../../dev/messenger/drafts";
import { DraftedLine, IN_THE_MAIN_WINDOW, MAY_HAVE_GONE } from "./drafted-line";

const TEAM = "matrix:roomid/team:h";

function start(...drafts: MessagesDraftVm[]) {
  const fake = draftsFake(drafts);
  resetCoreClientForTest({
    call: (operation: string, input: unknown) => fake.operations[operation](input),
  } as unknown as CoreClient);
  return fake;
}

/** keeper's main window, as far as this goes: the open room, or Approvals. */
function MainWindow() {
  useHasApprovals();
  return usePrimaryView() === "approval" ? (
    <ApprovalPane />
  ) : (
    <DraftedLine accountId="a" roomId="!team:h" />
  );
}

const line = () => screen.findByRole("region", { name: "Draft from another program" });
const open = () => fireEvent.click(screen.getByRole("button", { name: "Open in Approvals" }));

beforeEach(() => {
  resetDraftedForTest();
  resetRequestedPlaceForTest();
  // Without a River but where a test has one.
  riverFailureStore.getState().setFailed(true);
  primaryViewStore.getState().setView("inbox");
  vi.mocked(invoke)
    .mockReset()
    .mockImplementation(async (_command, args) =>
      (args as { addresses: string[] }).addresses.map((address) => ({
        address,
        uri: address,
        rooms:
          address === TEAM
            ? [{ accountId: "a", roomId: "!team:h", name: "Team", network: "Slack", members: 12 }]
            : [],
      })),
    );
});
afterEach(() => {
  vi.restoreAllMocks();
  cleanup();
  resetDraftedForTest();
  resetCoreClientForTest();
  resetRequestedPlaceForTest();
  riverFailureStore.getState().setFailed(false);
});

it("stands in the draft's room alone, says whose it is and how it begins, and has one action", async () => {
  const text = `Hi all, ${"see a.test/x\n".repeat(20)}`;
  const { steps } = start(
    draftFixture("d1", { room: TEAM, from: "release-bot", text }),
    draftFixture("d2", { room: TEAM }),
    draftFixture("d3", { room: "matrix:roomid/other:h" }),
  );
  const { rerender } = render(<MainWindow />);
  expect(await line()).toHaveTextContent(
    "A program on this computer drafted this, through MCP. It calls itself release-bot.",
  );
  expect(await line()).toHaveTextContent("Hi all, see a.test/x see a.test/x");
  expect(await line()).toHaveTextContent("1 more waits for this room.");
  const actions = screen.getAllByRole("button").map((button) => button.textContent);
  expect(actions).toEqual(["Open in Approvals"]);
  expect(steps).toEqual([]);
  rerender(<DraftedLine accountId="a" roomId="!quiet:h" />);
  expect(screen.queryByRole("region", { name: "Draft from another program" })).toBeNull();
});

it("says of one that may have gone that it may have, and nothing of one being sent", async () => {
  start(
    draftFixture("d1", { room: TEAM, state: "sending" }),
    draftFixture("d2", { room: TEAM, state: "maybe_sent" }),
  );
  render(<MainWindow />);
  expect(await line()).toHaveTextContent(MAY_HAVE_GONE);
  expect(await line()).not.toHaveTextContent("more wait");
});

it("opens that very draft in Approvals: scrolled to, and with the keyboard and a name on it", async () => {
  const { steps } = start(
    draftFixture("other", { room: "matrix:roomid/other:h", text: "elsewhere" }),
    draftFixture("d1", { room: TEAM, text: "for the team" }),
  );
  render(<MainWindow />);
  await line();
  restForTest();
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
    this: HTMLElement,
  ) {
    return new DOMRect(0, this.tagName === "ARTICLE" ? 500 : 100, 0, 0);
  });
  open();
  const card = await screen.findByRole("article", { name: "For Team" });
  expect(card).toHaveTextContent("for the team");
  await waitFor(() => expect(card).toHaveFocus());
  // Where it lies in the list, less what is left above it.
  expect(card.closest('[data-slot="scroll-area-viewport"]')?.scrollTop).toBe(400 - 16);
  // The second half of a double click finds Send under it.
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  fireEvent.click(screen.getAllByRole("button", { name: "Discard" })[0]);
  await act(async () => {});
  expect(steps).toEqual([]);
  // Once: coming back to Approvals later takes the keyboard from nobody.
  act(() => primaryViewStore.getState().setView("inbox"));
  await line();
  act(() => primaryViewStore.getState().setView("approval"));
  expect(await screen.findByRole("article", { name: "For Team" })).not.toHaveFocus();
});

it("leads to the Drafts stone where there is a River, and says so", async () => {
  riverFailureStore.getState().setFailed(false);
  start(draftFixture("d1", { room: TEAM, text: "for the team" }));
  render(<MainWindow />);
  await line();
  expect(screen.queryByRole("button", { name: "Open in Approvals" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Open the draft" }));
  expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
  expect(requestedPlaceStore.getState().placeId).toBe("drafts");
});

it("says where Approvals is in a window that has none", async () => {
  start(draftFixture("d1", { room: TEAM }));
  render(<DraftedLine accountId="a" roomId="!team:h" />);
  expect(await line()).toHaveTextContent(IN_THE_MAIN_WINDOW);
  expect(screen.queryByRole("button")).toBeNull();
});
