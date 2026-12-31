/**
 * The saved states of a panel on a drive (D-125): files of their own that never change, in a folder for
 * each panel, `files/panels/<folder>/<time>-<name>.panel.json`.
 *
 * Which folder is a panel's is told by the `panel_id` its files hold, for a title belongs to the agent and
 * changes. The drive's own rules hold for every step: a name is never written over, and only the drive's
 * answer says that a file is there. Nothing of a file is logged.
 */
import {
  type FileEntry,
  FileRefusal,
  type NodeOnMap,
  type PageFiles,
  type RefusalKind,
  refusalOf,
} from "@/lib/keeperbook/session/page-files";
import { nodeLink } from "@/lib/links/keeper-link";
import { owedOf } from "@/lib/stores/a2ui/nodes-owed";
import {
  fileName,
  folderName,
  isFolderOf,
  isSavedPanel,
  PANELS_FOLDER,
  readFileName,
} from "@/lib/stores/a2ui/saved-names";
import type { DrivePlace } from "@/lib/stores/a2ui/saved-places";
import { logSaved } from "@/lib/stores/a2ui/saved-states";
import { fileKey, marksHeld, marksOf } from "@/lib/stores/a2ui/state-marks";
import { heardState } from "@/lib/stores/a2ui/state-said";
import A2UI_LIMITS from "../../../../syncular/limits.json";

/** What is asked of a drive here. */
export type StateFiles = Pick<PageFiles, "list" | "folder" | "put" | "bring" | "text">;

/** One saved state on a drive. */
export interface FileState {
  readonly from: "drive";
  readonly id: string;
  readonly place: DrivePlace;
  readonly name: string;
  readonly at: Date | null;
  readonly path: string;
  /** The version of the entry; a new name is one too. */
  readonly revision: string;
  /** What it holds, whatever it is called. */
  readonly contentId: string | null;
  /** In bytes, where the drive says. */
  readonly size: number | null;
  /** The link of the node that stands for it; `null` while it has none. */
  readonly link: string | null;
  /** The node that stands for it, where this device has one. */
  readonly node: NodeOnMap | null;
  /** It was saved here, and its node does not stand whole yet. */
  readonly nodeFollows: boolean;
  /** Whether the panel folder's node in the graph is no longer active (e.g. archived by the person). */
  readonly folderArchived?: boolean;
}

/** The link of what `entry` is on the map; `null` where the drive has no graph, or the entry has no active node. */
const linkOf = (
  { domain, hasGraph }: DrivePlace,
  { node }: Pick<FileEntry, "node">,
): string | null => (hasGraph && node?.lifecycle === "active" ? nodeLink(domain, node.id) : null);

/** Whether a listing says already that a file is too large to be a saved state: it is not fetched then. */
export const isTooLarge = ({ size }: { readonly size: number | null }): boolean =>
  size !== null && size > A2UI_LIMITS.a2uiKeptFileMaxBytes;

/** How many folders of other names are looked into for a panel whose title changed since. */
const OTHER_FOLDERS = 30;
/** How many of a folder's files are read for its panel, where the newest cannot be. */
const TRIES = 3;
/** How often a name is counted up where it is taken. */
const MOST_OF_A_NAME = 50;

/** The panel each folder is of, by the folder's entry: a file never changes, so it is read once. */
const panelOfFolder = new Map<string, string>();
/** The files that name no panel. */
const nobodys = new Set<string>();

/** Test-only: forget which folder is whose. */
export function forgetFoldersForTest(): void {
  panelOfFolder.clear();
  nobodys.clear();
}

const newestFirst = (a: FileEntry, b: FileEntry): number =>
  a.name === b.name ? b.changedMs - a.changedMs : a.name < b.name ? 1 : -1;

const statesIn = (entries: readonly FileEntry[]): FileEntry[] =>
  entries.filter(({ dir, name }) => !dir && isSavedPanel(name)).sort(newestFirst);

const shown = (place: DrivePlace, entry: FileEntry, folderArchived = false): FileState => {
  const { id, name, path, changedMs, revision, contentId, size, node } = entry;
  const told = readFileName(name);
  const at = told.at ?? (changedMs > 0 ? new Date(changedMs) : null);
  const link = linkOf(place, entry);
  const owed = place.writable && place.hasGraph ? owedOf(id) : undefined;
  const away = node !== null && node.lifecycle !== "active";
  // Undo (revive: true) in an archived folder only revives an existing archived state node (never creates a new
  // one or revives a merged one); ordinary saves never create or revive nodes in an archived folder or put-away state.
  const nodeFollows =
    owed !== undefined &&
    (owed.revive
      ? folderArchived
        ? node?.lifecycle === "archived"
        : node?.lifecycle !== "merged"
      : !folderArchived && !away);
  const file = { id, path, revision, contentId, size, link, node, nodeFollows, folderArchived };
  return { from: "drive", place, name: told.name, at, ...file };
};

/** A saved state's text, brought to this device where it is not here yet. */
export async function textOf(files: StateFiles, id: string): Promise<string> {
  await files.bring(id);
  return files.text(id);
}

/** What a file's text holds; `null` where that is no JSON. */
export function jsonOf(text: string): unknown {
  try {
    return JSON.parse(text.replace(/^\uFEFF/, ""));
  } catch {
    return null;
  }
}

function panelIn(file: unknown): string | null {
  const id =
    typeof file === "object" && file !== null ? (file as { panel_id?: unknown }).panel_id : null;
  return typeof id === "string" ? id : null;
}

/** Whose folder `folder` is, by one of its `states`; `null` where none can be read. `wanted` is looked for. */
async function panelOf(
  files: StateFiles,
  folder: FileEntry,
  states: readonly FileEntry[],
  wanted: string,
): Promise<string | null> {
  const known = panelOfFolder.get(folder.id);
  if (known !== undefined) return known;
  let offline: unknown = null;
  // Too large ones are no saved states, however many somebody laid in front.
  for (const entry of states.filter((one) => !isTooLarge(one)).slice(0, TRIES)) {
    if (nobodys.has(fileKey(entry))) continue;
    try {
      const file = jsonOf(await textOf(files, entry.id));
      heardState(fileKey(entry), file);
      const found = panelIn(file);
      if (found === null) {
        nobodys.add(fileKey(entry));
        continue;
      }
      // Read for its panel, it is not read again to say what changed.
      if (found === wanted) {
        marksHeld(fileKey(entry), () => marksOf(file)).catch((error: unknown) =>
          logSaved("a2ui.saved_compare", error),
        );
      }
      panelOfFolder.set(folder.id, found);
      return found;
    } catch (error: unknown) {
      // A file that is gone or no text says nothing; a drive that is not reached may know it.
      if (refusalOf(error).kind === "offline") offline = error;
    }
  }
  if (offline !== null) throw offline;
  return null;
}

export interface PanelFolder {
  readonly path: string;
  /** Newest first. */
  readonly states: readonly FileState[];
  /** The panel's node, which its folder is (A2UI/AD-16); `null` while that has none. */
  readonly link: string | null;
  /** Whether the folder's node in the graph is no longer active (e.g. archived by the person). */
  readonly folderArchived: boolean;
}

/**
 * The folder of the panel `panelId` on `place`; `null` where it has none. The folders its `title` would name
 * are looked at first, and then as many others as {@link OTHER_FOLDERS}, the last changed first.
 */
export async function folderOf(
  files: StateFiles,
  place: DrivePlace,
  panelId: string,
  title: string,
): Promise<PanelFolder | null> {
  const { drive } = place;
  const found = await files.list({ drive, path: PANELS_FOLDER });
  const folders = (found ?? []).filter(({ dir }) => dir);
  const likely = (one: FileEntry) => panelOfFolder.get(one.id) === panelId;
  const named = (one: FileEntry) => isFolderOf(one.name, title);
  const others = folders
    .filter((one) => !likely(one) && !named(one) && !panelOfFolder.has(one.id))
    .sort((a, b) => b.changedMs - a.changedMs)
    .slice(0, OTHER_FOLDERS);
  const first = folders.filter((one) => likely(one) || named(one));
  let failed: unknown = null;
  for (const folder of [...first, ...others]) {
    const states = statesIn((await files.list({ drive, path: folder.path })) ?? []);
    try {
      if ((await panelOf(files, folder, states, panelId)) !== panelId) continue;
    } catch (error: unknown) {
      failed = error;
      continue;
    }
    const folderArchived = folder.node !== null && folder.node.lifecycle !== "active";
    return {
      path: folder.path,
      states: states.map((one) => shown(place, one, folderArchived)),
      link: linkOf(place, folder),
      folderArchived,
    };
  }
  // "None" is only said where every folder was read.
  if (failed !== null) throw failed;
  return null;
}

/** Every saved state of `place`, by the folder it lies in; the names alone, no file is read. */
export async function everyFolder(
  files: StateFiles,
  place: DrivePlace,
): Promise<readonly PanelFolder[]> {
  const { drive } = place;
  const found = await files.list({ drive, path: PANELS_FOLDER });
  const folders = (found ?? []).filter(({ dir }) => dir);
  const read = await Promise.all(
    folders.map(async (folder) => {
      const { path, node } = folder;
      const states = statesIn((await files.list({ drive, path })) ?? []);
      const folderArchived = node !== null && node.lifecycle !== "active";
      return {
        path,
        states: states.map((one) => shown(place, one, folderArchived)),
        link: linkOf(place, folder),
        folderArchived,
      };
    }),
  );
  return read.filter(({ states }) => states.length > 0);
}

export interface NewState {
  readonly place: DrivePlace;
  readonly panelId: string;
  /** The panel's folder where it has one; else the name of a new one, as the person confirmed it. */
  readonly folder: { readonly path: string } | { readonly wanted: string };
  readonly name: string;
  readonly at: Date;
  /** The whole text, as `a2ui.state_export` made it. */
  readonly text: string;
  /** The nodes the person was shown that the panel names, by id: its node is tied to them. */
  readonly about?: readonly string[];
}

/** A file that was sent and of which nobody said yet what became of it: its place and its very bytes. */
export interface OpenSave {
  readonly place: DrivePlace;
  readonly folder: string;
  readonly path: string;
  readonly name: string;
  readonly at: Date;
  readonly text: string;
  readonly about: readonly string[];
}

export type SaveEnd =
  /** The drive has it. */
  | {
      readonly kind: "saved";
      readonly place: DrivePlace;
      readonly state: FileState;
      readonly about: readonly string[];
    }
  /**
   * It is on its way: it lies in this device's queue, it was sent and is in no listing yet, or somebody of the
   * drive decides first (`proposed`).
   */
  | {
      readonly kind: "waiting";
      /** The entry it will be; `null` where nobody said. */
      readonly entry: string | null;
      readonly about: readonly string[];
      readonly place: DrivePlace;
      readonly path: string;
      readonly name: string;
      readonly proposed: boolean;
      /** The drive's server was not reached: it goes with the next connection. */
      readonly queued: boolean;
      /** The server refused it and it stays in the queue all the same: why, `""` where nobody says. */
      readonly refused: string | null;
    }
  /**
   * It may be on the drive, in the queue or nowhere; {@link askAgain} asks. `taken`: another file has its very
   * name there, so it cannot be sent again.
   */
  | { readonly kind: "unknown"; readonly open: OpenSave; readonly taken: boolean };

/** The list reads these of a file that was just sent. */
const UNREAD = { revision: "", contentId: null, size: null, link: null, node: null };

const fold = (name: string) => name.normalize("NFC").toLowerCase();

/** Whether the file at `path` is by its name the one sent as `sent`, or a copy a drive laid beside that. */
export const mayBe = (path: string, sent: string): boolean =>
  fold(path) === fold(sent) || fold(path).startsWith(fold(sent).replace(/\.json$/, ""));

/** The folder a new panel gets: one of that name nobody else's states lie in. */
async function freeFolder(files: StateFiles, { place, panelId }: NewState, wanted: string) {
  const { drive } = place;
  const found = (await files.list({ drive, path: PANELS_FOLDER })) ?? [];
  for (let again = 1; again <= MOST_OF_A_NAME; again += 1) {
    const name = folderName(wanted, again);
    const taken = found.find((one) => fold(one.name) === fold(name));
    if (taken === undefined) return `${PANELS_FOLDER}/${name}`;
    if (!taken.dir) continue;
    const states = statesIn((await files.list({ drive, path: taken.path })) ?? []);
    // An empty one is of a save that did not come to its end.
    if (states.length === 0 || (await panelOf(files, taken, states, panelId)) === panelId) {
      return taken.path;
    }
  }
  throw new FileRefusal("exists", "every number of this folder's name is taken");
}

/**
 * The file of these very bytes in its folder: under its own name, or beside it where the drive put a copy.
 * `taken`: another file has the name. `null`: it is not there, or nobody can say.
 */
async function findOwn(
  files: StateFiles,
  { place, folder, path, text }: OpenSave,
): Promise<FileEntry | "taken" | null> {
  const listed = statesIn((await files.list({ drive: place.drive, path: folder })) ?? []);
  let taken = false;
  for (const entry of listed) {
    if (!mayBe(entry.path, path)) continue;
    const named = fold(entry.path) === fold(path);
    if ((await textOf(files, entry.id)) === text) return entry;
    taken ||= named;
  }
  return taken ? "taken" : null;
}

/** Refusals of a put that come before anything is queued. */
const surelyNot = ({ kind }: FileRefusal): boolean =>
  ["not_understood", "outdated", "not_held"].includes(kind);

/** Refusals that are the drive's last word on a file, as `keeper-files` takes the put out of its queue for them. */
const plain = ({ kind }: FileRefusal): boolean => ["forbidden", "too_large"].includes(kind);

/** The drive said no, and the file is not there. Whether the put is out of the queue the next sending tells. */
interface Refused {
  readonly kind: "refused";
  readonly refusal: FileRefusal;
}

/**
 * Sends the file once. `sent`: it was sent before, and what became of that is not known; a name that is taken
 * and in no listing is then its own, which is on its way. `taken`: another's has the name.
 */
async function attempt(
  files: StateFiles,
  open: OpenSave,
  sent: boolean,
): Promise<SaveEnd | Refused | "taken"> {
  const { place, path, name, at, text, about } = open;
  const saved = (id: string, where: string): SaveEnd => ({
    kind: "saved",
    place,
    about,
    state: {
      from: "drive",
      id,
      place,
      name,
      at,
      path: where,
      ...UNREAD,
      nodeFollows: place.writable && place.hasGraph,
    },
  });
  const waiting = (how: {
    entryId?: string;
    proposed?: boolean;
    queued?: boolean;
    refused?: string;
  }): SaveEnd => ({
    kind: "waiting",
    entry: how.entryId || null,
    about,
    place,
    path,
    name,
    proposed: how.proposed ?? false,
    queued: how.queued ?? false,
    refused: how.refused ?? null,
  });
  const unknown: SaveEnd = { kind: "unknown", open, taken: false };
  /** Looks for it on the drive; a drive that cannot be looked at says nothing. */
  const look = () =>
    findOwn(files, open).catch((error: unknown) => {
      logSaved("a2ui.save_look", error);
      return undefined;
    });
  try {
    // An agent drew what is in it: it is not the person's own writing.
    const put = await files.put({ drive: place.drive, path }, new TextEncoder().encode(text), {
      written: false,
    });
    if (put.kind === "saved") return saved(put.entryId, path);
    if (put.kind === "waiting") return waiting(put);
    // The name was taken meanwhile, and the drive laid these bytes beside it.
    const own = await look();
    return own && own !== "taken" ? saved(own.id, own.path) : unknown;
  } catch (error: unknown) {
    const refusal = refusalOf(error);
    logSaved("a2ui.save_put", refusal);
    // Out of the queue, or never in it. One sent before may have arrived, and the listing not know it yet.
    if (!sent && (refusal.outcome === "dropped" || surelyNot(refusal))) throw refusal;
    // It may have been queued before it failed, or the answer alone was lost.
    const own = await look();
    if (own && own !== "taken") return saved(own.id, own.path);
    if (refusal.outcome === "refused") {
      return waiting({ refused: WHY_NOT_SAVED[refusal.kind] ?? "" });
    }
    if (own === null && plain(refusal)) return { kind: "refused", refusal };
    if (refusal.kind !== "exists") return unknown;
    // The first time these bytes were sent, and to a name that has another's: nothing of them is there.
    if (!sent) return "taken";
    return own === null ? waiting({}) : { ...unknown, taken: own === "taken" };
  }
}

/**
 * Sends the file until something is known of it, three times at most: once more after an end that is not known,
 * and once more after a plain refusal. The same refusal twice is the end of it, for had the put before been
 * queued, its name would be taken: it throws then, and nothing is left on its way.
 */
async function send(files: StateFiles, open: OpenSave, sent: boolean): Promise<SaveEnd | "taken"> {
  let before: "unknown" | "refused" | null = sent ? "unknown" : null;
  for (;;) {
    const end = await attempt(files, open, before !== null);
    if (end === "taken") return end;
    if (end.kind === "refused") {
      if (before === "refused") throw end.refusal;
    } else if (end.kind !== "unknown" || before !== null) return end;
    before = end.kind;
  }
}

/**
 * Asks what became of a file that was sent. With `maySend` false it only looks for it; else it sends it once
 * more where it is not there, the same bytes under the same name, which makes no second one. Throws where the
 * drive refuses it and nothing of it is on its way.
 */
export async function askAgain(
  files: StateFiles,
  open: OpenSave,
  maySend: boolean,
): Promise<SaveEnd> {
  const own = await findOwn(files, open).catch((error: unknown) => {
    logSaved("a2ui.save_look", error);
    return null;
  });
  if (own !== null && own !== "taken") {
    const { place, name, at } = open;
    const state: FileState = {
      from: "drive",
      id: own.id,
      place,
      name,
      at,
      path: own.path,
      ...UNREAD,
      nodeFollows: place.writable && place.hasGraph,
    };
    return { kind: "saved", place, state, about: open.about };
  }
  const unknown: SaveEnd = { kind: "unknown", open, taken: own === "taken" };
  if (!maySend || own === "taken") return unknown;
  const end = await send(files, open, true);
  return end === "taken" ? unknown : end;
}

/**
 * Writes one new file, never over another: where somebody else's has the name it is counted up. Throws only
 * where nothing of it is there or on its way; whatever else goes wrong is told as what is known of it.
 */
export async function saveState(files: StateFiles, ask: NewState): Promise<SaveEnd> {
  const { place, at, text, about = [] } = ask;
  const { drive } = place;
  const folder =
    "path" in ask.folder
      ? ask.folder.path
      : ((await folderOf(files, place, ask.panelId, ask.folder.wanted))?.path ??
        (await freeFolder(files, ask, ask.folder.wanted)));
  await files.folder(drive, folder);
  for (let again = 1; again <= MOST_OF_A_NAME; again += 1) {
    const file = fileName(at, ask.name, again);
    const { name } = readFileName(file);
    const open: OpenSave = { place, folder, path: `${folder}/${file}`, name, at, text, about };
    const end = await send(files, open, false);
    if (end !== "taken") return end;
  }
  throw new FileRefusal("exists", "every number of this name is taken");
}

const WHY_NOT_SAVED: Partial<Record<RefusalKind, string>> = {
  offline: "The drive cannot be reached right now.",
  not_held: "This device has no access to the drive.",
  forbidden: "You may not write to this drive.",
  too_large: "This state is too large for the drive.",
  outdated: "keeper’s service is older than this window. Restart keeper.",
  exists: "The name of the file or of its folder is taken. Give it another one.",
};

/** Why a state was not written to a drive, in keeper's own words: the drive's message may name a file. */
export const whyNotWritten = (error: unknown): string =>
  WHY_NOT_SAVED[refusalOf(error).kind] ?? "Something went wrong on the way to the drive.";

const WHY_NOT_READ: Partial<Record<RefusalKind, string>> = {
  offline: "The drive cannot be reached right now.",
  not_held: "This device has no access to the drive.",
  gone: "It is not on the drive.",
  forbidden: "You may not read it.",
  too_large: "It is too large to be read here.",
  not_text: "It is no text.",
};

/** Why something of a drive was not read. */
export const whyNotRead = (error: unknown): string =>
  WHY_NOT_READ[refusalOf(error).kind] ?? "Something went wrong on the way from the drive.";
