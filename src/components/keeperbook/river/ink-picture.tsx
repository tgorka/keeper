import { type ReactNode, useEffect, useRef } from "react";
import type { PaperTheme } from "@/lib/keeperbook/page-style";
import type { PageEntry, Shelf } from "@/lib/keeperbook/shelf";
import { type DrawThumbnail, drawThumbnail } from "@/lib/keeperbook/thumbnail";
import type { PageTemplate } from "@/lib/keeperbook/types";
import { useThumbnail } from "../shelf/use-thumbnail";

export interface InkPictureProps {
  readonly shelf: Shelf;
  readonly page: PageEntry;
  readonly paper: PaperTheme;
  readonly draw?: DrawThumbnail;
  /** Said once the page was read for its picture. */
  readonly onRuling: (template: PageTemplate) => void;
  /** Shown while this device has no copy of the page. */
  readonly missing: ReactNode;
}

/** `shelf`, but its pages are read as `reads` says. Whatever kind of object the shelf is, the rest of it stays. */
export const readingFrom = (
  shelf: Shelf,
  reads: Pick<Shelf, "pageText"> & Partial<Pick<Shelf, "pageImage">>,
): Shelf => Object.assign(Object.create(shelf) as Shelf, reads);

/** The real top of a page, three wide and two high. */
export function InkPicture({
  shelf,
  page,
  paper,
  draw = drawThumbnail,
  onRuling,
  missing,
}: InkPictureProps) {
  const frame = useRef<HTMLSpanElement>(null);
  const shown = useThumbnail(frame, shelf, page, paper, draw);
  const template = shown.thumbnail?.template;
  useEffect(() => {
    if (template !== undefined) onRuling(template);
  }, [template, onRuling]);
  return (
    <span ref={frame} className="kb-ink" data-empty={shown.url === null ? "" : undefined}>
      {shown.url !== null && <img src={shown.url} alt="" draggable={false} />}
      {shown.missing && shown.url === null && missing}
    </span>
  );
}
