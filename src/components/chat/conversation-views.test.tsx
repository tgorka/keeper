/**
 * One room open in two conversations of one page (D-53, E05-REQ-07): each act names the view of the
 * conversation it was made in, and none is made before that view is known.
 */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { TimelineBatch } from "@/lib/ipc/client";

const calls = vi.hoisted(() => ({
  subscribeTimeline: vi.fn(),
  retrySend: vi.fn(() => Promise.resolve()),
  toggleReaction: vi.fn(() => Promise.resolve()),
  sendText: vi.fn(() => Promise.resolve()),
  markRoomRead: vi.fn((..._args: unknown[]) => Promise.resolve()),
  sendAttachmentPath: vi.fn((..._args: unknown[]) => Promise.resolve()),
  toast: vi.fn(),
}));
vi.mock("sonner", () => ({ toast: Object.assign(vi.fn(), { error: calls.toast }) }));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  ...calls,
  frontendErrorReport: vi.fn(() => Promise.resolve()),
  unsubscribeTimeline: vi.fn(() => Promise.resolve()),
  subscribeOutbox: vi.fn(() => Promise.resolve(1)),
  unsubscribeOutbox: vi.fn(() => Promise.resolve()),
  subscribeTyping: vi.fn(() => Promise.resolve(1)),
  unsubscribeTyping: vi.fn(() => Promise.resolve()),
  setTyping: vi.fn(() => Promise.resolve()),
  incognitoGet: vi.fn(() => new Promise(() => {})),
  loadDraft: vi.fn(() => Promise.resolve(null)),
  saveDraft: vi.fn(() => Promise.resolve()),
  keepDraft: vi.fn(() => Promise.resolve()),
  clearDraft: vi.fn(() => Promise.resolve()),
  loadRemoteDraft: vi.fn(() => Promise.resolve(null)),
  mirrorDraft: vi.fn(() => Promise.resolve()),
  clearDraftMirror: vi.fn(() => Promise.resolve()),
}));

import { ConversationBody, FILES_NOT_SENT } from "@/components/chat/conversation-body";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import {
  type ConversationStores,
  ConversationStoresProvider,
  createConversationStores,
} from "@/lib/stores/conversation-stores";

const ACCOUNT = "acct";
const ROOM = "!room:example.org";

/** The room's one failed message, under the key `view` draws it with. */
function failed(view: number): TimelineBatch {
  return {
    ops: [
      {
        op: "reset",
        items: [
          {
            kind: "message",
            key: `v${view}-3`,
            sender: "@me:example.org",
            senderDisplayName: null,
            body: "not sent",
            timestamp: 1,
            isOwn: true,
            sendState: "failed",
            isEdited: false,
            reply: null,
            reactions: [],
            media: null,
            readers: [],
          },
        ],
      },
    ],
  };
}

function Conversation({
  stores,
  name,
  room = ROOM,
}: {
  stores: ConversationStores;
  name: string;
  room?: string;
}) {
  return (
    <section aria-label={name}>
      <ConversationStoresProvider value={stores}>
        <ConversationBody
          accountId={ACCOUNT}
          roomId={room}
          followsSearch={false}
          acceptsWindowDrops={false}
        />
      </ConversationStoresProvider>
    </section>
  );
}

/** What the page may ask of its document, which is not always what the window's events said last. */
const front = { hasFocus: true, visible: true };

/**
 * The window under test comes to the front or leaves it. As in WebKit, `document.hasFocus()` still
 * answers what was before the event while the event is heard, and here it stays wrong.
 */
function windowIs(at: { focused?: boolean; visible?: boolean }) {
  act(() => {
    if (at.focused !== undefined) {
      front.hasFocus = !at.focused;
      window.dispatchEvent(new Event(at.focused ? "focus" : "blur"));
    }
    if (at.visible !== undefined) {
      front.visible = at.visible;
      document.dispatchEvent(new Event("visibilitychange"));
    }
  });
}

/** jsdom's own side of `of`: a script cannot make an event that is trusted. */
function inner<T>(of: object): T {
  const impl = Object.getOwnPropertySymbols(of).find(({ description }) => description === "impl");
  return Reflect.get(of, impl ?? "") as T;
}

/** The person presses `at`: an event the browser made, on the way every event takes. */
function personDoes(press: string, at: Element) {
  const event = inner<Event & { isTrusted: boolean }>(new Event(press, { bubbles: true }));
  event.isTrusted = true;
  act(() => inner<{ _dispatch: (event: Event) => void }>(at)._dispatch(event));
}

beforeEach(() => {
  vi.clearAllMocks();
  vi.spyOn(document, "hasFocus").mockImplementation(() => front.hasFocus);
  vi.spyOn(document, "visibilityState", "get").mockImplementation(() =>
    front.visible ? "visible" : "hidden",
  );
  windowIs({ focused: true, visible: true });
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("a room open in two conversations", () => {
  it("retries, sends and marks read through the view each act was made in", async () => {
    let next = 41;
    calls.subscribeTimeline.mockImplementation(
      (_a: string, _r: string, onBatch: (batch: TimelineBatch) => void) => {
        const view = next++;
        onBatch(failed(view));
        return Promise.resolve(view);
      },
    );
    render(
      <>
        <Conversation stores={createConversationStores()} name="first" />
        <Conversation stores={createConversationStores()} name="second" />
      </>,
    );
    for (const [name, view] of [
      ["first", 41],
      ["second", 42],
    ] as const) {
      const conversation = within(screen.getByRole("region", { name }));
      await waitFor(() => expect(calls.markRoomRead).toHaveBeenCalledWith(ACCOUNT, ROOM, view));
      fireEvent.click(await conversation.findByRole("button", { name: /retry/i }));
      expect(calls.retrySend).toHaveBeenLastCalledWith(ACCOUNT, ROOM, view, `v${view}-3`);
      const field = conversation.getByRole("textbox");
      fireEvent.change(field, { target: { value: `from ${name}` } });
      fireEvent.keyDown(field, { key: "Enter" });
      await waitFor(() =>
        expect(calls.sendText).toHaveBeenLastCalledWith(
          ACCOUNT,
          ROOM,
          view,
          `from ${name}`,
          undefined,
        ),
      );
    }
    expect(calls.sendText).toHaveBeenCalledTimes(2);
  });

  it("does nothing until its view is known", async () => {
    let answer: (view: number) => void = () => {};
    calls.subscribeTimeline.mockImplementation(
      (_a: string, _r: string, onBatch: (batch: TimelineBatch) => void) => {
        onBatch(failed(7));
        return new Promise<number>((resolve) => {
          answer = resolve;
        });
      },
    );
    render(<Conversation stores={createConversationStores()} name="only" />);
    fireEvent.click(await screen.findByRole("button", { name: /retry/i }));
    expect(screen.getByRole("textbox")).toBeDisabled();
    expect(calls.retrySend).not.toHaveBeenCalled();
    expect(calls.markRoomRead).not.toHaveBeenCalled();
    await act(async () => answer(7));
    expect(screen.getByRole("textbox")).toBeEnabled();
    fireEvent.click(screen.getByRole("button", { name: /retry/i }));
    expect(calls.retrySend).toHaveBeenCalledWith(ACCOUNT, ROOM, 7, "v7-3");
    expect(calls.markRoomRead).toHaveBeenCalledWith(ACCOUNT, ROOM, 7);
  });
});

describe("what is marked read", () => {
  /** The room open in view 7, and how a message arrives in it. */
  function room() {
    let stream: (batch: TimelineBatch) => void = () => {};
    calls.subscribeTimeline.mockImplementation(
      (_a: string, _r: string, onBatch: (batch: TimelineBatch) => void) => {
        stream = onBatch;
        onBatch(failed(7));
        return Promise.resolve(7);
      },
    );
    render(<Conversation stores={createConversationStores()} name="only" />);
    return (key: string) =>
      act(() => {
        const [reset] = failed(7).ops;
        if (reset?.op !== "reset" || reset.items[0] === undefined) throw new Error("no message");
        stream({ ops: [{ op: "pushBack", item: { ...reset.items[0], key } }] });
      });
  }
  const marked = () => calls.markRoomRead.mock.calls.length;
  const later = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));

  it("is only what came while the window was in front, and the rest on return", async () => {
    vi.useFakeTimers();
    windowIs({ focused: false });
    const arrives = room();
    await later(3000);
    expect(marked()).toBe(0);
    // In front: the opening at once, and what is there once it settled.
    windowIs({ focused: true });
    expect(marked()).toBe(1);
    await later(1000);
    expect(marked()).toBe(2);

    // Behind another window nobody reads what arrives.
    windowIs({ focused: false });
    arrives("v7-4");
    await later(5000);
    expect(marked()).toBe(2);
    windowIs({ focused: true });
    await later(1000);
    expect(marked()).toBe(3);

    // Nor when it is minimised, even while it still counts as focused.
    windowIs({ visible: false });
    arrives("v7-5");
    await later(5000);
    expect(marked()).toBe(3);
    windowIs({ visible: true });
    await later(1000);
    expect(marked()).toBe(4);

    // Coming back to nothing new marks nothing.
    windowIs({ focused: false });
    windowIs({ focused: true });
    await later(5000);
    expect(marked()).toBe(4);
    expect(new Set(calls.markRoomRead.mock.calls.map((call) => String(call)))).toEqual(
      new Set([`${ACCOUNT},${ROOM},7`]),
    );
  });

  it("is in front again with any press or key in it, though its focus was not heard", async () => {
    vi.useFakeTimers();
    const arrives = room();
    await later(1000);
    let seen = marked();
    // Something on the page that keeps its presses and keys to itself.
    const button = document.body.appendChild(document.createElement("button"));
    try {
      for (const press of ["pointerdown", "keydown"]) {
        button.addEventListener(press, (event) => event.stopPropagation());
        windowIs({ focused: false });
        arrives(`v7-${press}`);
        await later(5000);
        // One a script made up is nobody's.
        act(() => {
          button.dispatchEvent(new Event(press, { bubbles: true }));
        });
        await later(5000);
        expect(marked(), press).toBe(seen);
        personDoes(press, button);
        await later(1000);
        seen += 1;
        expect(marked(), press).toBe(seen);
      }
    } finally {
      button.remove();
    }
  });

  it("is looked at once more when the receipt goes out", async () => {
    vi.useFakeTimers();
    const arrives = room();
    await later(1000);
    expect(marked()).toBe(2);
    arrives("v7-4");
    await later(900);
    // Hidden, and no event of it came yet.
    front.visible = false;
    await later(5000);
    expect(marked()).toBe(2);
    // Nor does one come when it is back: what arrived is marked all the same.
    front.visible = true;
    await later(1000);
    expect(marked()).toBe(3);
  });

  it("goes by what is on screen on a phone, whose page has no focus until it is touched", async () => {
    capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: true });
    try {
      windowIs({ focused: false });
      room();
      await waitFor(() => expect(marked()).toBe(1));
    } finally {
      capabilitiesStore.setState({ hydrated: false });
    }
  });
});

describe("leaving a room", () => {
  const OTHER = "!other:example.org";

  /** Each subscription is the next view, from 41, and draws the failed message. */
  function views() {
    let next = 41;
    calls.subscribeTimeline.mockImplementation(
      (_a: string, _r: string, onBatch: (batch: TimelineBatch) => void) => {
        const view = next++;
        onBatch(failed(view));
        return Promise.resolve(view);
      },
    );
  }

  it("marks each room read through its own view, and never with the last room's", async () => {
    views();
    const stores = createConversationStores();
    const { rerender } = render(<Conversation stores={stores} name="only" />);
    await waitFor(() => expect(calls.markRoomRead).toHaveBeenCalledTimes(1));
    rerender(<Conversation stores={stores} name="only" room={OTHER} />);
    await waitFor(() => expect(calls.markRoomRead).toHaveBeenCalledTimes(2));
    expect(calls.markRoomRead.mock.calls).toEqual([
      [ACCOUNT, ROOM, 41],
      [ACCOUNT, OTHER, 42],
    ]);
  });

  it("keeps the files its closed view did not send in that room, and says so", async () => {
    views();
    const stores = createConversationStores();
    const file = (name: string) => ({
      id: name,
      kind: "path" as const,
      path: `/files/${name}`,
      filename: name,
    });
    const { rerender } = render(<Conversation stores={stores} name="only" />);
    await waitFor(() => expect(screen.getByRole("textbox")).toBeEnabled());
    act(() => stores.attachments.getState().addMany([file("a"), file("b"), file("c")]));

    let sent: () => void = () => {};
    calls.sendAttachmentPath.mockImplementationOnce(
      () =>
        new Promise<void>((resolve) => {
          sent = resolve;
        }),
    );
    calls.sendAttachmentPath.mockImplementationOnce(() =>
      Promise.reject({ code: "sendFailed", message: "closed", accountId: null, retriable: true }),
    );
    fireEvent.click(screen.getByRole("button", { name: "Send message" }));
    await waitFor(() => expect(calls.sendAttachmentPath).toHaveBeenCalledTimes(1));
    // The person leaves while the first is on its way; the second meets a closed view.
    rerender(<Conversation stores={stores} name="only" room={OTHER} />);
    await waitFor(() => expect(stores.timeline.getState().view).toBe(42));
    await act(async () => sent());
    await waitFor(() => expect(calls.toast).toHaveBeenCalledWith(FILES_NOT_SENT));
    expect(calls.sendAttachmentPath).toHaveBeenCalledTimes(2);
    expect(stores.attachments.getState().pending).toEqual([]);

    rerender(<Conversation stores={stores} name="only" />);
    await waitFor(() =>
      expect(stores.attachments.getState().pending).toEqual([file("b"), file("c")]),
    );
  });
});
