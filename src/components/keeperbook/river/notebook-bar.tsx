/** Beside a notebook's name on its stone (story 3.4): the switch between list and shelf, and New page. */
import { LayoutGrid, List, Plus } from "lucide-react";
import { useRef, useState } from "react";
import type { NotebookView } from "@/lib/keeperbook/river/notebook-view";
import type { Notebook, Shelf } from "@/lib/keeperbook/shelf";
import type { PagePlace } from "@/lib/stores/keeperbook";
import { placeOfEntry } from "../place-of-entry";
import { refusal } from "../shelf/words";
import { windowShelf } from "./window-shelf";
import "./river-parts.css";

export interface NotebookBarProps {
  readonly notebook: Notebook;
  readonly view: NotebookView;
  readonly onView: (view: NotebookView) => void;
  /**
   * Opens a page that was made this moment, before the map knows it. Its node comes by itself, and `graph.watch` tells the
   * river of it.
   */
  readonly onOpenPage: (page: PagePlace) => void | Promise<void>;
  /** Why no page was made, in a sentence; `null` when the next one is tried. */
  readonly onRefuse: (sentence: string | null) => void;
  readonly shelf?: Shelf;
}

export function NotebookBar({
  notebook,
  view,
  onView,
  onOpenPage,
  onRefuse,
  shelf = windowShelf(),
}: NotebookBarProps) {
  const making = useRef(false);
  const [busy, setBusy] = useState(false);
  const newPage = async () => {
    // A second press while the first is on its way makes no second page.
    if (making.current) return;
    making.current = true;
    setBusy(true);
    onRefuse(null);
    try {
      const page = await shelf.createPage(notebook, notebook.writable ? notebook : null);
      await onOpenPage(placeOfEntry(page));
    } catch (error: unknown) {
      onRefuse(refusal("keeperbook.riverNewPage", "Couldn’t make a new page.", error));
    } finally {
      making.current = false;
      setBusy(false);
    }
  };
  const other = view === "list" ? "shelf" : "list";
  const Icon = other === "shelf" ? LayoutGrid : List;
  return (
    <div className="kb-bar">
      <button
        type="button"
        title={other === "shelf" ? "Show the pages as a shelf" : "Show everything as a list"}
        onClick={() => onView(other)}
      >
        <Icon aria-hidden />
        {other === "shelf" ? "Shelf" : "List"}
      </button>
      <button type="button" data-first="" aria-busy={busy} onClick={() => void newPage()}>
        <Plus aria-hidden />
        New page
      </button>
    </div>
  );
}
