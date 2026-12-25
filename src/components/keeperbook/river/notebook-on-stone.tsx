/** What the river's stone has of a folder that is a notebook (story 3.4): how it is shown, and the bar beside its name. */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { CoreClient } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import type { NodeAt } from "@/lib/keeperbook/river/page-of-node";
import type { Shelf } from "@/lib/keeperbook/shelf";
import type { PagePlace } from "@/lib/stores/keeperbook";
import { openMade } from "./made-page";
import { NotebookBar } from "./notebook-bar";
import { type NotebookHere, useNotebook } from "./use-notebook";

type Shelves = typeof import("./notebook-shelf").NotebookShelf;
const logShelf = logFailure("keeperbook.riverShelf");

export interface StoneNotebook extends NotebookHere {
  /** What draws it as a shelf, once that was wanted and is here. */
  readonly Shelf: Shelves | null;
  /** Opens a page the map may not know yet. */
  readonly openPage: (page: PagePlace) => Promise<void>;
}

export interface NotebookOnStoneProps {
  readonly at: NodeAt;
  /** Told the notebook the stone is once that is known, and `null` when it is none any more. */
  readonly onNotebook: (notebook: StoneNotebook | null) => void;
  /** Opens a page by its entry in the drive. */
  readonly onOpenPage: (page: PagePlace) => void | Promise<void>;
  readonly onRefuse: (sentence: string | null) => void;
  readonly shelf?: Shelf;
  readonly client?: CoreClient;
}

export function NotebookOnStone({
  at,
  onNotebook,
  onOpenPage,
  onRefuse,
  shelf,
  client,
}: NotebookOnStoneProps) {
  const here = useNotebook(at, shelf, client);
  const latest = useRef({ onNotebook, onOpenPage, onRefuse });
  latest.current = { onNotebook, onOpenPage, onRefuse };
  const openPage = useCallback(
    (page: PagePlace) => openMade(page, (named) => latest.current.onOpenPage(named)),
    [],
  );
  const { notebook, view, setView } = here ?? {};
  const [Shelf, setShelf] = useState<Shelves | null>(null);
  const wanted = view === "shelf" && Shelf === null;
  useEffect(() => {
    if (!wanted) return;
    let gone = false;
    import("./notebook-shelf").then(
      ({ NotebookShelf }) => {
        if (!gone) setShelf(() => NotebookShelf);
      },
      (error: unknown) => {
        logShelf(error);
        // The list stands meanwhile, and the next press asks again.
        if (!gone) latest.current.onRefuse("keeper could not open the shelf. Try again.");
      },
    );
    return () => {
      gone = true;
    };
  }, [wanted]);
  const told = useMemo(
    () =>
      notebook === undefined || view === undefined || setView === undefined
        ? null
        : { notebook, view, setView, openPage, Shelf },
    [notebook, view, setView, openPage, Shelf],
  );
  useEffect(() => {
    latest.current.onNotebook(told);
  }, [told]);
  useEffect(() => () => latest.current.onNotebook(null), []);
  if (told === null) return null;
  return (
    <NotebookBar
      notebook={told.notebook}
      view={told.view}
      onView={told.setView}
      onOpenPage={openPage}
      onRefuse={onRefuse}
      shelf={shelf}
    />
  );
}
