/**
 * Opens a file the map has no node for, which was named elsewhere: over the stone of its folder, or where the
 * map has not that one either over the stone they stand on (all-in-river Epic 3, Stories 3.1 step 2 and 3.4). What
 * names it, a link, a conflict or an agent, comes through `src/lib/open-entry.ts`, and a note through
 * `open-note.ts`, which may only make it here. It is loaded by the first that does.
 */
import type { Dispatch, RefObject, SetStateAction } from "react";
import type { DomainVm, GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { type BareFile, bareLeaf, isSameLeaf, type NamedFile } from "@/lib/leaf-key";
import type { LocatedRiverNode, RequestRiverNodeOptions } from "@/lib/places/requested-place";
import { leafDraftsStore } from "@/lib/stores/leaf-drafts";
import type { Opened } from "../places/contract";
import type { Walk } from "../places/use-walk";
import type { SearchQuestion } from "../search-question";
import type { FileDoor, OpenLeaf } from "./use-open-file";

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
    /** They write in the search bar. */
    unfolded: boolean;
    /** What the bar has handed on, which is not asked before they pause. */
    searchQuestion: SearchQuestion;
    /** The way out of the open file. */
    door: { readonly current: FileDoor | null };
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
  /** As a function it makes the file first. */
  file: NonNullable<RequestRiverNodeOptions["bare"]>;
  /** The link of its folder; `""` where that has no node. */
  folder: string;
  /** Runs where its drive is not on the map. */
  onMissing(): void;
  open?: RequestRiverNodeOptions["open"];
}

type Followed = Promise<LocatedRiverNode | null>;

export async function followFile(on: FollowOnMap, asked: FileToFollow): Followed {
  const { file } = asked;
  return typeof file === "function" ? followMade(on, file, asked) : follow(on, { ...asked, file });
}

/** Nobody who stays with the open file has one made. It is there still while the new one is made, and goes for it. */
function followMade(
  on: FollowOnMap,
  make: () => Promise<NamedFile | null>,
  asked: FileToFollow,
): Followed {
  const { walk } = on;
  const { door } = on.now.current;
  const turn = walk.press();
  return new Promise((done) => {
    const goOn = async (close: FileDoor["closeApproved"]) => {
      const made = await make();
      if (made === null) return done(null);
      const { file, folder, link } = made;
      const itself = () => follow(on, { ...asked, file, folder });
      const go = () => {
        let missing = false;
        const astray = () => {
          missing = true;
        };
        const gone = () => (missing ? itself() : null);
        done(link ? on.followNodeLink(link, astray, true).then((at) => at ?? gone()) : itself());
      };
      // The very one that is open already stays as it is.
      if (isOpenNow(file)) go();
      else close(go);
    };
    const stays = () => done(null);
    if (door.current === null) void goOn((go) => go());
    else
      door.current.ask(() => {
        const { current } = door;
        if (turn !== walk.ticket() || current === null) stays();
        else void goOn(current.closeApproved);
      }, stays);
  });
}

/** An answer is on its way, or words are written that are not asked yet. A query waits until it is run. */
const willAnswer = ({ searching, unfolded, searchQuestion }: FollowOnMap["now"]["current"]) =>
  searching || unfolded || (searchQuestion.how !== "cypher" && searchQuestion.text !== "");

const isOpenNow = (file: BareFile): boolean => {
  const { openLeaf } = leafDraftsStore.getState();
  return openLeaf !== null && isSameLeaf(openLeaf, bareLeaf(file));
};

async function follow(
  on: FollowOnMap,
  { file, folder, onMissing, open }: FileToFollow & { file: BareFile },
): Followed {
  const { now, map, walk } = on;
  const drive = now.current.atlas?.drives.find(({ domain }) => domain === file.domain);
  // A note has an editor of its own, which needs no drive.
  if (drive === undefined && !("vaultId" in file)) {
    onMissing();
    return null;
  }
  const may = () => typeof open !== "function" || open();
  const bare = bareLeaf(file, drive);
  // Open already, also under an answer: it is brought before them as it is, and is not asked to go.
  const isOpen = isOpenNow(file);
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
    const { openLeaf, filed, answering, endSearch, foldSearch } = now.current;
    // What stands over the map, as a room's chat, would lie over the file, and so would the bar and an
    // answer that comes only now.
    on.setOpened(null);
    foldSearch();
    if (answering === null && willAnswer(now.current)) endSearch();
    if (isOpen && filed) return;
    const step = map.current?.querySelector("[data-writing]") != null;
    if (step) walk.leave();
    // It has no row that could be picked.
    if (answering === null && !on.holds(bare.node.id)) on.setSelection(null);
    const notices = "vaultId" in file ? file.notices : undefined;
    const opened = { ...bare, notices, row: null, returnTo: null };
    on.putFile({ ...(isOpen && openLeaf !== null ? openLeaf : opened), over: answering, step });
  };
  return new Promise((done) => {
    const go = () => {
      if (asked !== walk.ticket() || !may()) return done(null);
      put();
      done({ ...bare.place.drive, node: bare.place.id, title: bare.node.title });
    };
    if (isOpen) go();
    else on.leaveFor(asked, may, go, () => done(null));
  });
}
