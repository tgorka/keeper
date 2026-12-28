/**
 * The files in two versions on the stone of Sync: the one that kept its name, and under it each conflict
 * copy with the device it comes from and when it was set aside. The stone's list and the drive's account
 * draw these very rows. The code comes once the map has drawn, with `sync-connections.ts`.
 *
 * Only a copy's name says where it comes from (`keeper_paths::conflict`): the id its device has at the
 * server, or, where the editor of notes kept what lay on the disk, that device's name. What the person's
 * devices do not answer to is another version, and no more is said of it.
 */
import type { PlaceAct, PlaceRow, PlaceTarget } from "@/components/graph-journey/places/contract";
import { bareLeaf } from "@/lib/bare-leaf";
import { filesReadonlyListAll } from "@/lib/files-list-all";
import type { HqDeviceVm } from "@/lib/ipc/gen/HqDeviceVm";
import { isPageName } from "@/lib/keeperbook/page-name";
import { parseKeeperLink } from "@/lib/links/keeper-link";
import { openInFiles } from "@/lib/open-entry";
import { platformStore } from "@/lib/stores/platform";
import type { VersionsOf } from "./followed";
import { leadTo } from "./leads";
import { landOnRiverNodeNow } from "./requested-place";
import { readSyncAgain } from "./signals";
import {
  type Conflict,
  conflictLead,
  conflictsOf,
  conflictTitle,
  copiedAtMs,
  fileName,
  folderOf,
  type ListedDrive,
  type SyncRead,
  type VersionThere,
  versionsWords,
} from "./sync-state";
import { pairId } from "./version-pair";

export const COMPARE_LABEL = "Compare";
export const DELETE_LABEL = "Delete…";
export const LAST_LEFT = "This is the only version of this file that is left, so it stays.";
export const ANOTHER_VERSION = "Another version";

// ── Whose a copy is ──────────────────────────────────────────────────────────────────────────

/** `text` as Rust writes a device into a name: its first 32 characters, each a safe one. */
const labelled = (text: string): string => {
  const label = [...text].slice(0, 32).map((char) => (/[\w.-]/.test(char) ? char : "-"));
  return label.every((char) => char === "-") ? "device" : label.join("");
};

/**
 * What stands for the device in the name of `copy`: without the ending of the file at `kept`, and with it,
 * for an id holds a dot and a file may have no ending.
 */
function labelsOf(copy: string, kept: string): string[] {
  const [, rest] = /\.sync-conflict-\d{8}-\d{6}-(.+)$/.exec(fileName(copy)) ?? [];
  if (rest === undefined) return [];
  const ending = fileName(kept).slice(fileName(copy).indexOf(".sync-conflict-"));
  return ending !== "" && rest.endsWith(ending) ? [rest.slice(0, -ending.length), rest] : [rest];
}

/** A second copy of one second has its number behind the id: `ana.1a2b3c4d-2`. */
const isId = (label: string, { clientId }: HqDeviceVm): boolean => {
  const id = labelled(clientId);
  return label === id || (label.startsWith(`${id}-`) && /^\d+$/.test(label.slice(id.length + 1)));
};

/** Whose id it is, though none of the person's own: a person, a dot and hexadecimal. */
const looksLikeId = (label: string): boolean => /\.[\da-f]+(-\d+)?$/.test(label);

/** What the copy at `copy` is called beside the file at `kept`. */
export function versionFrom(copy: string, kept: string, devices: readonly HqDeviceVm[]): string {
  const labels = labelsOf(copy, kept);
  const only = (is: (label: string, device: HqDeviceVm) => boolean) => {
    const some = devices.filter((device) => labels.some((label) => is(label, device)));
    return some.length === 1 ? (some[0].thisDevice ? "this device" : some[0].name) : null;
  };
  const sent = only(isId);
  if (sent !== null) return `The version from ${sent}`;
  if (labels.length === 0 || labels.some(looksLikeId)) return ANOTHER_VERSION;
  // The editor of notes puts aside what lay there, and that may have come from anywhere.
  const lay = only((label, { name }) => label === labelled(name)) ?? labels[0];
  return `The version that was on ${lay}`;
}

// ── The rows ─────────────────────────────────────────────────────────────────────────────────

/** Opens the version over the stone its row is on, whether or not the map has a node for it. */
function opens(domain: string, drive: string, version: VersionThere): PlaceTarget {
  const { path, entryId, link } = version;
  if (link !== null) return leadTo({ to: "file", link });
  const inFiles = () => openInFiles({ domain, drive, folder: folderOf(path), entryId });
  return {
    to: "elsewhere",
    run() {
      const bare = { domain, entryId, path };
      if (!landOnRiverNodeNow("", { open: true, bare, onMissing: inFiles })) inFiles();
    },
  };
}

/** The map's own question for `copy`. It goes only while another of `versions` lies in the folder. */
function deletes(
  read: SyncRead,
  { domain }: ListedDrive,
  drive: string,
  copy: VersionThere,
  versions: readonly VersionThere[],
): PlaceAct {
  const { path, entryId, link } = copy;
  const at = { server: read.vm?.server ?? "", domain: domain.domain };
  const { node } = bareLeaf({ domain: domain.domain, entryId, path }, at);
  const id = (link === null ? undefined : parseKeeperLink(link)?.node) ?? node.id;
  const others = versions.filter((one) => one !== copy).map((one) => one.path);
  const file = {
    entryId,
    drive,
    path,
    name: fileName(path),
    bare: link === null,
    async refuse() {
      const { entries } = await filesReadonlyListAll(domain.domain, drive, folderOf(path));
      return entries.some((entry) => others.includes(entry.path)) ? null : LAST_LEFT;
    },
    gone: () => void readSyncAgain(),
  };
  return {
    id: "delete",
    label: DELETE_LABEL,
    off: domain.writable ? null : domain.writesSentence,
    target: {
      to: "delete",
      request: { kind: "delete", node: { ...node, id }, places: [{ drive: at, id }], file },
    },
    run: () => null,
  };
}

/** A file in two versions: the one that kept its name, and its copies under it, the newest first. */
export function versionRows(
  conflict: Conflict,
  read: SyncRead,
  one: ListedDrive,
  devices: readonly HqDeviceVm[],
): PlaceRow[] {
  const { domain, drive, key, copies } = conflict;
  const listed = read.originals[key]?.there;
  // A listing that has none of them is not of now: it says nothing of the file.
  const there = listed?.length ? listed : undefined;
  const kept = there?.find(({ path }) => !copies.includes(path));
  const title = conflictTitle(conflict, read);
  const folder = folderOf(conflict.path);
  const said =
    there === undefined
      ? versionsWords(conflict)
      : kept === undefined
        ? "Not here any more"
        : "Kept its name";
  const look = { inset: true, drive: { domain, server: read.vm?.server ?? null } } as const;
  const id = `conflict:${key}`;
  // A phone's map deletes nothing (D-116).
  const mayDelete = platformStore.getState().disclosure === null;
  const newest = [...copies].sort((a, b) => (copiedAtMs(b) ?? 0) - (copiedAtMs(a) ?? 0));
  const names = newest.map((copy) => versionFrom(copy, kept?.path ?? conflict.path, devices));
  return [
    {
      ...look,
      id,
      title,
      detail: folder === "" ? said : `${said}, in ${folder}`,
      icon: "conflict",
      tone: "warn",
      atMs: kept?.atMs ?? null,
      // Not looked up yet, or its folder could not be read: then to where it most likely is.
      target:
        there === undefined
          ? leadTo(conflictLead(conflict, read))
          : kept && opens(domain, drive, kept),
    },
    ...newest.map((path, at): PlaceRow => {
      const atMs = copiedAtMs(path);
      const copy = there?.find((version) => version.path === path);
      const alike = atMs !== null && names.filter((name) => name === names[at]).length > 1;
      const time = { hour: "2-digit", minute: "2-digit" } as const;
      const acts: PlaceAct[] = [];
      // What lies in a page's file is no matter of the person's.
      if (copy !== undefined && kept !== undefined && !isPageName(kept.path)) {
        const what = {
          module: "sync",
          id: pairId({ domain, kept, copy, from: names[at] }),
          title,
        };
        acts.push({
          id: "compare",
          label: COMPARE_LABEL,
          target: { to: "open", what },
          run: () => null,
        });
      }
      if (copy !== undefined && there !== undefined && there.length > 1 && mayDelete) {
        acts.push(deletes(read, one, drive, copy, there));
      }
      return {
        ...look,
        inset: 2,
        id: `${id}/${fileName(path)}`,
        title: names[at],
        detail: `Beside ${title}${
          alike ? `, set aside at ${new Date(atMs).toLocaleTimeString(undefined, time)}` : ""
        }`,
        icon: "file",
        atMs,
        target: copy && opens(domain, drive, copy),
        acts,
      };
    }),
  ];
}

/** The first `most` files in two versions of a drive, the newest first, each with its versions together. */
export const versionsWith =
  (devices: readonly HqDeviceVm[]): VersionsOf =>
  (read, one, most) =>
    one.drive === null
      ? []
      : conflictsOf(one.domain.domain, one.drive)
          .slice(0, most)
          .flatMap((conflict) => versionRows(conflict, read, one, devices));
