/**
 * The drives' pictures. Each is a file named `<drive>-icon.svg` in the `settings` folder at the top
 * of a drive on this device: the drive's own, else the first other drive's that has one — an
 * organisation keeps them all in its general drive. keeper ships none, so a drive without one is
 * marked by its letters (`drive-marks.tsx`).
 *
 * keeper's own window lists the folder from the device's replica ({@link DrivePictures.list}); a
 * node's own window finds the pictures that are on the map. Never `files.ls`: it runs a whole round
 * of the drive's sync before it answers.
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

/** A file as the device's replica lists it. */
export interface ListedFile {
  domain: string;
  name: string;
  entryId: string;
  /** Its size in bytes, when known. */
  size: number | null;
}

/** What keeper's shell reads the pictures by. */
export interface DrivePictures {
  /** The files in the folder `name` at the top of every drive; absent where a window may not list. */
  list?(name: string): Promise<ListedFile[]>;
  /** The text of a drive's file, brought to this device when it is not here. */
  read(domain: string, entryId: string): Promise<string>;
}

const logIcons = logFailure("journey.driveIcons");

/** What may stand before `<svg`: each from its opening to its closing. */
const PROLOGUE = [
  ["<?", "?>"],
  ["<!--", "-->"],
  ["<!DOCTYPE", ">"],
] as const;

/** `text` as an image's address, or `null` when it is no picture. */
export function pictureOf(text: string): string | null {
  if (text.length > MOST_CHARACTERS) return null;
  let at = 0;
  const blank = () => {
    while (at < text.length && /\s|﻿/.test(text[at])) at += 1;
  };
  blank();
  for (
    let part = PROLOGUE.find(([open]) => text.startsWith(open, at));
    part !== undefined;
    part = PROLOGUE.find(([open]) => text.startsWith(open, at))
  ) {
    const end = text.indexOf(part[1], at + part[0].length);
    if (end < 0) return null;
    at = end + part[1].length;
    blank();
  }
  if (!/^<svg[\s/>]/.test(text.slice(at, at + 5))) return null;
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(text)}`;
}

/** The files of `at`'s folder that are on the map, those named as a picture. */
async function onMap(client: Pick<CoreClient, "call">, at: Place): Promise<ListedFile[]> {
  const target = { server: at.drive.server, domain: at.drive.domain };
  const listed = await client.call("graph.find", {
    target,
    collection: at.id,
    direct: true,
    text: SUFFIX,
    limit: 100,
  });
  const views = await Promise.all(
    listed.groups
      .flatMap((group) => group.hits)
      .map((hit) => client.call("graph.view_node", { target, node: hit.node.id })),
  );
  return views.flatMap(({ node, locator }) =>
    locator?.entry_id == null
      ? []
      : [{ domain: target.domain, name: node.title, entryId: locator.entry_id, size: null }],
  );
}

/** Each drive's picture file. */
async function findPictures(
  client: Pick<CoreClient, "call">,
  atlas: Atlas,
  pictures: DrivePictures,
  folders: readonly Place[],
): Promise<{ of: DomainVm; file: ListedFile }[]> {
  const files =
    pictures.list === undefined
      ? (await Promise.all(folders.map((at) => onMap(client, at)))).flat()
      : await pictures.list(FOLDER);
  return atlas.drives.flatMap((of) => {
    const named = files.filter(
      ({ name, size }) => name === `${of.domain}${SUFFIX}` && (size ?? 0) <= MOST_CHARACTERS,
    );
    const file = named.find(({ domain }) => domain === of.domain) ?? named[0];
    return file === undefined ? [] : [{ of, file }];
  });
}

/** The last pictures read, so a map opened again draws them at once. */
const last = new Map<string, string>();

/** Test-only: forget the pictures read. */
export function resetDriveIconsForTest(): void {
  last.clear();
}

/**
 * The drives' pictures by `driveKey`: read when the map opens, and again when a `settings` folder on
 * it changes.
 */
export function useDriveIcons(
  client: Pick<CoreClient, "call">,
  atlas: Atlas | null,
  /** Once the map's root is read; before, there is nowhere to look. */
  ready: boolean,
  tick: RiverTick,
  pictures: DrivePictures | undefined,
): ReadonlyMap<string, string> {
  const [icons, setIcons] = useState<ReadonlyMap<string, string>>(() => new Map(last));
  const [turn, setTurn] = useState(0);
  const watched = useRef<ReadonlySet<string>>(new Set());

  // biome-ignore lint/correctness/useExhaustiveDependencies: `turn` reads them again.
  useEffect(() => {
    if (atlas === null || !ready || pictures === undefined || !atlas.several) return;
    let live = true;
    const load = async () => {
      const folders = await atlas.topFolder(FOLDER);
      const found = await findPictures(client, atlas, pictures, folders);
      const drawn = await Promise.all(
        found.map(async ({ of, file }) => {
          const picture = pictureOf(
            await pictures.read(file.domain, file.entryId).catch((error: unknown) => {
              logIcons(error);
              return "";
            }),
          );
          return picture === null ? [] : [[driveKey(of), picture] as const];
        }),
      );
      if (!live) return;
      watched.current = new Set(folders.map(({ id }) => id));
      last.clear();
      for (const [key, picture] of drawn.flat()) last.set(key, picture);
      setIcons(new Map(last));
    };
    // Letters stand in for the pictures.
    load().catch(logIcons);
    return () => {
      live = false;
    };
  }, [client, atlas, ready, pictures, turn]);

  useEffect(() => {
    const { event } = tick;
    if (event?.changed.some((id) => watched.current.has(id))) setTurn((n) => n + 1);
  }, [tick]);

  return icons;
}
