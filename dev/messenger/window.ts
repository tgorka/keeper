/**
 * The messages window in the browser rig (Companion E05 S2): `messages.html?account=…&room=…`, or a
 * chat's *Open in its own window* in `bun run dev`, which opens it as a browser window. `?gone` says
 * the account is not in the room any more, `?gone=<seconds>` only that long after the page loaded.
 */
import type { InboxRoomVm, PaletteChatVm } from "@/lib/ipc/client";
import type { ConversationRoomVm } from "@/lib/ipc/gen/ConversationRoomVm";
import type { MessagesPageVm } from "@/lib/ipc/gen/MessagesPageVm";
import type { Handlers } from "./shape";

const ACCOUNT = "01J8ACCOUNTMOCKAAAAAAAAAAA";
const ANA = "@ana:example.org";
const MINUTE = 60_000;

/** The page of the messages window: another page's palette is the mock shell's own. */
const HERE = typeof location !== "undefined" && location.pathname.endsWith("/messages.html");
const query = new URLSearchParams(typeof location === "undefined" ? "" : location.search);
const loadedAt = Date.now();

function row(roomId: string, displayName: string, over: Partial<InboxRoomVm> = {}): InboxRoomVm {
  return {
    accountId: ACCOUNT,
    hueIndex: 3,
    roomId,
    displayName,
    lastMessage: null,
    timestamp: loadedAt - 4 * MINUTE,
    avatarUrl: null,
    isUnread: false,
    mentionCount: 0,
    isArchived: false,
    isFavourite: false,
    isPinned: false,
    network: null,
    networkId: null,
    muteState: "none",
    ...over,
  };
}

/** Marta is the mock inbox's one chat; the others are found by their names. */
const ROOMS: InboxRoomVm[] = [
  row("!marta:example.org", "Marta"),
  row("!harbor:example.org", "Harbor project", { network: "Slack", networkId: "slack" }),
  row("!ben:example.org", "Ben Carter", { network: "Discord", networkId: "discord" }),
  row("!long:example.org", "Quarterly planning for the harbor extension and its two new piers", {
    network: "Slack",
    networkId: "slack",
  }),
];

function conversationRoom({ accountId, roomId }: Record<string, unknown>) {
  const gone = query.get("gone");
  if (gone !== null && Date.now() - loadedAt >= Number(gone) * 1000) return null;
  const room = ROOMS.find((one) => one.accountId === accountId && one.roomId === roomId);
  return room === undefined
    ? null
    : ({ accountUserId: ANA, room } satisfies ConversationRoomVm as ConversationRoomVm);
}

function chatsNamed(typed: string): PaletteChatVm[] {
  if (typed.length < 2) return [];
  const needle = typed.toLowerCase();
  return ROOMS.filter(({ displayName }) => displayName.toLowerCase().includes(needle)).map(
    ({ accountId, roomId, displayName, hueIndex, network }) => ({
      id: `${accountId}|${roomId}`,
      accountId,
      roomId,
      displayName,
      hueIndex,
      network,
      isDirect: network !== "Slack",
    }),
  );
}

/** What the window's own page asks beside the commands of its story: a chat by its name. */
const page: Handlers = {
  palette_query: ({ query: typed }) => {
    const found = chatsNamed(String(typed ?? ""));
    return {
      contacts: found.filter(({ isDirect }) => isDirect),
      chats: found.filter(({ isDirect }) => !isDirect),
      actions: [],
    };
  },
};

export const windowHandlers: Handlers = {
  messages_open: ({ accountId, roomId }) => {
    const at = new URLSearchParams({ account: String(accountId), room: String(roomId) });
    // One name, one window: the second room goes to the same.
    window.open(`/messages.html?${at}`, "keeper-messages", "popup,width=640,height=780");
    return true;
  },
  // What Rust tells the page: from the console, `keeperTells({ kind: "closeAsked" })`.
  messages_ready: ({ channel }) => {
    (window as unknown as Record<string, unknown>).keeperTells = (said: MessagesPageVm) =>
      (channel as { onmessage?: (said: MessagesPageVm) => void }).onmessage?.(said);
    return null;
  },
  messages_close_heard: () => null,
  messages_leaving: () => true,
  messages_close: () => {
    window.close();
    return null;
  },
  conversation_room: conversationRoom,
  // Silent: no other device drafts in the rig.
  room_drafts_subscribe: () => 1,
  ...(HERE ? page : {}),
};
