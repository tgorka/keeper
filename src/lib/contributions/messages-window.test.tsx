/**
 * The messages window's page (D-52; Companion E05 S2) over a core that answers as `messages_window.rs`,
 * `one_room.rs` and the messenger do: it stands at the room it was opened at, goes where it is sent,
 * says when the room is gone, keeps what was typed, and asks for nothing its list does not grant.
 */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import type { Channel } from "@tauri-apps/api/core";
import { emit, listen } from "@tauri-apps/api/event";
import { clearMocks, mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import axe from "axe-core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { GO_TO_CHAT, NO_SUCH_CHAT, TYPE_A_NAME } from "@/components/command-palette/go-to-chat";
import {
  GONE_TITLE,
  goTo,
  MessagesWindow,
  mayClose,
  NO_CHAT,
  PUT_AWAY_MS,
  putAway,
  roomOf,
} from "@/lib/contributions/messages-window";
import type {
  ConnectionStatusBatch,
  DraftMirrorBatch,
  InboxRoomVm,
  TimelineBatch,
} from "@/lib/ipc/client";
import type { ConversationRoomVm } from "@/lib/ipc/gen/ConversationRoomVm";
import {
  MESSAGES_LEAVING_EVENT,
  MESSAGES_READY_EVENT,
  MESSAGES_ROOM_ENDED_EVENT,
  MESSAGES_ROOM_EVENT,
} from "@/lib/messages-window";
import { openRoom } from "@/lib/open-room";
import { accountStatusStore } from "@/lib/stores/account-status";
import { attachmentsStore } from "@/lib/stores/attachments";
import { composerStore } from "@/lib/stores/composer";
import { detailStore } from "@/lib/stores/detail-ui";
import { draftsStore } from "@/lib/stores/drafts";
import { oneRoomStore } from "@/lib/stores/one-room";
import { roomsStore } from "@/lib/stores/rooms";

const ACCOUNT = "01J8ACCOUNT";
const TEAM = { accountId: ACCOUNT, roomId: "!team:example.org" };
const BEN = { accountId: ACCOUNT, roomId: "!ben:example.org" };

const GATE = readFileSync(
  resolve(import.meta.dirname, "../../../src-tauri/crates/keeper/src/window_gate.rs"),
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
  answers: Record<string, unknown> = {};
  private views = 0;

  of(command: string): Record<string, unknown>[] {
    return this.asked.filter(([name]) => name === command).map(([, payload]) => payload);
  }

  answer = (command: string, payload: unknown): unknown => {
    const given = (payload ?? {}) as Record<string, unknown>;
    if (!command.startsWith("plugin:")) this.asked.push([command, given]);
    if (command in this.answers) return this.answers[command];
    const roomId = String(given.roomId);
    switch (command) {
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
      case "clear_draft":
      case "delete_draft":
        this.drafts.delete(roomId);
        return null;
      case "get_draft":
        return this.drafts.get(roomId) ?? null;
      case "set_draft":
        this.drafts.set(roomId, String(given.body));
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
let toldReady: number;
/** What closes the window without asking (`messages-main.tsx`). */
const onClose = vi.fn();

beforeEach(async () => {
  core = new Core();
  toldReady = 0;
  mockWindows("messages");
  mockIPC(core.answer, { shouldMockEvents: true });
  // Rust's half of the handshake.
  await listen(MESSAGES_READY_EVENT, () => {
    toldReady += 1;
  });
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
  roomsStore.getState().selectRoom(null);
  composerStore.getState().clear();
  draftsStore.getState().clear();
  attachmentsStore.getState().clear();
  onClose.mockReset();
  detailStore.getState().closeDetail();
  oneRoomStore.setState({ one: null, here: null });
  clearMocks();
  window.history.replaceState(null, "", "/");
});

/** The window as Rust opens it at `room`, once its chat can be written in. */
async function opened(room = TEAM) {
  goTo(room);
  const page = render(<MessagesWindow onClose={onClose} />);
  await field();
  return page;
}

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
    // A room no bridge made says so too.
    act(() => goTo(BEN));
    expect(await nameOf("Ben Carter")).toBeInTheDocument();
    expect(head().getByText("Matrix")).toBeInTheDocument();
  });

  it("goes where Rust sends it, keeps what was typed, and is one view at a time", async () => {
    await opened();
    await waitFor(() => expect(toldReady).toBe(1));
    fireEvent.change(await field(), { target: { value: "half a sentence" } });
    await act(() => emit(MESSAGES_ROOM_EVENT, BEN));
    expect(await nameOf("Ben Carter")).toBeInTheDocument();
    await waitFor(() => expect(document.title).toBe("keeper · Ben Carter"));
    expect(core.drafts.get(TEAM.roomId)).toBe("half a sentence");
    expect(core.of("timeline_unsubscribe")).toHaveLength(1);
    expect(await field()).toHaveValue("");

    await act(() => emit(MESSAGES_ROOM_EVENT, TEAM));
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
    fireEvent.keyDown(search, { key: "Enter" });
    expect(await nameOf("Ben Carter")).toBeInTheDocument();
    await waitFor(() => expect(screen.queryByRole("combobox")).not.toBeInTheDocument());
    await waitFor(async () => expect(await field()).toHaveFocus());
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
    act(() => goTo(BEN));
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
  it("says so and offers no composer, and comes back with the account", async () => {
    await opened();
    await nameOf("Team");
    fireEvent.change(await field(), { target: { value: "not sent" } });
    const team = core.rooms.get(TEAM.roomId);
    core.rooms.delete(TEAM.roomId);
    await act(() => emit(MESSAGES_ROOM_ENDED_EVENT));
    expect(await screen.findByText(GONE_TITLE)).toBeInTheDocument();
    expect(screen.queryByRole("textbox")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Toggle detail panel" })).not.toBeInTheDocument();
    // Which chat it was still stands in the head, and what was typed is kept.
    expect(await nameOf("Team")).toBeInTheDocument();
    expect(core.drafts.get(TEAM.roomId)).toBe("not sent");

    fireEvent.click(screen.getByRole("button", { name: GO_TO_CHAT }));
    fireEvent.change(await screen.findByRole("combobox"), { target: { value: "ben" } });
    fireEvent.click(await screen.findByRole("option", { name: /Ben Carter/ }));
    expect(await nameOf("Ben Carter")).toBeInTheDocument();
    await field();

    act(() => goTo(TEAM));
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
    goTo(TEAM);
    render(<MessagesWindow onClose={onClose} />);
    expect(await screen.findByText(GONE_TITLE)).toBeInTheDocument();
    expect(screen.queryByRole("textbox")).not.toBeInTheDocument();
    act(() => roomsStore.getState().selectRoom(null));
    expect(await screen.findByText(NO_CHAT)).toBeInTheDocument();
  });
});

describe("what was typed", () => {
  it("survives closing the window right after a keystroke", async () => {
    const page = await opened();
    fireEvent.change(await field(), { target: { value: "before it closes" } });
    expect(core.of("set_draft")).toEqual([]);
    const standing: boolean[] = [];
    await listen(MESSAGES_LEAVING_EVENT, () => {
      standing.push(screen.queryByRole("banner") !== null);
    });
    await putAway(page.unmount);
    // Rust knew before the page was taken down.
    expect(standing).toEqual([true]);
    expect(core.drafts.get(TEAM.roomId)).toBe("before it closes");
    // The question that lets the window go is asked after the text was handed over.
    const names = core.asked.map(([name]) => name);
    expect(names.lastIndexOf("get_draft")).toBeGreaterThan(names.lastIndexOf("set_draft"));
  });

  it("is saved again when a message sent from the main window took the row away", async () => {
    const page = await opened();
    fireEvent.change(await field(), { target: { value: "a long answer" } });
    await waitFor(() => expect(core.drafts.get(TEAM.roomId)).toBe("a long answer"));
    // "ok" typed in the main window replaces the one row, and its Send empties it.
    core.drafts.delete(TEAM.roomId);
    act(() => goTo(BEN));
    await nameOf("Ben Carter");
    await waitFor(() => expect(core.drafts.get(TEAM.roomId)).toBe("a long answer"));

    // Other text that is in the row by then stays in it.
    fireEvent.change(await field(), { target: { value: "to Ben" } });
    await waitFor(() => expect(core.drafts.get(BEN.roomId)).toBe("to Ben"));
    core.drafts.set(BEN.roomId, "typed in the main window");
    act(() => goTo(TEAM));
    await waitFor(async () => expect(await field()).toHaveValue("a long answer"));
    expect(core.drafts.get(BEN.roomId)).toBe("typed in the main window");

    // And the same when the window closes.
    fireEvent.change(await field(), { target: { value: "a longer answer" } });
    await waitFor(() => expect(core.drafts.get(TEAM.roomId)).toBe("a longer answer"));
    core.drafts.delete(TEAM.roomId);
    await putAway(page.unmount);
    expect(core.drafts.get(TEAM.roomId)).toBe("a longer answer");
  });

  it("is not made of text that was only read, or that was sent", async () => {
    core.drafts.set(TEAM.roomId, "typed in the main window");
    const page = await opened();
    await waitFor(async () => expect(await field()).toHaveValue("typed in the main window"));
    // Sent from there: here it only stood.
    core.drafts.delete(TEAM.roomId);
    act(() => goTo(BEN));
    await nameOf("Ben Carter");
    fireEvent.change(await field(), { target: { value: "sent from here" } });
    fireEvent.keyDown(await field(), { key: "Enter" });
    await waitFor(() => expect(core.of("send_text")).toHaveLength(1));
    await waitFor(async () => expect(await field()).toHaveValue(""));
    await putAway(page.unmount);
    expect([...core.drafts]).toEqual([]);
  });

  it("asks before it closes on files that were not sent", async () => {
    await opened();
    expect(mayClose()).toBe(true);
    act(() =>
      attachmentsStore.getState().add({
        id: "1",
        kind: "path",
        path: "/home/ana/plan.pdf",
        filename: "plan.pdf",
      }),
    );
    const press = async (name: string) =>
      fireEvent.click(within(await screen.findByRole("alertdialog")).getByRole("button", { name }));
    act(() => expect(mayClose()).toBe(false));
    await press("Stay");
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    expect(onClose).not.toHaveBeenCalled();
    act(() => expect(mayClose()).toBe(false));
    await press("Close");
    expect(onClose).toHaveBeenCalledOnce();
  });

  it("does not keep the window open for a core that does not answer", async () => {
    const page = await opened();
    core.answers.get_draft = new Promise(() => {});
    vi.useFakeTimers();
    const closed = vi.fn();
    void putAway(page.unmount).then(closed);
    await vi.advanceTimersByTimeAsync(PUT_AWAY_MS - 1);
    expect(closed).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1);
    expect(closed).toHaveBeenCalledOnce();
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
    const page = await opened();
    await nameOf("Team");
    fireEvent.click(screen.getByRole("button", { name: "Toggle detail panel" }));
    expect(await screen.findByRole("complementary", { name: "Details" })).toBeInTheDocument();
    await waitFor(() => expect(core.of("room_drafts_subscribe")).toHaveLength(1));
    await act(() => emit(MESSAGES_ROOM_EVENT, BEN));
    await nameOf("Ben Carter");
    await putAway(page.unmount);
    const asked = new Set(core.asked.map(([name]) => name));
    expect([...asked].filter((name) => !GRANTED.has(name))).toEqual([]);
    expect(asked).toContain("conversation_room");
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
      expect(core.asked.map(([name]) => name)).not.toContain("plugin:opener|open_url");
      const opens = vi.fn(() => null);
      Object.defineProperty(core.answers, "plugin:opener|open_url", { get: opens });
      fireEvent.click(within(ask).getByRole("button", { name: "Open" }));
      await waitFor(() => expect(opens).toHaveBeenCalledOnce());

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
      expect(opens).toHaveBeenCalledOnce();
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
    render(<MessagesWindow onClose={onClose} />);
    await screen.findByText(GONE_TITLE);
    expect(await faults()).toEqual([]);
  });
});
