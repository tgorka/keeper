/**
 * The edge between a pinned place's flag and what stands in the river, when they are really related
 * (epic-journey-places, E06-REQ-13), pure: from the side of the flag that faces the river to the
 * related row, or to the stone when it is the stone or its row is not in sight. Being pinned alone
 * draws nothing. On a phone the flags stand in one row at the foot, too near for an edge to say much.
 */
import { edgeMiddle, edgePath, type Point, type Rect, STAGE, uprightPath } from "../layout";
import type { DrawnEdge, RowBox } from "../river-edges";
import type { FlagBox } from "./slots";

export interface FlagTie {
  slot: number;
  verb: string;
  /** The arrow ends on the flag. */
  inward: boolean;
  /** The row it is about; `null` is the stone itself. */
  row: string | null;
}

/** How much of a stone's rock its face takes: an edge ends where the face begins. */
const FACE = 0.89;
/** Where the rock meets the water, down its cut-out: the rest of the picture is that water. */
const FOOT = 0.935;

/** A flag as the end of an edge. */
export const flagEnd = (slot: number): string => `flag:${slot}`;

export function tieEdges(
  ties: readonly FlagTie[],
  boxes: readonly (FlagBox | null)[],
  stone: Rect | undefined,
  rows: ReadonlyMap<string, RowBox>,
  size: { width: number; height: number },
  /** The stone in the river, by its id. */
  stoneId: string,
): DrawnEdge[] {
  if (stone === undefined || size.width === 0 || size.height === 0) return [];
  const sx = STAGE.width / size.width;
  const sy = STAGE.height / size.height;
  const river: Point = {
    x: (stone.left + stone.width / 2) * sx,
    y: (stone.top + stone.height / 2) * sy,
  };
  const half = { x: (stone.width * FACE * sx) / 2, y: (stone.height * FACE * sy) / 2 };
  return ties.flatMap(({ slot, verb, inward, row }): DrawnEdge[] => {
    const box = boxes[slot];
    if (box === null || box === undefined || box.form === "phone") return [];
    const left = box.left * sx;
    const right = (box.left + box.width) * sx;
    const top = box.top * sy;
    const middle = { x: (left + right) / 2, y: top + (box.height * sy) / 2 };
    // Under the stone (the near bank's slot) it rises; from a bank it runs across.
    const under = middle.x > river.x - half.x && middle.x < river.x + half.x;
    const side = middle.x < river.x ? 1 : -1;
    const from: Point = under
      ? // It comes from behind the flag's rock; an arrow that ends there stops on its crest.
        { x: left + (right - left) * 0.62, y: top + box.height * sy * (inward ? 0.24 : 0.36) }
      : { x: side > 0 ? right : left, y: top + box.height * sy * 0.62 };
    const at = row === null ? undefined : rows.get(row);
    const to: Point =
      // From under the stone a row is behind its face: it ends at the stone's foot, whatever row it
      // is about, and its name says which.
      under
        ? { x: from.x + (river.x - from.x) / 4, y: (stone.top + stone.height * FOOT) * sy }
        : at !== undefined
          ? { x: side > 0 ? at.left : at.right, y: at.y }
          : {
              x: river.x - side * half.x,
              y: Math.max(river.y - half.y * 0.7, Math.min(river.y + half.y * 0.7, from.y)),
            };
    const [start, end] = inward ? [to, from] : [from, to];
    return [
      {
        id: `tie:${slot}:${verb}:${row ?? ""}`,
        name: verb,
        ...(inward
          ? { from: row ?? stoneId, to: flagEnd(slot) }
          : { from: flagEnd(slot), to: row ?? stoneId }),
        links: true,
        over: under,
        path: (under ? uprightPath : edgePath)(start, end),
        middle: edgeMiddle(start, end),
      },
    ];
  });
}
