/**
 * What an edge of the map is about, before anybody asks (JP/AD-11): its two ends and the drive that
 * holds it. The note that says it comes with the press on its name (`relation.tsx`).
 */
import type { DomainVm, GraphRiverNodeVm, GraphRiverStoneVm } from "@/lib/core/gen/operations";
import { type Atlas, driveKey } from "../atlas";
import type { DrawnEdge } from "../river-edges";

export interface RelationEnd {
  /** The node's own id in the relation's drive; the map's id where the relation is in no drive. */
  id: string;
  title: string;
  link: string;
  /** The node's kind, or {@link PLACE_END} for a feature's stone. */
  kind: string;
}

export interface Relation {
  /** The edge's id on the map. */
  edge: string;
  /** As the edge is named: "Links to". */
  name: string;
  from: RelationEnd;
  to: RelationEnd;
  /** The drive whose graph holds it; `null` for what the map alone knows ("Found in", a place's tie). */
  drive: DomainVm | null;
}

/** An end that is no node: a feature's own stone. */
export const PLACE_END = "Place";

/** Every node drawn on the map, by its id there: the stones, their rows and the selected one. */
export function nodesOn(
  stones: readonly GraphRiverStoneVm[],
  selected?: GraphRiverNodeVm | null,
): Map<string, GraphRiverNodeVm> {
  const out = new Map<string, GraphRiverNodeVm>();
  if (selected != null) out.set(selected.id, selected);
  for (const { rows } of stones) for (const { node } of rows) out.set(node.id, node);
  for (const { node } of stones) out.set(node.id, node);
  return out;
}

/**
 * The relation `edge` draws; `null` when an end of it is not among `nodes`. A stone may be folders of
 * several drives: the relation is in the first drive on the map that has both ends, and there the
 * root of all drives is that drive.
 */
export function relationOf(
  edge: DrawnEdge,
  nodes: ReadonlyMap<string, GraphRiverNodeVm>,
  atlas: Pick<Atlas, "placesOf" | "isRoot" | "several">,
  hidden: readonly string[] = [],
): Relation | null {
  const [from, to] = [nodes.get(edge.from ?? ""), nodes.get(edge.to ?? "")];
  if (from === undefined || to === undefined) return null;
  const targets = atlas.placesOf(to.id);
  const drive =
    atlas
      .placesOf(from.id)
      .map((place) => place.drive)
      .find(
        (one) =>
          !hidden.includes(driveKey(one)) &&
          targets.some((place) => driveKey(place.drive) === driveKey(one)),
      ) ?? null;
  const end = ({ id, title, link, kind }: GraphRiverNodeVm): RelationEnd => {
    if (drive === null) return { id, title, link, kind };
    const own = atlas.placesOf(id).find((place) => driveKey(place.drive) === driveKey(drive));
    return {
      id: own?.id ?? id,
      title: atlas.several && atlas.isRoot(id) ? drive.domain : title,
      link,
      kind,
    };
  };
  return { edge: edge.id, name: edge.name, from: end(from), to: end(to), drive };
}
