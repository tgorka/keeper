/**
 * A query's answer on the search stone (epic-journey-search, story 8), from the bar to the table,
 * through the real `createCoreClient` over the fixture's three drives: what a cell is, drive by
 * drive (E05-REQ-16), what can be done with a node in one (E05-REQ-17), the panel's twelve questions
 * end to end (E05-REQ-14), a name one drive has (E05-REQ-11), and Copy.
 */

import { EditorView } from "@codemirror/view";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import axe from "axe-core";
import { Anchor } from "lucide-react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import type {
  Cypher,
  GraphCypherCellVm,
  GraphCypherOutput,
  GraphPlacedNodeVm,
} from "@/lib/core/gen/operations";
import { HOME_DOMAIN, RIVER_DOMAIN, RIVER_DRIVES, TEAM_DOMAIN } from "../../../dev/river-fixture";
import { growSearch, searchNodes } from "../../../dev/river-search-fixture";
import { riverTransport } from "../../../dev/river-transport";
import { withRangeRects } from "../../test/layout";
import AnswerTable from "./answer-table";
import type { SearchHit } from "./atlas";
import { RIVER_MENU } from "./pressed";
import RiverView from "./river-view";
import type { JourneyShell } from "./shell-port";

const [TG, NEURA, HOME] = [RIVER_DOMAIN, TEAM_DOMAIN, HOME_DOMAIN].map(({ domain }) => domain);

const openWindow = vi.fn();
const writeText = vi.fn();
const shell: JourneyShell = {
  openWindow,
  LeafViewer: ({ onClose }) => (
    <button type="button" onClick={onClose}>
      Close
    </button>
  ),
};

// A menu comes with its press (`pressed.test.tsx`): here it is there at once.
beforeAll(() => RIVER_MENU.load());

let restore = () => {};
beforeEach(() => {
  restore = withRangeRects();
  const held = new Map<string, string>();
  vi.stubGlobal("localStorage", {
    getItem: (key: string) => held.get(key) ?? null,
    setItem: (key: string, value: string) => void held.set(key, value),
  });
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
  openWindow.mockReset().mockResolvedValue("opened");
  writeText.mockReset().mockResolvedValue(undefined);
});
afterEach(() => {
  resetCoreClientForTest();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  restore();
});

// ── cells, as the engine draws them ──

const cell = (part: Partial<GraphCypherCellVm>): GraphCypherCellVm => ({
  kind: "null",
  text: "",
  value: null,
  nodes: [],
  relations: [],
  ...part,
});
const none = cell({});
const text = (value: string) => cell({ kind: "text", text: value, value });
const number = (value: number) => cell({ kind: "number", text: String(value), value });
const placedIn = (target: typeof RIVER_DOMAIN, title: string): GraphPlacedNodeVm => {
  const { hits } = searchNodes({ target, text: title, mode: "words", limit: 100 });
  const placed = hits.find((one) => one.placed?.node.title === title)?.placed;
  if (placed == null) throw new Error(`no node ${title}`);
  return placed;
};
const placed = (title: string) => placedIn(RIVER_DOMAIN, title);
const nodeOf = (one: GraphPlacedNodeVm) =>
  cell({ kind: "node", text: one.node.title, value: one.node.id, nodes: [one] });
const node = (title: string) => nodeOf(placed(title));
const listOf = (nodes: GraphPlacedNodeVm[], more = 0) =>
  cell({
    kind: "list",
    text:
      nodes.map(({ node }) => node.title).join(", ") +
      (more > 0 ? `, … (${nodes.length + more} files)` : ""),
    value: [
      ...nodes.map(({ node }) => node.id),
      ...Array.from({ length: more }, (_, n) => `more-${n}`),
    ],
    nodes,
  });
/** `Boat` contains `Winter costs`, which `Harbor review` links to. */
const path = () => {
  const [boat, costs, review] = ["Boat", "Winter costs", "Harbor review"].map(placed);
  const ids = [boat, costs, review].map(({ node }) => node.id);
  return cell({
    kind: "path",
    text: "Boat → Winter costs ← Harbor review",
    value: [ids[0], "e1", ids[1], "e2", ids[2]],
    nodes: [boat, costs, review],
    relations: [
      { id: "e1", relation: "contains", from: ids[0], to: ids[1] },
      { id: "e2", relation: "okf:links_to", from: ids[2], to: ids[1] },
    ],
  });
};
const tag: GraphPlacedNodeVm = {
  node: {
    id: "tag:work",
    kind: "Tag",
    title: "work",
    link: "",
    priority: "normal",
    importance: null,
    date: null,
  },
  incoming: 0,
  file_extension: null,
  collection: null,
  path: [],
};

type Answers = Record<string, Partial<GraphCypherOutput> | Error>;

/** The river over the fixture; with `answers`, every query that is run is answered by them. */
async function opened(answers?: () => Answers) {
  const transport = riverTransport({
    domains: [...RIVER_DRIVES],
    answer: (operation, input) => {
      if (operation !== "graph.cypher" || answers === undefined) return undefined;
      const { target, check } = input as Cypher;
      const said = check === true ? {} : (answers()[target.domain] ?? {});
      if (said instanceof Error) throw said;
      return {
        ok: true,
        domain: target.domain,
        revision: "0",
        columns: [],
        rows: [],
        truncated: false,
        elapsed_ms: 11,
        problem: null,
        ...said,
      } satisfies GraphCypherOutput;
    },
  });
  growSearch();
  resetCoreClientForTest(createCoreClient(transport));
  render(<RiverView shell={shell} />);
  await waitFor(() => expect(document.querySelector(".journey-face [data-row]")).not.toBeNull());
  return transport;
}

const bar = () => screen.getByRole("searchbox", { name: "Search every drive" });
const stone = () => {
  const el = document.querySelector<HTMLElement>('[data-stone="journey-search"]');
  if (el === null) throw new Error("no search stone");
  return el;
};
const river = () => document.querySelector<HTMLElement>('[data-place="river"]')?.dataset.stone;
const table = () => screen.findByRole("table");
/** What a thing's mark says after its title (`reference.tsx`): a file's, and a folder's the drive has none of. */
const [FILE, FOLDER] = [", File in the drive", ", Only in the graph"];
const link = (title: string) =>
  within(stone()).getByRole("link", { name: (name) => name.startsWith(`${title}, `) });
const key = (name: string, more: object = {}) =>
  fireEvent.keyDown(document.activeElement as Element, { key: name, ...more });
const lines = (el: HTMLElement) =>
  [...el.querySelectorAll<HTMLElement>("[data-index]")].map((row) =>
    [...row.querySelectorAll("th, td")].map((one) => one.textContent),
  );

const editor = async () => {
  const el = await screen.findByRole("combobox", { name: "Cypher query" });
  const view = EditorView.findFromDOM(el);
  if (view === null) throw new Error("no editor");
  return { el, view };
};
const write = (view: EditorView, insert: string) =>
  act(() => {
    const changes = { from: 0, to: view.state.doc.length, insert };
    view.dispatch({ changes, selection: { anchor: insert.length }, userEvent: "input.type" });
  });
const run = (el: Element) => fireEvent.keyDown(el, { key: "Enter", ctrlKey: true, keyCode: 13 });
/** Write a query and run it, up to its table. */
async function asked(query = "MATCH (n) RETURN n, count(n)") {
  fireEvent.click(bar());
  fireEvent.click(screen.getByRole("tab", { name: "Cypher" }));
  const { el, view } = await editor();
  write(view, query);
  run(el);
  await waitFor(() => stone());
}

async function axeSerious(root: Element) {
  const found = await axe.run(root, {
    resultTypes: ["violations"],
    rules: { "color-contrast": { enabled: false } },
  });
  return found.violations
    .filter((one) => one.impact === "serious" || one.impact === "critical")
    .map((one) => `${one.id}: ${one.nodes.map((node) => node.html.slice(0, 120)).join(" | ")}`);
}

describe("a query's answer as a table (E05-REQ-16)", () => {
  it("has the columns' names, numbers in line, and says how many rows, where and how fast", async () => {
    await opened(() => ({
      [TG]: {
        columns: ["folder", "files", "share"],
        rows: [
          [node("Session records"), number(212), number(0.8333333333333334)],
          [node("Boat"), number(4), number(0.5)],
        ],
      },
    }));
    await asked();
    const answer = await table();
    expect(
      within(answer)
        .getAllByRole("columnheader")
        .map((one) => one.textContent),
    ).toEqual(["folder", "files", "share"]);
    const files = within(answer).getByRole("cell", { name: "212" });
    expect(files).toHaveAttribute("data-numbers");
    expect(lines(answer)).toEqual([
      [`Session records${FOLDER}`, "212", "0.8333"],
      [`Boat${FOLDER}`, "4", "0.5000"],
    ]);
    expect(within(answer).getByTitle("0.8333333333333334")).toBeInTheDocument();
    expect(within(stone()).getByText("2 rows")).toBeInTheDocument();
    expect(within(stone()).getByText("2 of 2")).toBeInTheDocument();
    // One drive answered with rows: it has no heading, the foot says which.
    expect(within(stone()).getByText("tgdrive, 11 ms")).toBeInTheDocument();
    expect(await axeSerious(stone())).toEqual([]);
  });

  it("says the drive of a thing with it where several drives answer, and only there", async () => {
    const team = nodeOf(placedIn(TEAM_DOMAIN, "Company wiki"));
    let several = true;
    await opened(() => ({
      [TG]: {
        columns: ["file", "n"],
        rows: [
          [node("Boat"), number(1)],
          [node("Winter costs"), number(2)],
        ],
      },
      ...(several && { [NEURA]: { columns: ["file", "n"], rows: [[team, number(3)]] } }),
    }));
    await asked();
    await table();
    // No browser gives a cell the heading of its rows' group, so what has the cursor says it.
    expect(link("Boat")).toHaveAccessibleDescription(TG);
    expect(link("Winter costs")).toHaveAccessibleDescription(TG);
    expect(link("Company wiki")).toHaveAccessibleDescription(NEURA);
    expect(link("Boat")).toHaveAccessibleName(`Boat${FOLDER}`);
    several = false;
    fireEvent.click(screen.getByRole("button", { name: /^Change the query/ }));
    const { el } = await editor();
    run(el);
    await waitFor(() => expect(within(stone()).queryByText("Company wiki")).toBeNull());
    expect(link("Boat")).not.toHaveAttribute("aria-describedby");
  });

  it("opens the Inspector of a file that is pressed, and the file by a second press (D-111)", async () => {
    await opened(() => ({
      [TG]: {
        columns: ["file", "n"],
        rows: [
          [node("Harbor review"), number(1)],
          [node("Winter costs"), number(2)],
          [node("Boat"), number(3)],
        ],
      },
    }));
    await asked();
    await table();
    const at = { clientX: 300, clientY: 400 };
    fireEvent.click(link("Harbor review"), { ...at, detail: 1 });
    expect(link("Harbor review")).toHaveAttribute("aria-current", "true");
    expect(link("Harbor review")).toHaveFocus();
    const panel = await screen.findByRole("complementary", { name: "Inspector" });
    expect(panel).toHaveAttribute("data-expanded", "false");
    expect(await within(panel).findByText("Harbor review")).toBeInTheDocument();
    const [review, costs] = [link("Harbor review"), link("Winter costs")];
    fireEvent.click(costs, { ...at, detail: 2 });
    fireEvent.doubleClick(costs, { ...at, detail: 2 });
    expect(await screen.findByTestId("file-workspace")).toHaveAccessibleName(/Harbor review/);
    expect(review).toHaveAttribute("aria-current", "true");
    expect(costs).not.toHaveAttribute("aria-current");
  });

  it("shows three things of a list and how many more, counted from its value", async () => {
    const seven = [
      "Harbor review",
      "Winter costs",
      "Insurance",
      "Crane booking",
      "Antifouling",
      "Crew rota",
      "Fee table",
    ];
    // As many as a drive draws.
    const twenty = Array.from({ length: 20 }, (_, n) => seven[n % seven.length]);
    await opened(() => ({
      [TG]: {
        columns: ["folder", "files"],
        rows: [
          [node("Boat"), listOf(seven.map(placed))],
          [node("Harbor"), listOf(seven.slice(0, 3).map(placed))],
          [node("Session records"), listOf(twenty.map(placed), 192)],
          [node("Notes"), listOf([])],
        ],
      },
    }));
    await asked();
    const three = ["Harbor review", "Winter costs", "Insurance"].map((one) => one + FILE).join("");
    expect(lines(await table()).map(([, files]) => files)).toEqual([
      `${three}+4`,
      three,
      `${three}+209`,
      "–nothing",
    ]);
    // A press shows those that came, in place.
    const [four] = within(stone()).getAllByRole("button", { name: /^Show \d+ more$/ });
    expect(four).toHaveAccessibleName("Show 4 more");
    fireEvent.click(four);
    expect(four).toHaveAttribute("aria-expanded", "true");
    expect(link("Crane booking")).toBeInTheDocument();
    fireEvent.click(within(stone()).getByRole("button", { name: "Show fewer" }));
    expect(within(stone()).queryByRole("link", { name: /^Crane booking/ })).toBeNull();
  });

  it("says a path in its cell, each arrow as its relation goes", async () => {
    await opened(() => ({
      [TG]: {
        columns: ["way", "steps"],
        rows: [
          [path(), number(2)],
          [path(), number(2)],
        ],
      },
    }));
    await asked();
    expect(lines(await table())[0]).toEqual([
      `Boat${FOLDER}→containsWinter costs${FILE}←links to, the other wayHarbor review${FILE}`,
      "2",
    ]);
  });

  it("draws one path down the stone, with where each step is and what joins it", async () => {
    await opened(() => ({ [TG]: { columns: ["way"], rows: [[path()]] } }));
    await asked("MATCH way = (a)--(b)--(c) RETURN way");
    await table();
    const steps = within(within(stone()).getByRole("list")).getAllByRole("listitem");
    expect(steps.map((one) => one.textContent)).toEqual([
      `Boat${FOLDER}Notes`,
      `containscontainsWinter costs${FILE}Notes › Boat`,
      `links tolinks to, the other wayHarbor review${FILE}Session records`,
    ]);
    expect(within(stone()).getByRole("rowheader", { name: "way" })).toBeInTheDocument();
    expect(within(stone()).getByText("tgdrive, 11 ms")).toBeInTheDocument();
    // Up and down go along it; up from its first step leaves for the bar.
    expect(link("Boat")).toHaveFocus();
    key("ArrowDown");
    key("ArrowDown");
    expect(link("Harbor review")).toHaveFocus();
    key("ArrowUp");
    key("ArrowUp");
    expect(link("Boat")).toHaveFocus();
    key("ArrowUp");
    expect(screen.getByRole("button", { name: /^Change the query/ })).toHaveFocus();
    expect(await axeSerious(stone())).toEqual([]);
  });

  it("is a sheet when it is one row, each column's name over its value", async () => {
    await opened(() => ({
      [TG]: {
        columns: ["file", "said", "gone"],
        rows: [[node("Boat"), text("x".repeat(300)), none]],
      },
    }));
    await asked();
    expect(lines(await table())).toEqual([
      ["file", `Boat${FOLDER}Notes`],
      ["said", "x".repeat(300)],
      ["gone", "–nothing"],
    ]);
  });

  it("shows a tag as its word, and one column of tags is no list of files", async () => {
    await opened(() => ({
      [TG]: {
        columns: ["tag"],
        rows: [
          [nodeOf(tag)],
          [nodeOf(tag)],
          [cell({ kind: "map", text: "{a: 1}", value: { a: 1 } })],
        ],
      },
    }));
    await asked();
    expect(lines(await table())).toEqual([["work"], ["work"], ["{a: 1}"]]);
    expect(within(stone()).queryByRole("link")).toBeNull();
    // Nothing to go to: the arrows scroll it, and up from its top leaves for the bar.
    const rows = within(stone()).getByRole("region", { name: "Rows" });
    expect(rows).toHaveFocus();
    key("ArrowDown");
    expect(rows).toHaveFocus();
    key("ArrowUp");
    expect(screen.getByRole("button", { name: /^Change the query/ })).toHaveFocus();
    expect(await axeSerious(stone())).toEqual([]);
  });

  it("stands two columns of nodes as a table: which file is in which folder", async () => {
    await opened(() => ({
      [TG]: {
        columns: ["file", "folder"],
        rows: [
          [node("Harbor review"), node("Session records")],
          [node("Winter costs"), node("Boat")],
        ],
      },
    }));
    await asked();
    expect(lines(await table())).toEqual([
      [`Harbor review${FILE}`, `Session records${FOLDER}`],
      [`Winter costs${FILE}`, `Boat${FOLDER}`],
    ]);
    // Where they were found is where each row's first thing is, not where its folder is.
    const banked = [...document.querySelectorAll<HTMLElement>('[data-place="right"]')];
    expect(banked.map((one) => one.textContent)).toEqual([
      expect.stringMatching(/Session records.*1 found here/),
      expect.stringMatching(/Boat.*1 found here/),
    ]);
  });

  it("puts each drive's rows under its heading, and says what is not all there", async () => {
    const many = Array.from({ length: 200 }, (_, n) => [text(`row ${n}`), number(n)]);
    await opened(() => ({
      [TG]: { columns: ["name", "n"], rows: many, truncated: true },
      [NEURA]: { columns: ["name", "n"], rows: [[text("offer"), number(1)]], elapsed_ms: 19 },
      [HOME]: new Error("no"),
    }));
    await asked();
    const answer = await table();
    expect(
      within(answer)
        .getAllByRole("rowheader")
        .map((one) => one.textContent),
    ).toEqual(["tg tgdrive200 rows"]);
    expect(within(stone()).getByText("201 rows")).toBeInTheDocument();
    expect(
      within(stone()).getByText("The first 200 rows of tgdrive. Add LIMIT or narrow it."),
    ).toBeInTheDocument();
    expect(within(stone()).getByRole("alert")).toHaveTextContent(
      "keeper could not read makidrive here.",
    );
    expect(within(stone()).getByRole("button", { name: "Retry" })).toBeInTheDocument();
    expect(within(stone()).getByText("2 drives, 19 ms")).toBeInTheDocument();
    // Only what is near is drawn, and all of it is told.
    expect(lines(answer).length).toBeLessThan(120);
    expect(answer).toHaveAttribute("aria-rowcount", "202");
  });

  it("says that it matched nothing, and offers nothing to copy", async () => {
    await opened(() => ({}));
    await asked();
    expect(within(stone()).getByText("The query ran and matched nothing.")).toBeInTheDocument();
    expect(within(stone()).queryByRole("button", { name: "Copy" })).toBeNull();
  });
});

describe("a name one drive has (E05-REQ-11)", () => {
  const problem = (message: string) => ({
    problem: { message, start: 9, end: 14, unfinished: false, replacement: null },
  });

  it("shows the rows there are and one line that says which drives have it not", async () => {
    await opened(() => ({
      [TG]: problem("No kind is called `Berth` here: there are Collection and Resource."),
      [NEURA]: {
        columns: ["n", "m"],
        rows: [
          [text("a"), text("b")],
          [text("c"), text("d")],
        ],
      },
      [HOME]: problem("No kind is called `Berth` here: there is only Resource."),
    }));
    await asked("MATCH (b:Berth) RETURN b.n AS n, b.m AS m");
    await table();
    expect(within(stone()).getByText("tgdrive and makidrive have no “Berth”.")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("says in the drive's own words what else kept it from answering", async () => {
    await opened(() => ({
      [TG]: problem(
        "`depth` could be `my:depth` or `yr:depth`: write the one you mean in backticks.",
      ),
      [NEURA]: { columns: ["n"], rows: [[text("a")]] },
      [HOME]: problem("This device keeps no search index of makidrive."),
    }));
    await asked();
    await table();
    expect(within(stone()).getByText(/^tgdrive:/)).toHaveTextContent(
      "tgdrive: “depth” could be “my:depth” or “yr:depth”: write the one you mean in backticks.",
    );
    expect(
      within(stone()).getByText("This device keeps no search index of makidrive."),
    ).toBeInTheDocument();
  });

  it("asks again a drive that was stopped or busy, and says why with its name", async () => {
    const slow = "This takes too long: the query was stopped after 5 seconds.";
    const answers: Answers = {
      [TG]: { columns: ["n"], rows: [[text("a")], [text("b")]] },
      [NEURA]: problem(slow),
      [HOME]: problem("Other queries are still running. Try again in a moment."),
    };
    await opened(() => answers);
    await asked();
    await table();
    expect(within(stone()).getByRole("alert")).toHaveTextContent(
      `neuradrive: ${slow} makidrive: Other queries are still running. Try again in a moment.`,
    );
    answers[NEURA] = { columns: ["n"], rows: [[text("c")]] };
    answers[HOME] = { columns: ["n"], rows: [] };
    fireEvent.click(within(stone()).getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(within(stone()).queryByRole("alert")).toBeNull());
    expect(within(stone()).getByText("3 rows")).toBeInTheDocument();
  });

  it("is no mistake while the drive that may have it did not answer", async () => {
    const lacks = problem("No kind is called `Berth` here: there is only Resource.");
    await opened(() => ({ [TG]: lacks, [NEURA]: new Error("locked"), [HOME]: lacks }));
    await asked("MATCH (b:Berth) RETURN b");
    expect(within(stone()).getByText("tgdrive and makidrive have no “Berth”.")).toBeInTheDocument();
    expect(within(stone()).getByRole("alert")).toHaveTextContent("neuradrive");
    expect(within(stone()).getByRole("button", { name: "Retry" })).toBeInTheDocument();
    expect(within(stone()).queryByText(/matched nothing/)).toBeNull();
  });

  it("is what the fixture's drives answer too: only neuradrive has a `sprint`", async () => {
    await opened();
    await asked("MATCH (file:Resource) WHERE file.sprint IS NOT NULL RETURN file, file.sprint");
    await table();
    expect(
      within(stone()).getByText("tgdrive and makidrive have no “sprint”."),
    ).toBeInTheDocument();
  });
});

describe("acting on a node in a cell (E05-REQ-17)", () => {
  const rows = () => ({
    [TG]: {
      columns: ["n", "file", "folder", "links"],
      rows: [
        [
          number(1),
          node("Harbor review"),
          node("Session records"),
          listOf(["Winter costs", "Insurance"].map(placed)),
        ],
        [number(2), none, none, none],
        [number(3), node("Winter costs"), node("Boat"), none],
        [number(4), node("Insurance"), none, listOf([placed("Winter costs")])],
      ],
    },
  });

  it("walks by the arrows, over a row with nothing in it, and leaves upward for the bar", async () => {
    await opened(rows);
    await asked();
    await table();
    expect(link("Harbor review")).toHaveFocus();
    const at = () => (document.activeElement as HTMLElement).dataset.at;
    // One thing is in the Tab order: where the person was last.
    const tabs = () =>
      [...stone().querySelectorAll<HTMLElement>("[data-row]")].filter((one) => one.tabIndex === 0);
    expect(tabs()).toHaveLength(1);
    key("ArrowRight");
    expect(at()).toBe("0.2.0");
    key("ArrowRight");
    key("ArrowRight");
    expect(at()).toBe("0.3.1");
    key("ArrowRight");
    expect(at()).toBe("0.3.1");
    // The nearest column that has something.
    key("ArrowDown");
    expect(at()).toBe("2.2.0");
    expect(tabs().map((one) => one.dataset.at)).toEqual(["2.2.0"]);
    key("ArrowDown");
    expect(at()).toBe("3.1.0");
    key("ArrowDown");
    expect(at()).toBe("3.1.0");
    key("Home");
    expect(at()).toBe("0.1.0");
    key("End");
    expect(at()).toBe("3.1.0");
    key("PageUp");
    expect(at()).toBe("0.1.0");
    key("ArrowUp");
    expect(screen.getByRole("button", { name: /^Change the query/ })).toHaveFocus();
  });

  it("picks a file by a click, and opens it inside keeper by double click, Enter and its arrow, or in a window by Ctrl Enter", async () => {
    await opened(rows);
    await asked();
    await table();
    fireEvent.click(link("Harbor review"));
    expect(link("Harbor review")).toHaveAttribute("aria-current", "true");
    expect(river()).toBe("journey-search");
    expect(openWindow).not.toHaveBeenCalled();

    // Arrow opens inside keeper over the map.
    fireEvent.click(within(stone()).getByRole("button", { name: "Open Harbor review" }));
    const ws1 = await screen.findByTestId("file-workspace");
    expect(openWindow).not.toHaveBeenCalled();
    fireEvent.click(within(ws1).getByRole("button", { name: "Close" }));
    await waitFor(() => expect(screen.queryByTestId("file-workspace")).toBeNull());

    // Double-click opens inside keeper over the map.
    fireEvent.doubleClick(link("Harbor review"));
    const ws2 = await screen.findByTestId("file-workspace");
    fireEvent.click(within(ws2).getByRole("button", { name: "Close" }));
    await waitFor(() => expect(screen.queryByTestId("file-workspace")).toBeNull());

    // Enter opens inside keeper over the map.
    link("Harbor review").focus();
    key("Enter");
    const ws3 = await screen.findByTestId("file-workspace");
    fireEvent.click(within(ws3).getByRole("button", { name: "Close" }));
    await waitFor(() => expect(screen.queryByTestId("file-workspace")).toBeNull());

    // Ctrl+Enter opens in a separate window.
    link("Harbor review").focus();
    key("Enter", { ctrlKey: true });
    await waitFor(() => expect(openWindow).toHaveBeenCalledTimes(1));

    // The same file in two cells is picked in both.
    const [first, second] = within(stone()).getAllByRole("link", { name: /^Winter costs, / });
    fireEvent.click(first);
    expect(second).toHaveAttribute("aria-current", "true");
  });

  it("travels to a folder by a click and by Enter, and the search ends", async () => {
    await opened(rows);
    await asked();
    await table();
    link("Boat").focus();
    key("Enter");
    await waitFor(() => expect(river()).toBe("n-search-boat"));
    expect(document.querySelector('[data-stone="journey-search"]')).toBeNull();
  });

  it("inspects with I, and gives the cursor back", async () => {
    await opened(rows);
    await asked();
    await table();
    key("i");
    expect(
      await screen.findByRole("heading", { name: "Harbor review", level: 3 }),
    ).toBeInTheDocument();
    expect(link("Harbor review")).toHaveFocus();
    key("Escape");
    expect(screen.queryByRole("heading", { name: "Harbor review", level: 3 })).toBeNull();
    expect(link("Harbor review")).toHaveFocus();
  });

  it("has a row's menu, by the key and beside it, and comes back from what stays here", async () => {
    await opened(rows);
    await asked();
    await table();
    link("Session records").focus();
    key("F10", { shiftKey: true });
    const menu = await screen.findByRole("menu", { name: "Session records actions" });
    expect(
      within(menu)
        .getAllByRole("menuitem")
        .map((one) => one.textContent),
    ).toEqual([
      "Open↵",
      "Open in a windowCtrl ↵",
      "Show on the map",
      "InspectI",
      "Only under this folder",
      "Copy link",
      "Copy title",
    ]);
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Copy title" }));
    expect(writeText).toHaveBeenCalledWith("Session records");
    expect(link("Session records")).toHaveFocus();
    // Beside its things, a row's menu is its first one's.
    fireEvent.contextMenu(within(stone()).getByRole("cell", { name: "3" }));
    expect(await screen.findByRole("menu", { name: "Winter costs actions" })).toBeInTheDocument();
  });

  it("keeps the rows that hold something under a folder", async () => {
    await opened(rows);
    await asked();
    await table();
    fireEvent.contextMenu(link("Boat"), { clientX: 9, clientY: 9 });
    fireEvent.click(await screen.findByRole("menuitem", { name: "Only under this folder" }));
    // Each of them has a file of the folder in some cell; the empty one has none.
    await waitFor(() => expect(within(stone()).getByText("3 rows")).toBeInTheDocument());
    expect(within(stone()).getByRole("button", { name: "Only under Boat" })).toBeInTheDocument();
  });

  it("keeps the cursor on its thing when the answer is read again", async () => {
    const files = ["Harbor review", "Winter costs", "Insurance"];
    const row = (title: string) => [node(title), text("x")];
    let titles = files;
    const t = await opened(() => ({
      [TG]: { columns: ["file", "x"], rows: titles.map(row) },
    }));
    await asked();
    await table();
    const read = async (next: string[]) => {
      titles = next;
      act(() => t.emit([]));
      await waitFor(
        () => expect(lines(stone()).map(([title]) => title)).toEqual(next.map((one) => one + FILE)),
        {
          timeout: 5000,
        },
      );
    };
    const tabs = () =>
      [...stone().querySelectorAll<HTMLElement>("[data-answer-table], [data-answer-table] *")]
        .filter((one) => one.tabIndex === 0)
        .map((one) => one.dataset.at);
    act(() => link("Winter costs").focus());
    const held = document.activeElement;
    // A row above it went: it is the same row still, one place higher.
    await read(["Winter costs", "Insurance"]);
    expect(document.activeElement).toBe(held);
    expect(tabs()).toEqual(["0.0.0"]);
    key("ArrowDown");
    expect(link("Insurance")).toHaveFocus();
    // Its own row went and was the last: the bar has it. Else the next row has.
    await read(["Winter costs", "Harbor review"]);
    expect(screen.getByRole("button", { name: /^Change the query/ })).toHaveFocus();
    act(() => link("Winter costs").focus());
    await read(["Harbor review", "Insurance"]);
    await waitFor(() => expect(link("Harbor review")).toHaveFocus());
    expect(tabs()).toEqual(["0.0.0"]);
  });

  it("gives Tab a place where a node is only in the words of a cell", async () => {
    const said = cell({
      kind: "map",
      text: "{file: Harbor review}",
      value: { file: placed("Harbor review").node.id },
      nodes: [placed("Harbor review")],
    });
    await opened(() => ({
      [TG]: { columns: ["one", "n"], rows: [1, 2].map((n) => [said, number(n)]) },
    }));
    await asked();
    await table();
    const rows = within(stone()).getByRole("region", { name: "Rows" });
    expect(within(rows).queryAllByRole("link")).toEqual([]);
    expect(rows).toHaveFocus();
    expect(rows).toHaveAttribute("tabindex", "0");
    key("ArrowUp");
    expect(screen.getByRole("button", { name: /^Change the query/ })).toHaveFocus();
  });

  it("goes on from the +4 of a cell, and from the arrow of what is picked", async () => {
    const files = ["Harbor review", "Winter costs", "Insurance", "Session records"].map(placed);
    await opened(() => ({
      [TG]: {
        columns: ["files", "file"],
        rows: [
          [listOf(files), node("Winter costs")],
          [listOf(files.slice(0, 1)), node("Insurance")],
        ],
      },
    }));
    await asked();
    await table();
    const more = within(stone()).getByRole("button", { name: "Show 1 more" });
    act(() => more.focus());
    key("ArrowRight");
    expect((document.activeElement as HTMLElement).dataset.at).toBe("0.1.0");
    key("ArrowLeft");
    expect(more).toHaveFocus();
    fireEvent.click(document.querySelector('[data-at="1.1.0"]') as Element);
    act(() => within(stone()).getByRole("button", { name: "Open Insurance" }).focus());
    key("ArrowLeft");
    expect((document.activeElement as HTMLElement).dataset.at).toBe("1.0.0");
  });

  it("goes to the last of many rows, which was not drawn", async () => {
    const file = node("Harbor review");
    await opened(() => ({
      [TG]: {
        columns: ["file", "n"],
        rows: Array.from({ length: 200 }, (_, n) => [file, number(n)]),
      },
    }));
    await asked();
    await table();
    key("End");
    expect((document.activeElement as HTMLElement).dataset.at).toBe("199.0.0");
    key("PageUp");
    expect((document.activeElement as HTMLElement).dataset.at).toBe("189.0.0");
  });
});

/** What a table is given beside its answer, with no map around it. */
const ALONE = {
  tools: {
    of: "journey-search",
    fileType: () => ({ Icon: Anchor, tone: "unknown", badge: null }),
    DriveMark: () => <i />,
    ReferenceMark: () => null,
    Arrow: Anchor,
    placeOf: () => "",
  },
  picked: null,
  canOpen: () => true,
  onPick: () => {},
  onOpen: () => {},
  onMenu: () => {},
  onLeaveTop: () => {},
  reveal: null,
  onRevealed: () => {},
};
const hit = (title: string): SearchHit => ({
  id: placed(title).node.id,
  drive: RIVER_DOMAIN,
  placed: null,
  file: null,
  score: 0,
  reasons: [],
  title: [{ text: title, hit: false }],
  passage: [],
});

describe("the inspector over a table", () => {
  const twice = () => ({
    [TG]: {
      columns: ["folder", "file"],
      rows: ["Winter costs", "Insurance", "Crane booking"].map((file) => [
        node("Boat"),
        node(file),
      ]),
    },
  });
  const at = () => (document.activeElement as HTMLElement).dataset.at;
  const closed = async () => {
    const panel = await screen.findByRole("complementary", { name: "Inspector" });
    const close = within(panel).getByRole("button", { name: "Close inspector" });
    close.focus();
    fireEvent.keyDown(close, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("complementary")).toBeNull());
  };

  it("gives the cursor back to the cell it came from, where one thing stands in many", async () => {
    await opened(twice);
    await asked();
    await table();
    key("ArrowDown");
    key("ArrowDown");
    expect(at()).toBe("2.0.0");
    key("i");
    await closed();
    await waitFor(() => expect(at()).toBe("2.0.0"));
  });

  it("gives it to a cell that was only pressed, which a Mac's webview gives no focus", async () => {
    await opened(() => ({
      [TG]: {
        columns: ["folder", "file"],
        rows: ["Boat", "Session records"].map((folder) => [node(folder), node("Winter costs")]),
      },
    }));
    await asked();
    await table();
    const [, second] = within(stone()).getAllByRole("link", { name: /^Winter costs, / });
    fireEvent.pointerDown(second);
    fireEvent.contextMenu(second, { clientX: 9, clientY: 9 });
    fireEvent.click(await screen.findByRole("menuitem", { name: /^Inspect/ }));
    await closed();
    await waitFor(() => expect(at()).toBe("1.1.0"));
  });
});

describe("a table read again while somebody reads it", () => {
  it("does not take the reader back to the cursor they scrolled away from", () => {
    // As a browser's: it says the size once as it begins, and jsdom's never does.
    vi.stubGlobal(
      "ResizeObserver",
      class {
        constructor(private readonly tell: () => void) {}
        observe() {
          this.tell();
        }
        unobserve() {}
        disconnect() {}
      },
    );
    const into = vi.spyOn(HTMLElement.prototype, "scrollIntoView").mockImplementation(() => {});
    growSearch();
    const read = () => [
      {
        drive: RIVER_DOMAIN,
        columns: ["file", "folder"],
        rows: [["Winter costs", "Boat"].map((title) => ({ ...node(title), hits: [hit(title)] }))],
        elapsedMs: 1,
      },
    ];
    const { rerender } = render(<AnswerTable parts={read()} {...ALONE} />);
    screen.getByRole("link", { name: "Boat" }).focus();
    into.mockClear();
    rerender(<AnswerTable parts={read()} {...ALONE} />);
    expect(into).not.toHaveBeenCalled();
  });
});

describe("what is new in a kept search", () => {
  it("is marked in the cell that holds it, and said", async () => {
    growSearch();
    const row = (...titles: string[]) =>
      titles.map((title) => ({ ...node(title), hits: [hit(title)] }));
    const { container } = render(
      <AnswerTable
        parts={[
          {
            drive: RIVER_DOMAIN,
            columns: ["file", "folder"],
            rows: [row("Winter costs", "Boat"), row("Insurance", "Boat")],
            elapsedMs: 1,
          },
        ]}
        {...ALONE}
        fresh={new Set([placed("Insurance").node.id])}
      />,
    );
    const names = within(container).getAllByRole("link");
    expect(names.map((one) => one.textContent)).toEqual([
      "Winter costs",
      "Boat",
      "Insurance, new",
      "Boat",
    ]);
    expect(container.querySelectorAll(".journey-answer-new")).toHaveLength(1);
  });
});

describe("Copy", () => {
  const two = () => ({
    [TG]: { columns: ["folder", "files"], rows: [[node("Boat"), number(4)]] },
    [NEURA]: { columns: ["folder", "files"], rows: [[none, number(0)]] },
  });

  it("copies the whole answer in the format picked, says so, and keeps the cursor", async () => {
    await opened(two);
    await asked();
    await table();
    const copy = within(stone()).getByRole("button", { name: "Copy" });
    copy.focus();
    fireEvent.click(copy);
    expect(copy).toHaveAttribute("aria-expanded", "true");
    const menu = screen.getByRole("menu", { name: "Copy the answer" });
    expect(
      within(menu)
        .getAllByRole("menuitem")
        .map((one) => one.textContent),
    ).toEqual(["Copy as Markdown", "Copy as CSV", "Copy as JSON"]);
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Copy as CSV" }));
    await waitFor(() => expect(copy).toHaveTextContent("Copied as CSV"));
    expect(writeText).toHaveBeenCalledWith("drive,folder,files\ntgdrive,Boat,4\nneuradrive,,0\n");
    expect(copy).toHaveFocus();
  });

  it("says when it could not", async () => {
    writeText.mockRejectedValue(new Error("refused"));
    await opened(two);
    await asked();
    await table();
    const copy = within(stone()).getByRole("button", { name: "Copy" });
    fireEvent.click(copy);
    fireEvent.click(screen.getByRole("menuitem", { name: "Copy as JSON" }));
    await waitFor(() => expect(copy).toHaveTextContent("keeper could not copy it"));
  });
});

describe("the panel's questions, end to end (E05-REQ-14)", () => {
  /** Each question, what goes into its blanks, its title then, and how its answer stands. */
  const QUESTIONS: [string, string[], string, "list" | "table"][] = [
    ["Files linked from a note", ["Harbor walk"], "Files linked from Harbor walk", "list"],
    ["What links to a note", ["Harbor walk"], "What links to Harbor walk", "list"],
    ["Everything in a folder, at any depth", ["Boat"], "Everything in Boat, at any depth", "list"],
    ["Folders holding the most files", [], "Folders holding the most files", "table"],
    [
      "Everything tagged #tag and what it links to",
      ["harbor"],
      "Everything tagged #harbor and what it links to",
      "table",
    ],
    ["Notes with no links at all", [], "Notes with no links at all", "list"],
    [
      "How this and that are connected",
      ["Harbor walk", "Winter costs"],
      "How Harbor walk and Winter costs are connected",
      "table",
    ],
    [
      "What means the same as words, and its folder",
      ["mooring fee"],
      "What means the same as mooring fee, and its folder",
      "table",
    ],
    ["Files whose property is value", ["status", "draft"], "Files whose status is draft", "list"],
    [
      "What changed most recently in a folder",
      ["Notes"],
      "What changed most recently in Notes",
      "table",
    ],
    ["Tags used together with #tag", ["harbor"], "Tags used together with #harbor", "table"],
    ["The most linked files", [], "The most linked files", "table"],
  ];

  it.each(QUESTIONS)("%s", async (name, blanks, title, stands) => {
    await opened();
    fireEvent.click(bar());
    fireEvent.click(screen.getByRole("tab", { name: "Cypher" }));
    const { el, view } = await editor();
    const list = await screen.findByRole("region", { name: "Templates" });
    fireEvent.click(await within(list).findByRole("button", { name }));
    for (const [at, blank] of blanks.entries()) {
      await waitFor(() => expect(view.state.selection.main.empty).toBe(false));
      act(() => {
        view.dispatch({ ...view.state.replaceSelection(blank), userEvent: "input.type" });
      });
      if (at === blanks.length - 1) break;
      // The list of names may be open: it closes, and Tab goes on.
      fireEvent.keyDown(el, { key: "Escape", keyCode: 27 });
      fireEvent.keyDown(el, { key: "Tab", keyCode: 9 });
    }
    run(el);
    expect(await screen.findByRole("heading", { name: title })).toBeInTheDocument();
    if (stands === "table") expect(lines(await table()).length).toBeGreaterThan(0);
    else {
      const found = within(stone()).getByRole("list", { name: "Search results" });
      expect(within(found).getAllByRole("link").length).toBeGreaterThan(0);
    }
  });

  it("keeps a question under Recent with its sentence and its rows, and stands it up again", async () => {
    const t = await opened();
    fireEvent.click(bar());
    fireEvent.click(
      await within(screen.getByRole("region", { name: "Ask the graph" })).findByRole("button", {
        name: "Folders holding the most files",
      }),
    );
    const { el, view } = await editor();
    const query = view.state.doc.toString();
    run(el);
    const before = lines(await table());
    fireEvent.click(screen.getByRole("button", { name: "Clear search" }));
    fireEvent.click(bar());
    const recent = within(screen.getByRole("region", { name: "Recent" })).getByRole("button");
    expect(recent).toHaveTextContent(/^Folders holding the most files\d+ rows$/);
    const asked = t.calls.length;
    fireEvent.click(recent);
    expect(lines(await table())).toEqual(before);
    expect(t.calls.length).toBeGreaterThan(asked);
    expect(
      screen.getByRole("heading", { name: "Folders holding the most files" }),
    ).toBeInTheDocument();
    // The query is in the bar, whole.
    fireEvent.click(screen.getByRole("button", { name: /^Change the query/ }));
    expect((await editor()).view.state.doc.toString()).toBe(query);
  });

  it("reconciles focus and the roving Tab stop when folding a Things cell via pointer click", async () => {
    const items = [
      placed("Boat"),
      placed("Winter costs"),
      placed("Harbor review"),
      placed("Session records"),
      placed("Notes"),
    ];
    await opened(() => ({
      [TG]: {
        columns: ["files"],
        rows: [[listOf(items)]],
      },
    }));
    await asked();
    const region = stone().querySelector<HTMLElement>("[data-answer-table]") as HTMLElement;

    // Expand the cell, focus an expanded link, then fold via pointer click without focusing "fewer"
    // (as WebKit does on mouse click). Focus and the roving Tab stop must remain valid.
    fireEvent.click(within(region).getByRole("button", { name: "Show 2 more" }));
    const expandedLink = link("Session records");
    act(() => {
      expandedLink.focus();
    });
    expect(expandedLink).toHaveFocus();
    expect(expandedLink).toHaveAttribute("tabindex", "0");

    fireEvent.click(within(region).getByRole("button", { name: "Show fewer" }));
    expect(document.activeElement).not.toBe(document.body);
    expect(region.contains(document.activeElement)).toBe(true);
    expect(link("Boat")).toHaveAttribute("tabindex", "0");

    // Even if focus had already left the table while `last` pointed to an expanded link,
    // folding must still restore a valid tabIndex="0" stop inside the table.
    fireEvent.click(within(region).getByRole("button", { name: "Show 2 more" }));
    const expandedAgain = link("Notes");
    act(() => {
      expandedAgain.focus();
    });
    expect(expandedAgain).toHaveAttribute("tabindex", "0");
    act(() => {
      expandedAgain.blur();
    });
    expect(document.activeElement).toBe(document.body);

    fireEvent.click(within(region).getByRole("button", { name: "Show fewer" }));
    expect(link("Boat")).toHaveAttribute("tabindex", "0");
  });
});
