/**
 * The companion on the river map (CO/AD-10, companion E01 S6): the person's conversations with
 * their coding agents, a shelf of them at a time. Choosing one opens the companion window there; the
 * map holds none of it.
 *
 * {@link companionVm} is the whole of what the place says, over plain values. {@link CompanionPlace}
 * reads the store (`stores/companion.ts`), which waits for changes only while a person can see the
 * place. While the companion is switched off it asks nothing and publishes nothing.
 */
import { useEffect, useMemo, useState } from "react";
import { toast } from "sonner";
import { useStore } from "zustand";
import type {
  PlaceAct,
  PlaceReading,
  PlaceRow,
  PlaceVm,
} from "@/components/graph-journey/places/contract";
import { companionShell } from "@/lib/contributions/journey-shell";
import { sayFailure } from "@/lib/failure";
import { formatDraftAge, formatRoomTimestamp } from "@/lib/format-time";
import type { CompanionReason } from "@/lib/ipc/gen/CompanionReason";
import type { OrganizeChange } from "@/lib/ipc/gen/OrganizeChange";
import type { Shelf } from "@/lib/ipc/gen/Shelf";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import type { ThreadState } from "@/lib/ipc/gen/ThreadState";
import { openKeeperLink } from "@/lib/links/open-link";
import {
  type CompanionState,
  chooseShelf,
  lookAtCompanion,
  ONE_AT_A_TIME,
  organizeConversation,
  saveConversation,
  showMoreConversations,
  useCompanion,
  watchCompanion,
} from "@/lib/stores/companion";
import { type DriveFolder, findSessionsFolders, useDriveFolders } from "./drive-folders";
import { leadTo } from "./leads";
import { publishedStore, publishPlace } from "./published";
import { useSeen } from "./views-here";

const ID = "companion";
const MESSAGES = "messages";

export interface CompanionGo {
  /** Open the companion window at a conversation. */
  open(threadId: string): void;
  /** Open it at a new one. */
  start(): Promise<string | null>;
  organize(row: ThreadRowVm, change: OrganizeChange): Promise<string | null>;
  save(threadId: string): Promise<string | null>;
  file(link: string): Promise<string | null>;
  shelf(shelf: Shelf): void;
  more(): Promise<string | null>;
  settings(): null;
}

export interface CompanionPlaceState extends Omit<CompanionState, "wanted" | "told"> {
  /** The drives' sessions folders. */
  folders: readonly DriveFolder[];
  /** What Messages says now; `null` while it is not on the map. */
  messages: string | null;
  nowMs: number;
  go: CompanionGo;
}

const SHELVES: readonly (readonly [Shelf, string])[] = [
  ["active", "Active"],
  ["settled", "Settled"],
  ["archived", "Archived"],
];

/**
 * Why the companion does not answer though the person connected it: the last list stands, with its
 * age. For any other reason (off, not connected, access taken back) there is no place.
 */
const DOWN: Partial<Record<CompanionReason, string>> = {
  not_running: "Not running",
  no_cli: "Not available",
  not_yours: "Not available",
  wrong_version: "Needs an update",
};
/** What stops saving, and is the person's to put right. */
const NOT_SAVING: readonly CompanionReason[] = ["readers_changed", "zone_not_kept", "disk"];

const TONE: Partial<Record<ThreadState, PlaceRow["tone"]>> = {
  needs_you: "warn",
  working: "live",
  failed: "warn",
};

const titleOf = ({ title }: ThreadRowVm) => title.trim() || "Untitled conversation";

/** What a conversation does, in words: colour never says it alone. */
function says(row: ThreadRowVm, nowMs: number): string | null {
  switch (row.state) {
    case "needs_you":
      return row.needs === "approval"
        ? "Needs your approval"
        : row.needs === "question"
          ? "Asks you a question"
          : "Needs you";
    case "working":
      return row.subagents === 0
        ? "Working"
        : `Working with ${row.subagents} ${row.subagents === 1 ? "helper" : "helpers"}`;
    case "snoozed":
      return row.snoozedUntilMs === null
        ? "Snoozed"
        : `Snoozed until ${formatRoomTimestamp(row.snoozedUntilMs, nowMs)}`;
    case "failed":
      return row.error === null ? "Failed" : `Failed: ${row.error}`;
    default:
      return null;
  }
}

/** What a row offers. Without the companion only a file that is here already can be opened. */
function actsOf(
  row: ThreadRowVm,
  up: boolean,
  saves: boolean,
  acting: boolean,
  go: CompanionGo,
): PlaceAct[] {
  const off = acting ? ONE_AT_A_TIME : null;
  const change = (id: OrganizeChange, label: string, icon: PlaceAct["icon"]): PlaceAct => ({
    id,
    label,
    icon,
    off,
    run: () => go.organize(row, id),
  });
  const { saved } = row;
  const acts: PlaceAct[] = [];
  if (up && row.state === "archived") acts.push(change("unarchive", "Restore", "upload"));
  else if (up) {
    acts.push(
      row.state === "settled"
        ? change("unsettle", "Reopen", "sync")
        : change("settle", "Settle", "check"),
      change("archive", "Archive", "folder"),
      row.pinned ? change("unpin", "Unpin", "pin") : change("pin", "Pin", "pin"),
    );
  }
  if (saved !== null) {
    acts.push({ id: "file", label: "Open file", icon: "file", run: () => go.file(saved) });
  } else if (up && saves) {
    acts.push({
      id: "save",
      label: "Save file",
      icon: "download",
      off,
      run: () => go.save(row.id),
    });
  }
  return acts;
}

/** Whether there is a place: the companion is connected, or was until it stopped. */
function companionHere({
  on,
  status,
  active,
}: Pick<CompanionPlaceState, "on" | "status" | "active">): boolean {
  if (on !== true || status === null) return false;
  const { connected, reason } = status;
  return connected || (active !== null && reason !== null && DOWN[reason] !== undefined);
}

/** What Companion is on the map now; `null` while it is off or not connected. */
export function companionVm(state: CompanionPlaceState): PlaceVm | null {
  const { status, active, shelf, other, archived, acting, nowMs, go } = state;
  if (status === null || !companionHere(state)) return null;
  const { connected, reason, history } = status;

  // The companion answers, and this is how things are: only then is anything offered that needs it.
  const up = connected && active?.live === true;
  const needs = active?.rows.filter((row) => row.state === "needs_you").length ?? 0;
  const working = active?.rows.filter((row) => row.state === "working").length ?? 0;
  // `onlyFresh` here is the way past the folder's stone to this one, where its rows are. None is
  // marked fresh: who needs the person stands first already, and a filter would take a row's room.
  const reading: PlaceReading =
    active === null
      ? { tone: "quiet", text: "Not read yet", icon: "agent" }
      : !connected
        ? { tone: "quiet", text: (reason && DOWN[reason]) ?? "Not available", icon: "clock" }
        : !up
          ? { tone: "quiet", text: "Not up to date", icon: "clock" }
          : needs > 0
            ? {
                tone: "warn",
                text: `${needs} ${needs === 1 ? "needs" : "need"} you`,
                icon: "agent",
                onlyFresh: true,
              }
            : working > 0
              ? { tone: "live", text: `${working} working`, icon: "agent", onlyFresh: true }
              : { tone: "quiet", text: "All quiet", icon: "agent" };

  const page = shelf === "active" ? active : other?.shelf === shelf ? other.page : null;
  const failed = shelf === "active" || other?.shelf !== shelf ? null : other.failed;
  const saves = history !== "not_chosen";
  const rows = (page?.rows ?? []).map((row): PlaceRow => {
    const folder = row.project.title.trim() || row.project.folder;
    const detail = [says(row, nowMs), folder, row.pinned ? "Pinned" : null];
    return {
      id: `thread:${row.id}`,
      title: titleOf(row),
      detail: detail.filter(Boolean).join(" · ") || null,
      icon: "agent",
      // What was so when the list was read is not shown as going on.
      tone: up ? TONE[row.state] : undefined,
      atMs: row.updatedAtMs,
      target: up ? { to: "elsewhere", run: () => go.open(row.id) } : undefined,
      acts: actsOf(row, up, saves, acting.includes(row.id), go),
    };
  });

  const acts: PlaceAct[] = [];
  const stopped = connected && reason !== null && NOT_SAVING.includes(reason);
  if (stopped) {
    acts.push({ id: "settings", label: "Open Settings", icon: "gear", run: go.settings });
  }
  if (up && page !== null && page.nextCursor !== null) {
    acts.push({ id: "more", label: "Show more", run: go.more });
  }
  if (up) {
    acts.push({ id: "new", label: "New conversation", icon: "plus", main: true, run: go.start });
  }

  const counts = page?.counts ?? active?.counts;
  // The archive is not counted before keeper read it: that is no zero.
  const countOf = (one: Shelf) => (one === "archived" ? archived : counts?.[one]) ?? null;
  const held = countOf(shelf) ?? 0;
  const note = [
    // The rows stand though they could not be read again, or no further.
    rows.length > 0 ? failed : null,
    active !== null && !up ? `This list was read ${formatDraftAge(active.asOfMs, nowMs)}.` : null,
    page !== null && rows.length > 0 && held > rows.length
      ? `The first ${rows.length.toLocaleString()} of ${held.toLocaleString()}.`
      : null,
  ].filter((part) => part !== null);

  return {
    id: ID,
    title: "Companion",
    icon: "agent",
    cloth: "jade",
    folders: state.folders.flatMap(({ link }) => (link === null ? [] : [link])),
    reading,
    face: {
      lead:
        !connected || stopped
          ? status.sentence
          : active !== null && !up
            ? "keeper is reaching the companion again."
            : null,
      choices: [
        {
          id: "shelf",
          label: "Conversations",
          value: shelf,
          options: SHELVES.map(([id, label]) => ({
            id,
            label: [label, countOf(id)?.toLocaleString()].filter(Boolean).join(" "),
          })),
          choose: (id) => go.shelf(id as Shelf),
        },
      ],
      acts,
      rows,
      empty:
        failed ??
        (page === null
          ? "Reading your conversations."
          : shelf === "active"
            ? "No active conversations."
            : shelf === "settled"
              ? "Nothing is settled yet."
              : "Nothing is archived yet."),
      links:
        state.messages === null
          ? []
          : [
              {
                id: MESSAGES,
                verb: "People write in",
                title: "Messages",
                detail: state.messages,
                icon: "mail",
                target: { to: "place", id: MESSAGES },
              },
            ],
      note: note.length === 0 ? null : note.join(" "),
    },
    ties: [],
  };
}

// ── The feed ─────────────────────────────────────────────────────────────────────────────────

const NOT_OPENED = "The companion window did not open.";
/** How long what was done with a conversation is said, with a way back. */
export const UNDO_MS = 8_000;

/** What an act that takes a conversation off its shelf did, in a word. */
const DID: Partial<Record<OrganizeChange, string>> = { settle: "Settled", archive: "Archived" };
/** What was said last of each conversation: something else done with it ends that way back. */
const said = new Map<string, string | number>();

/** Put `row` back as it was before `change`: settling takes a pin and a snooze away too. */
async function takeBack(row: ThreadRowVm, change: OrganizeChange): Promise<void> {
  const back = change === "archive" ? "unarchive" : row.pinned ? "pin" : "unsettle";
  const until = change === "archive" ? null : row.snoozedUntilMs;
  let refused = await organizeConversation(row.id, back);
  if (refused === null && until !== null && until > Date.now()) {
    refused = await organizeConversation(row.id, "snooze", until);
  }
  if (refused !== null) toast.error(refused);
}

/** Change a conversation; one that left its shelf is said, for a while, with a way back. */
async function organize(row: ThreadRowVm, change: OrganizeChange): Promise<string | null> {
  const refused = await organizeConversation(row.id, change);
  if (refused !== null) return refused;
  const earlier = said.get(row.id);
  if (earlier !== undefined) toast.dismiss(earlier);
  said.delete(row.id);
  const did = DID[change];
  if (did === undefined) return null;
  const undo = () =>
    void takeBack(row, change).catch(
      sayFailure("places.companion.undo", "That could not be taken back."),
    );
  const now = toast(`${did} “${titleOf(row)}”.`, {
    duration: UNDO_MS,
    action: { label: "Undo", onClick: undo },
  });
  said.set(row.id, now);
  return null;
}

/** An act that is refused throws: the stone says the companion's or keeper's own sentence. */
const go: CompanionGo = {
  open(threadId) {
    companionShell
      .open({ threadId })
      .then(
        (opened) => opened || toast(NOT_OPENED),
        sayFailure("places.companion.open", NOT_OPENED),
      );
  },
  // T3's own page for a new conversation, with nothing written in it.
  start: async () => ((await companionShell.open({ prompt: "" })) ? null : NOT_OPENED),
  organize,
  save: saveConversation,
  file: async (link) =>
    (await openKeeperLink(link)) ? null : "The saved file is not on this device.",
  shelf: chooseShelf,
  more: showMoreConversations,
  settings() {
    const lead = leadTo({ to: "section", section: ID });
    if (lead.to === "elsewhere") lead.run();
    return null;
  },
};

/** How often an age is said anew. */
const AGE_EVERY_MS = 30_000;
/** The least between two looks of a person who comes back to a keeper without the place. */
export const LOOK_AGAIN_MS = 10_000;

/** Now, read again every so often while `ticking`: what is read then is an age. */
function useNow(ticking: boolean): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!ticking) return;
    setNow(Date.now());
    const timer = setInterval(() => setNow(Date.now()), AGE_EVERY_MS);
    return () => clearInterval(timer);
  }, [ticking]);
  return now;
}

/** Publishes Companion while the map is on screen, the companion is on and connected. */
export function CompanionPlace() {
  const on = useCompanion((s) => s.on);
  const status = useCompanion((s) => s.status);
  const active = useCompanion((s) => s.active);
  const shelf = useCompanion((s) => s.shelf);
  const other = useCompanion((s) => s.other);
  const archived = useCompanion((s) => s.archived);
  const acting = useCompanion((s) => s.acting);
  const told = useCompanion((s) => s.told);
  const messages = useStore(
    publishedStore,
    (s) => s.places.find(({ id }) => id === MESSAGES)?.reading.text ?? null,
  );
  const seen = useSeen(ID);
  const here = companionHere({ on, status, active });
  const { folders } = useDriveFolders(here ? findSessionsFolders : null);
  const nowMs = useNow(here && seen && active?.live !== true);

  // Coming to the map is asking whether there is a place; so is connecting in Settings over it.
  // biome-ignore lint/correctness/useExhaustiveDependencies: `told` is the ask to look again.
  useEffect(() => void lookAtCompanion(), [told]);
  // Nobody sees the flag or the stone: nothing is waited for. Connected, it is asked for anew and not
  // when a failed wait would have been asked again.
  const follows = seen && on === true;
  // biome-ignore lint/correctness/useExhaustiveDependencies: as above.
  useEffect(() => (follows ? watchCompanion() : undefined), [follows, told]);
  // The companion may have been started since, or keeper itself was still starting: asked when the
  // person comes back to keeper, and only where the place is missed. Switched off, it is not asked.
  const missed = (!here || active === null) && (on === null || (on === true && !seen));
  useEffect(() => {
    if (!missed) return;
    let lastMs = Date.now();
    const again = () => {
      if (document.visibilityState === "hidden" || Date.now() - lastMs < LOOK_AGAIN_MS) return;
      lastMs = Date.now();
      void lookAtCompanion();
    };
    window.addEventListener("focus", again);
    document.addEventListener("visibilitychange", again);
    return () => {
      window.removeEventListener("focus", again);
      document.removeEventListener("visibilitychange", again);
    };
  }, [missed]);

  const vm = useMemo(
    () =>
      companionVm({
        on,
        status,
        active,
        shelf,
        other,
        archived,
        acting,
        folders,
        messages,
        nowMs,
        go,
      }),
    [on, status, active, shelf, other, archived, acting, folders, messages, nowMs],
  );
  useEffect(() => publishPlace(ID, vm), [vm]);
  useEffect(() => () => publishPlace(ID, null), []);
  return null;
}
