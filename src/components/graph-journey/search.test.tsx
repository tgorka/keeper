/**
 * The search bar and the stone that answers it (epic-journey-search, story 4), through the real
 * `createCoreClient` over the fixture's three drives: a search of its own beside the stone's filter
 * (E05-REQ-01, E05-REQ-03), its own filters (E05-REQ-02), its states and where focus goes
 * (E05-REQ-15), the search stone and its sentences (E05-REQ-16), rows (E05-REQ-06, E05-REQ-07) and
 * what can be done with one (E05-REQ-17).
 */
import {
  act,
  fireEvent,
  render,
  renderHook,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import axe from "axe-core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import type {
  Cypher,
  GraphCypherCellVm,
  GraphCypherOutput,
  GraphPlacedNodeVm,
  GraphSearchInput,
} from "@/lib/core/gen/operations";
import {
  HOME_DOMAIN,
  HOME_IDS,
  RIVER_DOMAIN,
  RIVER_DRIVES,
  RIVER_IDS,
  TEAM_DOMAIN,
} from "../../../dev/river-fixture";
import { growSearch, searchNodes } from "../../../dev/river-search-fixture";
import {
  type RiverTransport,
  type RiverTransportOptions,
  riverTransport,
} from "../../../dev/river-transport";
import { Atlas, driveKey } from "./atlas";
import { RECENT_KEY } from "./recent-searches";
import RiverView from "./river-view";
import { NO_QUESTION, type SearchQuestion } from "./search-question";
import type { JourneyShell } from "./shell-port";
import { useSearch } from "./use-search";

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
const shell: JourneyShell = { openWindow, openLink, LeafViewer: () => null };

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

/** Ask, then go down into the answer: the bar folds. */
async function answered(text = ASKED) {
  await ask(text);
  bar().focus();
  fireEvent.keyDown(bar(), { key: "ArrowDown" });
  await waitFor(() => expect(search()).toHaveAttribute("data-state", "answer"));
}

const chip = (name: string | RegExp) =>
  within(screen.getByRole("group", { name: "Where to search" })).getByRole("button", { name });

async function axeSerious(root: Element) {
  const found = await axe.run(root, {
    resultTypes: ["violations"],
    rules: { "color-contrast": { enabled: false } },
  });
  return found.violations
    .filter((one) => one.impact === "serious" || one.impact === "critical")
    .map((one) => `${one.id}: ${one.nodes.map((node) => node.html.slice(0, 120)).join(" | ")}`);
}

beforeEach(() => {
  vi.stubGlobal("localStorage", memory());
  openWindow.mockReset().mockResolvedValue("opened");
  openLink.mockReset().mockResolvedValue(true);
});

afterEach(() => {
  resetCoreClientForTest();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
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

    const tag = screen.getByRole("textbox", { name: "Only with a tag" });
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
    expect(chip("makidrive")).toBeDisabled();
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
    expect(
      within(screen.getByRole("region", { name: "Ask the graph" }))
        .getAllByRole("button")
        .map((one) => one.textContent),
    ).toEqual([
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
      /so we agreed to keep the berth.*Session records.*matched by words/,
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
    expect(contract).toHaveAccessibleDescription(/in neuradrive/);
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

  it("says when this device has no meaning model, unless words are what was asked", async () => {
    rig({ search: "words" });
    await opened();
    await ask();
    const sentence = "Searching by words only: this device has no meaning model.";
    expect(within(stone() as HTMLElement).getByText(sentence)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("tab", { name: "Exact words" }));
    await waitFor(() => expect(screen.queryByText(sentence)).toBeNull());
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
    await waitFor(() => expect(stone()).not.toBeNull());
    expect(bar()).toHaveValue("harbor");
    expect(bar()).toHaveFocus();
    bar().focus();
    fireEvent.keyDown(bar(), { key: "ArrowDown" });
    row("n-search-harbor").focus();
    // The stone it stands on already: there is nowhere to go, and the search ends.
    fireEvent.keyDown(row("n-search-harbor"), { key: "Enter" });
    await waitFor(() => expect(stone()).toBeNull());
    expect(stoneButton("n-search-harbor")).toHaveFocus();
  });

  it("selects a file on a click, opens it on a double click, on Enter and by its arrow", async () => {
    rig();
    await opened();
    await answered();
    fireEvent.click(row("f-harbor-review"));
    expect(row("f-harbor-review")).toHaveAttribute("aria-current", "true");
    expect(openWindow).not.toHaveBeenCalled();
    const expected = [expect.stringContaining("f-harbor-review"), "Harbor review", "file"];
    fireEvent.doubleClick(row("f-harbor-review"));
    expect(openWindow).toHaveBeenLastCalledWith(...expected);
    row("f-harbor-review").focus();
    fireEvent.keyDown(row("f-harbor-review"), { key: "Enter" });
    fireEvent.click(screen.getByRole("button", { name: "Open Harbor review in window" }));
    expect(openWindow).toHaveBeenCalledTimes(3);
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
    openLink.mockResolvedValue(false);
    fireEvent.click(screen.getByRole("button", { name: "Open marina-contract.md" }));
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
    expect(await within(panel()).findByText("Harbor review")).toBeInTheDocument();
    expect(within(panel()).getByText("Selected file")).toBeInTheDocument();
    expect(row("f-harbor-review")).toHaveFocus();
    row(contract).focus();
    fireEvent.keyDown(row(contract), { key: "i" });
    expect(within(panel()).getByText("marina-contract.md")).toBeInTheDocument();
    expect(within(panel()).getByText("Not on the map")).toBeInTheDocument();
    fireEvent.click(within(panel()).getByRole("button", { name: "Open" }));
    expect(openLink).toHaveBeenCalledTimes(1);
    // The next I closes it; Escape would too, and the answer stands.
    fireEvent.keyDown(row(contract), { key: "i" });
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
    open = await menu("f-harbor-review");
    expect(items(open)).toEqual([
      "Open",
      "Show on the map",
      "Inspect",
      "Only under this folder",
      "Copy link",
      "Copy title",
    ]);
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

describe("focus is moved only when what had it is gone", () => {
  it("goes to the field when a chip takes itself off", async () => {
    rig();
    await opened();
    await ask("harbor");
    const tag = screen.getByRole("textbox", { name: "Only with a tag" });
    fireEvent.change(tag, { target: { value: "work" } });
    fireEvent.keyDown(tag, { key: "Enter" });
    chip(/^#work/).focus();
    fireEvent.click(chip(/^#work/));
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
    t.calls.filter((c) => c.operation === "graph.cypher").map((c) => c.input as Cypher);
  const field = () => screen.findByRole("textbox", { name: "Cypher query" });
  const run = (el: HTMLElement) => fireEvent.keyDown(el, { key: "Enter", ctrlKey: true });

  it("opens the query's field from its tab, and keeps each way's own text", async () => {
    rig();
    await opened();
    await ask("harbor");
    fireEvent.click(screen.getByRole("tab", { name: "Cypher" }));
    const query = await field();
    expect(query).toHaveFocus();
    expect(query).toHaveValue("");
    // The words' answer went with them, and the stones wait for the query.
    expect(stone()).toBeNull();
    expect(plane()).toHaveAttribute("data-sunk");
    fireEvent.change(query, { target: { value: "MATCH (n) RETURN n" } });
    fireEvent.click(screen.getByRole("tab", { name: "Exact words" }));
    expect(bar()).toHaveValue("harbor");
    expect(bar()).toHaveFocus();
    await waitFor(() => expect(stone()).not.toBeNull());
    fireEvent.click(screen.getByRole("tab", { name: "Cypher" }));
    expect(await field()).toHaveValue("MATCH (n) RETURN n");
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
    const query = await field();
    expect(query).toHaveValue("with love");
    expect(query).toHaveFocus();
    expect(screen.getByRole("tab", { name: "Cypher" })).toHaveAttribute("aria-selected", "true");
    fireEvent.click(screen.getByRole("button", { name: "Search for these words instead" }));
    expect(bar()).toHaveValue("with love");
    expect(bar()).toHaveFocus();
    fireEvent.change(bar(), { target: { value: "with love from the harbor" } });
    await waitFor(() => expect(searches(t).slice(-1)[0]?.text).toBe("with love from the harbor"));
    expect(screen.queryByRole("textbox", { name: "Cypher query" })).toBeNull();
  });

  it("lists an answer of nodes alone, folds the bar and focuses it", async () => {
    const t = rig({
      answer: (operation, input) => {
        if (operation !== "graph.cypher") return undefined;
        const { target } = input as Cypher;
        return target.domain === TG.domain
          ? answer(TG.domain, {
              columns: ["file", "folder"],
              rows: [
                [node("Harbor review"), node("Session records")],
                [node("Dawn survey"), node("Session records")],
              ],
            })
          : answer(target.domain, {});
      },
    });
    await opened();
    fireEvent.click(bar());
    fireEvent.click(screen.getByRole("tab", { name: "Cypher" }));
    const query = await field();
    fireEvent.change(query, { target: { value: "MATCH (file)<--(folder)\nRETURN file, folder" } });
    expect(queries(t)).toHaveLength(0);
    run(query);
    await waitFor(() => expect(stone()).not.toBeNull());
    expect(queries(t).map((one) => one.target.domain)).toEqual(RIVER_DRIVES.map((d) => d.domain));
    expect(search()).toHaveAttribute("data-state", "answer");
    expect(row("f-harbor-review")).toHaveFocus();
    const found = within(stone() as HTMLElement);
    expect(found.getByText("Answer")).toBeInTheDocument();
    expect(found.getByText("2 rows")).toBeInTheDocument();
    expect(found.getByRole("heading", { name: "MATCH (file)<--(folder)" })).toBeInTheDocument();
    expect(rows()).toHaveLength(3);
    expect(found.queryByRole("table")).toBeNull();
    expect(found.queryByRole("combobox")).toBeNull();
    // The pill holds the query, and gives it back when it is pressed.
    fireEvent.click(screen.getByRole("button", { name: /^Change the query: MATCH/ }));
    expect(await field()).toHaveValue("MATCH (file)<--(folder)\nRETURN file, folder");
  });

  it("stands any other answer as a plain table, drive by drive", async () => {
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
    fireEvent.click(
      within(screen.getByRole("region", { name: "Ask the graph" })).getByRole("button", {
        name: "Folders holding the most files",
      }),
    );
    const query = await field();
    expect((query as HTMLTextAreaElement).value).toMatch(/^MATCH \(folder:Collection\)/);
    expect(query).toHaveFocus();
    run(query);
    await waitFor(() => expect(screen.getAllByRole("table")).toHaveLength(2));
    const found = within(stone() as HTMLElement);
    expect(
      found.getByRole("heading", { name: "Folders holding the most files" }),
    ).toBeInTheDocument();
    expect(found.getByRole("table", { name: /tgdrive/ })).toHaveTextContent("In tgdrive41");
    expect(found.getAllByRole("columnheader").map((one) => one.textContent)).toEqual([
      "name",
      "files",
      "name",
      "files",
    ]);
    expect(found.getByText("The first 200 rows. Add LIMIT or narrow it.")).toBeInTheDocument();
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
            message: "There is no kind “Folders”.",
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
    const query = await field();
    fireEvent.change(query, { target: { value: "MATCH (n:Folders) RETURN n" } });
    run(query);
    expect(await screen.findByRole("alert")).toHaveTextContent("There is no kind “Folders”.");
    expect(stone()).toBeNull();
    expect(search()).toHaveAttribute("data-state", "open");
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
  const nodeCell = (title: string) => {
    const { hits } = searchNodes({ target: TG, text: title, mode: "words", limit: 100 });
    const placed = hits.find((one) => one.placed?.node.title === title)?.placed;
    if (placed == null) throw new Error(`no node ${title}`);
    return cell({ kind: "node", text: title, nodes: [placed] });
  };
  const rigOf = (rowsOf: () => GraphCypherCellVm[][]) =>
    rig({
      answer: (operation, input) => {
        if (operation !== "graph.cypher") return undefined;
        const { domain } = (input as Cypher).target;
        const rows = domain === TG.domain ? rowsOf() : [];
        return {
          ok: true,
          domain,
          revision: "0",
          columns: (rows[0] ?? []).map((_, at) => `c${at}`),
          rows,
          truncated: false,
          elapsed_ms: 1,
          problem: null,
        } satisfies GraphCypherOutput;
      },
    });
  /** Run a query from the bar and wait for the stone. */
  const ran = async (text = "MATCH (n) RETURN n") => {
    fireEvent.click(bar());
    fireEvent.click(screen.getByRole("tab", { name: "Cypher" }));
    const query = await screen.findByRole("textbox", { name: "Cypher query" });
    fireEvent.change(query, { target: { value: text } });
    fireEvent.keyDown(query, { key: "Enter", ctrlKey: true });
    await waitFor(() => expect(stone()).not.toBeNull());
  };

  it("counts its rows in the head and its nodes in the list, and goes back up to the pill", async () => {
    rigOf(() => [
      [nodeCell("Harbor review"), nodeCell("Session records")],
      [nodeCell("Winter costs"), nodeCell("Boat")],
      [nodeCell("Winter costs"), cell({})],
    ]);
    await opened();
    await ran();
    expect(within(stone() as HTMLElement).getByText("3 rows")).toBeInTheDocument();
    expect(rows()).toHaveLength(4);
    expect(rows()[3]).toHaveAttribute("aria-setsize", "4");
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowUp" });
    expect(screen.getByRole("button", { name: /^Change the query/ })).toHaveFocus();
  });

  it("narrows to a collection on the bank by its own rows", async () => {
    rigOf(() => [[nodeCell("Harbor review")], [nodeCell("Winter costs")], [nodeCell("Insurance")]]);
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

  it("is a table when a column holds nothing", async () => {
    rigOf(() => [[nodeCell("Harbor review"), cell({})]]);
    await opened();
    await ran();
    expect(within(stone() as HTMLElement).getByRole("table")).toBeInTheDocument();
    expect(screen.queryByRole("list", { name: "Search results" })).toBeNull();
  });

  it("folds the bar for a query picked under Recent as for one that is run", async () => {
    rigOf(() => [[nodeCell("Harbor review")]]);
    await opened();
    await ran();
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
    fireEvent.keyDown(await screen.findByRole("textbox", { name: "Cypher query" }), {
      key: "Escape",
    });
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

  it("names no drive that is off the map, and asks the others", async () => {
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
    await waitFor(() =>
      expect(screen.queryByRole("button", { name: "Only in neuradrive" })).toBeNull(),
    );
    await waitFor(() =>
      expect(
        searches(t)
          .slice(-2)
          .map((one) => one.target.domain),
      ).toEqual(["tgdrive", "makidrive"]),
    );
  });
});

describe("what others call (JS/AD-7)", () => {
  const tick = { seq: 0, event: null, recent: [] };
  const HIDDEN: readonly string[] = [];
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
    const ask = {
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
    const gone = await atlas.searchAll({ ...ask, under: RIVER_IDS.work });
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
    await expect(other.searchAll({ ...ask, under: "n-search-boat" })).rejects.toMatchObject({
      message: "Try later.",
    });
  });

  it("reads words as a query once, and gives back the query written before", async () => {
    const { hook } = open();
    act(() => hook.result.current.setHow("cypher"));
    act(() => hook.result.current.change({ text: "MATCH (a) RETURN a" }));
    act(() => hook.result.current.setHow("best"));
    act(() => hook.result.current.change({ text: "with love" }));
    expect(hook.result.current.question).toMatchObject({ how: "cypher", text: "with love" });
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
  });
});
