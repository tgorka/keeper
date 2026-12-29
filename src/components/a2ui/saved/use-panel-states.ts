/**
 * The saved states of one panel, or of every panel, read for keeper's bar and its list (D-125): those on this
 * device from Rust, those on a drive from its folder. Each part is read, fails and is read again by itself,
 * so a drive that is not reached hides nothing that is here.
 */
import { useEffect, useMemo, useRef, useState } from "react";
import { type CoreClient, coreClient } from "@/lib/core";
import { pageFiles } from "@/lib/keeperbook/session/page-files";
import {
  onPrincipal,
  ownerNow,
  principalNow,
  principalSettled,
} from "@/lib/keeperbook/session/principal";
import { isUntold } from "@/lib/stores/a2ui/nodes-owed";
import {
  everyFolder,
  type FileState,
  folderOf,
  type StateFiles,
  whyNotRead,
} from "@/lib/stores/a2ui/saved-files";
import { type DrivePlace, placeKey, readPlaces } from "@/lib/stores/a2ui/saved-places";
import {
  type DeviceState,
  type DeviceStates,
  deviceStates,
  logSaved,
} from "@/lib/stores/a2ui/saved-states";

/** How soon a folder is not looked after again by itself. */
const AGAIN_MS = 30_000;
/** How many folders are looked after at once; the list is read again after them, and the next ones follow. */
const AT_ONCE = 5;
const lookedAfter = new Map<string, number>();

/** Test-only: every folder may be looked after at once again. */
export function forgetFollowUpsForTest(): void {
  lookedAfter.clear();
}

/** The folders in which a node is missing that this device owes, or that is the person's own to have. */
function foldersToFollow(
  who: string,
  drives: readonly DriveGroup[],
): (readonly [DrivePlace, string])[] {
  const now = performance.now();
  const found = new Map<string, readonly [DrivePlace, string]>();
  for (const { place, states } of drives) {
    if (!place.writable || !place.hasGraph) continue;
    for (const state of states) {
      if (!state.nodeFollows && !(place.own && isUntold(state))) continue;
      const folder = state.path.slice(0, state.path.lastIndexOf("/"));
      const key = `${who} ${placeKey(place)} ${folder}`;
      const before = lookedAfter.get(key);
      const rests = before !== undefined && now - before < AGAIN_MS;
      if (!rests && found.size < AT_ONCE) found.set(key, [place, folder]);
    }
  }
  for (const key of found.keys()) lookedAfter.set(key, now);
  return [...found.values()];
}

/** Makes the nodes that are missing, as an earlier save or a start left them; whether there was one to make. */
async function followUp(client: CoreClient, drives: readonly DriveGroup[]): Promise<boolean> {
  const owner = principalSettled() ? ownerNow() : null;
  if (owner === null || owner.principal === null) return false;
  const todo = foldersToFollow(owner.principal, drives);
  if (todo.length === 0) return false;
  const { panelFollows } = await import("@/lib/stores/a2ui/panel-nodes");
  if (!owner.still()) return false;
  await Promise.all(
    todo.map(([place, folder]) => panelFollows(client, place, folder, [], undefined, owner)),
  );
  return owner.still();
}

export type SavedRow = DeviceState | FileState;

export interface DeviceGroup {
  readonly states: readonly DeviceState[];
  readonly typedDropped: number;
  readonly left: DeviceStates["left"];
}

export interface DriveGroup {
  readonly place: DrivePlace;
  readonly states: readonly FileState[];
  /** The panel's folder there; `null` where it has none yet. */
  readonly folder: string | null;
  /** The link of that folder's node: what a conversation is asked about the panel by. */
  readonly link: string | null;
  /** Whether the panel's folder node in the graph is no longer active (e.g. archived by the person). */
  readonly folderArchived: boolean;
  /** Why it could not be read. */
  readonly failed: string | null;
}

export interface PanelStates {
  readonly panelId: string | null;
  /** `null` while it is read; `"failed"` where it could not be. */
  readonly device: DeviceGroup | "failed" | null;
  /** `null` while they are read. */
  readonly drives: readonly DriveGroup[] | null;
  /** Who was signed in when `drives` was read; `null` while unread or signed out. */
  readonly drivesBy: string | null;
  /** The drives themselves could not be asked for. */
  readonly drivesFailed: boolean;
  /** How many there are; `null` while that is not known for certain. */
  readonly count: number | null;
}

/** How long what an agent's redraws leave is gathered before the kept states are read again. */
const REDRAWN_MS = 500;

const NOTHING_YET: PanelStates = {
  panelId: null,
  device: null,
  drives: null,
  drivesBy: null,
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
      return { place, states, folder: null, link: null, folderArchived: false, failed: null };
    }
    const found = await folderOf(files, place, panelId, title);
    const { states = [], path = null, link = null, folderArchived = false } = found ?? {};
    return { place, states, folder: path, link, folderArchived, failed: null };
  } catch (error: unknown) {
    logSaved("a2ui.saved_files", error);
    const failed = whyNotRead(error);
    return { place, states: [], folder: null, link: null, folderArchived: false, failed };
  }
}

const countOf = ({ device, drives, drivesFailed }: Omit<PanelStates, "count">): number | null =>
  device === null || device === "failed" || drives === null || drivesFailed
    ? null
    : drives.some(({ failed }) => failed !== null)
      ? null
      : device.states.length + drives.reduce((sum, { states }) => sum + states.length, 0);

/**
 * The states of the panel `surfaceId` shows, `title` being its name; of every panel for `null`. A new
 * `revision` of the panel's definition may have left a state on this device, and nothing on a drive: only
 * those here are read again then, once for all the redraws of a moment.
 */
export function usePanelStates(
  surfaceId: string | null,
  title: string,
  revision: number,
): PanelStates & { reload: () => Promise<PanelStates> } {
  const [states, setStates] = useState<PanelStates>(NOTHING_YET);
  // The last reading of each part counts, whichever answers first; nothing runs after unmount.
  const asked = useRef({ device: 0, drives: 0 });
  const mounted = useRef(false);
  const surface = useRef(surfaceId);
  surface.current = surfaceId;
  const name = useRef(title);
  name.current = title;
  const { readDevice, reload } = useMemo(() => {
    const tell = (part: Partial<PanelStates>) => {
      if (!mounted.current) return;
      setStates((was) => {
        const next = { ...was, ...part };
        return { ...next, count: countOf(next) };
      });
    };
    const readDevice = async (): Promise<Pick<PanelStates, "panelId" | "device">> => {
      if (!mounted.current) return { panelId: null, device: null };
      asked.current.device += 1;
      const mine = asked.current.device;
      let read: Pick<PanelStates, "panelId" | "device">;
      try {
        const { panelId, states: kept, typedDropped, left } = await deviceStates(surfaceId);
        read = { panelId, device: { states: kept, typedDropped, left } };
      } catch (error: unknown) {
        logSaved("a2ui.kept_list", error);
        read = { panelId: null, device: "failed" };
      }
      if (mounted.current && mine === asked.current.device) tell(read);
      return read;
    };
    const reload = async (): Promise<PanelStates> => {
      if (!mounted.current) return NOTHING_YET;
      const who = principalNow();
      asked.current.drives += 1;
      const mine = asked.current.drives;
      const here = await readDevice();
      if (!mounted.current) return NOTHING_YET;
      let there: Pick<PanelStates, "drives" | "drivesFailed">;
      try {
        const client = coreClient();
        // Without the panel's id no folder can be told for its own.
        const known = surfaceId === null || here.panelId !== null;
        const places = known ? await readPlaces(client) : [];
        const drives = await Promise.all(
          places.map((place) => driveGroup(client, place, here.panelId, name.current)),
        );
        there = { drives, drivesFailed: false };
      } catch (error: unknown) {
        logSaved("a2ui.saved_places", error);
        there = { drives: [], drivesFailed: true };
      }
      if (mounted.current && mine === asked.current.drives && principalNow() === who) {
        tell({ ...there, drivesBy: who });
        void followUp(coreClient(), there.drives ?? [])
          .then((done) => (done && surface.current === surfaceId ? reload() : undefined))
          .catch((error: unknown) => logSaved("a2ui.nodes", error));
      }
      const read = { ...here, ...there, drivesBy: who };
      return { ...read, count: countOf(read) };
    };
    return { readDevice, reload };
  }, [surfaceId]);
  useEffect(() => {
    mounted.current = true;
    void reload();
    const stop = onPrincipal((who) => {
      if (!mounted.current) return;
      asked.current.drives += 1;
      if (who !== null) {
        // Never leave the previous person's drive list standing while the next person's reload is in flight.
        setStates((was) => ({
          ...was,
          drives: null,
          drivesBy: null,
          drivesFailed: false,
          count: null,
        }));
        void reload();
        return;
      }
      setStates((was) => {
        if (was.drives === null) {
          const next = { ...was, drives: [], drivesBy: null, drivesFailed: false };
          return { ...next, count: countOf(next) };
        }
        return {
          ...was,
          drivesBy: null,
          drives: was.drives.map((group) => ({
            ...group,
            link: null,
            states: group.states.map((one) =>
              one.nodeFollows || one.link !== null
                ? { ...one, link: null, nodeFollows: false }
                : one,
            ),
          })),
        };
      });
    });
    const mine = asked.current;
    return () => {
      mounted.current = false;
      stop();
      mine.device += 1;
      mine.drives += 1;
    };
  }, [reload]);

  const seen = useRef(revision);
  const again = useRef<ReturnType<typeof setTimeout> | null>(null);
  useEffect(() => {
    if (seen.current === revision) return;
    seen.current = revision;
    // One that is set stands: a panel redrawn all the time is read all the same.
    again.current ??= setTimeout(() => {
      again.current = null;
      void readDevice();
    }, REDRAWN_MS);
  }, [revision, readDevice]);
  useEffect(
    () => () => {
      if (again.current !== null) clearTimeout(again.current);
      again.current = null;
    },
    [],
  );
  return useMemo(() => ({ ...states, reload }), [states, reload]);
}

/** A row's own key: a kept state and a file never share one. */
export const rowKey = (row: SavedRow): string =>
  row.from === "device" ? `device:${row.id}` : `${placeKey(row.place)}:${row.id}`;

/** Live node link of a drive row from the latest `states.drives` reading; `null` for device rows or while absent. */
export function rowLink(states: Pick<PanelStates, "drives">, row: SavedRow): string | null {
  if (row.from !== "drive" || states.drives === null) return null;
  const key = rowKey(row);
  for (const group of states.drives) {
    const found = group.states.find((one) => rowKey(one) === key);
    if (found !== undefined) return found.link;
  }
  return null;
}
