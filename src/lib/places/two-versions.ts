/**
 * The files in two versions on the stone of Sync: the one that kept its name, and under it each conflict
 * copy with the device it comes from and when it was set aside. The stone's list and the drive's account
 * draw these very rows. The code comes once the map has drawn, with `sync-connections.ts`.
 *
 * Only a copy's name says where it comes from (`keeper_paths::conflict`): the id its device has at the
 * server, or, where the editor of notes kept what lay on the disk, that device's name. What the person's
 * devices do not answer to is another version, and no more is said of it.
 */
import type { FileToDelete } from "@/components/graph-journey/drive-actions";
import type { PlaceAct, PlaceRow, PlaceTarget } from "@/components/graph-journey/places/contract";
import { SYNC_CONFLICT_LEAD, SYNC_CONFLICT_LEAD_LEFT } from "@/components/sync/conflict-copies";
import { bareLeaf } from "@/lib/bare-leaf";
import { logFailure } from "@/lib/failure";
import { filesReadonlyListAll } from "@/lib/files-list-all";
import type { HqDeviceVm } from "@/lib/ipc/gen/HqDeviceVm";
import type { ReadOnlyEntryVm } from "@/lib/ipc/gen/ReadOnlyEntryVm";
import { isPageName } from "@/lib/keeperbook/page-name";
import { parseKeeperLink } from "@/lib/links/keeper-link";
import { asking, openInFiles } from "@/lib/open-entry";
import { platformStore } from "@/lib/stores/platform";
import { followedStore, SAID_MS, type VersionsOf } from "./followed";
import { leadTo } from "./leads";
import { owe, owedOf } from "./owed-deletes";
import { landOnRiverNodeNow } from "./requested-place";
import { lookAgain } from "./signals";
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
import { pairId, whyNotRead } from "./version-pair";

export const COMPARE_LABEL = "Compare";
export const DELETE_LABEL = "Delete…";
export const WENT = "This version is not there any more. The list was read again.";
export const CHANGED =
  "This version has changed since it was listed. The list was read again: look at it before you go on.";
export const UNSENT =
  "What was written into this version on this device is not sent yet, so it stays. Try again once it is.";
export const NOT_LOOKED =
  "keeper could not look whether this version is still as it was listed. Try again.";
export const NOT_ANSWERED =
  "This version was asked to be deleted, and the server's answer has not come yet. Nothing more is sent until it has.";
export const DELETED_ALREADY = "This version was deleted, and goes from this list in a moment.";
export const NO_SERVER = "The server cannot be reached, so nothing can be deleted now.";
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

/** Says on the stone why a version was not opened, for long enough to read; `null` as another is pressed. */
let refusals = 0;
let said: ReturnType<typeof setTimeout> | undefined;
function refuse(text: string | null): void {
  clearTimeout(said);
  refusals += 1;
  followedStore.setState({ refused: text === null ? null : { text, at: refusals } });
  if (text !== null) said = setTimeout(() => followedStore.setState({ refused: null }), SAID_MS);
}

const isSame = (one: ReadOnlyEntryVm, other: ReadOnlyEntryVm): boolean =>
  one.id === other.id && one.path === other.path;

/** By its revision: what an agent or the live editor writes carries no time, and may be as long as what was there. */
const isAsListed = (now: ReadOnlyEntryVm, was: ReadOnlyEntryVm): boolean =>
  isSame(now, was) && now.revision === was.revision;

/** Whether the drive has no folder at `path` any more, though it answers: it, or one above it, has another name or is gone. */
async function isGone(domain: string, drive: string, path: string): Promise<boolean> {
  if (path === "") return false;
  try {
    const { entries } = await filesReadonlyListAll(domain, drive, folderOf(path));
    return !entries.some((entry) => entry.path === path && entry.kind === "folder");
  } catch {
    return isGone(domain, drive, folderOf(path));
  }
}

/** What `folder` has this moment; nothing where the drive has no such folder any more. */
async function entriesNow(domain: string, drive: string, folder: string) {
  try {
    return (await filesReadonlyListAll(domain, drive, folder)).entries;
  } catch (raw: unknown) {
    if (await isGone(domain, drive, folder)) return [];
    throw raw;
  }
}

/**
 * What the folder has this moment, and whether `version` still is what its row says: nothing is opened or
 * deleted by what stood on the screen before. If it is not, the file is looked up anew.
 */
async function lookNow({ domain, drive, key }: Conflict, { entry: was }: VersionThere) {
  const entries = await entriesNow(domain, drive, folderOf(was.path));
  const now = entries.find(({ path }) => path === was.path);
  const why = now === undefined ? WENT : isAsListed(now, was) ? null : CHANGED;
  if (why !== null) void lookAgain(key);
  return { entries, now, why };
}

/** Opens the version over the stone its row is on, whether or not the map has a node for it. */
function opens(conflict: Conflict, version: VersionThere): PlaceTarget {
  const { domain, drive } = conflict;
  const { path, id: entryId } = version.entry;
  const sure = async (): Promise<boolean> => {
    refuse(null);
    const why = await lookNow(conflict, version).then(
      (now) => now.why,
      (raw: unknown) => {
        logFailure("places.versions.look")(raw);
        return NOT_LOOKED;
      },
    );
    if (why !== null) refuse(why);
    return why === null;
  };
  if (version.link !== null) return { to: "file", link: version.link, sure };
  const inFiles = () => openInFiles({ domain, drive, folder: folderOf(path), entryId });
  return {
    to: "elsewhere",
    run(row) {
      // Whoever goes on meanwhile is not called back.
      const still = asking();
      void sure().then((is) => {
        if (!is || !still()) return;
        const bare = { domain, entryId, path, row };
        if (!landOnRiverNodeNow("", { open: true, bare, onMissing: inFiles })) inFiles();
      });
    },
  };
}

const upper = (text: string): string => text.charAt(0).toUpperCase() + text.slice(1);
const hourOf = (atMs: number): string =>
  new Date(atMs).toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });

/** What each copy is called, and when it was set aside where that alone tells it from another of the same name. */
function namesOf(copies: readonly string[], kept: string, devices: readonly HqDeviceVm[]) {
  const names = copies.map((copy) => versionFrom(copy, kept, devices));
  return new Map(
    copies.map((copy, at) => {
      const atMs = copiedAtMs(copy);
      const alike = atMs !== null && names.filter((name) => name === names[at]).length > 1;
      return [copy, { name: names[at], aside: alike ? `set aside at ${hourOf(atMs)}` : null }];
    }),
  );
}
type Names = ReturnType<typeof namesOf>;

/** The version at `path` as one speaks of it in a sentence: by the name its row has. */
function spoken(path: string, names: Names): string {
  const { name, aside } = names.get(path) ?? { name: fileName(path), aside: null };
  return aside === null ? `“${name}”` : `“${name}”, ${aside},`;
}

/** That `versions` stay. */
function staysWords(versions: readonly ReadOnlyEntryVm[], names: Names): string {
  const all = versions.map(({ path }) => spoken(path, names));
  const last = all.pop() ?? "";
  return all.length === 0 ? `${last} stays.` : `${all.join(", ")} and ${last} stay.`;
}

/**
 * The map's own question for `copy`. It goes only as it was listed, and while another of `versions` lies in the folder: the very
 * entry, for something else may be called so by now.
 */
function deletes(
  read: SyncRead,
  { domain }: ListedDrive,
  conflict: Conflict,
  copy: VersionThere,
  versions: readonly VersionThere[],
  names: Names,
): PlaceAct {
  const { drive, key } = conflict;
  const { path, id: entryId, name, revision } = copy.entry;
  const at = { server: read.vm?.server ?? "", domain: domain.domain };
  const { node } = bareLeaf({ domain: domain.domain, entryId, path }, at);
  const id = (copy.link === null ? undefined : parseKeeperLink(copy.link)?.node) ?? node.id;
  const others = versions.filter((one) => one !== copy).map(({ entry }) => entry);
  const again = () => void lookAgain(key);
  const sent = { ...at, entry: { id: entryId, revision } };
  const file: FileToDelete = {
    entryId,
    drive,
    path,
    name,
    revision: revision ?? "",
    bare: copy.link === null,
    question: `Delete ${spoken(path, names)} of “${fileName(conflict.path)}”?`,
    async check() {
      const { entries, now, why } = await lookNow(conflict, copy).catch((raw: unknown) => {
        logFailure("places.versions.look")(raw);
        throw new Error(NOT_LOOKED);
      });
      if (why !== null) return { refusal: why };
      const owed = owedOf(domain.domain, copy.entry);
      if (owed !== null) return { refusal: owed === "asked" ? NOT_ANSWERED : DELETED_ALREADY };
      if (now?.unsent) return { refusal: UNSENT };
      // One whose delete was sent may be listed still, and counts as none that stays.
      const left = others.filter(
        (one) => owedOf(domain.domain, one) === null && entries.some((entry) => isSame(entry, one)),
      );
      if (left.length < others.length) again();
      return left.length === 0 ? { refusal: LAST_LEFT } : { stays: staysWords(left, names) };
    },
    sent(is) {
      owe(sent, is === "refused" ? null : is, again);
      if (is !== "asked") again();
    },
  };
  return {
    id: "delete",
    label: DELETE_LABEL,
    off: domain.writable ? (domain.link === "offline" ? NO_SERVER : null) : domain.writesSentence,
    target: {
      to: "delete",
      request: { kind: "delete", node: { ...node, id }, places: [{ drive: at, id }], file },
    },
    run: () => null,
  };
}

const OWED_WORDS = {
  asked: "Asked to be deleted, no answer yet",
  deleted: "Deleted, and goes from this list in a moment",
} as const;

/** What is to be known of the text of a version before it is opened or compared. */
const textWords = ({ behind, unsent }: ReadOnlyEntryVm): string => {
  if (unsent) return ", not all of it sent yet";
  return behind === undefined ? "" : ", its newest text not here yet";
};

/** A file in two versions: the one that kept its name, and its copies under it, the newest first. */
export function versionRows(
  conflict: Conflict,
  read: SyncRead,
  one: ListedDrive,
  devices: readonly HqDeviceVm[],
): PlaceRow[] {
  const { domain, key, copies } = conflict;
  const listed = read.originals[key]?.there;
  // A listing that has none of them is not of now: it says nothing of the file.
  const there = listed?.length ? listed : undefined;
  const kept = there?.find(({ entry }) => !copies.includes(entry.path));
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
  const names = namesOf(newest, conflict.path, devices);
  const left = (there ?? []).filter(({ entry }) => owedOf(domain, entry) === null);
  return [
    {
      ...look,
      id,
      title,
      detail: `${folder === "" ? said : `${said}, in ${folder}`}${kept ? textWords(kept.entry) : ""}`,
      icon: "conflict",
      tone: "warn",
      atMs: kept?.entry.mtimeMs ?? null,
      // Not looked up yet, or its folder could not be read: then to where it most likely is.
      target:
        there === undefined ? leadTo(conflictLead(conflict, read)) : kept && opens(conflict, kept),
    },
    ...newest.map((path): PlaceRow => {
      const { name, aside } = names.get(path) ?? { name: ANOTHER_VERSION, aside: null };
      const copy = there?.find(({ entry }) => entry.path === path);
      const owed = copy === undefined ? null : owedOf(domain, copy.entry);
      const row = { ...look, inset: 2, id: `${id}/${fileName(path)}`, title: name } as const;
      // Nobody knows whether it is still there: nothing is offered of it.
      if (owed !== null) {
        return { ...row, detail: OWED_WORDS[owed], icon: "clock", atMs: copiedAtMs(path) };
      }
      const acts: PlaceAct[] = [];
      // What lies in a page's file is no matter of the person's.
      if (copy !== undefined && kept !== undefined && !isPageName(kept.entry.path)) {
        const { drive } = conflict;
        const pair = { domain, drive, kept: kept.entry, copy: copy.entry, from: name };
        const what = { module: "sync", id: pairId(pair), title };
        acts.push({
          id: "compare",
          label: COMPARE_LABEL,
          off: whyNotRead([kept.entry, copy.entry]),
          target: { to: "open", what },
          run: () => null,
        });
      }
      if (copy !== undefined && left.length > 1 && mayDelete) {
        acts.push(deletes(read, one, conflict, copy, left, names));
      }
      return {
        ...row,
        // What tells two of them apart stands first: a narrow row cuts the end.
        detail: `${aside === null ? "Beside" : `${upper(aside)}, beside`} ${title}${copy ? textWords(copy.entry) : ""}`,
        icon: "file",
        atMs: copiedAtMs(path),
        target: copy && opens(conflict, copy),
        acts,
      };
    }),
  ];
}

/** What stands over the files in two versions of `drives`: of deleting nothing where one of them is not here any more itself. */
export function versionsLead(read: SyncRead, drives: readonly ListedDrive[]): string | null {
  const twice = drives.flatMap(({ domain, drive }) =>
    drive === null ? [] : conflictsOf(domain.domain, drive),
  );
  if (twice.length === 0) return null;
  const isGone = ({ key, path }: Conflict) => {
    const there = read.originals[key]?.there ?? [];
    return there.length > 0 && !there.some(({ entry }) => entry.path === path);
  };
  return twice.some(isGone) ? SYNC_CONFLICT_LEAD_LEFT : SYNC_CONFLICT_LEAD;
}

/** The files in two versions as the stone lists them, the newest first, each with its versions together. */
export const versionsWith = (devices: readonly HqDeviceVm[]): VersionsOf => ({
  rows: (read, one, most) =>
    one.drive === null
      ? []
      : conflictsOf(one.domain.domain, one.drive)
          .slice(0, most)
          .flatMap((conflict) => versionRows(conflict, read, one, devices)),
  lead: versionsLead,
});
