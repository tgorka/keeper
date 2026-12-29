/** A domain and a drive of the sync overview with nothing to say, for tests that say one thing. */
import type { DomainSyncVm } from "@/lib/ipc/gen/DomainSyncVm";
import type { DriveSyncVm } from "@/lib/ipc/gen/DriveSyncVm";
import type { DrivesSyncVm } from "@/lib/ipc/gen/DrivesSyncVm";
import type { QueuedPutVm } from "@/lib/ipc/gen/QueuedPutVm";
import type { ReadOnlyEntryVm } from "@/lib/ipc/gen/ReadOnlyEntryVm";
import type { WriteBackVm } from "@/lib/ipc/gen/WriteBackVm";
import type { VersionThere } from "@/lib/places/sync-state";

export const SYNC_SERVER = "https://hq.example.org";

export function driveFixture(
  drive: string,
  writeBack: Partial<WriteBackVm> = {},
  over: Partial<DriveSyncVm> = {},
): DriveSyncVm {
  return {
    drive,
    folderLine: `/home/ana/Drives/${drive}`,
    hasFolder: true,
    holdingsSentence: "12 files on this device (3.4 MB) · 2 pinned",
    releaseSentence: "Release: automatic",
    arriving: null,
    upload: null,
    card: {
      domain: drive,
      drive,
      folder: `/home/ana/Drives/${drive}`,
      mode: null,
      modeSentence: null,
      materialized: 12,
      materializedBytes: 3_400_000,
      pinned: 2,
      warning: null,
      error: null,
      writeBack: {
        domain: drive,
        drive,
        warning: null,
        error: null,
        problems: [],
        settling: [],
        uploading: null,
        conflicts: [],
        ...writeBack,
      },
    },
    ...over,
  };
}

/** What a drive is called on a real device, in every domain: its domain is what tells it apart. */
export const OWN_NAME = "main";

/** A connected domain with one drive, unless `over` says otherwise. */
export function domainFixture(domain: string, over: Partial<DomainSyncVm> = {}): DomainSyncVm {
  return {
    domain,
    displayName: domain,
    writable: true,
    writesSentence: "Writable: what you change here goes to the server.",
    link: "connected",
    linkSentence: "Connected.",
    outbox: 0,
    queue: { count: 0, bytes: 0, sentence: null, items: [] },
    drives: [driveFixture(OWN_NAME)],
    noDrive: null,
    error: null,
    ...over,
  };
}

export function putFixture(drive: string, name: string, refused = false): QueuedPutVm {
  return {
    requestId: `put-${name}`,
    drive,
    name,
    size: "2.4 MB",
    refused,
    sentence: refused
      ? "The server refused it (too large). It stays here and goes again with the next sync."
      : "Waiting to be sent.",
  };
}

export function queueFixture(...items: QueuedPutVm[]): DomainSyncVm["queue"] {
  return { count: items.length, bytes: 0, sentence: null, items };
}

export function overviewFixture(...domains: DomainSyncVm[]): DrivesSyncVm {
  return {
    server: SYNC_SERVER,
    serverSentence: "Paired with hq.example.org.",
    domains,
    empty: domains.length === 0 ? "This device holds no drive yet." : null,
  };
}

/** A version of a file as its folder lists it: on this device, and with no node unless `link` says one. */
export const versionThere = (
  path: string,
  { link = null, ...entry }: Partial<ReadOnlyEntryVm> & { link?: string | null } = {},
): VersionThere => ({
  entry: {
    id: `e:${path}`,
    name: path.slice(path.lastIndexOf("/") + 1),
    path,
    revision: "3",
    kind: "file",
    size: 40,
    mediaType: "text/markdown",
    mtimeMs: 5,
    local: { state: { kind: "materialized" }, pinned: "none", releaseAtMs: null, arriving: false },
    node: null,
    tags: [],
    ...entry,
  },
  link,
});
