/** What the shelf shows, read from its data and read again when that changes. No looks here. */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { coreClient } from "@/lib/core";
import { createShelf } from "@/lib/keeperbook/session";
import {
  type Notebook,
  type PageEntry,
  type Shelf,
  ShelfFailure,
  type ShelfPlace,
} from "@/lib/keeperbook/shelf";

let shelf: Shelf | null = null;

/** The window's one shelf. */
export function keeperbookShelf(): Shelf {
  shelf ??= createShelf(coreClient());
  return shelf;
}

export interface ShelfList {
  /** `null` until the drives answered. */
  readonly drives: readonly ShelfPlace[] | null;
  readonly place: ShelfPlace | null;
  choosePlace(place: ShelfPlace): void;
  readonly notebooks: readonly Notebook[];
  readonly notebook: Notebook | null;
  /** `null` for Recent: the pages of every notebook of the drive. */
  chooseNotebook(notebook: Notebook | null): void;
  readonly pages: readonly PageEntry[];
  /** Why the last reading or act did not work, for the person. */
  readonly problem: string | null;
  /** Does `what` and tells a refusal; `null` then. */
  act<T>(what: () => Promise<T>): Promise<T | null>;
}

const sentence = (error: unknown): string =>
  error instanceof ShelfFailure ? error.message : "keeper could not read the notebooks.";

export function useShelf(data: Shelf): ShelfList {
  const [drives, setDrives] = useState<readonly ShelfPlace[] | null>(null);
  const [chosen, setChosen] = useState<ShelfPlace | null>(null);
  const [book, setBook] = useState<string | null>(null);
  const [notebooks, setNotebooks] = useState<readonly Notebook[]>([]);
  const [pages, setPages] = useState<readonly PageEntry[]>([]);
  const [problem, setProblem] = useState<string | null>(null);
  const [round, setRound] = useState(0);
  const latest = useRef(0);
  const place = chosen ?? drives?.[0] ?? null;
  const notebook = useMemo(
    () => notebooks.find((one) => one.path === book) ?? null,
    [notebooks, book],
  );

  useEffect(() => data.subscribe(() => setRound((n) => n + 1)), [data]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `round` reads the drives again.
  useEffect(() => {
    let live = true;
    void data.drives().then((found) => {
      if (live) setDrives(found);
    });
    return () => {
      live = false;
    };
  }, [data, round]);

  const { server, domain, drive } = place ?? {};
  // biome-ignore lint/correctness/useExhaustiveDependencies: the place by its parts, and `round` reads again.
  useEffect(() => {
    if (place === null) return;
    latest.current += 1;
    const mine = latest.current;
    const read = async () => {
      const books = await data.notebooks(place);
      const found = await data.pages(place, books.find((one) => one.path === book) ?? null);
      if (latest.current !== mine) return;
      setNotebooks(books);
      setPages(found);
      setProblem(null);
    };
    read().catch((error: unknown) => {
      if (latest.current === mine) setProblem(sentence(error));
    });
  }, [data, server, domain, drive, book, round]);

  const act = useCallback(async <T>(what: () => Promise<T>): Promise<T | null> => {
    try {
      const done = await what();
      setProblem(null);
      return done;
    } catch (error: unknown) {
      setProblem(sentence(error));
      return null;
    }
  }, []);

  return {
    drives,
    place,
    choosePlace: (next) => {
      setBook(null);
      setChosen(next);
    },
    notebooks,
    notebook,
    chooseNotebook: (next) => setBook(next?.path ?? null),
    pages,
    problem,
    act,
  };
}
