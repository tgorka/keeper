/**
 * What is typed and not sent, as its window goes without keeper asking for it: a window that is closed, a phone that puts keeper away.
 * And two windows of keeper's side by side, each a page of its own over the one disk.
 */
import {
  act,
  fireEvent,
  render,
  renderHook,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Composer } from "@/components/chat/composer";
import { InlineEdit } from "@/components/chat/room-people/inline-edit";
import { useSignOut } from "@/hooks/use-sign-out";
import { closeThisWindow } from "@/lib/close-report";
import { hearing } from "@/lib/contributions/messages-window";
import { holdsClose, holdsCloseForWords } from "@/lib/hold-close";
import * as ipc from "@/lib/ipc/client";
import { messagesClose } from "@/lib/ipc/messenger/window";
import {
  account,
  at,
  begins,
  ends,
  keeper,
  kept,
  MOMENTS,
  Page,
  pauses,
  settled,
  type,
} from "./answer-rig";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof ipc>()),
  windowEditsOpen: vi.fn(),
  windowEditsLook: vi.fn(),
  windowEditsTold: vi.fn(async () => {}),
  windowReportEdits: vi.fn(),
  journeyHoldClose: vi.fn(async () => {}),
  journeyClose: vi.fn(async () => {}),
  frontendErrorReport: vi.fn(async () => undefined),
  signOut: vi.fn(async () => {}),
  deleteAccountArchive: vi.fn(async () => {}),
}));
vi.mock("@/lib/ipc/messenger/window", async (original) => ({
  ...(await original<object>()),
  messagesCloseHeard: vi.fn(async () => {}),
  messagesLeaving: vi.fn(async () => true),
  messagesClose: vi.fn(async () => {}),
}));
vi.mock("sonner", () => ({
  toast: Object.assign(vi.fn(), { error: vi.fn(), info: vi.fn(), dismiss: vi.fn() }),
}));

const WORDS = "Typed, and not sent";
const edited = { mode: "edit", targetKey: "k" } as never;
const editing = (
  <Composer
    accountId="a"
    roomId="!r"
    draftLabel="Chat: Crew"
    onSend={vi.fn()}
    pending={edited}
    editPrefill="As it was"
  />
);
const topic = (
  <InlineEdit
    room={{ accountId: "a", roomId: "!r" }}
    label="Topic"
    value="Plans"
    empty="No topic"
    save={vi.fn()}
  />
);

beforeEach(() => {
  vi.clearAllMocks();
  begins();
});
afterEach(ends);

describe("a window that is closed right after a key", () => {
  it("hands over what was typed before the messages window goes", async () => {
    const { unmount } = render(<Page>{editing}</Page>);
    await settled();
    type(screen.getByRole("textbox", { name: "Message" }), WORDS);
    const atTheEnd: unknown[] = [];
    vi.mocked(messagesClose).mockImplementationOnce(async () => void atTheEnd.push(...kept()));
    hearing(unmount)({ kind: "closeAsked" });
    await waitFor(() => expect(messagesClose).toHaveBeenCalled());
    expect(atTheEnd).toEqual([["Edited message, Chat: Crew", WORDS]]);
  });

  it("has a node's own window wait for its page while there are words, and only then", async () => {
    const close = vi.fn(() => void closeThisWindow());
    const stop = holdsCloseForWords(close);
    render(<Page>{topic}</Page>);
    await settled();
    expect(ipc.journeyHoldClose).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Change the topic" }));
    type(screen.getByRole("textbox"), WORDS);
    type(screen.getByRole("textbox"), `${WORDS}!`);
    expect(vi.mocked(ipc.journeyHoldClose).mock.calls).toEqual([[close]]);
    const atTheEnd: unknown[] = [];
    vi.mocked(ipc.journeyClose).mockImplementationOnce(async () => void atTheEnd.push(...kept()));
    close();
    await waitFor(() => expect(ipc.journeyClose).toHaveBeenCalled());
    expect(atTheEnd).toEqual([["Topic of a room, now “Plans”", `${WORDS}!`]]);
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(vi.mocked(ipc.journeyHoldClose).mock.lastCall).toEqual([null]);
    stop();
  });

  it("leaves the question of a file to the file", () => {
    const [page, file] = [vi.fn(), vi.fn()];
    const stop = holdsCloseForWords(page);
    render(<Page>{topic}</Page>);
    fireEvent.click(screen.getByRole("button", { name: "Change the topic" }));
    type(screen.getByRole("textbox"), WORDS);
    const release = holdsClose(file);
    release();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    const heard = vi.mocked(ipc.journeyHoldClose).mock.calls.map(([asked]) => asked);
    expect(heard).toEqual([page, file, page, null]);
    stop();
  });
});

it("hands over what was typed as a phone puts keeper away, and nothing as it comes back", async () => {
  render(<Page>{editing}</Page>);
  await settled();
  type(screen.getByRole("textbox", { name: "Message" }), WORDS);
  const seen = vi.spyOn(document, "visibilityState", "get");
  const turns = async (state: DocumentVisibilityState) => {
    seen.mockReturnValue(state);
    await act(async () => void document.dispatchEvent(new Event("visibilitychange")));
  };
  await turns("visible");
  expect(kept()).toEqual([]);
  await turns("hidden");
  expect(kept()).toEqual([["Edited message, Chat: Crew", WORDS]]);
  vi.mocked(ipc.windowReportEdits).mockClear();
  await turns("hidden");
  expect(ipc.windowReportEdits).not.toHaveBeenCalled();
});

/** Another window of keeper's, page 8, over the same disk: every module of keeper's page once more. */
async function opensAnother(shows: "message" | "topic") {
  vi.resetModules();
  const [all, room, form, one, { accountsStore }] = await Promise.all([
    import("./answer-rig"),
    import("@/components/chat/composer"),
    import("@/components/chat/room-people/inline-edit"),
    import("@/lib/stores/one-room"),
    import("@/lib/stores/accounts"),
  ]);
  accountsStore.getState().hydrateAll([account("a", "@ana:h")]);
  keeper.next = 8;
  const page = render(
    <all.Page>
      {shows === "message" ? (
        <room.Composer {...editing.props} />
      ) : (
        <form.InlineEdit {...topic.props} />
      )}
    </all.Page>,
  );
  await settled();
  keeper.next = 7;
  const here = within(page.container);
  if (shows === "topic") fireEvent.click(here.getByRole("button", { name: "Change the topic" }));
  return {
    field: here.getByRole("textbox"),
    cancels: () => fireEvent.click(here.getByRole("button", { name: "Cancel" })),
    leaves: () => page.rerender(<all.Page />),
    hearsTheEndOf: one.accountEnded,
  };
}
/** The other window is just writing what was typed in it; `goes` lets the write go on. */
async function writes(field: HTMLElement) {
  type(field, WORDS);
  keeper.waits = [];
  await pauses();
  expect(keeper.waits).toHaveLength(1);
  return () => {
    const late = keeper.waits ?? [];
    keeper.waits = null;
    for (const take of late) take();
  };
}
const lists = () => screen.queryAllByRole("button", { name: "Unsaved text (1)" });

describe("beside another window", () => {
  it.each(
    MOMENTS,
  )("is offered there neither while it is typed nor once it was given up, %s", async (moment) => {
    const { container } = render(<Page />);
    const other = await opensAnother("topic");
    const offered = await at(moment, () => type(other.field, WORDS), other.cancels, 8);
    expect(kept()).toEqual([]);
    expect(offered).toEqual([]);
    expect(container).toHaveTextContent("");
    expect(lists()).toEqual([]);
  });

  it("is gone in both once this window discarded what the other one let go of", async () => {
    render(<Page />);
    const other = await opensAnother("message");
    const goes = await writes(other.field);
    // Its editor goes while the write is under way, and nobody gave the words up.
    other.leaves();
    goes();
    await pauses();
    expect(kept()).toEqual([["Edited message, Chat: Crew", WORDS]]);
    expect(lists()).toHaveLength(2);
    fireEvent.click(lists()[0]);
    fireEvent.click(screen.getByRole("button", { name: "Discard draft" }));
    fireEvent.click(screen.getByRole("button", { name: "Discard permanently" }));
    await pauses(2_000);
    expect(kept()).toEqual([]);
    expect(lists()).toEqual([]);
  });

  it("goes with the archive of its account though the other window was just writing it", async () => {
    render(<Page />);
    const other = await opensAnother("message");
    const goes = await writes(other.field);
    // keeper tells its messages window that the account is gone before this window hears that it signed out.
    vi.mocked(ipc.signOut).mockImplementationOnce(async () => other.hearsTheEndOf("a"));
    const { result } = renderHook(useSignOut);
    await act(async () => await result.current("a", { deleteArchive: true }));
    const key = "keeper:kept-texts:ended-accounts";
    const noted = localStorage.getItem(key);
    expect(noted).toMatch(/over/);
    expect(noted).not.toMatch(/ana/);
    // As a browser says it to every other window.
    window.dispatchEvent(new StorageEvent("storage", { key }));
    goes();
    await pauses(2_000);
    expect(kept()).toEqual([]);
    // What its editor still has of it is not written again either.
    type(other.field, `${WORDS}, and more`);
    await pauses(2_000);
    expect(kept()).toEqual([]);
    expect(lists()).toEqual([]);
  });
});
