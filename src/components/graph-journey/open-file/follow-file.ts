/**
 * Opens a file the map has no node for, which was named elsewhere: over the stone of its folder, or where the
 * map has not that one either over the stone they stand on (all-in-river Epic 3, Story 3.1 step 2). What names
 * it, a link, a conflict or an agent, comes through `src/lib/open-entry.ts`. It is loaded by the first that does.
 */
import type { Dispatch, RefObject, SetStateAction } from "react";
import type { DomainVm, GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { type BareEntry, bareLeaf, isSameLeaf } from "@/lib/leaf-key";
import type { LocatedRiverNode, RequestRiverNodeOptions } from "@/lib/places/requested-place";
import { leafDraftsStore } from "@/lib/stores/leaf-drafts";
import type { Opened } from "../places/contract";
import type { Walk } from "../places/use-walk";
import type { SearchQuestion } from "../search-question";
import type { OpenLeaf } from "./use-open-file";

/** What the map lends it: what is so now, and its ways to go somewhere. */
export interface FollowOnMap {
  now: RefObject<{
    atlas: { drives: readonly DomainVm[] } | null;
    frame: { path: readonly GraphRiverNodeVm[] } | null;
    openLeaf: OpenLeaf | null;
    /** The open file stands before the person. */
    filed: boolean;
    /** The question of the answer that stands on the stone. */
    answering: SearchQuestion | null;
    /** An answer stands or is on its way. */
    searching: boolean;
    endSearch(): void;
    foldSearch(): void;
  }>;
  map: RefObject<HTMLElement | null>;
  walk: Pick<Walk, "leave" | "press" | "ticket">;
  /** Whether an edit in the Inspector keeps what is picked, which the person is told. */
  holds(id: string): boolean;
  putFile(leaf: OpenLeaf): void;
  setOpened: Dispatch<SetStateAction<Opened | null>>;
  setSelection(selection: null): void;
  followNodeLink(
    link: string,
    onMissing: () => void,
    open: RequestRiverNodeOptions["open"],
  ): Promise<LocatedRiverNode | null>;
  /** `go` once the open file lets them go, and they are still to. */
  leaveFor(asked: number, may: () => boolean, go: () => void, stays: () => void): void;
}

export interface FileToFollow {
  file: BareEntry;
  /** The link of its folder; `""` where that has no node. */
  folder: string;
  /** Runs where its drive is not on the map. */
  onMissing(): void;
  open?: RequestRiverNodeOptions["open"];
}

export async function followFile(
  on: FollowOnMap,
  { file, folder, onMissing, open }: FileToFollow,
): Promise<LocatedRiverNode | null> {
  const { now, map, walk } = on;
  const drive = now.current.atlas?.drives.find(({ domain }) => domain === file.domain);
  if (drive === undefined) {
    onMissing();
    return null;
  }
  const may = () => typeof open !== "function" || open();
  const bare = bareLeaf(file, drive);
  const held = leafDraftsStore.getState().openLeaf;
  // Open already, also under an answer: it is brought before them as it is, and is not asked to go.
  const isOpen = held !== null && isSameLeaf(held, bare);
  let here = isOpen || folder === "";
  if (!here) {
    const astray = () => {
      here = true;
    };
    const there = await on.followNodeLink(folder, astray, may);
    if (there === null && !here) return null;
    if (there !== null) bare.path = now.current.frame?.path ?? [];
  }
  const asked = here ? walk.press() : walk.ticket();
  const put = () => {
    const { openLeaf, filed, answering, searching, endSearch, foldSearch } = now.current;
    // What stands over the map, as a room's chat, would lie over the file, and so would the bar and an
    // answer that comes only now.
    on.setOpened(null);
    foldSearch();
    if (answering === null && searching) endSearch();
    if (isOpen && filed) return;
    const step = map.current?.querySelector("[data-writing]") != null;
    if (step) walk.leave();
    // It has no row that could be picked.
    if (answering === null && !on.holds(bare.node.id)) on.setSelection(null);
    const its = isOpen && openLeaf !== null ? openLeaf : { ...bare, row: null, returnTo: null };
    on.putFile({ ...its, over: answering, step });
  };
  return new Promise((done) => {
    const go = () => {
      if (asked !== walk.ticket() || !may()) return done(null);
      put();
      done({ ...drive, node: bare.place.id, title: bare.node.title });
    };
    if (isOpen) go();
    else on.leaveFor(asked, may, go, () => done(null));
  });
}
