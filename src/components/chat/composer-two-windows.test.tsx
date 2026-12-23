/**
 * One room open in two windows, whose composers keep its unsent text in one row (D-53), the last one
 * written: what is written in one and not sent outlives a message sent from the other, whichever comes
 * first, and a text that was sent never comes back.
 */
import { act, cleanup, fireEvent, render, waitFor, within } from "@testing-library/react";
import { type ReactNode, useEffect } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  loadDraft: vi.fn(),
  saveDraft: vi.fn(),
  keepDraft: vi.fn(),
  clearDraft: vi.fn(),
  loadRemoteDraft: vi.fn(async () => null),
  mirrorDraft: vi.fn(async () => undefined),
  clearDraftMirror: vi.fn(async () => undefined),
  frontendErrorReport: vi.fn(async () => undefined),
}));

import { Composer } from "@/components/chat/composer";
import { clearDraft, keepDraft, loadDraft, loadRemoteDraft, saveDraft } from "@/lib/ipc/client";
import type { HeldSendVm } from "@/lib/ipc/gen/HeldSendVm";
import type { TimelineItemVm } from "@/lib/ipc/gen/TimelineItemVm";
import {
  type ConversationStores,
  ConversationStoresProvider,
  createConversationStores,
} from "@/lib/stores/conversation-stores";
import { draftsStore } from "@/lib/stores/drafts";
import { outboxStore } from "@/lib/stores/outbox";

/** The one row the two windows share. */
let row: string | null;
/** Each window's stores: what is sent shows in both. */
let open: ConversationStores[];
let sends: number;

/** So much of a text Rust keeps, and says so after it (`cap_draft_body`). */
const asKept = (text: string) =>
  text.length > 16_384 ? `${text.slice(0, 16_384)}\n\n[keeper: clipped]` : text;

const settle = () => act(async () => {});
const saved = () => act(() => new Promise<void>((resolve) => setTimeout(resolve, 250)));

/** The room says `body`, as the person's own message, in every window that shows it. */
function shows(body: string, minutesAgo = 0) {
  sends += 1;
  const item = {
    kind: "message",
    key: `own-${sends}`,
    isOwn: true,
    body,
    timestamp: Date.now() - minutesAgo * 60_000,
  } as TimelineItemVm;
  for (const { timeline } of open) {
    timeline.getState().applyBatch({ ops: [{ op: "pushBack", item }], pagination: null } as never);
  }
}

/** The open chat around a composer: as it goes, it empties the timeline before the composer hears of it. */
function OpenChat({ stores, children }: { stores: ConversationStores; children: ReactNode }) {
  useEffect(() => () => stores.timeline.getState().clear(), [stores]);
  return <ConversationStoresProvider value={stores}>{children}</ConversationStoresProvider>;
}

/** One window's composer, and what a person does in it. */
function windowOf(onSend = async (body: string) => shows(body)) {
  const stores = createConversationStores();
  open.push(stores);
  const { container, unmount } = render(
    <OpenChat stores={stores}>
      <Composer accountId="a" roomId="!r:h" onSend={onSend} />
    </OpenChat>,
  );
  const field = within(container).getByRole<HTMLTextAreaElement>("textbox", { name: "Message" });
  return {
    field,
    type: (value: string) => fireEvent.change(field, { target: { value } }),
    send: async () => {
      fireEvent.keyDown(field, { key: "Enter" });
      await settle();
      await settle();
    },
    close: async () => {
      open = open.filter((one) => one !== stores);
      unmount();
      await settle();
    },
  };
}

beforeEach(() => {
  row = null;
  open = [];
  sends = 0;
  draftsStore.getState().clear();
  outboxStore.getState().clear();
  vi.mocked(loadRemoteDraft).mockReset().mockResolvedValue(null);
  vi.mocked(loadDraft)
    .mockReset()
    .mockImplementation(async () => row);
  vi.mocked(saveDraft)
    .mockReset()
    .mockImplementation(async (_account, _room, body) => {
      row = asKept(body);
    });
  // As Rust: both are decided as they are written (`keep_draft`, `delete_own_draft`).
  vi.mocked(keepDraft)
    .mockReset()
    .mockImplementation(async (_account, _room, body) => {
      row ??= asKept(body);
    });
  vi.mocked(clearDraft)
    .mockReset()
    .mockImplementation(async (_account, _room, own) => {
      if (row !== null && own?.every((text) => asKept(text) !== row)) return true;
      row = null;
      return false;
    });
});
afterEach(() => {
  cleanup();
  draftsStore.getState().clear();
  outboxStore.getState().clear();
});

describe("what was written here and not sent", () => {
  it.each([
    ["saved here last", ["there", "here"]],
    ["saved there last", ["here", "there"]],
  ])("is kept when a message goes from the other window first, %s", async (_, order) => {
    const [here, there] = [windowOf(), windowOf()];
    await settle();
    for (const where of order) {
      (where === "here" ? here : there).type(`typed ${where}`);
      await saved();
    }
    await there.send();
    expect(there.field).toHaveValue("");
    await here.close();
    expect(row).toBe("typed here");
    // The chat goes on saying that a text of the person's waits in it.
    expect(draftsStore.getState().keys.has("a !r:h")).toBe(true);
  });

  it("is kept when this window closes first and the message goes after it", async () => {
    const [here, there] = [windowOf(), windowOf()];
    await settle();
    there.type("typed there");
    await saved();
    here.type("typed here");
    await here.close();
    await there.send();
    expect(row).toBe("typed here");
    expect(draftsStore.getState().keys.has("a !r:h")).toBe(true);
  });

  it("is kept when the other window empties its field", async () => {
    const [here, there] = [windowOf(), windowOf()];
    await settle();
    there.type("typed there");
    await saved();
    here.type("typed here");
    await here.close();
    there.type("");
    await saved();
    expect(row).toBe("typed here");
  });

  it("is kept where the other window went on with it, and it is sent from here", async () => {
    const here = windowOf();
    await settle();
    here.type("typed");
    await saved();
    const there = windowOf();
    await waitFor(() => expect(there.field).toHaveValue("typed"));
    there.type("typed, and gone on with");
    await saved();
    await here.send();
    expect(row).toBe("typed, and gone on with");
  });

  it("leaves alone what was written in the other window since", async () => {
    const [here, there] = [windowOf(), windowOf()];
    await settle();
    here.type("typed here");
    await saved();
    there.type("typed there, later");
    await saved();
    await here.close();
    expect(row).toBe("typed there, later");
  });

  it("is kept when its sending failed", async () => {
    const here = windowOf(async () => {
      throw new Error("offline");
    });
    await settle();
    here.type("typed here");
    await here.send();
    await saved();
    row = null;
    await here.close();
    expect(row).toBe("typed here");
  });

  it("is not taken for sent because the same words were said before", async () => {
    const here = windowOf();
    await settle();
    act(() => shows("ok", 1));
    here.type("ok");
    await saved();
    row = null;
    await here.close();
    expect(row).toBe("ok");
  });

  it("is kept while the row of a message just sent is still being deleted", async () => {
    const here = windowOf();
    await settle();
    here.type("typed here");
    await saved();
    let deleted = () => {};
    vi.mocked(clearDraft).mockImplementationOnce(async () => {
      await new Promise<void>((resolve) => (deleted = resolve));
      row = null;
      return false;
    });
    await here.send();
    here.type("the next one");
    await saved();
    await act(async () => deleted());
    await settle();
    expect(row).toBe("the next one");
  });
});

describe("what was sent", () => {
  it.each([
    ["short", "typed here"],
    // Rust keeps so much of it, and says so after it.
    ["longer than is kept", "x".repeat(17_000)],
  ])("does not come back when this window closes after sending it: %s", async (_, text) => {
    const here = windowOf();
    await settle();
    here.type(text);
    await saved();
    await here.send();
    expect(row).toBeNull();
    await here.close();
    expect(row).toBeNull();
    expect(draftsStore.getState().keys.has("a !r:h")).toBe(false);
  });

  it("does not come back when this window closes while it is being sent", async () => {
    let sent = () => {};
    const here = windowOf(() => new Promise<void>((resolve) => (sent = resolve)));
    await settle();
    here.type("typed here");
    await here.send();
    await here.close();
    // Nobody knows yet whether it goes: it is kept until then.
    expect(row).toBe("typed here");
    await act(async () => sent());
    await settle();
    expect(row).toBeNull();
  });

  it("does not come back in an older form when its last save had failed", async () => {
    const here = windowOf();
    await settle();
    here.type("typed");
    await saved();
    vi.mocked(saveDraft).mockRejectedValueOnce({ code: "internal", message: "The disk is full." });
    here.type("typed here");
    await saved();
    expect(row).toBe("typed");
    await here.send();
    expect(row).toBeNull();
  });

  it("does not come back while its save is still on its way", async () => {
    const here = windowOf();
    await settle();
    let kept = () => {};
    vi.mocked(saveDraft).mockImplementationOnce(async (_account, _room, body) => {
      row = body;
      await new Promise<void>((resolve) => (kept = resolve));
    });
    here.type("typed here");
    await saved();
    await here.send();
    // Deleted right after it: one write of a chat is under way at a time.
    await act(async () => kept());
    await settle();
    expect(row).toBeNull();
  });

  it("does not come back where the other window read it from here and sent it", async () => {
    const here = windowOf();
    await settle();
    here.type("typed here");
    await saved();
    const there = windowOf();
    await waitFor(() => expect(there.field).toHaveValue("typed here"));
    await there.send();
    expect([here.field.value, row]).toEqual(["typed here", null]);
    await here.close();
    expect(row).toBeNull();
  });

  it("does not come back where it is held for Undo", async () => {
    const here = windowOf();
    await settle();
    here.type("typed here");
    await saved();
    row = null;
    const held = { id: "h1", body: "typed here", heldAtMs: Date.now() } as HeldSendVm;
    act(() => outboxStore.getState().applySnapshot("a", "!r:h", [held]));
    await here.close();
    expect(row).toBeNull();
  });

  it("does not come back once Undo gave it back and it was sent again", async () => {
    const here = windowOf();
    await settle();
    // Rust keeps what it gives back itself (`cancel_held_send`).
    row = "given back";
    act(() => open[0].composer.getState().restore("a", "!r:h", "given back"));
    await here.send();
    expect(row).toBeNull();
  });

  it("does not come back where it was only shown here, or emptied", async () => {
    row = "typed there";
    const here = windowOf();
    await waitFor(() => expect(here.field).toHaveValue("typed there"));
    row = null;
    await here.close();
    expect(row).toBeNull();
    const again = windowOf();
    await settle();
    again.type("typed here");
    await saved();
    again.type("");
    await saved();
    await again.close();
    expect(row).toBeNull();
  });
});

describe("what Undo gives back", () => {
  /** Undo in `there`: Rust puts the text before what is kept (`cancel_held_send`), and answers it. */
  const undo = (there: ConversationStores, text: string, kept = row) => {
    row = kept === null ? text : `${text}\n\n${kept}`;
    act(() => there.composer.getState().restore("a", "!r:h", text));
  };

  it("comes before what the person writes in that chat, and the caret stands at the end", async () => {
    const here = windowOf();
    await settle();
    here.type("mine");
    await saved();
    // The last words are not saved yet.
    here.type("mine, and more");
    here.field.setSelectionRange(2, 2);
    undo(open[0], "given back");
    await saved();
    const both = "given back\n\nmine, and more";
    expect([here.field.value, row]).toEqual([both, both]);
    expect([here.field.selectionStart, here.field.selectionEnd]).toEqual([
      both.length,
      both.length,
    ]);
    // Sent, all of it is gone.
    await here.send();
    expect([here.field.value, row]).toEqual(["", null]);
  });

  it.each([
    "here",
    "in the messages window",
  ])("replaces nothing that is written %s", async (where) => {
    const [main, messages] = [windowOf(), windowOf()];
    await settle();
    const [writes, other] = where === "here" ? [main, messages] : [messages, main];
    writes.type("mine");
    await saved();
    // Undo is pressed in the other one, whose field is empty.
    undo(open[where === "here" ? 1 : 0], "given back");
    await saved();
    expect(writes.field).toHaveValue("mine");
    expect([other.field.value, row]).toEqual(["given back\n\nmine", "given back\n\nmine"]);
    await writes.close();
    await other.close();
    expect(row).toBe("given back\n\nmine");
  });

  it("comes before what was kept of a chat that no window shows, once it is opened", async () => {
    row = "given back\n\nmine";
    const here = windowOf();
    // It waited for the chat (`useHeldRestores`), and comes before the kept draft was read.
    act(() => open[0].composer.getState().restore("a", "!r:h", "given back"));
    await saved();
    expect([here.field.value, row]).toEqual(["given back\n\nmine", "given back\n\nmine"]);
  });

  it("is not lost where the row is read before the field shows it", async () => {
    row = "given back\n\nmine";
    const here = windowOf();
    vi.mocked(loadDraft).mockReturnValue({
      // biome-ignore lint/suspicious/noThenProperty: a read that is answered at once.
      then: (read: (kept: string | null) => void) => read(row),
    } as unknown as Promise<string | null>);
    act(() => open[0].composer.getState().restore("a", "!r:h", "given back"));
    await saved();
    expect([here.field.value, row]).toEqual(["given back\n\nmine", "given back\n\nmine"]);
  });

  it("comes before what was kept, also where Rust could not put it there", async () => {
    row = "mine";
    const here = windowOf();
    act(() => open[0].composer.getState().restore("a", "!r:h", "given back"));
    await saved();
    expect([here.field.value, row]).toEqual(["given back\n\nmine", "given back\n\nmine"]);
  });

  it.each([
    ["mine", "mine"],
    ["mine", "mine\n\nand more"],
  ])("comes once where %j stands there already: %j", async (text, stands) => {
    row = stands;
    const here = windowOf();
    await waitFor(() => expect(here.field).toHaveValue(stands));
    act(() => open[0].composer.getState().restore("a", "!r:h", text));
    await saved();
    expect([here.field.value, row]).toEqual([stands, stands]);
  });
});
