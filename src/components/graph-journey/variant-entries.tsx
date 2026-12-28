/**
 * What a file's menu says of its variants (D-90): each of them, to open; of a variant, its main file; and
 * `Make a variant…` where a drive's file is behind the row and the drive knows variants. The map lists the
 * main file alone, so this is where the others are found. It comes a moment after the menu, which it is
 * asked for by.
 */
import { CopyPlus, FileStack, FileText } from "lucide-react";
import type { ReactNode } from "react";
import type { CoreClient } from "@/lib/core";
import type { GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import type { Atlas, FinderHit, Place } from "./atlas";
import type { RiverMenuEntry } from "./context-menu";

const logVariants = logFailure("journey.variants");

/** As many variants as `graph.view_node` names. */
const NAMED = 100;

export const VARIANTS_UNREAD = "keeper could not read the variants of this file.";

/** `client`, asking what a node is once however many entries of one menu want to know. */
export function askingOnce(client: CoreClient): CoreClient {
  const asked = new Map<string, Promise<unknown>>();
  const call = (operation: string, input: unknown) => {
    if (operation !== "graph.view_node") return client.call(operation as never, input as never);
    const key = JSON.stringify(input);
    const known = asked.get(key) ?? client.call(operation as never, input as never);
    asked.set(key, known);
    return known;
  };
  return { ...client, call: call as CoreClient["call"] };
}

export interface VariantActs {
  /** Open one: a variant, or the main file. */
  open(node: GraphRiverNodeVm, place: Place): void;
  /** Ask for a new one, of each place where it can be made; absent where none is, as on the web. */
  make?(places: readonly Place[]): void;
}

export async function variantEntries(
  client: Pick<CoreClient, "call">,
  places: readonly Place[],
  acts: VariantActs,
  /** `there`: which there are, under the number on a row. `make`: a new one, where the file is open. */
  only?: "there" | "make",
): Promise<RiverMenuEntry[]> {
  const views = await Promise.all(
    places.map(async (place) => {
      const { server, domain } = place.drive;
      const target = { server, domain };
      try {
        return { place, view: await client.call("graph.view_node", { target, node: place.id }) };
      } catch (error: unknown) {
        logVariants(error);
        return null;
      }
    }),
  );
  const read = views.filter((one) => one !== null);
  const several = read.length > 1;
  const item = (
    node: GraphRiverNodeVm,
    place: Place,
    label: string,
    icon: ReactNode,
  ): RiverMenuEntry => ({
    kind: "item",
    id: `variant-${place.drive.domain}-${node.id}`,
    label: several ? `${label} · ${place.drive.domain}` : label,
    icon,
    onSelect: () => acts.open(node, place),
  });
  const told = only === "make" ? [] : read;
  const found = told.flatMap(({ place, view }) => [
    ...(view.variant_of == null
      ? []
      : [
          item(
            view.variant_of,
            place,
            `Main file: ${view.variant_of.title}`,
            <FileStack className="size-3.5" />,
          ),
        ]),
    ...(view.variants ?? []).map((node) =>
      // Among a file's other entries they say what they are; under the number on its row that is said.
      item(
        node,
        place,
        only === "there" ? node.title : `Variant: ${node.title}`,
        <FileText className="size-3.5" />,
      ),
    ),
  ]);
  const why = (id: string, label: string, reason: string): RiverMenuEntry => ({
    kind: "item",
    id,
    label,
    why: reason,
    onSelect() {},
  });
  if (told.some(({ view }) => (view.variants?.length ?? 0) >= NAMED)) {
    found.push(why("variants-more", "More variants", `The first ${NAMED} are listed here.`));
  }
  if (only === "there") {
    return read.length < places.length && found.length === 0
      ? [why("variants-unread", "Variants", VARIANTS_UNREAD)]
      : found;
  }
  const makes = read.filter(({ view }) => view.can_vary).map(({ place }) => place);
  if (makes.length > 0 && acts.make !== undefined) {
    found.push({
      kind: "item",
      id: "make-variant",
      label: "Make a variant…",
      icon: <CopyPlus className="size-3.5" />,
      onSelect: () => acts.make?.(makes),
    });
  }
  return found.length === 0 ? [] : [{ kind: "separator", id: "sep-variants" }, ...found];
}

export function variantEntriesThere(
  client: Pick<CoreClient, "call">,
  atlas: Pick<Atlas, "placesOf" | "idOf">,
  onMap: (places: readonly Place[]) => Place[],
  hit: FinderHit,
  open: (node: GraphRiverNodeVm, path?: readonly GraphRiverNodeVm[]) => void,
  make?: (places: readonly Place[]) => void,
): Promise<RiverMenuEntry[]> {
  return variantEntries(
    client,
    onMap(atlas.placesOf(hit.node.id)),
    {
      open: (one, { drive }) => open({ ...one, id: atlas.idOf(drive, one.id) }, hit.path),
      ...(make === undefined ? {} : { make }),
    },
    "there",
  );
}
