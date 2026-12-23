/**
 * Another program's draft above the composer (Companion E05 S5), over the real composer: it goes in
 * only where nothing of the person's is lost without their yes, and nothing here sends.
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
  proposedDraftsStore,
  resetDraftedForTest,
  restForTest,
} from "@/lib/stores/proposed-drafts";
import { draftFixture, draftsFake, UNKNOWN_DRAFT } from "../../../../dev/messenger/drafts";
import { DraftedLine, MAY_HAVE_GONE, REPLACE_TITLE } from "./drafted-line";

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
/** Until the composer has read what the person left in this chat. */
const opened = () => act(async () => {});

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
  it("puts it into an empty composer, where it is the person's and sends nothing", async () => {
    const { steps } = start([draftFixture("d1", { room: TEAM, text: "two\nlines" })]);
    render(chat());
    await line();
    await opened();
    press("Use it");
    await waitFor(() => expect(field()).toHaveValue("two\nlines"));
    expect(field()).toHaveFocus();
    await waitFor(() => expect(steps).toEqual(["d1 sending", "d1 taken"]));
    await waitFor(() => expect(saveDraft).toHaveBeenCalledWith("a", "!team:h", "two\nlines"));
    expect(onSend).not.toHaveBeenCalled();
    expect(approveDraft).not.toHaveBeenCalled();
    // Then it is an ordinary message.
    press("Send message");
    await waitFor(() => expect(onSend).toHaveBeenCalledTimes(1));
  });

  it.each([
    ["here", () => vi.mocked(loadDraft).mockResolvedValue("mine"), "mine"],
    // Rust could not read what the person left: it may be there.
    ["unread", () => vi.mocked(loadDraft).mockRejectedValueOnce(new Error("locked")), ""],
  ])("asks before it takes the place of the person's own text (%s)", async (_, given, stands) => {
    given();
    const { steps } = start([draftFixture("d1", { room: TEAM, text: "theirs" })]);
    render(chat());
    await line();
    await waitFor(() => expect(field()).toHaveValue(stands));
    await opened();
    press("Use it");
    expect(await screen.findByRole("alertdialog", { name: REPLACE_TITLE })).toBeInTheDocument();
    press("Keep mine");
    await opened();
    expect([field().value, steps]).toEqual([stands, []]);
    expect(saveDraft).not.toHaveBeenCalled();
    press("Use it");
    fireEvent.click(await screen.findByRole("button", { name: "Replace mine" }));
    await waitFor(() => expect(field()).toHaveValue("theirs"));
    await waitFor(() => expect(steps).toEqual(["d1 sending", "d1 taken"]));
  });

  it("asks where their text stands in the row, written in another window since", async () => {
    const { steps } = start([draftFixture("d1", { room: TEAM, text: "theirs" })]);
    render(chat());
    await line();
    await opened();
    vi.mocked(loadDraft).mockResolvedValue("typed in the other window");
    press("Use it");
    expect(await screen.findByRole("alertdialog", { name: REPLACE_TITLE })).toBeInTheDocument();
    press("Keep mine");
    await opened();
    expect([field().value, steps]).toEqual(["", []]);
  });

  it("never answers for another room than the one it was asked in", async () => {
    vi.mocked(loadDraft).mockResolvedValue("mine");
    vi.mocked(invoke).mockImplementation(async (_command, args) =>
      (args as { addresses: string[] }).addresses.map((address) => ({
        address,
        uri: address,
        rooms: [
          { accountId: "a", roomId: `!${address.slice(14)}`, name: "R", network: null, members: 2 },
        ],
      })),
    );
    const { steps } = start([
      draftFixture("d1", { room: TEAM, text: "for the team" }),
      draftFixture("d2", { room: "matrix:roomid/other:h", text: "for the others" }),
    ]);
    const { rerender } = render(chat());
    await line();
    await waitFor(() => expect(field()).toHaveValue("mine"));
    press("Use it");
    await screen.findByRole("alertdialog");
    rerender(chat("!other:h"));
    await opened();
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(field()).toHaveValue("mine");
    expect(steps).toEqual([]);
  });

  it("leaves the message as it is when Approvals began to send the draft meanwhile", async () => {
    vi.mocked(loadDraft).mockResolvedValue("mine");
    const { operations, steps } = start([draftFixture("d1", { room: TEAM, text: "theirs" })]);
    render(chat());
    await line();
    await waitFor(() => expect(field()).toHaveValue("mine"));
    press("Use it");
    const replace = await screen.findByRole("button", { name: "Replace mine" });
    // keeper knows, and this window does not yet: both happen in one breath.
    void operations["messages.settle"]({ draft: "d1", step: "sending" });
    expect(proposedDraftsStore.getState().drafts?.[0].state).toBe("waiting");
    fireEvent.click(replace);
    await waitFor(() => expect(said).toHaveBeenCalled());
    expect(steps).toEqual(["d1 sending"]);
    expect(await screen.findByRole("textbox", { name: "Message" })).toHaveValue("mine");
    expect(saveDraft).not.toHaveBeenCalled();
  });

  it("writes nothing of it before keeper said yes", async () => {
    const fake = start([draftFixture("d1", { room: TEAM, text: "theirs" })]);
    const settle = fake.operations["messages.settle"];
    let yes = () => {};
    fake.operations["messages.settle"] = (input) =>
      new Promise((resolve, reject) => {
        yes = () => settle(input).then(resolve, reject);
      });
    render(chat());
    await line();
    await opened();
    press("Use it");
    await opened();
    expect(field()).toHaveValue("");
    fake.operations["messages.settle"] = settle;
    let kept = () => {};
    vi.mocked(saveDraft).mockImplementationOnce(() => new Promise((resolve) => (kept = resolve)));
    await act(async () => yes());
    // It is shown, and off keeper's list, only once it is kept as the person's own.
    await waitFor(() => expect(saveDraft).toHaveBeenCalledTimes(1));
    expect([field().value, fake.steps]).toEqual(["", ["d1 sending"]]);
    await act(async () => kept());
    await waitFor(() => expect(field()).toHaveValue("theirs"));
    await waitFor(() => expect(fake.steps).toEqual(["d1 sending", "d1 taken"]));
    expect(vi.mocked(saveDraft).mock.calls).toEqual([["a", "!team:h", "theirs"]]);
  });

  it.each([
    ["the person went to another room", (go: () => void) => go()],
    [
      "the person wrote something there",
      () => fireEvent.change(field(), { target: { value: "mine now" } }),
    ],
  ])("lets it wait again when %s before the yes", async (_, meanwhile) => {
    const fake = start([draftFixture("d1", { room: TEAM, text: "theirs" })]);
    const settle = fake.operations["messages.settle"];
    let yes = () => {};
    fake.operations["messages.settle"] = (input) =>
      new Promise((resolve, reject) => {
        yes = () => settle(input).then(resolve, reject);
      });
    const { rerender } = render(chat());
    await line();
    await opened();
    press("Use it");
    await opened();
    meanwhile(() => rerender(chat("!other:h")));
    const stood = field().value;
    fake.operations["messages.settle"] = settle;
    await act(async () => yes());
    await waitFor(() => expect(fake.steps).toEqual(["d1 sending", "d1 failed"]));
    expect(said).toHaveBeenCalledWith(DRAFTED_STILL_WAITS);
    expect(field()).toHaveValue(stood);
    expect(vi.mocked(saveDraft).mock.calls.flat()).not.toContain("theirs");
    await waitFor(() => expect(proposedDraftsStore.getState().drafts).toHaveLength(1));
  });

  it("lets it wait again, and the message as it is, when it cannot be kept", async () => {
    vi.mocked(loadDraft).mockResolvedValue("mine");
    vi.mocked(saveDraft).mockRejectedValue({ code: "internal", message: "The disk is full." });
    const { steps } = start([draftFixture("d1", { room: TEAM, text: "theirs" })]);
    render(chat());
    await line();
    await waitFor(() => expect(field()).toHaveValue("mine"));
    press("Use it");
    fireEvent.click(await screen.findByRole("button", { name: "Replace mine" }));
    await waitFor(() => expect(steps).toEqual(["d1 sending", "d1 failed"]));
    expect(said).toHaveBeenCalledWith(DRAFTED_STILL_WAITS);
    expect(await screen.findByRole("textbox", { name: "Message" })).toHaveValue("mine");
  });

  it("is not put over what the person writes while it is being kept", async () => {
    let row: string | null = null;
    vi.mocked(loadDraft).mockImplementation(async () => row);
    const { steps } = start([draftFixture("d1", { room: TEAM, text: "theirs" })]);
    render(chat());
    await line();
    await opened();
    let kept = () => {};
    vi.mocked(saveDraft).mockImplementation(async (_account, _room, body) => {
      if (body === "theirs") await new Promise<void>((resolve) => (kept = resolve));
      row = body;
    });
    press("Use it");
    await waitFor(() => expect(saveDraft).toHaveBeenCalledWith("a", "!team:h", "theirs"));
    fireEvent.change(field(), { target: { value: "mine now" } });
    await act(async () => kept());
    await waitFor(() => expect(steps).toEqual(["d1 sending", "d1 failed"]));
    expect(field()).toHaveValue("mine now");
    await waitFor(() => expect(row).toBe("mine now"));
  });

  it("asks again of what was added to the text while that was being kept", async () => {
    let row: string | null = "mine";
    vi.mocked(loadDraft).mockImplementation(async () => row);
    const { steps } = start([draftFixture("d1", { room: TEAM, text: "theirs" })]);
    render(chat());
    await line();
    await waitFor(() => expect(field()).toHaveValue("mine"));
    const saves: (() => void)[] = [];
    vi.mocked(saveDraft).mockImplementation(async (_account, _room, body) => {
      await new Promise<void>((resolve) => saves.push(resolve));
      row = body;
    });
    // Typed and not saved yet when the draft is asked for: the yes was about that.
    fireEvent.change(field(), { target: { value: "mine and more" } });
    press("Use it");
    fireEvent.click(await screen.findByRole("button", { name: "Replace mine" }));
    await waitFor(() => expect(saveDraft).toHaveBeenCalledWith("a", "!team:h", "mine and more"));
    fireEvent.change(field(), { target: { value: "mine, more and new" } });
    // Its own save came due before the first one was done.
    await waitFor(() => expect(saves).toHaveLength(2));
    await act(async () => {
      for (const done of saves) done();
    });
    await waitFor(() => expect(steps).toEqual(["d1 sending", "d1 failed"]));
    expect(field()).toHaveValue("mine, more and new");
  });

  it("leaves nothing of it in a chat the person left while it was being kept", async () => {
    let row: string | null = null;
    vi.mocked(loadDraft).mockImplementation(async () => row);
    vi.mocked(clearDraft).mockImplementation(async () => {
      row = null;
    });
    const { steps } = start([draftFixture("d1", { room: TEAM, text: "theirs" })]);
    const { rerender } = render(chat());
    await line();
    await opened();
    let kept = () => {};
    vi.mocked(saveDraft).mockImplementation(async (_account, _room, body) => {
      await new Promise<void>((resolve) => (kept = resolve));
      row = body;
    });
    press("Use it");
    await waitFor(() => expect(saveDraft).toHaveBeenCalledTimes(1));
    rerender(chat("!other:h"));
    await act(async () => kept());
    await waitFor(() => expect(steps).toEqual(["d1 sending", "d1 failed"]));
    // It waits in keeper, and nowhere else.
    expect(row).toBeNull();
  });

  it("asks where the person's text stands on another of their devices", async () => {
    vi.mocked(loadRemoteDraft).mockResolvedValue({ body: "from the phone", updatedTs: 1 });
    vi.mocked(loadDraft).mockResolvedValue("mine");
    start([draftFixture("d1", { room: TEAM })]);
    render(chat());
    await line();
    await screen.findByText("Edited on another device");
    fireEvent.change(field(), { target: { value: "" } });
    press("Use it");
    expect(await screen.findByRole("alertdialog")).toBeInTheDocument();
  });

  it.each([
    ["the chat is still opening", { disabled: true }],
    [
      "a message is being edited",
      { pending: { mode: "edit", targetKey: "k" }, editPrefill: "old" },
    ],
  ] as [string, ComposerProps][])("waits while %s", async (_, composer) => {
    const { steps } = start([draftFixture("d1", { room: TEAM })]);
    render(chat("!team:h", composer));
    await line();
    await opened();
    press("Use it");
    await opened();
    expect(said).toHaveBeenCalledTimes(1);
    expect(steps).toEqual([]);
    expect(field()).toHaveValue(composer.editPrefill ?? "");
  });

  it("waits until the composer has read what the person left there", async () => {
    let answer: (body: string) => void = () => {};
    vi.mocked(loadDraft).mockReturnValue(
      new Promise((resolve) => {
        answer = resolve;
      }),
    );
    const { steps } = start([draftFixture("d1", { room: TEAM })]);
    render(chat());
    await line();
    press("Use it");
    await act(async () => answer("mine"));
    expect(field()).toHaveValue("mine");
    expect(steps).toEqual([]);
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
    "",
    "mine",
  ])("leaves the message %j alone when keeper no longer has it", async (mine) => {
    vi.mocked(loadDraft).mockResolvedValue(mine === "" ? null : mine);
    const fake = start([draftFixture("d1", { room: TEAM, text: "theirs" })]);
    fake.operations["messages.settle"] = async () => {
      throw UNKNOWN_DRAFT;
    };
    render(chat());
    await line();
    await waitFor(() => expect(field()).toHaveValue(mine));
    await opened();
    press("Use it");
    if (mine !== "") fireEvent.click(await screen.findByRole("button", { name: "Replace mine" }));
    await waitFor(() => expect(said).toHaveBeenCalledWith(DRAFTED_NOT_TAKEN));
    expect(await screen.findByRole("textbox", { name: "Message" })).toHaveValue(mine);
    expect(saveDraft).not.toHaveBeenCalled();
    expect(onSend).not.toHaveBeenCalled();
  });
});
