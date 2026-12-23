/**
 * The drives' inboxes on the river map (graph-modules E04 S3): what is new, what is worked on and what
 * waits for the person's look, of every drive that has an `inbox`, newest first, each with the place it
 * is meant for.
 *
 * {@link inboxVm} is the whole of what the place says, over plain values; {@link InboxPlace} reads the
 * drives and publishes. A drive that is not reached is named, and leaves the others theirs.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type {
  PlaceAct,
  PlaceReading,
  PlaceRow,
  PlaceVm,
} from "@/components/graph-journey/places/contract";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import { type CoreWatch, coreClient } from "@/lib/core";
import { countLabel } from "@/lib/count-label";
import {
  INBOX_LISTS,
  type Inbox,
  type InboxItem,
  type InboxList,
  readInbox,
  workOn,
} from "@/lib/drive-inbox";
import { logFailure } from "@/lib/failure";
import { nodeLink } from "@/lib/links/keeper-link";
import { syncErrorMessage } from "@/lib/stores/sync";
import { AGAIN_MS } from "./drive-folders";
import { driveName } from "./drive-name";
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
  held: { inbox: Inbox; items: InboxItem[] } | null;
  /** The last read did not reach it. */
  failed: boolean;
}

/** Mark `item` as worked on; a sentence is why the map or the drive did not take it. */
type Work = (inbox: Inbox, item: InboxItem) => Promise<string | null>;

const things = (count: number) => countLabel(count, { one: "item", many: "items" });

function itemRow(item: InboxItem, inbox: Inbox, work: Work): PlaceRow {
  const act: PlaceAct = {
    id: "work",
    label: "Work on it",
    icon: "arrow",
    run: () => work(inbox, item),
  };
  const folder = item.path.slice(0, Math.max(0, item.path.lastIndexOf("/")));
  const { domain, server, drive, entryId, nodeId } = item;
  return {
    id: `item:${server} ${domain} ${entryId}`,
    title: item.title,
    detail: item.target === null ? "No place yet" : `For ${item.target.title}`,
    icon: item.folder ? "folder" : "file",
    drive: { domain, server },
    atMs: item.atMs,
    inset: true,
    target:
      nodeId === null
        ? leadTo({ to: "files", domain, drive, folder, entryId })
        : { to: "node", link: nodeLink(domain, nodeId) },
    acts: item.list === "progress" || inbox.lists.progress === undefined ? [] : [act],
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

export function inboxVm(drives: readonly InboxRead[], work: Work): PlaceVm {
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
    return [head, ...items.map(({ item, inbox }) => itemRow(item, inbox, work))];
  });
  const read = drives.some(({ held }) => held !== null);
  return {
    ...INBOX_SIGN,
    folders: stonesOf(
      drives.map(({ at }) => at),
      [],
    ),
    reading: readingOf(drives, (list) => of(list).length),
    face: {
      acts: [],
      rows: waiting.length === 0 ? [] : rows,
      total: waiting.length,
      empty: read ? "Nothing waits in the inbox." : "The inbox was not read yet.",
      links: [],
      note: noteOf(drives),
    },
    ties: [],
  };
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
    return () => {
      live = false;
      for (const timer of timers.values()) clearTimeout(timer);
      for (const watch of watches) watch.stop();
    };
  }, [at]);
  const readAgain = useCallback((one: NodeAt) => again.current(one), []);
  return { drives, readAgain };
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
  const vm = useMemo(() => inboxVm(drives, work), [drives, work]);
  useEffect(() => publishPlace(INBOX_SIGN.id, vm), [vm]);
  useEffect(() => () => publishPlace(INBOX_SIGN.id, null), []);
  return null;
}
