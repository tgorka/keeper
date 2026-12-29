/**
 * What the drives follow outside keeper, for the Sync stone (D-88), and the versions of a file that has two:
 * said by `sync-connections.ts` and `two-versions.ts`, whose code comes once the map has drawn, and put
 * under the drives by `sync.tsx`. This much is in the map's own chunk.
 */
import { createStore } from "zustand/vanilla";
import type { PlaceFace, PlaceReading, PlaceRow } from "@/components/graph-journey/places/contract";
import { laterCode } from "./later";
import type { ListedDrive, SyncRead } from "./sync-state";

/** How long the stone says what a press did, whatever changes meanwhile: an upload alone says something new every few seconds. */
export const SAID_MS = 20_000;

/** What the connections of some drives add to the stone. */
export interface Followed {
  rows: PlaceRow[];
  /** What one of them has to say on the flag; `null` when each only waits for its next run. */
  reading: PlaceReading | null;
  note: string | null;
}

/** By the drives it is asked of; `null`: of all. */
export type FollowedOf = (domains: readonly string[] | null) => Followed;

/** What the stone has of the files in two versions. */
export interface VersionsOf {
  /** The rows of the first `most` of a drive, each file with its versions together. */
  rows(read: SyncRead, one: ListedDrive, most: number): PlaceRow[];
  /** What stands over them; `null` where no file of `drives` has two. */
  lead(read: SyncRead, drives: readonly ListedDrive[]): string | null;
}

export const followedStore = createStore<{
  of: FollowedOf | null;
  versions: VersionsOf | null;
  /** Why a version was not opened, for a while. */
  refused: PlaceFace["refused"];
}>(() => ({ of: null, versions: null, refused: null }));

export const giveFollowed = (of: FollowedOf | null): void => followedStore.setState({ of });

const NOT_LOADED: FollowedOf = () => ({
  rows: [],
  reading: null,
  note: "What the drives follow outside keeper could not be loaded.",
});

/** Renders nothing: it says what the drives follow for as long as it is mounted. */
export const LateConnections = laterCode(
  "sync.connections",
  async () => ({ default: (await import("./sync-connections")).SyncConnections }),
  (now) => giveFollowed(now === "failed" ? NOT_LOADED : null),
);

/** The flag says what needs a person first, wherever it comes from, then what runs. */
export const readingWith = (drives: PlaceReading, followed: Followed | null): PlaceReading => {
  const theirs = followed?.reading ?? null;
  if (theirs === null || drives.tone === "warn") return drives;
  return theirs.tone === "warn" || drives.tone === "quiet" ? theirs : drives;
};
