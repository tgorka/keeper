import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  proposedTextFolders: vi.fn(),
  proposedTexts: vi.fn(),
  proposedTextsDecide: vi.fn(),
  proposedTextFate: vi.fn(),
  proposedTextUndo: vi.fn(),
  frontendErrorReport: vi.fn(async () => undefined),
}));

import {
  proposedTextFate,
  proposedTextFolders,
  proposedTexts,
  proposedTextsDecide,
  proposedTextUndo,
} from "@/lib/ipc/client";
import type { ProposedTextVm } from "@/lib/ipc/gen/ProposedTextVm";
import { askedTextsStore, askForTexts } from "@/lib/stores/proposed-texts";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import {
  productFixture,
  proposedTextsFake,
  studyFixture,
  textFixture,
} from "../../../dev/proposed-texts-fixture";
import {
  ProposedTexts,
  resetTextsForTest,
  TEXTS_NONE,
  TEXTS_REFUSING,
  TEXTS_TITLE,
} from "./proposed-texts";

/** Rust, over the fixture's folders. */
function answered(...given: Parameters<typeof proposedTextsFake>) {
  const fake = proposedTextsFake(...given);
  vi.mocked(proposedTextFolders).mockImplementation(async () => fake.folders());
  vi.mocked(proposedTexts).mockImplementation(async (at) => fake.texts(at));
  vi.mocked(proposedTextsDecide).mockImplementation(async (at, picks, approve, hear) => {
    const all = fake.decide(at, picks, approve);
    for (const one of all) hear(one);
    return all;
  });
  vi.mocked(proposedTextFate).mockImplementation(async (_, of) => fake.fate(of.proposalId));
  vi.mocked(proposedTextUndo).mockImplementation(async (_, id) => fake.undo(id));
  return fake;
}

const study = (texts: ProposedTextVm[]) => ({ ...studyFixture(), texts });
const rows = () => within(screen.getByRole("list", { name: "Texts of study" }));
const row = (title: string) => rows().getByRole("checkbox", { name: title }).closest("li");
const press = async (name: string) => {
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name }));
  });
};

beforeEach(() => {
  resetTextsForTest();
  askedTextsStore.setState({ folder: null });
  for (const one of [
    proposedTextFate,
    proposedTextFolders,
    proposedTexts,
    proposedTextsDecide,
    proposedTextUndo,
  ]) {
    vi.mocked(one).mockReset();
  }
});
afterEach(() => settingsUiStore.getState().clearReveal());

describe("the texts proposed for a folder", () => {
  it("are read whole before the press: what for, the new words beside the old, and a conversation", async () => {
    answered([studyFixture()]);
    render(<ProposedTexts />);
    await screen.findByRole("list", { name: "Texts of study" });
    expect(rows().getAllByRole("checkbox")).toHaveLength(20);

    // The folder itself stands last, with both its texts, none of them cut.
    const all = rows().getAllByRole("listitem");
    const last = within(all[19]);
    expect(last.getByRole("heading", { name: "study" })).toBeInTheDocument();
    expect(last.getByText(/What two courses teach/)).toBeInTheDocument();
    expect(last.getByText("Courses and languages.")).toBeInTheDocument();
    expect(last.getByText(/what is still open is at the end\.$/)).toBeInTheDocument();
    expect(last.getAllByText("Now")).toHaveLength(2);
    expect(last.queryByRole("button")).toBeNull();

    expect(row("Bowline in knots")).toHaveTextContent("in knots");
    expect(
      within(row("Talk on the pier From a conversation") as HTMLElement).getByText(
        "From a conversation",
      ),
    ).toBeInTheDocument();
    expect(rows().getAllByText("From a conversation")).toHaveLength(1);
    const moved = within(row("Dates of the course") as HTMLElement);
    expect(moved.getByText("Now, written by a person")).toBeInTheDocument();
    expect(moved.getByText(/It cannot be approved\. It was changed after/)).toBeInTheDocument();
    // Nothing was decided by looking.
    expect(proposedTextsDecide).not.toHaveBeenCalled();
  });

  it("land with one press, and each is taken back by itself", async () => {
    const texts = studyFixture().texts.map((text) => ({ ...text, held: null }));
    answered([study(texts)]);
    render(<ProposedTexts />);
    await screen.findByRole("list", { name: "Texts of study" });
    await press("Approve 20 texts");
    expect(proposedTextsDecide).toHaveBeenCalledTimes(1);
    const [at, picks, approve] = vi.mocked(proposedTextsDecide).mock.calls[0];
    expect([at.domain, at.folder, approve]).toEqual(["tgdrive", "m-study", true]);
    expect(picks).toEqual(
      texts.map(({ proposalId, revision, digest }) => ({ proposalId, revision, digest })),
    );

    const summary = await screen.findByText("20 texts approved.");
    await waitFor(() => expect(summary).toHaveFocus());
    const decided = within(screen.getByRole("list", { name: "Decided in study" }));
    expect(decided.getAllByRole("button")).toHaveLength(20);
    await act(async () => {
      fireEvent.click(decided.getByRole("button", { name: "Undo Splicing" }));
    });
    expect(proposedTextUndo).toHaveBeenCalledWith(
      expect.objectContaining({ domain: "tgdrive" }),
      "p-t-10",
      expect.stringMatching(/^event-/),
    );
    expect(await decided.findByText("Undone")).toBeInTheDocument();
    expect(decided.getAllByRole("button")).toHaveLength(19);
    expect(screen.queryByRole("list", { name: "Texts of study" })).toBeNull();
  });

  it("stay open when they are unticked, cannot land or are refused by the server", async () => {
    answered([studyFixture()], ["p-t-4"]);
    render(<ProposedTexts />);
    await screen.findByRole("list", { name: "Texts of study" });
    fireEvent.click(rows().getByRole("checkbox", { name: "Splicing" }));
    // Whose sentence its own text was written from, and that stays open.
    expect(row("study")).toHaveTextContent(
      "It was written from the new words of “Splicing” and “Dates of the course”, which do not land with it.",
    );
    await press("Approve 18 texts");
    const sent = vi.mocked(proposedTextsDecide).mock.calls[0][1].map((pick) => pick.proposalId);
    expect(sent).not.toContain("p-t-10");
    expect(sent).not.toContain("p-t-moved");
    expect(await screen.findByText("17 texts approved, 1 text not decided.")).toBeInTheDocument();
    expect(rows().getAllByRole("checkbox")).toHaveLength(3);
    expect(row("The harbor's own gauge")).toHaveTextContent(
      "Still open. The server takes no text made from this any more.",
    );
    // What was left open stays unticked.
    expect(rows().getByRole("checkbox", { name: "Splicing" })).not.toBeChecked();
  });

  it("are refused in one act, those that cannot land with them", async () => {
    answered([studyFixture()]);
    render(<ProposedTexts />);
    await screen.findByText(TEXTS_REFUSING);
    await press("Refuse 20 texts");
    expect(vi.mocked(proposedTextsDecide).mock.calls[0][2]).toBe(false);
    expect(await screen.findByText("20 texts refused.")).toBeInTheDocument();
    const decided = within(screen.getByRole("list", { name: "Decided in study" }));
    expect(decided.queryByRole("button")).toBeNull();
  });

  it("are ticked and unticked together", async () => {
    answered([study([textFixture("one"), textFixture("two")])]);
    render(<ProposedTexts />);
    const every = await screen.findByRole("checkbox", { name: "All 2" });
    fireEvent.click(every);
    expect(screen.getByRole("button", { name: "Approve 0 texts" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Refuse 0 texts" })).toBeDisabled();
    fireEvent.click(screen.getByRole("checkbox", { name: "0 of 2" }));
    expect(screen.getByRole("button", { name: "Approve 2 texts" })).toBeEnabled();
  });

  it("say so when nothing could be sent, and stand as they were", async () => {
    answered([study([textFixture("one")])]);
    render(<ProposedTexts />);
    await screen.findByRole("list", { name: "Texts of study" });
    vi.mocked(proposedTextsDecide).mockRejectedValue({
      code: "internal",
      message: "keeper could not reach the agents server.",
    });
    await press("Approve 1 text");
    expect(await screen.findByRole("list", { name: "Texts of study" })).toBeInTheDocument();
    expect(screen.queryByRole("list", { name: "Decided in study" })).toBeNull();
    const alert = screen.getByRole("alert");
    expect(alert).toHaveTextContent("keeper could not reach the agents server.");
    // The button that was pressed was off meanwhile and lost the focus.
    expect(alert).toHaveFocus();
  });

  it("that landed stay so and can be undone, though the list was not read after it", async () => {
    const one = textFixture("one");
    const two = textFixture("two");
    const fake = answered([study([one, two])]);
    render(<ProposedTexts />);
    await screen.findByRole("list", { name: "Texts of study" });
    // The connection goes after the first.
    vi.mocked(proposedTextsDecide).mockImplementationOnce(async (at, picks, approve, hear) => {
      const [landed] = fake.decide(at, picks.slice(0, 1), approve);
      hear(landed);
      const lost = { ...landed, proposalId: "p-two", fate: "open" as const, eventId: null };
      return [landed, { ...lost, sentence: "keeper could not reach the agents server." }];
    });
    vi.mocked(proposedTexts).mockRejectedValueOnce({ code: "internal", message: "Away." });
    await press("Approve 2 texts");
    expect(await screen.findByText("1 text approved, 1 text not decided.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Undo one" })).toBeInTheDocument();
    expect(rows().getAllByRole("checkbox")).toHaveLength(1);
    // The next press takes only what still waits, and nothing of the first is forgotten.
    await press("Approve 1 text");
    const [, picks] = vi.mocked(proposedTextsDecide).mock.calls[1];
    expect(picks.map(({ proposalId }) => proposalId)).toEqual(["p-two"]);
    expect(await screen.findByRole("button", { name: "Undo two" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Undo one" })).toBeInTheDocument();
  });

  it("without an answer say so, and what became of them once that is known", async () => {
    const fake = answered([study([textFixture("one")])]);
    render(<ProposedTexts />);
    await screen.findByRole("list", { name: "Texts of study" });
    vi.mocked(proposedTextsDecide).mockImplementationOnce(async (at, picks, approve) => {
      fake.decide(at, picks, approve);
      const sentence = "keeper-hq has not answered yet: the decision may still land.";
      return [{ proposalId: "p-one", fate: "sent", eventId: null, sentence }];
    });
    await press("Approve 1 text");
    expect(await screen.findByText("1 text sent, with no answer yet.")).toBeInTheDocument();
    expect(await screen.findByRole("button", { name: "Undo one" })).toBeInTheDocument();
    expect(proposedTextFate).toHaveBeenCalledWith(
      expect.objectContaining({ domain: "tgdrive" }),
      expect.objectContaining({ proposalId: "p-one", revision: "1" }),
    );
    expect(screen.queryByText(/has not answered yet/)).toBeNull();
  });

  it("go on being decided when their folder is folded meanwhile, and what was unticked stays so", async () => {
    const fake = answered([study([textFixture("one"), textFixture("two"), textFixture("three")])]);
    render(<ProposedTexts />);
    await screen.findByRole("list", { name: "Texts of study" });
    fireEvent.click(rows().getByRole("checkbox", { name: "three" }));
    let go = () => {};
    vi.mocked(proposedTextsDecide).mockImplementationOnce(async (at, picks, approve, hear) => {
      const all = fake.decide(at, picks, approve);
      hear(all[0]);
      await new Promise<void>((done) => {
        go = done;
      });
      hear(all[1]);
      return all;
    });
    await press("Approve 2 texts");
    expect(screen.getByText("Approving: 1 of 2")).toBeInTheDocument();
    const heading = screen.getByRole("button", { name: /^study/ });
    fireEvent.click(heading);
    expect(screen.queryByRole("list", { name: "Texts of study" })).toBeNull();
    fireEvent.click(heading);
    expect(await screen.findByText("Approving: 1 of 2")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /^Approve/ })).toBeDisabled();
    await act(async () => go());
    expect(await screen.findByText("2 texts approved.")).toBeInTheDocument();
    expect(rows().getAllByRole("checkbox")).toHaveLength(1);
    expect(rows().getByRole("checkbox", { name: "three" })).not.toBeChecked();
    await waitFor(() => expect(heading).toHaveTextContent("1 text · tgdrive"));
  });

  it("say when what they were written from was refused, or waits in another folder", async () => {
    const page = textFixture("page");
    const folder = textFixture("m-study", {
      title: "study",
      folder: true,
      madeFrom: [
        { proposalId: page.proposalId, title: "page" },
        { proposalId: "p-far", title: "far" },
      ],
    });
    answered([study([page, folder])]);
    render(<ProposedTexts />);
    await screen.findByRole("list", { name: "Texts of study" });
    expect(row("study")).toHaveTextContent(
      "It was written from the new words of “far”, which does not land with it.",
    );
    fireEvent.click(rows().getByRole("checkbox", { name: "study" }));
    await press("Refuse 1 text");
    fireEvent.click(await screen.findByRole("checkbox", { name: "study" }));
    expect(row("study")).toHaveTextContent("the new words of “page” and “far”, which do not land");
  });

  it("that could not be undone stand, with the reason", async () => {
    answered([study([textFixture("one")])]);
    render(<ProposedTexts />);
    await screen.findByRole("list", { name: "Texts of study" });
    await press("Approve 1 text");
    vi.mocked(proposedTextUndo).mockResolvedValue({
      proposalId: "p-one",
      fate: "approved",
      eventId: "event-1",
      sentence: "It was changed since, so it cannot be undone.",
    });
    await press("Undo one");
    expect(await screen.findByText(/It was changed since/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Undo one" })).toBeEnabled();
  });
});

describe("the folders with proposed texts", () => {
  it("stand by themselves, and the one a person was led to is open", async () => {
    answered([studyFixture(), productFixture()]);
    askForTexts("mt-product");
    render(<ProposedTexts />);
    const product = await screen.findByRole("button", { name: /^product/ });
    expect(product).toHaveAttribute("id", "proposed-texts-mt-product");
    expect(product).toHaveTextContent("3 texts · neuradrive");
    await waitFor(() => expect(product).toHaveAttribute("aria-expanded", "true"));
    expect(screen.getByRole("button", { name: /^study/ })).toHaveAttribute(
      "aria-expanded",
      "false",
    );
    expect(proposedTexts).toHaveBeenCalledTimes(1);
    expect(settingsUiStore.getState().reveal?.section).toBe("local-api");
    fireEvent.click(product);
    expect(product).toHaveAttribute("aria-expanded", "false");
  });

  it("are nothing at all where nothing waits, unless somebody was led there", async () => {
    answered([]);
    const { container, unmount } = render(<ProposedTexts />);
    await waitFor(() => expect(proposedTextFolders).toHaveBeenCalled());
    expect(container).toBeEmptyDOMElement();
    unmount();
    askForTexts("m-study");
    render(<ProposedTexts />);
    expect(await screen.findByText(TEXTS_NONE)).toBeInTheDocument();
  });

  it("are left out on a device that reads no drive, and named when not read", async () => {
    vi.mocked(proposedTextFolders).mockRejectedValue({ code: "unsupported", message: "none" });
    const { container, unmount } = render(<ProposedTexts />);
    await waitFor(() => expect(proposedTextFolders).toHaveBeenCalled());
    expect(container).toBeEmptyDOMElement();
    unmount();
    vi.mocked(proposedTextFolders).mockResolvedValue({
      folders: [],
      elsewhere: 2,
      unread: ["neuradrive"],
    });
    render(<ProposedTexts />);
    expect(await screen.findByRole("region", { name: TEXTS_TITLE })).toHaveTextContent(
      "Not checked now: neuradrive.",
    );
    expect(screen.getByText(/^2 texts are for something/)).toBeInTheDocument();
  });
});
