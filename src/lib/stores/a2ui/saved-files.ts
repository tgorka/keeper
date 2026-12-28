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
  type PageFiles,
  type RefusalKind,
  refusalOf,
} from "@/lib/keeperbook/session/page-files";
import {
  fileName,
  folderName,
  isFolderOf,
  isSavedPanel,
  PANELS_FOLDER,
  readFileName,
} from "@/lib/stores/a2ui/saved-names";
import type { DrivePlace } from "@/lib/stores/a2ui/saved-places";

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
}

/** How many folders of other names are looked into for a panel whose title changed since. */
const OTHER_FOLDERS = 30;
/** How many of a folder's files are read for its panel, where the newest cannot be. */
const TRIES = 3;
/** How often a name is counted up where it is taken. */
const MOST_OF_A_NAME = 50;

/** The panel each folder is of, by the folder's entry: a file never changes, so it is read once. */
const panelOfFolder = new Map<string, string>();

/** Test-only: forget which folder is whose. */
export function forgetFoldersForTest(): void {
  panelOfFolder.clear();
}

const newestFirst = (a: FileEntry, b: FileEntry): number =>
  a.name === b.name ? b.changedMs - a.changedMs : a.name < b.name ? 1 : -1;

const statesIn = (entries: readonly FileEntry[]): FileEntry[] =>
  entries.filter(({ dir, name }) => !dir && isSavedPanel(name)).sort(newestFirst);

const shown = (place: DrivePlace, { id, name, path, changedMs }: FileEntry): FileState => {
  const told = readFileName(name);
  const at = told.at ?? (changedMs > 0 ? new Date(changedMs) : null);
  return { from: "drive", id, place, name: told.name, at, path };
};

/** A saved state's text, brought to this device where it is not here yet. */
export async function textOf(files: StateFiles, id: string): Promise<string> {
  await files.bring(id);
  return files.text(id);
}

function panelIn(text: string): string | null {
  try {
    const file: unknown = JSON.parse(text);
    const id =
      typeof file === "object" && file !== null ? (file as { panel_id?: unknown }).panel_id : null;
    return typeof id === "string" ? id : null;
  } catch {
    return null;
  }
}

/** Whose folder `folder` is, by one of its `states`; `null` where none can be read. */
async function panelOf(
  files: StateFiles,
  folder: FileEntry,
  states: readonly FileEntry[],
): Promise<string | null> {
  const known = panelOfFolder.get(folder.id);
  if (known !== undefined) return known;
  let offline: unknown = null;
  for (const { id } of states.slice(0, TRIES)) {
    try {
      const found = panelIn(await textOf(files, id));
      if (found === null) continue;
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
      if ((await panelOf(files, folder, states)) !== panelId) continue;
    } catch (error: unknown) {
      failed = error;
      continue;
    }
    return { path: folder.path, states: states.map((one) => shown(place, one)) };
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
    folders.map(async ({ path }) => {
      const states = statesIn((await files.list({ drive, path })) ?? []);
      return { path, states: states.map((one) => shown(place, one)) };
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
  /** The whole text, as `a2ui.state_export` made it; a second try gives the same one. */
  readonly text: string;
}

export interface SavedFile {
  readonly state: FileState;
  readonly folder: string;
  /** The drive has it; `false`: this device sends it when it can. */
  readonly there: boolean;
  /** Somebody of the drive decides first whether it is taken. */
  readonly proposed: boolean;
}

/** The folder a new panel gets: one of that name nobody else's states lie in. */
async function freeFolder(files: StateFiles, { place, panelId }: NewState, wanted: string) {
  const { drive } = place;
  const found = (await files.list({ drive, path: PANELS_FOLDER })) ?? [];
  const fold = (name: string) => name.normalize("NFC").toLowerCase();
  for (let again = 1; again <= MOST_OF_A_NAME; again += 1) {
    const name = folderName(wanted, again);
    const taken = found.find((one) => fold(one.name) === fold(name));
    if (taken === undefined) return `${PANELS_FOLDER}/${name}`;
    if (!taken.dir) continue;
    const states = statesIn((await files.list({ drive, path: taken.path })) ?? []);
    // An empty one is of a save that did not come to its end.
    if (states.length === 0 || (await panelOf(files, taken, states)) === panelId) return taken.path;
  }
  throw new FileRefusal("exists", "every number of this folder's name is taken");
}

/**
 * Writes one new file and answers where it lies. Never over another: where the name is taken it is counted
 * up, but for a file that holds these very bytes, which is this save, tried again after an answer that was
 * lost.
 */
export async function saveState(files: StateFiles, ask: NewState): Promise<SavedFile> {
  const { place, name, at, text } = ask;
  const { drive } = place;
  const folder =
    "path" in ask.folder ? ask.folder.path : await freeFolder(files, ask, ask.folder.wanted);
  await files.folder(drive, folder);
  const bytes = new TextEncoder().encode(text);
  const saved = (id: string, path: string, there: boolean, proposed = false): SavedFile => ({
    state: {
      from: "drive",
      id,
      place,
      name: readFileName(path.slice(folder.length + 1)).name,
      at,
      path,
    },
    folder,
    there,
    proposed,
  });
  for (let again = 1; again <= MOST_OF_A_NAME; again += 1) {
    const file = fileName(at, name, again);
    const path = `${folder}/${file}`;
    try {
      // An agent drew what is in it: it is not the person's own writing.
      const put = await files.put({ drive, path }, bytes, { written: false });
      if (put.kind === "copy") throw new FileRefusal("exists", "the name was taken meanwhile");
      const waits = put.kind === "waiting";
      return saved(put.entryId, path, !waits, waits && put.proposed);
    } catch (error: unknown) {
      if (refusalOf(error).kind !== "exists") throw error;
      const listed = (await files.list({ drive, path: folder })) ?? [];
      const fold = (one: string) => one.normalize("NFC").toLowerCase();
      const there = listed.find((one) => fold(one.name) === fold(file));
      if (there !== undefined && (await textOf(files, there.id)) === text) {
        return saved(there.id, there.path, true);
      }
    }
  }
  throw new FileRefusal("exists", "every number of this name is taken");
}

const WHY_NOT_SAVED: Partial<Record<RefusalKind, string>> = {
  offline: "The drive cannot be reached right now.",
  not_held: "The drive is not on this device any more.",
  forbidden: "You may not write to this drive.",
  too_large: "This state is too large for the drive.",
  outdated: "keeper’s service is older than this window. Restart keeper.",
  exists: "This name is taken. Give it another one.",
};

/** Why a drive did not do it, in keeper's own words: its message may name a file. */
export const driveSentence = (error: unknown): string =>
  WHY_NOT_SAVED[refusalOf(error).kind] ?? "The drive did not take it.";
