/**
 * Another program's draft above the composer (Companion E05 S5), over the real composer: it goes in
 * only where nothing of the person's stands, and nothing here sends.
 */
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  invoke: vi.fn(),
  approveDraft: vi.fn(),
  loadDraft: vi.fn(),
  loadRemoteDraft: vi.fn(),
  saveDraft: vi.fn(async () => undefined),
  clearDraft: vi.fn(async () => undefined),
  mirrorDraft: vi.fn(async () => undefined),
  clearDraftMirror: vi.fn(async () => undefined),
  chatCommandPreview: vi.fn(),
  frontendErrorReport: vi.fn(async () => undefined),
}));
const said = vi.hoisted(() => vi.fn());
vi.mock("sonner", () => ({ toast: Object.assign(said, { error: said }) }));

import { Composer } from "@/components/chat/composer";
import { forgetRowsForTest } from "@/components/chat/unsent-text";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import {
  approveDraft,
  chatCommandPreview,
  clearDraft,
  invoke,
  loadDraft,
  loadRemoteDraft,
  saveDraft,
} from "@/lib/ipc/client";
import type { MessagesDraftVm } from "@/lib/ipc/gen/MessagesDraftVm";
import { CHAT_STORES } from "@/lib/stores/conversation-stores";
import {
  DRAFTED_NOT_TAKEN,
  DRAFTED_STILL_WAITS,
  editDrafted,
  proposedDraftsStore,
  resetDraftedForTest,
  restForTest,
} from "@/lib/stores/proposed-drafts";
import { draftFixture, draftsFake, UNKNOWN_DRAFT } from "../../../../dev/messenger/drafts";
import { DraftedLine, LOOK_MS, MAY_HAVE_GONE, NOT_NOW } from "./drafted-line";

const TEAM = "matrix:roomid/team:h";
const onSend = vi.fn(async () => undefined);
const onSendEmote = vi.fn(async () => undefined);
const onCommand = vi.fn(async () => null);

type ComposerProps = Partial<Parameters<typeof Composer>[0]>;

function start(drafts: MessagesDraftVm[]) {
  const fake = draftsFake(drafts);
  resetCoreClientForTest({
    call: (operation: string, input: unknown) => fake.operations[operation](input),
  } as unknown as CoreClient);
  return fake;
}

function chat(roomId = "!team:h", composer: ComposerProps = {}) {
  return (
    <>
      <DraftedLine accountId="a" roomId={roomId} />
      <Composer
        key={roomId}
        accountId="a"
        roomId={roomId}
        onSend={onSend}
        onSendEmote={onSendEmote}
        onCommand={onCommand}
        {...composer}
      />
    </>
  );
}

const line = async () => {
  const it = await screen.findByRole("region", { name: "Draft from another program" });
  restForTest();
  return it;
};
const field = () => screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Message" });
const press = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
/** Until the composer has read what the person left in this chat, and the line says what that means. */
const opened = async () => {
  await act(async () => {});
  restForTest();
};
/** Why the draft cannot be used now, as a screen reader hears it at the button; `null` where it can. */
const whyNot = () => {
  const button = screen.getByRole("button", { name: "Use it" });
  // It is never out of a screen reader's reach.
  expect(button).toBeEnabled();
  const off = button.getAttribute("aria-disabled") === "true";
  const reason = button.getAttribute("aria-describedby");
  expect(reason !== null).toBe(off);
  return reason === null ? null : (document.getElementById(reason)?.textContent ?? "");
};
/** keeper answers `messages.settle` only once the answer is called. */
function slowYes(fake: ReturnType<typeof start>) {
  const settle = fake.operations["messages.settle"];
  let yes = () => {};
  fake.operations["messages.settle"] = (input) =>
    new Promise((resolve, reject) => {
      yes = () => settle(input).then(resolve, reject);
    });
  return async () => {
    fake.operations["messages.settle"] = settle;
    await act(async () => yes());
  };
}

beforeEach(() => {
  resetDraftedForTest();
  said.mockReset();
  for (const mock of [onSend, onSendEmote, onCommand, vi.mocked(approveDraft)]) mock.mockClear();
  vi.mocked(saveDraft).mockReset().mockResolvedValue(undefined);
  vi.mocked(clearDraft).mockReset().mockResolvedValue(undefined);
  vi.mocked(loadDraft).mockReset().mockResolvedValue(null);
  vi.mocked(loadRemoteDraft).mockReset().mockResolvedValue(null);
  vi.mocked(invoke)
    .mockReset()
    .mockImplementation(async (_command, args) =>
      (args as { addresses: string[] }).addresses.map((address) => ({
        address,
        uri: address,
        rooms:
          address === TEAM
            ? [{ accountId: "a", roomId: "!team:h", name: "Team", network: "Slack", members: 12 }]
            : [],
      })),
    );
});
afterEach(() => {
  cleanup();
  forgetRowsForTest();
  CHAT_STORES.composer.getState().clear();
  CHAT_STORES.attachments.getState().clear();
  resetDraftedForTest();
  resetCoreClientForTest();
});

describe("the line", () => {
  it("stands in the draft's room alone, and says what a person should know", async () => {
    start([
      draftFixture("d1", {
        room: TEAM,
        from: "release-bot",
        text: "@room see a.test/x\n".repeat(9),
      }),
      draftFixture("d2", { room: TEAM }),
      draftFixture("d3", { room: "matrix:roomid/other:h" }),
    ]);
    const { rerender } = render(chat());
    const it = await line();
    expect(it).toHaveTextContent(
      "A program on this computer drafted this, through MCP. It calls itself release-bot. Slack, 12 people in it.",
    );
    expect(it).toHaveTextContent("It is 10 lines long.");
    expect(it).toHaveTextContent("A link to a.test");
    expect(it).toHaveTextContent("It calls everybody in the room: @room");
    expect(it).toHaveTextContent("1 more waits for this room.");
    rerender(chat("!quiet:h"));
    expect(screen.queryByRole("region", { name: "Draft from another program" })).toBeNull();
    // It put nothing anywhere for being shown.
    expect(field()).toHaveValue("");
    expect(saveDraft).not.toHaveBeenCalled();
  });

  it("says of one that may have gone that it may have, and nothing of one being sent", async () => {
    start([
      draftFixture("d1", { room: TEAM, state: "sending" }),
      draftFixture("d2", { room: TEAM, state: "maybe_sent" }),
    ]);
    render(chat());
    expect(await line()).toHaveTextContent(MAY_HAVE_GONE);
    expect(await line()).not.toHaveTextContent("more wait");
  });

  it("discards it and leaves the composer as it is", async () => {
    vi.mocked(loadDraft).mockResolvedValue("mine");
    const { steps } = start([draftFixture("d1", { room: TEAM })]);
    render(chat());
    await line();
    await waitFor(() => expect(field()).toHaveValue("mine"));
    press("Discard");
    await waitFor(() => expect(steps).toEqual(["d1 discarded"]));
    expect(field()).toHaveValue("mine");
    // The button went with the line: the keyboard goes on in the message.
    await waitFor(() => expect(field()).toHaveFocus());
    expect(saveDraft).not.toHaveBeenCalled();
  });
});

describe("the buttons of the line", () => {
  it("are another draft's own once it takes the line's place", async () => {
    const { operations } = start([
      draftFixture("d1", { room: TEAM, text: "one" }),
      draftFixture("d2", { room: TEAM, text: "two" }),
    ]);
    render(chat());
    await line();
    const [use, discard] = ["Use it", "Discard"].map((name) =>
      screen.getByRole("button", { name }),
    );
    use.focus();
    // Approvals begins to send the first: the second stands there.
    await act(async () => {
      await operations["messages.settle"]({ draft: "d1", step: "sending" });
    });
    await waitFor(() => expect(screen.getByText("two")).toBeInTheDocument());
    // A key that is still held on the old button finds it gone.
    expect(use).not.toBeInTheDocument();
    expect(discard).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Use it" })).not.toHaveFocus();
  });

  it("take no press for a draft that just came there", async () => {
    const { operations, steps } = start([
      draftFixture("d1", { room: TEAM, text: "one" }),
      draftFixture("d2", { room: TEAM, text: "two" }),
    ]);
    render(chat());
    await line();
    await opened();
    await act(async () => {
      await operations["messages.settle"]({ draft: "d1", step: "sending" });
    });
    await waitFor(() => expect(screen.getByText("two")).toBeInTheDocument());
    press("Discard");
    press("Use it");
    await opened();
    expect([steps, field().value]).toEqual([["d1 sending"], ""]);
  });
});

describe("using it", () => {
  it("types it into an empty message, where it is the person's and sends nothing", async () => {
    const { steps } = start([draftFixture("d1", { room: TEAM, text: "two\nlines" })]);
    render(chat());
    await line();
    await opened();
    expect(whyNot()).toBeNull();
    press("Use it");
    await waitFor(() => expect(field()).toHaveValue("two\nlines"));
    expect(field()).toHaveFocus();
    await waitFor(() => expect(steps).toEqual(["d1 sending", "d1 taken"]));
    expect(vi.mocked(saveDraft).mock.calls).toEqual([["a", "!team:h", "two\nlines"]]);
    expect(onSend).not.toHaveBeenCalled();
    expect(approveDraft).not.toHaveBeenCalled();
    expect(said).not.toHaveBeenCalled();
    // Then it is an ordinary message.
    press("Send message");
    await waitFor(() => expect(onSend).toHaveBeenCalledTimes(1));
  });

  it.each([
    ["their text stands there", "text", {}, () => vi.mocked(loadDraft).mockResolvedValue("mine")],
    [
      "their text is offered from another device",
      "text",
      {},
      () => {
        vi.mocked(loadRemoteDraft).mockResolvedValue({ body: "from the phone", updatedTs: 1 });
        vi.mocked(loadDraft).mockResolvedValue("mine");
      },
      () => fireEvent.change(field(), { target: { value: "" } }),
    ],
    [
      "their files are not sent yet",
      "files",
      { onSendAttachments: vi.fn(async () => undefined) },
      () => {},
      () =>
        CHAT_STORES.attachments
          .getState()
          .add({ id: "f", kind: "path", path: "f.pdf", filename: "f.pdf" }),
    ],
    [
      "a message is being edited",
      "answering",
      { pending: { mode: "edit", targetKey: "k" }, editPrefill: "old" },
      () => {},
    ],
    [
      "a message is being answered",
      "answering",
      { pending: { mode: "reply", targetKey: "k", sender: "Ada", bodyPreview: "Hm" } },
      () => {},
    ],
    [
      "what they left could not be read",
      "unread",
      {},
      () => vi.mocked(loadDraft).mockRejectedValueOnce(new Error("locked")),
    ],
    ["the chat is still opening", "busy", { disabled: true }, () => {}],
    [
      "it was not read yet what they left",
      "busy",
      {},
      () => vi.mocked(loadDraft).mockReturnValue(new Promise(() => {})),
    ],
  ] as [
    string,
    keyof typeof NOT_NOW,
    ComposerProps,
    () => void,
    (() => void)?,
  ][])("is off while %s, and says so", async (_, why, composer, given, then) => {
    given();
    const { steps } = start([draftFixture("d1", { room: TEAM, text: "theirs" })]);
    render(chat("!team:h", composer));
    await line();
    await opened();
    act(() => then?.());
    restForTest();
    expect(whyNot()).toBe(NOT_NOW[why]);
    const stood = field().value;
    vi.mocked(saveDraft).mockClear();
    press("Use it");
    await opened();
    expect([steps, field().value]).toEqual([[], stood]);
    expect(vi.mocked(saveDraft).mock.calls.flat()).not.toContain("theirs");
    expect(said).not.toHaveBeenCalled();
  });

  it("is off as soon as the person writes, and on again once the message is empty", async () => {
    const { steps } = start([draftFixture("d1", { room: TEAM, text: "theirs" })]);
    let row: string | null = null;
    vi.mocked(loadDraft).mockImplementation(async () => row);
    vi.mocked(saveDraft).mockImplementation(async (_account, _room, body) => {
      row = body;
    });
    render(chat());
    await line();
    await opened();
    fireEvent.change(field(), { target: { value: "mine" } });
    expect(whyNot()).toBe(NOT_NOW.text);
    await waitFor(() => expect(row).toBe("mine"));
    fireEvent.change(field(), { target: { value: "" } });
    await opened();
    // What the row still holds for a moment was written here: it is nobody else's.
    expect([row, whyNot()]).toEqual(["mine", null]);
    press("Use it");
    await waitFor(() => expect(steps).toEqual(["d1 sending", "d1 taken"]));
    expect([field().value, row]).toEqual(["theirs", "theirs"]);
  });

  it("is off while another window keeps their text for this chat, and on once that is gone", async () => {
    const { steps } = start([draftFixture("d1", { room: TEAM, text: "theirs" })]);
    let row: string | null = null;
    vi.mocked(loadDraft).mockImplementation(async () => row);
    render(chat());
    await line();
    await opened();
    vi.useFakeTimers();
    try {
      fireEvent.change(field(), { target: { value: "a" } });
      fireEvent.change(field(), { target: { value: "" } });
      row = "typed in the other window";
      await act(() => vi.advanceTimersByTimeAsync(LOOK_MS));
      restForTest();
      expect(whyNot()).toBe(NOT_NOW.elsewhere);
      press("Use it");
      vi.mocked(loadDraft).mockRejectedValueOnce(new Error("locked"));
      await act(() => vi.advanceTimersByTimeAsync(LOOK_MS));
      expect(whyNot()).toBe(NOT_NOW.unread);
      row = null;
      await act(() => vi.advanceTimersByTimeAsync(LOOK_MS));
      expect(whyNot()).toBeNull();
    } finally {
      vi.useRealTimers();
    }
    expect([steps, field().value]).toEqual([[], ""]);
    expect(saveDraft).not.toHaveBeenCalled();
  });

  it("takes no press while the reason has just come or gone under it", async () => {
    const { steps } = start([draftFixture("d1", { room: TEAM })]);
    render(chat());
    await line();
    await opened();
    fireEvent.change(field(), { target: { value: "mine" } });
    press("Discard");
    await act(async () => {});
    expect(steps).toEqual([]);
    restForTest();
    press("Discard");
    await waitFor(() => expect(steps).toEqual(["d1 discarded"]));
  });

  it("types nothing of it before keeper said yes, and is off keeper's list only once it is kept", async () => {
    const fake = start([draftFixture("d1", { room: TEAM, text: "theirs" })]);
    const yes = slowYes(fake);
    render(chat());
    await line();
    await opened();
    press("Use it");
    await opened();
    expect(field()).toHaveValue("");
    let kept = () => {};
    vi.mocked(saveDraft).mockImplementationOnce(() => new Promise((resolve) => (kept = resolve)));
    await yes();
    await waitFor(() => expect(saveDraft).toHaveBeenCalledTimes(1));
    expect([field().value, fake.steps]).toEqual(["theirs", ["d1 sending"]]);
    await act(async () => kept());
    await waitFor(() => expect(fake.steps).toEqual(["d1 sending", "d1 taken"]));
    expect(vi.mocked(saveDraft).mock.calls).toEqual([["a", "!team:h", "theirs"]]);
  });

  it.each([
    ["the person went to another room", (go: () => void) => go()],
    [
      "the person wrote something there",
      () => fireEvent.change(field(), { target: { value: "mine now" } }),
    ],
    [
      "the person wrote something in another window",
      () => vi.mocked(loadDraft).mockResolvedValue("typed in the other window"),
    ],
  ])("lets it wait again when %s before the yes", async (_, meanwhile) => {
    const fake = start([draftFixture("d1", { room: TEAM, text: "theirs" })]);
    const yes = slowYes(fake);
    const { rerender } = render(chat());
    await line();
    await opened();
    press("Use it");
    await opened();
    meanwhile(() => rerender(chat("!other:h")));
    const stood = field().value;
    await yes();
    await waitFor(() => expect(fake.steps).toEqual(["d1 sending", "d1 failed"]));
    expect(said).toHaveBeenCalledWith(DRAFTED_STILL_WAITS);
    expect(field()).toHaveValue(stood);
    expect(vi.mocked(saveDraft).mock.calls.flat()).not.toContain("theirs");
    await waitFor(() => expect(proposedDraftsStore.getState().drafts).toHaveLength(1));
  });

  it("lets it wait again, and the message empty, when it cannot be kept; the next use is a new one", async () => {
    let row: string | null = null;
    vi.mocked(loadDraft).mockImplementation(async () => row);
    vi.mocked(saveDraft)
      .mockRejectedValueOnce({ code: "internal", message: "The disk is full." })
      .mockImplementation(async (_account, _room, body) => {
        row = body;
      });
    const { steps } = start([draftFixture("d1", { room: TEAM, text: "theirs" })]);
    render(chat());
    await line();
    await opened();
    press("Use it");
    await waitFor(() => expect(steps).toEqual(["d1 sending", "d1 failed"]));
    expect(said).toHaveBeenCalledWith(DRAFTED_STILL_WAITS);
    await waitFor(() => expect(field()).toHaveValue(""));
    // The save that failed is over and done with.
    await waitFor(() => expect(whyNot()).toBeNull());
    restForTest();
    press("Use it");
    await waitFor(() => expect(steps.slice(2)).toEqual(["d1 sending", "d1 taken"]));
    expect([field().value, row]).toEqual(["theirs", "theirs"]);
  });

  it.each([
    ["it was there, and is their own text by now", true, "taken"],
    ["it could not be", false, "failed"],
  ])("leaves what the person goes on writing while it is being kept: %s", async (_, works, step) => {
    let row: string | null = null;
    vi.mocked(loadDraft).mockImplementation(async () => row);
    const { steps } = start([draftFixture("d1", { room: TEAM, text: "theirs" })]);
    render(chat());
    await line();
    await opened();
    let kept = () => {};
    vi.mocked(saveDraft).mockImplementation(async (_account, _room, body) => {
      if (body === "theirs") {
        await new Promise<void>((resolve) => (kept = resolve));
        if (!works) throw { code: "internal", message: "The disk is full." };
      }
      row = body;
    });
    press("Use it");
    await waitFor(() => expect(saveDraft).toHaveBeenCalledWith("a", "!team:h", "theirs"));
    fireEvent.change(field(), { target: { value: "theirs and mine" } });
    await act(async () => kept());
    await waitFor(() => expect(steps).toEqual(["d1 sending", `d1 ${step}`]));
    expect(field()).toHaveValue("theirs and mine");
    await waitFor(() => expect(row).toBe("theirs and mine"));
  });

  it.each([
    ["is kept", true, "theirs", "taken"],
    ["is in no chat", false, null, "failed"],
  ])("%s where the person left while it was being kept (%s)", async (_, works, stands, step) => {
    let row: string | null = null;
    vi.mocked(loadDraft).mockImplementation(async () => row);
    vi.mocked(clearDraft).mockImplementation(async () => {
      row = null;
    });
    let over = () => {};
    vi.mocked(saveDraft)
      .mockImplementationOnce(async (_account, _room, body) => {
        await new Promise<void>((resolve) => (over = resolve));
        if (!works) throw { code: "internal", message: "The disk is full." };
        row = body;
      })
      // Works again, and takes its time.
      .mockImplementation(async (_account, _room, body) => {
        await new Promise((resolve) => setTimeout(resolve, 400));
        row = body;
      });
    const { steps } = start([draftFixture("d1", { room: TEAM, text: "theirs" })]);
    const { rerender } = render(chat());
    await line();
    await opened();
    press("Use it");
    await waitFor(() => expect(saveDraft).toHaveBeenCalledTimes(1));
    rerender(chat("!other:h"));
    await act(async () => over());
    // Either in the chat they left or in keeper, never in both.
    await waitFor(() => expect(steps).toEqual(["d1 sending", `d1 ${step}`]));
    await act(() => new Promise((resolve) => setTimeout(resolve, 700)));
    expect(row).toBe(stands);
    expect(field()).toHaveValue("");
  });

  it("types nothing where the person emptied the draft in Approvals", async () => {
    const { steps } = start([draftFixture("d1", { room: TEAM, text: "theirs" })]);
    render(chat());
    await line();
    await opened();
    act(() => editDrafted("d1", " "));
    press("Use it");
    await waitFor(() => expect(steps).toEqual(["d1 sending", "d1 failed"]));
    expect(field()).toHaveValue("");
  });

  it("never makes a command of it", async () => {
    start([draftFixture("d1", { room: TEAM, text: "/leave" })]);
    // The composer asks Rust of every line that begins with `/`, which unwraps the second one.
    vi.mocked(chatCommandPreview).mockImplementation(async (_account, _room, draft) => ({
      draft,
      rows: [],
      escapeHint: "",
      verdict: draft.startsWith("//")
        ? { kind: "text", text: draft.slice(1) }
        : { kind: "command", name: "leave", args: null },
    }));
    render(chat());
    await line();
    await opened();
    press("Use it");
    await waitFor(() => expect(field()).toHaveValue("//leave"));
    press("Send message");
    await waitFor(() => expect(onSend).toHaveBeenCalledTimes(1));
    expect(onSend).toHaveBeenCalledWith("/leave", expect.anything(), "//leave");
    expect(onCommand).not.toHaveBeenCalled();
    expect(onSendEmote).not.toHaveBeenCalled();
  });

  it.each([
    ["keeper no longer has it", null],
    ["Approvals began to send it meanwhile", "sending"],
  ] as const)("leaves the message empty when %s", async (_, step) => {
    const fake = start([draftFixture("d1", { room: TEAM, text: "theirs" })]);
    render(chat());
    await line();
    await opened();
    // keeper knows, and this window does not yet: both happen in one breath.
    if (step !== null) void fake.operations["messages.settle"]({ draft: "d1", step });
    else {
      fake.operations["messages.settle"] = async () => {
        throw UNKNOWN_DRAFT;
      };
    }
    expect(proposedDraftsStore.getState().drafts?.[0].state).toBe("waiting");
    press("Use it");
    await waitFor(() => expect(said).toHaveBeenCalledWith(DRAFTED_NOT_TAKEN));
    expect([field().value, fake.steps]).toEqual(["", step === null ? [] : ["d1 sending"]]);
    expect(saveDraft).not.toHaveBeenCalled();
    expect(onSend).not.toHaveBeenCalled();
  });
});
