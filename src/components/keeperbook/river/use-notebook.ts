import { useCallback, useEffect, useState } from "react";
import { type CoreClient, coreClient } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import {
  type NotebookView,
  notebookView,
  rememberView,
} from "@/lib/keeperbook/river/notebook-view";
import { type NodeAt, notebookOf } from "@/lib/keeperbook/river/page-of-node";
import type { Notebook, Shelf } from "@/lib/keeperbook/shelf";
import { keeperbookShelf } from "../shelf-host";

export interface NotebookHere {
  readonly notebook: Notebook;
  readonly view: NotebookView;
  readonly setView: (view: NotebookView) => void;
}

/** The notebook the stone `at` is, and how it was left; `null` for any other folder and until that is known. */
export function useNotebook(
  at: NodeAt | null,
  shelf: Shelf = keeperbookShelf(),
  client: CoreClient = coreClient(),
): NotebookHere | null {
  const { server, domain, node } = at ?? {};
  const [found, setFound] = useState<{ notebook: Notebook; view: NotebookView } | null>(null);
  useEffect(() => {
    setFound(null);
    if (server === undefined || domain === undefined || node === undefined) return;
    let gone = false;
    notebookOf(client, shelf, { server, domain, node })
      .then((notebook) => {
        if (gone || notebook === null) return;
        setFound({ notebook, view: notebookView(notebook) });
        // As a list it shows what has a node: with this reading the pages that have none yet get theirs
        // (`session/on-the-map.ts`), and `graph.watch` tells the river.
        return shelf.pages(notebook, notebook).then(() => {});
      })
      // The folder stays a list, as every folder is.
      .catch(logFailure("keeperbook.riverNotebook"));
    return () => {
      gone = true;
    };
  }, [client, shelf, server, domain, node]);
  const notebook = found?.notebook;
  const setView = useCallback(
    (view: NotebookView) => {
      if (notebook === undefined) return;
      rememberView(notebook, view);
      setFound({ notebook, view });
    },
    [notebook],
  );
  return found && { ...found, setView };
}
