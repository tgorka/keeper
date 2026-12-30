/**
 * Notifications on the river map (epic-journey-places, E06-REQ-16): one list of what needs the
 * person or just happened, each row leading to its cause. Marking one seen is about the person
 * alone: it writes an id on this device and touches nothing else. No approval is given here. It stands
 * on the drives' nodes of the module `notifications`, on each with what is about that drive alone; what
 * is about no drive, as a new keeper, is on its own stone (graph-modules E05 S1).
 */
import { useEffect, useMemo, useState, useSyncExternalStore } from "react";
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
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import { countLabel } from "@/lib/count-label";
import type { JobsVm } from "@/lib/ipc/client";
import { diskEncryptionNoticeStore } from "@/lib/stores/disk-encryption-notice";
import { failureNoticesStore } from "@/lib/stores/failure-notices";
import { useHiddenViews, useHomeStore } from "@/lib/stores/hidden-views";
import { onlyWaiting, useProposedChanges } from "@/lib/stores/proposed-changes";
import { syncErrorMessage } from "@/lib/stores/sync";
import { useUpdateStore } from "@/lib/stores/update";
import { deviceSourceSignal, NO_SOURCE } from "./device-source";
import { NOTIFICATIONS_SIGN } from "./later";
import { leadTo } from "./leads";
import { type NodeAt, stonesOf } from "./module-nodes";
import { type SettingsHere, useSettingsHere } from "./module-settings";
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
import { heardIn, jobsIn, settingsIn, syncIn } from "./within";
import { quietAtMs } from "./work";

export const SEEN_NOTE =
  "Seen is about you. What caused it stays until it is settled; a failed job is told here for a day at most.";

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
  // `notices.ts` names Activity for a job, whose own place is Jobs.
  const places = {
    sync: { title: "Sync", icon: "sync", detail: syncReading(signals.sync).text },
    messages: { title: "Messages", icon: "mail", detail: null },
    activity: { id: "jobs", title: "Jobs", icon: "job", detail: null },
    recordings: { title: "Recordings", icon: "mic", detail: null },
    devices: { title: "Devices", icon: "computer", detail: null },
    settings: { title: "Settings", icon: "gear", detail: null },
  } as const;
  const from = new Set(notices.map((notice) => notice.from));
  return Object.entries(places)
    .filter(([id]) => from.has(id as keyof typeof places) && !signals.hidden.includes(id))
    .map(([from, place]) => {
      const id = "id" in place ? place.id : from;
      return { verb: "Raised", inward: true, ...place, id, target: { to: "place", id } };
    });
}

/** What is about the drives `domains` alone, before it is made into notices: one may speak of several. */
const signalsIn = (signals: NoticeSignals, domains: readonly string[]): NoticeSignals => ({
  ...signals,
  agents: heardIn(signals.agents, ({ database }) => database, domains),
  approvals: heardIn(signals.approvals, ({ database }) => database, domains),
  proposals: {
    ...signals.proposals,
    value: signals.proposals.value && {
      entries: signals.proposals.value.entries.filter(({ domain }) => domains.includes(domain)),
    },
  },
  texts: {
    ...signals.texts,
    value: signals.texts.value && {
      folders: signals.texts.value.folders.filter(({ domain }) => domains.includes(domain)),
      elsewhere: 0,
      unread: signals.texts.value.unread.filter((domain) => domains.includes(domain)),
    },
  },
  sync: syncIn(signals.sync, domains),
  jobs: jobsIn(signals.jobs, domains),
  faults: signals.faults.filter(({ domain }) => domains.includes(domain)),
  drafts: { value: [], failed: null },
  recordings: [],
  source: NO_SOURCE,
  update: { kind: "idle" },
  failures: [],
  diskEncryption: null,
});

/** On the stone of each folder with proposed texts: how many wait, and the way to them. */
function textTies({ texts }: NoticeSignals): PlaceTie[] {
  const folders = texts.value?.folders ?? [];
  // A stone may be of several drives: then each says whose it speaks of.
  const several = new Set(folders.map(({ domain }) => domain)).size > 1;
  return folders.map(({ server, id, link, domain, title, count }) => {
    const target = leadTo({ to: "texts", folder: id, domain, server, link, title });
    return {
      link,
      verb: "Tells of",
      kind: "texts",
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
  { at = [], settings = null }: { at?: readonly NodeAt[]; settings?: SettingsHere | null } = {},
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
    ...NOTIFICATIONS_SIGN,
    folders: stonesOf(at, []),
    reading: reading(notices.length, fresh.length, seen, signals),
    face: settings?.face ?? {
      acts: [
        {
          id: "see-all",
          label: "Mark all seen",
          icon: "check",
          off,
          run: () => see(fresh.flatMap(({ covers }) => covers)),
        },
        ...(settings === null ? [] : [settings.act]),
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
    within(domains) {
      const vm = notificationsVm(signalsIn(signals, domains), seen, see, { at, settings });
      return { reading: vm.reading, face: settingsIn(vm.face, domains) };
    },
  };
}

const NOWHERE: readonly NodeAt[] = [];
const NO_FAULTS = [] as const;

/** When the list was last to be drawn again because a failure had its day: jobs say nothing then. */
function useDayOf(jobs: JobsVm | null): number {
  const [day, setDay] = useState(0);
  // biome-ignore lint/correctness/useExhaustiveDependencies: `day` starts the wait for the next one.
  useEffect(() => {
    const at = quietAtMs(jobs, Date.now());
    if (at === null) return;
    const timer = setTimeout(() => setDay(Date.now()), Math.max(0, at - Date.now()));
    return () => clearTimeout(timer);
  }, [jobs, day]);
  return day;
}

export function NotificationsPlace({
  kept,
  at = NOWHERE,
}: { kept: Kept } & Partial<Pick<NodeSlotProps, "at">>) {
  const settings = useSettingsHere("notifications");
  const agents = useAgentsRead();
  const approvals = useSignal(approvalsSignal);
  const proposed = useSignal(proposalsSignal);
  const answers = useProposedChanges((state) => state.decided);
  const proposals = useMemo(
    () => ({
      ...proposed,
      value: proposed.value && onlyWaiting(proposed.value, { decided: answers }),
    }),
    [proposed, answers],
  );
  const texts = useSignal(textsSignal);
  const drafts = useDraftsRead();
  const sync = useSignal(syncSignal);
  const jobs = useSignal(jobsSignal);
  const recordings = useSignal(recordingsSignal);
  const source = useSignal(deviceSourceSignal);
  const update = useUpdateStore((state) => state.phase);
  const failures = useStore(failureNoticesStore, (state) => state.notices);
  const diskEncryption = useStore(diskEncryptionNoticeStore, (state) => state.notice);
  const faults = useHomeStore((state) => state.home?.faults ?? NO_FAULTS);
  const hidden = useHiddenViews();
  const seen = useSyncExternalStore(kept.doc.subscribe, kept.doc.get)?.seen ?? null;
  const day = useDayOf(jobs.value);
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
      source,
      update,
      failures,
      diskEncryption,
      faults,
    };
    const see = async (notices: string[]) => {
      try {
        await kept.change({ kind: "see", notices, atMs: Date.now() });
        return null;
      } catch (raw: unknown) {
        return syncErrorMessage(raw, "keeper could not keep that you have seen it.");
      }
    };
    const now = { ...signals, hidden, nowMs: Math.max(day, Date.now()) };
    return notificationsVm(now, seen, see, { at, settings });
  }, [
    agents,
    approvals,
    proposals,
    texts,
    drafts,
    sync,
    jobs,
    recordings,
    source,
    update,
    failures,
    diskEncryption,
    faults,
    hidden,
    seen,
    kept,
    at,
    settings,
    day,
  ]);
  useEffect(() => publishPlace("notifications", vm), [vm]);
  useEffect(() => () => publishPlace("notifications", null), []);
  return null;
}
