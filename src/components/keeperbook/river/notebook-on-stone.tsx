/** What the river's stone has of a folder that is a notebook (story 3.4): how it is shown, and the bar beside its name. */
import { useCallback, useEffect, useMemo, useRef } from "react";
import type { CoreClient } from "@/lib/core";
import type { NodeAt } from "@/lib/keeperbook/river/page-of-node";
import type { Shelf } from "@/lib/keeperbook/shelf";
import type { PagePlace } from "@/lib/stores/keeperbook";
import { openMade } from "./made-page";
import { NotebookBar } from "./notebook-bar";
import { type NotebookHere, useNotebook } from "./use-notebook";

export interface StoneNotebook extends NotebookHere {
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
  const latest = useRef({ onNotebook, onOpenPage });
  latest.current = { onNotebook, onOpenPage };
  const openPage = useCallback(
    (page: PagePlace) => openMade(page, (named) => latest.current.onOpenPage(named)),
    [],
  );
  const { notebook, view, setView } = here ?? {};
  const told = useMemo(
    () =>
      notebook === undefined || view === undefined || setView === undefined
        ? null
        : { notebook, view, setView, openPage },
    [notebook, view, setView, openPage],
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
