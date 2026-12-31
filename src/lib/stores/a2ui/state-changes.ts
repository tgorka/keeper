/**
 * What the list of saved states says of each: what changed since the one before it in its group (D-125).
 *
 * Every state is read once, for its marks (`state-marks.ts`), and one after the other from the newest on, so
 * what is seen first is said first. A state that cannot be read makes its own comparison and the next one's
 * unavailable, and is asked for again the next time the list is read.
 */
import type { StateFiles } from "@/lib/stores/a2ui/saved-files";
import { type FileState, isTooLarge, jsonOf, textOf } from "@/lib/stores/a2ui/saved-files";
import { checked, type DeviceState, logSaved } from "@/lib/stores/a2ui/saved-states";
import {
  changeBetween,
  fileKey,
  marksHeld,
  marksOf,
  Pieces,
  type StateChange,
  type StateMarks,
} from "@/lib/stores/a2ui/state-marks";
import { heardState } from "@/lib/stores/a2ui/state-said";

export type Listed = DeviceState | FileState;

/** `first`: none stands before it. `unavailable`: one of the two could not be read. */
export type Since = "first" | "unavailable" | StateChange;

/** What a state is known by, however it is called. */
const contentOf = (row: Listed): string =>
  row.from === "device" ? `kept:${row.id}` : fileKey(row);

/** The newest first; of one minute, the one that was made last. A new name changes no place. */
export function newestFirst(states: readonly FileState[]): readonly FileState[] {
  const when = ({ at }: FileState) => at?.getTime() ?? 0;
  // Ids are ULIDs: the later is the greater, and none is longer.
  const made = (a: FileState, b: FileState) =>
    b.id.length - a.id.length || (a.id < b.id ? 1 : a.id > b.id ? -1 : 0);
  return [...states].sort((a, b) => when(b) - when(a) || made(a, b));
}

const read = (
  row: Listed,
  filesOf: (row: FileState) => StateFiles,
  pieces: Pieces,
): Promise<StateMarks | null> =>
  marksHeld(contentOf(row), async () => {
    if (row.from === "device") {
      return marksOf((await checked({ kept_id: row.id })).saved, pieces);
    }
    if (isTooLarge(row)) return null;
    const text = await textOf(filesOf(row), row.id);
    await pieces.turn();
    const file = jsonOf(text);
    heardState(contentOf(row), file);
    return marksOf(file, pieces);
  });

/** What was compared: a list that comes up again says it at once. */
const compared = new Map<string, StateChange>();
const MOST_COMPARED = 2000;
const pairOf = (row: Listed, before: Listed) => `${contentOf(before)} ${contentOf(row)}`;

/** What is known already of what changed in `row` since `before`. */
export const knownSince = (row: Listed, before: Listed | undefined): Since | null =>
  before === undefined ? "first" : (compared.get(pairOf(row, before)) ?? null);

/**
 * Finds what is not known yet of `group`, the newest first, and tells each. It stops at the next state once
 * `wanted` says no.
 */
export async function findSince(
  group: readonly Listed[],
  filesOf: (row: FileState) => StateFiles,
  tell: (row: Listed, since: Since) => void,
  wanted: () => boolean,
): Promise<void> {
  const pieces = new Pieces();
  let logged = false;
  const marks = (row: Listed) =>
    read(row, filesOf, pieces).catch((error: unknown) => {
      // Once for the list: without a connection it is the same of each.
      if (!logged) logSaved("a2ui.saved_compare", error);
      logged = true;
      return null;
    });
  for (const [at, row] of group.entries()) {
    const before = group[at + 1];
    if (before === undefined || knownSince(row, before) !== null) continue;
    const now = await marks(row);
    if (!wanted()) return;
    const was = await marks(before);
    if (!wanted()) return;
    if (now === null || was === null) {
      tell(row, "unavailable");
      continue;
    }
    const change = await changeBetween(was, now, pieces);
    if (compared.size >= MOST_COMPARED) compared.clear();
    compared.set(pairOf(row, before), change);
    if (!wanted()) return;
    tell(row, change);
  }
}

/** Test-only. */
export const forgetComparedForTest = (): void => compared.clear();

/** It in words, `first` being what the oldest of its group is. */
export function sinceWords(since: Since, first: string): string {
  if (since === "first") return first;
  if (since === "unavailable") return "Comparison unavailable";
  const { values, drawing } = since;
  if (values === 0) return drawing ? "The drawing changed" : "No values changed";
  const many = values === 1 ? "1 value" : `${values} values`;
  return drawing ? `${many} and the drawing changed` : `${many} changed`;
}
