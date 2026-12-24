/**
 * The messages window's page (D-53; Companion E05 S2) over a core that answers as `messages_window.rs`,
 * `one_room.rs` and the messenger do: it stands at the room it was opened at, goes where it is sent,
 * says when the room is gone, keeps what was typed, and asks for nothing its list does not grant.
 */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import type { Channel } from "@tauri-apps/api/core";
import { clearMocks, mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import axe from "axe-core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { APP_CRASH_TITLE } from "@/components/app-crash-boundary";
import { FILES_NOT_ATTACHED } from "@/components/chat/composer";
import { GO_TO_CHAT, NO_SUCH_CHAT, TYPE_A_NAME } from "@/components/command-palette/go-to-chat";
import { MESSAGE_NOT_SENT, SENDING_MS } from "@/components/messages/unsent";
import {
  GONE_TITLE,
  goTo,
  hearing,
  LEAVING_MS,
  MessagesWindow,
  NO_CHAT,
  roomOf,
  UNNAMED_CHAT,
} from "@/lib/contributions/messages-window";
import type {
  ConnectionStatusBatch,
  DraftMirrorBatch,
  InboxRoomVm,
  TimelineBatch,
} from "@/lib/ipc/client";
import type { ConversationRoomVm } from "@/lib/ipc/gen/ConversationRoomVm";
import type { MessagesPageVm } from "@/lib/ipc/gen/MessagesPageVm";
import { messagesReady } from "@/lib/ipc/messenger/window";
import { openRoom } from "@/lib/open-room";
import { accountStatusStore } from "@/lib/stores/account-status";
import { attachmentsStore } from "@/lib/stores/attachments";
import { composerStore } from "@/lib/stores/composer";
import { detailStore } from "@/lib/stores/detail-ui";
import { draftsStore } from "@/lib/stores/drafts";
import { oneRoomStore } from "@/lib/stores/one-room";
import { outboxStore } from "@/lib/stores/outbox";
import { roomsStore } from "@/lib/stores/rooms";

/** Which messages window the page under test is in. */
const NUMBER = 3;

/** A part of the page that can be made to fail, as any may. */
const crash = vi.hoisted(() => ({ now: null as (() => void) | null }));
vi.mock("@/components/chat/room-links/room-links", async () => {
  const { useState } = await import("react");
  return {
    RoomLinks: () => {
      const [failed, fail] = useState(false);
      crash.now = () => fail(true);
      if (failed) throw new Error("a part of the page failed");
      return null;
    },
  };
});

const ACCOUNT = "01J8ACCOUNT";
const TEAM = { accountId: ACCOUNT, roomId: "!team:example.org" };
const BEN = { accountId: ACCOUNT, roomId: "!ben:example.org" };

const GATE = readFileSync(
  resolve(import.meta.dirname, "../../../src-tauri/crates/keeper/src/window_gate/messages.rs"),
  "utf8",
);
/** `window_gate::MESSAGES_COMMANDS`: what the window may ask for. */
const GRANTED = new Set(
  [
    ...(/const MESSAGES_COMMANDS: &\[&str\] = &\[([^\]]*)\]/.exec(GATE)?.[1] ?? "").matchAll(
      /"([a-z_]+)"/g,
    ),
  ].map(([, name]) => name),
);

function row(roomId: string, displayName: string, network: string | null): ConversationRoomVm {
  const room: InboxRoomVm = {
    accountId: ACCOUNT,
    hueIndex: 2,
    roomId,
    displayName,
    lastMessage: null,
    timestamp: null,
    avatarUrl: null,
    isUnread: false,
    mentionCount: 0,
    isArchived: false,
    isPinned: false,
    isFavourite: false,
    network,
    networkId: network?.toLowerCase() ?? null,
    muteState: "none",
  };
  return { accountUserId: "@ana:example.org", room };
}

/** What the page says of its own window, and what Rust answers to a page of another one. */
const OF_ITS_WINDOW: Record<string, unknown> = {
  messages_ready: null,
  messages_close_heard: null,
  messages_leaving: false,
  messages_close: null,
  room_drafts_subscribe: null,
};

/** The core: what it holds, what it was asked, and the streams it feeds. */
class Core {
  asked: [command: string, payload: Record<string, unknown>][] = [];
  rooms = new Map([
    [TEAM.roomId, row(TEAM.roomId, "Team", "Slack")],
    [BEN.roomId, row(BEN.roomId, "Ben Carter", null)],
  ]);
  drafts = new Map<string, string>();
  /** The drafts of the room on other devices, by the view they are asked through. */
  mirror = new Map<number, Channel<DraftMirrorBatch>>();
  timelines = new Map<number, Channel<TimelineBatch>>();
  status: Channel<ConnectionStatusBatch> | null = null;
  /** The window's page, once it listens. */
  page: Channel<MessagesPageVm> | null = null;
  /** How many rooms the page was sent to. */
  sent = 0;
  /** What was asked of Tauri itself, and not of keeper. */
  plugins: string[] = [];
  answers: Record<string, unknown> = {};
  private signedOut = false;
  private views = 0;

  of(command: string): Record<string, unknown>[] {
    return this.asked.filter(([name]) => name === command).map(([, payload]) => payload);
  }

  answer = (command: string, payload: unknown): unknown => {
    const given = (payload ?? {}) as Record<string, unknown>;
    if (command.startsWith("plugin:")) this.plugins.push(command);
    else this.asked.push([command, given]);
    if (command in this.answers) return this.answers[command];
    const roomId = String(given.roomId);
    // As Rust: what does not come from this very window is nobody's.
    if (command in OF_ITS_WINDOW && given.number !== NUMBER) return OF_ITS_WINDOW[command];
    switch (command) {
      case "messages_ready":
        this.page = given.channel as Channel<MessagesPageVm>;
        return null;
      case "messages_leaving":
        // As Rust: a page that has not heard of a room it was sent to stays.
        return given.rooms === this.sent;
      case "conversation_room":
        return this.rooms.get(roomId) ?? null;
      case "timeline_subscribe": {
        this.views += 1;
        this.timelines.set(this.views, given.channel as Channel<TimelineBatch>);
        this.says(this.views, "morning");
        return this.views;
      }
      case "room_drafts_subscribe":
        this.mirror.set(Number(given.view), given.channel as Channel<DraftMirrorBatch>);
        return null;
      case "connection_status_subscribe":
        this.status = given.channel as Channel<ConnectionStatusBatch>;
        return 7;
      case "delete_draft": {
        const own = given.own as string[] | undefined;
        const kept = this.drafts.get(roomId);
        if (kept !== undefined && own !== undefined && !own.includes(kept)) return true;
        this.drafts.delete(roomId);
        return false;
      }
      case "get_draft":
        return this.drafts.get(roomId) ?? null;
      case "set_draft":
        if (this.signedOut) throw { code: "internal", message: "no such account" };
        if (!given.whereNone || !this.drafts.has(roomId)) {
          this.drafts.set(roomId, String(given.body));
        }
        return null;
      case "palette_query": {
        const found = [...this.rooms.values()].filter(({ room }) =>
          room.displayName.toLowerCase().includes(String(given.query).toLowerCase()),
        );
        const chats = found.map(({ room }) => ({
          ...room,
          id: `${room.accountId}|${room.roomId}`,
          isDirect: false,
        }));
        return { contacts: [], chats, actions: [] };
      }
      default:
        return command.endsWith("subscribe") || command.startsWith("subscribe_") ? 1 : null;
    }
  };

  /** Tell the page, as `messages_window.rs` does. */
  tells(said: MessagesPageVm) {
    if (said.kind === "room") this.sent += 1;
    act(() => this.page?.onmessage(said));
  }

  /** The account signs out: its rooms and drafts are deleted, none is written after, and it is told. */
  signsOut() {
    this.rooms.clear();
    this.drafts.clear();
    this.signedOut = true;
    this.tells({ kind: "accountEnded", accountId: ACCOUNT });
  }

  /** The names of what was asked for, in its order. */
  names(): string[] {
    return this.asked.map(([name]) => name);
  }

  closed(): boolean {
    return this.of("messages_close").some(({ number }) => number === NUMBER);
  }

  /** `command` answers when the test says. */
  holds(command: string) {
    let settle = { ok: (_value: unknown) => {}, refuse: (_raw: unknown) => {} };
    this.answers[command] = new Promise((ok, refuse) => {
      settle = { ok, refuse };
    });
    return {
      answers: (value: unknown) => act(async () => settle.ok(value)),
      refuses: (raw: unknown) => act(async () => settle.refuse(raw)),
    };
  }

  /** One message arrives in `view`. */
  says(view: number, body: string) {
    this.timelines.get(view)?.onmessage({
      ops: [
        {
          op: "reset",
          items: [
            {
              kind: "message",
              key: `v${view}-${body}`,
              sender: "@ben:example.org",
              senderDisplayName: "Ben",
              body,
              timestamp: 1,
              isOwn: false,
              sendState: null,
              isEdited: false,
              reply: null,
              reactions: [],
              media: null,
              readers: [],
            },
          ],
        },
      ],
      pagination: { state: "idle", hitStart: true },
    });
  }
}

let core: Core;

beforeEach(() => {
  core = new Core();
  mockWindows("messages");
  // No event of Tauri's is mocked: the page has none (`capabilities/messages.json`).
  mockIPC(core.answer);
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
  roomsStore.getState().selectRoom(null);
  composerStore.getState().clear();
  // A send one test never answered is none of the next one's: there the page is gone.
  composerStore.setState({ submitting: null });
  draftsStore.getState().clear();
  outboxStore.getState().clear();
  attachmentsStore.getState().clear();
  detailStore.getState().closeDetail();
  oneRoomStore.setState({ one: null, here: null });
  clearMocks();
  window.history.replaceState(null, "", "/");
});

/** The window as Rust opens it at `room`, once its chat can be written in. */
async function opened(room = TEAM) {
  window.history.replaceState(null, "", `/messages.html?window=${NUMBER}`);
  void goTo(room);
  const page = render(<MessagesWindow />);
  await messagesReady(hearing(page.unmount));
  await field();
  return page;
}

const roomSaid = ({ accountId, roomId }: typeof TEAM): MessagesPageVm => ({
  kind: "room",
  accountId,
  roomId,
});

/** Press `name` in the question that stands. */
async function press(name: string) {
  const ask = await screen.findByRole("alertdialog");
  fireEvent.click(within(ask).getByRole("button", { name }));
}

const PLAN: MessagesPageVm = { kind: "dropped", paths: ["/home/ana/plan.pdf"], x: 9, y: 9 };
const tray = () => attachmentsStore.getState().pending.map(({ filename }) => filename);

/** The message field, once it takes text. */
async function field(): Promise<HTMLTextAreaElement> {
  return await waitFor(() => {
    const at = screen.getByRole<HTMLTextAreaElement>("textbox", { name: /message/i });
    expect(at).toBeEnabled();
    return at;
  });
}

const head = () => within(screen.getByRole("banner"));
const nameOf = (name: string) => screen.findByRole("heading", { level: 1, name: new RegExp(name) });

describe("the room it shows", () => {
  it("reads its room from the address, and only a whole one", () => {
    const at = new URLSearchParams({ account: ACCOUNT, room: "!a/b?c#d:h" });
    expect(roomOf(`?${at}`)).toEqual({ accountId: ACCOUNT, roomId: "!a/b?c#d:h" });
    for (const search of ["", "?account=a", "?room=!r:h", "?account=&room=!r:h"]) {
      expect(roomOf(search), search).toBeNull();
    }
  });

  it("names the room, its network and the account, and the room in its title and address", async () => {
    await opened();
    expect(await nameOf("Team")).toBeInTheDocument();
    expect(head().getByText("Slack")).toBeInTheDocument();
    expect(head().getByText("@ana:example.org")).toBeInTheDocument();
    expect(document.title).toBe("keeper · Team");
    expect(roomOf(window.location.search)).toEqual(TEAM);
    expect(await field()).toHaveFocus();
    // A page that loads again is in the same window still.
    expect(new URLSearchParams(window.location.search).get("window")).toBe(String(NUMBER));
    // A room no bridge made says so too.
    act(() => void goTo(BEN));
    expect(await nameOf("Ben Carter")).toBeInTheDocument();
    expect(head().getByText("Matrix")).toBeInTheDocument();
  });

  it("goes where Rust sends it, keeps what was typed, and is one view at a time", async () => {
    await opened();
    fireEvent.change(await field(), { target: { value: "half a sentence" } });
    core.tells(roomSaid(BEN));
    expect(await nameOf("Ben Carter")).toBeInTheDocument();
    await waitFor(() => expect(document.title).toBe("keeper · Ben Carter"));
    expect(core.drafts.get(TEAM.roomId)).toBe("half a sentence");
    expect(core.of("timeline_unsubscribe")).toHaveLength(1);
    expect(await field()).toHaveValue("");

    core.tells(roomSaid(TEAM));
    await waitFor(async () => expect(await field()).toHaveValue("half a sentence"));
    // Whatever opens a room from inside this window opens it here.
    act(() => openRoom(BEN));
    expect(await nameOf("Ben Carter")).toBeInTheDocument();
    expect(core.of("messages_open")).toEqual([]);
  });

  it("goes to another chat by its name, with the keyboard alone", async () => {
    await opened();
    fireEvent.keyDown(await field(), { key: "k", ctrlKey: true });
    const search = await screen.findByRole("combobox");
    expect(search).toHaveFocus();
    expect(screen.getByText(TYPE_A_NAME)).toBeInTheDocument();
    fireEvent.change(search, { target: { value: "b" } });
    fireEvent.change(search, { target: { value: "nobody" } });
    expect(await screen.findByText(NO_SUCH_CHAT)).toBeInTheDocument();
    fireEvent.change(search, { target: { value: "ben" } });
    expect(await screen.findByRole("option", { name: /Ben Carter/ })).toBeInTheDocument();
    expect(core.of("palette_query").map(({ query }) => query)).toEqual(["nobody", "ben"]);
    // What was found is the answer to that text alone: Enter on other text opens nothing.
    const answers = core.holds("palette_query");
    fireEvent.change(search, { target: { value: "bena" } });
    expect(screen.queryByRole("option")).not.toBeInTheDocument();
    fireEvent.keyDown(search, { key: "Enter" });
    await waitFor(() => expect(core.of("palette_query")).toHaveLength(3));
    fireEvent.keyDown(search, { key: "Enter" });
    expect(await nameOf("Team")).toBeInTheDocument();
    await answers.answers({ contacts: [], chats: [], actions: [] });
    delete core.answers.palette_query;
    fireEvent.change(search, { target: { value: "ben" } });
    expect(await screen.findByRole("option", { name: /Ben Carter/ })).toBeInTheDocument();
    fireEvent.keyDown(search, { key: "Enter" });
    expect(await nameOf("Ben Carter")).toBeInTheDocument();
    await waitFor(() => expect(screen.queryByRole("combobox")).not.toBeInTheDocument());
    await waitFor(async () => expect(await field()).toHaveFocus());
  });

  it("looks for a chat anew each time", async () => {
    await opened();
    fireEvent.keyDown(await field(), { key: "k", ctrlKey: true });
    fireEvent.change(await screen.findByRole("combobox"), { target: { value: "ben" } });
    expect(await screen.findByRole("option", { name: /Ben Carter/ })).toBeInTheDocument();
    fireEvent.keyDown(screen.getByRole("combobox"), { key: "k", ctrlKey: true });
    await waitFor(() => expect(screen.queryByRole("combobox")).not.toBeInTheDocument());

    // Opened again, the same text has no answer yet: what was found before may be gone.
    core.holds("palette_query");
    fireEvent.keyDown(window, { key: "k", ctrlKey: true });
    const search = await screen.findByRole("combobox");
    expect(search).toHaveValue("");
    fireEvent.change(search, { target: { value: "ben" } });
    expect(screen.queryByRole("option")).not.toBeInTheDocument();
    fireEvent.keyDown(search, { key: "Enter" });
    expect(await nameOf("Team")).toBeInTheDocument();
  });

  it("reads its row again when the room moves or the window comes forward", async () => {
    await opened();
    await nameOf("Team");
    const before = core.of("conversation_room").length;
    core.rooms.set(TEAM.roomId, row(TEAM.roomId, "Crew", "Slack"));
    act(() => core.says(1, "renamed"));
    expect(await nameOf("Crew")).toBeInTheDocument();
    expect(core.of("conversation_room")).toHaveLength(before + 1);
    core.rooms.set(TEAM.roomId, row(TEAM.roomId, "Harbor", "Slack"));
    fireEvent.focus(window);
    expect(await nameOf("Harbor")).toBeInTheDocument();
    expect(document.title).toBe("keeper · Harbor");
  });
});

describe("its account", () => {
  it("is followed while the chat is open, so what waits for the connection says so", async () => {
    const page = await opened();
    await waitFor(() => expect(core.status).not.toBeNull());
    act(() => core.status?.onmessage({ status: "offline" }));
    expect(accountStatusStore.getState().statuses[ACCOUNT]).toBe("offline");
    // Another chat of the same account is the same connection.
    act(() => void goTo(BEN));
    await nameOf("Ben Carter");
    expect(core.of("connection_status_subscribe")).toHaveLength(1);
    page.unmount();
    expect(core.of("connection_status_unsubscribe")).toEqual([
      { accountId: ACCOUNT, subscriptionId: 7 },
    ]);
    expect(accountStatusStore.getState().statuses).toEqual({});
  });
});

describe("a room that is gone", () => {
  /** Nothing in the window says whose chat it was, or what was written in it. */
  async function saysNothingOfIt() {
    expect(await screen.findByText(GONE_TITLE)).toBeInTheDocument();
    expect(screen.queryByRole("textbox")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Toggle detail panel" })).not.toBeInTheDocument();
    expect(await nameOf(UNNAMED_CHAT)).toBeInTheDocument();
    expect(document.body).not.toHaveTextContent(/Team|Slack|@ana|not sent|plan\.pdf/);
    expect(document.title).toBe("keeper");
    await waitFor(() => expect(draftsStore.getState().keys.size).toBe(0));
    expect(draftsStore.getState().remote.size).toBe(0);
    expect(tray()).toEqual([]);
  }

  it("with its account leaves nothing here, and nothing is written of it again", async () => {
    await opened();
    await nameOf("Team");
    core.tells(PLAN);
    act(() => draftsStore.getState().applyRemote(ACCOUNT, BEN.roomId, "from the phone", 1));
    // Typed this moment: the composer saves it as it goes, after the sign-out deleted the drafts.
    fireEvent.change(await field(), { target: { value: "not sent" } });
    core.signsOut();
    await saysNothingOfIt();
    expect(core.names()).toContain("set_draft");
    expect([...core.drafts]).toEqual([]);
  });

  it("with its account goes at once, also when nothing followed it yet or was still asked", async () => {
    core.holds("room_drafts_subscribe");
    await opened();
    await nameOf("Team");
    // The row is asked for once more, and the answer is of before the sign-out and comes after it.
    const row = core.rooms.get(TEAM.roomId);
    const reads = core.holds("conversation_room");
    fireEvent.focus(window);
    delete core.answers.conversation_room;
    core.signsOut();
    await saysNothingOfIt();
    const shown = vi.fn();
    const unhear = oneRoomStore.subscribe(({ one, here }) => {
      if (one !== null || here) shown();
    });
    await reads.answers(row);
    unhear();
    expect(shown).not.toHaveBeenCalled();
    await saysNothingOfIt();
  });

  it("without its account's end is another account's business", async () => {
    await opened();
    await nameOf("Team");
    core.tells({ kind: "accountEnded", accountId: "01J8ANOTHER" });
    await act(async () => {});
    expect(await nameOf("Team")).toBeInTheDocument();
  });

  it("is read again once it is followed, for what happened before that nobody said", async () => {
    const follows = core.holds("room_drafts_subscribe");
    await opened();
    await nameOf("Team");
    core.rooms.delete(TEAM.roomId);
    await follows.answers(null);
    expect(await screen.findByText(GONE_TITLE)).toBeInTheDocument();
  });

  it("says so and offers no composer, and comes back with what was written there", async () => {
    await opened();
    await nameOf("Team");
    fireEvent.change(await field(), { target: { value: "not sent" } });
    await waitFor(() => expect(core.drafts.get(TEAM.roomId)).toBe("not sent"));
    const team = core.rooms.get(TEAM.roomId);
    core.rooms.delete(TEAM.roomId);
    core.tells({ kind: "roomEnded" });
    await saysNothingOfIt();

    fireEvent.click(screen.getByRole("button", { name: GO_TO_CHAT }));
    fireEvent.change(await screen.findByRole("combobox"), { target: { value: "ben" } });
    fireEvent.click(await screen.findByRole("option", { name: /Ben Carter/ }));
    expect(await nameOf("Ben Carter")).toBeInTheDocument();
    await field();

    // The person is in it again: its account was here all along, and so was the draft.
    act(() => void goTo(TEAM));
    expect(await screen.findByText(GONE_TITLE)).toBeInTheDocument();
    if (team !== undefined) core.rooms.set(TEAM.roomId, team);
    fireEvent.focus(window);
    expect(await field()).toHaveValue("not sent");
    // Its account has another connection by now: followed for each time the chat was here.
    expect(core.of("connection_status_subscribe").length).toBe(
      core.of("connection_status_unsubscribe").length + 1,
    );
    expect(core.of("connection_status_subscribe").length).toBeGreaterThan(1);
  });

  it("never offers one for a room that was not there to begin with, nor for none", async () => {
    core.rooms.clear();
    void goTo(TEAM);
    render(<MessagesWindow />);
    expect(await screen.findByText(GONE_TITLE)).toBeInTheDocument();
    expect(screen.queryByRole("textbox")).not.toBeInTheDocument();
    act(() => roomsStore.getState().selectRoom(null));
    expect(await screen.findByText(NO_CHAT)).toBeInTheDocument();
  });
});

describe("what was typed", () => {
  it("is in Rust as it is typed, so nothing waits for it when the window or keeper goes", async () => {
    await opened();
    const at = await field();
    fireEvent.change(at, { target: { value: "k" } });
    // Before anything else could happen: a window that is ended now has it.
    expect(core.drafts.get(TEAM.roomId)).toBe("k");
    // One write at a time: what is typed while Rust is at it follows, the last of it alone.
    const writes = core.holds("set_draft");
    await act(async () => {});
    for (const value of ["ke", "kee", "keep"]) fireEvent.change(at, { target: { value } });
    expect(core.of("set_draft").map(({ body }) => body)).toEqual(["k", "ke"]);
    delete core.answers.set_draft;
    await writes.answers(null);
    expect(core.of("set_draft").map(({ body }) => body)).toEqual(["k", "ke", "keep"]);
    expect(core.drafts.get(TEAM.roomId)).toBe("keep");
  });

  it("is all handed over before the window closes, the last change too", async () => {
    await opened();
    const at = await field();
    fireEvent.change(at, { target: { value: "a" } });
    const writes = core.holds("set_draft");
    await act(async () => {});
    for (const value of ["ab", "abc"]) fireEvent.change(at, { target: { value } });
    core.tells({ kind: "closeAsked" });
    await waitFor(() => expect(core.names()).toContain("timeline_unsubscribe"));
    await act(async () => {});
    expect(core.closed()).toBe(false);
    delete core.answers.set_draft;
    await writes.answers(null);
    await waitFor(() => expect(core.closed()).toBe(true));
    expect(core.drafts.get(TEAM.roomId)).toBe("abc");
  });

  it("survives closing the window right after a keystroke", async () => {
    await opened();
    fireEvent.change(await field(), { target: { value: "before it closes" } });
    core.tells({ kind: "closeAsked" });
    await waitFor(() => expect(core.closed()).toBe(true));
    expect(core.drafts.get(TEAM.roomId)).toBe("before it closes");
    // keeper knew first that this window opens no more chats, and the window closes last. Nobody had to
    // be asked, so keeper was not told to wait.
    const names = core.names();
    const last = (name: string) => names.lastIndexOf(name);
    expect(last("messages_leaving")).toBeLessThan(last("timeline_unsubscribe"));
    expect(last("messages_close")).toBe(names.length - 1);
    expect(names).not.toContain("messages_close_heard");
  });

  it("is saved again when a message sent from the main window took the row away", async () => {
    await opened();
    fireEvent.change(await field(), { target: { value: "a long answer" } });
    await waitFor(() => expect(core.drafts.get(TEAM.roomId)).toBe("a long answer"));
    // "ok" typed in the main window replaces the one row, and its Send empties it.
    core.drafts.delete(TEAM.roomId);
    act(() => void goTo(BEN));
    await nameOf("Ben Carter");
    await waitFor(() => expect(core.drafts.get(TEAM.roomId)).toBe("a long answer"));

    // Other text that is in the row by then stays in it.
    fireEvent.change(await field(), { target: { value: "to Ben" } });
    await waitFor(() => expect(core.drafts.get(BEN.roomId)).toBe("to Ben"));
    core.drafts.set(BEN.roomId, "typed in the main window");
    act(() => void goTo(TEAM));
    await waitFor(async () => expect(await field()).toHaveValue("a long answer"));
    expect(core.drafts.get(BEN.roomId)).toBe("typed in the main window");

    // And the same when the window closes.
    fireEvent.change(await field(), { target: { value: "a longer answer" } });
    await waitFor(() => expect(core.drafts.get(TEAM.roomId)).toBe("a longer answer"));
    core.drafts.delete(TEAM.roomId);
    core.tells({ kind: "closeAsked" });
    await waitFor(() => expect(core.closed()).toBe(true));
    expect(core.drafts.get(TEAM.roomId)).toBe("a longer answer");
  });

  it("is not made of text that was only read, or that was sent", async () => {
    core.drafts.set(TEAM.roomId, "typed in the main window");
    await opened();
    await waitFor(async () => expect(await field()).toHaveValue("typed in the main window"));
    // Sent from there: here it only stood.
    core.drafts.delete(TEAM.roomId);
    act(() => void goTo(BEN));
    await nameOf("Ben Carter");
    fireEvent.change(await field(), { target: { value: "sent from here" } });
    fireEvent.keyDown(await field(), { key: "Enter" });
    await waitFor(() => expect(core.of("send_text")).toHaveLength(1));
    await waitFor(async () => expect(await field()).toHaveValue(""));
    core.tells({ kind: "closeAsked" });
    await waitFor(() => expect(core.closed()).toBe(true));
    expect([...core.drafts]).toEqual([]);
  });

  it.each([
    "sent",
    "emptied",
  ])("leaves the row before the window closes once it was %s", async (how) => {
    await opened();
    const at = await field();
    fireEvent.change(at, { target: { value: "said and done" } });
    await waitFor(() => expect(core.drafts.get(TEAM.roomId)).toBe("said and done"));
    const deletes = core.holds("delete_draft");
    if (how === "sent") {
      fireEvent.keyDown(at, { key: "Enter" });
      await waitFor(() => expect(at).toHaveValue(""));
    } else {
      fireEvent.change(at, { target: { value: "" } });
    }
    core.tells({ kind: "closeAsked" });
    await waitFor(() => expect(core.names()).toContain("messages_leaving"));
    await act(async () => {});
    expect(core.closed()).toBe(false);
    // Of what this window wrote there alone: the main window may have written since.
    expect(core.of("delete_draft").pop()?.own).toContain("said and done");
    await deletes.answers(false);
    await waitFor(() => expect(core.closed()).toBe(true));
  });

  it("is put back for a chat that was left, whatever is still being read as the window closes", async () => {
    await opened();
    fireEvent.change(await field(), { target: { value: "half a sentence" } });
    expect(core.drafts.get(TEAM.roomId)).toBe("half a sentence");
    await act(async () => {});
    // A message sent in the main window took the row away, and from here on no read is answered.
    core.drafts.clear();
    core.holds("get_draft");
    core.tells(roomSaid(BEN));
    await nameOf("Ben Carter");
    expect(core.drafts.get(TEAM.roomId)).toBe("half a sentence");
    core.tells({ kind: "closeAsked" });
    await waitFor(() => expect(core.closed()).toBe(true));
    expect([...core.drafts]).toEqual([[TEAM.roomId, "half a sentence"]]);
  });

  it("is not replaced by the chat's draft that is read late", async () => {
    core.drafts.set(TEAM.roomId, "from before");
    const reads = core.holds("get_draft");
    await opened();
    fireEvent.change(await field(), { target: { value: "typed first" } });
    await reads.answers("from before");
    expect(await field()).toHaveValue("typed first");
    expect(core.drafts.get(TEAM.roomId)).toBe("typed first");
  });

  it("is never replaced by what was typed elsewhere", async () => {
    await opened();
    fireEvent.change(await field(), { target: { value: "mine" } });
    // The main window's composer saves the same row, and another device writes its own.
    core.drafts.set(TEAM.roomId, "from the main window");
    await waitFor(() => expect(core.mirror.has(1)).toBe(true));
    act(() => core.mirror.get(1)?.onmessage({ ...TEAM, body: "from the phone", updatedTs: 2 }));
    fireEvent.focus(window);
    expect(await screen.findByText(/from the phone|another device/i)).toBeInTheDocument();
    expect(await field()).toHaveValue("mine");
  });
});

describe("files that were not sent", () => {
  it("are asked about before the window goes to another chat", async () => {
    await opened();
    await nameOf("Team");
    core.tells(PLAN);
    expect(await screen.findByText("plan.pdf")).toBeInTheDocument();
    core.tells(roomSaid(BEN));
    expect(await screen.findByRole("alertdialog")).toHaveTextContent(/without sending the files/);
    await press("Stay");
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    expect(await nameOf("Team")).toBeInTheDocument();
    expect(tray()).toEqual(["plan.pdf"]);

    // From inside the window it is the same.
    act(() => openRoom(BEN));
    await press("Go there");
    expect(await nameOf("Ben Carter")).toBeInTheDocument();
    await waitFor(() => expect(tray()).toEqual([]));
  });

  it("are asked about before the window closes", async () => {
    await opened();
    core.tells(PLAN);
    core.tells({ kind: "closeAsked" });
    await press("Stay");
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    expect(core.names()).not.toContain("messages_leaving");
    core.tells({ kind: "closeAsked" });
    await press("Close");
    await waitFor(() => expect(core.closed()).toBe(true));
  });

  it("are asked about once: the newest wish is the one that stands", async () => {
    await opened();
    core.tells(PLAN);
    core.tells(roomSaid(BEN));
    await screen.findByRole("alertdialog", { name: /Go to the other chat/ });
    core.tells({ kind: "closeAsked" });
    await screen.findByRole("alertdialog", { name: /Close without/ });
    // The last of them went out meanwhile: nothing is lost any more, and the question goes.
    act(() => attachmentsStore.getState().clear());
    await waitFor(() => expect(core.closed()).toBe(true));
    expect(roomsStore.getState().selected).toEqual(TEAM);
  });

  it("are not asked about any more when the person asks for the chat that is open", async () => {
    await opened();
    core.tells(PLAN);
    core.tells(roomSaid(BEN));
    await screen.findByRole("alertdialog", { name: /Go to the other chat/ });
    core.tells(roomSaid(TEAM));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    expect(await nameOf("Team")).toBeInTheDocument();
    expect(tray()).toEqual(["plan.pdf"]);
  });

  it("chosen for a chat that was left meanwhile are attached to none", async () => {
    await opened();
    const picker = core.holds("attachment_pick");
    fireEvent.click(await screen.findByRole("button", { name: "Attach file" }));
    core.tells(roomSaid(BEN));
    await nameOf("Ben Carter");
    await field();
    await picker.answers(["/home/ana/for-the-team.pdf"]);
    expect(await screen.findByText(FILES_NOT_ATTACHED)).toBeInTheDocument();
    expect(tray()).toEqual([]);
  });

  it("still being read when their chat is left are attached to none", async () => {
    await opened();
    let read: (bytes: ArrayBuffer) => void = () => {};
    const file = new File(["x"], "screen.png", { type: "image/png" });
    file.arrayBuffer = () =>
      new Promise((ok) => {
        read = ok;
      });
    fireEvent.paste(await field(), {
      clipboardData: { items: [{ kind: "file", type: "image/png", getAsFile: () => file }] },
    });
    expect(await screen.findByLabelText("Files being read")).toBeInTheDocument();
    core.tells(roomSaid(BEN));
    await press("Go there");
    await nameOf("Ben Carter");
    await field();
    await act(async () => read(new ArrayBuffer(1)));
    expect(tray()).toEqual([]);
    expect(attachmentsStore.getState().reading).toBe(0);
  });
});

describe("closing", () => {
  it("says at once that it heard, and is one act however often it is asked", async () => {
    await opened();
    const at = await field();
    fireEvent.change(at, { target: { value: "on its way" } });
    core.holds("send_text");
    fireEvent.keyDown(at, { key: "Enter" });
    vi.useFakeTimers({ shouldAdvanceTime: true });
    core.tells({ kind: "closeAsked" });
    expect(core.of("messages_close_heard")).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(SENDING_MS - 500);
    // Asked again it is heard again, and the wait goes on as it was.
    core.tells({ kind: "closeAsked" });
    expect(core.of("messages_close_heard")).toHaveLength(2);
    await vi.advanceTimersByTimeAsync(600);
    expect(screen.getByRole("alertdialog")).toHaveTextContent(/cannot say yet whether it went/);
    // Nor does the question go for it.
    core.tells({ kind: "closeAsked" });
    await vi.advanceTimersByTimeAsync(100);
    expect(screen.getAllByRole("alertdialog")).toHaveLength(1);
    await press("Close");
    await waitFor(() => expect(core.closed()).toBe(true));
    expect(core.of("messages_close")).toHaveLength(1);
  });

  it("asks nothing where nobody would see it: the page crashed", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    await opened();
    fireEvent.change(await field(), { target: { value: "before it crashed" } });
    core.tells(PLAN);
    act(() => crash.now?.());
    expect(await screen.findByText(APP_CRASH_TITLE)).toBeInTheDocument();
    core.tells({ kind: "closeAsked" });
    await waitFor(() => expect(core.closed()).toBe(true));
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(core.drafts.get(TEAM.roomId)).toBe("before it crashed");
  });

  it("does not wait on a question when the page crashes under it", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    await opened();
    core.tells(PLAN);
    core.tells({ kind: "closeAsked" });
    await screen.findByRole("alertdialog");
    act(() => crash.now?.());
    await waitFor(() => expect(core.closed()).toBe(true));
  });

  it("is asked again of a page that was taken down already, and closes", async () => {
    await opened();
    core.tells(PLAN);
    const closes = core.holds("messages_close");
    core.tells({ kind: "closeAsked" });
    await press("Close");
    await waitFor(() => expect(core.of("messages_close")).toHaveLength(1));
    await closes.refuses({ code: "internal", message: "not closed" });
    // The tray still has the file, and there is no page to ask in any more.
    core.tells({ kind: "closeAsked" });
    await waitFor(() => expect(core.of("messages_close")).toHaveLength(2));
  });

  it("goes on keeper's yes alone, and is free for the next close when no answer comes", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    await opened();
    await nameOf("Team");
    core.holds("messages_leaving");
    vi.useFakeTimers({ shouldAdvanceTime: true });
    core.tells({ kind: "closeAsked" });
    await vi.advanceTimersByTimeAsync(LEAVING_MS - 200);
    // Closed again meanwhile. That keeper is not told to wait, so it ends the window if none answers.
    core.tells({ kind: "closeAsked" });
    expect(core.of("messages_leaving")).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(400);
    expect(core.closed()).toBe(false);
    expect(core.names()).not.toContain("messages_close_heard");

    // The next close asks anew. A failure is no yes either, but it is an answer: the window stays.
    const leaving = core.holds("messages_leaving");
    core.tells({ kind: "closeAsked" });
    await leaving.refuses({ code: "internal", message: "no" });
    expect(core.of("messages_leaving")).toHaveLength(2);
    expect(core.of("messages_close_heard")).toHaveLength(1);
    expect(await field()).toBeEnabled();
    expect(core.closed()).toBe(false);
    delete core.answers.messages_leaving;
    core.tells({ kind: "closeAsked" });
    await waitFor(() => expect(core.closed()).toBe(true));
  });

  it("is given up for a chat that comes right after it", async () => {
    await opened();
    await nameOf("Team");
    // Both are heard in one turn: the person closed the window, and then asked for a chat.
    core.tells({ kind: "closeAsked" });
    core.tells(roomSaid(BEN));
    expect(await nameOf("Ben Carter")).toBeInTheDocument();
    await waitFor(() => expect(core.of("messages_leaving")).toHaveLength(1));
    // The page says how many it had heard of when it was closed, and keeper knows of one more.
    expect(core.of("messages_leaving")[0]?.rooms).toBe(0);
    await act(async () => {});
    expect(core.closed()).toBe(false);
    // It stays, and keeper is told so.
    expect(core.of("messages_close_heard")).toHaveLength(1);
    expect(await field()).toBeEnabled();
  });

  it("is asked anew after the person went to another chat, also while a message is sent", async () => {
    await opened();
    const at = await field();
    fireEvent.change(at, { target: { value: "on its way" } });
    const sends = core.holds("send_text");
    fireEvent.keyDown(at, { key: "Enter" });
    await waitFor(() => expect(core.of("send_text")).toHaveLength(1));
    core.tells({ kind: "closeAsked" });
    // This ends the closing that waits for the message, and the next one is one of its own.
    core.tells(roomSaid(BEN));
    await nameOf("Ben Carter");
    core.tells({ kind: "closeAsked" });
    await sends.answers(null);
    await waitFor(() => expect(core.closed()).toBe(true));
    expect(core.of("messages_leaving").map(({ rooms }) => rooms)).toEqual([1]);
  });

  it("gives way to a chat asked for before keeper let the window go", async () => {
    await opened();
    await nameOf("Team");
    // Sent on its way as the page asks to leave: it has not heard of it yet.
    core.sent += 1;
    core.tells({ kind: "closeAsked" });
    await waitFor(() => expect(core.of("messages_leaving")).toHaveLength(1));
    await act(async () => {});
    core.sent -= 1;
    core.tells(roomSaid(BEN));
    expect(await nameOf("Ben Carter")).toBeInTheDocument();
    expect(core.closed()).toBe(false);
    core.tells({ kind: "closeAsked" });
    await waitFor(() => expect(core.closed()).toBe(true));
    expect(core.of("messages_leaving").map(({ rooms }) => rooms)).toEqual([0, 1]);
  });
});

describe("a message still being sent", () => {
  /** Text that is saved, then sent, while keeper has not said yet whether it went. */
  async function sending() {
    await opened();
    const at = await field();
    fireEvent.change(at, { target: { value: "on its way" } });
    await waitFor(() => expect(core.drafts.get(TEAM.roomId)).toBe("on its way"));
    const sends = core.holds("send_text");
    fireEvent.keyDown(at, { key: "Enter" });
    await waitFor(() => expect(core.of("send_text")).toHaveLength(1));
    return sends;
  }
  const REFUSED = { code: "sendFailed", message: "no", accountId: null, retriable: true };

  it("is waited for when the window closes, and leaves no draft when it went", async () => {
    const sends = await sending();
    core.tells({ kind: "closeAsked" });
    await act(async () => {});
    expect(core.names()).not.toContain("messages_leaving");
    await sends.answers(null);
    await waitFor(() => expect(core.closed()).toBe(true));
    expect([...core.drafts]).toEqual([]);
  });

  it("keeps the window open when it fails, with its text and the reason", async () => {
    const sends = await sending();
    core.tells({ kind: "closeAsked" });
    await sends.refuses(REFUSED);
    expect(await screen.findByText(/couldn.t send/i)).toBeInTheDocument();
    expect(await field()).toHaveValue("on its way");
    expect(core.names()).not.toContain("messages_leaving");
    // Asked again, nothing is under way: it closes, and the text is a draft.
    core.tells({ kind: "closeAsked" });
    await waitFor(() => expect(core.closed()).toBe(true));
    expect(core.drafts.get(TEAM.roomId)).toBe("on its way");
  });

  it("is the person's to decide when keeper does not say in time", async () => {
    const sends = await sending();
    vi.useFakeTimers({ shouldAdvanceTime: true });
    core.tells({ kind: "closeAsked" });
    await vi.advanceTimersByTimeAsync(SENDING_MS - 200);
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    await vi.advanceTimersByTimeAsync(400);
    expect(screen.getByRole("alertdialog")).toHaveTextContent(/cannot say yet whether it went/);
    expect(core.closed()).toBe(false);
    // It went after all: nothing is left to ask, and what was sent is no draft.
    await sends.answers(null);
    await waitFor(() => expect(core.closed()).toBe(true));
    expect([...core.drafts]).toEqual([]);
  });

  it("is kept as a draft when the person closes without knowing", async () => {
    await sending();
    core.drafts.clear();
    vi.useFakeTimers({ shouldAdvanceTime: true });
    core.tells({ kind: "closeAsked" });
    await vi.advanceTimersByTimeAsync(SENDING_MS + 100);
    await press("Close");
    await waitFor(() => expect(core.closed()).toBe(true));
    expect(core.drafts.get(TEAM.roomId)).toBe("on its way");
  });

  it("does not hold a move to another chat, and is no draft there if it went", async () => {
    const sends = await sending();
    // Sent within a moment of its last keystroke, it was in no row yet.
    core.drafts.clear();
    core.tells(roomSaid(BEN));
    await nameOf("Ben Carter");
    // Nobody knows yet: it is kept, and goes from there when it went.
    await waitFor(() => expect(core.drafts.get(TEAM.roomId)).toBe("on its way"));
    await sends.answers(null);
    await waitFor(() => expect([...core.drafts]).toEqual([]));
  });

  it("is said when it failed after its chat was left, and its text waits there", async () => {
    const sends = await sending();
    core.drafts.clear();
    core.tells(roomSaid(BEN));
    await nameOf("Ben Carter");
    await sends.refuses(REFUSED);
    expect(await screen.findByText(MESSAGE_NOT_SENT)).toBeInTheDocument();
    await waitFor(() => expect(core.drafts.get(TEAM.roomId)).toBe("on its way"));
  });
});

describe("its limits", () => {
  it("sends on Enter however narrow it is, through its own view", async () => {
    vi.spyOn(window, "matchMedia").mockImplementation(
      (media) =>
        ({
          matches: 360 <= Number(/max-width: (\d+)px/.exec(media)?.[1] ?? 0),
          media,
          addEventListener: () => {},
          removeEventListener: () => {},
        }) as unknown as MediaQueryList,
    );
    await opened();
    const at = await field();
    fireEvent.change(at, { target: { value: "on my way" } });
    fireEvent.keyDown(at, { key: "Enter" });
    await waitFor(() =>
      expect(core.of("send_text")).toEqual([
        expect.objectContaining({ ...TEAM, view: 1, body: "on my way" }),
      ]),
    );
  });

  it("asks for nothing that window_gate does not grant it", async () => {
    expect(GRANTED.size).toBeGreaterThan(40);
    await opened();
    await nameOf("Team");
    fireEvent.click(screen.getByRole("button", { name: "Toggle detail panel" }));
    expect(await screen.findByRole("complementary", { name: "Details" })).toBeInTheDocument();
    await waitFor(() => expect(core.of("room_drafts_subscribe")).toHaveLength(1));
    core.tells(roomSaid(BEN));
    await nameOf("Ben Carter");
    core.tells({ kind: "closeAsked" });
    await waitFor(() => expect(core.closed()).toBe(true));
    const asked = new Set(core.names());
    expect([...asked].filter((name) => !GRANTED.has(name))).toEqual([]);
    expect(asked).toContain("conversation_room");
    // And of Tauri itself nothing: its window and event commands reach other windows.
    expect(core.plugins).toEqual([]);
  });

  it("opens a web link in the browser once its address was read, and stays where it is", async () => {
    await opened();
    const link = document.createElement("a");
    link.href = "https://example.org/survey";
    link.textContent = "the survey";
    document.body.append(link);
    try {
      expect(fireEvent.click(link)).toBe(false);
      const ask = await screen.findByRole("alertdialog");
      expect(within(ask).getByText("https://example.org/survey")).toBeInTheDocument();
      expect(core.plugins).toEqual([]);
      fireEvent.click(within(ask).getByRole("button", { name: "Open" }));
      await waitFor(() => expect(core.plugins).toEqual(["plugin:opener|open_url"]));

      // The middle button asks for a window of its own: the same question.
      const auxclick = (button: number) =>
        fireEvent(link, new MouseEvent("auxclick", { bubbles: true, cancelable: true, button }));
      // The right button asks for a menu, and for no link.
      expect(auxclick(2)).toBe(true);
      expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
      expect(auxclick(1)).toBe(false);
      fireEvent.click(
        within(await screen.findByRole("alertdialog")).getByRole("button", { name: "Cancel" }),
      );
      expect(core.plugins).toHaveLength(1);
    } finally {
      link.remove();
    }
  });

  it("has no accessibility fault, with a chat, the search and none", async () => {
    const page = await opened();
    await nameOf("Team");
    const faults = async () => {
      // The message field is Chats' own, the same in every window: its `aria-expanded` is not judged here.
      const { violations } = await axe.run(
        { include: document.body, exclude: "textarea[aria-autocomplete]" },
        { rules: { "color-contrast": { enabled: false }, region: { enabled: false } } },
      );
      return violations.map(({ id, nodes }) => `${id}: ${nodes[0]?.html}`);
    };
    expect(await faults()).toEqual([]);
    fireEvent.click(head().getByRole("button", { name: /Team/ }));
    fireEvent.change(await screen.findByRole("combobox"), { target: { value: "ben" } });
    await screen.findByRole("option", { name: /Ben Carter/ });
    expect(await faults()).toEqual([]);
    page.unmount();
    core.rooms.clear();
    render(<MessagesWindow />);
    await screen.findByText(GONE_TITLE);
    expect(await faults()).toEqual([]);
  });
});
