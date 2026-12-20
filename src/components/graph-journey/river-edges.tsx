/**
 * The edge layer (E02-REQ-15; layer 6 of EXPERIENCE.md › Art and layering): each `contains` and
 * `okf:links_to` edge of the frame between two drawn stones, as a smooth cubic in an SVG over the
 * stage, with its name on a pill at the middle — solid cream "Contains", dashed amber "Links to" —
 * and an arrowhead at the target only. An edge to a node with no drawn stone is skipped. The layer
 * is decorative for assistive technology: the stones and rows carry the structure.
 */
import type { GraphRiverEdgeVm } from "@/lib/core/gen/operations";
import { edgeAnchors, edgeMiddle, edgePath, type Point, STAGE } from "./layout";

export const LINKS_TO = "okf:links_to";

/** Where a drawn stone is, in percent of the stage, and how wide its label is. */
export interface StoneBox {
  x: number;
  y: number;
  width: number;
}

export interface DrawnEdge {
  id: string;
  links: boolean;
  path: string;
  middle: Point;
}

/** The edges `boxes` can draw, in stage units. */
export function drawnEdges(
  edges: readonly GraphRiverEdgeVm[],
  boxes: ReadonlyMap<string, StoneBox>,
): DrawnEdge[] {
  const toStage = (box: StoneBox): Point => ({
    x: (box.x / 100) * STAGE.width,
    y: (box.y / 100) * STAGE.height,
  });
  const out: DrawnEdge[] = [];
  for (const edge of edges) {
    if (edge.relation !== "contains" && edge.relation !== LINKS_TO) continue;
    const from = boxes.get(edge.from_stone);
    const to = boxes.get(edge.to_stone);
    if (from === undefined || to === undefined || edge.from_stone === edge.to_stone) continue;
    const width = (box: StoneBox) => (box.width / 100) * STAGE.width;
    const [start, end] = edgeAnchors(toStage(from), width(from), toStage(to), width(to));
    out.push({
      id: edge.id,
      links: edge.relation === LINKS_TO,
      path: edgePath(start, end),
      middle: edgeMiddle(start, end),
    });
  }
  return out;
}

export function RiverEdges({ edges }: { edges: readonly DrawnEdge[] }) {
  return (
    <div className="journey-edge-layer" aria-hidden>
      <svg
        aria-hidden="true"
        className="journey-edges"
        viewBox={`0 0 ${STAGE.width} ${STAGE.height}`}
        preserveAspectRatio="none"
      >
        <defs>
          <marker
            id="journey-arrow-contains"
            viewBox="0 0 10 10"
            refX="9"
            refY="5"
            markerWidth="7"
            markerHeight="7"
            orient="auto-start-reverse"
          >
            <path d="M0 0 L10 5 L0 10 Z" className="journey-arrow-contains" />
          </marker>
          <marker
            id="journey-arrow-links"
            viewBox="0 0 10 10"
            refX="9"
            refY="5"
            markerWidth="7"
            markerHeight="7"
            orient="auto-start-reverse"
          >
            <path d="M0 0 L10 5 L0 10 Z" className="journey-arrow-links" />
          </marker>
        </defs>
        {edges.map((edge) => (
          <path
            key={edge.id}
            d={edge.path}
            data-edge={edge.id}
            className={edge.links ? "journey-edge-links" : "journey-edge-contains"}
            markerEnd={`url(#${edge.links ? "journey-arrow-links" : "journey-arrow-contains"})`}
          />
        ))}
      </svg>
      {edges.map((edge) => (
        <span
          key={edge.id}
          className="journey-pill"
          data-links={edge.links ? "" : undefined}
          style={{
            left: `${(edge.middle.x / STAGE.width) * 100}%`,
            top: `${(edge.middle.y / STAGE.height) * 100}%`,
          }}
        >
          {edge.links ? "Links to" : "Contains"}
        </span>
      ))}
    </div>
  );
}
