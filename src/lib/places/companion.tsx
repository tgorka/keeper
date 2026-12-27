/**
 * The companion on the river map (CO/AD-10, companion E01 S6): the person's conversations with
 * their coding agents, a shelf of them at a time. Choosing one opens the companion window there; the
 * map holds none of it.
 *
 * A project's conversations are worked on in its sessions (`docs/sessions.md`): those are the place's
 * neighbours, and the rooms and people they list stand under the project's first conversation (D-53).
 *
 * {@link companionVm} is the whole of what the place says, over plain values. {@link CompanionPlace}
 * reads the store (`stores/companion.ts`), which waits for changes only while a person can see the
 * place. While the companion is switched off it asks nothing and publishes nothing.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { toast } from "sonner";
import { useStore } from "zustand";
import type {
  PlaceAct,
  PlaceReading,
  PlaceRow,
  PlaceTie,
  PlaceVm,
} from "@/components/graph-journey/places/contract";
import {
  asOf,
  DID,
  groupByProject,
  groupByT3Group,
  machineOf,
  machineSays,
  othersSay,
  projectTitleOf,
  says,
  takeBack,
  titleOf,
  UNDO_MS,
} from "@/lib/companion-rows";
import { companionShell } from "@/lib/contributions/journey-shell";
import {
  type Conversation,
  conversationKey,
  isFresh,
  isNamed,
  targetOf,
} from "@/lib/conversation-key";
import { sayFailure } from "@/lib/failure";
import { formatDraftAge } from "@/lib/format-time";
import type { PinnedConversationVm } from "@/lib/ipc/client";
import type { CompanionReason } from "@/lib/ipc/gen/CompanionReason";
import type { OrganizeChange } from "@/lib/ipc/gen/OrganizeChange";
import type { Shelf } from "@/lib/ipc/gen/Shelf";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import type { ThreadState } from "@/lib/ipc/gen/ThreadState";
import { nodeLink } from "@/lib/links/keeper-link";
import { openKeeperLink } from "@/lib/links/open-link";
import { openRoom } from "@/lib/open-room";
import type { RoomRef } from "@/lib/people/contract";
import { plain } from "@/lib/people/people";
import {
  asWritten,
  type PersonLink,
  type ProjectLinks,
  projectLinks,
  type RoomLink,
  type SessionHere,
  takeOut,
  unreadSentence,
} from "@/lib/people/sessions";
import { useSessionsRead } from "@/lib/people/use-sessions";
import { accountsStore } from "@/lib/stores/accounts";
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
import {
  PLACE_WORDS,
  returnToCompanion,
  useOpensHere,
  useOtherPlaces,
  useShrunk,
} from "@/lib/stores/companion-inside";
import {
  clearPinnedConversation,
  pinConversation,
  usePinnedCompanion,
} from "@/lib/stores/pinned-companion";
import { syncErrorMessage } from "@/lib/stores/sync";
import {
  readSavedConversationNodes,
  resolveSavedNode,
  type SavedNodeResolution,
  type SavedNodesIndex,
} from "./companion-saved";
import { ConversationPlace } from "./conversation";
import { type DriveFolder, findSessionsFolders, useDriveFolders } from "./drive-folders";
import { COMPANION_SIGN, loadingPlace } from "./later";
import { leadTo } from "./leads";
import { publishedStore, publishPlace } from "./published";
import { sessionLink, WORKS_IN } from "./session-link";
import { useSeen } from "./views-here";

const ID = COMPANION_SIGN.id;
const MESSAGES = "messages";

export interface CompanionGo {
  /** Open the companion at a conversation, where the person opened the last one. */
  open(conversation: Conversation): void;
  /** Open it in the other place, by what that is called; absent where there is only one. */
  elsewhere?: {
    label: string;
    icon: PlaceAct["icon"];
    open(threadId?: string): Promise<string | null>;
  };
  /** Show the companion in the whole of this window as it was; absent where it cannot stand here. */
  companion?(): Promise<string | null>;
  /** Open it at a new one. */
  start(): Promise<string | null>;
  organize(row: ThreadRowVm, change: OrganizeChange): Promise<string | null>;
  save(conversation: Conversation): Promise<string | null>;
  pinQuick?(row: ThreadRowVm): Promise<string | null>;
  unpinQuick?(): Promise<string | null>;
  file(link: string): Promise<string | null>;
  shelf(shelf: Shelf): void;
  more(): Promise<string | null>;
  settings(): null;
}

/** The sessions of the rows' projects, and what a person does with what they list. */
export interface CompanionSessions {
  /** By the project's key, never its id: another environment may have that id too. */
  of: Readonly<Record<string, ProjectLinks>>;
  /** The drives whose sessions could not be read. */
  unread: readonly string[];
  /** Whether the last reading found nothing out: what `of` holds is from the one before. */
  failed: boolean;
  /** Who the person is in a room, by account: said where two of their accounts are in one. */
  account(accountId: string): string;
  room(room: RoomRef): void;
  takeOut: typeof takeOut;
}

export interface CompanionPlaceState
  extends Omit<CompanionState, "wanted" | "told" | "settings" | "settingsSeq" | "keepSeq"> {
  /** Absent until they were read. */
  sessions?: CompanionSessions | null;
  /** Graph index of saved conversation files, keyed by `(t3_environment, t3_project, t3_thread)`. */
  savedNodes?: SavedNodesIndex | null;
  /** Conversation currently being opened in the companion window, by its key, for instant row feedback. */
  openingThreadId?: string | null;
  /** The drives' sessions folders. */
  folders: readonly DriveFolder[];
  /** What Messages says now; `null` while it is not on the map. */
  messages: string | null;
  /** It stands in this window, put away: its flag says how its agents are and leads back to it. */
  shrunk?: boolean;
  /** The device's pinned quick-open conversation, if any (Story 2.3). */
  pinned?: PinnedConversationVm | null;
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

const countConversations = (count: number) =>
  `${count.toLocaleString()} ${count === 1 ? "conversation" : "conversations"}`;
const tagsOf = (tags: readonly string[]): string | null => {
  const clean = tags.map((tag) => tag.trim()).filter((tag) => tag.length > 0);
  return clean.length === 0
    ? null
    : clean.map((tag) => (tag.startsWith("#") ? tag : `#${tag}`)).join(" ");
};

/** What a row offers. Without the companion only a file that is here already can be opened. */
function actsOf(
  row: ThreadRowVm,
  up: boolean,
  saves: boolean,
  acting: boolean,
  isQuickPinned: boolean,
  savedState: SavedNodeResolution | null,
  go: CompanionGo,
): PlaceAct[] {
  // Another machine's is opened, and changed by nothing of keeper's (AA/AD-11).
  if (!row.machine.here) return [];
  const off = acting ? ONE_AT_A_TIME : null;
  const change = (id: OrganizeChange, label: string, icon: PlaceAct["icon"]): PlaceAct => ({
    id,
    label,
    icon,
    off,
    run: () => go.organize(row, id),
  });
  const acts: PlaceAct[] = [];
  const { elsewhere } = go;
  if (up && elsewhere !== undefined) {
    const { label, icon, open } = elsewhere;
    acts.push({ id: "elsewhere", label, icon, run: () => open(row.id) });
  }
  if (up && row.state === "archived") acts.push(change("unarchive", "Restore", "upload"));
  else if (up) {
    acts.push(
      row.state === "settled"
        ? change("unsettle", "Reopen", "sync")
        : change("settle", "Settle", "check"),
      change("archive", "Archive", "folder"),
      row.pinned ? change("unpin", "Unpin", "pin") : change("pin", "Pin", "pin"),
    );
    if (isQuickPinned && go.unpinQuick) {
      acts.push({
        id: "unpin-quick",
        label: "Remove quick open",
        icon: "pin",
        run: () => go.unpinQuick?.() ?? Promise.resolve(null),
      });
    } else if (!isQuickPinned && go.pinQuick) {
      acts.push({
        id: "pin-quick",
        label: "Pin for quick open",
        icon: "bookmark",
        run: () => go.pinQuick?.(row) ?? Promise.resolve(null),
      });
    }
  }
  if (savedState !== null) {
    if (savedState.kind === "node") {
      acts.push({
        id: "node",
        label: "Show on map",
        icon: "file",
        target: { to: "node", link: savedState.link },
        run: () => go.file(savedState.link),
      });
    } else if (savedState.kind !== "unkept") {
      acts.push({
        id: "node",
        label: "Show on map",
        icon: "file",
        off: savedState.sentence,
        run: () => savedState.sentence,
      });
      if (savedState.kind === "gone" && up && saves) {
        acts.push({
          id: "save",
          label: "Save file",
          icon: "download",
          off,
          run: () => go.save(row),
        });
      }
    } else if (up && saves) {
      acts.push({
        id: "save",
        label: "Save file",
        icon: "download",
        off,
        run: () => go.save(row),
      });
    }
  } else if (row.saved !== null) {
    const saved = row.saved;
    acts.push({ id: "file", label: "Open file", icon: "file", run: () => go.file(saved) });
  } else if (up && saves) {
    acts.push({
      id: "save",
      label: "Save file",
      icon: "download",
      off,
      run: () => go.save(row),
    });
  }
  return acts;
}

function savedDetailOf(savedState: SavedNodeResolution | null): string | null {
  if (savedState === null) return null;
  switch (savedState.kind) {
    case "gone":
      return "Saved file gone";
    case "duplicate":
      return "Duplicate saved files";
    case "away":
      return `Saved in ${savedState.domain} (not on this device)`;
    case "indexing":
      return "Not on the map yet";
    default:
      return null;
  }
}

const joined = (...parts: (string | null)[]) => parts.filter(Boolean).join(" · ");

/** What a list's entry can do, whether it leads anywhere or not. */
const outAct = (
  { session, written }: RoomLink | PersonLink,
  key: "rooms" | "people",
  leads: boolean,
  go: CompanionSessions,
): PlaceAct[] => [
  { id: "out", label: "Take out", run: () => go.takeOut(session, key, written, leads) },
];

/** A room a session lists: once for each account of the person's that is in it. */
function roomRows(link: RoomLink, id: string, go: CompanionSessions): PlaceRow[] {
  const { session, written, at } = link;
  const address = asWritten(at?.uri ?? written);
  const row = {
    inset: true,
    icon: "mail" as const,
    drive: { domain: session.domain },
  };
  if (at === null || at.rooms.length === 0) {
    const why =
      at === null
        ? "keeper could not look this room up now"
        : at.uri === null
          ? "This is no room's address"
          : "In none of your accounts";
    return [{ ...row, id, title: address, detail: why, acts: outAct(link, "rooms", false, go) }];
  }
  return at.rooms.map(({ accountId, roomId, name, network }) => ({
    ...row,
    id: `${id}:${accountId}`,
    title: name,
    // A name is what the room says; the address is what the README says.
    detail: joined(network, at.rooms.length > 1 ? go.account(accountId) : null, address),
    target: { to: "elsewhere", run: () => go.room({ accountId, roomId }) },
    acts: outAct(link, "rooms", true, go),
  }));
}

function personRow(link: PersonLink, id: string, go: CompanionSessions): PlaceRow {
  const { session, written } = link;
  const path = asWritten(written);
  const leads = link.state === "here";
  const row = {
    id,
    inset: true,
    icon: "person" as const,
    drive: { domain: session.domain },
    acts: outAct(link, "people", leads, go),
  };
  if (link.state !== "here") {
    const why = {
      gone: `Not found in ${session.domain}`,
      outside: `Not followed: this is no path inside ${session.domain}`,
      unread: `keeper could not look in ${session.domain} now`,
    }[link.state];
    return { ...row, title: path, detail: why };
  }
  return {
    ...row,
    title: link.name,
    detail: joined(path, link.link === null ? "Not on the map yet" : null),
    target: link.link === null ? undefined : { to: "node", link: link.link },
  };
}

/** What the sessions of project `key` list, as rows of the conversation above them. */
function linkRows(key: string, links: ProjectLinks, go: CompanionSessions): PlaceRow[] {
  const id = (list: string, session: SessionHere, at: number) =>
    `session:${key}:${list}:${session.node}:${at}`;
  const rows = [
    ...links.rooms.flatMap((link, at) => roomRows(link, id("rooms", link.session, at), go)),
    ...links.people.map((link, at) => personRow(link, id("people", link.session, at), go)),
  ];
  if (links.more === 0) return rows;
  const [{ domain, node }] = links.sessions;
  return [
    ...rows,
    {
      id: `session:${key}:more`,
      inset: true,
      icon: "file",
      title: `${links.more.toLocaleString()} more in the README`,
      target: { to: "node", link: nodeLink(domain, node) },
    },
  ];
}

const NOT_READ = "keeper could not read the sessions of these conversations now.";
const FROM_BEFORE = "Their rooms and people are as it read them last.";

/** What the person is told of sessions that were not read, or not all. */
function unreadNote({ of, unread, failed }: CompanionSessions): string | null {
  if (failed) return Object.keys(of).length === 0 ? NOT_READ : `${NOT_READ} ${FROM_BEFORE}`;
  return unread.length > 0 ? unreadSentence(unread) : null;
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
  const fresh = active?.rows.filter(isFresh) ?? [];
  const needs = fresh.filter((row) => row.state === "needs_you").length;
  const working = fresh.filter((row) => row.state === "working").length;
  // `onlyFresh` here is the way past the folder's stone to this one, where its rows are. None is
  // marked fresh: who needs the person stands first already, and a filter would take a row's room.
  const reading: PlaceReading =
    active === null
      ? { tone: "quiet", text: "Not read yet", icon: "agent" }
      : !connected
        ? { tone: "quiet", text: (reason && DOWN[reason]) ?? "Not available", icon: "clock" }
        : !up
          ? { tone: "quiet", text: "Not up to date", icon: "clock" }
          : state.shrunk && needs + working > 0
            ? {
                tone: needs > 0 ? "warn" : "live",
                text: [
                  working > 0 ? `${working} working` : null,
                  needs > 0 ? `${needs} ${needs === 1 ? "needs" : "need"} you` : null,
                ]
                  .filter(Boolean)
                  .join(" · "),
                icon: "agent",
              }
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
  const threads = page?.rows ?? [];
  const sessions = state.sessions ?? null;
  const savedNodes = state.savedNodes ?? null;
  const savedTies: PlaceTie[] = [];
  /** The projects whose first conversation was met: what their sessions list stands under that one. */
  const met = new Set<string>();
  const projects = groupByProject(threads);
  const showProjectHeaders =
    projects.length > 1 || projects.some(({ project }) => project.pinnedAtMs !== null);
  const quickPinned = state.pinned ?? null;
  const isQuickPinnedRow = (row: ThreadRowVm) => quickPinned !== null && isNamed(row, quickPinned);
  const renderThread = (row: ThreadRowVm, inset: boolean): PlaceRow[] => {
    const { key } = row.project;
    const links = met.has(key) ? undefined : sessions?.of[key];
    met.add(key);
    const savedState = savedNodes === null ? null : resolveSavedNode(row, savedNodes);
    if (savedState?.kind === "node") {
      savedTies.push({
        link: savedState.link,
        verb: "Saved conversation",
        says: "Open conversation",
        run: () => go.open(row),
      });
    }
    const folder = showProjectHeaders ? null : row.project.title.trim() || row.project.folder;
    const quick = isQuickPinnedRow(row);
    const quickBadge = quick && quickPinned !== null ? `Quick open: ${quickPinned.label}` : null;
    const opening = up && state.openingThreadId === conversationKey(row);
    const detail = [
      opening ? "Opening…" : null,
      machineOf(row),
      says(row, nowMs),
      asOf(row, nowMs),
      folder,
      tagsOf(row.tags),
      savedDetailOf(savedState),
      quickBadge,
      row.pinned ? "Pinned" : null,
    ];
    const thread: PlaceRow = {
      id: `thread:${row.machine.here ? row.id : conversationKey(row)}`,
      // What the companion or another machine wrote: a sign that hides or turns letters is seen.
      title: plain(titleOf(row)),
      detail: plain(detail.filter(Boolean).join(" · ")) || null,
      icon: "agent",
      ...(savedState?.kind === "node" ? { drive: { domain: savedState.domain } } : {}),
      ...(inset ? { inset: true } : {}),
      // What was so when the list was read is not shown as going on.
      tone:
        up && isFresh(row) ? (opening ? (TONE[row.state] ?? "live") : TONE[row.state]) : undefined,
      atMs: row.updatedAtMs,
      target: up ? { to: "elsewhere", run: () => go.open(row) } : undefined,
      acts: actsOf(row, up, saves, acting.includes(conversationKey(row)), quick, savedState, go),
    };
    return links === undefined || sessions === null
      ? [thread]
      : [thread, ...linkRows(key, links, sessions)];
  };
  const rows = projects.flatMap(({ project, rows: projectRows }): PlaceRow[] => {
    const heading: PlaceRow[] = showProjectHeaders
      ? [
          {
            id: `project:${project.key}`,
            title: plain(
              [projectTitleOf(project), machineOf(projectRows[0])].filter(Boolean).join(" · "),
            ),
            detail: joined(
              project.pinnedAtMs !== null ? "Pinned" : null,
              countConversations(projectRows.length),
            ),
            icon: "folder",
          },
        ]
      : [];
    const grouped = groupByT3Group(projectRows).flatMap((chunk): PlaceRow[] => {
      if (chunk.kind === "row") return renderThread(chunk.row, false);
      const groupHeading: PlaceRow = {
        id: `group:${project.key}:${chunk.group.id}`,
        title: plain(chunk.group.name),
        detail: countConversations(chunk.rows.length),
        icon: "bookmark",
      };
      return [groupHeading, ...chunk.rows.flatMap((member) => renderThread(member, true))];
    });
    return [...heading, ...grouped];
  });
  const workedIn = [
    ...new Map(
      [...met]
        .flatMap((key) => sessions?.of[key]?.sessions ?? [])
        .map((session) => [session.stone, session]),
    ).values(),
  ];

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
  if (up && go.companion !== undefined) {
    acts.push({ id: "companion", label: "Open Companion", icon: "agent", run: go.companion });
  }

  const counts = page?.counts ?? active?.counts;
  // The archive is not counted before keeper read it: that is no zero.
  const countOf = (one: Shelf) => (one === "archived" ? archived : counts?.[one]) ?? null;
  const held = countOf(shelf) ?? 0;
  const note = [
    // The rows stand though they could not be read again, or no further.
    rows.length > 0 ? failed : null,
    active !== null && !up ? `This list was read ${formatDraftAge(active.asOfMs, nowMs)}.` : null,
    page !== null && threads.length > 0 && held > threads.length
      ? `The first ${threads.length.toLocaleString()} of ${held.toLocaleString()}.`
      : null,
    sessions === null ? null : unreadNote(sessions),
    ...(shelf === "active" && active !== null
      ? [...active.machines.map((machine) => machineSays(machine, nowMs)), othersSay(active)]
      : []),
  ].filter((part) => part !== null);

  return {
    ...COMPANION_SIGN,
    folders: state.folders.flatMap(({ link }) => (link === null ? [] : [link])),
    // Put away it is one press off, wherever on its flag, and wherever the person stands on the map.
    reading: state.shrunk ? { ...reading, press: returnToCompanion } : reading,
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
      links: [
        ...(state.messages === null
          ? []
          : [
              {
                id: MESSAGES,
                verb: "People write in",
                title: "Messages",
                detail: state.messages,
                icon: "mail" as const,
                target: { to: "place" as const, id: MESSAGES },
              },
            ]),
        ...workedIn.map(sessionLink),
      ],
      note: note.length === 0 ? null : note.join(" "),
    },
    ties: [...workedIn.map(({ stone }) => ({ link: stone, verb: WORKS_IN })), ...savedTies],
  };
}

// ── The feed ─────────────────────────────────────────────────────────────────────────────────

const NOT_OPENED = "The companion window did not open.";

/** `opening`, said as an act says it: what refuses it throws. */
const opened = async (opening: Promise<boolean>) => ((await opening) ? null : NOT_OPENED);
/** What was said last of each conversation: something else done with it ends that way back. */
const said = new Map<string, string | number>();

/** Change a conversation; one that left its shelf is said, for a while, with a way back. */
async function organize(row: ThreadRowVm, change: OrganizeChange): Promise<string | null> {
  const refused = await organizeConversation(row, change);
  if (refused !== null) return refused;
  const earlier = said.get(row.id);
  if (earlier !== undefined) toast.dismiss(earlier);
  said.delete(row.id);
  const did = DID[change];
  if (did === undefined) return null;
  const undo = () =>
    void takeBack(row, change).then(
      (refused) => refused !== null && toast.error(refused),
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
  open(conversation) {
    companionShell
      .open(targetOf(conversation))
      .then(
        (opened) => opened || toast(NOT_OPENED),
        sayFailure("places.companion.open", NOT_OPENED),
      );
  },
  // T3's own page for a new conversation, with nothing written in it.
  start: () => opened(companionShell.open({ prompt: "" })),
  organize,
  save: saveConversation,
  async pinQuick(row) {
    try {
      const env = row.project.key.split("/")[0]?.trim() || null;
      const saved = await pinConversation({
        label: titleOf(row),
        threadId: row.id,
        environmentId: env,
      });
      toast(`Pinned “${saved.label}” for quick open.`);
      return null;
    } catch (raw: unknown) {
      return syncErrorMessage(raw, "Could not pin that conversation.");
    }
  },
  async unpinQuick() {
    try {
      await clearPinnedConversation();
      toast("Removed the pinned quick-open conversation.");
      return null;
    } catch (raw: unknown) {
      return syncErrorMessage(raw, "Could not remove the pinned conversation.");
    }
  },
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

const linksDone = {
  account: (accountId: string) =>
    accountsStore.getState().accounts.find((one) => one.accountId === accountId)?.userId ??
    accountId,
  room: openRoom,
  takeOut,
} satisfies Omit<CompanionSessions, "of" | "unread" | "failed">;

/**
 * What the sessions of `keys` lead to, read while a person can see the place: when it comes in sight,
 * and when `moved` says that a drive's graph did. With no place `here` nothing is kept either.
 */
function useProjectSessions(
  keys: readonly string[],
  here: boolean,
  seen: boolean,
  moved: number,
): CompanionSessions | null {
  const asked = keys.join("\n");
  const reads = here && seen && moved > 0 && asked !== "";
  // biome-ignore lint/correctness/useExhaustiveDependencies: `moved` is an ask to read again.
  const read = useMemo(
    () => (reads ? () => projectLinks(asked.split("\n")) : null),
    [asked, reads, moved],
  );
  const { found, failed } = useSessionsRead(read, here);
  return useMemo(
    () => (found || failed ? { of: {}, unread: [], ...found, failed, ...linksDone } : null),
    [found, failed],
  );
}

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

const LOADING = loadingPlace(COMPANION_SIGN);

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
  const pinned = usePinnedCompanion((s) => s.pinned);
  const messages = useStore(
    publishedStore,
    (s) => s.places.find(({ id }) => id === MESSAGES)?.reading.text ?? null,
  );
  const seen = useSeen(ID);
  /** The first look ended, whatever it found: until then nobody knows whether there is a place. */
  const [looked, setLooked] = useState(false);
  const here = companionHere({ on, status, active });
  // The drives' folders are found again whenever a drive's graph moved, and so are the sessions.
  const [moved, setMoved] = useState(0);
  const findFolders = useCallback(async () => {
    try {
      const found = await findSessionsFolders();
      setMoved((n) => n + 1);
      return found;
    } catch (raw: unknown) {
      // The sessions do not wait for the folders, and are not read again with each try.
      setMoved((n) => Math.max(n, 1));
      throw raw;
    }
  }, []);
  const { folders } = useDriveFolders(here ? findFolders : null);
  // Of the shelf that is shown: a room is looked up for its row and for nothing else.
  const page = shelf === "active" ? active : other?.page;
  const keys = useMemo(
    () => [...new Set(page?.rows.map(({ project }) => project.key))].sort(),
    [page],
  );
  const sessions = useProjectSessions(keys, here, seen, moved);
  const savedRows = useMemo(() => (page?.rows ?? []).filter((row) => row.saved !== null), [page]);
  const savedSignature = useMemo(
    () => savedRows.map((row) => `${row.id}\0${row.saved ?? ""}`).join("\n"),
    [savedRows],
  );
  const [savedNodes, setSavedNodes] = useState<SavedNodesIndex | null>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: `moved` and `savedSignature` trigger fresh graph reads.
  useEffect(() => {
    if (!here) {
      setSavedNodes(null);
      return;
    }
    if (!seen || moved === 0) return;
    let live = true;
    void readSavedConversationNodes(savedRows).then(
      (index) => {
        if (live) setSavedNodes(index);
      },
      () => {
        // Keep last good index if the graph read failed transiently.
      },
    );
    return () => {
      live = false;
    };
  }, [here, seen, moved, savedSignature]);
  const nowMs = useNow(here && seen && active?.live !== true);

  // Coming to the map is asking whether there is a place; so is connecting in Settings over it.
  // biome-ignore lint/correctness/useExhaustiveDependencies: `told` is the ask to look again.
  useEffect(() => void lookAtCompanion().finally(() => setLooked(true)), [told]);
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

  const [openingThreadId, setOpeningThreadId] = useState<string | null>(null);
  const openSeqRef = useRef(0);
  const [otherPlace = null] = useOtherPlaces();
  const shrunk = useShrunk();
  const inside = useOpensHere();
  const placeGo = useMemo<CompanionGo>(
    () => ({
      ...go,
      ...(otherPlace === null
        ? {}
        : {
            companion: () => opened(companionShell.open({}, { where: "here" })),
            elsewhere: {
              label: PLACE_WORDS[otherPlace],
              icon: otherPlace === "window" ? "computer" : "agent",
              open: (threadId) => opened(companionShell.open({ threadId }, { where: otherPlace })),
            },
          }),
      open(conversation) {
        openSeqRef.current += 1;
        const seq = openSeqRef.current;
        const key = conversationKey(conversation);
        setOpeningThreadId(key);
        companionShell
          .open(targetOf(conversation))
          .then(
            (opened) => opened || toast(NOT_OPENED),
            sayFailure("places.companion.open", NOT_OPENED),
          )
          .finally(() => {
            setOpeningThreadId((current) =>
              openSeqRef.current === seq && current === key ? null : current,
            );
          });
      },
    }),
    [otherPlace],
  );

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
        sessions,
        savedNodes,
        openingThreadId,
        messages,
        pinned,
        shrunk,
        nowMs,
        go: placeGo,
      }),
    [
      on,
      status,
      active,
      shelf,
      other,
      archived,
      acting,
      folders,
      sessions,
      savedNodes,
      openingThreadId,
      messages,
      pinned,
      shrunk,
      nowMs,
      placeGo,
    ],
  );
  const loading = on === true && !looked;
  useEffect(() => publishPlace(ID, vm ?? (loading ? LOADING : null)), [vm, loading]);
  useEffect(() => () => publishPlace(ID, null), []);
  // The conversation has a stone of its own, where the shell can lay T3 Code's client over the map.
  return inside ? <ConversationPlace /> : null;
}
