import type { Rect } from "../layout";
import { PHONE_BAR } from "../places/slots";
import type { WritingLayout } from "../writing-layout";

/**
 * Where the open conversation stands: over the side column down to its own line's foot, and at the
 * right of a map too small for the writing stone, in keeping with `journeyBounds`' room at its foot, where
 * the search bar and Options stand on the narrowest.
 */
export function talkBounds(
  layout: WritingLayout | null,
  size: { width: number; height: number },
  inspector: number,
): Rect {
  const top = 60;
  if (layout === null) {
    const width = Math.min(340, size.width - 24);
    const foot = size.width <= 630 ? PHONE_BAR : 12;
    const height = Math.max(240, size.height - inspector - top - foot);
    return { left: size.width - width - 12, top, width, height };
  }
  const { side, ask } = layout;
  const width = Math.max(300, side.width);
  return {
    left: side.left + side.width - width,
    top,
    width,
    height: ask.top + ask.height - top,
  };
}

/** Whether two boxes share any of the map. */
export const meet = (a: Rect, b: Rect): boolean =>
  a.left < b.left + b.width &&
  b.left < a.left + a.width &&
  a.top < b.top + b.height &&
  b.top < a.top + a.height;
