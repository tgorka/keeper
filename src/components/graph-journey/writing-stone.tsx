import type { ReactNode } from "react";
import type { Rect } from "./layout";

/**
 * The replaceable parts of a River visit. Face and side supply list items positioned in
 * the plane, so hit testing, focus restoration and edge measurement use the same DOM.
 * The folded conversation has its own space below the side, even before it is opened.
 */
export interface WritingStoneSlots {
  face: ReactNode;
  side: ReactNode;
  ask?: (bounds: Rect) => ReactNode;
  bank: ReactNode;
}

interface Props extends WritingStoneSlots {
  upstream: ReactNode;
  edges: ReactNode;
  askBounds?: Rect;
}

/** Preserve the order in which a keyboard or screen reader reaches the stones and their links. */
export function WritingStone({ face, upstream, side, edges, ask, askBounds, bank }: Props) {
  return (
    <>
      <ul className="journey-stones" aria-label="Stones">
        {face}
        {upstream}
        {side}
      </ul>
      {edges}
      {askBounds && ask?.(askBounds)}
      {bank}
    </>
  );
}
