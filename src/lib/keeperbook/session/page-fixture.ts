/** Test-only: pages as text, line by line, written as the model writes them (`docs/keeperbook.md`). */
import { newPageText, writeElement } from "../format";
import type { ImageElement, StrokeElement, TextElement, TextSplice } from "../types";

/** An id as a page has them, of a short name a test can read. */
export const pid = (name: string): string => name.toLowerCase().padEnd(10, "0").slice(0, 10);

export const strokeElement = (name: string, at = "b1", rev = 1): StrokeElement => ({
  type: "stroke",
  id: pid(name),
  rev,
  band: pid(at),
  kind: "pen",
  ink: "blue",
  width: 2.4,
  x: 10,
  y: 2,
  points: [0, 0, 12, 8, 21, 5],
  pressure: null,
});

const line = (element: StrokeElement | TextElement | ImageElement) =>
  writeElement(element).trimEnd();

export const stroke = (name: string, rev = 1): string => line(strokeElement(name, "b1", rev));

export const words = (name: string, html: string, rev = 1): string =>
  line({
    type: "text",
    id: pid(name),
    rev,
    band: "",
    x: 80,
    y: 10,
    w: 420,
    ink: "ink",
    size: "body",
    html,
  });

export const band = (name: string, ...lines: string[]): string =>
  [`<section id="${pid(name)}">`, ...lines, "</section>"].join("\n");

const [HEAD, FOOT] = newPageText({ title: "Page", template: "ruled", bands: 1 }).split(
  /<section[^>]*>\n<\/section>\n/,
);

export const page = (bands: readonly string[], title = "Page"): string =>
  `${HEAD.replace("<title>Page", `<title>${title}`)}${bands.join("\n")}\n${FOOT}`;

/** `text` after `splices`, whose offsets are of the text before. */
export function applySplices(text: string, splices: readonly TextSplice[]): string {
  let next = text;
  for (const { from, to, insert } of [...splices].reverse()) {
    next = next.slice(0, from) + insert + next.slice(to);
  }
  return next;
}
