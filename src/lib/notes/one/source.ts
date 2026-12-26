/** What stands in the one list beside the window of the notes index: read of a drive, found by its text, and told when it changed. */
import type { CoreClient } from "@/lib/core";
import type { GraphSearchOutput } from "@/lib/core/gen/modules/graph";
import type { Shelf, ShelfPlace } from "@/lib/keeperbook/shelf";
import type { Found, Sources } from "./list";
import { type DriveNote, ofFile, ofPage, type PageNote } from "./note";
import type { NotesIndex } from "./notes-index";

/** Hits a page of an answer holds: `graphFindPage`. */
const PAGE = 100;
/** The search tells of every file of a domain, the best first. Below so many a note is found by its title alone. */
const MOST_PAGES = 3;

export interface NotesSource {
  read(place: ShelfPlace): Promise<Pick<Sources, "files" | "pages" | "vaults">>;
  /** Which of `notes`, all of one domain, have `text` in them or mean the same, by their keys. Rejects without a map. */
  find(text: string, notes: readonly (DriveNote | PageNote)[]): Promise<ReadonlyMap<string, Found>>;
  /** Something changed: read again. */
  subscribe(listener: () => void): () => void;
}

const nodeOf = (note: DriveNote | PageNote) =>
  note.from === "shelf" ? note.page.nodeId : note.file.nodeId;

export function notesSource(
  shelf: Pick<Shelf, "pages" | "notes" | "subscribe">,
  index: NotesIndex,
  client: Pick<CoreClient, "call">,
): NotesSource {
  return {
    async read(place) {
      const [vaults, pages, files] = await Promise.all([
        index.vaults(),
        shelf.pages(place, null),
        shelf.notes(place),
      ]);
      return { vaults, pages: pages.map(ofPage), files: files.map(ofFile) };
    },
    async find(text, notes) {
      const found = new Map<string, Found>();
      const place = notes[0]?.place;
      if (text.trim() === "" || place == null) return found;
      // The search names a node where a file has one, and its entry only where it has none.
      const keys = new Map<string | null | undefined, string>(
        notes.flatMap((one) => [
          [nodeOf(one), one.key],
          [one.entry, one.key],
        ]),
      );
      const target = { server: place.server, domain: place.domain };
      let after: string | null = null;
      for (let page = 0; page < MOST_PAGES; page += 1) {
        const answer: GraphSearchOutput = await client.call("graph.search", {
          target,
          text: text.trim(),
          limit: PAGE,
          ...(after === null ? {} : { after }),
        });
        for (const { placed, file, reasons } of answer.hits) {
          const key = keys.get(placed?.node.id ?? file?.entry);
          const isWord = reasons.some((why) => why !== "meaning");
          if (key != null && !found.has(key)) found.set(key, isWord ? "text" : "meaning");
        }
        after = answer.next ?? null;
        if (after === null) break;
      }
      return found;
    },
    subscribe: (listener) => shelf.subscribe(listener),
  };
}
