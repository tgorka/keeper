/**
 * The drives' pictures. Each is a file named `<drive>-icon.svg` in a `settings` folder at the top of
 * a drive on this device: the drive's own, else the first other drive's that has one — an
 * organisation keeps them all in its general drive. keeper ships none, so a drive without one is
 * marked by its letters (`drive-marks.tsx`).
 *
 * A picture is another person's file: it is only ever an image's address, where a script or a
 * request in it does nothing, and it is refused when it is not an SVG or is larger than
 * {@link MOST_CHARACTERS}.
 */
import { useEffect, useRef, useState } from "react";
import type { CoreClient } from "@/lib/core";
import type { DomainVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { type Atlas, driveKey, type Place } from "./atlas";
import type { RiverTick } from "./use-river";

/** The folder at the top of a drive that holds them. */
const FOLDER = "settings";
const SUFFIX = "-icon.svg";
export const MOST_CHARACTERS = 32_768;

/** The text of a drive's file, from the device's files. */
export type ReadDriveFile = (domain: string, entryId: string) => Promise<string>;

/** `text` as an image's address, or `null` when it is no picture. */
export function pictureOf(text: string): string | null {
  if (text.length > MOST_CHARACTERS) return null;
  if (!/^\s*(<\?xml[^>]*\?>\s*)?(<!--[\s\S]*?-->\s*)*<svg[\s>]/.test(text)) return null;
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(text)}`;
}

interface Found {
  /** The drive the picture is of. */
  of: DomainVm;
  at: Place;
}

/** Each drive's picture file. */
async function findPictures(client: Pick<CoreClient, "call">, atlas: Atlas): Promise<Found[]> {
  const folders = await atlas.topFolder(FOLDER);
  const files = await Promise.all(
    folders.map(async (at) => {
      const listed = await client.call("graph.find", {
        target: { server: at.drive.server, domain: at.drive.domain },
        collection: at.id,
        direct: true,
        text: "-icon",
        limit: 100,
      });
      return listed.groups.flatMap((group) =>
        group.hits.map(({ node, file_extension }) => {
          const title = node.title.toLowerCase();
          const name = file_extension === "svg" && !title.endsWith(".svg") ? `${title}.svg` : title;
          return { name, at: { drive: at.drive, id: node.id } };
        }),
      );
    }),
  );
  return atlas.drives.flatMap((of) => {
    const named = files.flat().filter(({ name }) => name === `${of.domain}${SUFFIX}`);
    const own = named.find(({ at }) => driveKey(at.drive) === driveKey(of)) ?? named[0];
    return own === undefined ? [] : [{ of, at: own.at }];
  });
}

/** The last pictures read, so a map opened again draws them at once. */
const last = new Map<string, string>();

/** Test-only: forget the pictures read. */
export function resetDriveIconsForTest(): void {
  last.clear();
}

/** The drives' pictures by `driveKey`; read again when the folder holding them changes. */
export function useDriveIcons(
  client: Pick<CoreClient, "call">,
  atlas: Atlas | null,
  /** Once the map's root is read; before, there is nowhere to look. */
  ready: boolean,
  tick: RiverTick,
  read: ReadDriveFile | undefined,
): ReadonlyMap<string, string> {
  const [icons, setIcons] = useState<ReadonlyMap<string, string>>(() => new Map(last));
  const [turn, setTurn] = useState(0);
  const watched = useRef<ReadonlySet<string>>(new Set());

  // biome-ignore lint/correctness/useExhaustiveDependencies: `turn` reads them again.
  useEffect(() => {
    if (atlas === null || !ready || read === undefined || !atlas.several) return;
    let live = true;
    const load = async () => {
      const found = await findPictures(client, atlas);
      const ids = new Set([
        ...(await atlas.topFolder(FOLDER)).map(({ id }) => id),
        ...found.map(({ at }) => at.id),
      ]);
      const read_ = await Promise.all(
        found.map(async ({ of, at }) => {
          const view = await client.call("graph.view_node", {
            target: { server: at.drive.server, domain: at.drive.domain },
            node: at.id,
          });
          const entry = view.locator?.entry_id ?? "";
          const picture = entry === "" ? null : pictureOf(await read(at.drive.domain, entry));
          return picture === null ? [] : [[driveKey(of), picture] as const];
        }),
      );
      if (!live) return;
      watched.current = ids;
      last.clear();
      for (const [key, picture] of read_.flat()) last.set(key, picture);
      setIcons(new Map(last));
    };
    // Letters stand in for a picture that could not be read.
    load().catch(logFailure("journey.driveIcons"));
    return () => {
      live = false;
    };
  }, [client, atlas, ready, read, turn]);

  useEffect(() => {
    const { event } = tick;
    if (event?.changed.some((id) => watched.current.has(id))) setTurn((n) => n + 1);
  }, [tick]);

  return icons;
}
