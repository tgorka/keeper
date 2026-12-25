/**
 * What the river asks of Keeperbook, each in a chunk of its own: nobody who only walks the river waits for ink. Hand
 * these to `pressedPart` (`graph-journey/pressed.ts`).
 */
export const loadPagePreview = () => import("./page-preview").then((module) => module.PagePreview);
export const loadNotebookShelf = () =>
  import("./notebook-shelf").then((module) => module.NotebookShelf);
export const loadNotebookBar = () => import("./notebook-bar").then((module) => module.NotebookBar);
export const loadPageFacts = () => import("./page-facts").then((module) => module.PageFacts);
