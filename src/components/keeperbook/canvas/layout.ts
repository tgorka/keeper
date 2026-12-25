import type { Box } from "@/lib/keeperbook/ink/geometry";
import { strokeShape } from "@/lib/keeperbook/ink/stroke-shape";
import { BAND_HEIGHT, type PageDoc, type PageElement } from "@/lib/keeperbook/types";

export const tenth = (value: number): number => Math.round(value * 10) / 10 + 0;

const LINE: Record<string, number> = { small: 20, body: 26, large: 36 };

/** Height of a text box nobody has drawn yet: lines of 40 units, half as wide a letter as its size. */
export function guessTextHeight(html: string, size: string, width: number): number {
  const letters = Math.max(1, width / ((LINE[size] ?? 26) * 0.5));
  let lines = 0;
  for (const part of html.split(/<br\s*\/?>/i)) {
    lines += Math.max(1, Math.ceil(part.replace(/<[^>]*>/g, "").length / letters));
  }
  return lines * BAND_HEIGHT;
}

/** Where the bands of a page stand. */
export class PageLayout {
  private readonly rows: ReadonlyMap<string, number>;
  private order: Map<string, number> | null = null;

  constructor(
    readonly doc: PageDoc,
    before?: PageLayout,
  ) {
    this.rows =
      before && before.doc.bands === doc.bands
        ? before.rows
        : new Map(doc.bands.map((band, i) => [band.id, i]));
  }

  get height(): number {
    return this.doc.bands.length * BAND_HEIGHT;
  }

  row(band: string): number | undefined {
    return this.rows.get(band);
  }

  /** Page height of a band's upper edge. An unknown band counts as the first. */
  top(band: string): number {
    return (this.rows.get(band) ?? 0) * BAND_HEIGHT;
  }

  /** The band at a height, the nearest one beyond the page's ends. */
  rowAt(y: number): number {
    return Math.max(0, Math.min(this.doc.bands.length - 1, Math.floor(y / BAND_HEIGHT)));
  }

  /** Place in the drawing order of the file. */
  place(id: string): number {
    if (!this.order) {
      this.order = new Map();
      for (const known of this.doc.elements.keys()) {
        this.order.set(known, this.order.size);
      }
    }
    return this.order.get(id) ?? Number.MAX_SAFE_INTEGER;
  }

  /** What an element covers on the page. `height` is the measured height of a text box. */
  box(element: PageElement, height?: number): Box {
    const y = this.top(element.band) + element.y;
    if (element.type === "stroke") {
      const own = strokeShape(element).box;
      return {
        x0: element.x + own.x0,
        y0: y + own.y0,
        x1: element.x + own.x1,
        y1: y + own.y1,
      };
    }
    const h =
      element.type === "image"
        ? element.h
        : (height ?? guessTextHeight(element.html, element.size, element.w));
    return { x0: element.x, y0: y, x1: element.x + element.w, y1: y + h };
  }
}

/** What the person looks at, by band, so that it can be found again when rows came or went. */
export interface Anchor {
  readonly band: string;
  readonly offset: number;
}

export function anchorAt(layout: PageLayout, y: number): Anchor | null {
  const row = layout.rowAt(y);
  const band = layout.doc.bands[row];
  return band ? { band: band.id, offset: y - row * BAND_HEIGHT } : null;
}

/** Height of an anchor in the page as it is now; a band that is gone stands where its next neighbour does. */
export function findAnchor(anchor: Anchor, before: PageLayout, now: PageLayout): number {
  const own = now.row(anchor.band);
  if (own !== undefined) {
    return own * BAND_HEIGHT + anchor.offset;
  }
  const from = before.row(anchor.band) ?? 0;
  for (let i = from + 1; i < before.doc.bands.length; i += 1) {
    const row = now.row(before.doc.bands[i].id);
    if (row !== undefined) {
      return row * BAND_HEIGHT;
    }
  }
  return now.height;
}

/** A height of the page that keeps to its band while rows come and go. */
export class Place {
  private anchor: Anchor | null;

  constructor(layout: PageLayout, y: number) {
    this.anchor = anchorAt(layout, y);
  }

  y(layout: PageLayout): number {
    return this.anchor ? layout.top(this.anchor.band) + this.anchor.offset : 0;
  }

  /** Answers how far it moved. */
  follow(before: PageLayout, now: PageLayout): number {
    if (!this.anchor || before.doc.bands === now.doc.bands) {
      return 0;
    }
    const was = this.y(before);
    const is = findAnchor(this.anchor, before, now);
    if (now.row(this.anchor.band) === undefined) {
      this.anchor = anchorAt(now, is);
    }
    return is - was;
  }
}
