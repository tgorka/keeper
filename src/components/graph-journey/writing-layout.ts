import { journeyPlane, type LandscapeId, type PlacedStone, type Rect } from "./layout";
import type { FlagBox } from "./places/slots";

const clamp = (n: number, min: number, max: number) => Math.max(min, Math.min(n, max));

/** One rock of a multi-stone room (`stone-room.ts`, D-123), positioned in map CSS px. */
export interface PlacedRoomStone {
  readonly id: string;
  readonly rect: Rect;
}

export interface WritingLayout {
  river: Rect;
  parent: Rect;
  side: Rect;
  ask: Rect;
  flags: (FlagBox | null)[];
  pins: Rect | null;
  shift: number;
  house: { left: number; top: number };
  /** Whether a room's rock leaves enough free water to its right for the Ask bar and conversation. */
  askBeside?: boolean;
  /** Several rocks for a multi-stone room, left to right; absent for single-stone layouts. */
  stones?: readonly PlacedRoomStone[];
}

/** All positions are CSS pixels of the measured map, excluding the application menu. */
export function writingLayout(
  size: { width: number; height: number },
  scene: LandscapeId,
  inspector: number,
  filled: readonly boolean[],
  showPins = false,
): WritingLayout | null {
  const { width, height } = size;
  if (width < 940 || height < 600) return null;

  // A flag keeps its shortcut, even when its neighbours are taken down. Only occupied
  // slots take up room. Keep the same foot with fewer flags so a pin cannot shrink the list.
  const count = filled.filter(Boolean).length;
  const gap = clamp(width * 0.009, 6, 16);
  // Pins has a foot of its own. A wider gap separates it from the numbered flags.
  const pinsWidth = 112;
  const extra = showPins ? pinsWidth + (count ? gap * 2 : 0) : 0;
  const flagWidth = Math.min(234, (width - 24 - extra - gap * 4) / 5);
  const flagHeight = clamp(height * 0.067, 51, 64);
  const foot = height - inspector - (inspector ? 13 : clamp(height * 0.036, 18, 40));
  const bankTop = foot - flagHeight;
  const span = count * flagWidth + Math.max(0, count - 1) * gap + extra;
  const start = (width - span) / 2;
  const pins = showPins
    ? { left: start + span - pinsWidth, top: foot - 48, width: pinsWidth, height: 48 }
    : null;
  let index = 0;
  const flags = filled.map((up): FlagBox | null =>
    up
      ? {
          form: "compact",
          left: start + index++ * (flagWidth + gap),
          top: bankTop,
          height: flagHeight,
          width: flagWidth,
          shaded: inspector > 0,
        }
      : null,
  );

  const top = inspector ? 70 : clamp(height * 0.11, 78, 130);
  const bottom = bankTop - 12;
  const rockWidth = Math.min(868, width * 0.556);
  const left = Math.max(width * 0.16, width * 0.44 - rockWidth / 2);
  const river = { left, top, width: rockWidth, height: bottom - top };
  const channel = clamp(width * 0.013, 12, 24);
  const sideLeft = left + rockWidth + channel;
  const sideWidth = Math.min(418, width - sideLeft - channel);
  const middle = sideLeft + sideWidth / 2;
  const askWidth = Math.min(310, sideWidth * 0.9);
  const ask = { left: middle - askWidth / 2, top: bottom - 64, width: askWidth, height: 46 };
  const sideTop = Math.max(75, Math.min(height * 0.24, ask.top - 244));
  const sideHeight = Math.min(sideWidth * 0.96, ask.top - sideTop - 56);
  const side = {
    left: sideLeft,
    top: sideTop + (ask.top - 56 - sideTop - sideHeight) / 2,
    width: sideWidth,
    height: sideHeight,
  };
  const parentWidth = Math.min(255, left - 12);
  const parentHeight = Math.min(parentWidth * 0.79, (bottom - top) * 0.34);
  const parent = {
    left: (left - parentWidth) / 2,
    top: Math.min(bottom - parentHeight, height * 0.455),
    width: parentWidth,
    height: parentHeight,
  };
  // Move the whole cover, including its masks and hit testing. Spend only the available
  // horizontal crop. The houses sit at different points in the three original paintings.
  const plane = journeyPlane(size, "cover");
  const shift = Math.min(-plane.left, plane.width * (scene === "bend" ? 0.064 : 0.08));
  const house = {
    left: clamp(
      plane.left + shift + plane.width * { bend: 0.19, bridge: 0.124, falls: 0.14 }[scene],
      70,
      left - 47,
    ),
    top: Math.max(
      58,
      plane.top + plane.height * { bend: 0.246, bridge: 0.237, falls: 0.23 }[scene],
    ),
  };
  return { river, parent, side, ask, flags, pins, shift, house };
}

/** A search answer, a place and incoming links have their own neighbours in the side column. */
export function writingBounds(layout: WritingLayout, placed: readonly PlacedStone[]) {
  const { river, parent, side, ask } = layout;
  const bounds = new Map<string, Rect>();
  const neighbours = placed.filter((p) => p.place === "right" || p.place === "source");
  const available = ask.top - 82;
  const step = Math.min(190, available / Math.max(1, neighbours.length));
  const h = step - 10;
  const w = Math.min(side.width, Math.max(220, h * 2.1));
  const first = 70 + (available - step * neighbours.length) / 2;
  for (const p of placed) {
    bounds.set(
      p.stone.node.id,
      p.place === "river"
        ? river
        : p.place === "parent"
          ? parent
          : {
              left: side.left + (side.width - w) / 2,
              top: first + step * neighbours.indexOf(p),
              width: w,
              height: h,
            },
    );
  }
  return bounds;
}
