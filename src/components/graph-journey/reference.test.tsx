/**
 * What a node stands for and where that leads (D-109): the one table against the contract's kinds and
 * values, the mark beside a name on every surface of the map, and the Inspector's line, over the real River
 * and `sourceRiver` (`dev/river-fixture.ts`), which has a node of every reference.
 */
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { resetCoreClientForTest } from "@/lib/core";
import type {
  GraphLocatorVm,
  GraphRiverNodeVm,
  GraphStandsFor,
  GraphViewNodeOutput,
} from "@/lib/core/gen/operations";
import { enter, rig, river } from "@/test/river-map-rig";
import { INSIDE, OUTSIDE, RIVER_DOMAIN, sourceRiver, viewNode } from "../../../dev/river-fixture";
import type { FinderHit } from "./atlas";
import type { Pin } from "./places/contract";
import { PlaceFlags } from "./places/flags";
import type { LinkState } from "./places/links";
import { flagsOf } from "./places/pins";
import { REFERENCES, ReferenceMark, referenceOf, referenceWords } from "./reference";
import { ReferenceLine } from "./reference-line";
import RiverView from "./river-view";
import { Stone } from "./stone";

vi.mock("@/lib/failure", async (original) => ({
  ...(await original<typeof import("@/lib/failure")>()),
  logFailure: () => () => {},
}));

const writeText = vi.fn(async (_: string) => {});
beforeEach(() => {
  sourceRiver();
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
});
afterEach(() => {
  resetCoreClientForTest();
  vi.restoreAllMocks();
  writeText.mockReset().mockImplementation(async () => {});
});

const read = (file: string) => readFileSync(join(process.cwd(), file), "utf8");
/** The kinds outside keeper that the contract knows, as its crate lists them. */
function outsideKinds(): string[] {
  const rust = read("src-tauri/crates/keeper-graph-protocol/src/locator.rs");
  const [, count, list] = /pub const KINDS: \[&str; (\d+)\] = \[([^\]]+)\]/.exec(rust) ?? [];
  const kinds = [...(list ?? "").matchAll(/"([^"]+)"|([A-Z_]+)/g)].map(
    ([, kind, constant]) =>
      kind ?? new RegExp(`pub const ${constant}: &str = "([^"]+)"`).exec(rust)?.[1] ?? constant,
  );
  expect(kinds).toHaveLength(Number(count));
  return kinds.filter((kind) => kind !== "internal");
}
/** The values of `GraphStandsFor`, as Rust wrote them for this side. */
function standsFor(): string[] {
  const [, values] =
    /export type GraphStandsFor = ([^;]+);/.exec(read("src/lib/ipc/gen/GraphStandsFor.ts")) ?? [];
  const all = [...(values ?? "").matchAll(/"([^"]+)"/g)].map(([, value]) => value);
  expect(all.length).toBeGreaterThan(0);
  return all;
}

const collection = (module: string | null, more: Partial<GraphRiverNodeVm> = {}) => ({
  kind: "Collection",
  module,
  ...more,
});

describe("the one table (E01-REQ-03)", () => {
  it("has every kind of the contract and every value of what a node stands for", () => {
    expect(Object.keys(REFERENCES.outside).sort()).toEqual(outsideKinds().sort());
    expect(Object.keys(REFERENCES.inside).sort()).toEqual([...standsFor(), "live"].sort());
    const words = [...Object.values(REFERENCES.outside), ...Object.values(REFERENCES.inside)].map(
      (look) => look.words,
    );
    expect(new Set(words).size).toBe(words.length);
  });

  it("says of a kind it does not know that it is outside keeper", () => {
    for (const source of ["carrier_pigeon", "constructor", "file"]) {
      expect(referenceOf({ kind: "Resource", source })?.words).toBe("Outside keeper");
    }
  });

  it("keeps a sole icon and a second icon for an outside kind named file", () => {
    const node = { kind: "Resource", stands_for: "file" as const };
    const { container, rerender } = render(<ReferenceMark sole node={node} />);
    expect(markIn(container)).toHaveAttribute("title", "File in the drive");
    rerender(<ReferenceMark node={{ ...node, source: "file" }} />);
    expectMark(container, "Outside keeper");
  });

  it("goes by the source first, then by what is so now, then by the drive", () => {
    const words = (node: Parameters<typeof referenceOf>[0]) => referenceOf(node)?.words;
    expect(words(collection("logs", { source: "https", stands_for: "folder" }))).toBe("Web page");
    expect(words(collection("logs", { stands_for: "setting" }))).toBe("What is so now");
    expect(words(collection("wiki", { stands_for: "setting" }))).toBe("Setting in the drive");
  });

  it("says what is so now of the modules keeper reads as they are (E01-REQ-09)", () => {
    for (const module of [
      "activity",
      "sync",
      "devices",
      "tokens",
      "logs",
      "jobs",
      "notifications",
      "versions",
    ]) {
      expect(referenceOf(collection(module, { stands_for: "folder" }))?.words).toBe(
        "What is so now",
      );
    }
    // Only a folder is a module.
    expect(referenceOf({ kind: "Resource", module: "logs", stands_for: "file" })?.is).toBe("file");
  });

  it("is nothing where an older keeper says nothing, or a newer one an unknown word (E01-REQ-08)", () => {
    const unknown = "dream" as GraphStandsFor;
    for (const node of [
      { kind: "Resource" },
      collection("logs"),
      { kind: "Resource", stands_for: unknown },
      collection("logs", { stands_for: unknown }),
    ]) {
      expect(referenceOf(node)).toBeNull();
      expect(referenceWords(node)).toBe("");
      const { container } = render(<ReferenceMark node={node} />);
      expect(container).toBeEmptyDOMElement();
      const line = render(<ReferenceLine model={model({ ...node })} />);
      expect(line.container).toBeEmptyDOMElement();
    }
    expect(referenceWords(undefined)).toBe("");
  });
});

/** The Inspector's model of a node of which `node` and `locator` are said. */
function model(
  node: Partial<GraphRiverNodeVm>,
  locator: GraphLocatorVm | null = null,
  more: Partial<GraphViewNodeOutput> = {},
): GraphViewNodeOutput {
  const drawn = viewNode({
    target: { server: RIVER_DOMAIN.server, domain: RIVER_DOMAIN.domain },
    node: INSIDE.plans,
  });
  const plain = { ...drawn.node, stands_for: undefined, module: null };
  return { ...drawn, node: { ...plain, ...node }, locator, ...more };
}
const line = () => document.querySelector<HTMLElement>(".journey-reference-line") as HTMLElement;
const copy = () => screen.queryByRole("button", { name: "Copy where it leads" });

describe("where it leads (E01-REQ-05)", () => {
  const at = (path?: string): GraphLocatorVm => ({ kind: "internal", path });
  it.each<[string, () => GraphViewNodeOutput, string]>([
    [
      "File in the drive",
      () => model({ kind: "Resource", stands_for: "file" }, at("a/b/c/plan.md")),
      "tgdrive/a/b/c/plan.md",
    ],
    ["Folder in the drive", () => model({ stands_for: "folder" }, at("a/b")), "tgdrive/a/b"],
    [
      "File in the drive",
      () =>
        model(
          { kind: "Resource", stands_for: "file" },
          at("a/long/way/through/several/folders/🌊-tides.md"),
        ),
      "tgdrive/a/long/way/through/several/folders/🌊-tides.md",
    ],
    // The drive's own folder has no name in a path.
    ["Folder in the drive", () => model({ stands_for: "folder" }, at("")), "tgdrive"],
    [
      "Setting in the drive",
      () => model({ stands_for: "setting" }, at("settings/x")),
      "tgdrive/settings/x",
    ],
    ["Setting in the drive", () => model({ stands_for: "setting" }), "tgdrive"],
    ["Only in the graph", () => model({ stands_for: "graph" }), "tgdrive"],
    [
      "What is so now",
      () => model({ stands_for: "folder", module: "tokens" }, at("tokens")),
      "keeper's reading of tokens on this device",
    ],
    [
      "Web page",
      () =>
        model(
          { kind: "Resource", source: "https" },
          { kind: "https", locator: "https://example.org/a?b=c#d" },
        ),
      "https://example.org/a?b=c#d",
    ],
    [
      "Database",
      () =>
        model(
          { kind: "Resource", source: "relational" },
          { kind: "relational", locator: "postgresql://db.example/berths" },
        ),
      "postgresql://db.example/berths",
    ],
  ])("%s: says %# and copies the same", async (words, drawn, destination) => {
    render(<ReferenceLine model={drawn()} />);
    expect(within(line()).getByText(words)).toBeInTheDocument();
    expect(within(line()).getByTitle(destination)).toHaveTextContent(destination);
    fireEvent.click(copy() as HTMLElement);
    expect(await within(line()).findByText("Copied")).toHaveAttribute("role", "status");
    expect(writeText).toHaveBeenCalledExactlyOnceWith(destination);
    // It says and copies, and opens nothing.
    expect(within(line()).queryByRole("link")).toBeNull();
    expect(within(line()).getAllByRole("button")).toHaveLength(1);
  });

  it("says what a setting configures", () => {
    const configures = [model({ title: "Charts" }).node, model({ title: "Tokens" }).node];
    const { rerender } = render(
      <ReferenceLine model={model({ stands_for: "setting" }, null, { configures })} />,
    );
    expect(within(line()).getByText("Configures Charts, Tokens")).toBeInTheDocument();
    rerender(<ReferenceLine model={model({ stands_for: "setting" })} />);
    expect(within(line()).queryByText(/^Configures/)).toBeNull();
  });

  it("says of a place it does not know that it does not, and has nothing to copy (E01-REQ-07)", () => {
    for (const stands_for of ["file", "folder", "setting"] as const) {
      const view = render(<ReferenceLine model={model({ stands_for }, at())} />);
      expect(
        within(line()).getByText("Its place in the drive is not known here"),
      ).toBeInTheDocument();
      expect(copy()).toBeNull();
      view.unmount();
    }
  });

  it("says that a clipboard refused, and says nothing of another node's", async () => {
    writeText.mockRejectedValue(new Error("no"));
    const { rerender } = render(<ReferenceLine model={model({ stands_for: "folder" }, at("a"))} />);
    fireEvent.click(copy() as HTMLElement);
    expect(await within(line()).findByRole("alert")).toHaveTextContent(
      "keeper could not copy it. Select it and copy it yourself.",
    );
    expect(within(line()).queryByText("Copied")).toBeNull();
    rerender(<ReferenceLine model={model({ stands_for: "folder" }, at("b"))} />);
    expect(within(line()).queryByRole("alert")).toBeNull();
  });

  it("says of another node that leads to the same place that nothing was copied yet", async () => {
    const { rerender } = render(<ReferenceLine model={model({ stands_for: "graph" })} />);
    fireEvent.click(copy() as HTMLElement);
    expect(await within(line()).findByText("Copied")).toBeInTheDocument();
    rerender(<ReferenceLine model={model({ id: "another", stands_for: "graph" })} />);
    expect(within(line()).getByTitle("tgdrive")).toBeInTheDocument();
    expect(within(line()).queryByText("Copied")).toBeNull();
  });
});

/** The map in the folder with a node of every reference. */
async function outside() {
  rig({ keep: true, domains: [RIVER_DOMAIN] });
  render(<RiverView />);
  await screen.findByRole("list", { name: /entries$/ });
  await enter("Outside");
}
const markIn = (el: Element | null | undefined) =>
  el?.querySelector<HTMLElement>(".journey-reference") ?? null;
/** Every reference is spoken. Only an extra fact earns a second icon (E01-REQ-04). */
function expectMark(el: Element | null | undefined, words: string) {
  const mark = markIn(el);
  if (words === "File in the drive" || words === "Folder in the drive") {
    expect(mark).toBeNull();
    expect(el).toHaveTextContent(`, ${words}`);
    return;
  }
  expect(mark).toHaveAttribute("title", words);
  expect(mark?.querySelector(".sr-only")).toHaveTextContent(`, ${words}`);
  expect(mark?.querySelector("svg")).toHaveAttribute("aria-hidden");
}
const row = (id: string) => document.querySelector<HTMLElement>(`[data-row="${id}"]`);
const button = (id: string) =>
  document.querySelector<HTMLElement>(`[data-stone-button="${id}"]`) as HTMLElement;

const WORDS: Record<string, string> = {
  ...Object.fromEntries(
    OUTSIDE.map(({ id, kind }) => [id, REFERENCES.outside[kind]?.words ?? "Outside keeper"]),
  ),
  "s-note": "File in the drive",
  [INSIDE.idea]: "Only in the graph",
  [INSIDE.watch]: "Setting in the drive",
  [INSIDE.stray]: "File in the drive",
  [INSIDE.charts]: "Folder in the drive",
  [INSIDE.settings]: "Setting in the drive",
  [INSIDE.tokens]: "What is so now",
  [INSIDE.plans]: "Only in the graph",
};

describe("words on each and a mark for an extra fact (E01-REQ-02, E01-REQ-04)", () => {
  it("marks the stone in the river, its rows and its child stones", async () => {
    await outside();
    expectMark(river().querySelector("h3"), "Only in the graph");
    for (const [id, words] of Object.entries(WORDS)) {
      expectMark(row(id), words);
      expect(row(id)).toHaveAccessibleName(new RegExp(`, ${words}(,|$)`));
    }
    for (const id of [INSIDE.charts, INSIDE.settings, INSIDE.tokens, INSIDE.plans]) {
      expectMark(button(id), WORDS[id]);
      expect(button(id)).toHaveAccessibleName(new RegExp(`, ${WORDS[id]}`));
    }
  });

  it("says it in the name of a stone that is named otherwise, and on a stone's own rows", () => {
    const node = (id: string) =>
      viewNode({ target: { server: RIVER_DOMAIN.server, domain: "tgdrive" }, node: id }).node;
    const view = { mode: "records" as const, rows: 2, sort: "title", stored: false };
    const stone = {
      node: node(INSIDE.charts),
      role: "child" as const,
      tagged: false,
      view,
      collections: 0,
      entries: 2,
      rows: [INSIDE.idea, "s-page"].map((id) => ({ node: node(id), incoming: 0, selected: false })),
      hidden_nodes: 0,
      below_priority: 0,
      hidden_edges: 0,
      unfolded: false,
    };
    render(
      <ul>
        <Stone
          stone={stone}
          place="river"
          x={0}
          y={0}
          scale={20}
          cutout={null}
          floor={null}
          scrim="scrim"
          root={false}
          selectedRow={null}
          eyebrow="Back to"
          onActivate={() => {}}
          onSelectRow={() => {}}
        />
      </ul>,
    );
    expect(button(INSIDE.charts)).toHaveAccessibleName("Back to Charts, Folder in the drive");
    expectMark(row(INSIDE.idea), "Only in the graph");
    expectMark(row("s-page"), "Web page");
  });

  it("marks what a search found, and the folders it was found in", async () => {
    await outside();
    fireEvent.click(screen.getByRole("searchbox"));
    const field = screen.getByRole("searchbox");
    fireEvent.change(field, { target: { value: "chart" } });
    fireEvent.keyDown(field, { key: "Enter" });
    // `Lost chart` lies in this folder, `Chart of the pier` in another, which stands on the bank.
    await waitFor(() => expect(row(INSIDE.chart)?.closest(".journey-found")).toBeInTheDocument());
    for (const id of [INSIDE.chart, INSIDE.stray]) {
      expectMark(row(id), "File in the drive");
      expect(row(id)).toHaveAccessibleDescription(/, File in the drive$/);
    }
    expectMark(button(INSIDE.soundings), "Folder in the drive");
  });

  it("says the reference on a read flag and only adds an icon for an extra fact", () => {
    const pins: Pin[] = ["page", "note", "gone", "early"].map((link) => ({
      kind: "node",
      link,
      title: link,
      folder: false,
    }));
    const { node } = model({ kind: "Resource", title: "Tide tables", source: "https" });
    const hit = { node, incoming: 0, collection: null, path: [] } as unknown as FinderHit;
    const note = model({ kind: "Resource", title: "Harbor walk", stands_for: "file" }).node;
    const states: Record<string, LinkState> = {
      page: { drive: RIVER_DOMAIN, hit, stone: null },
      note: { drive: RIVER_DOMAIN, hit: { ...hit, node: note }, stone: null },
      gone: "gone",
    };
    const flags = flagsOf(pins, {
      places: new Map(),
      link: (link) => states[link],
      searches: [],
      searchReading: () => ({ tone: "quiet", text: "" }),
      here: { place: null, search: null, links: [] },
    });
    const box = { left: 0, top: 0, width: 60, height: 60, form: "phone" as const, shaded: false };
    const none = () => {};
    render(
      <PlaceFlags
        flags={flags}
        boxes={flags.map((flag) => (flag === null ? null : box))}
        motion={false}
        onGo={none}
        onReading={none}
        onMenu={none}
      />,
    );
    const go = (name: string) => screen.getByRole("button", { name });
    expectMark(go("Go to Tide tables, Web page"), "Web page");
    expectMark(go("Go to Harbor walk, File in the drive"), "File in the drive");
    expect(markIn(go("Go to gone"))).toBeNull();
    expect(markIn(go("Go to early"))).toBeNull();
  });
});

describe("the Inspector (E01-REQ-05)", () => {
  it("says the reference of its mark and the whole destination, folded and unfolded", async () => {
    await outside();
    const panel = () => screen.getByRole("complementary", { name: "Inspector" });
    fireEvent.click(row("s-page") as HTMLElement);
    await screen.findByRole("complementary", { name: "Inspector" });
    for (const [id, destination] of [
      ["s-page", "https://example.org/a?b=c#d"],
      ["s-sql", "postgresql://db.example/berths"],
      ["s-note", "tgdrive/Outside/How to read them.md"],
      [INSIDE.idea, "tgdrive"],
      [INSIDE.watch, "tgdrive"],
      [INSIDE.stray, null],
    ] as const) {
      fireEvent.click(row(id) as HTMLElement);
      const title = document.querySelector(`[data-row="${id}"] .journey-face-name`)?.textContent;
      await within(panel()).findByRole("heading", { name: title ?? "" });
      for (const expanded of ["false", "true"]) {
        const toggle = within(panel()).getByTestId("journey-inspector-toggle");
        if (panel().dataset.expanded !== expanded) fireEvent.click(toggle);
        expect(panel().dataset.expanded).toBe(expanded);
        expect(within(line()).getByText(WORDS[id])).toBeInTheDocument();
        if (id === "s-page" && expanded === "false") {
          expect(within(panel()).getAllByRole("button", { name: /^Copy/ })).toHaveLength(1);
          expect(
            within(panel()).getByRole("button", { name: "Open in your browser" }),
          ).toBeEnabled();
        }
        if (destination === null) {
          expect(line()).toHaveTextContent("Its place in the drive is not known here");
          expect(copy()).toBeNull();
        } else {
          expect(within(line()).getByTitle(destination)).toHaveTextContent(destination);
        }
      }
      expect(document.querySelectorAll(".journey-reference-line")).toHaveLength(1);
    }
    fireEvent.click(row(INSIDE.watch) as HTMLElement);
    expect(await within(panel()).findByText("Configures Charts, Tokens")).toBeInTheDocument();
  });
});
