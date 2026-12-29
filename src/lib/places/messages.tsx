/**
 * Messages on the river map (epic-journey-places, E06-REQ-15): the person's chats and agent
 * conversations in one list, what is unread and who waits for an answer. Opening one goes where it
 * is read, a chat into the messages window beside the map (D-53): the map holds no chat.
 *
 * {@link messagesVm} is the whole of what the place says, over plain values. {@link MessagesPlace}
 * reads the mirrored stores: the shell's one inbox subscription (`use-inbox-subscription.ts`) keeps
 * the rooms current while River is on screen, and the agents' list is heard from here.
 */
import { useEffect, useMemo } from "react";
import { useStore } from "zustand";
import type {
  PlaceAct,
  PlaceReading,
  PlaceRow,
  PlaceVm,
} from "@/components/graph-journey/places/contract";
import { askInboxAgain, useInboxStream } from "@/hooks/use-inbox-subscription";
import { goToView } from "@/lib/go-to-view";
import type { AgentSessionRowVm, InboxRoomVm } from "@/lib/ipc/client";
import { openRoom } from "@/lib/open-room";
import { useShellOffline } from "@/lib/stores/account-status";
import { useAccountsStore } from "@/lib/stores/accounts";
import {
  agentSessionsStore,
  useAgentSessionsStore,
  useAgentSessionsSubscription,
} from "@/lib/stores/agent-sessions";
import { useFavoritesRoomsStore } from "@/lib/stores/favorites-rooms";
import { useHiddenViews } from "@/lib/stores/hidden-views";
import { useNetworksStore } from "@/lib/stores/networks";
import { usePinsRoomsStore } from "@/lib/stores/pins-rooms";
import { effectiveIsUnread, unreadOverrideKey, useRoomsStore } from "@/lib/stores/rooms";
import { useSpacesStore } from "@/lib/stores/spaces";
import { loadingPlace, MESSAGES_SIGN } from "./later";
import { publishedStore, publishPlace } from "./published";

const ID = MESSAGES_SIGN.id;
const ALERTS = "notifications";
const COMPANION = "companion";

/** Whether a list was read: until it was, nothing is claimed of it. */
export type ListRead = "reading" | "read" | "failed";

export interface MessagesState {
  /** The rooms of the inbox, pins and favourites; `null` without a chat account, or Chats hidden. */
  chats: {
    rooms: readonly InboxRoomVm[];
    /** What the person just marked, ahead of the stream (`effectiveIsUnread`). */
    marked: Map<string, boolean>;
    read: ListRead;
    /** The filter that narrows Chats now, and with it these rooms. */
    within: string | null;
    /** No account's chats can be reached: these are of the archive here. */
    offline?: boolean;
  } | null;
  /** The agent conversations; `null` where Agents is hidden. */
  agents: { rows: readonly AgentSessionRowVm[]; read: ListRead } | null;
  /** What Notifications says now; `null` while it is not on the map. */
  alerts: string | null;
  /** What Companion says now; `null` while it is not on the map. */
  companion?: string | null;
  go: MessagesGo;
}

export interface MessagesGo {
  chat(room: InboxRoomVm): void;
  session(row: AgentSessionRowVm): void;
  chats(): null;
  agents(): null;
}

/** What an agent conversation's row says first. */
const SAYS = {
  needsYou: "Needs your answer",
  unknown: "Not known whether it needs you",
  failed: "Failed",
  working: "Working",
  doneUnread: "Finished",
} as const;

const TONE = {
  needsYou: "warn",
  unknown: "quiet",
  failed: "warn",
  working: "live",
  doneUnread: "fresh",
} as const;

/** Failed and finished are both told once, until the conversation is read; so is a question. */
const isFresh = (row: AgentSessionRowVm): boolean =>
  row.attention === "needsYou" || row.attention === "failed" || row.attention === "doneUnread";

/** `Nixi needs you`; more than one agent is a count. */
function whoOf(rows: readonly AgentSessionRowVm[], one: string, many: string): string {
  const names = [...new Set(rows.map(({ agentName }) => agentName))];
  return names.length === 1 ? `${names[0]} ${one}` : `${names.length} agents ${many}`;
}

/**
 * How far a count of unread reaches when a filter in Chats narrows it: Rust hands out only the rooms
 * the filter leaves, while the dock counts them all. The agents' conversations are in no Space, so
 * they are counted whole beside it.
 */
function reach(sessions: number, within: string | null): string {
  if (within === null) return "";
  return sessions === 0 ? ` in ${within}` : `, chats in ${within} only`;
}

/** The clauses as one sentence. */
function lead(clauses: readonly string[]): string {
  const said =
    clauses.length < 2
      ? clauses.join("")
      : `${clauses.slice(0, -1).join(", ")} and ${clauses[clauses.length - 1]}`;
  return `${said[0].toUpperCase()}${said.slice(1)}.`;
}

/**
 * What Messages is on the map now; `null` with no chat account and no agent conversation. Until it is known whether
 * there is one, the place says that it is loading.
 */
export function messagesVm({
  chats,
  agents,
  alerts,
  companion = null,
  go,
}: MessagesState): PlaceVm | null {
  // Pins, favourites and the inbox stream one after another: a room on its way from one to the
  // other is in both for a moment.
  const rooms = new Map<string, InboxRoomVm>();
  for (const room of chats?.rooms ?? []) {
    const key = unreadOverrideKey(room.accountId, room.roomId);
    if (!rooms.has(key)) rooms.set(key, room);
  }
  const sessions = (agents?.rows ?? []).filter(({ archived }) => !archived);
  if (chats === null && sessions.length === 0) {
    return agents?.read === "reading" ? loadingPlace(MESSAGES_SIGN) : null;
  }

  const marked = chats?.marked ?? new Map<string, boolean>();
  // A muted room counts, as it does on the dock's badge (`badge.rs`): muting silences, it hides
  // nothing.
  const unreadRooms = [...rooms.values()].filter((room) => effectiveIsUnread(room, marked));
  const waiting = sessions.filter(({ attention }) => attention === "needsYou");
  const working = sessions.filter(({ attention }) => attention === "working");
  const unknown = sessions.filter(({ attention }) => attention === "unknown");
  const told = sessions.filter((row) => isFresh(row) && !waiting.includes(row)).length;
  const unread = unreadRooms.length + told;

  const rows: (PlaceRow & { first: boolean })[] = [
    ...sessions.map((row) => {
      const name = row.title.trim() || row.handle;
      return {
        first: row.attention === "needsYou",
        id: `agent:${row.database}:${row.sessionId}`,
        title: row.agentName,
        detail:
          row.notSent !== undefined
            ? `Not sent: ${name}`
            : row.attention === undefined
              ? name
              : `${SAYS[row.attention]}: ${name}`,
        icon: "agent" as const,
        tone:
          row.notSent !== undefined
            ? "warn"
            : row.attention === undefined
              ? undefined
              : TONE[row.attention],
        drive: { domain: row.database },
        atMs: row.lastActivityMs,
        fresh: isFresh(row),
        target: { to: "elsewhere" as const, run: () => go.session(row) },
      };
    }),
    ...[...rooms.values()].map((room) => ({
      first: false,
      id: `chat:${room.accountId}:${room.roomId}`,
      title: room.displayName,
      detail: room.lastMessage,
      icon: "person" as const,
      atMs: room.timestamp,
      fresh: unreadRooms.includes(room),
      target: { to: "elsewhere" as const, run: () => go.chat(room) },
    })),
  ];
  rows.sort((a, b) => Number(b.first) - Number(a.first) || (b.atMs ?? 0) - (a.atMs ?? 0));

  const failed = chats?.read === "failed" || agents?.read === "failed";
  const within = chats?.within ?? null;
  const reading: PlaceReading =
    waiting.length > 0
      ? {
          tone: "warn",
          text: whoOf(waiting, "needs you", "need you"),
          icon: "agent",
          onlyFresh: true,
        }
      : unread > 0
        ? {
            tone: "fresh",
            text: `${unread.toLocaleString()} unread${reach(told, within)}`,
            icon: "mail",
            onlyFresh: true,
          }
        : failed
          ? { tone: "warn", text: "Not checked", icon: "warning" }
          : working.length > 0
            ? { tone: "live", text: whoOf(working, "is working", "working"), icon: "agent" }
            : chats?.offline
              ? // Said where there is nothing to read or to answer. It needs nobody, so it is quiet.
                { tone: "quiet", text: "Offline", icon: "clock" }
              : chats?.read === "reading" || agents?.read === "reading"
                ? { tone: "quiet", text: "Not read yet", icon: "mail" }
                : unknown.length > 0
                  ? { tone: "quiet", text: `${unknown.length} not checked`, icon: "agent" }
                  : {
                      tone: "quiet",
                      text: within === null ? "All read" : `All read in ${within}`,
                      icon: "mail",
                    };

  const clauses = [
    waiting.length > 0 ? whoOf(waiting, "needs your answer", "need your answer") : null,
    unread > 0
      ? `${unread.toLocaleString()} ${unread === 1 ? "is" : "are"} unread${reach(told, within)}`
      : null,
    working.length > 0 ? whoOf(working, "is working", "are working") : null,
  ].filter((clause) => clause !== null);
  const quiet = within === null ? "Everything is read." : `Everything in ${within} is read.`;
  const known = !failed && chats?.read !== "reading" && agents?.read !== "reading";

  const acts: PlaceAct[] = [];
  if (chats !== null) {
    acts.push({ id: "chats", label: "Open Chats", icon: "arrow", run: go.chats });
  }
  if (sessions.length > 0) {
    acts.push({ id: "agents", label: "Open Agents", icon: "arrow", run: go.agents });
  }

  const note = [
    chats?.read === "failed" ? "Your chats could not be read. Open Chats to try again." : null,
    agents?.read === "failed" ? "Agent conversations could not be read." : null,
    within === null ? null : `Chats shows only ${within} now: the rest is not counted here.`,
  ].filter((part) => part !== null);

  return {
    ...MESSAGES_SIGN,
    folders: [],
    reading,
    face: {
      lead: clauses.length > 0 ? lead(clauses) : known ? quiet : null,
      acts,
      rows: rows.map(({ first: _, ...row }) => row),
      empty: failed
        ? "Your messages could not be read."
        : known
          ? within === null
            ? "No messages yet."
            : `No chats in ${within}.`
          : "Reading your messages.",
      links: [
        ...(alerts === null
          ? []
          : [
              {
                id: "alerts",
                verb: "Raises",
                title: "Notifications",
                detail: alerts,
                icon: "bell" as const,
                target: { to: "place" as const, id: ALERTS },
              },
            ]),
        ...(companion === null
          ? []
          : [
              {
                id: COMPANION,
                verb: "Coding agents work in",
                title: "Companion",
                detail: companion,
                icon: "agent" as const,
                target: { to: "place" as const, id: COMPANION },
              },
            ]),
      ],
      note: note.length === 0 ? null : note.join(" "),
    },
    ties: [],
  };
}

/** Open one where it is read, as the command palette and the agents' list do. */
const go: MessagesGo = {
  chat: openRoom,
  session({ database, sessionId }) {
    if (goToView("agents")) agentSessionsStore.getState().select({ database, sessionId });
  },
  chats() {
    goToView("inbox");
    return null;
  },
  agents() {
    goToView("agents");
    return null;
  },
};

/** The agents' list, heard while the map is on screen; it is shared with the Agents view. */
function AgentsHeard() {
  useAgentSessionsSubscription();
  return null;
}

/** Publishes Messages while the map is on screen. */
export function MessagesPlace() {
  const hidden = useHiddenViews();
  const chatsHere = useAccountsStore((s) => s.accounts.length > 0) && !hidden.includes("inbox");
  const agentsHere = !hidden.includes("agents");

  const inbox = useRoomsStore((s) => s.rooms);
  const marked = useRoomsStore((s) => s.optimisticUnread);
  const pins = usePinsRoomsStore((s) => s.rooms);
  const favourites = useFavoritesRoomsStore((s) => s.rooms);
  const errored = useInboxStream((s) => s.errored);
  const loaded = useInboxStream((s) => s.loadedInbox);
  const space = useSpacesStore((s) =>
    s.activeSpace === null
      ? null
      : (s.spaces.find(
          ({ accountId, spaceId }) =>
            accountId === s.activeSpace?.accountId && spaceId === s.activeSpace?.spaceId,
        )?.name ?? "one Space"),
  );
  const network = useNetworksStore((s) => s.activeNetwork);
  const offline = useShellOffline();

  const rows = useAgentSessionsStore((s) => s.rows);
  const agentsLoaded = useAgentSessionsStore((s) => s.loaded);
  const agentsError = useAgentSessionsStore((s) => s.error);
  const alerts = useStore(
    publishedStore,
    (s) => s.places.find(({ id }) => id === ALERTS)?.reading.text ?? null,
  );
  const companion = useStore(
    publishedStore,
    (s) => s.places.find(({ id }) => id === COMPANION)?.reading.text ?? null,
  );

  // Coming to the map is asking again, as opening Chats is.
  useEffect(askInboxAgain, []);

  const vm = useMemo(
    () =>
      messagesVm({
        chats: chatsHere
          ? {
              rooms: [...pins, ...favourites, ...inbox],
              marked,
              read: errored ? "failed" : loaded ? "read" : "reading",
              within: [space, network].filter((name) => name !== null).join(" · ") || null,
              offline,
            }
          : null,
        agents: agentsHere
          ? { rows, read: agentsError !== null ? "failed" : agentsLoaded ? "read" : "reading" }
          : null,
        alerts,
        companion,
        go,
      }),
    [
      chatsHere,
      pins,
      favourites,
      inbox,
      marked,
      errored,
      loaded,
      space,
      network,
      offline,
      agentsHere,
      rows,
      agentsLoaded,
      agentsError,
      alerts,
      companion,
    ],
  );
  useEffect(() => publishPlace(ID, vm), [vm]);
  useEffect(() => () => publishPlace(ID, null), []);
  return agentsHere ? <AgentsHeard /> : null;
}
