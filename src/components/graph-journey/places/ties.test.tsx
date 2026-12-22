/** The edge from a flag to what stands in the river: which way it goes, and where it ends. */
import { render } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { STAGE } from "../layout";
import { RiverEdges } from "../river-edges";
import type { FlagBox } from "./slots";
import { type FlagTie, tieEdges } from "./ties";

/** A map the size of the stage: its pixels are the stage's. */
const SIZE = { width: STAGE.width, height: STAGE.height };
const STONE = { left: 540, top: 170, width: 640, height: 560 };
const box = (left: number, top: number): FlagBox => ({
  left,
  top,
  width: 320,
  height: 160,
  form: "full",
});
/** The left bank above, and the near bank in the middle. */
const BOXES = [box(20, 90), null, null, null, box(700, 760)];

const tie = (slot: number, more: Partial<FlagTie> = {}): FlagTie => ({
  slot,
  verb: "Finds",
  inward: false,
  row: null,
  ...more,
});
/** Where a path begins and ends, and the points it leaves and arrives by. */
function course(path: string) {
  const n = path.match(/-?[\d.]+/g)?.map(Number) ?? [];
  const at = (i: number) => ({ x: n[i], y: n[i + 1] });
  return { from: at(0), leaves: at(2), arrives: at(4), to: at(6) };
}
const edge = (one: FlagTie, rows = new Map()) =>
  tieEdges([one], BOXES, STONE, rows, SIZE, "stone")[0];

describe("tieEdges", () => {
  it("rises from the near bank to the foot of the rock, its arrow upright", () => {
    const rows = new Map([["row", { left: 600, right: 1100, y: 400 }]]);
    for (const row of [null, "row"]) {
      const { from, arrives, to } = course(edge(tie(4, { row }), rows).path);
      expect(arrives.x).toBe(to.x);
      expect(arrives.y).toBeGreaterThan(to.y);
      // The rock, and not the strip of water under it that its picture has too.
      expect(to.y).toBeGreaterThan(STONE.top + STONE.height * 0.9);
      expect(to.y).toBeLessThan(STONE.top + STONE.height * 0.95);
      expect(from.y).toBeGreaterThan(BOXES[4]?.top ?? 0);
    }
  });

  it("falls to the flag when it is about the flag, and stops in sight on its rock", () => {
    const { arrives, to } = course(edge(tie(4, { inward: true })).path);
    expect(arrives.x).toBe(to.x);
    expect(arrives.y).toBeLessThan(to.y);
    expect(to.y).toBeLessThan(760 + 160 * 0.3);
  });

  it("runs across from a bank, to the row it is about", () => {
    const rows = new Map([["row", { left: 600, right: 1100, y: 400 }]]);
    const drawn = edge(tie(0, { row: "row" }), rows);
    const { arrives, to } = course(drawn.path);
    expect(to).toEqual({ x: 600, y: 400 });
    expect(arrives.y).toBe(to.y);
    expect(drawn.over).toBe(false);
  });

  it("is drawn on the stone only when it ends in front of it", () => {
    const { container } = render(
      <RiverEdges edges={[edge(tie(4)), edge(tie(0))]} onName={() => {}} />,
    );
    const drawnIn = (layer: string) =>
      [...container.querySelectorAll<HTMLElement>(`${layer} [data-edge]`)].map(
        ({ dataset }) => dataset.edge,
      );
    expect(drawnIn("[data-over]")).toEqual(["tie:4:Finds:"]);
    expect(drawnIn("[data-under]")).toEqual(["tie:0:Finds:"]);
  });
});
