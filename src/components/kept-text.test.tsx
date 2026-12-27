import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { beforeEach, expect, it } from "vitest";
import { editCounts } from "@/lib/close-edits";
import { keepDraft, takeDraft } from "@/lib/kept-drafts";
import { keptTextsStore, resetKeptTextsForTest, setOffers, untold } from "@/lib/kept-texts";
import { capabilitiesStore } from "@/lib/stores/capabilities";
import { companionInsideStore } from "@/lib/stores/companion-inside";
import { COMPANION_VIEW, primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { KeptText } from "./kept-text";
import { KeptTextView } from "./kept-text-view";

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

it("closes Person A's open recovery dialog immediately on turn change and hides pre-answer drafts (Blocker 2)", () => {
  act(() => setOffers({ turn: 3, texts: [] }));
  keepDraft({ kind: "note", key: "rec-a", text: "Ana's private recording note", device: true });
  render(<KeptText />);
  fireEvent.click(screen.getByRole("button", { name: "Unsaved text (1)" }));
  expect(
    within(screen.getByRole("dialog")).getByText("Ana's private recording note"),
  ).toBeVisible();

  // Turn advances to Bo: Ana's open dialog must unmount immediately!
  act(() => setOffers({ turn: 4, texts: [] }));
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(screen.queryByText("Ana's private recording note")).toBeNull();

  // Pre-answer recording draft kept while turn === null must never survive into Bo's first response.
  resetKeptTextsForTest();
  keepDraft({ kind: "note", key: "rec-early", text: "Before first response", device: true });
  act(() => setOffers({ turn: 4, texts: [] }));
  expect(screen.queryByRole("button", { name: /Unsaved text/ })).toBeNull();
  expect(screen.queryByText("Before first response")).toBeNull();
});

it("renders a persistent failed-draft alert naming every draft not saved to disk (E01-REQ-24) and mounts standalone via KeptTextView (Q5=A)", () => {
  act(() => {
    setOffers({ turn: 3, texts: [] });
    keptTextsStore.setState({
      failure:
        'keeper could not save your draft "Quarterly Note.md": this computer\'s disk is full.',
      failedDrafts: [
        {
          id: "d1",
          name: "Quarterly Note.md",
          reason: "this computer's disk is full",
        },
      ],
    });
  });
  render(<KeptTextView />);
  const alert = screen.getByRole("alert", { name: "Unsaved drafts not written to disk" });
  expect(alert).toHaveTextContent("Quarterly Note.md");
  expect(alert).toHaveTextContent("this computer's disk is full");

  act(() => {
    keptTextsStore.setState({ failure: null, failedDrafts: [] });
  });
  expect(screen.queryByRole("alert", { name: "Unsaved drafts not written to disk" })).toBeNull();
});
