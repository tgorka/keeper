/** Test-only: pages as text, line by line as `docs/keeperbook.md` has them. */
import type { TextSplice } from "../types";

export const stroke = (id: string, rev = 1): string =>
  `<svg class="s pen ink" id="${id}" data-r="${rev}" data-p="555" style="left:10px;top:2px"><path style="stroke-width:24" d="m0 0 12 8 9 -3"/></svg>`;

export const words = (id: string, html: string, rev = 1): string =>
  `<div class="t body ink" id="${id}" data-r="${rev}" style="left:80px;top:10px;width:420px">${html}</div>`;

export const picture = (id: string, src: string): string =>
  `<img class="i" id="${id}" data-r="1" style="left:0px;top:0px;width:10px;height:10px" src="${src}" alt="">`;

export const band = (id: string, ...lines: string[]): string =>
  [`<section id="${id}">`, ...lines, "</section>"].join("\n");

export const page = (bands: readonly string[], title = "Page"): string =>
  [
    "<!doctype html>",
    '<html lang="en" data-keeper-page="1">',
    "<head>",
    '<meta charset="utf-8">',
    '<meta name="viewport" content="width=device-width,initial-scale=1">',
    `<title>${title}</title>`,
    "<style>/* keeper page style 1 */</style>",
    "</head>",
    "<body>",
    '<main class="page ruled" data-template="ruled" style="width:1200px">',
    ...bands,
    "</main>",
    "</body>",
    "</html>",
    "",
  ].join("\n");

/** `text` after `splices`, whose offsets are of the text before. */
export function applySplices(text: string, splices: readonly TextSplice[]): string {
  let next = text;
  for (const { from, to, insert } of [...splices].reverse()) {
    next = next.slice(0, from) + insert + next.slice(to);
  }
  return next;
}
