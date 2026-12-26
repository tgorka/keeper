import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { beforeEach, expect, it } from "vitest";
import { editCounts } from "@/lib/close-edits";
import { keepDraft, takeDraft } from "@/lib/kept-drafts";
import { resetKeptTextsForTest, setOffers, untold } from "@/lib/kept-texts";
import { capabilitiesStore } from "@/lib/stores/capabilities";
import { companionInsideStore } from "@/lib/stores/companion-inside";
import { COMPANION_VIEW, primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { KeptText } from "./kept-text";

beforeEach(resetKeptTextsForTest);

it.each([
  "session",
  "note",
] as const)("lets a person recover and discard an unreachable %s draft", (kind) => {
  keepDraft({ kind, key: "private-id", text: "This editor is gone" });
  render(<KeptText />);
  fireEvent.click(screen.getByRole("button", { name: "Unsaved text (1)" }));
  const dialog = within(screen.getByRole("dialog"));
  expect(dialog.getByText("This editor is gone")).toBeVisible();
  expect(dialog.queryByText("private-id")).toBeNull();
  fireEvent.click(dialog.getByRole("button", { name: "Discard draft" }));
  fireEvent.click(dialog.getByRole("button", { name: "Keep text" }));
  expect(editCounts().kinds).toContain(kind);
  fireEvent.click(dialog.getByRole("button", { name: "Discard draft" }));
  fireEvent.click(dialog.getByRole("button", { name: "Discard permanently" }));
  expect(takeDraft("private-id")).toBeNull();
  expect(editCounts().kinds).toEqual([]);
});

it("lists the texts of files an earlier run kept, also where the file is gone", () => {
  const offer = {
    id: "t",
    version: 2,
    domain: "alpha",
    entryId: "gone",
    nodeId: "n",
    name: "plan.md",
    text: "typed before the stop",
    baseText: "",
    at: 0,
  };
  act(() => setOffers({ turn: 3, texts: [offer] }));
  render(<KeptText />);
  fireEvent.click(screen.getByRole("button", { name: "Unsaved text (1)" }));
  const dialog = within(screen.getByRole("dialog"));
  const ofNobody = /keeper does not know whose they are/;
  expect(dialog.queryByText(ofNobody)).toBeNull();
  act(() => setOffers({ turn: 3, texts: [offer], ofNobody: true }));
  expect(dialog.getByText(ofNobody)).toBeVisible();
  expect(dialog.getByText("plan.md, typed earlier")).toBeVisible();
  expect(dialog.getByText("typed before the stop")).toBeVisible();
  fireEvent.click(dialog.getByRole("button", { name: "Discard draft" }));
  fireEvent.click(dialog.getByRole("button", { name: "Discard permanently" }));
  expect(untold()).toMatchObject([{ turn: 3, refused: [{ id: "t", version: 2 }] }]);
});

it("is there again after the companion's view, also for a file that is gone", () => {
  const offer = {
    id: "gone",
    version: 1,
    domain: "alpha",
    entryId: "removed",
    nodeId: "n",
    name: "plan.md",
    text: "typed before the stop",
    baseText: "",
    at: 0,
  };
  act(() => {
    setOffers({ turn: 3, texts: [offer] });
    companionInsideStore.setState({ main: true, window: false });
    capabilitiesStore.setState(({ capabilities }) => ({
      capabilities: { ...capabilities, companionInside: true },
    }));
  });
  render(<KeptText />);
  const list = () => screen.queryByRole("button", { name: "Unsaved text (1)" });
  expect(list()).not.toBeNull();
  // Nothing of keeper's lies over the client, and nothing of the text is lost under it.
  act(() => primaryViewStore.setState({ view: COMPANION_VIEW }));
  expect(list()).toBeNull();
  act(() => primaryViewStore.setState({ view: RIVER_VIEW }));
  fireEvent.click(list() as HTMLElement);
  expect(within(screen.getByRole("dialog")).getByText("typed before the stop")).toBeVisible();
  expect(untold()).toEqual([]);
});
