/**
 * The one list of both kinds. The index answers in windows and in an order of its own, which nothing here changes: what else
 * there is gets laid between its rows. What would stand below the last row of a window waits for the next one, or the list would
 * move under whoever reads it.
 */
import { NOTEBOOKS_FOLDER, type Notebook, type ShelfPlace } from "@/lib/keeperbook/shelf";
import type { NoteScope, NoteSortChoice } from "@/lib/stores/notes-filters";
import type { DriveNote, IndexedNote, OneNote, PageNote } from "./note";
import { inFolder, inNotebook, inVault, isPrivate, type VaultAt, withoutDoubles } from "./note";
import { plain, titleMatches } from "./search";

/** What the person asked for, as the bar of Notes holds it (`NotesFiltersState`). */
export interface Asked {
  readonly scope: NoteScope;
  /** The notebook that was chosen, `null` for none. */
  readonly notebook: Notebook | null;
  readonly text: string;
  readonly tagTerms: readonly unknown[];
  readonly flags: readonly string[];
  readonly origin: string | null;
  readonly agentOnly: boolean;
  readonly pinnedOnly: boolean;
  readonly includePrivate: boolean;
  readonly sort: NoteSortChoice | null;
}

/** How a note answers a search, the best first. */
export type Found = "title" | "text" | "meaning";
const FOUND: readonly Found[] = ["title", "text", "meaning"];

export interface Sources {
  /**
   * The window of the index in its order, and how many there are in all; `null` where this device has no vault. Of a folder and a
   * notebook it is all of their notes (`notes_tree`), private and archived ones too.
   */
  readonly index: { readonly notes: readonly IndexedNote[]; readonly total: number } | null;
  readonly files: readonly DriveNote[];
  readonly pages: readonly PageNote[];
  readonly vaults: readonly VaultAt[];
  /** What a search of the texts found among files and pages, by their keys. */
  readonly found?: ReadonlyMap<string, Found>;
}

export interface OneList {
  readonly notes: readonly OneNote[];
  /** All that belongs here, also what waits for the next window. */
  readonly total: number;
  /** Private ones that this list left out itself; what the index left out it says itself. */
  readonly private: number;
  /** The filter asks for what only the index knows (a space, a tag, a mark): pages and other files are not in the list. */
  readonly indexAlone: boolean;
}

/**
 * Whether a file outside every vault stands in Recent (the owner's rule for Notes: the vault's notes, all pages, and what lies
 * in a notebook). A README is found by a search and among the files. Where the drive has no vault here, nothing else would
 * tell of its notes: all of them.
 */
export const standsInRecent = (file: DriveNote, vaults: readonly VaultAt[]): boolean =>
  file.path.startsWith(`${NOTEBOOKS_FOLDER}/`) || !hasVault(file.file, vaults);

const hasVault = ({ server, domain, drive }: ShelfPlace, vaults: readonly VaultAt[]) =>
  vaults.some(
    ({ place }) =>
      place !== null && place.server === server && place.domain === domain && place.drive === drive,
  );

/** Whether `asked` narrows by what a page and a file outside the vaults do not say of themselves. */
export const asksTheIndex = (asked: Asked): boolean =>
  asked.scope.kind === "space" ||
  asked.tagTerms.length > 0 ||
  asked.flags.length > 0 ||
  asked.origin !== null ||
  asked.agentOnly ||
  asked.pinnedOnly;

type Before = (a: OneNote, b: OneNote) => number;

const byPath: Before = (a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0);
const latest: Before = (a, b) => b.changedMs - a.changedMs || byPath(a, b);
const isPinned = (note: OneNote): boolean => note.from === "index" && note.row.pinned;

/** By the title as the index compares it: letter by letter, without accents and capitals. */
function byName(a: OneNote, b: OneNote): number {
  const [left, right] = [plain(a.title), plain(b.title)];
  return left < right ? -1 : left > right ? 1 : 0;
}

/**
 * Which of two stands first, for the notes the index does not order. `null`: it goes by what they do not have (when it was
 * created or recorded, a place of its own), so they stand after its notes, the latest first.
 */
function order(asked: Asked, found: (note: OneNote) => Found): Before | null {
  const { sort } = asked;
  if (sort === null || sort.key === "relevance") {
    if (asked.text.trim() !== "") {
      return (a, b) => FOUND.indexOf(found(a)) - FOUND.indexOf(found(b)) || latest(a, b);
    }
    return (a, b) => Number(isPinned(b)) - Number(isPinned(a)) || latest(a, b);
  }
  const turn = sort.dir === "asc" ? 1 : -1;
  if (sort.key === "name") return (a, b) => turn * byName(a, b) || byPath(a, b);
  if (sort.key === "modified") {
    return (a, b) => turn * (a.changedMs - b.changedMs) || byPath(a, b);
  }
  return null;
}

/** `others`, which are in the order `before`, laid between `rows`, whose own order stays. */
function laidIn(rows: readonly OneNote[], others: readonly OneNote[], before: Before): OneNote[] {
  const laid: OneNote[] = [];
  let next = 0;
  for (const row of rows) {
    while (next < others.length && before(others[next], row) < 0) laid.push(others[next++]);
    laid.push(row);
  }
  return laid.concat(others.slice(next));
}

/** Whether a note lies where the list looks: in the notebook or the folder that was chosen. `null`: it looks everywhere. */
function placeOf({ scope, notebook }: Asked, vaults: readonly VaultAt[]) {
  if (notebook !== null) return (note: OneNote) => inNotebook(note, notebook);
  if (scope.kind !== "folder") return null;
  const at = vaults.find(({ vault }) => vault.id === scope.vaultId);
  return (note: OneNote) => at !== undefined && inFolder(note, at, scope.path);
}

export function oneList(asked: Asked, { index, files, pages, vaults, found }: Sources): OneList {
  const text = asked.text.trim();
  const howFound = (note: OneNote): Found => {
    if (titleMatches(note.title, text)) return "title";
    const why = note.from === "index" ? note.row.hit?.why : found?.get(note.key);
    return why === "meaning" ? "meaning" : "text";
  };
  const isFound = (note: OneNote): boolean =>
    text === "" || titleMatches(note.title, text) || found?.has(note.key) === true;
  let hidden = 0;
  const mayShow = (note: OneNote): boolean => {
    if (asked.includePrivate || !isPrivate(note)) return true;
    hidden += 1;
    return false;
  };

  const lies = placeOf(asked, vaults);
  const told = index?.notes ?? [];
  let rows = withoutDoubles(told);
  if (lies !== null) {
    rows = rows.filter((one) => !one.row.archived && lies(one) && isFound(one)).filter(mayShow);
  }
  const isWhole = lies !== null || index === null || told.length >= index.total;
  // Of two that are one, one is counted; what the index still holds back it counts itself.
  const count = isWhole ? rows.length : (index?.total ?? 0) - (told.length - rows.length);
  if (asksTheIndex(asked)) {
    return { notes: rows, total: count, private: hidden, indexAlone: true };
  }

  const wanted = (note: DriveNote | PageNote): boolean => {
    if (!isFound(note) || lies?.(note) === false) return false;
    return text !== "" || lies !== null || note.from === "shelf" || standsInRecent(note, vaults);
  };
  // What a vault's index does not name, it leaves out for a reason.
  const outside = files.filter((one) => !inVault(one.file, one.path, vaults));
  const others = withoutDoubles([...pages, ...outside], told)
    .filter(wanted)
    .filter(mayShow);

  const before = order(asked, howFound);
  others.sort(before ?? latest);
  const laid = before === null ? [...rows, ...others] : laidIn(rows, others, before);
  // Below the last row of a window there may still come rows that stand before what would be laid there.
  const last: IndexedNote | undefined = rows[rows.length - 1];
  const end = isWhole ? laid.length : last === undefined ? 0 : laid.indexOf(last) + 1;
  return {
    notes: laid.slice(0, end),
    total: count + others.length,
    private: hidden,
    indexAlone: false,
  };
}
