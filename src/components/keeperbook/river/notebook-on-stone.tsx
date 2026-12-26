/** What the river's stone has of a folder that is a notebook (story 3.4): how it is shown, and the bar beside its name. */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { CoreClient } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import type { NodeAt } from "@/lib/keeperbook/river/page-of-node";
import type { PageEntry, Shelf } from "@/lib/keeperbook/shelf";
import { placeOfEntry } from "../place-of-entry";
import { openAside, openMade, type PagePress } from "./made-page";
import { NotebookBar } from "./notebook-bar";
import { type NotebookHere, useNotebook } from "./use-notebook";

type Shelves = typeof import("./notebook-shelf").NotebookShelf;
const logShelf = logFailure("keeperbook.riverShelf");

export interface StoneNotebook extends NotebookHere {
  /** What draws it as a shelf, once that was wanted and is here. */
  readonly Shelf: Shelves | null;
  /** Opens a page the map may not know yet. */
  readonly openPage: (page: PageEntry) => Promise<void>;
}

export interface NotebookOnStoneProps {
  readonly at: NodeAt;
  /** Told the notebook the stone is once that is known, and `null` when it is none any more. */
  readonly onNotebook: (notebook: StoneNotebook | null) => void;
  /** Something that leads to a page was pressed; it opens a page by its entry in the drive. */
  readonly onPress: () => PagePress;
  readonly onRefuse: (sentence: string | null) => void;
  /** Whether anything may be changed from this map; where not, the notebook is one that nobody may write in. */
  readonly mayChange?: boolean;
  readonly shelf?: Shelf;
  readonly client?: CoreClient;
}

export function NotebookOnStone({
  at,
  onNotebook,
  onPress,
  onRefuse,
  mayChange = true,
  shelf,
  client,
}: NotebookOnStoneProps) {
  const here = useNotebook(at, shelf, client);
  const latest = useRef({ onNotebook, onPress, onRefuse });
  latest.current = { onNotebook, onPress, onRefuse };
  const press = useCallback((): PagePress => {
    const onMap = latest.current.onPress();
    return { gone: onMap.gone, open: (page) => openMade(page, onMap) };
  }, []);
  const openPage = useCallback(
    async (page: PageEntry) => {
      // The map never has a node for the second version of a page that clashed, and opens nothing without one.
      if (page.conflictCopy) openAside(placeOfEntry(page));
      else await press().open(placeOfEntry(page));
    },
    [press],
  );
  const { view, setView } = here ?? {};
  const found = here?.notebook;
  const notebook = useMemo(
    () => found && (mayChange ? found : { ...found, writable: false }),
    [found, mayChange],
  );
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
      onPress={press}
      onRefuse={onRefuse}
      shelf={shelf}
    />
  );
}
