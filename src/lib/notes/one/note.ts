/**
 * One note, whether it was typed (`*.md`) or written by hand (`*.page.html`): what a list has to know to place it, find it again
 * and offer what may be done with it. What each kind knows beside that stays in the entry it came from.
 *
 * Three tell of notes, and no file is told of by two: the notes index of all Markdown inside a vault, the shelf of the pages, and
 * the drive's list of the Markdown outside every vault. The index is the only one that knows what is private, archived or a
 * service file, so a file inside a vault that it does not name is not to be shown on the word of the drive.
 */
import type { NoteRowVm } from "@/lib/ipc/client";
import type { Notebook, OrdinaryNote, PageEntry, ShelfPlace } from "@/lib/keeperbook/shelf";
import { filePathForNote, notePathForFile, type VaultLocation } from "@/lib/vault-link/rule";

/** A notes vault, and the drive it is a folder of; its paths there are the drive's. */
export interface VaultAt {
  readonly vault: VaultLocation;
  /** `null` while nobody has said which drive that is: its notes are shown all the same. */
  readonly place: ShelfPlace | null;
}

interface AnyNote {
  /** The same as long as it is the same note, and no other's. */
  readonly key: string;
  readonly place: ShelfPlace | null;
  /** Its entry in the drive; the index does not know it. */
  readonly entry: string | null;
  /** Its path in the drive. */
  readonly path: string;
  readonly title: string;
  readonly changedMs: number;
}

/** A typed note the index of its vault tells of. */
export interface IndexedNote extends AnyNote {
  readonly from: "index";
  readonly row: NoteRowVm;
}
/** A Markdown file outside every vault. */
export interface DriveNote extends AnyNote {
  readonly from: "drive";
  readonly file: OrdinaryNote;
}
/** A page written by hand. */
export interface PageNote extends AnyNote {
  readonly from: "shelf";
  readonly page: PageEntry;
}
export type OneNote = IndexedNote | DriveNote | PageNote;

const entryKey = ({ server, domain }: ShelfPlace, entry: string) =>
  JSON.stringify(["entry", server, domain, entry]);

export const ofRow = (row: NoteRowVm, { vault, place }: VaultAt): IndexedNote => ({
  from: "index",
  row,
  key: JSON.stringify(["note", row.vaultId, row.id]),
  place,
  entry: null,
  path: filePathForNote(vault, row.path)?.relativePath ?? row.path,
  title: row.title,
  changedMs: row.updatedMs,
});

export const ofFile = (file: OrdinaryNote): DriveNote => ({
  from: "drive",
  file,
  key: entryKey(file, file.id),
  place: placeOf(file),
  entry: file.id,
  path: file.path,
  title: file.title,
  changedMs: file.changedMs,
});

export const ofPage = (page: PageEntry): PageNote => ({
  from: "shelf",
  page,
  key: entryKey(page, page.id),
  place: placeOf(page),
  entry: page.id,
  path: page.path,
  title: page.title,
  changedMs: page.changedMs,
});

const placeOf = ({ server, domain, drive }: ShelfPlace): ShelfPlace => ({ server, domain, drive });

export const sameDrive = (a: ShelfPlace, b: ShelfPlace) =>
  a.server === b.server && a.domain === b.domain && a.drive === b.drive;

/** Whether the file at `path` of the drive `place` lies in one of `vaults`, whose index alone may tell of it. */
export const inVault = (place: ShelfPlace, path: string, vaults: readonly VaultAt[]): boolean =>
  vaults.some(
    ({ vault, place: at }) =>
      at !== null &&
      sameDrive(at, place) &&
      notePathForFile([vault], vault.profileId, path) !== null,
  );

/**
 * `before` as it is in `notes` now, `null` when it is gone. A page made without a connection has an entry of its own until the
 * server answers; `present` says which it has by now (`presentId` of `keeperbook/session`).
 */
export function nowOf(
  before: OneNote,
  notes: readonly OneNote[],
  present: (page: PageEntry) => string = ({ id }) => id,
): OneNote | null {
  const key = before.from === "shelf" ? entryKey(before.page, present(before.page)) : before.key;
  return notes.find((one) => one.key === key) ?? null;
}

/** `notes` without those that an earlier one is already: of one drive, with the same entry or at the same path. */
export function withoutDoubles<T extends OneNote>(
  notes: readonly T[],
  earlier: readonly OneNote[] = [],
): T[] {
  const seen = new Set<string>();
  const isNew = ({ key, place, entry, path }: OneNote): boolean => {
    const names = [key];
    if (place !== null) {
      names.push(JSON.stringify(["path", place.server, place.domain, place.drive, path]));
      if (entry !== null) names.push(entryKey(place, entry));
    }
    const known = names.some((name) => seen.has(name));
    for (const name of names) seen.add(name);
    return !known;
  };
  for (const one of earlier) isNew(one);
  return notes.filter(isNew);
}

/** What a person may do with a note beside opening it, by what its kind and its drive allow. */
export type NoteAct = "edit" | "rename" | "trash" | "pin" | "archive" | "markRead";

export function mayDo(note: OneNote): ReadonlySet<NoteAct> {
  switch (note.from) {
    case "index": {
      const { unread, headRev } = note.row;
      const acts: NoteAct[] = ["edit", "pin", "archive", "trash"];
      // Read against a version, as `markNoteRead` has it: without one there is nothing to mark.
      return new Set(unread && headRev !== "" ? [...acts, "markRead"] : acts);
    }
    case "drive":
      return new Set();
    case "shelf": {
      const { notebook, state } = note.page;
      const writable = notebook?.writable !== false && state !== "read_only";
      return new Set(writable ? ["edit", "rename", "trash"] : []);
    }
  }
}

/** Whether it is tagged `private`: named in no list that was not asked for such notes (`keeper_notes::tags::is_private`). */
export function isPrivate(note: OneNote): boolean {
  const tags = note.from === "index" ? note.row.tags : note.from === "drive" ? note.file.tags : [];
  return tags?.some((tag) => tag === "private" || tag.startsWith("private/")) === true;
}

/** Two versions of it clashed: another lies beside it, or it is that other one. */
export function clash(note: OneNote): "has_second" | "is_second" | null {
  if (note.from === "index" && note.row.conflict) return "has_second";
  return note.from === "shelf" && note.page.conflictCopy ? "is_second" : null;
}

/** Whether it lies in the folder `path` of the vault itself, not in one below. */
export function inFolder(note: OneNote, { vault, place }: VaultAt, path: string): boolean {
  if (note.from === "index") {
    return note.row.vaultId === vault.id && parentOf(note.row.path) === path;
  }
  const at = notePathForFile([vault], vault.profileId, note.path);
  return (
    at !== null &&
    at.vaultDir === path &&
    place !== null &&
    note.place !== null &&
    sameDrive(note.place, place)
  );
}

const parentOf = (path: string) => path.slice(0, Math.max(0, path.lastIndexOf("/")));

/** Whether it stands in `notebook`: a page in the folder itself, a typed note also in one below. */
export const inNotebook = (note: OneNote, notebook: Notebook): boolean =>
  note.from === "shelf"
    ? note.page.notebook?.id === notebook.id
    : (note.place === null || sameDrive(note.place, notebook)) &&
      note.path.startsWith(`${notebook.path}/`);
