/**
 * Opens a file the map has no node for, which was named elsewhere: over the stone of its folder, or where the
 * map has not that one either over the stone they stand on (all-in-river Epic 3, Stories 3.1 step 2 and 3.4). What
 * names it, a link, a conflict or an agent, comes through `src/lib/open-entry.ts`, and a note through
 * `open-note.ts`, which may only make it here. It is loaded by the first that does.
 */
import type { Dispatch, RefObject, SetStateAction } from "react";
import { bareLeaf, isOpenNow, linkOf } from "@/lib/bare-leaf";
import type { DomainVm } from "@/lib/core/gen/operations";
import type { BareFile, NamedFile } from "@/lib/leaf-key";
import { parseKeeperLink } from "@/lib/links/keeper-link";
import type { LocatedRiverNode, RequestRiverNodeOptions } from "@/lib/places/requested-place";
import type { Atlas, AtlasFrame } from "../atlas";
import type { Opened } from "../places/contract";
import { isStone, type Walk } from "../places/use-walk";
import { came, OPEN_FILE } from "../pressed";
import type { SearchQuestion } from "../search-question";
import type { JourneyNotesShell } from "../shell-port";
import { noteEditorOf } from "./note-editor";
import type { FileDoor, OpenLeaf } from "./use-open-file";

/** `go` once the open file lets them go, and they are still to. */
export type LeaveFor = (
  asked: number,
  may: () => boolean,
  go: () => void,
  stays: () => void,
) => void;

/** What the map lends it: what is so now, and its ways to go somewhere. */
export interface FollowOnMap {
  now: RefObject<{
    atlas: Atlas | null;
    frame: AtlasFrame | null;
    /** The feature whose own stone stands in the river. */
    onPlace: string | null;
    /** What is on its way does not come. */
    stay(): void;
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
    leave: LeaveFor,
  ): Promise<LocatedRiverNode | null>;
  leaveFor: LeaveFor;
  notes: JourneyNotesShell | undefined;
  refuse(sentence: string | null): void;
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
  return typeof file === "function"
    ? followMade(on, file, asked)
    : follow(on, { ...asked, file }, on.leaveFor);
}

/** Their yes to leaving `door`'s file, as it was then. */
interface Yes {
  readonly door: FileDoor;
  readonly version: number;
}

const askToLeave = (door: FileDoor | null): Promise<Yes | null | false> =>
  new Promise((done) => {
    if (door === null) done(null);
    else
      door.ask(
        () => done({ door, version: door.editVersion() }),
        () => done(false),
      );
  });

/** Another look at whether the pen is up. */
const PEN_LOOK_MS = 100;

/**
 * The way out of the open file for whoever said yes before the new one was made. That holds for the very file, with
 * nothing written in it since: else they are asked again. Nothing goes from under a pen. It is closed in the same
 * breath as they go, so Back leads to it.
 */
const leaveBy = (on: FollowOnMap, yes: Yes | null): LeaveFor => {
  const leave: LeaveFor = (asked, may, go, stays) => {
    const door = on.now.current.door.current;
    if (door?.penDown()) setTimeout(() => leave(asked, may, go, stays), PEN_LOOK_MS);
    else if (door === null || door !== yes?.door || door.editVersion() !== yes.version)
      on.leaveFor(asked, may, go, stays);
    else if (asked === on.walk.ticket() && may()) door.closeApproved(go);
    else stays();
  };
  return leave;
};

/**
 * Nobody who stays with the open file has one made, and nobody who went elsewhere meanwhile. What shows it is loaded
 * while they are asked, and before it is made: it is seen at once then, and goes with whoever closes it.
 */
async function followMade(
  on: FollowOnMap,
  make: () => Promise<NamedFile | null>,
  asked: FileToFollow,
): Followed {
  const { walk, now, notes, refuse } = on;
  const turn = walk.press();
  const isTheirs = () => turn === walk.ticket();
  const parts = Promise.all([
    came(OPEN_FILE, refuse),
    notes === undefined || came(noteEditorOf(notes), refuse),
  ]);
  const yes = await askToLeave(now.current.door.current);
  if (yes === false || !isTheirs()) return null;
  if ((await parts).includes(false) || !isTheirs()) return null;
  const made = await make();
  if (made === null) return null;
  let at: LocatedRiverNode | null = null;
  try {
    if (isTheirs()) at = await show(on, made, asked, leaveBy(on, yes));
  } finally {
    if (at === null) made.unseen?.();
  }
  return at;
}

async function show(
  on: FollowOnMap,
  { file, folder }: NamedFile,
  asked: FileToFollow,
  leave: LeaveFor,
): Followed {
  const itself = () => follow(on, { ...asked, file, folder }, leave);
  const link = linkOf(file);
  // The very one that is open already stays as it is, by whatever name it is.
  if (link === null || isOpenNow(file)) return itself();
  let missing = false;
  const astray = () => {
    missing = true;
  };
  const at = await on.followNodeLink(link, astray, true, leave);
  return at ?? (missing ? itself() : null);
}

/** An answer is on its way, or words are written that are not asked yet. A query waits until it is run. */
const willAnswer = ({ searching, unfolded, searchQuestion }: FollowOnMap["now"]["current"]) =>
  searching || unfolded || (searchQuestion.how !== "cypher" && searchQuestion.text !== "");

/** Whether the folder that `link` leads to is the stone they stand on. */
function standsOn(on: FollowOnMap, drive: DomainVm, link: string): boolean {
  const { atlas, frame, onPlace, answering } = on.now.current;
  const id = parseKeeperLink(link)?.node;
  if (id === undefined || atlas === null || frame === null) return false;
  return (
    onPlace === null && answering === null && isStone(atlas, frame.focus, atlas.idOf(drive, id))
  );
}

async function follow(
  on: FollowOnMap,
  { file, folder, onMissing, open }: FileToFollow & { file: BareFile },
  leave: LeaveFor,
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
  // To the stone they stand on is no going, and nothing would keep it for Back as one.
  const onFolder = !isOpen && drive !== undefined && standsOn(on, drive, folder);
  let here = isOpen || folder === "" || onFolder;
  if (onFolder) bare.path = now.current.frame?.path ?? [];
  if (!here) {
    const astray = () => {
      here = true;
    };
    const there = await on.followNodeLink(folder, astray, may, leave);
    if (there === null && !here) return null;
    if (there !== null) bare.path = now.current.frame?.path ?? [];
  }
  const asked = here ? walk.press() : walk.ticket();
  const put = () => {
    const { openLeaf, filed, answering, endSearch, foldSearch, stay } = now.current;
    if (onFolder) stay();
    // What stands over the map, as a room's chat, would lie over the file, and so would the bar and an
    // answer that comes only now.
    on.setOpened(null);
    foldSearch();
    if (answering === null && willAnswer(now.current)) endSearch();
    if (isOpen && filed) return;
    const step = map.current?.querySelector("[data-writing]") != null;
    // Off a feature's stone by the row that was pressed there: that one has the focus again on the way back. A row of
    // what a stone has opened is not picked, so whoever opens from one says which.
    const pressed = "row" in file ? file.row : null;
    const row = map.current?.querySelector<HTMLElement>(
      pressed
        ? `[data-place-row="${CSS.escape(pressed)}"]`
        : '[data-place-row][aria-current="true"]',
    );
    row?.focus({ preventScroll: true });
    if (step) walk.leave(row?.dataset.placeRow);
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
    else leave(asked, may, go, () => done(null));
  });
}
