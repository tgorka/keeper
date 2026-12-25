/**
 * The page of a selected or focused row, on the preview stone (story 3.4): its real top, title, ruling and date. It reads
 * what this device has and asks the network for nothing. The stone around it, Open and Inspect are the river's.
 */
import { useMemo, useState } from "react";
import type { NodeAt } from "@/lib/keeperbook/river/page-of-node";
import { pageRowTitle } from "@/lib/keeperbook/river/page-row";
import type { PageEntry, Shelf } from "@/lib/keeperbook/shelf";
import { TEMPLATES } from "@/lib/keeperbook/templates";
import type { DrawThumbnail } from "@/lib/keeperbook/thumbnail";
import type { PageTemplate } from "@/lib/keeperbook/types";
import { keeperbookShelf } from "../shelf-host";
import { InkPicture, readingFrom } from "./ink-picture";
import "./river-parts.css";
import { type Here, usePageHere } from "./use-page-here";
import { usePaper } from "./use-paper";

export const NOT_HERE = "Not on this device yet";
export const NOT_READ = "Couldn’t read this page";

export interface PagePreviewProps {
  /** The row's node, by its id in its own drive (`Atlas.placesOf`). */
  readonly at: NodeAt;
  /** The node's title, as the graph has it. */
  readonly title: string;
  /** The row's date as the river writes it. */
  readonly date?: string | null;
  readonly shelf?: Shelf;
  readonly draw?: DrawThumbnail;
}

export function PagePreview({
  at,
  title,
  date,
  shelf = keeperbookShelf(),
  draw,
}: PagePreviewProps) {
  const here = usePageHere(shelf, at);
  const [ruling, setRuling] = useState<PageTemplate | null>(null);
  const name = pageRowTitle(title) ?? title;
  const words = ["Page", ruling === null ? null : TEMPLATES[ruling].name, date];
  return (
    <>
      <Picture here={here} at={at} name={name} shelf={shelf} draw={draw} onRuling={setRuling} />
      <h3 title={name}>{name}</h3>
      <p className="writing-kind">{words.filter((one) => one != null).join(" · ")}</p>
    </>
  );
}

function Picture({
  here,
  at: { server, domain },
  name,
  shelf,
  draw,
  onRuling,
}: {
  readonly here: Here;
  readonly at: NodeAt;
  readonly name: string;
  readonly shelf: Shelf;
  readonly draw: DrawThumbnail | undefined;
  readonly onRuling: (template: PageTemplate) => void;
}) {
  const paper = usePaper();
  const page = here.kind === "here" ? here.page : null;
  const entry = useMemo(
    (): PageEntry | null =>
      page && {
        server,
        domain,
        drive: "",
        id: page.entryId,
        title: name,
        notebook: null,
        path: "",
        changedMs: 0,
        revision: page.revision,
        state: "saved",
        conflictCopy: false,
      },
    [page, server, domain, name],
  );
  // The text that was read is the one that is drawn, whatever becomes of the page meanwhile.
  const source = useMemo(
    () =>
      readingFrom(shelf, {
        pageText: async () => page?.text ?? null,
        pageImage: async (_, src) => page?.picture(src) ?? null,
      }),
    [shelf, page],
  );
  if (entry !== null) {
    return (
      <span className="kb-preview">
        <InkPicture
          shelf={source}
          page={entry}
          paper={paper}
          draw={draw}
          onRuling={onRuling}
          missing={null}
        />
      </span>
    );
  }
  return (
    <span className="kb-preview">
      <span className="kb-ink" data-empty="" role="status">
        {here.kind === "missing" ? NOT_HERE : here.kind === "failed" ? NOT_READ : null}
      </span>
    </span>
  );
}
