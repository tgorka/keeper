/**
 * A relationship is a question (E06-REQ-32): what an edge's name says and does, which drive a
 * relation is in, what is asked of it, and the note at the name, over the fixture's three drives.
 */
import { act, fireEvent, render, screen } from "@testing-library/react";
import axe from "axe-core";
import { useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { CoreClient } from "@/lib/core";
import type { GraphFindInput, GraphRiverInput, GraphRiverNodeVm } from "@/lib/core/gen/operations";
import {
  findNodes,
  RIVER_DRIVES,
  RIVER_IDS,
  resetRiverFixture,
  riverFrame,
  TEAM_IDS,
} from "../../../../dev/river-fixture";
import { Atlas, type AtlasAsk, driveKey } from "../atlas";
import { type DrawnEdge, drawnEdges, FOUND_IN, RiverEdges, type StoneBox } from "../river-edges";
import { RelationNote, relationQuestions } from "./relation";
import { nodesOn, PLACE_END, type Relation, relationOf } from "./relation-of";

const [TG, NE] = RIVER_DRIVES;
const ASK: AtlasAsk = {
  focus: null,
  page: 0,
  pageSize: 4,
  minPriority: "normal",
  selected: null,
  hidden: [],
};

/** A frame of the map with every edge between its stones drawn. */
async function map(ask: Partial<AtlasAsk> = {}) {
  const call = async (operation: string, input: unknown) =>
    operation === "graph.river"
      ? riverFrame(input as GraphRiverInput)
      : findNodes(input as GraphFindInput);
  const atlas = new Atlas({ call } as unknown as Pick<CoreClient, "call">, RIVER_DRIVES);
  // A link names a node of its drive before the map has walked to it.
  for (const id of [ask.focus, ask.selected]) if (id != null) atlas.idOf(TG, id);
  const frame = await atlas.river({ ...ASK, ...ask });
  const boxes = new Map<string, StoneBox>(
    frame.stones.map(({ node }, i) => [node.id, { x: 10 * i, y: 50, width: 5 }]),
  );
  const nodes = nodesOn(frame.stones, frame.selected);
  const edges = drawnEdges(frame.edges, boxes);
  const between = (from: string, to: string): DrawnEdge => {
    const title = (id?: string) => nodes.get(id ?? "")?.title;
    const found = edges.find((edge) => title(edge.from) === from && title(edge.to) === to);
    if (found === undefined) throw new Error(`no edge from ${from} to ${to}`);
    return found;
  };
  return { atlas, nodes, edges, between };
}

const END = { link: "keeper://d/tgdrive/node/x", kind: "Resource" };
const LINK: Relation = {
  edge: "l-1",
  name: "Links to",
  from: { id: "f-plan", title: "Harbor plan", ...END },
  to: { id: "f-brief", title: "Harbor project brief", ...END },
  drive: TG,
};
const HOLDS: Relation = {
  ...LINK,
  name: "Contains",
  from: { id: "n-harbor", title: "Harbor", ...END, kind: "Collection" },
};

beforeEach(() => resetRiverFixture());

describe("an edge's name", () => {
  const titles: Record<string, string> = { a: "Harbor plan", b: "Harbor\nproject brief" };
  const edges = drawnEdges(
    [
      { id: "l", relation: "okf:links_to", from: "a", to: "b", from_stone: "a", to_stone: "b" },
      { id: "c", relation: "contains", from: "b", to: "gone", from_stone: "b", to_stone: "a" },
    ],
    new Map([
      ["a", { x: 10, y: 10, width: 5 }],
      ["b", { x: 60, y: 40, width: 5 }],
    ]),
  );

  it("is drawing alone while nothing asks about it", () => {
    render(<RiverEdges edges={edges} titleOf={(id) => titles[id]} />);
    expect(screen.queryAllByRole("button")).toHaveLength(0);
    expect(screen.queryByRole("group")).toBeNull();
    const drawn = [
      ...document.querySelectorAll(".journey-edge-layer[aria-hidden] > .journey-pill"),
    ];
    expect(drawn.map((pill) => pill.textContent)).toEqual(["Links to", "Contains"]);
  });

  it("says the whole relation as a button, and hands itself over when it is pressed", () => {
    const onName = vi.fn();
    render(<RiverEdges edges={edges} titleOf={(id) => titles[id]} onName={onName} />);
    const name = screen.getByRole("button", { name: "Harbor plan links to Harbor project brief" });
    expect(name).toHaveAttribute("aria-haspopup", "dialog");
    expect(name).toHaveTextContent("Links to");
    fireEvent.click(name);
    expect(onName).toHaveBeenCalledExactlyOnceWith(edges[0], name);
    // An end nobody can name leaves the relation's own name.
    expect(screen.getByRole("button", { name: "Contains" })).toBeInTheDocument();
    expect(document.querySelector("svg.journey-edges")?.closest("[aria-hidden]")).not.toBeNull();
  });
});

describe("which drive a relation is in", () => {
  it("is the first on the map that has both ends of a merged stone, with its own ids", async () => {
    const { atlas, nodes, between } = await map();
    const edge = between("All drives", "Session records");
    expect(edge.to).toContain("+");
    const relation = relationOf(edge, nodes, atlas);
    expect(relation).toMatchObject({
      name: "Contains",
      drive: TG,
      from: { id: RIVER_IDS.root, title: "tgdrive", kind: "Collection" },
      to: { id: RIVER_IDS.sessions, title: "Session records" },
    });
    expect(relationOf(edge, nodes, atlas, [driveKey(TG)])).toMatchObject({
      drive: NE,
      from: { id: TEAM_IDS.root, title: "neuradrive" },
      to: { id: TEAM_IDS.sessions },
    });
  });

  it("is the one a folder of a merged stone is in, though another drive comes first", async () => {
    const { atlas, nodes, between } = await map({ page: 1 });
    expect(relationOf(between("All drives", "Company wiki"), nodes, atlas)).toMatchObject({
      drive: NE,
      from: { title: "neuradrive" },
      to: { id: TEAM_IDS.wiki },
    });
  });

  it("joins the files a link joins, not the stones they are drawn on", async () => {
    const { atlas, nodes, between } = await map({
      focus: RIVER_IDS.y2026,
      selected: RIVER_IDS.harborWalk,
    });
    expect(relationOf(between("Dawn survey", "Harbor walk"), nodes, atlas)).toMatchObject({
      edge: "l-dawn",
      name: "Links to",
      drive: TG,
      from: { id: RIVER_IDS.dawnSurvey, title: "Dawn survey", kind: "Resource" },
      to: { id: RIVER_IDS.harborWalk },
    });
  });

  it("is none for what the map alone knows, and there is no relation without both ends", async () => {
    const { atlas, nodes, edges } = await map();
    const stone = { id: "the-search", title: "“harbor”", link: "", kind: "Collection" };
    nodes.set(stone.id, stone as GraphRiverNodeVm);
    const found = { ...edges[0], name: "Found in", from: stone.id, to: RIVER_IDS.notes };
    const relation = relationOf(found, nodes, atlas);
    expect(relation).toMatchObject({ drive: null, from: stone, to: { id: RIVER_IDS.notes } });
    expect(relationQuestions(relation as Relation)).toEqual([]);
    expect(FOUND_IN).toBe("found-in");
    expect(relationOf({ ...found, to: "not drawn" }, nodes, atlas)).toBeNull();
    expect(relationOf({ ...found, from: undefined }, nodes, atlas)).toBeNull();
  });
});

// Every text here was run on keeper-cypher itself (river/search-5.1), with these ids and worse.
describe("what a relation asks", () => {
  const asked = (relation: Relation) =>
    relationQuestions(relation).map(({ question }) => question.text);

  it("asks a link both ways, in its own drive, under a plain sentence", () => {
    expect(relationQuestions(LINK)).toEqual([
      {
        label: "Files linked from Harbor plan",
        question: {
          text: "MATCH (note {id: 'f-plan'})-[:links_to]->(thing)\nRETURN DISTINCT thing\nORDER BY thing.name",
          how: "cypher",
          sentence: "Files linked from Harbor plan",
          drives: [driveKey(TG)],
          under: null,
          kind: null,
          priorities: [],
          tags: [],
          excludedTags: [],
          properties: [],
        },
      },
      {
        label: "What links to Harbor project brief",
        question: expect.objectContaining({
          text: "MATCH (thing)-[:links_to]->(note {id: 'f-brief'})\nRETURN DISTINCT thing\nORDER BY thing.name",
          sentence: "What links to Harbor project brief",
        }),
      },
    ]);
  });

  it("asks what a folder holds at any depth, and what is beside the item", () => {
    expect(relationQuestions(HOLDS).map(({ label }) => label)).toEqual([
      "Everything in Harbor, at any depth",
      "What is beside Harbor project brief",
    ]);
    expect(asked(HOLDS)).toEqual([
      "MATCH (folder {id: 'n-harbor'})-[:contains*]->(thing)\nRETURN DISTINCT thing\nORDER BY thing.name",
      "MATCH (item {id: 'f-brief'})<-[:contains]-(folder)-[:contains]->(thing)\nRETURN DISTINCT thing\nORDER BY thing.name",
    ]);
  });

  it("writes an id so it can end nothing, and a title nowhere but in the sentence", () => {
    const title = "It's \\ \"here\"\nand there'}) RETURN 1";
    const [first] = relationQuestions({
      ...LINK,
      from: { ...LINK.from, id: "it's\\ \n\r\t'}) RETURN 1 //", title },
    });
    expect(first.question.text.split("\n")[0]).toBe(
      "MATCH (note {id: 'it\\'s\\\\ \\n\\r\\t\\'}) RETURN 1 //'})-[:links_to]->(thing)",
    );
    expect(first.label).toBe("Files linked from It's \\ \"here\" and there'}) RETURN 1");
  });

  it("asks nothing about a relation no graph holds", () => {
    expect(asked({ ...LINK, drive: null })).toEqual([]);
    expect(asked({ ...LINK, name: "Records into" })).toEqual([]);
  });
});

describe("the note at the name", () => {
  /** The map with one name on it, as the River view holds the note. */
  function note(relation: Relation = LINK) {
    const heard = { onAsk: vi.fn(), onGo: vi.fn(), onMapKey: vi.fn(), onMapClick: vi.fn() };
    let redraw: (named: boolean) => void = () => {};
    function Held() {
      const [anchor, setAnchor] = useState<HTMLElement | null>(null);
      const [named, setNamed] = useState(true);
      redraw = setNamed;
      return (
        // biome-ignore lint/a11y/noStaticElementInteractions: the river map's own shape
        <div className="journey-map" onKeyDown={heard.onMapKey} onClick={heard.onMapClick}>
          <div data-place="river">
            <button type="button" data-stone-button="n">
              2026
            </button>
          </div>
          <p>Water</p>
          {named && (
            <button type="button" onClick={(event) => setAnchor(event.currentTarget)}>
              {relation.name}
            </button>
          )}
          {anchor !== null && (
            <RelationNote
              relation={relation}
              anchor={anchor}
              onAsk={heard.onAsk}
              onGo={heard.onGo}
              onClose={() => setAnchor(null)}
            />
          )}
        </div>
      );
    }
    render(<Held />);
    const name = screen.getByRole("button", { name: relation.name });
    name.focus();
    fireEvent.click(name);
    heard.onMapClick.mockClear();
    return { ...heard, name, redraw: (named: boolean) => act(() => redraw(named)) };
  }
  const press = (el: Element) => {
    fireEvent.pointerDown(el, { button: 0 });
    const kept = !fireEvent.mouseDown(el, { button: 0 });
    fireEvent.pointerUp(el, { button: 0 });
    fireEvent.click(el);
    return kept;
  };

  it("says the relation, where it is, both ends and what can be asked", async () => {
    note();
    const dialog = screen.getByRole("dialog", {
      name: "Harbor plan links to Harbor project brief",
    });
    expect(dialog).toHaveTextContent("Harbor planlinks toHarbor project brief");
    expect(dialog).toHaveTextContent("in tgdrive");
    expect(
      screen
        .getAllByRole("button")
        .slice(2)
        .map((one) => one.textContent),
    ).toEqual([
      "Harbor plan",
      "Harbor project brief",
      "Files linked from Harbor plan",
      "What links to Harbor project brief",
    ]);
    expect(screen.getByRole("button", { name: "Go to Harbor plan" })).toHaveFocus();
    const { violations } = await axe.run(dialog, { resultTypes: ["violations"] });
    expect(violations.map(({ id }) => id)).toEqual([]);
  });

  it("closes before it asks or goes", () => {
    const asks = note();
    press(screen.getByRole("button", { name: "What links to Harbor project brief" }));
    expect(asks.onAsk).toHaveBeenCalledExactlyOnceWith(relationQuestions(LINK)[1].question);
    expect(screen.queryByRole("dialog")).toBeNull();
    fireEvent.click(asks.name);
    press(screen.getByRole("button", { name: "Go to Harbor project brief" }));
    expect(asks.onGo).toHaveBeenCalledExactlyOnceWith(LINK.to);
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("closes on Escape alone: the map hears nothing, and focus is on the name", () => {
    const { name, onMapKey } = note();
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowLeft" });
    fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(name).toHaveFocus();
    expect(onMapKey).not.toHaveBeenCalled();
    // Its answer is given: the next Escape is the map's.
    fireEvent.keyDown(name, { key: "Escape" });
    expect(onMapKey).toHaveBeenCalledOnce();
  });

  it("closes on a press on the scenery, which does nothing else and leaves focus on the name", () => {
    const { name, onMapClick } = note();
    expect(press(screen.getByText("Water"))).toBe(true);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(name).toHaveFocus();
    expect(onMapClick).not.toHaveBeenCalled();
    expect(press(screen.getByText("Water"))).toBe(false);
    expect(onMapClick).toHaveBeenCalledOnce();
  });

  it("closes on a press on a stone, which is the stone's", () => {
    const { onMapClick } = note();
    expect(press(screen.getByRole("button", { name: "2026" }))).toBe(false);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(onMapClick).toHaveBeenCalledOnce();
  });

  it("goes when focus is taken elsewhere, and leaves it there", () => {
    note();
    const elsewhere = screen.getByRole("button", { name: "2026" });
    act(() => elsewhere.focus());
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(elsewhere).toHaveFocus();
  });

  it("keeps Tab in itself, both ways", () => {
    note();
    const [first, last] = [
      screen.getByRole("button", { name: "Go to Harbor plan" }),
      screen.getByRole("button", { name: "What links to Harbor project brief" }),
    ];
    fireEvent.keyDown(first, { key: "Tab", shiftKey: true });
    expect(last).toHaveFocus();
    fireEvent.keyDown(last, { key: "Tab" });
    expect(first).toHaveFocus();
  });

  it("goes with its edge, and focus goes to the stone in the river", () => {
    const { redraw } = note();
    redraw(false);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByRole("button", { name: "2026" })).toHaveFocus();
  });

  it("says a relation of the map alone without a drive or a question", () => {
    note({
      ...LINK,
      name: "Records into",
      from: { id: "recordings", title: "Recordings", link: "", kind: PLACE_END },
      drive: null,
    });
    const dialog = screen.getByRole("dialog", {
      name: "Recordings records into Harbor project brief",
    });
    expect(dialog).not.toHaveTextContent("in tgdrive");
    expect(screen.queryByRole("list")).toBeNull();
  });
});
