import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { logFailure } from "@/lib/failure";
import { driveUsedLast, placeKey, rememberDrive } from "@/lib/keeperbook/last-drive";
import {
  type LegacyWork,
  type Notebook,
  type OrdinaryNote,
  type PageEntry,
  type Shelf,
  ShelfFailure,
  type ShelfPlace,
} from "@/lib/keeperbook/shelf";
import { latestFirst } from "@/lib/notes/one/latest";

/** What was read of one drive. */
interface Contents {
  readonly notebooks: readonly Notebook[];
  /** All pages of the drive, latest first. */
  readonly pages: readonly PageEntry[];
  readonly notes: readonly OrdinaryNote[];
}

/** What the shelf looked like when it was left, so that it is there at once on return. */
interface Remembered {
  drives: readonly ShelfPlace[] | null;
  place: ShelfPlace | null;
  notebookId: string | null;
  contents: Contents | null;
  legacy: readonly LegacyWork[];
  scrollTop: number;
}

const remembered = new WeakMap<Shelf, Remembered>();

function memoryOf(shelf: Shelf): Remembered {
  let memory = remembered.get(shelf);
  if (memory === undefined) {
    memory = {
      drives: null,
      place: null,
      notebookId: null,
      contents: null,
      legacy: [],
      scrollTop: 0,
    };
    remembered.set(shelf, memory);
  }
  return memory;
}

/** `next`, but every entry that did not change stays the object it was, and is not drawn again. */
function keepSame<T extends { readonly id: string }>(
  before: readonly T[] | undefined,
  next: readonly T[],
): readonly T[] {
  const known = new Map(before?.map((one) => [one.id, one]));
  return next.map((one) => {
    const old = known.get(one.id);
    return old !== undefined && JSON.stringify(old) === JSON.stringify(one) ? old : one;
  });
}

export type ShelfProblem = "offline" | "failed";

export interface ShelfView {
  /** `null` until they were read once. */
  readonly drives: readonly ShelfPlace[] | null;
  readonly place: ShelfPlace | null;
  readonly contents: Contents | null;
  /** Preserved pre-upgrade unsent pages/pictures awaiting an explicit keep/discard decision. */
  readonly legacy: readonly LegacyWork[];
  /** Why the last reading failed. What was read before stays. */
  readonly problem: ShelfProblem | null;
  /** `null` is Recent. */
  readonly notebook: Notebook | null;
  /** Counts the readings: something may have reached this device since the last. */
  readonly epoch: number;
  readonly memory: Remembered;
  choosePlace(place: ShelfPlace): void;
  chooseNotebook(id: string | null): void;
  /** Reads again; done when the lists are the new ones or could not be read. */
  refresh(): Promise<void>;
}

export function useShelf(shelf: Shelf): ShelfView {
  const memory = memoryOf(shelf);
  const [drives, setDrives] = useState(memory.drives);
  const [place, setPlace] = useState(memory.place);
  const [contents, setContents] = useState(memory.contents);
  const [legacy, setLegacy] = useState<readonly LegacyWork[]>(memory.legacy);
  const [notebookId, setNotebookId] = useState(memory.notebookId);
  const [problem, setProblem] = useState<ShelfProblem | null>(null);
  const [epoch, setEpoch] = useState(0);
  /** The reading that counts; an older one that answers late changes nothing. */
  const reading = useRef(0);

  const show = useCallback(
    (next: Contents | null) => {
      memory.contents = next;
      setContents(next);
    },
    [memory],
  );

  /** Notes that were found before the pages they stand below. */
  const foundNotes = useRef<readonly OrdinaryNote[]>([]);
  const notesOnTheWay = useRef<string | null>(null);
  // Apart from the pages: where the device has no map of the drive, its folders are walked one by one, and
  // nobody waits for that to write. A walk that is under way is not begun again.
  const readNotes = useCallback(
    async (from: ShelfPlace) => {
      const key = placeKey(from);
      if (notesOnTheWay.current === key) {
        return;
      }
      notesOnTheWay.current = key;
      try {
        const notes = latestFirst(await shelf.notes(from));
        if (notesOnTheWay.current !== key) {
          return;
        }
        foundNotes.current = notes;
        if (memory.contents !== null) {
          show({ ...memory.contents, notes: keepSame(memory.contents.notes, notes) });
        }
      } catch (error) {
        logFailure("keeperbook.shelfNotes")(error);
      } finally {
        if (notesOnTheWay.current === key) {
          notesOnTheWay.current = null;
        }
      }
    },
    [shelf, memory, show],
  );

  const read = useCallback(
    async (wanted: ShelfPlace | null) => {
      reading.current += 1;
      const own = reading.current;
      try {
        const [all, legacyFound] = await Promise.all([
          shelf.drives(),
          shelf.legacyWork ? shelf.legacyWork() : Promise.resolve<readonly LegacyWork[]>([]),
        ]);
        const key = wanted === null ? driveUsedLast() : placeKey(wanted);
        const next = all.find((one) => placeKey(one) === key) ?? all[0] ?? null;
        if (own !== reading.current) {
          return;
        }
        memory.legacy = legacyFound;
        setLegacy(legacyFound);
        // A new page can be made from here on, whatever becomes of the lists.
        if (memory.place !== null && (next === null || placeKey(next) !== placeKey(memory.place))) {
          // Nothing of one drive is ever shown under the name of another.
          foundNotes.current = [];
          show(null);
        }
        Object.assign(memory, { drives: all, place: next });
        setDrives(all);
        setPlace(next);
        if (next !== null) {
          void readNotes(next);
          const [notebooks, pages] = await Promise.all([
            shelf.notebooks(next),
            shelf.pages(next, null),
          ]);
          if (own !== reading.current) {
            return;
          }
          show({
            notebooks: keepSame(memory.contents?.notebooks, notebooks),
            pages: keepSame(memory.contents?.pages, latestFirst(pages)),
            notes: memory.contents?.notes ?? foundNotes.current,
          });
        }
        setProblem(null);
        setEpoch((count) => count + 1);
      } catch (error) {
        if (own !== reading.current) {
          return;
        }
        const offline = error instanceof ShelfFailure && error.reason === "offline";
        if (!offline) {
          logFailure("keeperbook.shelf")(error);
        }
        setProblem(offline ? "offline" : "failed");
      }
    },
    [shelf, memory, show, readNotes],
  );

  const refresh = useCallback(() => read(memory.place), [read, memory]);

  useEffect(() => {
    void refresh();
    const stop = shelf.subscribe(() => void refresh());
    return () => {
      reading.current += 1;
      notesOnTheWay.current = null;
      stop();
    };
  }, [shelf, refresh]);

  const chooseNotebook = useCallback(
    (id: string | null) => {
      memory.notebookId = id;
      memory.scrollTop = 0;
      setNotebookId(id);
    },
    [memory],
  );

  const choosePlace = useCallback(
    (next: ShelfPlace) => {
      rememberDrive(next);
      memory.place = next;
      setPlace(next);
      foundNotes.current = [];
      show(null);
      chooseNotebook(null);
      void read(next);
    },
    [memory, read, show, chooseNotebook],
  );

  const notebook = useMemo(
    () => contents?.notebooks.find((one) => one.id === notebookId) ?? null,
    [contents, notebookId],
  );

  return {
    drives,
    place,
    contents,
    legacy,
    problem,
    notebook,
    epoch,
    memory,
    choosePlace,
    chooseNotebook,
    refresh,
  };
}
