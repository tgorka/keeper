/**
 * Inline proposed-texts review on a folder's stone (all-in-river Epic 2, Story 2.2: E02-REQ-06).
 *
 * Proves:
 * - Strict `(server, domain, id)` triple matching under `All drives` (zero bare-id collisions).
 * - Dark `.room-river .place-stone-surface` surface tokens in Light theme.
 * - Initial focus on `Back to folder`, `Escape` closing back to folder list (while blurring typing
 *   fields first, ignoring Escape under dialogs, and ignoring Escape outside the container).
 * - Immediate `refreshTexts()` AND `onChanged()` on Approve, Refuse, and Undo.
 * - Coexistence on `RiverStoneFace` between `PlaceStrip`, waiting-texts bar, and `review` overlay.
 */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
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

import { NO_TOPS, RiverStoneFace } from "@/components/graph-journey/river-stone-face";
import type { Finder } from "@/components/graph-journey/use-finder";
import { FolderTextsStone } from "@/components/settings/folder-texts-stone";
import { FolderTexts, resetTextsForTest, TEXTS_NONE } from "@/components/settings/proposed-texts";
import type { GraphRiverStoneVm } from "@/lib/core/gen/operations";
import {
  proposedTextFate,
  proposedTextFolders,
  proposedTexts,
  proposedTextsDecide,
  proposedTextUndo,
} from "@/lib/ipc/client";
import type { ProposedFolderVm } from "@/lib/ipc/gen/ProposedFolderVm";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import {
  matchingProposedFolders,
  proposedTextsBarLabel,
  registerTextsRefresher,
  resetProposedTextsStoneForTest,
} from "@/lib/stores/proposed-texts";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import { proposedTextsFake, studyFixture, textFixture } from "../../../dev/proposed-texts-fixture";

function answerWith(...given: Parameters<typeof proposedTextsFake>) {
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

const AT = {
  server: studyFixture().server,
  domain: studyFixture().domain,
  folder: "m-study",
  title: "study",
};

beforeEach(() => {
  resetTextsForTest();
  resetProposedTextsStoneForTest();
  settingsUiStore.getState().clearReveal();
  primaryViewStore.setState({ view: RIVER_VIEW });
  for (const fn of [
    proposedTextFate,
    proposedTextFolders,
    proposedTexts,
    proposedTextsDecide,
    proposedTextUndo,
  ]) {
    vi.mocked(fn).mockReset();
  }
});

afterEach(() => {
  cleanup();
  resetTextsForTest();
  resetProposedTextsStoneForTest();
  document.documentElement.classList.remove("dark");
});

describe("matchingProposedFolders triple identity (E02-REQ-06)", () => {
  const folder = (server: string, domain: string, id: string): ProposedFolderVm => ({
    server,
    domain,
    id,
    link: `keeper://d/${domain}/node/${id}`,
    title: id,
    count: 2,
    newest: "job-1",
    newestAtMs: 1_000,
  });

  it("matches strictly by (server, domain, id) so colliding bare ids across drives/servers never mix", () => {
    const waiting = [
      folder("https://one.example", "alpha", "shared-id"),
      folder("https://one.example", "beta", "shared-id"),
      folder("https://two.example", "alpha", "shared-id"),
    ];

    expect(
      matchingProposedFolders(
        [{ server: "https://one.example", domain: "alpha", id: "shared-id" }],
        waiting,
      ),
    ).toEqual([waiting[0]]);

    expect(
      matchingProposedFolders(
        [{ server: "https://two.example", domain: "alpha", id: "shared-id" }],
        waiting,
      ),
    ).toEqual([waiting[2]]);

    // Merged stone across two drives under All drives matches only its exact member triples.
    expect(
      matchingProposedFolders(
        [
          { server: "https://one.example", domain: "alpha", id: "shared-id" },
          { server: "https://one.example", domain: "beta", id: "shared-id" },
        ],
        waiting,
      ),
    ).toEqual([waiting[0], waiting[1]]);
  });

  it("formats singular, plural, and multi-drive labels cleanly", () => {
    expect(proposedTextsBarLabel(1)).toBe("1 text waits for you");
    expect(proposedTextsBarLabel(5)).toBe("5 texts wait for you");
    expect(proposedTextsBarLabel(3, "beta")).toBe("3 texts wait for you in beta");
  });
});

describe("FolderTextsStone (E02-REQ-06)", () => {
  it("renders with dark surface tokens in Light theme, focuses Back to folder, and triggers immediate refreshTexts + onChanged on Approve, Undo, and Refuse", async () => {
    document.documentElement.classList.remove("dark");
    answerWith([{ ...studyFixture(), texts: [textFixture("one"), textFixture("two")] }]);

    const refresher = vi.fn(async () => {});
    registerTextsRefresher(refresher);
    const onClose = vi.fn();
    const onChanged = vi.fn();

    render(<FolderTextsStone at={AT} several={false} onClose={onClose} onChanged={onChanged} />);

    const region = screen.getByRole("region", { name: "Proposed texts" });
    expect(region).toHaveClass("dark", "room-river", "place-stone-surface", "folder-texts-stone");

    const back = screen.getByRole("button", { name: "Back to folder" });
    await waitFor(() => expect(back).toHaveFocus());

    // Never leaves the River or opens Settings.
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
    expect(settingsUiStore.getState().reveal).toBeNull();

    // Wait for list to load, untick "two", approve "one".
    const list = await screen.findByRole("list", { name: "Texts of study" });
    fireEvent.click(within(list).getByRole("checkbox", { name: "two" }));
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Approve 1 text" }));
    });
    await waitFor(() => expect(refresher).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(onChanged).toHaveBeenCalledTimes(1));

    // Undo "one" also immediately refreshes both textsSignal and folder frame.
    const undo = await screen.findByRole("button", { name: "Undo one" });
    await act(async () => {
      fireEvent.click(undo);
    });
    await waitFor(() => expect(refresher).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(onChanged).toHaveBeenCalledTimes(2));

    // Refuse "two" also immediately refreshes both textsSignal and folder frame.
    const remaining = await screen.findByRole("list", { name: "Texts of study" });
    fireEvent.click(within(remaining).getByRole("checkbox", { name: "two" }));
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Refuse 1 text" }));
    });
    await waitFor(() => expect(refresher).toHaveBeenCalledTimes(3));
    await waitFor(() => expect(onChanged).toHaveBeenCalledTimes(3));

    fireEvent.click(back);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("closes on Escape inside the panel, blurs typing fields first, and ignores Escape under dialogs or outside", async () => {
    answerWith([{ ...studyFixture(), texts: [textFixture("one")] }]);
    const onClose = vi.fn();
    render(
      <div>
        <button type="button">Outside control</button>
        <FolderTextsStone at={AT} several={false} onClose={onClose} onChanged={vi.fn()} />
      </div>,
    );
    await screen.findByRole("list", { name: "Texts of study" });

    // Escape outside the panel does NOT close it.
    const outside = screen.getByRole("button", { name: "Outside control" });
    fireEvent.keyDown(outside, { key: "Escape" });
    expect(onClose).not.toHaveBeenCalled();

    // Escape while a dialog is open (`underDialog() === true`) is ignored.
    const dialog = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    document.body.append(dialog);
    try {
      const back = screen.getByRole("button", { name: "Back to folder" });
      fireEvent.keyDown(back, { key: "Escape" });
      expect(onClose).not.toHaveBeenCalled();
    } finally {
      dialog.remove();
    }

    // Escape inside a typing field inside the panel blurs it and returns focus to Back to folder.
    const region = screen.getByRole("region", { name: "Proposed texts" });
    const textInput = document.createElement("input");
    textInput.type = "text";
    region.append(textInput);
    textInput.focus();
    fireEvent.keyDown(textInput, { key: "Escape" });
    expect(onClose).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Back to folder" })).toHaveFocus();
    textInput.remove();

    // Escape on a non-typing control inside the panel closes back to folder list.
    const approveBtn = screen.getByRole("button", { name: "Approve 1 text" });
    approveBtn.focus();
    fireEvent.keyDown(approveBtn, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("resets open proposals when FolderTexts switches folders and shows TEXTS_NONE for an empty folder", async () => {
    const first = { ...studyFixture(), texts: [textFixture("one")] };
    const second = { ...studyFixture(), id: "m-empty", title: "empty", texts: [] };
    answerWith([first, second]);

    const { rerender } = render(<FolderTexts at={AT} />);
    expect(await screen.findByRole("list", { name: "Texts of study" })).toBeInTheDocument();

    // The other folder's texts are on their way: nothing of the first can be decided meanwhile.
    let come = () => {};
    const slow = new Promise<void>((resolve) => {
      come = resolve;
    });
    const answer = vi.mocked(proposedTexts).getMockImplementation();
    vi.mocked(proposedTexts).mockImplementationOnce(async (at) => {
      await slow;
      return (answer as NonNullable<typeof answer>)(at);
    });
    rerender(
      <FolderTexts
        at={{ server: AT.server, domain: AT.domain, folder: "m-empty", title: "empty" }}
      />,
    );
    expect(screen.queryByRole("list", { name: "Texts of study" })).toBeNull();
    expect(screen.queryByRole("button", { name: /^Approve/ })).toBeNull();
    await act(async () => come());
    expect(await screen.findByText(TEXTS_NONE)).toBeInTheDocument();
  });

  it("says whose texts these are where the map holds several drives", async () => {
    answerWith([studyFixture()]);
    const props = { at: AT, onClose: vi.fn(), onChanged: vi.fn() };
    const { rerender } = render(<FolderTextsStone {...props} several />);
    expect(
      screen.getByRole("region", { name: `Proposed texts in ${AT.domain}` }),
    ).toBeInTheDocument();
    rerender(<FolderTextsStone {...props} several={false} />);
    expect(screen.getByRole("region", { name: "Proposed texts" })).toBeInTheDocument();
    await screen.findByRole("list", { name: "Texts of study" });
  });

  it("takes the focus from nobody who began to write elsewhere while it came", async () => {
    answerWith([studyFixture()]);
    const search = document.createElement("input");
    document.body.append(search);
    try {
      search.focus();
      render(<FolderTextsStone at={AT} several={false} onClose={vi.fn()} onChanged={vi.fn()} />);
      await screen.findByRole("list", { name: "Texts of study" });
      await new Promise((r) => requestAnimationFrame(() => r(null)));
      expect(search).toHaveFocus();
    } finally {
      search.remove();
    }
  });
});

describe("RiverStoneFace coexistence with PlaceStrip and inline proposed texts", () => {
  const stone: GraphRiverStoneVm = {
    node: {
      id: "m-study",
      kind: "Collection",
      title: "study",
      link: "keeper://d/alpha/node/m-study",
      priority: "normal",
    },
    role: "current",
    bank: null,
    below_priority: 0,
    hidden_edges: 0,
    hidden_nodes: 0,
    rows: [],
    unfolded: true,
    view: { mode: "title", rows: 5, sort: "updated", stored: false },
    entries: 1,
    collections: 0,
    sentence: { text: "Notes on tides.", generated: false, conversation: false },
  };

  const finder: Finder = {
    text: "",
    setText: vi.fn(),
    scope: "collection",
    setScope: vi.fn(),
    sort: "updated",
    setSort: vi.fn(),
    filters: { kinds: [], priorities: [], tags: [], properties: [], after: null, before: null },
    setFilters: vi.fn(),
    searching: false,
    clearSearch: vi.fn(),
    notice: null,
    results: {
      key: "k1",
      status: "ready",
      hits: [],
      count: 0,
      next: null,
      error: null,
      partial: null,
    },
    loadMore: vi.fn(),
    retry: vi.fn(),
    refresh: vi.fn(),
  } as unknown as Finder;

  it("renders waiting-texts bar alongside PlaceStrip and swaps to inline review without hiding the folder title", () => {
    const tops = { current: NO_TOPS };
    const strip = (
      <>
        <div className="place-strip" data-folder-texts-bar="">
          <button type="button">2 texts wait for you</button>
        </div>
        <div className="place-strip" data-place-strip="recordings">
          <span>Recordings strip</span>
        </div>
      </>
    );

    const { rerender } = render(
      <ul>
        <RiverStoneFace
          atlas={null}
          stone={stone}
          overviews={[]}
          bounds={{ left: 0, top: 0, width: 578, height: 600 }}
          measure={vi.fn()}
          cutout="outcrop-water"
          root={false}
          hasChildren={false}
          selectedRow={null}
          finder={finder}
          filterOpen={false}
          tops={tops}
          strip={strip}
          review={null}
          reveal={null}
          onRevealed={vi.fn()}
          onToggleFilter={vi.fn()}
          onToggleDrive={vi.fn()}
          windowsOpen={false}
          onInspectStone={vi.fn()}
          onOpenRow={vi.fn()}
          onPickHit={vi.fn()}
        />
      </ul>,
    );

    // Both the waiting-texts bar and PlaceStrip coexist cleanly above the list, with Sort/Filter visible.
    expect(screen.getByRole("button", { name: "2 texts wait for you" })).toBeInTheDocument();
    expect(screen.getByText("Recordings strip")).toBeInTheDocument();
    expect(screen.getByText("study")).toBeInTheDocument();
    expect(screen.getByLabelText("Sort files")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Filter in study" })).toBeInTheDocument();

    // Opening the inline review swaps out the list for the review panel while keeping the stone header
    // and hiding Sort/Filter so an invisible filter never eats Escape.
    rerender(
      <ul>
        <RiverStoneFace
          atlas={null}
          stone={stone}
          overviews={[]}
          bounds={{ left: 0, top: 0, width: 578, height: 600 }}
          measure={vi.fn()}
          cutout="outcrop-water"
          root={false}
          hasChildren={false}
          selectedRow={null}
          finder={finder}
          filterOpen={false}
          tops={tops}
          strip={strip}
          review={<div data-testid="inline-review">Inline review body</div>}
          reveal={null}
          onRevealed={vi.fn()}
          onToggleFilter={vi.fn()}
          onToggleDrive={vi.fn()}
          windowsOpen={false}
          onInspectStone={vi.fn()}
          onOpenRow={vi.fn()}
          onPickHit={vi.fn()}
        />
      </ul>,
    );

    expect(screen.getByText("study")).toBeInTheDocument();
    expect(screen.getByTestId("inline-review")).toBeInTheDocument();
    expect(screen.queryByText("Recordings strip")).toBeNull();
    expect(screen.queryByLabelText("Sort files")).toBeNull();
    expect(screen.queryByRole("button", { name: "Filter in study" })).toBeNull();
  });
});
