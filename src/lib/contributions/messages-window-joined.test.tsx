/**
 * What the other stories brought into the messages window (Companion E05 S3, S4, S5, S7), over IPC alone:
 * a thread beside its chat, the chat's people, the sessions that list it and a program's draft. Each is
 * there, asks for nothing the window is not granted, and loses nothing the person wrote without asking.
 */

import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import type { Channel } from "@tauri-apps/api/core";
import { clearMocks, mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { IN_THE_MAIN_WINDOW } from "@/components/chat/drafted/drafted-line";
import { editCounts } from "@/lib/close-edits";
import { goTo, hearing, MessagesWindow } from "@/lib/contributions/messages-window";
import { resetCoreClientForTest } from "@/lib/core";
import type { TimelineBatch } from "@/lib/ipc/client";
import type { MessagesPageVm } from "@/lib/ipc/gen/MessagesPageVm";
import type { RoomPeopleVm } from "@/lib/ipc/gen/RoomPeopleVm";
import type { ThreadVm } from "@/lib/ipc/gen/ThreadVm";
import { messagesReady } from "@/lib/ipc/messenger/window";
import { resetSessionLinksForTest } from "@/lib/people/sessions";
import { attachmentsStore } from "@/lib/stores/attachments";
import { composerStore } from "@/lib/stores/composer";
import { detailStore } from "@/lib/stores/detail-ui";
import { draftsStore } from "@/lib/stores/drafts";
import { oneRoomStore } from "@/lib/stores/one-room";
import { outboxStore, waitsHere } from "@/lib/stores/outbox";
import { resetDraftedForTest } from "@/lib/stores/proposed-drafts";
import { roomsStore } from "@/lib/stores/rooms";
import { roomUrisFake } from "../../../dev/messenger/addresses";
import { draftFixture, draftsFake } from "../../../dev/messenger/drafts";
import { sessionDrives, sessionReadme } from "../../../dev/messenger/session-links";

const NUMBER = 3;
const ACCOUNT = "01J8ACCOUNT";
const PIER = { accountId: ACCOUNT, roomId: "!pier:h" };
const ADDRESS = "matrix:roomid/pier:h";
const THREAD = "thread-0";

const GATE = readFileSync(
  resolve(import.meta.dirname, "../../../src-tauri/crates/keeper/src/window_gate/messages.rs"),
  "utf8",
);
const granted = (list: string) =>
  [
    ...(
      new RegExp(`const ${list}: &\\[&str\\] =\\s*&\\[([^\\]]*)\\]`).exec(GATE)?.[1] ?? ""
    ).matchAll(/"([a-z_.]+)"/g),
  ].map(([, name]) => name);
const COMMANDS = new Set(granted("MESSAGES_COMMANDS"));
const OPERATIONS = new Set([...granted("MESSAGES_OPERATIONS"), "messages.drafts", "messages.next"]);

const said = (key: string, body: string, thread?: ThreadVm) => ({
  kind: "message",
  key,
  sender: "@ben:h",
  senderDisplayName: "Ben",
  body,
  timestamp: 1_000,
  isOwn: false,
  sendState: null,
  isEdited: false,
  reply: null,
  reactions: [],
  media: null,
  readers: [],
  ...(thread === undefined ? {} : { thread }),
});
const batch = (items: unknown[], thread?: string) =>
  ({
    ops: [{ op: "reset", items }],
    pagination: { state: "idle", hitStart: true },
    ...(thread === undefined ? {} : { thread }),
  }) as unknown as TimelineBatch;

const PEOPLE: RoomPeopleVm = {
  people: [
    {
      userId: "@ben:h",
      name: "Ben Carter",
      handle: "matrix:u/ben:h",
      role: "member",
      invited: false,
      own: false,
      removable: true,
    },
  ],
  total: 1,
  found: 1,
  complete: true,
  network: null,
  settled: true,
  name: "Pier",
  topic: null,
  canInvite: true,
  canRename: true,
  canSetTopic: true,
};

let asked: [command: string, payload: Record<string, unknown>][];
let page: Channel<MessagesPageVm> | null;

const of = (command: string) => asked.filter(([name]) => name === command).map(([, sent]) => sent);
const tells = (told: MessagesPageVm) => act(() => page?.onmessage(told));

beforeEach(() => {
  [asked, page] = [[], null];
  const sessions = sessionDrives([
    sessionReadme("harbor", "active/2026-12-01-pier", { rooms: [ADDRESS] }),
  ]);
  const drafts = draftsFake([draftFixture("d1", { room: ADDRESS, from: "release-bot" })]);
  mockWindows("messages");
  mockIPC((command, payload) => {
    const sent = (payload ?? {}) as Record<string, unknown>;
    asked.push([command, sent]);
    switch (command) {
      case "messages_ready":
        page = sent.channel as Channel<MessagesPageVm>;
        return null;
      case "messages_leaving":
        return true;
      case "conversation_room":
        return {
          accountUserId: "@ana:h",
          room: { ...PIER, hueIndex: 1, displayName: "Pier", network: null, networkId: null },
        };
      case "timeline_subscribe":
        (sent.channel as Channel<TimelineBatch>).onmessage(
          batch([
            said("v1-0", "the question", { kind: "begins", name: THREAD, answers: 1, last: null }),
          ]),
        );
        return 1;
      case "thread_subscribe":
        (sent.channel as Channel<TimelineBatch>).onmessage(
          batch(
            [said("v2-0", "the question"), said("v2-1", "one", { kind: "answer", name: THREAD })],
            THREAD,
          ),
        );
        return 2;
      case "room_people":
        return PEOPLE;
      case "room_uris":
        return roomUrisFake(sent.addresses as string[]);
      case "rooms_at":
        return (sent.addresses as string[]).map((address) => ({
          address,
          uri: ADDRESS,
          rooms: [{ ...PIER, name: "Pier", network: null, members: 2 }],
        }));
      case "core_call": {
        const { operation, input } = sent as { operation: string; input: never };
        return operation.startsWith("messages.")
          ? drafts.operations[operation](input)
          : sessions.call(operation, input);
      }
      default:
        return command.endsWith("subscribe") || command.startsWith("subscribe_") ? 9 : null;
    }
  });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  roomsStore.getState().selectRoom(null);
  composerStore.getState().clear();
  composerStore.setState({ submitting: null });
  draftsStore.getState().clear();
  outboxStore.getState().clear();
  attachmentsStore.getState().clear();
  detailStore.getState().closeDetail();
  oneRoomStore.setState({ one: null, here: null });
  resetDraftedForTest();
  resetSessionLinksForTest();
  resetCoreClientForTest();
  clearMocks();
  window.history.replaceState(null, "", "/");
});

async function opened() {
  window.history.replaceState(null, "", `/messages.html?window=${NUMBER}`);
  void goTo(PIER);
  const drawn = render(<MessagesWindow />);
  await messagesReady(hearing(drawn.unmount));
  await screen.findByText("the question");
}

/** The thread of the chat's first message, open and ready for words. */
async function thread() {
  fireEvent.click(await screen.findByRole("button", { name: /^1 reply/ }));
  const panel = await screen.findByRole("complementary", { name: "Thread" });
  await waitFor(() => expect(within(panel).getByRole("textbox")).toBeEnabled());
  return within(panel);
}

const closed = () => waitFor(() => expect(of("messages_close")).toHaveLength(1));

it("shows a thread, the people, the sessions and a program's draft, by what it is granted alone", async () => {
  await opened();
  // The sessions that list the chat lead to the map; adding and taking out are the main window's.
  const sessions = await screen.findByRole("region", { name: "Sessions of this room" });
  expect(within(sessions).getAllByRole("button")).toHaveLength(1);
  // A program's draft is read whole and sent in Approvals, which this window has not.
  const draft = await screen.findByRole("region", { name: "Draft from another program" });
  expect(draft).toHaveTextContent(IN_THE_MAIN_WINDOW);
  expect(within(draft).queryByRole("button")).toBeNull();

  const beside = await thread();
  expect(await beside.findByText("one")).toBeInTheDocument();
  fireEvent.change(beside.getByRole("textbox"), { target: { value: "an answer" } });
  fireEvent.keyDown(beside.getByRole("textbox"), { key: "Enter" });
  // Said in the thread's view, and nowhere else.
  await waitFor(() => expect(of("send_text")).toEqual([expect.objectContaining({ view: 2 })]));

  fireEvent.click(screen.getByRole("button", { name: "Toggle detail panel" }));
  const details = await screen.findByRole("complementary", { name: "Details" });
  expect(await within(details).findByText("Ben Carter")).toBeInTheDocument();

  const commands = asked.map(([name]) => name);
  expect(commands).toEqual(expect.arrayContaining(["thread_subscribe", "room_people", "rooms_at"]));
  expect(commands.filter((name) => !COMMANDS.has(name))).toEqual([]);
  const operations = of("core_call").map(({ operation }) => String(operation));
  expect(operations).toEqual(expect.arrayContaining(["graph.cypher", "messages.drafts"]));
  expect(operations.filter((name) => !OPERATIONS.has(name))).toEqual([]);
});

it("gives a file to the thread it fell on, and to the chat elsewhere", async () => {
  await opened();
  const beside = await thread();
  let under: Element = beside.getByRole("textbox");
  document.elementFromPoint = vi.fn(() => under);
  tells({ kind: "dropped", paths: ["/home/ana/plan.pdf"], x: 411, y: 300 });
  expect(await beside.findByText("plan.pdf")).toBeInTheDocument();
  expect(document.elementFromPoint).toHaveBeenCalledWith(411, 300);
  expect(attachmentsStore.getState().pending).toEqual([]);
  expect(editCounts().kinds).toContain("thread");
  under = document.body;
  tells({ kind: "dropped", paths: ["/home/ana/map.pdf"], x: 9, y: 9 });
  expect(attachmentsStore.getState().pending.map((file) => file.filename)).toEqual(["map.pdf"]);
  expect(beside.queryByText("map.pdf")).toBeNull();
});

it.each([
  ["stands there", false],
  ["waits for it to be opened again", true],
])("asks before what was written in a thread goes with the window: it %s", async (_, leaves) => {
  await opened();
  const beside = await thread();
  fireEvent.change(beside.getByRole("textbox"), { target: { value: "half an answer" } });
  if (leaves) fireEvent.click(beside.getByRole("button", { name: "Close the thread" }));
  await waitFor(() =>
    expect(of("window_report_edits").slice(-1)[0]).toMatchObject({ drafts: 1, kinds: ["thread"] }),
  );
  tells({ kind: "closeAsked" });
  const ask = await screen.findByRole("alertdialog", { name: /what you wrote in a thread/ });
  fireEvent.click(within(ask).getByRole("button", { name: "Stay" }));
  await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
  expect(of("messages_leaving")).toEqual([]);
  if (leaves) await thread();
  expect(await screen.findByDisplayValue("half an answer")).toBeInTheDocument();

  tells({ kind: "closeAsked" });
  const again = await screen.findByRole("alertdialog", { name: /what you wrote in a thread/ });
  fireEvent.click(within(again).getByRole("button", { name: "Close" }));
  await closed();
  // It is no draft of the room's.
  expect(of("set_draft")).toEqual([]);
});

it("asks nothing where nothing was written in the thread", async () => {
  await opened();
  await thread();
  tells({ kind: "closeAsked" });
  await closed();
  expect(screen.queryByRole("alertdialog")).toBeNull();
});

it("keeps nothing written in a thread of an account that signed out", async () => {
  await opened();
  const beside = await thread();
  fireEvent.change(beside.getByRole("textbox"), { target: { value: "half an answer" } });
  expect(waitsHere()).toBe(true);
  expect(editCounts().drafts).toBe(1);
  tells({ kind: "accountEnded", accountId: ACCOUNT });
  await waitFor(() => expect(screen.queryByRole("textbox")).toBeNull());
  expect(waitsHere()).toBe(false);
  expect(editCounts().drafts).toBe(0);
});
