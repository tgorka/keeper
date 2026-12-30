/**
 * The search bar and the stone that answers it (epic-journey-search, story 4), through the real
 * `createCoreClient` over the fixture's three drives: a search of its own beside the stone's filter
 * (E05-REQ-01, E05-REQ-03), its own filters (E05-REQ-02), its states and where focus goes
 * (E05-REQ-15), the search stone and its sentences (E05-REQ-16), rows (E05-REQ-06, E05-REQ-07) and
 * what can be done with one (E05-REQ-17).
 */

import { completionStatus } from "@codemirror/autocomplete";
import { EditorView } from "@codemirror/view";
import {
  act,
  cleanup,
  fireEvent,
  render,
  renderHook,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import axe from "axe-core";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import type {
  Cypher,
  GraphCypherCellVm,
  GraphCypherOutput,
  GraphPlacedNodeVm,
  GraphSearchInput,
  GraphSearchOutput,
  Vocabulary,
} from "@/lib/core/gen/operations";
import { openedLinkStore } from "@/lib/links/open-link";
import { itsTurn } from "@/test/letter-turn";
import { readVocabulary } from "../../../dev/river-cypher-fixture";
import {
  growRiver,
  HOME_DOMAIN,
  HOME_IDS,
  RIVER_DOMAIN,
  RIVER_DRIVES,
  RIVER_IDS,
  riverFrame,
  TEAM_DOMAIN,
} from "../../../dev/river-fixture";
import { growSearch, searchNodes } from "../../../dev/river-search-fixture";
import {
  type RiverTransport,
  type RiverTransportOptions,
  riverTransport,
} from "../../../dev/river-transport";
import { withRangeRects } from "../../test/layout";
import { Atlas, type AtlasFound, bySearch, driveKey, type SoFar, TOGETHER_MS } from "./atlas";
import { FACE_FILTER, RIVER_MENU, SEARCH_ANSWER } from "./pressed";
import { RECENT_KEY } from "./recent-searches";
import RiverView, { resetFollowedLinksForTest } from "./river-view";
import { NO_QUESTION, type SearchQuestion } from "./search-question";
import type { JourneyShell } from "./shell-port";
import { FIRST_WAIT_MS } from "./use-river";
import { useCypherHelp, useSearch } from "./use-search";

const ASKED = "what did we agree about the harbor berth";
const [TG, NEURA] = [RIVER_DOMAIN, TEAM_DOMAIN];

/** `localStorage` as a browser has it; Node's own is not there without a file. */
function memory(): Storage {
  const held = new Map<string, string>();
  return {
    get length() {
      return held.size;
    },
    key: (at) => [...held.keys()][at] ?? null,
    getItem: (key) => held.get(key) ?? null,
    setItem: (key, value) => void held.set(key, value),
    removeItem: (key) => void held.delete(key),
    clear: () => held.clear(),
  };
}

const openWindow = vi.fn();
const openLink = vi.fn();
const shell: JourneyShell = {
  openWindow,
  openLink,
  LeafViewer: ({ onClose }) => (
    <button type="button" onClick={onClose}>
      Close
    </button>
  ),
};

// Both come with a press (`pressed.test.tsx`): here they are there at once.
beforeAll(() =>
  Promise.all([FACE_FILTER.load(), RIVER_MENU.load(), SEARCH_ANSWER.load(), bySearch()]),
);

function rig(options: RiverTransportOptions = {}): RiverTransport {
  const transport = riverTransport({ domains: [...RIVER_DRIVES], ...options });
  growSearch();
  resetCoreClientForTest(createCoreClient(transport));
  return transport;
}

const bar = () => screen.getByRole("searchbox", { name: "Search every drive" });
const search = () => document.querySelector<HTMLElement>(".journey-search") as HTMLElement;
const plane = () => document.querySelector<HTMLElement>(".journey-plane") as HTMLElement;
const map = () => screen.getByRole("navigation", { name: /^River map/ });
const stone = () => document.querySelector<HTMLElement>('[data-stone="journey-search"]');
const results = () => screen.getByRole("list", { name: "Search results" });
const row = (id: string) => {
  const el = document.querySelector<HTMLElement>(`[data-row="${CSS.escape(id)}"]`);
  if (el === null) throw new Error(`no row ${id}`);
  return el;
};
const rows = () => within(results()).getAllByRole("listitem");
const stoneButton = (id: string) =>
  document.querySelector<HTMLElement>(`[data-stone-button="${id}"]`);
const river = () => document.querySelector<HTMLElement>('[data-place="river"]')?.dataset.stone;
const crumbs = () =>
  within(screen.getByRole("navigation", { name: "Breadcrumb" }))
    .getAllByRole("listitem")
    .map((li) => li.textContent);
const searches = (t: RiverTransport) =>
  t.calls.filter((c) => c.operation === "graph.search").map((c) => c.input as GraphSearchInput);
const NOTES = { ...RIVER_DOMAIN, node: RIVER_IDS.notes };

async function opened(focus?: { domain: string; server: string; node: string }) {
  render(<RiverView shell={shell} focus={focus} />);
  await waitFor(() => expect(document.querySelector(".journey-face [data-row]")).not.toBeNull());
}

/** Type in the bar and wait for its answer. */
async function ask(text = ASKED) {
  fireEvent.click(bar());
  fireEvent.change(bar(), { target: { value: text } });
  await waitFor(() => expect(stone()).not.toBeNull());
}

/** The answer is drawn and has taken the focus: a key pressed before that goes elsewhere. */
async function landed() {
  await waitFor(() => expect(stone()).not.toBeNull());
  await waitFor(() => expect(stone()).toContainElement(document.activeElement as HTMLElement));
}

/** Ask, then go down into the answer: the bar folds. */
async function answered(text = ASKED) {
  await ask(text);
  bar().focus();
  fireEvent.keyDown(bar(), { key: "ArrowDown" });
  await waitFor(() => expect(search()).toHaveAttribute("data-state", "answer"));
  await landed();
}

const chip = (name: string | RegExp) =>
  within(screen.getByRole("group", { name: "Where to search" })).getByRole("button", { name });

/** The panel's editor, once it has loaded and stands where the plain field did. */
const editor = () => screen.findByRole("combobox", { name: "Cypher query" });
const viewOf = (el: HTMLElement): EditorView => {
  const view = EditorView.findFromDOM(el);
  if (view === null) throw new Error("no editor");
  return view;
};
const said = (el: HTMLElement) => viewOf(el).state.doc.toString();
/** What is selected in it: a blank to fill. */
const selected = (el: HTMLElement) => {
  const { state } = viewOf(el);
  return state.sliceDoc(state.selection.main.from, state.selection.main.to);
};
/** Write `text` over what is in it, as a person does. */
const write = (el: HTMLElement, text: string) =>
  act(() => {
    const view = viewOf(el);
    const changes = { from: 0, to: view.state.doc.length, insert: text };
    view.dispatch({ changes, selection: { anchor: text.length }, userEvent: "input.type" });
  });
const run = (el: HTMLElement) =>
  fireEvent.keyDown(el, { key: "Enter", ctrlKey: true, keyCode: 13 });
/** One of the four questions the bar offers before anything is typed. */
const question = (name: string) =>
  within(screen.getByRole("region", { name: "Ask the graph" })).findByRole("button", { name });
/** A query that is run, not one the panel checks while it is written. */
const isRun = (operation: string, input: unknown) =>
  operation === "graph.cypher" && (input as Cypher).check !== true;

async function axeSerious(root: Element) {
  const found = await axe.run(root, {
    resultTypes: ["violations"],
    rules: { "color-contrast": { enabled: false } },
  });
  return found.violations
    .filter((one) => one.impact === "serious" || one.impact === "critical")
    .map((one) => `${one.id}: ${one.nodes.map((node) => node.html.slice(0, 120)).join(" | ")}`);
}

// jsdom lays nothing out; the editor asks where its text is, to place its list.
let restore = () => {};
beforeEach(() => {
  restore = withRangeRects();
  vi.stubGlobal("localStorage", memory());
  openWindow.mockReset().mockResolvedValue("opened");
  openLink.mockReset().mockResolvedValue(true);
});

afterEach(() => {
  resetCoreClientForTest();
  openedLinkStore.setState({ latest: null, count: 0, held: null });
  resetFollowedLinksForTest();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  restore();
});

describe("two searches, never one state (E05-REQ-01, E05-REQ-03)", () => {
  it("searches every drive from any stone, and leaves that stone's filter as it was", async () => {
    const t = rig();
    await opened({ ...HOME_DOMAIN, node: HOME_IDS.settings });
    fireEvent.click(screen.getByRole("button", { name: "Filter in settings" }));
    const filter = screen.getByRole("textbox", { name: "Filter settings" });
    expect(filter).toHaveAttribute("type", "text");
    expect(filter).toHaveFocus();
    fireEvent.change(filter, { target: { value: "card" } });
    const listed = await screen.findByRole("list", { name: "settings filter results" });
    await waitFor(() => expect(within(listed).getAllByRole("link")).toHaveLength(2));

    await ask("harbor");
    expect(bar()).toHaveValue("harbor");
    const asked = searches(t);
    expect(asked.map((one) => one.target.domain)).toEqual(RIVER_DRIVES.map((d) => d.domain));
    for (const one of asked) {
      expect(one).toMatchObject({ text: "harbor", mode: "best" });
      expect(one).not.toHaveProperty("collection");
    }
    // The stone waits on the left bank; its filter is not on the map, and is not gone.
    expect(screen.queryByTestId("journey-map-filter")).toBeNull();
    expect(river()).toBe("journey-search");

    fireEvent.click(screen.getByRole("button", { name: "Clear search" }));
    expect(stone()).toBeNull();
    expect(screen.getByRole("textbox", { name: "Filter settings" })).toHaveValue("card");
    expect(
      within(screen.getByRole("list", { name: "settings filter results" })).getAllByRole("link"),
    ).toHaveLength(2);
    // What was typed in one never reached the other.
    expect(
      t.calls.some(
        (c) => c.operation === "graph.find" && JSON.stringify(c.input).includes("harbor"),
      ),
    ).toBe(false);
    expect(searches(t).some((one) => one.text.includes("card"))).toBe(false);
  });

  it("comes back to the stone's list where it was scrolled to", async () => {
    rig();
    await opened({ ...RIVER_DOMAIN, node: RIVER_IDS.y2023 });
    const before = await screen.findByTestId("journey-map-leaf-list");
    before.scrollTop = 1700;
    fireEvent.scroll(before);
    await answered("harbor");
    fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
    await waitFor(() => expect(river()).toBe(RIVER_IDS.y2023));
    expect(screen.getByTestId("journey-map-leaf-list").scrollTop).toBe(1700);
  });

  it("opens the stone's filter from Options and its menu, never the bar", async () => {
    rig();
    await opened(NOTES);
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Filter in Notes" }));
    expect(screen.getByRole("textbox", { name: "Filter Notes" })).toHaveFocus();
    expect(search()).toHaveAttribute("data-state", "folded");
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    fireEvent.click(screen.getByRole("menuitem", { name: /^Search every drive/ }));
    expect(bar()).toHaveFocus();
    expect(search()).toHaveAttribute("data-state", "open");
  });

  it("filters another stone from its menu: travels there, its field focused", async () => {
    rig();
    await opened(NOTES);
    fireEvent.contextMenu(stoneButton(RIVER_IDS.journal) as HTMLElement, {
      clientX: 9,
      clientY: 9,
    });
    fireEvent.click(await screen.findByRole("menuitem", { name: "Filter inside Journal" }));
    await waitFor(() => expect(river()).toBe(RIVER_IDS.journal));
    await waitFor(() =>
      expect(screen.getByRole("textbox", { name: "Filter Journal" })).toHaveFocus(),
    );
  });
});

describe("only its own filters narrow it (E05-REQ-02)", () => {
  it("hands each filter to the right drives, shows it pressed, and clears to everywhere", async () => {
    const t = rig();
    await opened(NOTES);
    await ask("harbor");
    const last = async (count: number) => {
      await waitFor(() => expect(searches(t).length).toBeGreaterThanOrEqual(count));
      return searches(t).slice(-count);
    };
    const settled = async (press: () => void, drives: number) => {
      const before = searches(t).length;
      press();
      await waitFor(() => expect(searches(t)).toHaveLength(before + drives));
      return last(drives);
    };

    // Every drive is asked until one is left out.
    expect(chip("neuradrive")).toHaveAttribute("aria-pressed", "true");
    let asked = await settled(() => fireEvent.click(chip("neuradrive")), 2);
    expect(asked.map((one) => one.target.domain)).toEqual(["tgdrive", "makidrive"]);
    expect(chip("neuradrive")).toHaveAttribute("aria-pressed", "false");
    asked = await settled(() => fireEvent.click(chip("neuradrive")), 3);

    // The stone the person is on, only when they say so; it is in one drive.
    expect(chip("Only under Notes")).toHaveAttribute("aria-pressed", "false");
    asked = await settled(() => fireEvent.click(chip("Only under Notes")), 1);
    expect(asked[0]).toMatchObject({ target: { domain: "tgdrive" }, collection: RIVER_IDS.notes });
    expect(chip("Only under Notes")).toHaveAttribute("aria-pressed", "true");

    asked = await settled(() => fireEvent.click(chip("Files")), 1);
    expect(asked[0]).toMatchObject({ kind: "Resource", collection: RIVER_IDS.notes });
    asked = await settled(() => fireEvent.click(chip("High")), 1);
    expect(asked[0]).toMatchObject({ priorities: ["high"] });

    const tag = screen.getByRole("combobox", { name: "Only with a tag" });
    fireEvent.change(tag, { target: { value: "#Work" } });
    asked = await settled(() => fireEvent.keyDown(tag, { key: "Enter" }), 1);
    expect(asked[0]).toMatchObject({ tags: ["work"] });
    const property = screen.getByRole("textbox", { name: "Only with a property" });
    fireEvent.change(property, { target: { value: "okf:status=Draft" } });
    asked = await settled(() => fireEvent.keyDown(property, { key: "Enter" }), 1);
    expect(asked[0]).toMatchObject({ properties: ["okf:status=Draft"] });
    fireEvent.change(property, { target: { value: "nothing" } });
    fireEvent.keyDown(property, { key: "Enter" });
    expect(screen.getByText("Write a property filter as key=value.")).toBeInTheDocument();

    // Folded, the stone names every one of them.
    await waitFor(() =>
      expect(
        within(stone() as HTMLElement).getByText("Nothing says or means this."),
      ).toBeInTheDocument(),
    );
    const named = within(screen.getByRole("group", { name: "Narrowed to" }));
    expect(named.getAllByRole("button").map((one) => one.textContent)).toEqual([
      "Only under Notes",
      "Files",
      "High",
      "#work",
      "okf:status=Draft",
    ]);
    asked = await settled(
      () => fireEvent.click(screen.getByRole("button", { name: "Search everywhere" })),
      3,
    );
    for (const one of asked) {
      expect(Object.keys(JSON.parse(JSON.stringify(one))).sort()).toEqual([
        "limit",
        "mode",
        "target",
        "text",
      ]);
    }
    expect(chip("Only under Notes")).toHaveAttribute("aria-pressed", "false");
  });

  it("asks something, whatever is pressed: the last drive stays", async () => {
    rig();
    await opened();
    fireEvent.click(bar());
    fireEvent.click(chip("tgdrive"));
    fireEvent.click(chip("neuradrive"));
    expect(chip("makidrive")).toHaveAttribute("aria-disabled", "true");
    fireEvent.click(chip("makidrive"));
    expect(chip("makidrive")).toHaveAttribute("aria-pressed", "true");
    // The root holds everything: there is nothing to be under.
    expect(within(search()).queryByRole("button", { name: /^Only under/ })).toBeNull();
  });

  it("names one drive on a map of one", async () => {
    rig({ domains: [RIVER_DOMAIN] });
    render(<RiverView />);
    const field = await screen.findByRole("searchbox", { name: "Search tgdrive" });
    expect(field).toHaveAttribute("placeholder", "Search tgdrive");
    fireEvent.click(field);
    expect(within(search()).queryByRole("button", { name: "tgdrive" })).toBeNull();
    fireEvent.change(field, { target: { value: "harbor" } });
    await waitFor(() => expect(stone()).not.toBeNull());
    expect(within(stone() as HTMLElement).getByText(/^\d+ in tgdrive$/)).toBeInTheDocument();
  });
});

describe("a drive that is not on this device yet", () => {
  /** `neuradrive` answers nothing until it is `here`. */
  const late = (reason = "graph_unavailable") => {
    const at = { here: false };
    const t = rig({
      answer: (_, input) => {
        const { target } = (input ?? {}) as Partial<GraphSearchInput>;
        if (at.here || target?.domain !== NEURA.domain) return undefined;
        throw reason === "unknown_domain"
          ? { code: "NOT_FOUND", reason, message: reason, retryable: false }
          : { code: "UNAVAILABLE", reason, message: reason, retryable: true };
      },
    });
    return { t, at };
  };
  const SENTENCE = "neuradrive is not on this device yet.";
  const keep = (part: Partial<SearchQuestion>) =>
    localStorage.setItem(
      RECENT_KEY,
      JSON.stringify([{ question: { ...NO_QUESTION, text: "berth", ...part }, found: 3 }]),
    );
  const pickRecent = () => {
    fireEvent.click(bar());
    fireEvent.click(
      within(screen.getByRole("region", { name: "Recent" })).getByRole("button", {
        name: /^berth/,
      }),
    );
  };
  const arrives = async (at: { here: boolean }) => {
    at.here = true;
    await act(() => vi.advanceTimersByTimeAsync(FIRST_WAIT_MS));
  };

  it.each([
    "graph_unavailable",
    "unknown_domain",
  ])("is waited for when the question names it alone, and never answered by the others (%s)", async (reason) => {
    const { t, at } = late(reason);
    keep({ drives: [driveKey(NEURA)] });
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      await opened();
      pickRecent();
      await waitFor(() => expect(stone()).not.toBeNull());
      const found = within(stone() as HTMLElement);
      expect(found.getByText(SENTENCE)).toBeInTheDocument();
      expect(found.queryByText("Nothing says or means this.")).toBeNull();
      expect(found.getByRole("button", { name: "Only in neuradrive" })).toBeInTheDocument();
      expect(found.queryByRole("alert")).toBeNull();
      expect(searches(t).every((one) => one.target.domain === "neuradrive")).toBe(true);
      // The answer has the cursor, though it lists nothing.
      await waitFor(() => expect(document.querySelector("[data-search-answer]")).toHaveFocus());
      fireEvent.click(bar());
      expect(chip("neuradrive")).toHaveAttribute("aria-pressed", "true");
      expect(chip("tgdrive")).toHaveAttribute("aria-pressed", "false");
      await arrives(at);
      await waitFor(() => expect(found.getByText(/^\d+ in neuradrive$/)).toBeInTheDocument());
      expect(found.queryByText(SENTENCE)).toBeNull();
      expect(searches(t).every((one) => one.target.domain === "neuradrive")).toBe(true);
    } finally {
      vi.useRealTimers();
    }
  });

  it("is named beside what the others found, and asked when it comes", async () => {
    const { at } = late();
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      await opened();
      await ask();
      const found = within(stone() as HTMLElement);
      expect(found.getByText("24 in 2 drives")).toBeInTheDocument();
      expect(found.getByText(SENTENCE)).toBeInTheDocument();
      // It is no failure: there is nothing to try again.
      expect(found.queryByRole("alert")).toBeNull();
      await arrives(at);
      await waitFor(() => expect(found.getByText("28 in 3 drives")).toBeInTheDocument());
      expect(found.queryByText(SENTENCE)).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("is not a folder that is gone", async () => {
    const { t, at } = late("unknown_domain");
    keep({ under: { id: "t-sessions", title: "Session records", drives: [driveKey(NEURA)] } });
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      await opened();
      pickRecent();
      await waitFor(() => expect(stone()).not.toBeNull());
      const found = within(stone() as HTMLElement);
      expect(found.getByText(SENTENCE)).toBeInTheDocument();
      expect(found.getByRole("button", { name: "Only under Session records" })).toBeInTheDocument();
      expect(searches(t)).toHaveLength(0);
      await arrives(at);
      await waitFor(() => expect(searches(t)).not.toHaveLength(0));
      for (const one of searches(t)) {
        expect([one.target.domain, one.collection]).toEqual(["neuradrive", "t-sessions"]);
      }
    } finally {
      vi.useRealTimers();
    }
  });

  it("does not keep a folder of another drive that is gone from being asked everywhere", async () => {
    const { t } = late();
    keep({ under: { id: "n-gone", title: "Gone", drives: [driveKey(TG)] } });
    await opened();
    pickRecent();
    await waitFor(() => expect(stone()).not.toBeNull());
    const found = within(stone() as HTMLElement);
    await waitFor(() =>
      expect(found.queryByRole("button", { name: "Only under Gone" })).toBeNull(),
    );
    expect(found.getByText(/^\d+ in 2 drives$/)).toBeInTheDocument();
    expect(found.getByText(SENTENCE)).toBeInTheDocument();
    expect(searches(t).every((one) => one.collection === undefined)).toBe(true);
  });
});

describe("the bar's states (E05-REQ-15)", () => {
  it("unfolds in place on a press, and the stones sink until there is an answer", async () => {
    rig();
    await opened();
    expect(search()).toHaveAttribute("data-state", "folded");
    expect(within(search()).queryByRole("tablist")).toBeNull();
    fireEvent.click(bar());
    expect(search()).toHaveAttribute("data-state", "open");
    expect(bar()).toHaveFocus();
    expect(plane()).toHaveAttribute("data-sunk");
    expect(
      within(search())
        .getAllByRole("tab")
        .map((tab) => tab.textContent),
    ).toEqual(["Best match", "Exact words", "Meaning", "Cypher"]);
    expect(screen.getByRole("tab", { name: "Best match" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(screen.getByRole("heading", { name: "Recent" })).toBeInTheDocument();
    const four = within(screen.getByRole("region", { name: "Ask the graph" }));
    // The names they are asked with are read when the bar opens.
    expect((await four.findAllByRole("button")).map((one) => one.textContent)).toEqual([
      "Files linked from a note",
      "Folders holding the most files",
      "Everything tagged #tag and what it links to",
      "How this and that are connected",
    ]);

    // A letter, and what stood there before leaves; how and where stay.
    fireEvent.change(bar(), { target: { value: "h" } });
    expect(screen.queryByRole("heading", { name: "Recent" })).toBeNull();
    expect(screen.getByRole("tablist")).toBeInTheDocument();
    expect(plane()).toHaveAttribute("data-sunk");
    await waitFor(() => expect(stone()).not.toBeNull());
    expect(plane()).not.toHaveAttribute("data-sunk");
    expect(search()).toHaveAttribute("data-state", "open");
  });

  it("takes three presses of Escape: the panel, the answer, the bar", async () => {
    rig();
    await opened(NOTES);
    stoneButton(RIVER_IDS.notes)?.focus();
    fireEvent.keyDown(stoneButton(RIVER_IDS.notes) as HTMLElement, { key: "k", ctrlKey: true });
    expect(bar()).toHaveFocus();
    expect(search()).toHaveAttribute("data-state", "open");
    fireEvent.change(bar(), { target: { value: ASKED } });
    await waitFor(() => expect(stone()).not.toBeNull());

    fireEvent.keyDown(bar(), { key: "Escape" });
    expect(search()).toHaveAttribute("data-state", "answer");
    expect(row("f-harbor-review")).toHaveFocus();
    expect(stone()).not.toBeNull();

    fireEvent.keyDown(row("f-harbor-review"), { key: "Escape" });
    expect(stone()).toBeNull();
    expect(search()).toHaveAttribute("data-state", "folded");
    expect(bar()).toHaveValue("");
    expect(river()).toBe(RIVER_IDS.notes);
    expect(stoneButton(RIVER_IDS.notes)).toHaveFocus();
  });

  it("folds back to the stone when it is left with nothing asked", async () => {
    rig();
    await opened(NOTES);
    fireEvent.click(bar());
    fireEvent.keyDown(bar(), { key: "Escape" });
    expect(search()).toHaveAttribute("data-state", "folded");
    expect(stoneButton(RIVER_IDS.notes)).toHaveFocus();
  });

  it("folds on a press on the scenery, which does nothing else", async () => {
    rig();
    await opened(NOTES);
    fireEvent.click(row("f-notes-0"));
    expect(crumbs()).toEqual(["All drives", "Notes", "Reading list"]);
    fireEvent.click(bar());
    expect(fireEvent.mouseDown(map())).toBe(false);
    fireEvent.click(map());
    expect(search()).toHaveAttribute("data-state", "folded");
    expect(stoneButton(RIVER_IDS.notes)).toHaveFocus();
    // The press belonged to the bar: the file picked on the map is still picked.
    expect(row("f-notes-0")).toHaveAttribute("aria-current", "true");

    await ask();
    fireEvent.mouseDown(map());
    fireEvent.click(map());
    expect(search()).toHaveAttribute("data-state", "answer");
    expect(row("f-harbor-review")).toHaveFocus();
  });

  it("folds when focus leaves it for the map, and not when it stays inside", async () => {
    rig();
    await opened();
    await ask();
    screen.getByRole("tab", { name: "Best match" }).focus();
    expect(search()).toHaveAttribute("data-state", "open");
    act(() => screen.getByRole("button", { name: "Options" }).focus());
    expect(search()).toHaveAttribute("data-state", "answer");
    expect(within(search()).queryByRole("tablist")).toBeNull();
  });

  it("walks the ways to search with the arrows", async () => {
    const t = rig();
    await opened();
    await ask("harbor");
    const best = screen.getByRole("tab", { name: "Best match" });
    best.focus();
    fireEvent.keyDown(best, { key: "ArrowRight" });
    expect(screen.getByRole("tab", { name: "Exact words" })).toHaveFocus();
    await waitFor(() => expect(searches(t).slice(-1)[0].mode).toBe("words"));
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowLeft" });
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowLeft" });
    expect(screen.getByRole("tab", { name: "Cypher" })).toHaveFocus();
    expect(screen.getByRole("tab", { name: "Cypher" })).toHaveAttribute("aria-selected", "true");
  });

  it("asks 200 ms after the last keystroke, and at once on Enter", async () => {
    const t = rig();
    await opened();
    fireEvent.click(bar());
    vi.useFakeTimers();
    try {
      for (const text of ["h", "ha", "har"]) {
        fireEvent.change(bar(), { target: { value: text } });
        act(() => void vi.advanceTimersByTime(150));
      }
      expect(searches(t)).toHaveLength(0);
      await act(async () => void vi.advanceTimersByTime(60));
      await act(async () => {});
      expect(searches(t).map((one) => one.text)).toEqual(["har", "har", "har"]);
      fireEvent.change(bar(), { target: { value: "harbor" } });
      fireEvent.keyDown(bar(), { key: "Enter" });
      await act(async () => {});
      expect(
        searches(t)
          .slice(3)
          .map((one) => one.text),
      ).toEqual(["harbor", "harbor", "harbor"]);
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("the search stone (E05-REQ-16)", () => {
  it("stands in the river with a lantern, what was found and where, and nobody travels", async () => {
    rig();
    await opened(NOTES);
    await answered();
    const found = stone() as HTMLElement;
    expect(found.dataset.place).toBe("river");
    expect(found.querySelector(".journey-lamp")).not.toBeNull();
    // The flag's red is the current stone's alone.
    expect(document.querySelector(".journey-expanded-flag")).toBeNull();
    expect(within(found).getByText("28 in 3 drives")).toBeInTheDocument();
    expect(within(found).getByText("Found")).toBeInTheDocument();
    expect(within(found).getByRole("heading", { name: `“${ASKED}”` })).toBeInTheDocument();
    expect(screen.getByText("28 found in 3 drives")).toHaveAttribute("aria-live", "polite");
    expect(crumbs()).toEqual(["All drives", "Notes"]);

    // The stone the person is on waits where its parent stood.
    const back = document.querySelector<HTMLElement>('[data-place="parent"]') as HTMLElement;
    expect(back.dataset.stone).toBe(RIVER_IDS.notes);
    expect(within(back).getByText("Back to")).toBeInTheDocument();

    const bank = [...document.querySelectorAll<HTMLElement>('[data-place="right"]')];
    expect(bank).toHaveLength(4);
    expect(bank[0]).toHaveTextContent("Session records");
    expect(within(bank[0]).getByText("6 found here")).toBeInTheDocument();
    expect(document.querySelectorAll(".journey-pill")).toHaveLength(4);
    for (const pill of document.querySelectorAll(".journey-pill")) {
      expect(pill).toHaveTextContent("Found in");
    }

    fireEvent.click(within(back).getByRole("button", { name: /Notes/ }));
    expect(stone()).toBeNull();
    expect(river()).toBe(RIVER_IDS.notes);
    expect(stoneButton(RIVER_IDS.notes)).toHaveFocus();
  });

  it("narrows to a collection on the bank, with its name in Where", async () => {
    const t = rig();
    await opened();
    await answered();
    const boat = stoneButton("n-search-boat") as HTMLElement;
    boat.focus();
    fireEvent.click(boat);
    await waitFor(() =>
      expect(within(stone() as HTMLElement).getByText("4 in tgdrive")).toBeInTheDocument(),
    );
    expect(searches(t).slice(-1)[0]).toMatchObject({ collection: "n-search-boat" });
    expect(crumbs()).toEqual(["All drives"]);
    // All of it is in one collection: the bank is empty, and focus went on to the answer.
    expect(document.querySelectorAll('[data-place="right"]')).toHaveLength(0);
    await waitFor(() => expect(results()).toContainElement(document.activeElement as HTMLElement));
    fireEvent.click(bar());
    expect(chip("Only under Boat")).toHaveAttribute("aria-pressed", "true");
  });

  it("says what matched, where it is and why, in React text (E05-REQ-06, INV-12)", async () => {
    const markup = '<img src=x onerror="alert(1)">';
    rig({
      answer: (operation, input) => {
        if (operation !== "graph.search") return undefined;
        const output = searchNodes(input as GraphSearchInput);
        for (const hit of output.hits) {
          if (hit.placed?.node.id === "f-search-costs") hit.passage = [{ text: markup, hit: true }];
        }
        return output;
      },
    });
    await opened();
    await answered();
    const review = row("f-harbor-review");
    expect(review).toHaveAccessibleName("Harbor review");
    expect(review).toHaveAccessibleDescription(
      /so we agreed to keep the berth.*Matched by words.*Session records.*, in tgdrive$/,
    );
    expect([...review.querySelectorAll("mark")].map((mark) => mark.textContent)).toEqual([
      "Harbor",
      "agreed",
      "berth",
    ]);
    expect(review.querySelector(".journey-found-why")).toHaveTextContent("words");
    expect(row("f-search-bosman").querySelector(".journey-found-why")).toHaveTextContent("meaning");
    expect(row("f-search-bosman").querySelector(".journey-found-path")).toHaveTextContent(
      "Notes › Journal › 2026",
    );
    // A file with no node says its folder, and that it is not on the map (E05-REQ-07).
    const contract = row(`file ${driveKey(NEURA)} e-marina-contract`);
    expect(contract).toHaveAccessibleName("marina-contract.md");
    expect(contract.querySelector(".journey-found-path")).toHaveTextContent(
      "clients/marina/contracts — not on the map",
    );
    expect(contract).toHaveAccessibleDescription(
      /— not on the map, File in the drive, in neuradrive$/,
    );
    fireEvent.keyDown(review, { key: "End" });
    await waitFor(() => expect(rows().slice(-1)[0]).toHaveAttribute("aria-posinset", "28"));
    expect(document.querySelector(".journey-face img[src='x']")).toBeNull();
  });

  it.each([
    ["Best match", "Nothing says or means this."],
    ["Exact words", "No file has these words."],
  ])("says when nothing is found: %s", async (how, sentence) => {
    const t = rig();
    await opened();
    fireEvent.click(bar());
    fireEvent.click(screen.getByRole("tab", { name: how }));
    fireEvent.change(bar(), { target: { value: "zzzz" } });
    expect((await screen.findAllByText(sentence)).length).toBe(2);
    expect(screen.queryByRole("button", { name: "Search everywhere" })).toBeNull();
    if (how !== "Exact words") return;
    fireEvent.click(screen.getByRole("button", { name: "Search by meaning" }));
    await waitFor(() => expect(searches(t).slice(-1)[0].mode).toBe("meaning"));
  });

  it("names a drive that could not answer beside what the others found, and asks it again", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    let broken = true;
    rig({
      answer: (operation, input) => {
        const { target } = input as GraphSearchInput;
        if (!broken || operation !== "graph.search" || target.domain !== NEURA.domain) return;
        throw { code: "UNAVAILABLE", reason: "storage", message: "no", retryable: true };
      },
    });
    await opened();
    await ask();
    const alert = within(stone() as HTMLElement).getByRole("alert");
    expect(alert).toHaveTextContent("keeper could not read neuradrive here.");
    expect(within(stone() as HTMLElement).getByText("24 in 2 drives")).toBeInTheDocument();
    broken = false;
    fireEvent.click(within(alert).getByRole("button", { name: "Retry" }));
    await waitFor(() =>
      expect(within(stone() as HTMLElement).getByText("28 in 3 drives")).toBeInTheDocument(),
    );
    expect(within(stone() as HTMLElement).queryByRole("alert")).toBeNull();
  });

  it("says how far the index is while it is built, and asks again by itself", async () => {
    const t = rig({ search: "building" });
    await opened();
    await ask();
    expect(within(stone() as HTMLElement).getByText("Found so far")).toBeInTheDocument();
    expect(within(stone() as HTMLElement).getByText("28")).toHaveClass("journey-face-total");
    const said = () =>
      within(stone() as HTMLElement).getByText(/^Reading the files: .* Results grow as it goes\.$/);
    expect(said()).toHaveTextContent(/of 4,914\./);
    const [first, asked] = [said().textContent, searches(t).length];
    await waitFor(() => expect(searches(t).length).toBeGreaterThan(asked), { timeout: 4000 });
    await waitFor(() => expect(said().textContent).not.toBe(first));
  });

  it("stands over a phone's bar while words are typed, and where it was once that folds", async () => {
    const size = { width: 600, height: 872 };
    const barTop = 703;
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockImplementation(() => size.width);
    vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockImplementation(() => size.height);
    const rect = Element.prototype.getBoundingClientRect;
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (
      this: Element,
    ) {
      if (this.matches(".journey-map")) return new DOMRect(0, 28, size.width, size.height);
      if (this.matches(".journey-search")) return new DOMRect(10, 28 + barTop, 580, 159);
      return rect.call(this);
    });
    const at = () => {
      const { top, height } = (stone() as HTMLElement).style;
      return { top: Number.parseFloat(top), height: Number.parseFloat(height) };
    };
    rig();
    await opened();
    await ask();
    const typing = at();
    // Its face, which is all of it that is read, ends over the bar and its veil.
    expect(typing.top + typing.height * 0.87).toBeCloseTo(barTop - 32);
    expect(typing.height).toBe(455);
    fireEvent.keyDown(bar(), { key: "ArrowDown" });
    await waitFor(() => expect(search()).toHaveAttribute("data-state", "answer"));
    expect(at()).toEqual({ top: 359, height: 455 });
    // A wide map's bar is over its head: nothing gives way to it.
    cleanup();
    size.width = 900;
    rig();
    await opened();
    await ask();
    const wide = at();
    fireEvent.keyDown(bar(), { key: "ArrowDown" });
    await waitFor(() => expect(search()).toHaveAttribute("data-state", "answer"));
    expect(at()).toEqual(wide);
  });

  it("says aloud once that the index is built, and once that it was", async () => {
    let done = false;
    const heard: string[] = [];
    rig({
      search: "building",
      answer: (operation, input) => {
        if (!done || operation !== "graph.search") return undefined;
        return searchNodes(input as GraphSearchInput);
      },
    });
    await opened();
    await ask();
    const found = within(stone() as HTMLElement);
    const regions = () => found.getAllByRole("status").map((one) => one.textContent);
    const listen = new MutationObserver(() => {
      const now = regions().filter((said) => said !== "");
      if (now.join() !== heard[heard.length - 1]) heard.push(now.join());
    });
    listen.observe(stone() as HTMLElement, { subtree: true, childList: true, characterData: true });
    const progress = () => found.queryByText(/^Reading the files: /);
    await waitFor(() => expect(regions().join()).toMatch(/still reading the files/));
    // The line itself counts on, and is no live region.
    expect(progress()).not.toHaveAttribute("role");
    expect(progress()?.closest("[aria-live], [role='status'], [role='alert']")).toBeNull();
    const first = progress()?.textContent;
    await waitFor(() => expect(progress()?.textContent).not.toBe(first), { timeout: 4000 });
    done = true;
    await waitFor(() => expect(progress()).toBeNull(), { timeout: 4000 });
    await waitFor(() => expect(regions().join()).toMatch(/All files are read/));
    listen.disconnect();
    expect(heard).toEqual([
      "keeper is still reading the files. Results grow as it goes.",
      "All files are read.",
    ]);
  });

  it("says the drives of a result once and last, whatever its place says already", async () => {
    rig({
      answer: (operation, input) => {
        if (operation !== "graph.search") return undefined;
        const output = searchNodes(input as GraphSearchInput);
        for (const { placed, file } of output.hits) {
          // At the top of their drive: the place of both is the drive itself.
          if (placed?.node.id === "f-search-costs") placed.path = placed.path.slice(0, 1);
          if (file?.entry === "e-marina-contract") file.folder = "";
        }
        return output;
      },
    });
    await opened();
    await answered("session");
    // Several drives' folders of one name are one result, at the top of them all.
    const sessions = within(results()).getByRole("link", { name: "Session records" });
    expect(sessions).toHaveAccessibleDescription(/tgdrive, Only in the graph, and in neuradrive$/);
    expect(sessions).not.toHaveAccessibleDescription(/tgdrive.*tgdrive/);
    await answered();
    await waitFor(() => row("f-search-costs"));
    expect(row("f-search-costs")).toHaveAccessibleDescription(
      /Matched by .*\. ?tgdrive, File in the drive$/,
    );
    expect(row(`file ${driveKey(NEURA)} e-marina-contract`)).toHaveAccessibleDescription(
      /Matched by .*\. ?neuradrive — not on the map, File in the drive$/,
    );
  });

  it("says when this device has no meaning model, unless words are what was asked", async () => {
    rig({ search: "words" });
    await opened();
    await ask();
    const sentence = "Searching by words only: this device has no meaning model.";
    expect(within(stone() as HTMLElement).getByText(sentence)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("tab", { name: "Exact words" }));
    await waitFor(() => expect(screen.queryByText(sentence)).toBeNull());
  });

  /** As the fixture answers, with `change` made to each drive's answer. */
  const answering = (change: (output: GraphSearchOutput, domain: string) => GraphSearchOutput) =>
    rig({
      answer: (operation, input) => {
        if (operation !== "graph.search") return undefined;
        const asked = input as GraphSearchInput;
        return change(searchNodes(asked), asked.target.domain);
      },
    });

  it("says there are more where a drive stopped counting", async () => {
    // `graph.search` counts to 1,000, and says 1,001 when there are more.
    answering((output, domain) =>
      domain === RIVER_DOMAIN.domain ? { ...output, count: 1_001, next: "30" } : output,
    );
    await opened();
    await ask();
    const total = (stone() as HTMLElement).querySelector(".journey-face-total")?.textContent;
    expect(total).toMatch(/^more than 1,0\d\d in \d drives$/);
    expect(total).not.toContain("1,001");
  });

  it("says that meanings are still being read, and asks again soon, once", async () => {
    const transport = answering((output) => ({
      ...output,
      index: { ...output.index, words: "ready", meaning: "building" },
    }));
    await opened();
    await ask();
    const sentence = "Meanings are still being read, so more may be found soon.";
    expect(within(stone() as HTMLElement).getByText(sentence)).toBeInTheDocument();
    const asked = () => transport.calls.filter((call) => call.operation === "graph.search").length;
    const before = asked();
    await waitFor(() => expect(asked()).toBeGreaterThan(before), { timeout: 6_000 });
    const again = asked();
    await new Promise((wait) => setTimeout(wait, 4_000));
    expect(asked()).toBe(again);
    fireEvent.click(screen.getByRole("tab", { name: "Exact words" }));
    await waitFor(() => expect(screen.queryByText(sentence)).toBeNull());
  }, 20_000);

  it("says why the index cannot be read, and not that a model is missing", async () => {
    const problem = "The search index of tgdrive is damaged, so only names are searched.";
    let index: object = { words: "absent", meaning: "absent", indexed: 0, total: 0, problem };
    answering((output) => ({ ...output, index: { ...output.index, ...index } }));
    await opened();
    await ask();
    // Another way of asking stands a new stone up: each look finds the one that is there.
    const face = () => within(stone() as HTMLElement);
    expect(face().getByText(new RegExp(problem))).toBeInTheDocument();
    expect(face().queryByText(/no meaning model/)).toBeNull();
    // As a keeper from before says it, or one with nothing to say.
    index = { words: "ready", meaning: "absent" };
    fireEvent.click(screen.getByRole("tab", { name: "Exact words" }));
    await waitFor(() => expect(face().queryByText(new RegExp(problem))).toBeNull());
  });

  it("orders by date and by name what was found", async () => {
    rig();
    await opened();
    await answered();
    const order = screen.getByRole("combobox", { name: "Order the results" });
    fireEvent.change(order, { target: { value: "newest" } });
    expect(rows()[0]).toHaveTextContent("Harbor walk");
    fireEvent.change(order, { target: { value: "name" } });
    expect(rows()[0]).toHaveTextContent("Antifouling");
    fireEvent.change(order, { target: { value: "best" } });
    expect(rows()[0]).toHaveTextContent("Harbor review");
  });
});

describe("more than is read at once", () => {
  /** 700 files in `tgdrive`, the first hundred of them in Work, thirty in Study. */
  const many = () =>
    rig({
      domains: [RIVER_DOMAIN],
      answer: (operation, input) => {
        if (operation !== "graph.search") return undefined;
        const asked = input as GraphSearchInput;
        const [work] = searchNodes({ target: TG, text: "pier schedule", mode: "words" }).hits;
        const [study] = searchNodes({ target: TG, text: "tidal cycles", mode: "words" }).hits;
        const from = Number(asked.after ?? 0);
        return {
          ...searchNodes({ ...asked, after: undefined, limit: 1 }),
          count: 700,
          next: from + 100 < 700 ? String(from + 100) : null,
          hits: Array.from({ length: 100 }, (_, at) => {
            const like = at < 70 ? work : study;
            const title = `File ${String(699 - from - at).padStart(3, "0")}`;
            const node = { ...like.placed?.node, id: `f-many-${from + at}`, title };
            return {
              ...like,
              placed: { ...like.placed, node },
              title: [{ text: title, hit: false }],
              score: 900 - from - at,
            };
          }),
        };
      },
    });
  const openedAlone = async () => {
    render(<RiverView shell={shell} />);
    const field = await screen.findByRole("searchbox", { name: "Search tgdrive" });
    fireEvent.click(field);
    fireEvent.change(field, { target: { value: "file" } });
    await waitFor(() => expect(stone()).not.toBeNull());
  };

  it("counts on the bank what is read, and says there is more", async () => {
    many();
    await openedAlone();
    expect(within(stone() as HTMLElement).getByText("700 in tgdrive")).toBeInTheDocument();
    expect(rows()[0]).toHaveAttribute("aria-setsize", "700");
    expect(screen.getByText("70+ found here")).toBeInTheDocument();
    expect(screen.getByText("30+ found here")).toBeInTheDocument();
  });

  it("makes another order of the 500 best, and says so", async () => {
    many();
    await openedAlone();
    fireEvent.change(screen.getByRole("combobox", { name: "Order the results" }), {
      target: { value: "name" },
    });
    await screen.findByText("The 500 best matches, by name.");
    expect(rows()[0]).toHaveTextContent("File 200");
    expect(rows()[0]).toHaveAttribute("aria-setsize", "500");
    expect(screen.getByText("350+ found here")).toBeInTheDocument();
  });
});

describe("acting on a row (E05-REQ-17)", () => {
  const contract = `file ${driveKey(NEURA)} e-marina-contract`;
  const menu = async (id: string) => {
    fireEvent.contextMenu(row(id), { clientX: 20, clientY: 20 });
    const open = await screen.findByTestId("journey-context-menu");
    return within(open);
  };
  const items = (open: Awaited<ReturnType<typeof menu>>) =>
    open
      .getAllByRole("menuitem")
      .map((one) => one.querySelector(".journey-context-label")?.textContent);

  it("travels to a folder on a click and on Enter; the search ends and stays under Recent", async () => {
    rig();
    await opened();
    await answered("harbor");
    fireEvent.click(row("n-search-harbor"));
    await waitFor(() => expect(river()).toBe("n-search-harbor"));
    expect(crumbs()).toEqual(["All drives", "Notes", "Harbor"]);
    expect(stoneButton("n-search-harbor")).toHaveFocus();
    expect(bar()).toHaveValue("");
    fireEvent.click(bar());
    const recent = within(screen.getByRole("region", { name: "Recent" }));
    expect(recent.getByRole("button", { name: /^harbor\s*\d+ found$/ })).toBeInTheDocument();
    fireEvent.click(recent.getByRole("button"));
    // The bar folds at once, and its answer has the cursor when it lands.
    expect(search()).toHaveAttribute("data-state", "answer");
    expect(bar()).toHaveFocus();
    await landed();
    expect(bar()).toHaveValue("harbor");
    expect(rows()[0]).toContainElement(document.activeElement as HTMLElement);
    row("n-search-harbor").focus();
    // The stone it stands on already: there is nowhere to go, and the search ends.
    fireEvent.keyDown(row("n-search-harbor"), { key: "Enter" });
    await waitFor(() => expect(stone()).toBeNull());
    expect(stoneButton("n-search-harbor")).toHaveFocus();
  });

  it("keeps the file picked in an answer while a note's link was on its way", async () => {
    let arrive = () => {};
    const held = new Promise<void>((resolve) => {
      arrive = resolve;
    });
    rig({
      answer: (operation, input) => {
        if (operation !== "graph.river") return undefined;
        const { focus } = input as { focus?: string | null };
        return focus === "f-2026-3" ? held.then(() => riverFrame(input as never)) : undefined;
      },
    });
    const open = (node: string) =>
      act(() =>
        openedLinkStore
          .getState()
          .keep({ kind: "view", view: "journey", focus: { kind: "node", ...RIVER_DOMAIN, node } }),
      );
    await opened();
    open("f-2026-5");
    await waitFor(() => expect(row("f-2026-5")).toHaveFocus());
    await answered();
    open("f-2026-3");
    fireEvent.click(row("f-harbor-review"));
    await act(async () => arrive());
    await act(async () => {});
    expect(stone()).not.toBeNull();
    expect(row("f-harbor-review")).toHaveAttribute("aria-current", "true");
  });

  it("selects a file on a click, opens it inside keeper on double click, Enter and its arrow, and in a window on Ctrl+Enter", async () => {
    rig();
    await opened();
    await answered();
    fireEvent.click(row("f-harbor-review"));
    expect(row("f-harbor-review")).toHaveAttribute("aria-current", "true");
    expect(openWindow).not.toHaveBeenCalled();
    const expected = [expect.stringContaining("f-harbor-review"), "Harbor review", "file"];

    // Double-click opens inside FileWorkspace.
    fireEvent.doubleClick(row("f-harbor-review"));
    const ws1 = await screen.findByTestId("file-workspace");
    expect(openWindow).not.toHaveBeenCalled();
    fireEvent.click(within(ws1).getByRole("button", { name: "Close" }));
    await waitFor(() => expect(screen.queryByTestId("file-workspace")).toBeNull());

    // Enter opens inside FileWorkspace.
    row("f-harbor-review").focus();
    fireEvent.keyDown(row("f-harbor-review"), { key: "Enter" });
    const ws2 = await screen.findByTestId("file-workspace");
    fireEvent.click(within(ws2).getByRole("button", { name: "Close" }));
    await waitFor(() => expect(screen.queryByTestId("file-workspace")).toBeNull());

    // Inline arrow opens inside FileWorkspace.
    fireEvent.click(screen.getByRole("button", { name: "Open Harbor review" }));
    const ws3 = await screen.findByTestId("file-workspace");
    fireEvent.click(within(ws3).getByRole("button", { name: "Close" }));
    await waitFor(() => expect(screen.queryByTestId("file-workspace")).toBeNull());

    // Ctrl+Enter opens in a separate window.
    row("f-harbor-review").focus();
    fireEvent.keyDown(row("f-harbor-review"), { key: "Enter", ctrlKey: true });
    expect(openWindow).toHaveBeenCalledTimes(1);
    expect(openWindow).toHaveBeenLastCalledWith(...expected);
    // The search stands: nothing was travelled to.
    expect(stone()).not.toBeNull();
    expect(row("f-harbor-review")).toHaveFocus();
  });

  it("opens a file that is not on the map by its link, and says when it cannot (E05-REQ-07)", async () => {
    rig();
    await opened();
    await answered();
    fireEvent.click(row(contract));
    expect(row(contract)).toHaveAttribute("aria-current", "true");
    row(contract).focus();
    fireEvent.keyDown(row(contract), { key: "Enter" });
    expect(openLink).toHaveBeenCalledWith(
      "keeper://d/neuradrive/path/clients/marina/contracts/marina-contract.md",
    );
    expect(openWindow).not.toHaveBeenCalled();
    // It is looked for in the drives, which may take seconds: its row says that the press was heard.
    const going = () => row(contract).closest("[data-going]");
    await waitFor(() => expect(going()).toBeNull());
    let found = (_: boolean) => {};
    openLink.mockReturnValue(
      new Promise((resolve) => {
        found = resolve;
      }),
    );
    fireEvent.click(screen.getByRole("button", { name: "Open marina-contract.md" }));
    expect(going()).not.toBeNull();
    await act(async () => found(false));
    expect(going()).toBeNull();
    expect(
      await screen.findByText("keeper could not open marina-contract.md here."),
    ).toBeInTheDocument();
  });

  it("inspects a file, a folder and a file off the map with I", async () => {
    rig();
    await opened();
    await answered();
    const panel = () => screen.getByRole("complementary", { name: "Inspector" });
    row("f-harbor-review").focus();
    fireEvent.keyDown(row("f-harbor-review"), { key: "i" });
    await waitFor(panel);
    expect(await within(panel()).findByText("Harbor review")).toBeInTheDocument();
    expect(within(panel()).getByText("Selected file")).toBeInTheDocument();
    expect(row("f-harbor-review")).toHaveFocus();
    row(contract).focus();
    fireEvent.keyDown(row(contract), { key: "i" });
    await itsTurn();
    expect(within(panel()).getByText("marina-contract.md")).toBeInTheDocument();
    expect(within(panel()).getByText("Not on the map")).toBeInTheDocument();
    fireEvent.click(within(panel()).getByRole("button", { name: "Open" }));
    expect(openLink).toHaveBeenCalledTimes(1);
    // The next I closes it; Escape would too, and the answer stands.
    fireEvent.keyDown(row(contract), { key: "i" });
    await itsTurn();
    expect(screen.queryByRole("complementary", { name: "Inspector" })).toBeNull();
    fireEvent.keyDown(row(contract), { key: "i" });
    fireEvent.keyDown(row(contract), { key: "Escape" });
    expect(screen.queryByRole("complementary", { name: "Inspector" })).toBeNull();
    expect(stone()).not.toBeNull();
  });

  it("offers what a row can do: a folder, a file, a file off the map", async () => {
    const written = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal("navigator", { ...navigator, clipboard: { writeText: written } });
    const t = rig();
    await opened();
    await answered("harbor");
    let open = await menu("n-search-harbor");
    expect(items(open)).toEqual([
      "Open",
      "Open in a window",
      "Show on the map",
      "Inspect",
      "Only under this folder",
      "Copy link",
      "Copy title",
    ]);
    fireEvent.click(open.getByRole("menuitem", { name: /^Open in a window/ }));
    expect(openWindow).toHaveBeenLastCalledWith(
      expect.stringContaining("n-search-harbor"),
      "Harbor",
    );
    open = await menu("n-search-harbor");
    fireEvent.click(open.getByRole("menuitem", { name: "Copy title" }));
    expect(written).toHaveBeenLastCalledWith("Harbor");

    await answered("harbor review");
    await screen.findByRole("heading", { name: "“harbor review”" });
    const file = await menu("f-harbor-review");
    // The last one comes a moment after the menu, which is what asks for it.
    await waitFor(() =>
      expect(items(file)).toEqual([
        "Open",
        "Open in a window",
        "Show on the map",
        "Inspect",
        "Only under this folder",
        "Copy link",
        "Copy title",
        "Make a variant…",
      ]),
    );
    open = file;
    fireEvent.click(open.getByRole("menuitem", { name: "Copy link" }));
    expect(written).toHaveBeenLastCalledWith("keeper://d/tgdrive/node/f-harbor-review");
    // The Menu key opens it on the row under the cursor.
    row("f-harbor-review").focus();
    fireEvent.keyDown(row("f-harbor-review"), { key: "F10", shiftKey: true });
    expect(await screen.findByRole("menu", { name: "Harbor review actions" })).toBeInTheDocument();
    fireEvent.keyDown(window, { key: "Escape" });

    const home = `file ${driveKey(HOME_DOMAIN)} e-harbor-toml`;
    row("f-harbor-review").focus();
    fireEvent.keyDown(row("f-harbor-review"), { key: "End" });
    await waitFor(() => expect(document.querySelector(`[data-row="${home}"]`)).not.toBeNull());
    open = await menu(home);
    expect(items(open)).toEqual(["Open", "Inspect", "Copy link", "Copy title"]);
    fireEvent.keyDown(window, { key: "Escape" });

    fireEvent.keyDown(document.activeElement as Element, { key: "Home" });
    await waitFor(() =>
      expect(document.querySelector('[data-row="f-harbor-review"]')).not.toBeNull(),
    );
    open = await menu("f-harbor-review");
    fireEvent.click(open.getByRole("menuitem", { name: "Only under this folder" }));
    // Session records is one stone of two drives.
    await waitFor(() => expect(searches(t).slice(-1)[0]).toHaveProperty("collection"));
    expect(
      searches(t)
        .slice(-2)
        .map((one) => [one.target.domain, one.collection]),
    ).toEqual([
      ["tgdrive", RIVER_IDS.sessions],
      ["neuradrive", "t-sessions"],
    ]);
  });

  it("shows a file on the map: its stone, the row picked, in view and focused", async () => {
    rig();
    await opened(NOTES);
    fireEvent.click(screen.getByRole("button", { name: "Filter in Notes" }));
    fireEvent.change(screen.getByRole("textbox", { name: "Filter Notes" }), {
      target: { value: "list" },
    });
    await answered("harbor lights");
    const open = await menu("f-2026-31");
    fireEvent.click(open.getByRole("menuitem", { name: "Show on the map" }));
    await waitFor(() => expect(river()).toBe(RIVER_IDS.y2026));
    expect(stone()).toBeNull();
    expect(crumbs()).toEqual(["All drives", "Notes", "Journal", "2026", "Harbor lights"]);
    await waitFor(() => expect(row("f-2026-31")).toHaveFocus());
    expect(row("f-2026-31")).toHaveAttribute("aria-current", "true");
    // A filter would have hidden it.
    expect(screen.queryByTestId("journey-map-filter")).toBeNull();
  });

  it("opens a folder whole, not under the filter of the stone that was left", async () => {
    rig();
    await opened(NOTES);
    fireEvent.click(screen.getByRole("button", { name: "Filter in Notes" }));
    fireEvent.change(screen.getByRole("textbox", { name: "Filter Notes" }), {
      target: { value: "zzz" },
    });
    await answered("harbor");
    fireEvent.click(row("n-search-harbor"));
    await waitFor(() => expect(river()).toBe("n-search-harbor"));
    expect(screen.queryByTestId("journey-map-filter")).toBeNull();
    await waitFor(() => expect(row("f-search-keys")).toBeInTheDocument());
  });

  it("opens a folder of the answer's bank whole too", async () => {
    rig();
    await opened(NOTES);
    fireEvent.click(screen.getByRole("button", { name: "Filter in Notes" }));
    fireEvent.change(screen.getByRole("textbox", { name: "Filter Notes" }), {
      target: { value: "zzz" },
    });
    await answered();
    fireEvent.contextMenu(stoneButton("n-search-boat") as HTMLElement, { clientX: 9, clientY: 9 });
    fireEvent.click(await screen.findByRole("menuitem", { name: "Open Boat" }));
    await waitFor(() => expect(river()).toBe("n-search-boat"));
    expect(screen.queryByTestId("journey-map-filter")).toBeNull();
    await waitFor(() => expect(row("f-search-costs")).toBeInTheDocument());
  });

  it("shows a file of a drive off the map in a folder both have: with that drive on it", async () => {
    const t = rig();
    await opened();
    await ask("standup");
    fireEvent.click(chip("tgdrive"));
    fireEvent.click(chip("makidrive"));
    await screen.findByRole("button", { name: "Only in neuradrive" });
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    const before = searches(t).length;
    fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "neuradrive" }));
    await waitFor(() => expect(searches(t).length).toBeGreaterThan(before));
    const open = await menu("tf-standup");
    fireEvent.click(open.getByRole("menuitem", { name: "Show on the map" }));
    await waitFor(() => expect(stone()).toBeNull());
    await waitFor(() => expect(row("tf-standup")).toHaveFocus());
    expect(crumbs()).toEqual(["All drives", "Session records", "Standup"]);
  });

  it("moves with the keys: back up into the field, a page, the ends", async () => {
    rig();
    await opened();
    await answered();
    const at = () => document.activeElement?.closest("[data-index]")?.getAttribute("data-index");
    expect(at()).toBe("0");
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowDown" });
    await waitFor(() => expect(at()).toBe("1"));
    fireEvent.keyDown(document.activeElement as Element, { key: "PageDown" });
    await waitFor(() => expect(Number(at())).toBeGreaterThan(3));
    fireEvent.keyDown(document.activeElement as Element, { key: "End" });
    await waitFor(() => expect(at()).toBe("27"));
    fireEvent.keyDown(document.activeElement as Element, { key: "Home" });
    await waitFor(() => expect(at()).toBe("0"));
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowUp" });
    expect(bar()).toHaveFocus();
    // The field, not the panel: that is asked for.
    expect(search()).toHaveAttribute("data-state", "answer");
  });

  it("ends the search when the person travels another way", async () => {
    rig();
    await opened(NOTES);
    await answered();
    fireEvent.click(
      within(screen.getByRole("navigation", { name: "Breadcrumb" })).getByRole("button", {
        name: "All drives",
      }),
    );
    await waitFor(() => expect(stone()).toBeNull());
    expect(crumbs()).toEqual(["All drives"]);
    expect(bar()).toHaveValue("");
  });
});

describe("answers land in order", () => {
  it("drops an earlier question's late answer", async () => {
    let release: () => void = () => {};
    const slow = new Promise<void>((resolve) => {
      release = resolve;
    });
    rig({
      answer: (operation, input) => {
        const asked = input as GraphSearchInput;
        if (operation !== "graph.search" || asked.text !== "winter") return undefined;
        return slow.then(() => searchNodes(asked));
      },
    });
    await opened();
    fireEvent.click(bar());
    fireEvent.change(bar(), { target: { value: "winter" } });
    fireEvent.keyDown(bar(), { key: "Enter" });
    fireEvent.change(bar(), { target: { value: "harbor lights" } });
    fireEvent.keyDown(bar(), { key: "Enter" });
    await screen.findByRole("heading", { name: "“harbor lights”" });
    await act(async () => release());
    await act(async () => {});
    expect(screen.getByRole("heading", { name: "“harbor lights”" })).toBeInTheDocument();
    expect(document.querySelector('[data-row="f-2026-1"]')).toBeNull();
  });

  it("keeps the answer whole while the next one is on its way", async () => {
    let release: () => void = () => {};
    const slow = new Promise<void>((resolve) => {
      release = resolve;
    });
    rig({
      answer: (operation, input) => {
        const asked = input as GraphSearchInput;
        if (operation !== "graph.search" || asked.text !== "winter") return undefined;
        return slow.then(() => searchNodes(asked));
      },
    });
    await opened();
    await ask("harbor");
    fireEvent.change(bar(), { target: { value: "winter" } });
    fireEvent.keyDown(bar(), { key: "Enter" });
    expect(await screen.findByText("Searching…")).toBeInTheDocument();
    // The title is that of the rows under it.
    expect(screen.getByRole("heading", { name: "“harbor”" })).toBeInTheDocument();
    await act(async () => release());
    await screen.findByRole("heading", { name: "“winter”" });
  });

  it("asks again behind what is shown on a tick, and keeps the place and the pick", async () => {
    const t = rig();
    await opened();
    await answered();
    fireEvent.click(row("f-harbor-review"));
    const list = () => screen.getByTestId("journey-map-leaf-list");
    list().scrollTop = 300;
    fireEvent.scroll(list());
    const [kept, before] = [list(), searches(t).length];
    act(() => {
      t.emit(["f-harbor-review"]);
      t.emit(["f-harbor-log"]);
    });
    // A burst of ticks is one reading.
    await waitFor(() => expect(searches(t)).toHaveLength(before + 3), { timeout: 2000 });
    await act(async () => {});
    expect(list()).toBe(kept);
    expect(list().scrollTop).toBe(300);
    expect(row("f-harbor-review")).toHaveAttribute("aria-current", "true");
    expect(screen.queryByText("Searching…")).toBeNull();
  });
});

describe("a drive that takes long holds up no other (E05-REQ-23)", () => {
  /** A rig whose drive `of` answers `operations` when it is let go, or fails them. */
  function slowRig(
    of: string,
    operations: readonly string[] = ["graph.search"],
    answer?: RiverTransportOptions["answer"],
  ) {
    const t = rig({ answer });
    const call = t.call.bind(t);
    const waiting: { go: () => void; fail: () => void }[] = [];
    const held = { on: true };
    t.call = async (operation, input) => {
      const target = (input as { target?: { domain: string } }).target?.domain;
      const checks = operation === "graph.cypher" && !isRun(operation, input);
      if (held.on && target === of && operations.includes(operation) && !checks) {
        await new Promise<void>((go, fail) =>
          waiting.push({ go, fail: () => fail(new Error("the disk is away")) }),
        );
      }
      return call(operation, input);
    };
    const letGo = (how: "go" | "fail" = "go") =>
      act(async () => {
        held.on = false;
        for (const one of waiting.splice(0)) one[how]();
      });
    return { t, held, waiting, letGo };
  }
  const STILL = "Still searching neuradrive.";
  const found = () => within(stone() as HTMLElement);
  const ids = () =>
    [...(stone() as HTMLElement).querySelectorAll<HTMLElement>("[data-row]")].map(
      (el) => el.dataset.row,
    );

  it("shows what the others found, and lays in the rest when it comes", async () => {
    const { t, letGo } = slowRig(NEURA.domain);
    await opened();
    await answered();
    expect(found().getByText(STILL)).toBeInTheDocument();
    expect(found().getByText("Found so far")).toBeInTheDocument();
    expect(found().getByText("24 in 2 drives")).toBeInTheDocument();
    expect(screen.getByText("Searching…")).toBeInTheDocument();
    expect(screen.getByText("24 found so far in 2 drives")).toHaveAttribute("aria-live", "polite");
    expect(found().queryByRole("alert")).toBeNull();
    const some = ids();
    expect(some.length).toBeGreaterThan(0);
    // The person goes on in it meanwhile, and stays there.
    fireEvent.click(row("f-harbor-review"));
    const list = screen.getByTestId("journey-map-leaf-list");

    await letGo();
    await waitFor(() => expect(found().getByText("28 in 3 drives")).toBeInTheDocument());
    expect(found().queryByText(STILL)).toBeNull();
    expect(found().getByText("Found")).toBeInTheDocument();
    expect(screen.queryByText("Searching…")).toBeNull();
    expect(screen.getByTestId("journey-map-leaf-list")).toBe(list);
    expect(row("f-harbor-review")).toHaveAttribute("aria-current", "true");
    // In the one order of all, and each drive was asked once.
    const whole = ids();
    expect(whole.filter((id) => some.includes(id))).toEqual(
      some.filter((id) => whole.includes(id)),
    );
    expect(searches(t)).toHaveLength(3);
  });

  it("says nothing of it while it takes no longer than a moment", async () => {
    const { waiting, letGo } = slowRig(NEURA.domain);
    await opened();
    vi.useFakeTimers();
    try {
      const pass = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));
      fireEvent.click(bar());
      fireEvent.change(bar(), { target: { value: ASKED } });
      fireEvent.keyDown(bar(), { key: "Enter" });
      await pass(TOGETHER_MS - 1);
      expect(waiting).toHaveLength(1);
      expect(stone()).toBeNull();
      await letGo();
      await pass(0);
      expect(found().getByText("28 in 3 drives")).toBeInTheDocument();
      expect(found().queryByText(STILL)).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("is waited for when the others found nothing", async () => {
    const only = (operation: string, input: unknown) => {
      if (operation !== "graph.search") return undefined;
      const asked = input as GraphSearchInput;
      const output = searchNodes(asked);
      return asked.target.domain === NEURA.domain ? output : { ...output, hits: [], count: 0 };
    };
    const { waiting, letGo } = slowRig(NEURA.domain, ["graph.search"], only);
    await opened();
    fireEvent.click(bar());
    fireEvent.change(bar(), { target: { value: ASKED } });
    await waitFor(() => expect(waiting).toHaveLength(1));
    await act(() => new Promise((then) => setTimeout(then, TOGETHER_MS + 100)));
    // Nothing is not said before every drive was heard.
    expect(stone()).toBeNull();
    expect(screen.getByText("Searching…")).toBeInTheDocument();
    await letGo();
    await waitFor(() => expect(found().getByText(/^\d+ in neuradrive$/)).toBeInTheDocument());
  });

  it("is named when it fails after all, beside what stands", async () => {
    const { letGo } = slowRig(NEURA.domain);
    await opened();
    await ask();
    expect(found().getByText(STILL)).toBeInTheDocument();
    await letGo("fail");
    await waitFor(() =>
      expect(found().getByRole("alert")).toHaveTextContent("keeper could not read neuradrive here"),
    );
    expect(found().queryByText(STILL)).toBeNull();
    expect(found().getByText("24 in 2 drives")).toBeInTheDocument();
    fireEvent.click(found().getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(found().getByText("28 in 3 drives")).toBeInTheDocument());
  });

  it.each([
    { what: "with its top", narrowed: false, whole: "28 in 3 drives" },
    { what: "with its top where it is not asked", narrowed: true, whole: /^\d+ in tgdrive$/ },
  ])("holds up no other $what", async ({ narrowed, whole }) => {
    const { t, held, waiting, letGo } = slowRig(NEURA.domain, ["graph.river", "graph.find"]);
    held.on = false;
    await opened();
    held.on = true;
    // It moved: its top is read again before it is known where a hit stands.
    act(() => t.emit([]));
    await waitFor(() => expect(waiting.length).toBeGreaterThan(0));
    if (narrowed) {
      fireEvent.click(bar());
      for (const other of ["neuradrive", "makidrive"]) fireEvent.click(chip(other));
    }
    await ask();
    if (narrowed) expect(found().queryByText(STILL)).toBeNull();
    else expect(found().getByText(STILL)).toBeInTheDocument();
    if (narrowed) expect(found().getByText(whole)).toBeInTheDocument();
    await letGo();
    await waitFor(() => expect(found().getByText(whole)).toBeInTheDocument());
  });

  it("takes nothing from an answer that stands when it is asked again", async () => {
    const { t, held, waiting, letGo } = slowRig(NEURA.domain);
    held.on = false;
    await opened();
    await answered();
    await waitFor(() => expect(found().getByText("28 in 3 drives")).toBeInTheDocument());
    held.on = true;
    act(() => t.emit([]));
    await waitFor(() => expect(waiting).toHaveLength(1), { timeout: 2000 });
    await act(() => new Promise((then) => setTimeout(then, TOGETHER_MS + 100)));
    expect(found().getByText("28 in 3 drives")).toBeInTheDocument();
    expect(found().queryByText(STILL)).toBeNull();
    await letGo();
  });

  it("takes no row from a table of numbers either", async () => {
    const { t, held, waiting, letGo } = slowRig(NEURA.domain, ["graph.cypher"], (operation) => {
      if (operation !== "graph.cypher") return undefined;
      const cell = { kind: "number", text: "7", nodes: [], truncated: false };
      return { columns: ["count(n)"], rows: [[cell]], truncated: false, elapsed_ms: 1 };
    });
    held.on = false;
    await opened();
    fireEvent.click(bar());
    fireEvent.change(bar(), { target: { value: "MATCH (n) RETURN count(n)" } });
    run(await editor());
    await waitFor(() => expect(stone()).not.toBeNull());
    await waitFor(() => expect(found().getByText("3 rows")).toBeInTheDocument());
    held.on = true;
    act(() => t.emit([]));
    await waitFor(() => expect(waiting).toHaveLength(1), { timeout: 2000 });
    await act(() => new Promise((then) => setTimeout(then, TOGETHER_MS + 100)));
    expect(found().getByText("3 rows")).toBeInTheDocument();
    expect(found().queryByText(STILL)).toBeNull();
    await letGo();
  });

  describe("the whole answer", () => {
    const QUESTION = {
      text: "harbor",
      mode: "best" as const,
      drives: null,
      hidden: [] as string[],
      under: null,
      kind: null,
      priorities: [],
      tags: [],
      properties: [],
      limit: 100,
    };
    const said = ({ hits, count, drives, failed, away }: AtlasFound) => ({
      hits: hits.map(({ id }) => id),
      count,
      drives,
      failed,
      away,
    });
    const atlasOf = (t: RiverTransport) => new Atlas(createCoreClient(t), RIVER_DRIVES);

    /** `many` files of one drive off the map, better and worse ones in turns with the others'. */
    const files = (input: GraphSearchInput, many: number, first: number) => {
      const from = Number(input.after ?? 0);
      const all = Array.from({ length: many }, (_, at) => ({
        score: 10_000 - at * 10 - first,
        reasons: ["words"],
        title: [{ text: `File ${at}`, hit: false }],
        passage: [],
        placed: null,
        file: {
          entry: `e${at}`,
          folder: "",
          link: `keeper://d/${input.target.domain}/file/e${at}`,
        },
      }));
      const to = from + (input.limit ?? 100);
      return {
        ...searchNodes({ ...input, text: "zzzz", after: undefined }),
        hits: all.slice(from, to),
        count: many,
        next: to < many ? String(to) : null,
      };
    };

    it("is page by page what it is with no slow drive", async () => {
      const answer = (operation: string, input: unknown) => {
        if (operation !== "graph.search") return undefined;
        const { domain } = (input as GraphSearchInput).target;
        const at = RIVER_DRIVES.findIndex((drive) => drive.domain === domain);
        return files(input as GraphSearchInput, domain === TG.domain ? 230 : 120, at);
      };
      const { t, held, waiting, letGo } = slowRig(NEURA.domain, ["graph.search"], answer);
      const all = async (atlas: Atlas, soFar?: SoFar<AtlasFound>) => {
        const pages: AtlasFound[] = [];
        let after: string | null = null;
        do {
          const page: AtlasFound = await atlas.searchAll({ ...QUESTION, after }, soFar);
          pages.push(page);
          after = page.next;
        } while (after !== null);
        return pages;
      };
      held.on = false;
      const plain = await all(atlasOf(t));
      expect(plain.length).toBeGreaterThan(3);
      held.on = true;
      const parts: AtlasFound[] = [];
      const slow = all(atlasOf(t), (part) => parts.push(part));
      await waitFor(() => expect(parts).toHaveLength(1));
      expect(waiting).toHaveLength(1);
      expect(parts[0]).toMatchObject({ slow: [NEURA.domain], next: null });
      expect(parts[0].hits).toHaveLength(100);
      await letGo();
      const whole = await slow;
      expect(whole.map(said)).toEqual(plain.map(said));
      expect(whole.map(({ next }) => next)).toEqual(plain.map(({ next }) => next));
      // Of a first page alone, and never of what is whole.
      expect(parts).toHaveLength(1);
    });

    it("has a folder of two drives once, though the part could not know", async () => {
      const { t, held, letGo } = slowRig(NEURA.domain, ["graph.river", "graph.find"]);
      const records = { ...QUESTION, text: "session records", mode: "words" as const };
      held.on = false;
      const plain = said(await atlasOf(t).searchAll(records));
      held.on = true;
      const parts: AtlasFound[] = [];
      const slow = atlasOf(t).searchAll(records, (part) => parts.push(part));
      await waitFor(() => expect(parts).not.toHaveLength(0));
      expect(parts[0].hits.every(({ id }) => !id.includes("+"))).toBe(true);
      await letGo();
      const whole = said(await slow);
      expect(whole).toEqual(plain);
      expect(whole.hits.some((id) => id.includes("+"))).toBe(true);
    });

    it("keeps such a folder one while a drive that is not asked is slow", async () => {
      const { t, held, letGo } = slowRig(HOME_DOMAIN.domain, ["graph.river", "graph.find"]);
      const atlas = atlasOf(t);
      const records = {
        ...QUESTION,
        text: "session records",
        mode: "words" as const,
        hidden: [driveKey(HOME_DOMAIN)],
      };
      held.on = false;
      const plain = said(await atlas.searchAll(records));
      held.on = true;
      atlas.forget(HOME_DOMAIN);
      expect(said(await atlas.searchAll(records, () => {}))).toEqual(plain);
      await letGo();
    });

    it("does not ask a drive for its top again that had none", async () => {
      const asked: string[] = [];
      const t = rig({
        answer: (operation, input) => {
          if (operation !== "graph.river") return undefined;
          if ((input as GraphSearchInput).target.domain !== NEURA.domain) return undefined;
          asked.push(operation);
          throw { code: "INTERNAL", reason: "storage", message: "no", retryable: true };
        },
      });
      const atlas = atlasOf(t);
      for (let i = 0; i < 3; i += 1) await atlas.searchAll(QUESTION, () => {});
      expect(asked).toHaveLength(1);
    });
  });

  it("holds up no other's rows of a query, and says what is wrong once all were heard", async () => {
    const node = (domain: string) =>
      searchNodes({ target: domain === TG.domain ? TG : NEURA, text: "harbor", mode: "words" })
        .hits[0].placed as GraphPlacedNodeVm;
    const { letGo } = slowRig(NEURA.domain, ["graph.cypher"], (operation, input) => {
      if (operation !== "graph.cypher") return undefined;
      const { target, check } = input as Cypher;
      const none = { columns: ["n"], rows: [], truncated: false, elapsed_ms: 1 };
      if (check === true) return none;
      if (target.domain === HOME_DOMAIN.domain) {
        const message = "There is no kind Boat here.";
        return { ...none, problem: { message, start: 9, end: 13, replacement: null } };
      }
      return {
        ...none,
        rows: [[{ kind: "node", text: "it", nodes: [node(target.domain)], truncated: false }]],
      };
    });
    await opened();
    fireEvent.click(bar());
    fireEvent.change(bar(), { target: { value: "MATCH (n:Boat) RETURN n" } });
    run(await editor());
    await waitFor(() => expect(stone()).not.toBeNull());
    expect(found().getByText("Answer so far")).toBeInTheDocument();
    expect(found().getByText("1 row")).toBeInTheDocument();
    expect(found().getByText(STILL)).toBeInTheDocument();
    expect(found().queryByText(/has no “Boat”/)).toBeNull();
    await letGo();
    await waitFor(() => expect(found().getByText("2 rows")).toBeInTheDocument());
    expect(found().getByText("Answer")).toBeInTheDocument();
    expect(found().queryByText(STILL)).toBeNull();
    expect(found().getByText(/has no “Boat”/)).toBeInTheDocument();
  });
});

describe("an answer slower than its drives change", () => {
  it("lands, and is asked again once after it", async () => {
    const waiting: (() => void)[] = [];
    const t = rig({
      domains: [RIVER_DOMAIN],
      answer: (operation, input) => {
        if (operation !== "graph.search") return undefined;
        return new Promise<void>((resolve) => waiting.push(resolve)).then(() =>
          searchNodes(input as GraphSearchInput),
        );
      },
    });
    render(<RiverView shell={shell} />);
    const field = await screen.findByRole("searchbox", { name: "Search tgdrive" });
    vi.useFakeTimers();
    try {
      const pass = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));
      fireEvent.click(field);
      fireEvent.change(field, { target: { value: "harbor" } });
      fireEvent.keyDown(field, { key: "Enter" });
      await pass(0);
      expect(searches(t)).toHaveLength(1);
      for (let i = 0; i < 5; i += 1) {
        act(() => t.emit(["f-harbor-review"]));
        await pass(700);
      }
      // Asked once, however often the drive changed: nothing in flight is thrown away.
      expect(searches(t)).toHaveLength(1);
      waiting[0]();
      await pass(0);
      expect(stone()).not.toBeNull();
      expect(searches(t)).toHaveLength(2);
      waiting[1]();
      await pass(5_000);
      expect(searches(t)).toHaveLength(2);
    } finally {
      vi.useRealTimers();
    }
  });

  it("is asked at most once a second", async () => {
    const t = rig({ domains: [RIVER_DOMAIN] });
    render(<RiverView shell={shell} />);
    const field = await screen.findByRole("searchbox", { name: "Search tgdrive" });
    vi.useFakeTimers();
    try {
      const pass = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));
      fireEvent.click(field);
      fireEvent.change(field, { target: { value: "harbor" } });
      fireEvent.keyDown(field, { key: "Enter" });
      await pass(0);
      const first = searches(t).length;
      for (let i = 0; i < 40; i += 1) {
        act(() => t.emit([]));
        await pass(100);
      }
      const asked = searches(t).length - first;
      expect(asked).toBeGreaterThanOrEqual(3);
      expect(asked).toBeLessThanOrEqual(4);
    } finally {
      vi.useRealTimers();
    }
  });
});

/**
 * A press as WebKit on a Mac makes it: a button without a `tabindex` takes no focus, so what had it
 * gives it to nothing, unless the press was kept from moving it. `quick` lets go before the next frame.
 */
async function pressOnMac(el: Element, quick = false) {
  vi.spyOn(document, "hasFocus").mockReturnValue(true);
  const frame = () => act(() => new Promise<void>((then) => requestAnimationFrame(() => then())));
  fireEvent.pointerDown(el);
  const left = fireEvent.mouseDown(el);
  if (left) act(() => (document.activeElement as HTMLElement).blur());
  if (left && !quick) await frame();
  fireEvent.pointerUp(el);
  fireEvent.mouseUp(el);
  fireEvent.click(el);
  if (left && quick) await frame();
}

describe("a press where a button takes no focus (WebKit on a Mac)", () => {
  const unfolded = () => expect(search()).toHaveAttribute("data-state", "open");
  const recent = () => screen.getByRole("region", { name: "Recent" });

  it("does what it is for in the bar, and leaves the cursor in the field", async () => {
    rig();
    await opened();
    await answered("harbor");
    fireEvent.click(screen.getByRole("button", { name: "Clear search" }));
    fireEvent.click(bar());
    expect(bar()).toHaveFocus();
    await pressOnMac(chip("neuradrive"));
    unfolded();
    expect(chip("neuradrive")).toHaveAttribute("aria-pressed", "false");
    expect(bar()).toHaveFocus();
    await pressOnMac(chip("makidrive"));
    // The last drive stays, and a press on it is no way out. Nor is one on the words.
    await pressOnMac(chip("tgdrive"));
    unfolded();
    expect(chip("tgdrive")).toHaveAttribute("aria-pressed", "true");
    await pressOnMac(within(recent()).getByRole("heading", { name: "Recent" }));
    unfolded();
    expect(bar()).toHaveFocus();
    await pressOnMac(within(recent()).getByRole("button", { name: /^harbor/ }));
    await waitFor(() => expect(stone()).not.toBeNull());
    expect(bar()).toHaveValue("harbor");
  });

  it("opens a sentence that asks the graph", async () => {
    rig();
    await opened();
    fireEvent.click(bar());
    await pressOnMac(await question("Files linked from a note"));
    unfolded();
    const query = await editor();
    expect(said(query)).toMatch(/^MATCH \(file:Resource\)/);
    expect(query).toHaveFocus();
    await waitFor(() => expect(selected(query)).toBe("a note"));
  });

  it("picks the result that is pressed with the bar open, where the list is", async () => {
    rig();
    await opened();
    await ask();
    bar().focus();
    const list = screen.getByTestId("journey-map-leaf-list");
    list.scrollTop = 300;
    fireEvent.scroll(list);
    const pressed = rows()[5].querySelector<HTMLElement>("[data-row]") as HTMLElement;
    const id = pressed.dataset.row as string;
    await pressOnMac(pressed);
    expect(search()).toHaveAttribute("data-state", "answer");
    expect(list.scrollTop).toBe(300);
    expect(row(id)).toHaveAttribute("aria-current", "true");
    expect(row(id)).toHaveFocus();
  });

  it.each([
    false,
    true,
  ])("opens the map's menu from the open bar (let go at once: %s)", async (quick) => {
    rig();
    await opened();
    fireEvent.click(bar());
    await pressOnMac(screen.getByRole("button", { name: "Options" }), quick);
    expect(search()).toHaveAttribute("data-state", "folded");
    expect(screen.getByRole("menu", { name: "Map options" })).toBeInTheDocument();
  });
});

describe("focus is moved only when what had it is gone", () => {
  /** `graph.search` without the hits in `out`, as a drive answers once they are deleted. */
  const without = (out: ReadonlySet<string>) =>
    rig({
      answer: (operation, input) => {
        if (operation !== "graph.search") return undefined;
        const asked = input as GraphSearchInput;
        const found = searchNodes(asked);
        const hits = found.hits.filter(
          ({ placed, file }) =>
            !out.has(placed?.node.id ?? `file ${driveKey(asked.target)} ${file?.entry}`),
        );
        return { ...found, hits, count: hits.length };
      },
    });

  it("goes back to the result inspected, and stays with the person after that", async () => {
    const t = rig();
    await opened();
    await answered("harbor");
    const first = (document.activeElement as HTMLElement).dataset.row as string;
    fireEvent.keyDown(document.activeElement as Element, { key: "i" });
    const panel = await screen.findByRole("complementary", { name: "Inspector" });
    const list = screen.getByTestId("journey-map-leaf-list");
    list.scrollTop = 1_000;
    fireEvent.scroll(list);
    await waitFor(() => expect(document.querySelector(`[data-row="${first}"]`)).toBeNull());
    const close = within(panel).getByRole("button", { name: "Close inspector" });
    close.focus();
    fireEvent.click(close);
    await waitFor(() => expect(row(first)).toHaveFocus());

    list.scrollTop = 1_000;
    fireEvent.scroll(list);
    fireEvent.click(bar());
    const before = searches(t).length;
    fireEvent.change(bar(), { target: { value: "harbor " } });
    fireEvent.keyDown(bar(), { key: "Enter" });
    await waitFor(() => expect(searches(t).length).toBeGreaterThan(before));
    await act(async () => {});
    expect(bar()).toHaveFocus();
    expect(search()).toHaveAttribute("data-state", "open");
  });

  it("does not come back for a filter asked for before the person went on to search", async () => {
    let release: () => void = () => {};
    const slow = new Promise<void>((resolve) => {
      release = resolve;
    });
    let held = false;
    const t = rig();
    const call = t.call.bind(t);
    t.call = async (operation, input) => {
      if (held && operation === "graph.river") await slow;
      return call(operation, input);
    };
    await opened(NOTES);
    held = true;
    fireEvent.contextMenu(stoneButton(RIVER_IDS.journal) as HTMLElement, {
      clientX: 9,
      clientY: 9,
    });
    fireEvent.click(await screen.findByRole("menuitem", { name: "Filter inside Journal" }));
    fireEvent.click(bar());
    expect(bar()).toHaveFocus();
    await act(async () => release());
    await waitFor(() => expect(river()).toBe(RIVER_IDS.journal));
    await screen.findByRole("textbox", { name: "Filter Journal" });
    expect(bar()).toHaveFocus();
  });

  it("stays on a result that better ones are laid above", async () => {
    let grown = false;
    const t = rig({
      answer: (operation, input) => {
        if (operation !== "graph.search") return undefined;
        const found = searchNodes(input as GraphSearchInput);
        const [like] = searchNodes({ target: TG, text: "pier schedule", mode: "words" }).hits;
        if (!grown || (input as GraphSearchInput).target.domain !== TG.domain) return found;
        const more = Array.from({ length: 40 }, (_, at) => {
          const title = `Better ${at}`;
          const node = { ...like.placed?.node, id: `f-better-${at}`, title };
          return {
            ...like,
            placed: { ...like.placed, node },
            title: [{ text: title, hit: false }],
            score: 9_000 - at,
          };
        });
        return { ...found, count: found.count + 40, hits: [...more, ...found.hits] };
      },
    });
    await opened();
    await answered("harbor");
    const id = rows()[2].querySelector<HTMLElement>("[data-row]")?.dataset.row as string;
    row(id).focus();
    grown = true;
    act(() => t.emit(["f-better-0"]));
    await waitFor(() => expect(row(id).closest("li")?.getAttribute("aria-posinset")).toBe("43"), {
      timeout: 3_000,
    });
    expect(row(id)).toHaveFocus();
  });

  it("goes to the next result when a tick takes away the one that had it, then to the field", async () => {
    const out = new Set<string>();
    const t = without(out);
    await opened();
    await answered("harbor");
    const ids = () =>
      rows().map((one) => one.querySelector<HTMLElement>("[data-row]")?.dataset.row as string);
    const all = ids();
    row(all[1]).focus();
    out.add(all[1]);
    act(() => t.emit([all[1]]));
    await waitFor(() => expect(ids()).not.toContain(all[1]), { timeout: 3_000 });
    // The focus follows the row's going, in an effect of its own.
    await waitFor(() => expect(row(all[2])).toHaveFocus());
    // The last one has no next.
    fireEvent.keyDown(row(all[2]), { key: "End" });
    await waitFor(() =>
      expect(document.activeElement?.closest("[data-index]")).toBe(rows().slice(-1)[0]),
    );
    const last = (document.activeElement as HTMLElement).dataset.row as string;
    out.add(last);
    act(() => t.emit([last]));
    await waitFor(() => expect(bar()).toHaveFocus(), { timeout: 3_000 });
  });

  it("goes to the field when a chip takes itself off", async () => {
    rig();
    await opened();
    await ask("harbor");
    const tag = screen.getByRole("combobox", { name: "Only with a tag" });
    fireEvent.change(tag, { target: { value: "work" } });
    fireEvent.keyDown(tag, { key: "Enter" });
    const remove = screen.getByRole("button", { name: "Remove #work" });
    remove.focus();
    fireEvent.click(remove);
    expect(search()).toHaveAttribute("data-state", "open");
    expect(bar()).toHaveFocus();
  });

  it("goes to the stone when a search is ended before it answered", async () => {
    let release: () => void = () => {};
    const slow = new Promise<void>((resolve) => {
      release = resolve;
    });
    rig({
      answer: (operation, input) =>
        operation === "graph.search"
          ? slow.then(() => searchNodes(input as GraphSearchInput))
          : undefined,
    });
    await opened(NOTES);
    fireEvent.click(bar());
    fireEvent.change(bar(), { target: { value: "harbor" } });
    fireEvent.keyDown(bar(), { key: "Enter" });
    fireEvent.keyDown(bar(), { key: "Escape" });
    const clear = screen.getByRole("button", { name: "Clear search" });
    clear.focus();
    fireEvent.click(clear);
    expect(stoneButton(RIVER_IDS.notes)).toHaveFocus();
    await act(async () => release());
    expect(stone()).toBeNull();
  });

  it("goes to the first result, wherever the list was scrolled to", async () => {
    rig();
    await opened();
    await answered();
    const list = screen.getByTestId("journey-map-leaf-list");
    list.scrollTop = 1800;
    fireEvent.scroll(list);
    await waitFor(() => expect(document.querySelector('[data-row="f-harbor-review"]')).toBeNull());
    bar().focus();
    fireEvent.keyDown(bar(), { key: "ArrowDown" });
    await waitFor(() => expect(row("f-harbor-review")).toHaveFocus());
    expect(list.scrollTop).toBe(0);
  });

  it("leaves it on the page after a press on the water, whatever answers next", async () => {
    const t = rig();
    await opened();
    await answered();
    act(() => (document.activeElement as HTMLElement).blur());
    const before = searches(t).length;
    act(() => t.emit([]));
    await waitFor(() => expect(searches(t)).toHaveLength(before + 3), { timeout: 2000 });
    await act(async () => {});
    expect(document.body).toHaveFocus();
  });

  it("lets a press on a stone's rock be the stone's, with the bar unfolded", async () => {
    rig();
    await opened(NOTES);
    await ask();
    const rock = document.querySelector('[data-place="parent"]') as HTMLElement;
    expect(fireEvent.mouseDown(rock)).toBe(true);
    fireEvent.click(rock);
    expect(stone()).toBeNull();
    expect(river()).toBe(RIVER_IDS.notes);
  });

  it("does not go down into an answer that is not there", async () => {
    rig();
    await opened();
    fireEvent.click(bar());
    fireEvent.keyDown(bar(), { key: "ArrowDown" });
    expect(search()).toHaveAttribute("data-state", "open");
    expect(bar()).toHaveFocus();
  });

  it("drops the pick with its row, and keeps no file of another answer inspected", async () => {
    rig();
    await opened();
    await answered();
    row("f-harbor-review").focus();
    fireEvent.keyDown(row("f-harbor-review"), { key: "i" });
    const panel = () => screen.getByRole("complementary", { name: "Inspector" });
    // The inspector is a chunk of its own, and this may be the first test to ask for it.
    await waitFor(panel);
    await within(panel()).findByText("Harbor review");
    fireEvent.click(bar());
    fireEvent.change(bar(), { target: { value: "crane" } });
    await screen.findByRole("heading", { name: "“crane”" });
    await waitFor(() => expect(within(panel()).queryByText("Harbor review")).toBeNull());
  });
});

describe("Cypher in the same bar", () => {
  /** A node of `tgdrive` as `graph.search` places it, found by its title. */
  const placed = (title: string): GraphPlacedNodeVm => {
    const { hits } = searchNodes({ target: TG, text: title, mode: "words", limit: 100 });
    const hit = hits.find((one) => one.placed?.node.title === title);
    if (hit?.placed == null) throw new Error(`no node ${title}`);
    return hit.placed;
  };
  const cell = (part: Partial<GraphCypherCellVm>): GraphCypherCellVm => ({
    kind: "text",
    text: "",
    value: null,
    nodes: [],
    relations: [],
    ...part,
  });
  const node = (title: string) => {
    const one = placed(title);
    return cell({ kind: "node", text: one.node.title, nodes: [one] });
  };
  const answer = (domain: string, part: Partial<GraphCypherOutput>): GraphCypherOutput => ({
    ok: true,
    domain,
    revision: "0",
    columns: [],
    rows: [],
    truncated: false,
    elapsed_ms: 1,
    problem: null,
    ...part,
  });
  const queries = (t: RiverTransport) =>
    t.calls.filter((c) => isRun(c.operation, c.input)).map((c) => c.input as Cypher);

  it("opens the query's editor from its tab, and keeps each way's own text", async () => {
    rig();
    await opened();
    await ask("harbor");
    fireEvent.click(screen.getByRole("tab", { name: "Cypher" }));
    const query = await editor();
    expect(query).toHaveFocus();
    expect(said(query)).toBe("");
    // The words' answer went with them, and the stones wait for the query.
    expect(stone()).toBeNull();
    expect(plane()).toHaveAttribute("data-sunk");
    write(query, "MATCH (n) RETURN n");
    fireEvent.click(screen.getByRole("tab", { name: "Exact words" }));
    expect(bar()).toHaveValue("harbor");
    expect(bar()).toHaveFocus();
    await waitFor(() => expect(stone()).not.toBeNull());
    fireEvent.click(screen.getByRole("tab", { name: "Cypher" }));
    expect(said(await editor())).toBe("MATCH (n) RETURN n");
  });

  it("takes a query in a plain field until the editor is there, and hands it over", async () => {
    const t = rig();
    await opened();
    fireEvent.click(bar());
    fireEvent.click(screen.getByRole("tab", { name: "Cypher" }));
    const plain = screen.getByRole("textbox", { name: "Cypher query" });
    expect(plain).toHaveFocus();
    fireEvent.change(plain, { target: { value: "MATCH (f:Resource) RETURN f LIMIT 3" } });
    // It runs there too.
    fireEvent.keyDown(plain, { key: "Enter", ctrlKey: true });
    await waitFor(() => expect(stone()).not.toBeNull());
    expect(queries(t)[0].query).toBe("MATCH (f:Resource) RETURN f LIMIT 3");
    fireEvent.click(screen.getByRole("button", { name: /^Change the query: MATCH/ }));
    const again = screen.getByRole("textbox", { name: "Cypher query" });
    fireEvent.change(again, { target: { value: "MATCH (f:Resource) RETURN f LIMIT 4" } });
    const query = await editor();
    expect(said(query)).toBe("MATCH (f:Resource) RETURN f LIMIT 4");
    expect(query).toHaveFocus();
    expect(search()).toHaveAttribute("data-state", "open");
  });

  it("reads text that begins as a query as one, once, and gives it back as words", async () => {
    const t = rig();
    await opened();
    fireEvent.click(bar());
    fireEvent.change(bar(), { target: { value: "with" } });
    expect(screen.getByRole("tab", { name: "Best match" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    fireEvent.change(bar(), { target: { value: "with love" } });
    const query = await editor();
    expect(said(query)).toBe("WITH love");
    expect(query).toHaveFocus();
    expect(screen.getByRole("tab", { name: "Cypher" })).toHaveAttribute("aria-selected", "true");
    fireEvent.click(screen.getByRole("button", { name: "Search for these words instead" }));
    expect(bar()).toHaveValue("with love");
    expect(bar()).toHaveFocus();
    fireEvent.change(bar(), { target: { value: "with love from the harbor" } });
    await waitFor(() => expect(searches(t).slice(-1)[0]?.text).toBe("with love from the harbor"));
    expect(screen.queryByRole("combobox", { name: "Cypher query" })).toBeNull();
  });

  it("runs a question from its blank through to its answer on the stone", async () => {
    const t = rig();
    await opened();
    fireEvent.click(bar());
    const four = within(screen.getByRole("region", { name: "Ask the graph" }));
    await four.findAllByRole("button");
    expect(four.getAllByRole("button").map((one) => one.textContent)).toEqual([
      "Files linked from a note",
      "Folders holding the most files",
      "Everything tagged #tag and what it links to",
      "How this and that are connected",
    ]);
    fireEvent.click(four.getByRole("button", { name: "Files linked from a note" }));
    const query = await editor();
    await waitFor(() => expect(selected(query)).toBe("a note"));
    expect(query).toHaveFocus();
    // Running it before the blank is filled goes back to the blank.
    run(query);
    expect(queries(t)).toHaveLength(0);
    expect(screen.getByText("Choose a file first.")).toBeInTheDocument();
    act(() => {
      const view = viewOf(query);
      view.dispatch({ ...view.state.replaceSelection("Harbor walk"), userEvent: "input.type" });
    });
    run(query);
    await landed();
    expect(search()).toHaveAttribute("data-state", "answer");
    expect(
      screen.getByRole("heading", { name: "Files linked from Harbor walk" }),
    ).toBeInTheDocument();
    expect(rows()[0]).toContainElement(document.activeElement as HTMLElement);
  });

  it.each([
    ["Everything tagged #tag and what it links to", "#tag"],
    ["How this and that are connected", "this"],
  ])("opens the panel on the first blank of “%s”", async (sentence, blank) => {
    rig();
    await opened();
    fireEvent.click(bar());
    fireEvent.click(await question(sentence));
    const query = await editor();
    await waitFor(() => expect(selected(query)).toBe(blank));
    expect(query).toHaveFocus();
  });

  it("offers no question whose names no drive has", async () => {
    const t = rig({
      answer: (operation, input) => {
        if (operation !== "graph.vocabulary") return undefined;
        const { target } = input as Vocabulary;
        return { ...readVocabulary({ target }), tags: [] };
      },
    });
    await opened();
    expect(t.calls.some((c) => c.operation === "graph.vocabulary")).toBe(false);
    fireEvent.click(bar());
    const four = within(screen.getByRole("region", { name: "Ask the graph" }));
    expect(four.getByText("Reading the names in your drives…")).toBeInTheDocument();
    await four.findAllByRole("button");
    expect(four.getAllByRole("button").map((one) => one.textContent)).toEqual([
      "Files linked from a note",
      "Folders holding the most files",
      "How this and that are connected",
      "What links to a note",
    ]);
  });

  it("steps out one level at a time: the list, the panel, the answer, the bar", async () => {
    rig();
    await opened();
    fireEvent.click(bar());
    fireEvent.click(await question("Files linked from a note"));
    const query = await editor();
    await waitFor(() => expect(selected(query)).toBe("a note"));
    await waitFor(() => expect(completionStatus(viewOf(query).state)).toBe("active"));
    const out = () =>
      fireEvent.keyDown(document.activeElement as Element, { key: "Escape", keyCode: 27 });
    out();
    expect(completionStatus(viewOf(query).state)).toBeNull();
    expect(query).toHaveFocus();
    act(() => {
      const view = viewOf(query);
      view.dispatch({ ...view.state.replaceSelection("Harbor walk"), userEvent: "input.type" });
    });
    run(query);
    await waitFor(() => expect(search()).toHaveAttribute("data-state", "answer"));
    fireEvent.click(screen.getByRole("button", { name: /^Change the query: MATCH/ }));
    const again = await editor();
    await waitFor(() => expect(again).toHaveFocus());
    out();
    expect(search()).toHaveAttribute("data-state", "answer");
    expect(rows()[0]).toContainElement(document.activeElement as HTMLElement);
    out();
    expect(stone()).toBeNull();
    expect(search()).toHaveAttribute("data-state", "folded");
    expect(document.activeElement).toBe(stoneButton(river() as string));
  });

  it("lists an answer of one column of nodes, folds the bar and focuses it", async () => {
    const t = rig({
      answer: (operation, input) => {
        if (operation !== "graph.cypher") return undefined;
        const { target } = input as Cypher;
        return target.domain === TG.domain
          ? answer(TG.domain, {
              columns: ["file"],
              rows: [[node("Harbor review")], [node("Dawn survey")]],
            })
          : answer(target.domain, {});
      },
    });
    await opened();
    fireEvent.click(bar());
    fireEvent.click(screen.getByRole("tab", { name: "Cypher" }));
    const query = await editor();
    write(query, "MATCH (file)<--(folder)\nRETURN DISTINCT file");
    expect(queries(t)).toHaveLength(0);
    run(query);
    await waitFor(() => expect(stone()).not.toBeNull());
    expect(queries(t).map((one) => one.target.domain)).toEqual(RIVER_DRIVES.map((d) => d.domain));
    // The bar folds once the stone stands.
    await waitFor(() => expect(row("f-harbor-review")).toHaveFocus());
    expect(search()).toHaveAttribute("data-state", "answer");
    const found = within(stone() as HTMLElement);
    expect(found.getByText("Answer")).toBeInTheDocument();
    expect(found.getByText("2 rows")).toBeInTheDocument();
    expect(found.getByRole("heading", { name: "MATCH (file)<--(folder)" })).toBeInTheDocument();
    expect(rows()).toHaveLength(2);
    expect(found.queryByRole("table")).toBeNull();
    expect(found.queryByRole("button", { name: "Copy" })).toBeNull();
    expect(found.queryByRole("combobox")).toBeNull();
    // The pill holds the query, and gives it back when it is pressed.
    fireEvent.click(screen.getByRole("button", { name: /^Change the query: MATCH/ }));
    expect(said(await editor())).toBe("MATCH (file)<--(folder)\nRETURN DISTINCT file");
  });

  it("stands any other answer as a table, drive by drive", async () => {
    rig({
      answer: (operation, input) => {
        if (operation !== "graph.cypher") return undefined;
        const { domain } = (input as Cypher).target;
        if (domain === HOME_DOMAIN.domain) return answer(domain, {});
        return answer(domain, {
          columns: ["name", "files"],
          rows: [[cell({ text: `In ${domain}` }), cell({ kind: "number", text: "41", value: 41 })]],
          truncated: domain === TG.domain,
        });
      },
    });
    await opened();
    fireEvent.click(bar());
    fireEvent.click(await question("Folders holding the most files"));
    const query = await editor();
    expect(said(query)).toMatch(/^MATCH \(folder:Collection\)/);
    expect(query).toHaveFocus();
    run(query);
    const table = await screen.findByRole("table");
    const found = within(stone() as HTMLElement);
    expect(
      found.getByRole("heading", { name: "Folders holding the most files" }),
    ).toBeInTheDocument();
    // One table, so the drives' columns are in line; a drive that found nothing has no heading.
    expect(within(table).getAllByRole("columnheader")).toHaveLength(2);
    expect(
      within(table)
        .getAllByRole("row")
        .map((one) => one.textContent),
    ).toEqual([
      "namefiles",
      "tg tgdrive1 row",
      "In tgdrive41",
      "ne neuradrive1 row",
      "In neuradrive41",
    ]);
    expect(
      found.getByText("The first row of tgdrive. Add LIMIT or narrow it."),
    ).toBeInTheDocument();
    // Nothing in it can be gone to: the table has the cursor, to be scrolled.
    expect(found.getByRole("region", { name: "Rows" })).toHaveFocus();
  });

  it("keeps a mistake in the panel, and one drive's unknown name is none", async () => {
    let unknown = [TG.domain, NEURA.domain, HOME_DOMAIN.domain];
    rig({
      answer: (operation, input) => {
        if (operation !== "graph.cypher") return undefined;
        const { domain } = (input as Cypher).target;
        if (!unknown.includes(domain)) return answer(domain, {});
        return answer(domain, {
          problem: {
            message: "No kind is called `Folders` here; did you mean `Folder`?",
            start: 9,
            end: 16,
            unfinished: false,
            replacement: "Folder",
          },
        });
      },
    });
    await opened();
    fireEvent.click(bar());
    fireEvent.click(screen.getByRole("tab", { name: "Cypher" }));
    const query = await editor();
    write(query, "MATCH (n:Folders) RETURN n");
    run(query);
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "No kind is called Folders here; did you mean Folder?",
    );
    expect(stone()).toBeNull();
    expect(search()).toHaveAttribute("data-state", "open");
    expect(query).toHaveFocus();
    // One press writes what was meant.
    fireEvent.click(screen.getByRole("button", { name: "Use Folder" }));
    expect(said(query)).toBe("MATCH (n:Folder) RETURN n");
    expect(query).toHaveFocus();
    unknown = [TG.domain, NEURA.domain];
    run(query);
    expect((await screen.findAllByText("The query ran and matched nothing.")).length).toBe(2);
  });
});

describe("a query's answer, as it is", () => {
  const cell = (part: Partial<GraphCypherCellVm>): GraphCypherCellVm => ({
    kind: "null",
    text: "",
    value: null,
    nodes: [],
    relations: [],
    ...part,
  });
  const nodeCell = (title: string) => nodeOf(TG, title);
  /** Rows `tgdrive` alone has. */
  const inTg = (rowsOf: () => GraphCypherCellVm[][]) => (domain: string) =>
    domain === TG.domain ? rowsOf() : [];
  const nodeOf = (target: typeof TG, title: string) => {
    const { hits } = searchNodes({ target, text: title, mode: "words", limit: 100 });
    const placed = hits.find((one) => one.placed?.node.title === title)?.placed;
    if (placed == null) throw new Error(`no node ${title}`);
    return cell({ kind: "node", text: title, nodes: [placed] });
  };
  const rigOf = (
    rowsOf: (domain: string, limit: number) => GraphCypherCellVm[][],
    truncated = false,
    note: string | null = null,
  ) =>
    rig({
      answer: (operation, input) => {
        if (operation !== "graph.cypher") return undefined;
        const { target, limit } = input as Cypher;
        const { domain } = target;
        const rows = rowsOf(domain, limit ?? 0);
        return {
          ok: true,
          domain,
          revision: "0",
          columns: (rows[0] ?? []).map((_, at) => `c${at}`),
          rows,
          truncated: truncated && rows.length === limit,
          elapsed_ms: 1,
          problem: null,
          note,
        } satisfies GraphCypherOutput;
      },
    });
  /** Run a query from the bar and wait for the stone. */
  const ran = async (text = "MATCH (n) RETURN n") => {
    fireEvent.click(bar());
    fireEvent.click(screen.getByRole("tab", { name: "Cypher" }));
    const query = await editor();
    write(query, text);
    run(query);
    await landed();
  };

  it("counts its rows in the head and its nodes in the list, and goes back up to the pill", async () => {
    rigOf(
      inTg(() => [
        [nodeCell("Harbor review")],
        [nodeCell("Winter costs")],
        [cell({})],
        [nodeCell("Winter costs")],
      ]),
    );
    await opened();
    await ran();
    expect(within(stone() as HTMLElement).getByText("4 rows")).toBeInTheDocument();
    expect(rows()).toHaveLength(2);
    expect(rows()[1]).toHaveAttribute("aria-setsize", "2");
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowUp" });
    expect(screen.getByRole("button", { name: /^Change the query/ })).toHaveFocus();
  });

  it("says once what the drives say of its rows", async () => {
    const note = "The index is still being built, so a search in this query may miss some.";
    rigOf(() => [[nodeCell("Harbor review")]], false, note);
    await opened();
    await ran();
    expect(within(stone() as HTMLElement).getAllByText(note)).toHaveLength(1);
  });

  it("narrows to a collection on the bank by its own rows", async () => {
    rigOf(
      inTg(() => [
        [nodeCell("Harbor review")],
        [nodeCell("Winter costs")],
        [nodeCell("Insurance")],
      ]),
    );
    await opened();
    await ran();
    fireEvent.click(stoneButton("n-search-boat") as HTMLElement);
    await waitFor(() =>
      expect(within(stone() as HTMLElement).getByText("2 rows")).toBeInTheDocument(),
    );
    expect(rows()).toHaveLength(2);
    expect(document.querySelector('[data-row="f-harbor-review"]')).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Only under Boat" }));
    await waitFor(() => expect(rows()).toHaveLength(3));
  });

  it("narrows to a folder two drives have, among a thousand rows", async () => {
    const queries = () =>
      t.calls.filter((c) => isRun(c.operation, c.input)).map((c) => c.input as Cypher);
    const t = rigOf((domain, limit) => {
      if (domain === HOME_DOMAIN.domain) return [];
      if (domain === NEURA.domain) return [[nodeOf(NEURA, "Standup")]];
      // What is under the folder comes after the rows that are asked of a whole drive.
      const costs = nodeCell("Winter costs");
      const others = (length: number) => Array.from({ length }, () => [costs]);
      return [...others(300), [nodeCell("Harbor review")], ...others(900)].slice(0, limit);
    }, true);
    await opened({ ...TG, node: RIVER_IDS.sessions });
    await ran();
    expect(
      within(stone() as HTMLElement).getByText(
        "The first 200 rows of tgdrive. Add LIMIT or narrow it.",
      ),
    ).toBeInTheDocument();
    expect(document.querySelector('[data-row="f-harbor-review"]')).toBeNull();
    // The stone it came from is one folder of two drives.
    fireEvent.contextMenu(row("tf-standup"), { clientX: 20, clientY: 20 });
    fireEvent.click(await screen.findByRole("menuitem", { name: "Only under this folder" }));
    const found = within(stone() as HTMLElement);
    await waitFor(() => expect(found.getByText("2 rows")).toBeInTheDocument());
    expect(found.getByRole("button", { name: "Only under Session records" })).toBeInTheDocument();
    expect(rows().map((one) => one.querySelector<HTMLElement>("[data-row]")?.dataset.row)).toEqual([
      "f-harbor-review",
      "tf-standup",
    ]);
    expect(found.getByText("Among the first 1,000 rows.")).toBeInTheDocument();
    expect(
      queries()
        .slice(-2)
        .map((one) => [one.target.domain, one.limit]),
    ).toEqual([
      ["tgdrive", 1000],
      ["neuradrive", 1000],
    ]);
  });

  it("asks everywhere when the folder it was under is gone", async () => {
    rigOf(inTg(() => [[nodeCell("Harbor review")], [nodeCell("Winter costs")]]));
    localStorage.setItem(
      RECENT_KEY,
      JSON.stringify([
        {
          question: {
            ...NO_QUESTION,
            how: "cypher",
            text: "MATCH (n) RETURN n",
            under: { id: "n-gone", title: "Gone", drives: [driveKey(TG)] },
          },
          found: 1,
        },
      ]),
    );
    await opened();
    fireEvent.click(bar());
    fireEvent.click(
      within(screen.getByRole("region", { name: "Recent" })).getByRole("button", {
        name: /^MATCH/,
      }),
    );
    await waitFor(() => expect(stone()).not.toBeNull());
    await waitFor(() => expect(rows()).toHaveLength(2));
    expect(screen.queryByRole("button", { name: "Only under Gone" })).toBeNull();
    const said = "The folder “Gone” is gone, so everywhere was searched instead.";
    expect(within(stone() as HTMLElement).getByText(said)).toBeInTheDocument();
  });

  it("keeps the cursor in a query that was changed while it ran", async () => {
    const waiting: (() => void)[] = [];
    const answer = rigOf(inTg(() => [[nodeCell("Harbor review")]]));
    const call = answer.call.bind(answer);
    answer.call = async (operation, input) => {
      if (isRun(operation, input)) await new Promise<void>((then) => waiting.push(then));
      return call(operation, input);
    };
    await opened();
    fireEvent.click(bar());
    fireEvent.click(screen.getByRole("tab", { name: "Cypher" }));
    const query = await editor();
    write(query, "MATCH (n) RETURN n");
    run(query);
    await waitFor(() => expect(waiting).toHaveLength(3));
    write(query, "MATCH (n) RETURN n LIMIT 5");
    await act(async () => {
      for (const then of waiting) then();
    });
    await waitFor(() => expect(stone()).not.toBeNull());
    expect(search()).toHaveAttribute("data-state", "open");
    expect(query).toHaveFocus();
    expect(said(query)).toBe("MATCH (n) RETURN n LIMIT 5");
  });

  it("leaves the cursor with words asked for instead of a query that still runs", async () => {
    const waiting: (() => void)[] = [];
    const t = rig();
    const call = t.call.bind(t);
    t.call = async (operation, input) => {
      if (isRun(operation, input)) await new Promise<void>((then) => waiting.push(then));
      return call(operation, input);
    };
    await opened();
    fireEvent.click(bar());
    fireEvent.change(bar(), { target: { value: "match harbor" } });
    run(await editor());
    await waitFor(() => expect(waiting).toHaveLength(3));
    fireEvent.click(screen.getByRole("button", { name: "Search for these words instead" }));
    expect(bar()).toHaveFocus();
    await waitFor(() => expect(stone()).not.toBeNull());
    await act(async () => {});
    expect(bar()).toHaveFocus();
    expect(search()).toHaveAttribute("data-state", "open");
  });

  it("is a table when a column holds nothing", async () => {
    rigOf(inTg(() => [[nodeCell("Harbor review"), cell({})]]));
    await opened();
    await ran();
    expect(within(stone() as HTMLElement).getByRole("table")).toBeInTheDocument();
    expect(screen.queryByRole("list", { name: "Search results" })).toBeNull();
  });

  it("folds the bar for a query picked under Recent as for one that is run", async () => {
    rigOf(inTg(() => [[nodeCell("Harbor review")]]));
    await opened();
    await ran();
    // The answer's row takes the focus once it is drawn; Escape before that goes to the panel.
    await waitFor(() => expect(row("f-harbor-review")).toHaveFocus());
    fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
    fireEvent.click(bar());
    fireEvent.click(
      within(screen.getByRole("region", { name: "Recent" })).getByRole("button", {
        name: /^MATCH \(n\)/,
      }),
    );
    await waitFor(() => expect(stone()).not.toBeNull());
    await waitFor(() => expect(search()).toHaveAttribute("data-state", "answer"));
    expect(plane()).not.toHaveAttribute("data-sunk");
    expect(row("f-harbor-review")).toHaveFocus();
  });

  it("asks for words again when an empty query is left", async () => {
    rig();
    await opened();
    fireEvent.click(bar());
    fireEvent.click(screen.getByRole("tab", { name: "Cypher" }));
    fireEvent.keyDown(await editor(), { key: "Escape", keyCode: 27 });
    expect(search()).toHaveAttribute("data-state", "folded");
    expect(bar()).toHaveAttribute("placeholder", "Search every drive");
  });
});

describe("the river while an answer stands", () => {
  it("keeps the map's own selection, its crumb and its links", async () => {
    rig();
    await opened(NOTES);
    fireEvent.click(row("f-notes-0"));
    expect(crumbs()).toEqual(["All drives", "Notes", "Reading list"]);
    await answered();
    expect(crumbs()).toEqual(["All drives", "Notes", "Reading list"]);
    fireEvent.click(row("f-harbor-review"));
    expect(crumbs()).toEqual(["All drives", "Notes", "Reading list"]);
    // A press on the water lets go of the result, and of nothing on the map.
    fireEvent.click(map());
    expect(row("f-harbor-review")).not.toHaveAttribute("aria-current");
    fireEvent.click(screen.getByRole("button", { name: "Clear search" }));
    expect(row("f-notes-0")).toHaveAttribute("aria-current", "true");
  });

  it("opens where something was found in a window, and inspects the stone it came from", async () => {
    rig();
    await opened(NOTES);
    await answered();
    fireEvent.contextMenu(stoneButton("n-search-boat") as HTMLElement, { clientX: 9, clientY: 9 });
    fireEvent.click(await screen.findByRole("menuitem", { name: /^Open in new window/ }));
    expect(openWindow).toHaveBeenLastCalledWith(expect.stringContaining("n-search-boat"), "Boat");
    fireEvent.click(row("f-harbor-review"));
    fireEvent.contextMenu(stoneButton(RIVER_IDS.notes) as HTMLElement, { clientX: 9, clientY: 9 });
    fireEvent.click(await screen.findByRole("menuitem", { name: "Inspect Notes" }));
    const panel = await screen.findByRole("complementary", { name: "Inspector" });
    expect(await within(panel).findByRole("heading", { name: "Notes" })).toBeInTheDocument();
  });

  it("asks a drive it names though that is taken off the map, and says so", async () => {
    const t = rig();
    await opened();
    await ask("harbor");
    fireEvent.click(chip("tgdrive"));
    fireEvent.click(chip("makidrive"));
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Only in neuradrive" })).toBeInTheDocument(),
    );
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "neuradrive" }));
    const before = searches(t).length;
    await waitFor(() => expect(searches(t).length).toBeGreaterThan(before));
    await act(async () => {});
    expect(
      new Set(
        searches(t)
          .slice(before - 1)
          .map((one) => one.target.domain),
      ),
    ).toEqual(new Set(["neuradrive"]));
    expect(screen.getByRole("button", { name: "Only in neuradrive" })).toBeInTheDocument();
    expect(rows().length).toBeGreaterThan(1);
    // What it finds there is said to be there, can be inspected, and is reached by its drive coming
    // back on the map.
    expect(rows()[0]).toHaveTextContent(", in neuradrive");
    row("tf-search-offer").focus();
    fireEvent.keyDown(row("tf-search-offer"), { key: "i" });
    const panel = await screen.findByRole("complementary", { name: "Inspector" });
    expect(await within(panel).findByText("Selected file")).toBeInTheDocument();
    fireEvent.contextMenu(row("tf-search-offer"), { clientX: 20, clientY: 20 });
    fireEvent.click(await screen.findByRole("menuitem", { name: "Show on the map" }));
    await waitFor(() => expect(stone()).toBeNull());
    await waitFor(() => expect(row("tf-search-offer")).toHaveFocus());
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    expect(screen.getByRole("menuitemcheckbox", { name: "neuradrive" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
  });

  it("opens no selection of the map's by a key: Ctrl Enter is the answer's", async () => {
    rig();
    await opened(NOTES);
    fireEvent.click(row("f-notes-0"));
    await answered();
    // On the answer itself, on no result of it.
    const face = document.querySelector<HTMLElement>("[data-search-answer]") as HTMLElement;
    face.focus();
    fireEvent.keyDown(face, { key: "Enter", ctrlKey: true });
    expect(openWindow).not.toHaveBeenCalled();
    fireEvent.click(row("f-harbor-review"));
    fireEvent.keyDown(face, { key: "Enter", ctrlKey: true });
    expect(openWindow).toHaveBeenLastCalledWith(
      expect.stringContaining("f-harbor-review"),
      "Harbor review",
      "file",
    );
    const back = stoneButton(RIVER_IDS.notes) as HTMLElement;
    back.focus();
    fireEvent.keyDown(back, { key: "Enter", ctrlKey: true });
    expect(openWindow).toHaveBeenLastCalledWith(expect.stringContaining(RIVER_IDS.notes), "Notes");
    expect(openWindow).toHaveBeenCalledTimes(2);
    // Nor does the map's menu offer what cannot be seen.
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    expect(screen.queryByRole("menuitem", { name: /^Open Reading list/ })).toBeNull();
  });
});

describe("what others call (JS/AD-7)", () => {
  const tick = { seq: 0, event: null, recent: [] };
  const HIDDEN: readonly string[] = [];
  const ASK = {
    text: "harbor",
    mode: "best" as const,
    drives: null,
    hidden: [],
    kind: null,
    priorities: [],
    tags: [],
    properties: [],
    limit: 100,
  };
  const open = () => {
    const transport = rig();
    const atlas = new Atlas(createCoreClient(transport), RIVER_DRIVES);
    return { transport, hook: renderHook(() => useSearch(atlas, HIDDEN, tick)) };
  };

  it("stands a kept question up as if it had just been typed, and ends it", async () => {
    const { transport, hook } = open();
    const kept = JSON.parse(
      JSON.stringify({
        ...NO_QUESTION,
        text: "harbor",
        how: "words",
        drives: [driveKey(TG)],
        under: { id: "n-search-boat", title: "Boat" },
      } satisfies SearchQuestion),
    ) as SearchQuestion;
    act(() => hook.result.current.ask(kept));
    expect(hook.result.current.question).toEqual(kept);
    await waitFor(() => expect(hook.result.current.answer).not.toBeNull());
    // The id was given by another session's atlas: the drive that has it is found.
    expect(searches(transport)).toEqual([
      expect.objectContaining({
        target: { server: TG.server, domain: TG.domain },
        collection: "n-search-boat",
        mode: "words",
      }),
    ]);
    expect(hook.result.current.unfolded).toBe(false);
    act(() => hook.result.current.end());
    expect(hook.result.current.question).toEqual(NO_QUESTION);
    expect(hook.result.current.answer).toBeNull();
    expect(JSON.parse(localStorage.getItem(RECENT_KEY) ?? "[]")).toEqual([
      { question: kept, found: hook.result.current.recent[0].found },
    ]);
  });

  it("says what the stone answers apart from what is in the bar", async () => {
    const { hook } = open();
    expect(hook.result.current.answered).toBeNull();
    act(() => hook.result.current.change({ text: "harbor" }));
    expect(hook.result.current.answered).toBeNull();
    await waitFor(() => expect(hook.result.current.answered?.text).toBe("harbor"));
    const { answered } = hook.result.current;
    act(() => hook.result.current.change({ text: "harbor li" }));
    expect(hook.result.current.question.text).toBe("harbor li");
    expect(hook.result.current.answered).toBe(answered);
    await waitFor(() => expect(hook.result.current.answered?.text).toBe("harbor li"));
    act(() => hook.result.current.end());
    expect(hook.result.current.answered).toBeNull();
  });

  it("folds the bar for what is asked from outside it", async () => {
    const { hook } = open();
    act(() => hook.result.current.unfold());
    act(() => hook.result.current.change({ text: "har" }));
    act(() => hook.result.current.ask({ ...NO_QUESTION, text: "berth" }));
    expect(hook.result.current.unfolded).toBe(false);
    await waitFor(() => expect(hook.result.current.answered?.text).toBe("berth"));
  });

  it("keeps with a folder the drives it is in", async () => {
    const { hook } = open();
    const { transport } = open();
    const atlas = new Atlas(createCoreClient(transport), RIVER_DRIVES);
    const both = `${atlas.idOf(TG, RIVER_IDS.sessions)}+${atlas.idOf(NEURA, "t-sessions")}`;
    const own = renderHook(() => useSearch(atlas, HIDDEN, tick));
    const under = { id: both, title: "Session records" };
    act(() => own.result.current.ask({ ...NO_QUESTION, text: "harbor", under }));
    await waitFor(() => expect(own.result.current.answered).not.toBeNull());
    expect(own.result.current.answered?.under).toEqual({
      ...under,
      drives: [driveKey(TG), driveKey(NEURA)],
    });
    // Another session's atlas asks each of the two of its own drive.
    act(() => hook.result.current.ask(own.result.current.answered as SearchQuestion));
    await waitFor(() => expect(hook.result.current.answered).not.toBeNull());
    expect(hook.result.current.answered?.under?.id).toBe(both);
  });

  it("says nothing of the half of a shared folder that is gone", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const transport = rig({
      answer: (operation, input) => {
        const { collection } = input as GraphSearchInput;
        if (operation !== "graph.search" || collection !== "t-sessions") return undefined;
        throw {
          code: "NOT_FOUND",
          reason: "unknown_domain",
          message: "unknown_domain",
          retryable: false,
        };
      },
    });
    const atlas = new Atlas(createCoreClient(transport), RIVER_DRIVES);
    const both = `${atlas.idOf(TG, RIVER_IDS.sessions)}+${atlas.idOf(NEURA, "t-sessions")}`;
    const found = await atlas.searchAll({ ...ASK, under: { id: both } });
    expect(found.count).toBeGreaterThan(0);
    expect([found.failed, found.away, found.underGone]).toEqual([[], [], false]);
    expect(found.drives).toEqual(["tgdrive"]);
  });

  it("keeps a drive that failed out of the later pages, and named, until all is read again", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    let broken = true;
    const transport = rig({
      answer: (operation, input) => {
        const { target } = input as GraphSearchInput;
        if (!broken || operation !== "graph.search" || target.domain !== NEURA.domain) return;
        throw { code: "UNAVAILABLE", reason: "storage", message: "no", retryable: true };
      },
    });
    const atlas = new Atlas(createCoreClient(transport), RIVER_DRIVES);
    const ask = { ...ASK, limit: 10, under: null };
    const first = await atlas.searchAll(ask);
    expect(first.failed).toEqual(["neuradrive"]);
    broken = false;
    const second = await atlas.searchAll({ ...ask, after: first.next });
    expect(second.failed).toEqual(["neuradrive"]);
    const scores = [...first.hits, ...second.hits].map((hit) => hit.score);
    expect(scores).toEqual([...scores].sort((a, b) => b - a));
    expect([...first.hits, ...second.hits].some((hit) => hit.drive === NEURA)).toBe(false);
    const again = await atlas.searchAll({ ...ask, limit: 100 });
    expect(again.failed).toEqual([]);
    expect(again.hits.some((hit) => hit.drive.domain === "neuradrive")).toBe(true);
  });

  it("calls no folder gone when its whole drive went since it was read", async () => {
    let removed = false;
    const transport = rig({
      answer: (_, input) => {
        const { target } = (input ?? {}) as Partial<GraphSearchInput>;
        if (!removed || target?.domain !== NEURA.domain) return undefined;
        throw {
          code: "NOT_FOUND",
          reason: "unknown_domain",
          message: "unknown_domain",
          retryable: false,
        };
      },
    });
    const atlas = new Atlas(createCoreClient(transport), RIVER_DRIVES);
    await atlas.searchAll({ ...ASK, under: null });
    removed = true;
    const under = { id: atlas.idOf(NEURA, "t-sessions") };
    const words = await atlas.searchAll({ ...ASK, under });
    expect([words.underGone, words.away, words.count]).toEqual([false, ["neuradrive"], 0]);
    const where = { drives: null, hidden: [], under, limit: 200, limitUnder: 1000 };
    const rows = await atlas.cypherAll({ query: "MATCH (n) RETURN n", ...where });
    expect([rows.underGone, rows.away, rows.parts]).toEqual([false, ["neuradrive"], []]);
  });

  it("names on every page a drive that could not say where its half of a folder is", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    let broken = true;
    const transport = rig({
      answer: (operation, input) => {
        const { target } = input as GraphSearchInput;
        if (!broken || operation !== "graph.view_node" || target.domain !== TG.domain) return;
        throw { code: "UNAVAILABLE", reason: "storage", message: "no", retryable: true };
      },
    });
    for (const at of [1, 2, 3]) growRiver.file("t-sessions", `tf-berth-${at}`, `Berth ${at}`);
    const atlas = new Atlas(createCoreClient(transport), RIVER_DRIVES);
    // A folder below the top, of which this session has read nothing.
    const under = {
      id: `${RIVER_IDS.y2026}+t-sessions`,
      drives: [driveKey(TG), driveKey(NEURA)],
    };
    const ask = { ...ASK, text: "berth", limit: 1, under };
    const first = await atlas.searchAll(ask);
    broken = false;
    expect(first.next).not.toBeNull();
    const second = await atlas.searchAll({ ...ask, after: first.next });
    expect([first.failed, second.failed]).toEqual([["tgdrive"], ["tgdrive"]]);
    expect(second.hits).toHaveLength(1);
    expect((await atlas.searchAll(ask)).failed).toEqual([]);
  });

  it("asks a drive that is named though it is off the map, and one no longer listed not at all", async () => {
    const transport = rig();
    const atlas = new Atlas(createCoreClient(transport), RIVER_DRIVES);
    const found = await atlas.searchAll({
      ...ASK,
      hidden: [driveKey(NEURA)],
      drives: [driveKey(NEURA), "https://hq.example workdrive"],
      under: null,
    });
    expect(searches(transport).map((one) => one.target.domain)).toEqual(["neuradrive"]);
    expect(found.drives).toEqual(["neuradrive"]);
    expect(found.away).toEqual(["workdrive"]);
  });

  it("drops from Recent what is no question, and keeps what is", async () => {
    const whole = { question: { ...NO_QUESTION, text: "harbor" }, found: 3 };
    // Kept before the question had all its fields.
    const older = { question: { text: "berth", how: "words" }, found: 2 };
    const wrong = [
      { how: "loud" },
      { sentence: 4 },
      { drives: "tgdrive" },
      { drives: [null] },
      { under: "n-notes" },
      { under: { id: "n-notes" } },
      { under: { id: "n-notes", title: "Notes", drives: 1 } },
      { kind: "Folder" },
      { priorities: "high" },
      { priorities: ["urgent"] },
      { tags: null },
      { tags: [{}] },
      { properties: [1] },
      { text: "  " },
    ].map((part) => ({ question: { ...whole.question, ...part }, found: 1 }));
    localStorage.setItem(
      RECENT_KEY,
      JSON.stringify([
        ...wrong,
        { ...whole, found: "3" },
        { ...whole, found: -1 },
        null,
        "harbor",
        { found: 1 },
        whole,
        older,
      ]),
    );
    rig();
    await opened();
    fireEvent.click(bar());
    const recent = within(screen.getByRole("region", { name: "Recent" }));
    expect(recent.getAllByRole("button").map((one) => one.textContent)).toEqual([
      "harbor3 found",
      "berth2 found",
    ]);
    fireEvent.click(recent.getByRole("button", { name: /^berth/ }));
    await waitFor(() => expect(stone()).not.toBeNull());
  });

  it("offers names of folders alone, or of files alone, where a query wants one", async () => {
    const transport = rig();
    const atlas = new Atlas(createCoreClient(transport), RIVER_DRIVES);
    const { titles } = renderHook(() => useCypherHelp(atlas, HIDDEN, false)).result.current;
    const kinds = async (text: string, collection?: boolean) =>
      new Set((await titles(text, collection)).map((one) => one.collection));
    expect(await titles("harbor", true)).toEqual([
      { title: "Harbor", where: "Notes", collection: true },
    ]);
    expect(await kinds("harbor", false)).toEqual(new Set([false]));
    expect(await kinds("harbor")).toEqual(new Set([true, false]));
    // Before a letter is typed: what changed last.
    expect(await kinds("", true)).toEqual(new Set([true]));
    expect(await titles("", false)).toHaveLength(10);
  });

  it("asks everywhere when the collection it was under is gone, and says so", async () => {
    const { transport, hook } = open();
    act(() =>
      hook.result.current.ask({
        ...NO_QUESTION,
        text: "harbor",
        under: { id: "n-gone", title: "Gone" },
      }),
    );
    await waitFor(() => expect(hook.result.current.answer).not.toBeNull());
    await waitFor(() => expect(hook.result.current.question.under).toBeNull());
    expect(searches(transport).every((one) => one.collection === undefined)).toBe(true);
    expect(new Set(searches(transport).map((one) => one.target.domain)).size).toBe(3);
    // The answer keeps the folder's name, until something else is asked.
    const { answer } = hook.result.current;
    expect(answer?.question.under).toBeNull();
    expect(answer?.gone).toEqual({ id: "n-gone", title: "Gone" });
    act(() => hook.result.current.ask({ ...NO_QUESTION, text: "berth" }));
    await waitFor(() => expect(hook.result.current.answer?.question.text).toBe("berth"));
    expect(hook.result.current.answer?.gone).toBeNull();
  });

  it("asks everywhere when that collection goes while keeper runs, and only then", async () => {
    const transport = rig({
      answer: (operation, input) => {
        const { collection } = input as GraphSearchInput;
        if (operation !== "graph.search" || collection !== RIVER_IDS.work) return undefined;
        throw {
          code: "NOT_FOUND",
          reason: "unknown_domain",
          message: "unknown_domain",
          retryable: false,
        };
      },
    });
    const atlas = new Atlas(createCoreClient(transport), RIVER_DRIVES);
    atlas.idOf(RIVER_DRIVES[0], RIVER_IDS.work);
    const gone = await atlas.searchAll({ ...ASK, under: { id: RIVER_IDS.work } });
    expect(gone.underGone).toBe(true);
    expect(gone.count).toBeGreaterThan(10);
    // A drive that cannot say whether it has one is no answer that it has not.
    const broken = rig({
      answer: (operation) => {
        if (operation !== "graph.view_node") return undefined;
        throw { code: "UNAVAILABLE", reason: "storage", message: "Try later.", retryable: true };
      },
    });
    const other = new Atlas(createCoreClient(broken), RIVER_DRIVES);
    await expect(other.searchAll({ ...ASK, under: { id: "n-search-boat" } })).rejects.toMatchObject(
      {
        message: "Try later.",
      },
    );
  });

  it("reads words as a query once, and gives back the query written before", async () => {
    const { hook } = open();
    act(() => hook.result.current.setHow("cypher"));
    act(() => hook.result.current.change({ text: "MATCH (a) RETURN a" }));
    act(() => hook.result.current.setHow("best"));
    act(() => hook.result.current.change({ text: "with love" }));
    expect(hook.result.current.question).toMatchObject({ how: "cypher", text: "WITH love" });
    act(() => hook.result.current.asWords());
    expect(hook.result.current.question).toMatchObject({ how: "best", text: "with love" });
    act(() => hook.result.current.change({ text: "with love, again" }));
    expect(hook.result.current.question.how).toBe("best");
    act(() => hook.result.current.setHow("cypher"));
    expect(hook.result.current.question.text).toBe("MATCH (a) RETURN a");
  });

  it("adds to what another window kept under Recent", async () => {
    const { hook } = open();
    act(() => hook.result.current.ask({ ...NO_QUESTION, text: "harbor" }));
    await waitFor(() => expect(hook.result.current.waiting).toBe(false));
    const other = { question: { ...NO_QUESTION, text: "elsewhere" }, found: 3 };
    localStorage.setItem(RECENT_KEY, JSON.stringify([other]));
    act(() => hook.result.current.end());
    const kept = JSON.parse(localStorage.getItem(RECENT_KEY) ?? "[]") as (typeof other)[];
    expect(kept.map((one) => one.question.text)).toEqual(["harbor", "elsewhere"]);
  });

  it("keeps eight, the last first, once each, and none that found nothing", async () => {
    const { hook } = open();
    for (const text of [
      "harbor",
      "berth",
      "zzz",
      "fog",
      "crane",
      "dues",
      "pier",
      "boat",
      "fee",
      "jetty",
      "berth",
    ]) {
      act(() => hook.result.current.ask({ ...NO_QUESTION, text }));
      await waitFor(() => expect(hook.result.current.waiting).toBe(false));
    }
    act(() => hook.result.current.end());
    expect(hook.result.current.recent.map((one) => one.question.text)).toEqual([
      "berth",
      "jetty",
      "fee",
      "boat",
      "pier",
      "dues",
      "crane",
      "fog",
    ]);
  });
});

describe("axe (OKR-7)", () => {
  it("finds nothing serious with the bar unfolded, with an answer, and with both", async () => {
    rig();
    await opened(NOTES);
    fireEvent.click(bar());
    expect(await axeSerious(document.body)).toEqual([]);
    await ask();
    expect(await axeSerious(document.body)).toEqual([]);
    fireEvent.keyDown(bar(), { key: "Escape" });
    expect(await axeSerious(document.body)).toEqual([]);
    fireEvent.click(bar());
    fireEvent.click(screen.getByRole("tab", { name: "Cypher" }));
    await screen.findByRole("textbox", { name: "Cypher query" });
    expect(await axeSerious(document.body)).toEqual([]);
    // The whole page is looked through several times: a loaded machine needs longer than for one wait.
  }, 30_000);
});
