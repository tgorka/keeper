/**
 * What the system's own bars cover of keeper's window, which goes on under them on a phone and a tablet (`--safe-*` in
 * `index.css`): for what is placed by numbers and not by a style, as a menu beside its button.
 */
const SIDES = ["top", "right", "bottom", "left"] as const;
export type Edges = Record<(typeof SIDES)[number], number>;

/** How far from each edge of the window a thing stands that keeps `air` pixels off the edge and off the bars. */
export function offTheBars(air = 0): Edges {
  const edges: Edges = { top: air, right: air, bottom: air, left: air };
  if (typeof document === "undefined") return edges;
  const style = getComputedStyle(document.documentElement);
  for (const side of SIDES) {
    edges[side] += Number.parseFloat(style.getPropertyValue(`--safe-${side}`)) || 0;
  }
  return edges;
}

/** The `collisionPadding` of a menu or a panel: what it was given, and the bars. */
export const besideTheBars = (air: number | Partial<Edges>): Edges => {
  if (typeof air === "number") return offTheBars(air);
  const bars = offTheBars();
  for (const side of SIDES) bars[side] += air[side] ?? 0;
  return bars;
};
