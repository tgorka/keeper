/**
 * One room open in two windows, whose composers keep its unsent text in one row (D-52): what is typed
 * in one and not sent outlives a message sent from the other, whichever comes first, and a text that
 * was sent never comes back.
 */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  loadDraft: vi.fn(),
  saveDraft: vi.fn(),
  clearDraft: vi.fn(),
  loadRemoteDraft: vi.fn(async () => null),
  mirrorDraft: vi.fn(async () => undefined),
  clearDraftMirror: vi.fn(async () => undefined),
  frontendErrorReport: vi.fn(async () => undefined),
}));

import { Composer, DRAFT_NOT_SAVED } from "@/components/chat/composer";
import { forgetRowsForTest } from "@/components/chat/unsent-text";
import { clearDraft, loadDraft, loadRemoteDraft, saveDraft } from "@/lib/ipc/client";
import type { HeldSendVm } from "@/lib/ipc/gen/HeldSendVm";
import type { TimelineItemVm } from "@/lib/ipc/gen/TimelineItemVm";
import { accountsStore } from "@/lib/stores/accounts";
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

/** One window's composer, and what a person does in it. */
function windowOf(onSend = async (body: string) => shows(body)) {
  const stores = createConversationStores();
  open.push(stores);
  const { container, unmount } = render(
    <ConversationStoresProvider value={stores}>
      <Composer accountId="a" roomId="!r:h" onSend={onSend} />
    </ConversationStoresProvider>,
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
  accountsStore.setState({ hydrated: false, accounts: [] });
  forgetRowsForTest();
  vi.mocked(loadRemoteDraft).mockReset().mockResolvedValue(null);
  vi.mocked(loadDraft)
    .mockReset()
    .mockImplementation(async () => row);
  vi.mocked(saveDraft)
    .mockReset()
    .mockImplementation(async (_account, _room, body) => {
      row = body;
    });
  vi.mocked(clearDraft)
    .mockReset()
    .mockImplementation(async () => {
      row = null;
    });
});
afterEach(() => {
  cleanup();
  draftsStore.getState().clear();
  outboxStore.getState().clear();
});

describe("what was typed here and not sent", () => {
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
  });

  it("is kept when this window closes first and the message goes after it", async () => {
    const [here, there] = [windowOf(), windowOf()];
    await settle();
    there.type("typed there");
    await saved();
    here.type("typed here");
    await here.close();
    expect(row).toBe("typed here");
    await there.send();
    expect(row).toBe("typed here");
    // The chat goes on saying that a text of the person's waits in it.
    expect(draftsStore.getState().keys.has("a !r:h")).toBe(true);
  });

  it("is kept when the other window begins to write only after this one closed", async () => {
    const [here, there] = [windowOf(), windowOf()];
    await settle();
    here.type("typed here");
    await saved();
    await here.close();
    there.type("typed there");
    await saved();
    await there.send();
    expect(row).toBe("typed here");
    // Nor does the next message take it: it stands there until it is read or sent.
    there.type("another");
    await saved();
    await there.send();
    expect(row).toBe("typed here");
    expect(draftsStore.getState().keys.has("a !r:h")).toBe(true);
  });

  it("is kept while the other window leaves the chat with its own text and comes back to send it", async () => {
    const [here, there] = [windowOf(), windowOf()];
    await settle();
    here.type("typed here");
    await saved();
    await here.close();
    there.type("typed there");
    await saved();
    await there.close();
    const again = windowOf();
    await waitFor(() => expect(again.field).toHaveValue("typed there"));
    await again.send();
    expect(row).toBe("typed here");
  });

  it("is kept when the other window only took over another device's text", async () => {
    const [here, there] = [windowOf(), windowOf()];
    await settle();
    here.type("typed here");
    await saved();
    await here.close();
    act(() => draftsStore.getState().applyRemote("a", "!r:h", "from the phone", 1));
    await waitFor(() => expect(there.field).toHaveValue("from the phone"));
    await saved();
    await there.close();
    expect(row).toBe("typed here");
  });

  it("is kept when another message of the person's comes meanwhile", async () => {
    const [here, there] = [windowOf(), windowOf()];
    await settle();
    here.type("typed here");
    await saved();
    await here.close();
    there.type("typed there");
    await saved();
    act(() => shows("from the phone"));
    await there.send();
    expect(row).toBe("typed here");
  });

  it.each([
    ["as long and alike but for the end", "x".repeat(2000), "x".repeat(1999)],
    ["the same words as an earlier message from there", "ok", "ok"],
  ])("is told from the other's: %s", async (_, typed, earlier) => {
    const [here, there] = [windowOf(), windowOf()];
    await settle();
    there.type(earlier);
    await saved();
    await there.send();
    here.type(typed);
    await saved();
    await here.close();
    there.type("typed there");
    await saved();
    await there.send();
    expect(row).toBe(typed);
  });

  it("is not saved over before it was read, however slowly the row answers", async () => {
    const [here, there] = [windowOf(), windowOf()];
    await settle();
    here.type("typed here");
    await saved();
    await here.close();
    // The answer takes longer than the save would.
    vi.mocked(loadDraft).mockImplementation(async () => {
      await new Promise((resolve) => setTimeout(resolve, 60));
      return row;
    });
    there.type("typed there");
    await saved();
    await saved();
    await there.send();
    await saved();
    expect(row).toBe("typed here");
  });

  it("is not saved over where the row cannot be read, and the person is told", async () => {
    const [here, there] = [windowOf(), windowOf()];
    await settle();
    here.type("typed here");
    await saved();
    await here.close();
    vi.mocked(loadDraft).mockRejectedValue({ code: "internal", message: "locked" });
    there.type("typed there");
    await saved();
    expect(row).toBe("typed here");
    expect(await screen.findByText(DRAFT_NOT_SAVED)).toBeInTheDocument();
  });

  it("is saved in the order it was typed, though the row answers out of order", async () => {
    const here = windowOf();
    await settle();
    const waits: (() => void)[] = [];
    vi.mocked(loadDraft).mockImplementation(
      () => new Promise((resolve) => waits.push(() => resolve(row))),
    );
    here.type("typed");
    await saved();
    here.type("typed here");
    await saved();
    expect(waits).toHaveLength(2);
    await act(async () => waits[1]());
    await act(async () => waits[0]());
    expect(row).toBe("typed here");
  });

  it("is kept when the other window wrote something too and then emptied its field", async () => {
    const [here, there] = [windowOf(), windowOf()];
    await settle();
    here.type("typed here");
    await saved();
    await here.close();
    there.type("typed there");
    await saved();
    there.type("");
    await saved();
    expect(row).toBe("typed here");
  });

  it("is kept in its last form when this window closes after the other gave it back", async () => {
    const [here, there] = [windowOf(), windowOf()];
    await settle();
    here.type("typed");
    await saved();
    there.type("typed there");
    await saved();
    here.type("typed here, to the end");
    // Closed before the last words were saved.
    await there.send();
    await here.close();
    expect(row).toBe("typed here, to the end");
  });

  it.each([
    ["ok", "Looks good"],
    ["ok", "okay then"],
    ["//etc/hosts is wrong", "hello"],
    ["/me waves", "hello"],
  ])("is not taken for sent because of another message: %j and %j", async (typed, message) => {
    const [here, there] = [windowOf(), windowOf()];
    await settle();
    here.type(typed);
    await saved();
    there.type(message);
    await saved();
    await there.send();
    await here.close();
    expect(row).toBe(typed);
  });

  it("marks the chat again once it is put back", async () => {
    const here = windowOf();
    await settle();
    here.type("typed here");
    await saved();
    row = null;
    draftsStore.getState().mark("a", "!r:h", false);
    await here.close();
    expect(row).toBe("typed here");
    expect(draftsStore.getState().keys.has("a !r:h")).toBe(true);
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
    row = null;
    await here.close();
    expect(row).toBe("typed here");
  });
});

it("keeps what is typed while the row of a message just sent is still being taken away", async () => {
  const here = windowOf();
  await settle();
  here.type("typed here");
  await saved();
  let answer = () => {};
  vi.mocked(loadDraft).mockImplementationOnce(
    () => new Promise((resolve) => (answer = () => resolve(row))),
  );
  await here.send();
  here.type("the next one");
  await saved();
  expect(row).toBe("the next one");
  await act(async () => answer());
  expect(row).toBe("the next one");
});

it("keeps what stood in the row where the person typed before it was read", async () => {
  row = "typed there";
  let answer = () => {};
  vi.mocked(loadDraft).mockImplementationOnce(
    () => new Promise((resolve) => (answer = () => resolve("typed there"))),
  );
  const here = windowOf();
  here.type("typed here");
  await act(async () => answer());
  expect(here.field).toHaveValue("typed here");
  await saved();
  await here.send();
  expect(row).toBe("typed there");
});

it("does not bring back what Undo gave back and was then sent", async () => {
  const here = windowOf();
  await settle();
  here.type("mine");
  await saved();
  // Rust puts what it gives back into the row itself (`cancel_held_send`).
  row = "given back";
  act(() => open[0].composer.getState().restore("a", "!r:h", "given back"));
  await saved();
  await here.send();
  expect(row).toBeNull();
  await here.close();
  expect(row).toBeNull();
});

it("keeps both when Undo gives a message back over what is being written", async () => {
  const here = windowOf();
  await settle();
  here.type("mine");
  await saved();
  act(() => open[0].composer.getState().restore("a", "!r:h", "given back"));
  expect(here.field).toHaveValue("given back\n\nmine");
  await saved();
  expect(row).toBe("given back\n\nmine");
});

it("keeps what is typed while an earlier message from here is still on its way", async () => {
  // Undo holds it: it shows in the room only after the next one was begun with the same words.
  const here = windowOf(async () => undefined);
  await settle();
  here.type("thanks, all of you");
  await here.send();
  here.type("thanks");
  await saved();
  act(() => shows("thanks, all of you"));
  expect(draftsStore.getState().keys.has("a !r:h")).toBe(true);
  row = null;
  await here.close();
  expect(row).toBe("thanks");
});

describe("what was sent", () => {
  it("does not come back when this window closes after sending it", async () => {
    const here = windowOf();
    await settle();
    here.type("typed here");
    await saved();
    await here.send();
    expect(row).toBeNull();
    await here.close();
    expect(row).toBeNull();
  });

  it("does not come back when this window closes while it is being sent", async () => {
    let sent = () => {};
    const here = windowOf(() => new Promise<void>((resolve) => (sent = resolve)));
    await settle();
    here.type("typed here");
    await here.send();
    await here.close();
    await act(async () => sent());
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
    // Sent as it is, or with more after it.
    there.type("typed here, and finished there");
    await there.send();
    expect(here.field).toHaveValue("typed here");
    await here.close();
    expect(row).toBeNull();
    expect(draftsStore.getState().keys.has("a !r:h")).toBe(false);
  });

  it.each([
    ["//etc is wrong", "/etc is wrong"],
    ["/me waves", "waves"],
    ["a longer text cut in the mid", "a longer text cut in the middle of a word"],
  ])("does not come back in another form: %j went as %j", async (typed, went) => {
    const here = windowOf();
    await settle();
    here.type(typed);
    await saved();
    row = null;
    act(() => shows(went));
    await here.close();
    expect(row).toBeNull();
  });

  it("does not come back from the window that set it aside", async () => {
    const [here, there] = [windowOf(), windowOf()];
    await settle();
    here.type("typed");
    await saved();
    there.type("typed there");
    await saved();
    here.type("typed here, and sent");
    await here.send();
    await there.send();
    expect(row).toBeNull();
  });

  it("leaves no mark on the chat, however late the row goes", async () => {
    const here = windowOf();
    await settle();
    here.type("typed here");
    await saved();
    act(() => shows("typed here"));
    await settle();
    row = null;
    await act(() => new Promise<void>((resolve) => setTimeout(resolve, 1100)));
    expect(draftsStore.getState().keys.has("a !r:h")).toBe(false);
    await here.close();
    expect(row).toBeNull();
  });

  it("does not come back when its account signs out", async () => {
    accountsStore.setState({ hydrated: true, accounts: [] });
    const here = windowOf();
    await settle();
    here.type("typed here");
    row = null;
    await here.close();
    await saved();
    expect(row).toBeNull();
  });

  it("keeps the chat's mark where the row still holds the text", async () => {
    // A message from another device says the same: nothing was taken away here.
    const here = windowOf();
    await settle();
    here.type("typed here");
    await saved();
    act(() => shows("typed here"));
    await settle();
    expect(row).toBe("typed here");
    expect(draftsStore.getState().keys.has("a !r:h")).toBe(true);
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

  it("is not taken for sent because the same words were said long ago", async () => {
    const [here, there] = [windowOf(), windowOf()];
    await settle();
    here.type("ok");
    await saved();
    // An older page of the room is read.
    act(() => shows("ok", 90));
    there.type("typed there");
    await saved();
    await there.send();
    await here.close();
    expect(row).toBe("ok");
  });

  it("does not come back where it was only shown here", async () => {
    row = "typed there";
    const here = windowOf();
    await waitFor(() => expect(here.field).toHaveValue("typed there"));
    row = null;
    await here.close();
    // Nor where another device's text was taken over untouched.
    vi.mocked(loadRemoteDraft).mockResolvedValue({ body: "from the phone", updatedTs: 1 });
    const again = windowOf();
    await waitFor(() => expect(again.field).toHaveValue("from the phone"));
    await saved();
    row = null;
    await again.close();
    expect(row).toBeNull();
    expect(screen.queryByRole("textbox")).toBeNull();
  });

  it("does not come back when the person emptied the field", async () => {
    const here = windowOf();
    await settle();
    here.type("typed here");
    await saved();
    here.type("");
    await saved();
    await here.close();
    expect(row).toBeNull();
  });
});
