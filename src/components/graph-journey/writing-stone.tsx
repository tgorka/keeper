import type { ReactNode } from "react";

/**
 * The replaceable parts of a River visit. Face and side supply list items positioned in
 * the plane, so hit testing, focus restoration and edge measurement use the same DOM.
 * The folded conversation has its own space below the side, even before it is opened.
 */
export interface WritingStoneSlots {
  face: ReactNode;
  side: ReactNode;
  ask?: ReactNode;
  bank: ReactNode;
}

export type StoneDrawing = Pick<WritingStoneSlots, "face" | "side"> & { edges: ReactNode };

interface Props extends WritingStoneSlots {
  /** Replacing the stones must leave the conversation mounted, including an unsent draft. */
  replace?(draw: (parts: StoneDrawing) => ReactNode): ReactNode;
  upstream: ReactNode;
  edges: ReactNode;
}

/** Preserve the order in which a keyboard or screen reader reaches the stones and their links. */
export function WritingStone(props: Props) {
  const draw = ({ face, side, edges }: StoneDrawing) => (
    <>
      <ul className="journey-stones" aria-label="Stones">
        {face}
        {props.upstream}
        {side}
      </ul>
      {edges}
    </>
  );
  return (
    <>
      {props.replace ? props.replace(draw) : draw(props)}
      {props.ask}
      {props.bank}
    </>
  );
}
