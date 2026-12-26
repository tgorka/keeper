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
import { windowShelf } from "./window-shelf";

export interface NotebookHere {
  readonly notebook: Notebook;
  readonly view: NotebookView;
  readonly setView: (view: NotebookView) => void;
}

const same = (a: Notebook, b: Notebook) =>
  a.name === b.name && a.path === b.path && a.writable === b.writable;

/** The notebook the stone `at` is, and how it was left; `null` for any other folder and until that is known. */
export function useNotebook(
  at: NodeAt | null,
  shelf: Shelf = windowShelf(),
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
  useEffect(() => {
    if (notebook === undefined) return;
    let gone = false;
    // Its name, its place, and whether one may write in it can all change while it is shown.
    const stop = shelf.subscribe(() => {
      shelf.notebooks(notebook).then((all) => {
        const now = all.find(({ id }) => id === notebook.id);
        if (gone || now === undefined || same(now, notebook)) return;
        setFound((before) => before && { ...before, notebook: now });
      }, logFailure("keeperbook.riverNotebook"));
    });
    return () => {
      gone = true;
      stop();
    };
  }, [shelf, notebook]);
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
