import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { logFailure } from "@/lib/failure";
import { driveUsedLast, placeKey, rememberDrive } from "@/lib/keeperbook/last-drive";
import {
  onPrincipal,
  onPrincipalMirrorStatus,
  type PrincipalMirrorStatus,
  principalNow,
} from "@/lib/keeperbook/session/principal";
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

/** What the shelf looked like when it was left, so that it is there at once on return for the same principal. */
interface Remembered {
  principal: string | null;
  drives: readonly ShelfPlace[] | null;
  place: ShelfPlace | null;
  notebookId: string | null;
  contents: Contents | null;
  legacy: readonly LegacyWork[];
  scrollTop: number;
}

const remembered = new WeakMap<Shelf, Remembered>();

function emptyMemory(principal: string | null): Remembered {
  return {
    principal,
    drives: null,
    place: null,
    notebookId: null,
    contents: null,
    legacy: [],
    scrollTop: 0,
  };
}

function memoryOf(shelf: Shelf, principal: string | null): Remembered {
  let memory = remembered.get(shelf);
  if (memory === undefined || memory.principal !== principal) {
    memory = emptyMemory(principal);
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
  /** Live Rust identity mirror state (`"ready"` for shelves without live mirrors). */
  readonly mirrorStatus: PrincipalMirrorStatus;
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

interface ShownState {
  readonly principal: string | null;
  readonly drives: readonly ShelfPlace[] | null;
  readonly place: ShelfPlace | null;
  readonly contents: Contents | null;
  readonly legacy: readonly LegacyWork[];
  readonly notebookId: string | null;
  readonly problem: ShelfProblem | null;
}

export function useShelf(shelf: Shelf): ShelfView {
  const principal = useSyncExternalStore(onPrincipal, principalNow);
  const mirrorStatus = useSyncExternalStore(
    onPrincipalMirrorStatus,
    () => shelf.mirrorStatus?.() ?? "ready",
  );
  const memory = memoryOf(shelf, principal);
  const [shown, setShown] = useState<ShownState>(() => ({
    principal,
    drives: memory.drives,
    place: memory.place,
    contents: memory.contents,
    legacy: memory.legacy,
    notebookId: memory.notebookId,
    problem: null,
  }));
  const [epoch, setEpoch] = useState(0);
  /** The reading that counts; an older one that answers late changes nothing. */
  const reading = useRef(0);

  // Never render cached drives, pages, or legacy titles from another principal — even on the
  // synchronous first render after an account switch or remount.
  const matched = shown.principal === principal;
  const drives = matched ? shown.drives : null;
  const place = matched ? shown.place : null;
  const contents = matched ? shown.contents : null;
  const legacy = matched ? shown.legacy : [];
  const notebookId = matched ? shown.notebookId : null;
  const problem = matched ? shown.problem : null;

  const show = useCallback(
    (next: Contents | null) => {
      memory.contents = next;
      setShown((prev) => ({ ...prev, principal, contents: next }));
    },
    [memory, principal],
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
        if (notesOnTheWay.current !== key || principalNow() !== principal) {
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
    [shelf, memory, principal, show],
  );

  const read = useCallback(
    async (wanted: ShelfPlace | null) => {
      reading.current += 1;
      const own = reading.current;
      const readPrincipal = principal;
      if ((shelf.mirrorStatus?.() ?? "ready") !== "ready") {
        return;
      }
      try {
        const [all, legacyFound] = await Promise.all([
          shelf.drives(),
          shelf.legacyWork ? shelf.legacyWork() : Promise.resolve<readonly LegacyWork[]>([]),
        ]);
        const key = wanted === null ? driveUsedLast() : placeKey(wanted);
        const next = all.find((one) => placeKey(one) === key) ?? all[0] ?? null;
        if (own !== reading.current || principalNow() !== readPrincipal) {
          return;
        }
        // A new page can be made from here on, whatever becomes of the lists.
        let clearedContents = false;
        if (memory.place !== null && (next === null || placeKey(next) !== placeKey(memory.place))) {
          // Nothing of one drive is ever shown under the name of another.
          foundNotes.current = [];
          memory.contents = null;
          clearedContents = true;
        }
        Object.assign(memory, { drives: all, place: next, legacy: legacyFound });
        setShown((prev) => ({
          ...prev,
          principal: readPrincipal,
          drives: all,
          place: next,
          legacy: legacyFound,
          contents:
            prev.principal !== readPrincipal || clearedContents ? memory.contents : prev.contents,
          notebookId: prev.principal !== readPrincipal ? memory.notebookId : prev.notebookId,
          problem: null,
        }));
        if (next !== null) {
          void readNotes(next);
          const [notebooks, pages] = await Promise.all([
            shelf.notebooks(next),
            shelf.pages(next, null),
          ]);
          if (own !== reading.current || principalNow() !== readPrincipal) {
            return;
          }
          show({
            notebooks: keepSame(memory.contents?.notebooks, notebooks),
            pages: keepSame(memory.contents?.pages, latestFirst(pages)),
            notes: memory.contents?.notes ?? foundNotes.current,
          });
        }
        setShown((prev) => (prev.principal === readPrincipal ? { ...prev, problem: null } : prev));
        setEpoch((count) => count + 1);
      } catch (error) {
        if (own !== reading.current || principalNow() !== readPrincipal) {
          return;
        }
        const offline = error instanceof ShelfFailure && error.reason === "offline";
        if (!offline) {
          logFailure("keeperbook.shelf")(error);
        }
        setShown((prev) => ({
          ...prev,
          principal: readPrincipal,
          problem: offline ? "offline" : "failed",
        }));
      }
    },
    [shelf, memory, principal, show, readNotes],
  );

  const refresh = useCallback(() => read(memory.place), [read, memory]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `principal` and `mirrorStatus` clear any in-flight notes walk and refresh once identity mirrors settle.
  useEffect(() => {
    foundNotes.current = [];
    notesOnTheWay.current = null;
    if (mirrorStatus === "ready") {
      void refresh();
    }
    const stop = shelf.subscribe(() => void refresh());
    return () => {
      reading.current += 1;
      notesOnTheWay.current = null;
      stop();
    };
  }, [shelf, refresh, principal, mirrorStatus]);

  const chooseNotebook = useCallback(
    (id: string | null) => {
      memory.notebookId = id;
      memory.scrollTop = 0;
      setShown((prev) => ({ ...prev, principal, notebookId: id }));
    },
    [memory, principal],
  );

  const choosePlace = useCallback(
    (next: ShelfPlace) => {
      rememberDrive(next);
      memory.place = next;
      memory.contents = null;
      memory.notebookId = null;
      memory.scrollTop = 0;
      foundNotes.current = [];
      setShown((prev) => ({
        ...prev,
        principal,
        place: next,
        contents: null,
        notebookId: null,
      }));
      void read(next);
    },
    [memory, principal, read],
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
    mirrorStatus,
    notebook,
    epoch,
    memory,
    choosePlace,
    chooseNotebook,
    refresh,
  };
}
