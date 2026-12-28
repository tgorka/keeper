/**
 * The saved states of one panel, or of every panel, read for keeper's bar and its list (D-125): those on this
 * device from Rust, those on a drive from its folder. Each part is read, fails and is read again by itself,
 * so a drive that is not reached hides nothing that is here.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import { type CoreClient, coreClient } from "@/lib/core";
import { pageFiles } from "@/lib/keeperbook/session/page-files";
import {
  driveSentence,
  everyFolder,
  type FileState,
  folderOf,
  type StateFiles,
} from "@/lib/stores/a2ui/saved-files";
import { type DrivePlace, placeKey, readPlaces } from "@/lib/stores/a2ui/saved-places";
import { type DeviceState, deviceStates, logSaved } from "@/lib/stores/a2ui/saved-states";

export type SavedRow = DeviceState | FileState;

export interface DeviceGroup {
  readonly states: readonly DeviceState[];
  readonly typedDropped: number;
}

export interface DriveGroup {
  readonly place: DrivePlace;
  readonly states: readonly FileState[];
  /** The panel's folder there; `null` where it has none yet. */
  readonly folder: string | null;
  /** Why it could not be read. */
  readonly failed: string | null;
}

export interface PanelStates {
  readonly panelId: string | null;
  /** `null` while it is read; `"failed"` where it could not be. */
  readonly device: DeviceGroup | "failed" | null;
  /** `null` while they are read. */
  readonly drives: readonly DriveGroup[] | null;
  /** The drives themselves could not be asked for. */
  readonly drivesFailed: boolean;
  /** How many there are; `null` while that is not known for certain. */
  readonly count: number | null;
}

const NOTHING_YET: PanelStates = {
  panelId: null,
  device: null,
  drives: null,
  drivesFailed: false,
  count: null,
};

/** `files.*` of one drive's domain. */
export const filesOf = (client: CoreClient, { server, domain }: DrivePlace): StateFiles =>
  pageFiles(client, { server, domain });

async function driveGroup(
  client: CoreClient,
  place: DrivePlace,
  panelId: string | null,
  title: string,
): Promise<DriveGroup> {
  const files = filesOf(client, place);
  try {
    if (panelId === null) {
      const folders = await everyFolder(files, place);
      const states = folders.flatMap((folder) => folder.states);
      states.sort((a, b) => (b.at?.getTime() ?? 0) - (a.at?.getTime() ?? 0));
      return { place, states, folder: null, failed: null };
    }
    const found = await folderOf(files, place, panelId, title);
    return { place, states: found?.states ?? [], folder: found?.path ?? null, failed: null };
  } catch (error: unknown) {
    logSaved("a2ui.saved_files", error);
    return { place, states: [], folder: null, failed: driveSentence(error) };
  }
}

const countOf = ({ device, drives, drivesFailed }: Omit<PanelStates, "count">): number | null =>
  device === null || device === "failed" || drives === null || drivesFailed
    ? null
    : drives.some(({ failed }) => failed !== null)
      ? null
      : device.states.length + drives.reduce((sum, { states }) => sum + states.length, 0);

/**
 * The states of the panel `surfaceId` shows, `title` being its name; of every panel for `null`. `revision`
 * reads them again: a new definition of the panel may have left a state behind.
 */
export function usePanelStates(
  surfaceId: string | null,
  title: string,
  revision: number,
): PanelStates & { reload: () => Promise<PanelStates> } {
  const [states, setStates] = useState<PanelStates>(NOTHING_YET);
  const asked = useRef(0);
  const name = useRef(title);
  name.current = title;
  const reload = useCallback(async (): Promise<PanelStates> => {
    asked.current += 1;
    const mine = asked.current;
    let read: Omit<PanelStates, "count"> = NOTHING_YET;
    const tell = (part: Partial<PanelStates>) => {
      read = { ...read, ...part };
      // What was read before stands until all of this is, so a list under the person's hand does not blink.
      if (mine === asked.current) {
        setStates((was) => {
          const next = {
            ...read,
            device: read.device ?? was.device,
            drives: read.drives ?? was.drives,
          };
          return { ...next, count: countOf(next) };
        });
      }
    };
    try {
      const { panelId, states: kept, typedDropped } = await deviceStates(surfaceId);
      tell({ panelId, device: { states: kept, typedDropped } });
    } catch (error: unknown) {
      logSaved("a2ui.kept_list", error);
      tell({ device: "failed" });
    }
    try {
      const { panelId } = read;
      const client = coreClient();
      // Without the panel's id no folder can be told for its own.
      const known = surfaceId === null || panelId !== null;
      const places = known ? await readPlaces(client) : [];
      const drives = await Promise.all(
        places.map((place) => driveGroup(client, place, panelId, name.current)),
      );
      tell({ drives, drivesFailed: false });
    } catch (error: unknown) {
      logSaved("a2ui.saved_places", error);
      tell({ drives: [], drivesFailed: true });
    }
    return { ...read, count: countOf(read) };
  }, [surfaceId]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: `revision` is the ask to read again
  useEffect(() => {
    void reload();
    return () => {
      asked.current += 1;
    };
  }, [reload, revision]);
  return { ...states, reload };
}

/** A row's own key: a kept state and a file never share one. */
export const rowKey = (row: SavedRow): string =>
  row.from === "device" ? `device:${row.id}` : `${placeKey(row.place)}:${row.id}`;
