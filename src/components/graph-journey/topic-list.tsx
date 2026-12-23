/**
 * What a topic lists, by the module each thing lies in (D-63): a topic gathers pages, recordings,
 * files and tasks from everywhere, so its list says of each where it is. The modules stand in the
 * order of their priorities, each under its name, and what lies in none comes last. Inside a group
 * the rows keep the order the list has. The list is read whole before it is shown (`use-finder.ts`),
 * so a group does not grow above what somebody reads.
 *
 * It comes with the first topic somebody opens (`pressed.ts`).
 */
import "./topic-list.css";
import { type CSSProperties, useContext, useMemo } from "react";
import type { DomainVm } from "@/lib/core/gen/operations";
import { driveKey, type FinderHit } from "./atlas";
import { DriveLookContext } from "./drive-marks";
import { FaceList, type FaceListProps } from "./stone-face";

/** The name of the group of what lies in no module. */
export const ELSEWHERE = "Elsewhere";
/** After every module that has a priority. */
const UNNUMBERED = 100;

export interface ModuleGroup {
  /** The module as the first of the drives that have something in it calls it. */
  title: string;
  hits: FinderHit[];
}

const byText = (a: string, b: string): number => (a < b ? -1 : a > b ? 1 : 0);

/** `hits` in groups, one a module whatever the drives call it; `drives` are the map's, in order. */
export function byModule(
  hits: readonly FinderHit[],
  drives: readonly DomainVm[],
): readonly ModuleGroup[] {
  const groups = new Map<string, FinderHit[]>();
  for (const hit of hits) {
    const id = hit.module?.node.module ?? "";
    const group = groups.get(id);
    if (group === undefined) groups.set(id, [hit]);
    else group.push(hit);
  }
  const place = new Map(drives.map((drive, at) => [driveKey(drive), at]));
  return [...groups]
    .map(([id, hits]) => {
      const modules = hits.flatMap(({ module }) => module ?? []);
      const [first] = modules
        .map(({ drive, node }) => ({ at: place.get(driveKey(drive)) ?? drives.length, node }))
        .sort((a, b) => a.at - b.at || byText(a.node.title, b.node.title));
      // The lowest number of the drives that have something in it. Without a module: last.
      const number = modules.reduce(
        (least, { node }) => Math.min(least, node.priority_number ?? UNNUMBERED),
        Number.POSITIVE_INFINITY,
      );
      return { id, number, title: first === undefined ? ELSEWHERE : first.node.title || id, hits };
    })
    .sort((a, b) =>
      a.number === b.number ? byText(a.title, b.title) || byText(a.id, b.id) : a.number - b.number,
    );
}

/** A share of the stone's width, within two bounds, in whole pixels. */
const sized = (width: number, share: number, least: number, most: number): number =>
  Math.round(Math.max(least, Math.min(most, width * share)));

export interface TopicListProps extends FaceListProps<FinderHit> {
  /** The stone's width, which its rows are as high as. */
  width: number;
}

export function TopicList({ width, ...list }: TopicListProps) {
  const { items, pitch, renderRow } = list;
  const { atlas } = useContext(DriveLookContext);
  const drives = atlas?.drives;
  const { rows, heads } = useMemo(() => {
    const groups = byModule(items, drives ?? []);
    return {
      rows: groups.flatMap(({ hits }) => hits),
      heads: new Map(groups.map(({ title, hits }) => [hits[0], title])),
    };
  }, [items, drives]);

  const head = sized(width, 0.056, 25, 34);
  const row =
    typeof pitch === "function" ? pitch : sized(width, pitch.share, pitch.least, pitch.most);
  const height = useMemo(
    () => (hit: FinderHit) =>
      (typeof row === "function" ? row(hit) : row) + (heads.has(hit) ? head : 0),
    [row, head, heads],
  );
  return (
    <FaceList
      {...list}
      items={rows}
      pitch={height}
      renderRow={(hit) => {
        const title = heads.get(hit);
        return (
          <div
            className="journey-topic-row"
            style={{ height: height(hit), "--topic-head": `${head}px` } as CSSProperties}
          >
            {title !== undefined && (
              <h4 className="journey-topic-module" title={title}>
                {title}
              </h4>
            )}
            {renderRow(hit)}
          </div>
        );
      }}
    />
  );
}
