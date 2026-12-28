/**
 * A room's thread beside it (D-53; Companion E05 S3): opened from its first message or an answer,
 * acting in its own view, its held answers its own, and its text never the room's draft.
 */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  HeldRestoreVm,
  HeldSendVm,
  OutboxVm,
  TimelineBatch,
  TimelineItemVm,
} from "@/lib/ipc/client";
import type { ThreadVm } from "@/lib/ipc/gen/ThreadVm";

const calls = vi.hoisted(() => ({
  subscribeTimeline: vi.fn(),
  unsubscribeTimeline: vi.fn(() => Promise.resolve()),
  subscribeOutbox: vi.fn(),
  cancelHeldSend: vi.fn(),
  loadEarlierMessages: vi.fn(() => Promise.resolve()),
  toggleReaction: vi.fn(() => Promise.resolve()),
  editMessage: vi.fn(() => Promise.resolve()),
  sendText: vi.fn(() => Promise.resolve()),
  sendReply: vi.fn(() => Promise.resolve()),
  sendAttachmentPath: vi.fn((..._args: unknown[]) => Promise.resolve()),
  markRoomRead: vi.fn(() => Promise.resolve()),
  saveDraft: vi.fn(() => Promise.resolve()),
  keepDraft: vi.fn(() => Promise.resolve()),
  loadDraft: vi.fn(() => Promise.resolve(null)),
  subscribeThread: vi.fn(),
  phone: false,
  drop: (_event: unknown) => {},
}));
vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({
    // The room listens first and the thread after it: a drop reaches both.
    onDragDropEvent: (hear: (event: unknown) => void) => {
      const before = calls.drop;
      calls.drop = (event) => {
        before(event);
        hear(event);
      };
      return Promise.resolve(() => {});
    },
  }),
}));
vi.mock("@/hooks/use-shell-layout", async (original) => ({
  ...(await original<typeof import("@/hooks/use-shell-layout")>()),
  useShellLayout: () => ({ phone: calls.phone }),
}));
vi.mock("@/lib/ipc/messenger/threads", () => ({ subscribeThread: calls.subscribeThread }));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  ...calls,
  frontendErrorReport: vi.fn(() => Promise.resolve()),
  unsubscribeOutbox: vi.fn(() => Promise.resolve()),
  subscribeTyping: vi.fn(() => Promise.resolve(1)),
  unsubscribeTyping: vi.fn(() => Promise.resolve()),
  setTyping: vi.fn(() => Promise.resolve()),
  incognitoGet: vi.fn(() => new Promise(() => {})),
  clearDraft: vi.fn(() => Promise.resolve()),
  loadRemoteDraft: vi.fn(() => Promise.resolve(null)),
  mirrorDraft: vi.fn(() => Promise.resolve()),
  clearDraftMirror: vi.fn(() => Promise.resolve()),
}));

import { ConversationBody, REPLY_GOES_TO_THREAD } from "@/components/chat/conversation-body";
import { REPLY_IN_ITS_THREAD } from "@/components/chat/message-bubble";
import { writeAllNow } from "@/lib/draft-writes";
import { resetKeptTextsForTest, setOffers, untold } from "@/lib/kept-texts";
import {
  type ConversationStores,
  ConversationStoresProvider,
  createConversationStores,
} from "@/lib/stores/conversation-stores";
import { outboxStore } from "@/lib/stores/outbox";

const ACCOUNT = "acct";
const ROOM = "!room:example.org";
const ROOM_VIEW = 41;
const THREAD_VIEW = 42;
const NAME = "thread-0";

function said(key: string, body: string, thread?: ThreadVm, isOwn = false): TimelineItemVm {
  return {
    kind: "message",
    key,
    sender: isOwn ? "@me:example.org" : "@ben:example.org",
    senderDisplayName: isOwn ? null : "Ben",
    body,
    timestamp: 1_000,
    isOwn,
    sendState: null,
    isEdited: false,
    reply: null,
    reactions: [],
    media: null,
    readers: [],
    ...(thread === undefined ? {} : { thread }),
  };
}

const ANSWER: ThreadVm = { kind: "answer", name: NAME };
const IN_THE_ROOM = [
  said("v41-0", "the question", {
    kind: "begins",
    name: NAME,
    answers: 2,
    last: { sender: "@me:example.org", senderDisplayName: "Ana", timestamp: 1_000 },
  }),
  said("v41-1", "one", ANSWER),
  said("v41-2", "by the way"),
  said("v41-3", "two", ANSWER, true),
];
const IN_THE_THREAD = [
  said("v42-0", "the question"),
  said("v42-1", "one", ANSWER),
  said("v42-2", "two", ANSWER, true),
];

let threadBatch: (batch: TimelineBatch) => void = () => {};
let outbox: (batch: OutboxVm) => void = () => {};

function held(id: string, body: string, thread?: string): HeldSendVm {
  return {
    id,
    accountId: ACCOUNT,
    roomId: ROOM,
    body,
    heldAtMs: Date.now(),
    dispatchAtMs: Date.now() + 10_000,
    filename: null,
    reply: false,
    ...(thread === undefined ? {} : { thread }),
  };
}

function open(stores: ConversationStores = createConversationStores()) {
  render(
    <ConversationStoresProvider value={stores}>
      <ConversationBody
        accountId={ACCOUNT}
        roomId={ROOM}
        followsSearch={false}
        acceptsWindowDrops
      />
    </ConversationStoresProvider>,
  );
  return stores;
}

/** The thread of the room's first message, open and drawn. */
async function openThread() {
  fireEvent.click(await screen.findByRole("button", { name: /^2 replies/ }));
  const panel = await screen.findByRole("complementary", { name: "Thread" });
  await waitFor(() => expect(within(panel).getByRole("textbox")).toBeEnabled());
  return panel;
}

beforeEach(() => {
  vi.clearAllMocks();
  calls.phone = false;
  calls.drop = () => {};
  // The window is the one the person uses: no press a test makes up says so.
  window.dispatchEvent(new Event("focus"));
  outboxStore.getState().clear();
  calls.subscribeTimeline.mockImplementation(
    (_a: string, _r: string, onBatch: (batch: TimelineBatch) => void) => {
      onBatch({
        ops: [{ op: "reset", items: IN_THE_ROOM }],
        pagination: { state: "idle", hitStart: true },
      });
      return Promise.resolve(ROOM_VIEW);
    },
  );
  calls.subscribeThread.mockImplementation(
    (_a: string, _r: string, _v: number, _k: string, onBatch: (batch: TimelineBatch) => void) => {
      threadBatch = onBatch;
      onBatch({
        ops: [{ op: "reset", items: IN_THE_THREAD }],
        thread: NAME,
        pagination: { state: "idle", hitStart: true },
      });
      return Promise.resolve(THREAD_VIEW);
    },
  );
  calls.subscribeOutbox.mockImplementation(
    (_a: string, _r: string, onBatch: (batch: OutboxVm) => void) => {
      outbox = onBatch;
      return Promise.resolve(9);
    },
  );
});

afterEach(() => {
  outboxStore.getState().clear();
});

describe("a thread in its room", () => {
  it("counts the answers under the first message and marks each answer", async () => {
    open();
    expect(await screen.findByRole("button", { name: /^2 replies · last from Ana/ })).toBeVisible();
    expect(screen.getAllByRole("button", { name: "In a thread" })).toHaveLength(2);
  });

  it("is led to from an answer, by that answer's key in the room's view", async () => {
    open();
    fireEvent.click((await screen.findAllByRole("button", { name: "In a thread" }))[1]);
    await screen.findByRole("complementary", { name: "Thread" });
    expect(calls.subscribeThread).toHaveBeenCalledWith(
      ACCOUNT,
      ROOM,
      ROOM_VIEW,
      "v41-3",
      expect.any(Function),
    );
  });

  it("begins on a message nobody answered, and shows that message at once", async () => {
    calls.subscribeThread.mockImplementation(() => new Promise(() => {}));
    open();
    const row = (await screen.findByText("by the way")).closest("[data-msg-key]") as HTMLElement;
    fireEvent.click(within(row).getByRole("button", { name: "Reply in thread" }));
    const panel = await screen.findByRole("complementary", { name: "Thread" });
    expect(within(panel).getByText("by the way")).toBeVisible();
    expect(within(panel).getByRole("textbox")).toBeDisabled();
  });

  it("says before the person sends that a reply to an answer goes into its thread", async () => {
    open();
    const row = (await screen.findByText("one")).closest("[data-msg-key]") as HTMLElement;
    expect(screen.queryByText(REPLY_GOES_TO_THREAD)).toBeNull();
    fireEvent.click(within(row).getByRole("button", { name: REPLY_IN_ITS_THREAD }));
    expect(screen.getByText(REPLY_GOES_TO_THREAD)).toBeVisible();
  });
});

describe("an open thread", () => {
  it("shows its messages in order and acts in its own view", async () => {
    open();
    const panel = await openThread();
    const texts = within(panel)
      .getAllByRole("listitem")
      .map((row) => row.querySelector("p")?.textContent)
      .filter(Boolean);
    expect(texts).toEqual(["the question", "one", "two"]);
    // Nothing in a thread leads to a thread.
    expect(within(panel).queryByRole("button", { name: /thread$/ })).toHaveAccessibleName(
      "Close the thread",
    );

    const field = within(panel).getByRole("textbox");
    fireEvent.change(field, { target: { value: "three" } });
    fireEvent.keyDown(field, { key: "Enter" });
    await waitFor(() =>
      expect(calls.sendText).toHaveBeenCalledWith(ACCOUNT, ROOM, THREAD_VIEW, "three", undefined),
    );

    const row = within(panel).getByText("two").closest("[data-msg-key]") as HTMLElement;
    fireEvent.click(within(row).getByRole("button", { name: "Edit" }));
    fireEvent.change(field, { target: { value: "two, mended" } });
    fireEvent.keyDown(field, { key: "Enter" });
    await waitFor(() =>
      expect(calls.editMessage).toHaveBeenCalledWith(
        ACCOUNT,
        ROOM,
        THREAD_VIEW,
        "v42-2",
        "two, mended",
      ),
    );
  });

  it("marks nothing read and leaves the room's draft alone", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      open();
      const panel = await openThread();
      fireEvent.change(within(panel).getByRole("textbox"), { target: { value: "unsent" } });
      act(() => threadBatch({ ops: [{ op: "pushBack", item: said("v42-3", "more", ANSWER) }] }));
      await act(async () => vi.advanceTimersByTime(3_000));
      expect(calls.markRoomRead.mock.calls.length).toBeGreaterThan(0);
      for (const call of calls.markRoomRead.mock.calls) {
        expect(call).toEqual([ACCOUNT, ROOM, ROOM_VIEW]);
      }
      expect(calls.saveDraft).not.toHaveBeenCalled();
      expect(calls.loadDraft).toHaveBeenCalledTimes(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("stays, with its text, when it is opened again from another of its messages", async () => {
    open();
    const panel = await openThread();
    fireEvent.change(within(panel).getByRole("textbox"), { target: { value: "unsent" } });
    fireEvent.click(screen.getAllByRole("button", { name: "In a thread" })[0]);
    expect(calls.subscribeThread).toHaveBeenCalledTimes(1);
    expect(within(panel).getByRole("textbox")).toHaveValue("unsent");
  });

  it("says that older answers could not be read, and asks again in its own view", async () => {
    open();
    const panel = await openThread();
    act(() => threadBatch({ ops: [], pagination: { state: "failed", hitStart: false } }));
    act(() => threadBatch({ ops: [], pagination: { state: "idle", hitStart: false } }));
    expect(within(panel).getByRole("alert")).toHaveTextContent("Couldn't load older messages.");
    fireEvent.click(within(panel).getByRole("button", { name: "Retry" }));
    expect(calls.loadEarlierMessages).toHaveBeenCalledWith(ACCOUNT, ROOM, THREAD_VIEW);
  });

  it("closes on Escape, once a reply under way was cancelled, and ends its view", async () => {
    open();
    const panel = await openThread();
    const row = within(panel).getByText("one").closest("[data-msg-key]") as HTMLElement;
    fireEvent.click(within(row).getByRole("button", { name: "Reply" }));
    const field = within(panel).getByRole("textbox");
    fireEvent.keyDown(field, { key: "Escape" });
    expect(within(panel).queryByText("Replying to Ben")).toBeNull();
    expect(panel).toBeInTheDocument();
    fireEvent.keyDown(field, { key: "Escape" });
    expect(screen.queryByRole("complementary", { name: "Thread" })).toBeNull();
    expect(calls.unsubscribeTimeline).toHaveBeenCalledWith(ACCOUNT, THREAD_VIEW);
  });

  it("takes the whole level on a phone, and Back returns to the room", async () => {
    calls.phone = true;
    open();
    fireEvent.click(await screen.findByRole("button", { name: /^2 replies/ }));
    const level = await screen.findByRole("dialog", { name: "Thread" });
    expect(await within(level).findByText("one")).toBeVisible();
    fireEvent.click(within(level).getByRole("button", { name: "Back to the chat" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(screen.getByText("by the way")).toBeVisible();
  });
});

describe("what Undo gives back during an edit", () => {
  const back = (over: Partial<HeldRestoreVm> = {}): HeldRestoreVm => ({
    line: "held",
    reply: null,
    attachment: null,
    thread: NAME,
    ...over,
  });
  const field = (panel: HTMLElement) => within(panel).getByRole("textbox");
  /** The thread open, `before` typed, its own message being edited, and "held" taken back. */
  async function takenBackInAnEdit(before: string, over: Partial<HeldRestoreVm> = {}) {
    calls.cancelHeldSend.mockResolvedValue(back(over));
    const panel = await openThread();
    act(() => outbox({ rows: [held("b", "held", NAME)] }));
    fireEvent.change(field(panel), { target: { value: before } });
    const row = within(panel).getByText("two").closest("[data-msg-key]") as HTMLElement;
    fireEvent.click(within(row).getByRole("button", { name: "Edit" }));
    await waitFor(() => expect(field(panel)).toHaveValue("two"));
    fireEvent.click(within(panel).getByTestId("undo-send-button"));
    await waitFor(() => expect(calls.cancelHeldSend).toHaveBeenCalledTimes(1));
    await act(async () => {});
    expect(within(panel).getByText("Editing your message")).toBeVisible();
    expect(field(panel)).toHaveValue("two");
    return panel;
  }

  it("comes when the edit is cancelled, with what was typed before it", async () => {
    open();
    const panel = await takenBackInAnEdit("typed before");
    fireEvent.keyDown(field(panel), { key: "Escape" });
    await waitFor(() => expect(field(panel)).toHaveValue("held\n\ntyped before"));
  });

  it("comes when the edit is sent, and nothing of the edit with it", async () => {
    open();
    const panel = await takenBackInAnEdit("");
    fireEvent.change(field(panel), { target: { value: "two, mended" } });
    fireEvent.keyDown(field(panel), { key: "Enter" });
    await waitFor(() => expect(calls.editMessage).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(field(panel)).toHaveValue("held"));
  });

  it("does not end the edit with its reply: that comes after it", async () => {
    open();
    const reply = {
      eventId: "$one:h",
      key: "v42-1",
      sender: "@ben:example.org",
      senderDisplayName: "Ben",
      body: "one",
    };
    const panel = await takenBackInAnEdit("", { reply });
    fireEvent.keyDown(field(panel), { key: "Escape" });
    expect(await within(panel).findByText("Replying to Ben")).toBeVisible();
    await waitFor(() => expect(field(panel)).toHaveValue("held"));
  });

  it("is there when the thread is opened again, had it closed during the edit", async () => {
    open();
    await takenBackInAnEdit("typed before");
    fireEvent.click(screen.getByRole("button", { name: "Close the thread" }));
    const again = await openThread();
    await waitFor(() => {
      const { value } = field(again) as HTMLTextAreaElement;
      expect(value.split("\n").filter(Boolean)).toEqual(["held", "typed before"]);
    });
  });

  it("comes with the first view of its thread, kept since before keeper quit", async () => {
    calls.subscribeThread.mockImplementation(
      (_a: string, _r: string, _v: number, _k: string, hear: (batch: TimelineBatch) => void) => {
        const attachment = { path: "/data/thread-files/b/a.png", filename: "a.png" };
        hear({
          ops: [{ op: "reset", items: IN_THE_THREAD }],
          thread: NAME,
          givenBack: [back(), back({ line: "", attachment })],
        });
        return Promise.resolve(THREAD_VIEW);
      },
    );
    open();
    const panel = await openThread();
    await waitFor(() => expect(field(panel)).toHaveValue("held"));
    expect(within(panel).getByText("a.png")).toBeVisible();
    expect(calls.saveDraft).not.toHaveBeenCalled();
  });
});

describe("where an undone reply goes", () => {
  it.each([
    [true, 1],
    [undefined, 0],
  ])("is said though its original is not loaded: %s", async (intoThread, said) => {
    calls.cancelHeldSend.mockResolvedValue({
      line: "yes",
      reply: {
        eventId: "$gone:h",
        key: null,
        sender: "",
        senderDisplayName: null,
        body: "",
        ...(intoThread === undefined ? {} : { intoThread }),
      },
      attachment: null,
    });
    open();
    await screen.findByText("one");
    act(() => outbox({ rows: [held("b", "yes")] }));
    fireEvent.click(screen.getByTestId("undo-send-button"));
    expect(await screen.findByText(/^Replying to/)).toBeVisible();
    expect(screen.queryAllByText(REPLY_GOES_TO_THREAD)).toHaveLength(said);
  });

  it("stays said when the message leaves the timeline", async () => {
    const stores = open();
    const row = (await screen.findByText("one")).closest("[data-msg-key]") as HTMLElement;
    fireEvent.click(within(row).getByRole("button", { name: REPLY_IN_ITS_THREAD }));
    act(() => stores.timeline.getState().applyBatch({ ops: [{ op: "remove", index: 1 }] }));
    expect(screen.getByText(REPLY_GOES_TO_THREAD)).toBeVisible();
  });
});

describe("a file under a reply in the room", () => {
  const file = (name: string) => ({
    id: name,
    kind: "path" as const,
    path: `/files/${name}`,
    filename: name,
  });
  async function replying(stores: ConversationStores) {
    const row = (await screen.findByText("one")).closest("[data-msg-key]") as HTMLElement;
    fireEvent.click(within(row).getByRole("button", { name: REPLY_IN_ITS_THREAD }));
    expect(screen.getByText(REPLY_GOES_TO_THREAD)).toBeVisible();
    return stores.composer.getState().pending;
  }
  const send = () => fireEvent.click(screen.getByRole("button", { name: "Send message" }));

  it("answers the message the banner names, and the reply is made then", async () => {
    const stores = open();
    await replying(stores);
    act(() => stores.attachments.getState().addMany([file("a.png")]));
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "read this" } });
    send();
    await waitFor(() => expect(stores.composer.getState().pending).toBeNull());
    expect(calls.sendAttachmentPath.mock.calls).toEqual([
      [ACCOUNT, ROOM, ROOM_VIEW, "/files/a.png", "read this", { key: "v41-1" }],
    ]);
    expect(calls.sendText).not.toHaveBeenCalled();
    expect(calls.sendReply).not.toHaveBeenCalled();
  });

  it("answers it with every file and with the words after them", async () => {
    const stores = open();
    await replying(stores);
    act(() => stores.attachments.getState().addMany([file("a.png"), file("b.png")]));
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "both" } });
    // The words are refused once: they are still a reply when the person sends again.
    calls.sendReply.mockImplementationOnce(() => Promise.reject(new Error("no")));
    send();
    await waitFor(() => expect(calls.sendReply).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(screen.getByRole("textbox")).toHaveValue("both"));
    expect(calls.sendAttachmentPath.mock.calls.map((call) => call[5])).toEqual([
      { key: "v41-1" },
      { key: "v41-1" },
    ]);
    expect(stores.composer.getState().pending).toMatchObject({ targetKey: "v41-1" });
    await waitFor(() => expect(screen.getByRole("button", { name: "Send message" })).toBeEnabled());
    send();
    await waitFor(() => expect(calls.sendReply).toHaveBeenCalledTimes(2));
    expect(calls.sendReply).toHaveBeenLastCalledWith(ACCOUNT, ROOM, ROOM_VIEW, "v41-1", "both");
    await waitFor(() => expect(stores.composer.getState().pending).toBeNull());
  });

  it("leaves the reply behind for what is typed while only its file is on its way", async () => {
    const stores = open();
    await replying(stores);
    let sent: () => void = () => {};
    calls.sendAttachmentPath.mockImplementationOnce(
      () => new Promise<void>((resolve) => (sent = resolve)),
    );
    act(() => stores.attachments.getState().addMany([file("a.png")]));
    send();
    await waitFor(() => expect(calls.sendAttachmentPath).toHaveBeenCalledTimes(1));
    const field = screen.getByRole("textbox");
    fireEvent.change(field, { target: { value: "something else" } });
    await act(async () => sent());
    expect(stores.composer.getState().pending).toBeNull();
    fireEvent.change(field, { target: { value: "something else" } });
    await waitFor(() => expect(screen.getByRole("button", { name: "Send message" })).toBeEnabled());
    send();
    await waitFor(() => expect(calls.sendText).toHaveBeenCalledTimes(1));
    expect(calls.sendReply).not.toHaveBeenCalled();
  });

  it("keeps the reply for words that follow its files, though the field is emptied", async () => {
    const stores = open();
    await replying(stores);
    let sent: () => void = () => {};
    calls.sendAttachmentPath.mockImplementationOnce(
      () => new Promise<void>((resolve) => (sent = resolve)),
    );
    calls.sendReply.mockImplementationOnce(() => Promise.reject(new Error("no")));
    act(() => stores.attachments.getState().addMany([file("a.png"), file("b.png")]));
    const field = screen.getByRole("textbox");
    fireEvent.change(field, { target: { value: "both" } });
    send();
    await waitFor(() => expect(calls.sendAttachmentPath).toHaveBeenCalledTimes(1));
    fireEvent.change(field, { target: { value: "" } });
    await act(async () => sent());
    await waitFor(() => expect(calls.sendReply).toHaveBeenCalledTimes(1));
    expect(stores.composer.getState().pending).toMatchObject({ targetKey: "v41-1" });
  });

  it("says of a message an Undo gave back whether more answers it", async () => {
    const stores = open();
    await screen.findByText("one");
    act(() => {
      const reply = { targetKey: "event:$gone:h", eventId: "$gone:h", sender: "Ben" };
      stores.composer.getState().startReply({ ...reply, bodyPreview: "" });
      stores.attachments.getState().addMany([file("a.png"), file("b.png")]);
    });
    send();
    await waitFor(() => expect(calls.sendAttachmentPath).toHaveBeenCalledTimes(2));
    expect(calls.sendAttachmentPath.mock.calls.map((call) => call[5])).toEqual([
      { eventId: "$gone:h", more: true },
      { eventId: "$gone:h", more: false },
    ]);
  });

  it("names by its event a message an Undo gave back", async () => {
    const stores = open();
    await screen.findByText("one");
    act(() => {
      stores.composer.getState().startReply({
        targetKey: "event:$gone:h",
        eventId: "$gone:h",
        sender: "Ben",
        bodyPreview: "",
      });
      stores.attachments.getState().addMany([file("a.png")]);
    });
    send();
    await waitFor(() =>
      expect(calls.sendAttachmentPath).toHaveBeenCalledWith(
        ACCOUNT,
        ROOM,
        ROOM_VIEW,
        "/files/a.png",
        undefined,
        { eventId: "$gone:h", more: false },
      ),
    );
  });
});

describe("a room under its thread", () => {
  const { ResizeObserver: real } = globalThis;
  afterEach(() => {
    globalThis.ResizeObserver = real;
    vi.restoreAllMocks();
    vi.useRealTimers();
  });

  it.each(["on a phone", "in a narrow window"])("marks nothing read, %s", async (where) => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    calls.phone = where === "on a phone";
    if (!calls.phone) {
      globalThis.ResizeObserver = class {
        constructor(private readonly told: ResizeObserverCallback) {}
        observe() {
          this.told([], this as unknown as ResizeObserver);
        }
        unobserve() {}
        disconnect() {}
      };
      const rect = { width: 500, height: 500 } as DOMRect;
      vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue(rect);
    }
    const stores = open();
    await waitFor(() => expect(calls.markRoomRead).toHaveBeenCalled());
    await act(async () => vi.advanceTimersByTime(2_000));
    const seen = calls.markRoomRead.mock.calls.length;
    const arrives = (key: string) =>
      act(() =>
        stores.timeline.getState().applyBatch({
          ops: [{ op: "pushBack", item: said(key, `new ${key}`) }],
        }),
      );
    // One comes just before the thread lies over the room, one while it does.
    arrives("v41-8");
    fireEvent.click(screen.getByRole("button", { name: /^2 replies/ }));
    await screen.findByRole("button", {
      name: calls.phone ? "Back to the chat" : "Close the thread",
    });
    arrives("v41-9");
    await act(async () => vi.advanceTimersByTime(3_000));
    expect(calls.markRoomRead).toHaveBeenCalledTimes(seen);

    act(() => stores.timeline.getState().openBeside(null));
    await waitFor(() => expect(calls.markRoomRead.mock.calls.length).toBeGreaterThan(seen));
    expect(calls.markRoomRead).toHaveBeenLastCalledWith(ACCOUNT, ROOM, ROOM_VIEW);
  });

  it("is read once its thread closed and its window is in front, both", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    calls.phone = true;
    const stores = open();
    await waitFor(() => expect(calls.markRoomRead).toHaveBeenCalled());
    await act(async () => vi.advanceTimersByTime(2_000));
    fireEvent.click(screen.getByRole("button", { name: /^2 replies/ }));
    await screen.findByRole("button", { name: "Back to the chat" });
    const seen = calls.markRoomRead.mock.calls.length;
    act(() =>
      stores.timeline.getState().applyBatch({
        ops: [{ op: "pushBack", item: said("v41-9", "new") }],
      }),
    );
    act(() => void window.dispatchEvent(new Event("blur")));
    act(() => stores.timeline.getState().openBeside(null));
    await act(async () => vi.advanceTimersByTime(3_000));
    expect(calls.markRoomRead).toHaveBeenCalledTimes(seen);
    act(() => void window.dispatchEvent(new Event("focus")));
    // Its opening anew at once, and what came once it settled.
    expect(calls.markRoomRead).toHaveBeenCalledTimes(seen + 1);
    await act(async () => vi.advanceTimersByTime(1_000));
    expect(calls.markRoomRead).toHaveBeenCalledTimes(seen + 2);
  });
});

describe("a narrow room", () => {
  afterEach(() => vi.restoreAllMocks());

  it("is covered from the thread's first frame, before any observer spoke", async () => {
    // The test's observer never calls back: only a measure taken at once can tell.
    const rect = { width: 500, height: 500 } as DOMRect;
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue(rect);
    open();
    const line = await screen.findByRole("button", { name: /^2 replies/ });
    const inert = () => document.querySelectorAll("[inert]").length;
    expect(inert()).toBe(0);
    fireEvent.click(line);
    expect(inert()).toBe(1);
  });
});

describe("a thread's edges", () => {
  it("keeps a name's direction marks from the facts beside it", async () => {
    const name = "\u202eneB";
    const [root, ...others] = IN_THE_ROOM;
    const last = { sender: "@ben:example.org", senderDisplayName: name, timestamp: 1_000 };
    const thread: ThreadVm = { kind: "begins", name: NAME, answers: 2, last };
    calls.subscribeTimeline.mockImplementation(
      (_a: string, _r: string, onBatch: (batch: TimelineBatch) => void) => {
        const items = [{ ...root, thread } as TimelineItemVm, ...others];
        onBatch({ ops: [{ op: "reset", items }] });
        return Promise.resolve(ROOM_VIEW);
      },
    );
    open();
    const line = await screen.findByRole("button", { name: /^2 replies/ });
    const isolated = line.querySelector("bdi");
    expect(isolated?.textContent).toBe(name);
    // Nothing of the name stands outside, and the time is not inside.
    expect(line.textContent?.replace(name, "")).toMatch(/^2 replies · last from {1,2}· \S/);
  });

  it("shows its first message as the room has it now: edits and reactions", async () => {
    const stores = open();
    const panel = await openThread();
    const mended = {
      ...said("v41-0", "the question, mended", {
        ...(IN_THE_ROOM[0] as { thread: ThreadVm }).thread,
      }),
      isEdited: true,
    } as TimelineItemVm;
    act(() =>
      stores.timeline.getState().applyBatch({ ops: [{ op: "set", index: 0, item: mended }] }),
    );
    expect(await within(panel).findByText("the question, mended")).toBeVisible();
  });

  it("closes on Escape on a phone, once a reply under way was cancelled", async () => {
    calls.phone = true;
    open();
    fireEvent.click(await screen.findByRole("button", { name: /^2 replies/ }));
    const level = await screen.findByRole("dialog", { name: "Thread" });
    const field = await within(level).findByRole("textbox");
    await waitFor(() => expect(field).toBeEnabled());
    const row = within(level).getByText("one").closest("[data-msg-key]") as HTMLElement;
    fireEvent.click(within(row).getByRole("button", { name: "Reply" }));
    expect(within(level).getByText("Replying to Ben")).toBeVisible();
    fireEvent.keyDown(field, { key: "Escape" });
    expect(within(level).queryByText("Replying to Ben")).toBeNull();
    fireEvent.keyDown(field, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });
});

describe("what is not sent yet", () => {
  const close = () => fireEvent.click(screen.getByRole("button", { name: "Close the thread" }));
  const write = (panel: HTMLElement, value: string) =>
    fireEvent.change(within(panel).getByRole("textbox"), { target: { value } });

  it("waits for its thread to be opened again, and never reaches the room", async () => {
    const stores = open();
    write(await openThread(), "unsent");
    close();
    expect(screen.getByRole("textbox")).toHaveValue("");
    const panel = await openThread();
    await waitFor(() => expect(within(panel).getByRole("textbox")).toHaveValue("unsent"));
    // Taken back once: cleared here, it does not return.
    write(panel, "");
    close();
    expect(within(await openThread()).getByRole("textbox")).toHaveValue("");
    expect(stores.attachments.getState().pending).toEqual([]);
  });

  it("does not wait for the next person who works here", async () => {
    setOffers({ turn: 3, texts: [] });
    open();
    write(await openThread(), "Ana's");
    act(() => setOffers({ turn: 4, texts: [], resetEditors: true }));
    close();
    expect(within(await openThread()).getByRole("textbox")).toHaveValue("");
    resetKeptTextsForTest();
  });

  it("is kept when its send fails after the thread was closed, and not when it went", async () => {
    let end: (sent: boolean) => void = () => {};
    calls.sendText.mockImplementation(
      () =>
        new Promise<void>((resolve, reject) => {
          end = (sent) => (sent ? resolve() : reject(new Error("closed")));
        }),
    );
    open();
    for (const [sent, left] of [
      [false, "on its way"],
      [true, ""],
    ] as const) {
      const panel = await openThread();
      write(panel, "on its way");
      fireEvent.keyDown(within(panel).getByRole("textbox"), { key: "Enter" });
      await waitFor(() => expect(calls.sendText).toHaveBeenCalled());
      close();
      // Nobody knows yet whether it goes, and its text stands in no field: it is kept until then.
      expect(await writeAllNow("quit")).toBe(true);
      expect(untold().flatMap(({ texts }) => texts)).toMatchObject([{ text: "on its way" }]);
      await act(async () => end(sent));
      await writeAllNow("quit");
      expect(untold().flatMap(({ texts }) => texts)).toHaveLength(sent ? 0 : 1);
      const again = await openThread();
      await waitFor(() => expect(within(again).getByRole("textbox")).toHaveValue(left));
      write(again, "");
      close();
      calls.sendText.mockClear();
    }
  });

  it("stands beside an undone answer that comes back while the thread is closed", async () => {
    calls.cancelHeldSend.mockResolvedValue({
      line: "undone",
      reply: null,
      attachment: null,
      thread: NAME,
    });
    open();
    write(await openThread(), "unsent");
    close();
    act(() => outbox({ rows: [held("b", "undone", NAME)] }));
    fireEvent.click(screen.getByTestId("undo-send-button"));
    const panel = await screen.findByRole("complementary", { name: "Thread" });
    await waitFor(() => expect(within(panel).getByRole("textbox")).toHaveValue("unsent\nundone"));
  });

  it("takes a file dropped on it, where the page's own points say", async () => {
    vi.stubGlobal("devicePixelRatio", 2);
    const stores = open();
    const panel = await openThread();
    const at = vi.fn((x: number, _y: number) => (x > 500 ? panel : document.body));
    document.elementFromPoint = at as typeof document.elementFromPoint;
    try {
      const drop = (x: number, path: string) =>
        act(() => calls.drop({ payload: { type: "drop", paths: [path], position: { x, y: 9 } } }));
      drop(700, "/files/for-the-thread.png");
      drop(100, "/files/for-the-room.png");
      expect(within(panel).getByText("for-the-thread.png")).toBeVisible();
      expect(within(panel).queryByText("for-the-room.png")).toBeNull();
      const { pending } = stores.attachments.getState();
      expect(pending.map(({ filename }) => filename)).toEqual(["for-the-room.png"]);
    } finally {
      vi.unstubAllGlobals();
      Reflect.deleteProperty(document, "elementFromPoint");
    }
  });
});

describe("a held answer", () => {
  const pills = (within_: HTMLElement) => within(within_).queryAllByTestId("undo-send-pill").length;

  it("waits in its thread while that is open, and in the room while it is not", async () => {
    open();
    await screen.findByText("one");
    act(() => outbox({ rows: [held("a", "for the room"), held("b", "for the thread", NAME)] }));
    expect(pills(document.body)).toBe(2);
    expect(screen.getByText(/Held, for a thread/)).toBeVisible();

    const panel = await openThread();
    await waitFor(() => expect(pills(panel)).toBe(1));
    expect(within(panel).getByText("for the thread")).toBeVisible();
    expect(pills(document.body)).toBe(2);
    expect(screen.getAllByText("for the thread")).toHaveLength(1);
  });

  it("goes back into the thread's composer when it is undone there, by the button or ⌘⇧Z", async () => {
    calls.cancelHeldSend.mockResolvedValue({
      line: "for the thread",
      reply: null,
      attachment: null,
      thread: NAME,
    });
    open();
    const panel = await openThread();
    act(() => outbox({ rows: [held("a", "for the room"), held("b", "for the thread", NAME)] }));
    const field = within(panel).getByRole("textbox");
    field.focus();
    fireEvent.keyDown(field, { key: "Z", ctrlKey: true, shiftKey: true });
    await waitFor(() => expect(field).toHaveValue("for the thread"));
    expect(calls.cancelHeldSend).toHaveBeenCalledTimes(1);
    expect(calls.cancelHeldSend).toHaveBeenCalledWith(ACCOUNT, ROOM, "b", THREAD_VIEW);
    const room = screen.getAllByRole("textbox").find((one) => one !== field);
    expect(room).toHaveValue("");
  });

  it("opens its thread when it is undone in the room, and its text is there", async () => {
    calls.cancelHeldSend.mockResolvedValue({
      line: "for the thread",
      reply: null,
      attachment: null,
      thread: NAME,
    });
    open();
    await screen.findByText("one");
    act(() => outbox({ rows: [held("b", "for the thread", NAME)] }));
    fireEvent.click(screen.getByTestId("undo-send-button"));
    const panel = await screen.findByRole("complementary", { name: "Thread" });
    expect(calls.cancelHeldSend).toHaveBeenCalledWith(ACCOUNT, ROOM, "b", ROOM_VIEW);
    expect(calls.subscribeThread).toHaveBeenCalledWith(
      ACCOUNT,
      ROOM,
      ROOM_VIEW,
      NAME,
      expect.any(Function),
    );
    await waitFor(() => expect(within(panel).getByRole("textbox")).toHaveValue("for the thread"));
    expect(calls.saveDraft).not.toHaveBeenCalled();
  });
});
