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
import { landOnRiverNodeNow } from "./requested-place";
import { lookAgain, readSyncAgain } from "./signals";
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
export const NOT_LOOKED =
  "keeper could not look whether this version is still as it was listed. Try again.";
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

const isAsListed = (now: ReadOnlyEntryVm, was: ReadOnlyEntryVm): boolean =>
  now.id === was.id && now.size === was.size && now.mtimeMs === was.mtimeMs;

/**
 * What the folder has this moment, and whether `version` still is what its row says: nothing is opened or
 * deleted by what stood on the screen before. If it is not, the file is looked up anew.
 */
async function lookNow({ domain, drive, key }: Conflict, { entry: was }: VersionThere) {
  const { entries } = await filesReadonlyListAll(domain, drive, folderOf(was.path));
  const now = entries.find(({ path }) => path === was.path);
  const why = now === undefined ? WENT : isAsListed(now, was) ? null : CHANGED;
  if (why !== null) void lookAgain(key);
  return { entries, why };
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
    run() {
      // Whoever goes on meanwhile is not called back.
      const still = asking();
      void sure().then((is) => {
        if (!is || !still()) return;
        const bare = { domain, entryId, path };
        if (!landOnRiverNodeNow("", { open: true, bare, onMissing: inFiles })) inFiles();
      });
    },
  };
}

/** The versions at `paths` as one names them in a sentence, and that they stay. */
function staysWords(paths: readonly string[], kept: string, devices: readonly HqDeviceVm[]) {
  const names = paths.map((path) => {
    if (path === kept) return `“${fileName(path)}”`;
    const name = versionFrom(path, kept, devices);
    return name.charAt(0).toLowerCase() + name.slice(1);
  });
  const last = names.pop() ?? "";
  const all = names.length === 0 ? last : `${names.join(", ")} and ${last}`;
  return `${all.charAt(0).toUpperCase()}${all.slice(1)} ${names.length === 0 ? "stays" : "stay"}.`;
}

/** The map's own question for `copy`. It goes only as it was listed, and while another of `versions` lies in the folder. */
function deletes(
  read: SyncRead,
  { domain }: ListedDrive,
  conflict: Conflict,
  copy: VersionThere,
  versions: readonly VersionThere[],
  devices: readonly HqDeviceVm[],
): PlaceAct {
  const { drive, copies } = conflict;
  const { path, id: entryId, name } = copy.entry;
  const at = { server: read.vm?.server ?? "", domain: domain.domain };
  const { node } = bareLeaf({ domain: domain.domain, entryId, path }, at);
  const id = (copy.link === null ? undefined : parseKeeperLink(copy.link)?.node) ?? node.id;
  const others = versions.filter((one) => one !== copy).map(({ entry }) => entry.path);
  const kept = others.find((one) => !copies.includes(one)) ?? conflict.path;
  const file: FileToDelete = {
    entryId,
    drive,
    path,
    name,
    bare: copy.link === null,
    async check() {
      const { entries, why } = await lookNow(conflict, copy);
      if (why !== null) return { refusal: why };
      const left = others.filter((one) => entries.some((entry) => entry.path === one));
      return left.length === 0
        ? { refusal: LAST_LEFT }
        : { stays: staysWords(left, kept, devices) };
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
  const names = newest.map((copy) => versionFrom(copy, kept?.entry.path ?? conflict.path, devices));
  return [
    {
      ...look,
      id,
      title,
      detail: folder === "" ? said : `${said}, in ${folder}`,
      icon: "conflict",
      tone: "warn",
      atMs: kept?.entry.mtimeMs ?? null,
      // Not looked up yet, or its folder could not be read: then to where it most likely is.
      target:
        there === undefined ? leadTo(conflictLead(conflict, read)) : kept && opens(conflict, kept),
    },
    ...newest.map((path, at): PlaceRow => {
      const atMs = copiedAtMs(path);
      const copy = there?.find(({ entry }) => entry.path === path);
      const alike = atMs !== null && names.filter((name) => name === names[at]).length > 1;
      const time = { hour: "2-digit", minute: "2-digit" } as const;
      const acts: PlaceAct[] = [];
      // What lies in a page's file is no matter of the person's.
      if (copy !== undefined && kept !== undefined && !isPageName(kept.entry.path)) {
        const { drive } = conflict;
        const pair = { domain, drive, kept: kept.entry, copy: copy.entry, from: names[at] };
        const what = { module: "sync", id: pairId(pair), title };
        acts.push({
          id: "compare",
          label: COMPARE_LABEL,
          off: whyNotRead([kept.entry, copy.entry]),
          target: { to: "open", what },
          run: () => null,
        });
      }
      if (copy !== undefined && there !== undefined && there.length > 1 && mayDelete) {
        acts.push(deletes(read, one, conflict, copy, there, devices));
      }
      return {
        ...look,
        inset: 2,
        id: `${id}/${fileName(path)}`,
        title: names[at],
        // What tells two of them apart stands first: a narrow row cuts the end.
        detail: alike
          ? `Set aside at ${new Date(atMs).toLocaleTimeString(undefined, time)}, beside ${title}`
          : `Beside ${title}`,
        icon: "file",
        atMs,
        target: copy && opens(conflict, copy),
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
