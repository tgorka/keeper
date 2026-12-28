/**
 * The drives' inboxes on the river map (graph-modules E04 S3, S4): what is new, what is worked on and
 * what waits for the person's look, of every drive that has an `inbox`, newest first, each with the
 * place it is meant for. `File` gives an item its place, that one or another, and `Undo` takes it back
 * for as long as this window is open and the item is where it was filed.
 *
 * {@link inboxVm} is the whole of what the place says, over plain values; {@link InboxPlace} reads the
 * drives and publishes. A drive that is not reached is named, and leaves the others theirs.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import type {
  PlaceAct,
  PlaceFace,
  PlaceReading,
  PlaceRow,
  PlaceVm,
} from "@/components/graph-journey/places/contract";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import { type CoreWatch, coreClient } from "@/lib/core";
import { countLabel } from "@/lib/count-label";
import {
  backInTheInbox,
  canUndo,
  type FiledItem,
  type FoundPlace,
  fileItem,
  findPlaces,
  finishFiling,
  nameRefusal,
  type Place,
  stillWaits,
  undoFiling,
} from "@/lib/drive-filing";
import {
  INBOX_LISTS,
  type Inbox,
  type InboxItem,
  type InboxList,
  type LeftBehind,
  readInbox,
  workOn,
} from "@/lib/drive-inbox";
import { logFailure } from "@/lib/failure";
import { NOTHING_TO_KEEP } from "@/lib/field-marks";
import { onInboxChanged } from "@/lib/inbox-signal";
import { nodeLink } from "@/lib/links/keeper-link";
import { syncErrorMessage } from "@/lib/stores/sync";
import { AGAIN_MS } from "./drive-folders";
import { driveName } from "./drive-name";
import { type IntakeState, intakeFace, readyInboxes, useInboxIntake } from "./inbox-intake";
import { INBOX_SIGN } from "./later";
import { leadTo } from "./leads";
import { type NodeAt, stonesOf } from "./module-nodes";
import { publishPlace } from "./published";

const LISTS: Record<InboxList, string> = {
  new: "New",
  progress: "In progress",
  review: "To review",
};

/** One drive's inbox as it was read last. */
export interface InboxRead {
  at: NodeAt;
  /** `null` until it was read once. */
  held: { inbox: Inbox; items: InboxItem[]; left?: LeftBehind[] } | null;
  /** The last read did not reach it. */
  failed: boolean;
}

/** Mark `item` as worked on; a sentence is why the map or the drive did not take it. */
type Work = (inbox: Inbox, item: InboxItem) => Promise<string | null>;

/** What is asked before an item is filed: where it goes, or what it is called there. */
export type FilingAsk = { inbox: Inbox; item: InboxItem } & (
  | { kind: "place"; words: string; found: FoundPlace[] | null; chosen: Place | null }
  | { kind: "name"; place: Place; taken: string; name: string }
);

/** Filing as the stone offers it. */
export interface FilingState {
  /** What was filed from this window and can be taken back, the last first. */
  filed: readonly FiledItem[];
  ask: FilingAsk | null;
  do: {
    /** File it where it is meant to go, or ask where. */
    file(inbox: Inbox, item: InboxItem): Promise<string | null>;
    /** Ask for another place than the one it is meant for. */
    elsewhere(inbox: Inbox, item: InboxItem): null;
    words(words: string): void;
    choose(place: Place): void;
    name(name: string): void;
    /** File it as it was answered. */
    answer(): Promise<string | null>;
    cancel(): void;
    undo(item: FiledItem): Promise<string | null>;
    /** Let the map follow a file that left the inbox. */
    finish(item: Pick<LeftBehind, "domain" | "server" | "nodeId">): Promise<string | null>;
    /** Let the map follow a file that is in the inbox. */
    follow(inbox: Inbox, item: InboxItem): Promise<string | null>;
  };
}

const FOLLOW = "Let the map follow";

const things = (count: number) => countLabel(count, { one: "item", many: "items" });

function itemRow(
  item: InboxItem,
  inbox: Inbox,
  work: Work,
  filing: FilingState | undefined,
): PlaceRow {
  const acts: PlaceAct[] = [];
  const hasEntry = item.entryId !== "";
  const astray = hasEntry && filing !== undefined && item.astray === true;
  if (hasEntry && filing !== undefined) {
    if (astray) {
      acts.push({
        id: "follow",
        label: FOLLOW,
        icon: "arrow",
        run: () => filing.do.follow(inbox, item),
      });
    }
    acts.push({
      id: "file",
      label: "File",
      icon: "check",
      run: () => filing.do.file(inbox, item),
    });
    if (item.target !== null && !astray) {
      acts.push({
        id: "elsewhere",
        label: "Another place",
        icon: "folder",
        run: () => filing.do.elsewhere(inbox, item),
      });
    }
  }
  if (hasEntry && !astray && item.list !== "progress" && inbox.lists.progress !== undefined) {
    acts.push({
      id: "work",
      label: "Work on it",
      icon: "play",
      run: () => work(inbox, item),
    });
  }
  const folder = item.path.slice(0, Math.max(0, item.path.lastIndexOf("/")));
  const { domain, server, drive, entryId, nodeId } = item;
  const rowKey = entryId !== "" ? entryId : `node:${nodeId ?? item.title}`;
  return {
    id: `item:${server} ${domain} ${rowKey}`,
    title: item.title,
    detail: astray
      ? "The map has it somewhere else"
      : item.target === null
        ? "No place yet"
        : `For ${item.target.title}`,
    icon: item.source !== undefined ? "bookmark" : item.folder ? "folder" : "file",
    drive: { domain, server },
    atMs: item.atMs,
    inset: true,
    target:
      nodeId === null
        ? leadTo({ to: "files", domain, drive, folder, entryId })
        : // A kept page is pressed to see it here, not to go to its address.
          {
            to: item.folder || item.source !== undefined ? "node" : "file",
            link: nodeLink(domain, nodeId),
          },
    acts,
  };
}

/** What was filed and can be taken back, and what the map has not followed yet. */
function doneRows(filing: FilingState | undefined, left: readonly LeftBehind[]): PlaceRow[] {
  if (filing === undefined) return [];
  const { filed } = filing;
  // One whose change still waits on this device follows by itself.
  const its = new Set(filed.flatMap((item) => (item.requestId === null ? [] : [item.nodeId])));
  const behind = left.filter(({ nodeId }) => !its.has(nodeId));
  const rows: PlaceRow[] = [];
  if (filed.length > 0) {
    rows.push({ id: "list:filed", title: "Filed", detail: things(filed.length) });
  }
  for (const item of filed) {
    const { domain, server, entryId, nodeId, into } = item;
    const acts: PlaceAct[] = [{ id: "undo", label: "Undo", run: () => filing.do.undo(item) }];
    if (item.unread && nodeId !== null) {
      acts.unshift({
        id: "again",
        label: "Read it again",
        run: () => filing.do.finish({ domain, server, nodeId }),
      });
    }
    rows.push({
      id: `filed:${server} ${domain} ${entryId}`,
      title: into.name.replace(/\.md$/i, ""),
      detail: `In ${into.title}`,
      icon: item.folder ? "folder" : "file",
      drive: { domain, server },
      inset: true,
      target:
        nodeId === null
          ? leadTo({ to: "files", domain, drive: into.drive, folder: into.path, entryId })
          : { to: item.folder ? "node" : "file", link: nodeLink(domain, nodeId) },
      acts,
    });
  }
  if (behind.length > 0) {
    rows.push({ id: "list:left", title: "Not on the map yet", detail: things(behind.length) });
  }
  for (const item of behind) {
    const { domain, server, nodeId, title } = item;
    rows.push({
      id: `left:${server} ${domain} ${nodeId}`,
      title,
      detail: "Its file left the inbox, and the map still has it here",
      icon: "warning",
      drive: { domain, server },
      inset: true,
      target: { to: "node", link: nodeLink(domain, nodeId) },
      acts: [{ id: "finish", label: FOLLOW, run: () => filing.do.finish(item) }],
    });
  }
  return rows;
}

const PLACE_WORDS = "Type a part of the folder's name.";

/** What the stone asks before an item is filed; it has the stone to itself. */
function asking(
  ask: FilingAsk,
  { answer, cancel, choose, name, words }: FilingState["do"],
): Omit<PlaceFace, "rows" | "links" | "empty"> {
  const file = (off: string | null): PlaceAct => ({
    id: "file",
    label: "File",
    icon: "check",
    main: true,
    off,
    run: answer,
  });
  if (ask.kind === "name") {
    return {
      lead: `“${ask.taken}” is in ${ask.place.title} already. Give this one another name.`,
      fields: [{ id: "name", label: "Name", value: ask.name, change: name }],
      cancel,
      acts: [file(nameRefusal(ask.name))],
    };
  }
  const { found, chosen } = ask;
  const nothing = ask.words.trim() === "" ? PLACE_WORDS : "No folder of this drive is called so.";
  return {
    lead: found !== null && found.length === 0 ? nothing : `Where does “${ask.item.title}” go?`,
    fields: [
      {
        id: "place",
        label: "Folder",
        value: ask.words,
        placeholder: "A part of its name",
        change: words,
        typed: NOTHING_TO_KEEP,
      },
    ],
    choices:
      found === null || found.length === 0
        ? []
        : [
            {
              id: "places",
              label: "Put it in",
              value: chosen?.nodeId ?? null,
              options: found.map(({ nodeId, title, within }) => ({
                id: nodeId,
                label: within === null ? title : `${within} › ${title}`,
              })),
              choose: (id) => {
                const place = found.find(({ nodeId }) => nodeId === id);
                if (place !== undefined) choose(place);
              },
            },
          ],
    cancel,
    acts: [file(chosen === null ? "Choose where it goes." : null)],
  };
}

function readingOf(drives: readonly InboxRead[], count: (list: InboxList) => number): PlaceReading {
  if (drives.every(({ held }) => held === null)) {
    return drives.some(({ failed }) => failed)
      ? { tone: "warn", text: "Not reached", icon: "warning" }
      : { tone: "quiet", text: "Reading" };
  }
  if (count("review") > 0) return { tone: "fresh", text: `${count("review")} to review` };
  if (count("new") > 0) return { tone: "quiet", text: `${count("new")} waiting` };
  return { tone: "quiet", text: "Nothing waits" };
}

/** Which drives were not reached, and what is said of theirs meanwhile. */
function noteOf(drives: readonly InboxRead[]): string | null {
  const here = drives.map(({ at, held }) => ({
    domain: at.domain,
    drive: held?.inbox.drive ?? "",
  }));
  const names = (of: (read: InboxRead) => boolean) =>
    drives.flatMap((read, n) => (read.failed && of(read) ? [driveName(here[n], here)] : []));
  const [none, old] = [names(({ held }) => held === null), names(({ held }) => held !== null)];
  const were = (of: string[]) => `${of.join(", ")} ${of.length > 1 ? "were" : "was"} not reached`;
  return (
    [
      ...(none.length > 0 ? [`${were(none)}: nothing of theirs is listed.`] : []),
      ...(old.length > 0 ? [`${were(old)}: listed is what was read before.`] : []),
    ].join(" ") || null
  );
}

export function inboxVm(
  drives: readonly InboxRead[],
  work: Work,
  filing?: FilingState,
  intake?: IntakeState,
): PlaceVm {
  const waiting = drives.flatMap(({ held }) =>
    (held?.items ?? []).map((item) => ({ item, inbox: held?.inbox as Inbox })),
  );
  // Each drive's are in order; the drives' are put together here.
  waiting.sort((a, b) => (b.item.atMs ?? 0) - (a.item.atMs ?? 0));
  const of = (list: InboxList) => waiting.filter(({ item }) => item.list === list);
  const rows = INBOX_LISTS.flatMap((list): PlaceRow[] => {
    const items = of(list);
    const head: PlaceRow = {
      id: `list:${list}`,
      title: LISTS[list],
      detail: items.length === 0 ? "Nothing" : things(items.length),
    };
    return [head, ...items.map(({ item, inbox }) => itemRow(item, inbox, work, filing))];
  });
  const done = doneRows(
    filing,
    drives.flatMap(({ held }) => held?.left ?? []),
  );
  const read = drives.some(({ held }) => held !== null);
  const filingAsks = filing?.ask != null;
  const intakeAsks = !filingAsks && intake?.ask != null;
  const baseFace: PlaceFace = {
    acts: intake?.acts ?? [],
    total: waiting.length,
    empty: read ? "Nothing waits in the inbox." : "The inbox was not read yet.",
    links: [],
    note: noteOf(drives),
    rows: [...done, ...(waiting.length === 0 ? [] : rows)],
  };
  const face: PlaceFace = filingAsks
    ? { ...baseFace, ...asking(filing.ask as FilingAsk, filing.do), empty: "", rows: [] }
    : intakeAsks && intake?.ask != null
      ? {
          ...baseFace,
          ...intakeFace(intake.ask, readyInboxes(drives), intake.do, intake.connections),
        }
      : baseFace;
  return {
    ...INBOX_SIGN,
    folders: stonesOf(
      drives.map(({ at }) => at),
      [],
    ),
    reading: readingOf(drives, (list) => of(list).length),
    face,
    ties: [],
  };
}

/** What this window filed and can take back: it outlives the map, not the window. */
export const filedStore = createStore<{ items: readonly FiledItem[] }>(() => ({ items: [] }));

const sameItem = (a: FiledItem, b: FiledItem) =>
  a.entryId === b.entryId && a.domain === b.domain && a.server === b.server;

const forget = (gone: readonly FiledItem[]) => {
  if (gone.length === 0) return;
  filedStore.setState(({ items }) => ({
    items: items.filter((item) => !gone.some((one) => sameItem(one, item))),
  }));
};

/** Put `next` in the place of the filed item it is. */
const again = (next: FiledItem) =>
  filedStore.setState(({ items }) => ({
    items: items.map((item) => (sameItem(item, next) ? next : item)),
  }));

/**
 * Undo is offered while an item is where it was filed: one moved, renamed or deleted since is let go. And
 * a change of the map that waited is asked after: one that was refused did not take the item along.
 */
async function letGo({ domain, server }: NodeAt): Promise<void> {
  const its = filedStore
    .getState()
    .items.filter((item) => item.domain === domain && item.server === server);
  const stands = await Promise.all(
    // One that cannot be looked at now is asked about the next time.
    its.map((item) => canUndo(coreClient(), item).catch(() => true)),
  );
  forget(its.filter((_, n) => !stands[n]));
  for (const item of its.filter((one, n) => stands[n] && one.requestId !== null)) {
    if ((await stillWaits(coreClient(), item)) === false) again({ ...item, requestId: null });
  }
}

/** A drive's graph says it moved: a burst of changes is one read, this long after its first. */
const MOVED_WAIT_MS = 1_000;

/** The inboxes at `at`, read as the map opens, when a drive says it moved, and when asked again. */
function useInboxes(at: readonly NodeAt[]): { drives: InboxRead[]; readAgain(at: NodeAt): void } {
  const [drives, setDrives] = useState<InboxRead[]>([]);
  const again = useRef<(at: NodeAt) => void>(() => {});
  useEffect(() => {
    let live = true;
    const timers = new Map<string, ReturnType<typeof setTimeout>>();
    const watches: CoreWatch[] = [];
    // What was read of a drive that is still among them stays until it is read again.
    setDrives((was) =>
      at.map(
        (one) =>
          was.find(({ at: held }) => held.node === one.node) ?? {
            at: one,
            held: null,
            failed: false,
          },
      ),
    );
    const say = (one: NodeAt, next: (was: InboxRead) => InboxRead) => {
      if (live)
        setDrives((was) => was.map((read) => (read.at.node === one.node ? next(read) : read)));
    };
    const readIn = (one: NodeAt, ms: number, tries = 0) => {
      clearTimeout(timers.get(one.node));
      const timer = setTimeout(() => void read(one, tries), ms);
      timers.set(one.node, timer);
    };
    const read = async (one: NodeAt, tries: number) => {
      timers.delete(one.node);
      try {
        const held = await readInbox(coreClient(), one, one.node);
        await letGo(one);
        say(one, (was) => ({ ...was, held, failed: false }));
      } catch (raw) {
        logFailure("places.inbox")(raw);
        say(one, (was) => ({ ...was, failed: true }));
        if (live && !timers.has(one.node)) {
          readIn(one, AGAIN_MS[Math.min(tries, AGAIN_MS.length - 1)], tries + 1);
        }
      }
    };
    again.current = (one) => readIn(one, 0);
    for (const one of at) {
      const target = { server: one.server, domain: one.domain };
      const watch = coreClient().watch(
        "graph.watch",
        { target },
        { onEvent: () => !timers.has(one.node) && readIn(one, MOVED_WAIT_MS) },
      );
      // Without its watch a drive is as it was read; the map itself says when one is not here.
      watch.started.catch(logFailure("places.inbox.watch"));
      watches.push(watch);
      void read(one, 0);
    }
    const stopNotified = onInboxChanged((changed) => {
      for (const one of at) {
        if (
          changed === undefined ||
          (changed.domain === one.domain && changed.server === one.server)
        ) {
          readIn(one, 0);
        }
      }
    });
    return () => {
      live = false;
      stopNotified();
      for (const timer of timers.values()) clearTimeout(timer);
      for (const watch of watches) watch.stop();
    };
  }, [at]);
  const readAgain = useCallback((one: NodeAt) => again.current(one), []);
  return { drives, readAgain };
}

const PLACE_WAIT_MS = 250;

/** What filing asks and does, over the drives at `at`; `readAgain` reads one anew. */
function useFiling(at: readonly NodeAt[], readAgain: (at: NodeAt) => void): FilingState {
  const filed = useStore(filedStore, ({ items }) => items);
  const [ask, setAsk] = useState<FilingAsk | null>(null);
  // A press answers what was asked last, though the stone was not drawn again since.
  const asked = useRef(ask);
  const put = useCallback((next: FilingAsk | null) => {
    asked.current = next;
    setAsk(next);
  }, []);
  // Which answer is at work: a Cancel ends it, though what it sent may have been done already.
  const turn = useRef(0);
  const looking = useRef<ReturnType<typeof setTimeout>>(undefined);
  useEffect(() => () => clearTimeout(looking.current), []);
  const stands = useRef(at);
  stands.current = at;

  const acts = useMemo<FilingState["do"]>(() => {
    const nodeOf = (item: Pick<InboxItem, "domain" | "server">) =>
      stands.current.find(({ domain, server }) => domain === item.domain && server === item.server);
    /** `run`, its failure as a sentence, and the drive read again whatever came of it. */
    const doing = async (
      item: Pick<InboxItem, "domain" | "server">,
      failed: string,
      run: () => Promise<string | null>,
    ): Promise<string | null> => {
      try {
        return await run();
      } catch (raw) {
        logFailure("places.inbox.file")(raw);
        return syncErrorMessage(raw, failed);
      } finally {
        const one = nodeOf(item);
        if (one !== undefined) readAgain(one);
      }
    };
    const file = (
      inbox: Inbox,
      item: InboxItem,
      place: Place,
      name?: string,
      takenBack: () => boolean = () => false,
    ) =>
      doing(item, "This item could not be filed.", async () => {
        // Filed with one press while something else is asked: that question stays.
        const alone = asked.current === null;
        const came = await fileItem(coreClient(), inbox, item, place, name, takenBack);
        if (came.kind === "left") return null;
        if (came.kind === "taken") {
          if (takenBack()) return null;
          if (alone && asked.current !== null) {
            return `“${came.name}” is in ${place.title} already. File “${item.title}” again to give it another name.`;
          }
          put({ kind: "name", inbox, item, place, taken: came.name, name: name ?? item.name });
          return null;
        }
        if (!takenBack() && !alone) put(null);
        if (came.kind === "filed") {
          forget([came.item]);
          filedStore.setState(({ items }) => ({ items: [came.item, ...items] }));
          if (takenBack()) {
            const went = `“${item.title}” had already gone to ${place.title} when you cancelled. Undo takes it back.`;
            return came.said === null ? went : `${went} ${came.said}`;
          }
        }
        return came.said;
      });
    const askWhere = (inbox: Inbox, item: InboxItem) => {
      put({ kind: "place", inbox, item, words: "", found: null, chosen: null });
      return null;
    };
    return {
      file: async (inbox, item) =>
        item.target === null ? askWhere(inbox, item) : file(inbox, item, item.target),
      elsewhere: askWhere,
      words(words) {
        const was = asked.current;
        if (was?.kind !== "place") return;
        put({ ...was, words, chosen: null });
        clearTimeout(looking.current);
        looking.current = setTimeout(async () => {
          const inboxNode = nodeOf(was.item)?.node ?? "";
          const found = await findPlaces(coreClient(), was.item, inboxNode, words).catch((raw) => {
            logFailure("places.inbox.places")(raw);
            return [];
          });
          const now = asked.current;
          // Typed on since, or taken back: this answer is to another question.
          if (now?.kind === "place" && now.words === words && now.item === was.item) {
            put({ ...now, found });
          }
        }, PLACE_WAIT_MS);
      },
      choose(place) {
        if (asked.current?.kind === "place") put({ ...asked.current, chosen: place });
      },
      name(name) {
        if (asked.current?.kind === "name") put({ ...asked.current, name });
      },
      async answer() {
        const now = asked.current;
        if (now === null) return null;
        turn.current += 1;
        const mine = turn.current;
        const takenBack = () => turn.current !== mine;
        if (now.kind === "name") return file(now.inbox, now.item, now.place, now.name, takenBack);
        if (now.chosen === null) return null;
        return file(now.inbox, now.item, now.chosen, undefined, takenBack);
      },
      cancel() {
        turn.current += 1;
        put(null);
      },
      undo: (item) =>
        doing(item, "This item could not be taken back.", async () => {
          const { undone, said } = await undoFiling(coreClient(), item);
          if (undone) forget([item]);
          return said;
        }),
      finish: (item) =>
        doing(item, "The map could not follow this item.", async () => {
          // One filed from this window is taken back with all the map changed for it.
          const was = filedStore
            .getState()
            .items.find((one) => one.nodeId === item.nodeId && one.domain === item.domain);
          const { item: now, said } = await finishFiling(coreClient(), item, item.nodeId, was);
          if (now !== null) again(now);
          return said;
        }),
      follow: (inbox, item) =>
        doing(item, "The map could not follow this item.", () =>
          backInTheInbox(coreClient(), inbox, item),
        ),
    };
  }, [readAgain, put]);

  // The drive of the question went: so does the question.
  const gone = ask !== null && !at.some(({ domain }) => domain === ask.item.domain);
  useEffect(() => {
    if (gone) put(null);
  }, [gone, put]);
  return useMemo(() => ({ filed, ask, do: acts }), [filed, ask, acts]);
}

/** Publishes the inbox while the map is on screen: the view of the module `inbox`, on its nodes `at`. */
export function InboxPlace({ at }: Pick<NodeSlotProps, "at">) {
  const { drives, readAgain } = useInboxes(at);
  const work = useCallback<Work>(
    async (inbox, item) => {
      try {
        return await workOn(coreClient(), inbox, item);
      } catch (raw) {
        logFailure("places.inbox.work")(raw);
        return syncErrorMessage(raw, "This item could not be marked as worked on.");
      } finally {
        const one = at.find(({ domain, server }) => {
          return domain === item.domain && server === item.server;
        });
        if (one !== undefined) readAgain(one);
      }
    },
    [at, readAgain],
  );
  const filing = useFiling(at, readAgain);
  const intake = useInboxIntake(drives, readAgain);
  const vm = useMemo(() => inboxVm(drives, work, filing, intake), [drives, work, filing, intake]);
  useEffect(() => publishPlace(INBOX_SIGN.id, vm), [vm]);
  useEffect(() => () => publishPlace(INBOX_SIGN.id, null), []);
  return null;
}
