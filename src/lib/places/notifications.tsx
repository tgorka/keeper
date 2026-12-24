/**
 * Notifications on the river map (epic-journey-places, E06-REQ-16): one list of what needs the
 * person or just happened, each row leading to its cause. Marking one seen is about the person
 * alone: it writes an id on this device and touches nothing else. No approval is given here.
 */
import { useEffect, useMemo, useSyncExternalStore } from "react";
import { useStore } from "zustand";
import type {
  PlaceAct,
  PlaceLink,
  PlaceReading,
  PlaceRow,
  PlacesPort,
  PlaceTie,
  PlaceVm,
} from "@/components/graph-journey/places/contract";
import { countLabel } from "@/lib/count-label";
import { failureNoticesStore } from "@/lib/stores/failure-notices";
import { useHiddenViews, useHomeStore } from "@/lib/stores/hidden-views";
import { syncErrorMessage } from "@/lib/stores/sync";
import { useUpdateStore } from "@/lib/stores/update";
import { leadTo } from "./leads";
import { isFresh, type Notice, type NoticeSignals, noticesOf, textsWait } from "./notices";
import { publishPlace } from "./published";
import {
  approvalsSignal,
  jobsSignal,
  proposalsSignal,
  recordingsSignal,
  syncSignal,
  textsSignal,
  useAgentsRead,
  useDraftsRead,
  useSignal,
} from "./signals";
import { syncReading } from "./sync-state";

export const SEEN_NOTE = "Seen is about you. What caused it stays until it is settled.";

/** The part of the map's port this feed needs: what was seen, and how to say that something was. */
export type Kept = Pick<PlacesPort, "doc" | "change">;

type Seen = Readonly<Record<string, number>>;

/** What could not be read, by name, and whether an answer is still to come. */
function gaps({ sync, jobs, approvals, proposals, texts, drafts, agents }: NoticeSignals) {
  const unheard = texts.failed ?? texts.value?.unread[0] ?? null;
  const sources = [
    { name: "sync", value: sync.vm, failed: sync.failed },
    { name: "jobs", ...jobs },
    { name: "agents", ...agents },
    { name: "agents", ...approvals },
    { name: "proposed changes", ...proposals },
    { name: "proposed texts", value: texts.value, failed: unheard },
    { name: "drafted messages", ...drafts },
  ];
  const unread = sources.filter(({ failed }) => failed !== null).map(({ name }) => name);
  return {
    unread: [...new Set(unread)],
    waiting: sources.some(({ value, failed }) => value === null && failed === null),
  };
}

function reading(
  count: number,
  fresh: number,
  seen: Seen | null,
  signals: NoticeSignals,
): PlaceReading {
  if (fresh > 0) return { tone: "fresh", text: `${fresh} new`, icon: "bell", onlyFresh: true };
  const { unread, waiting } = gaps(signals);
  if (unread.length > 0) return { tone: "warn", text: "Not checked", icon: "warning" };
  if (waiting) return { tone: "quiet", text: "Checking", icon: "bell" };
  // What was seen is not known: how many there are is all that can be said.
  if (seen === null && count > 0) {
    return {
      tone: "quiet",
      text: countLabel(count, { one: "notice", many: "notices" }),
      icon: "bell",
    };
  }
  return { tone: "quiet", text: "All seen", icon: "bell" };
}

/** The places that raised what is listed, each a neighbour. */
function raisedBy(notices: readonly Notice[], signals: NoticeSignals): PlaceLink[] {
  const places = {
    sync: { title: "Sync", icon: "sync", detail: syncReading(signals.sync).text },
    messages: { title: "Messages", icon: "mail", detail: null },
    activity: { title: "Activity", icon: "pulse", detail: null },
    recordings: { title: "Recordings", icon: "mic", detail: null },
    settings: { title: "Settings", icon: "gear", detail: null },
  } as const;
  const from = new Set(notices.map((notice) => notice.from));
  return Object.entries(places)
    .filter(([id]) => from.has(id as keyof typeof places) && !signals.hidden.includes(id))
    .map(([id, place]) => ({
      id,
      verb: "Raised",
      inward: true,
      ...place,
      target: { to: "place", id },
    }));
}

/** On the stone of each folder with proposed texts: how many wait, and the way to them. */
function textTies({ texts }: NoticeSignals): PlaceTie[] {
  const folders = texts.value?.folders ?? [];
  // A stone may be of several drives: then each says whose it speaks of.
  const several = new Set(folders.map(({ domain }) => domain)).size > 1;
  return folders.map(({ id, link, domain, count }) => {
    const target = leadTo({ to: "texts", folder: id });
    return {
      link,
      verb: "Tells of",
      says: several ? `${textsWait(count)} in ${domain}` : textsWait(count),
      run: target.to === "elsewhere" ? target.run : undefined,
    };
  });
}

/**
 * `seen` is `null` while what was seen is not known; nothing is then said to be new, and nothing
 * can be marked.
 */
export function notificationsVm(
  signals: NoticeSignals,
  seen: Seen | null,
  see: (ids: string[]) => ReturnType<PlaceAct["run"]>,
): PlaceVm {
  const notices = noticesOf(signals);
  const fresh = seen === null ? [] : notices.filter((notice) => isFresh(notice, seen));
  const { unread } = gaps(signals);
  const off =
    seen === null
      ? "keeper has not read what you have seen."
      : fresh.length === 0
        ? "Everything here is seen."
        : null;
  return {
    id: "notifications",
    title: "Notifications",
    icon: "bell",
    cloth: "amber",
    folders: [],
    reading: reading(notices.length, fresh.length, seen, signals),
    face: {
      acts: [
        {
          id: "see-all",
          label: "Mark all seen",
          icon: "check",
          off,
          run: () => see(fresh.flatMap(({ covers }) => covers)),
        },
      ],
      rows: notices.map((notice): PlaceRow => {
        const { id, title, detail, icon, tone, atMs, domain, lead, covers } = notice;
        const isNew = fresh.includes(notice);
        return {
          id,
          title,
          detail,
          icon,
          tone,
          atMs,
          fresh: isNew,
          drive: domain === null ? null : { domain, server: signals.sync.vm?.server ?? null },
          target: lead === null ? undefined : leadTo(lead),
          acts: isNew
            ? [{ id: "see", label: "Mark seen", icon: "check", run: () => see(covers) }]
            : [],
        };
      }),
      empty: unread.length === 0 ? "Nothing needs you." : "Nothing that was read needs you.",
      links: raisedBy(notices, signals),
      note: unread.length === 0 ? SEEN_NOTE : `${SEEN_NOTE} Not checked now: ${unread.join(", ")}.`,
    },
    ties: textTies(signals),
  };
}

const NO_FAULTS = [] as const;

export function NotificationsPlace({ kept }: { kept: Kept }) {
  const agents = useAgentsRead();
  const approvals = useSignal(approvalsSignal);
  const proposals = useSignal(proposalsSignal);
  const texts = useSignal(textsSignal);
  const drafts = useDraftsRead();
  const sync = useSignal(syncSignal);
  const jobs = useSignal(jobsSignal);
  const recordings = useSignal(recordingsSignal);
  const update = useUpdateStore((state) => state.phase);
  const failures = useStore(failureNoticesStore, (state) => state.notices);
  const faults = useHomeStore((state) => state.home?.faults ?? NO_FAULTS);
  const hidden = useHiddenViews();
  const seen = useSyncExternalStore(kept.doc.subscribe, kept.doc.get)?.seen ?? null;
  const vm = useMemo(() => {
    const signals = {
      agents,
      approvals,
      proposals,
      texts,
      drafts,
      sync,
      jobs,
      recordings,
      update,
      failures,
      faults,
    };
    return notificationsVm({ ...signals, hidden, nowMs: Date.now() }, seen, async (notices) => {
      try {
        await kept.change({ kind: "see", notices, atMs: Date.now() });
        return null;
      } catch (raw: unknown) {
        return syncErrorMessage(raw, "keeper could not keep that you have seen it.");
      }
    });
  }, [
    agents,
    approvals,
    proposals,
    texts,
    drafts,
    sync,
    jobs,
    recordings,
    update,
    failures,
    faults,
    hidden,
    seen,
    kept,
  ]);
  useEffect(() => publishPlace("notifications", vm), [vm]);
  useEffect(() => () => publishPlace("notifications", null), []);
  return null;
}
