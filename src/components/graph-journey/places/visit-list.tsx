/**
 * What an arrow unfolds (MW/AD-5): this window's visits that way as the entries of the map's own menu,
 * the nearest first, and the way to the whole history. The first list asked for loads it.
 */
import { useContext } from "react";
import type { DomainVm } from "@/lib/core/gen/operations";
import { driveKey } from "../atlas";
import type { RiverMenuEntry } from "../context-menu";
import { DriveLookContext, DriveMark, NodeDrives } from "../drive-marks";
import type { PlaceIcon } from "./contract";
import { PlaceGlyph } from "./icons";
import type { Visit } from "./visits";

export interface VisitListInput {
  /** The nearest first. */
  visits: readonly Visit[];
  /** Whether `focus` is the root of the map. */
  isRoot(focus: string): boolean;
  /** A feature's own icon; `undefined` where it is not here now. */
  placeIcon(id: string): PlaceIcon | undefined;
  choose(visit: Visit): void;
  /** To the stone with all that is kept; absent where nothing is. */
  whole?(): void;
}

function Marks({ drives }: { drives: readonly DomainVm[] }) {
  return (
    <span className="journey-drive-marks">
      <span className="sr-only">, in {drives.map(({ domain }) => domain).join(", ")}</span>
      {drives.map((drive) => (
        <DriveMark key={driveKey(drive)} drive={drive} />
      ))}
    </span>
  );
}

/** The drives a question asks, where it is not all of them. */
function AskedDrives({ keys }: { keys: readonly string[] | null }) {
  const { atlas } = useContext(DriveLookContext);
  if (keys === null || atlas === null || !atlas.several) return null;
  const drives = atlas.drives.filter((drive) => keys.includes(driveKey(drive)));
  return drives.length === 0 ? null : <Marks drives={drives} />;
}

/** What a visit led to: its icon, that in words, and what it is called. */
function shown(visit: Visit, { isRoot, placeIcon }: VisitListInput) {
  const { stand, request, title, row, file } = visit;
  if (stand.at === "room") return { icon: "window" as const, kind: "View", title };
  if (file != null) return { icon: "file" as const, kind: "File", title };
  if (stand.at === "place") {
    return { icon: placeIcon(stand.id) ?? ("pin" as const), kind: "Feature", title };
  }
  if (stand.at === "answer") return { icon: "search" as const, kind: "Search", title };
  if (row?.connections) return { icon: "file" as const, kind: "Connections", title };
  if (request.focus === null || isRoot(request.focus)) {
    return { icon: "drive" as const, kind: "Drives", title };
  }
  // Two visits to one folder may differ by the row alone.
  const picked = row?.node?.title;
  return {
    icon: "folder" as const,
    kind: "Folder",
    title: picked === undefined ? title : `${title} › ${picked}`,
  };
}

export function visitEntries(input: VisitListInput): RiverMenuEntry[] {
  const { visits, choose, whole } = input;
  const entries = visits.map((visit, index): RiverMenuEntry => {
    const { icon, kind, title } = shown(visit, input);
    const { stand, request, file } = visit;
    return {
      kind: "item",
      id: `visit-${index}`,
      label: title,
      icon: (
        <span title={kind}>
          <PlaceGlyph icon={icon} className="size-3.5" />
        </span>
      ),
      end: (
        <>
          <span className="sr-only">, {kind}</span>
          {stand.at === "room" ? null : file != null ? (
            <Marks drives={[file.place.drive]} />
          ) : stand.at === "answer" ? (
            <AskedDrives keys={stand.question.drives} />
          ) : (
            stand.at === "map" && request.focus !== null && <NodeDrives id={request.focus} />
          )}
        </>
      ),
      onSelect: () => choose(visit),
    };
  });
  if (whole === undefined) return entries;
  return [
    ...entries,
    ...(entries.length === 0 ? [] : [{ kind: "separator" as const, id: "sep-visits" }]),
    {
      kind: "item",
      id: "whole-history",
      label: "Whole history",
      icon: <PlaceGlyph icon="clock" className="size-3.5" />,
      onSelect: whole,
    },
  ];
}
