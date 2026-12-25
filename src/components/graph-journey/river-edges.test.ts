/** Where an edge's name stands: on its curve, and over no control of the opened stone. */
import { describe, expect, it } from "vitest";
import { edgeMiddle } from "./layout";
import { drawnEdges, edgePoint, LINKS_TO, type NameRoom, namePoint } from "./river-edges";

const room: NameRoom = {
  taken: { left: 600, top: 200, width: 500, height: 500 },
  width: (name) => name.length * 8,
  height: 30,
};
const over = ({ x, y }: { x: number; y: number }, name: string) =>
  x + room.width(name) / 2 > 600 && x - room.width(name) / 2 < 1100 && y + 15 > 200 && y - 15 < 700;

describe("an edge's name", () => {
  it("stands at the middle of its curve where nothing is in the way", () => {
    const [from, to] = [
      { x: 100, y: 300 },
      { x: 400, y: 500 },
    ];
    expect(namePoint(from, to, "Contains", room)).toEqual(edgeMiddle(from, to));
    expect(edgePoint(from, to, 0)).toEqual(from);
    expect(edgePoint(from, to, 1)).toEqual(to);
  });

  it.each([
    ["from a stone at the left to a row", { x: 300, y: 120 }, { x: 1000, y: 260 }],
    ["from a stone above to a row", { x: 1250, y: 90 }, { x: 1010, y: 260 }],
    ["from the stone out to the right", { x: 700, y: 400 }, { x: 1300, y: 600 }],
  ])("keeps off the stone's face %s", (_, from, to) => {
    const middle = namePoint(from, to, "Links to");
    expect(middle).toEqual(edgeMiddle(from, to));
    expect(over(middle, "Links to") || middle.x > 1100).toBe(true);
    expect(over(namePoint(from, to, "Links to", room), "Links to")).toBe(false);
  });

  it("stays at the middle where the whole curve lies over the face", () => {
    const [from, to] = [
      { x: 700, y: 300 },
      { x: 1000, y: 600 },
    ];
    expect(namePoint(from, to, "Links to", room)).toEqual(edgeMiddle(from, to));
  });
});

it("lands each incoming arrow on the full row and keeps the names by their own sources", () => {
  const edges = ["bottom", "top", "middle"].map((id) => ({
    id,
    from: id,
    from_stone: id,
    to: "row",
    to_stone: "folder",
    relation: LINKS_TO,
  }));
  const boxes = new Map([
    ["folder", { x: 50, y: 50, width: 40 }],
    ["top", { x: 88, y: 20, width: 14 }],
    ["middle", { x: 88, y: 46, width: 14 }],
    ["bottom", { x: 88, y: 72, width: 14 }],
  ]);
  const rows = new Map([["row", { left: 620, right: 1090, y: 320 }]]);
  const links = drawnEdges(edges, boxes, rows, { ...room, writing: true });
  const ends = links.map((link) => Number(link.path.split(" ").at(-1)));
  expect(ends[1]).toBeLessThan(ends[2]);
  expect(ends[2]).toBeLessThan(ends[0]);
  for (const link of links) {
    expect(link.over).toBe(true);
    expect(link.path).toMatch(/, 1090 [\d.]+$/);
    expect(over(link.middle, link.name)).toBe(false);
    expect(link.middle.x).toBeGreaterThan(1250);
  }
  expect(drawnEdges(edges, boxes, rows, room).some((link) => link.over)).toBe(false);
});
