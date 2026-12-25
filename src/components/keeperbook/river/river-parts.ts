/**
 * What the river asks of Keeperbook, each in a chunk of its own: nobody who only walks the river waits for ink. keeper's shell
 * hands these to the map (`JourneyShell.keeperbook`), which loads each when it is wanted (`graph-journey/page-parts.ts`).
 */
import { bringShelf } from "./window-shelf";

/** `part`, once the shelf it reads from is here too. */
const withShelf = async <Part>(part: Promise<Part>): Promise<Part> => {
  const [loaded] = await Promise.all([part, bringShelf()]);
  return loaded;
};

export const loadPagePreview = () =>
  withShelf(import("./page-preview")).then((module) => module.PagePreview);
export const loadNotebookShelf = () =>
  withShelf(import("./notebook-shelf")).then((module) => module.NotebookShelf);
export const loadNotebook = () =>
  withShelf(import("./notebook-on-stone")).then((module) => module.NotebookOnStone);
export const loadPageFacts = () =>
  withShelf(import("./page-facts")).then((module) => module.PageFacts);

export type { StoneNotebook } from "./notebook-on-stone";
