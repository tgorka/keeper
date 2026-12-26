/**
 * What Keeperbook draws on the map, as keeper's shell brings it (`JourneyShell.keeperbook`), each part loaded when it is
 * wanted: a page's preview, a notebook's shelf and bar, a page's facts. Absent where the shell has none, as on the web; then a
 * page is a file like any other.
 */
import type { PagePress } from "@/components/keeperbook/river/river-parts";
import type { GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { mayBeNotebook } from "@/lib/keeperbook/river/page-row";
import type { Atlas } from "./atlas";
import { type PressedPart, pressedPart } from "./pressed";
import type { JourneyShell } from "./shell-port";

export type KeeperbookPort = NonNullable<JourneyShell["keeperbook"]>;
type Brought<Load extends keyof KeeperbookPort> = Awaited<ReturnType<KeeperbookPort[Load]>>;

/** What `load` of a port brings, as one part for each port however often the map is mounted; without a port nothing comes. */
export function partOf<Load extends keyof KeeperbookPort>(load: Load, name: string) {
  const made = new Map<KeeperbookPort | undefined, PressedPart<Brought<Load>>>();
  return (port: KeeperbookPort | undefined): PressedPart<Brought<Load>> => {
    const part =
      made.get(port) ??
      // Without a port nobody asks: there is no page and no notebook to be told of.
      pressedPart(name, () => port?.[load]() as Promise<Brought<Load>>);
    made.set(port, part);
    return part;
  };
}

/** A notebook's bar, which brings its shelf. The other parts are asked for in `page-at.ts`. */
export const notebookPart = partOf("loadNotebook", "this notebook");

export interface MaybeNotebook {
  at: { server: string; domain: string; node: string };
  /** Something that leads to a page was pressed: it may have no node on the map yet. */
  onPress(): PagePress;
}

/** The stone `id` where it may be a notebook: a folder of one drive in a folder of that name. */
export function maybeNotebook(
  path: readonly GraphRiverNodeVm[],
  atlas: Atlas | null,
  id: string,
  onPress: MaybeNotebook["onPress"] | undefined,
): MaybeNotebook | null {
  const above = path[path.findIndex((node) => node.id === id) - 1];
  if (onPress === undefined || !mayBeNotebook(above?.title)) return null;
  const places = atlas?.placesOf(id) ?? [];
  if (places.length !== 1) return null;
  const { drive, id: node } = places[0];
  return { at: { server: drive.server, domain: drive.domain, node }, onPress };
}
