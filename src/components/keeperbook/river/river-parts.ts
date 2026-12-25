/**
 * What the river asks of Keeperbook, each in a chunk of its own: nobody who only walks the river waits for ink. keeper's shell
 * hands these to the map (`JourneyShell.keeperbook`), which loads each when it is wanted (`graph-journey/page-parts.ts`).
 */
export const loadPagePreview = () => import("./page-preview").then((module) => module.PagePreview);
export const loadNotebookShelf = () =>
  import("./notebook-shelf").then((module) => module.NotebookShelf);
export const loadNotebook = () =>
  import("./notebook-on-stone").then((module) => module.NotebookOnStone);
export const loadPageFacts = () => import("./page-facts").then((module) => module.PageFacts);

export type { StoneNotebook } from "./notebook-on-stone";
