/**
 * What was typed for a Matrix account and never sent is that account's, on this computer too: another one that signs in after it is
 * never shown it, and it goes with the account's archive.
 */
import { act, cleanup, render, renderHook, screen, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApprovalPane } from "@/components/approval/approval-pane";
import { Composer } from "@/components/chat/composer";
import { InlineEdit } from "@/components/chat/room-people/inline-edit";
import { NewGroup } from "@/components/chat/room-people/new-group";
import { useSessionRestore } from "@/hooks/use-session-restore";
import { useSignOut } from "@/hooks/use-sign-out";
import * as ipc from "@/lib/ipc/client";
import type { ConversationRoomVm } from "@/lib/ipc/gen/ConversationRoomVm";
import { conversationRoom } from "@/lib/ipc/messenger/window";
import {
  accountsRestored,
  endsAccount,
  isEnded,
  nameAccount,
  ofAccounts,
  readEndsAgain,
  resetKeptAccountsForTest,
} from "@/lib/kept-accounts";
import { resetKeptBetweenForTest } from "@/lib/kept-between";
import { resetKeptTextsForTest, untold } from "@/lib/kept-texts";
import { accountsStore } from "@/lib/stores/accounts";
import { accountEnded, followRoom } from "@/lib/stores/one-room";
import {
  account,
  asked,
  at,
  begins,
  ends,
  keeper,
  kept,
  MOMENTS,
  Page,
  settled,
  type,
} from "./answer-rig";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof ipc>()),
  windowEditsOpen: vi.fn(),
  windowEditsLook: vi.fn(),
  windowEditsTold: vi.fn(async () => {}),
  windowReportEdits: vi.fn(),
  frontendErrorReport: vi.fn(async () => undefined),
  listPendingDrafts: vi.fn(async () => []),
  sessionRestore: vi.fn(async () => []),
  signOut: vi.fn(async () => {}),
  deleteAccountArchive: vi.fn(async () => {}),
}));
vi.mock("@/lib/ipc/messenger/window", async (original) => ({
  ...(await original<object>()),
  conversationRoom: vi.fn(async () => null),
}));
vi.mock("sonner", () => ({
  toast: Object.assign(vi.fn(), { error: vi.fn(), info: vi.fn(), dismiss: vi.fn() }),
}));

const WORDS = "For the family alone";
const composer = (more: Partial<Parameters<typeof Composer>[0]>) => (
  <Composer accountId="a" roomId="!r" draftLabel="Chat: Family" onSend={vi.fn()} {...more} />
);
const edited = () =>
  composer({ pending: { mode: "edit", targetKey: "k" } as never, editPrefill: "As it was" });
const message = () => screen.getByRole("textbox", { name: "Message" });
const list = () => screen.queryByRole("button", { name: /^Unsaved text/ });

const signOut = async (deleteArchive: boolean) => {
  const { result } = renderHook(useSignOut);
  await act(async () => await result.current("a", { deleteArchive }));
  await settled();
};
/** Another window's note that Ana's account signed out with its archive, as it stands on the device. */
function noted() {
  const all = vi.spyOn(localStorage, "setItem");
  endsAccount("a")(true);
  const [key, value] = all.mock.lastCall as [string, string];
  resetKeptAccountsForTest();
  nameAccount("a", "@ana:h");
  localStorage.setItem(key, value);
}
/** keeper starts again: only its disk, and what the page noted on it, is as before. */
async function restarts(accounts: readonly ipc.AccountVm[], isRestored = true) {
  cleanup();
  await settled();
  resetKeptTextsForTest();
  resetKeptBetweenForTest();
  accountsStore.getState().clear();
  readEndsAgain();
  vi.mocked(ipc.sessionRestore).mockImplementation(async () => {
    if (!isRestored) throw new Error("the keychain is locked");
    return [...accounts];
  });
  render(
    <Page>
      <Restores />
    </Page>,
  );
  await settled();
  await settled();
}
function Restores() {
  useSessionRestore();
  return null;
}

beforeEach(begins);
afterEach(ends);

const PLACES: [string, () => ReactNode, () => HTMLElement | Promise<HTMLElement>][] = [
  ["a message that is edited", edited, message],
  ["an answer in a thread", () => composer({ keepsDraft: false }), message],
  [
    "an approval",
    () => {
      vi.mocked(ipc.listPendingDrafts).mockResolvedValue([
        {
          accountId: "a",
          accountUserId: "@ana:h",
          hueIndex: 0,
          roomId: "!r",
          displayName: "Family",
          network: null,
          body: "Half",
          updatedTs: 0,
        },
      ]);
      return <ApprovalPane />;
    },
    async () => {
      const row = await screen.findByRole("button", { name: /Draft in Family/ });
      act(() => row.focus());
      row.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
      return screen.findByRole("textbox", { name: "Edit draft for Family" });
    },
  ],
  [
    "a room's topic",
    () => (
      <InlineEdit
        room={{ accountId: "a", roomId: "!r" }}
        label="Topic"
        value="Plans"
        empty="No topic"
        save={vi.fn()}
      />
    ),
    () => {
      act(() => screen.getByRole("button", { name: "Change the topic" }).click());
      return screen.getByRole("textbox");
    },
  ],
  [
    "a new group's people",
    () => <NewGroup accountId="a" onNotInvited={vi.fn()} />,
    () => screen.getByRole("textbox", { name: "People" }),
  ],
];

describe.each(PLACES)("%s", (_, draw, field) => {
  it.each(
    MOMENTS,
  )("goes with the archive of its account, from the disk and from every list, %s", async (moment) => {
    render(<Page>{draw()}</Page>);
    await settled();
    type(await field(), WORDS);
    await at(moment, () => signOut(true));
    expect(kept()).toEqual([]);
    // What the editor still has of it is not kept again.
    await asked("quitting");
    expect(kept()).toEqual([]);
    act(() => accountsStore.getState().addAccount(account("b", "@bo:h")));
    await restarts([account("b", "@bo:h")]);
    expect(list()).toBeNull();
  });

  it.each(MOMENTS)("stays after a plain sign-out, for that account alone, %s", async (moment) => {
    render(<Page>{draw()}</Page>);
    await settled();
    type(await field(), WORDS);
    await at(moment, () => signOut(false));
    await restarts([account("b", "@bo:h")]);
    expect(kept()).toHaveLength(1);
    expect(list()).toBeNull();
    // Ana comes back: keeper gives her account another id.
    act(() => accountsStore.getState().addAccount(account("a2", "@ana:h")));
    expect(await screen.findByRole("button", { name: "Unsaved text (1)" })).toBeVisible();
  });
});

it("is over though keeper was ended between the sign-out and its end", async () => {
  render(<Page>{edited()}</Page>);
  await settled();
  type(message(), WORDS);
  await asked("quitting");
  // The process goes the moment Rust has signed out: nothing after that runs in this page.
  vi.mocked(ipc.signOut).mockImplementationOnce(() => new Promise(() => {}));
  const { result } = renderHook(useSignOut);
  void result.current("a", { deleteArchive: true });
  await settled();
  expect(kept()).toHaveLength(1);
  await restarts([account("b", "@bo:h")]);
  expect(list()).toBeNull();
  await waitFor(() => expect(kept()).toEqual([]));
});

it("stays where the sign-out did not go through, now or before keeper was ended", async () => {
  render(<Page>{edited()}</Page>);
  await settled();
  type(message(), WORDS);
  await asked("quitting");
  vi.mocked(ipc.signOut).mockRejectedValueOnce(new Error("busy"));
  const { result } = renderHook(useSignOut);
  await act(async () => {
    await expect(result.current("a", { deleteArchive: true })).rejects.toThrow("busy");
  });
  expect(kept()).toHaveLength(1);
  vi.mocked(ipc.signOut).mockImplementationOnce(() => new Promise(() => {}));
  void result.current("a", { deleteArchive: true });
  await settled();
  // Whether the account is still signed in is not known: nothing is decided.
  await restarts([], false);
  expect(kept()).toHaveLength(1);
  await restarts([account("a", "@ana:h")]);
  expect(kept()).toHaveLength(1);
  expect(await screen.findByRole("button", { name: "Unsaved text (1)" })).toBeVisible();
  expect(isEnded("matrix:@ana:h")).toBe(false);
});

it("ends what another window lets go of only later", async () => {
  render(<Page />);
  await settled();
  await signOut(true);
  // The other window's text comes only now, with the next look.
  const late = {
    ...{ id: "late", version: 1, domain: "typed", entryId: "x", nodeId: "matrix:@ana:h" },
    ...{ name: "Edited message", text: WORDS, baseText: "", at: 1 },
  };
  keeper.disk.set("late", { turn: keeper.turn, text: late });
  vi.mocked(ipc.windowReportEdits).mockClear();
  await act(async () => keeper.say({ kind: "look", turn: keeper.turn }));
  await settled();
  expect(list()).toBeNull();
  expect(vi.mocked(ipc.windowReportEdits).mock.calls.flatMap(([{ refused }]) => refused)).toEqual([
    { id: "late", version: 1 },
  ]);
});

it("ends what the messages window itself holds, as it hears that the account is gone", async () => {
  render(<Page>{edited()}</Page>);
  await settled();
  type(message(), WORDS);
  await asked("quitting");
  expect(kept()).toHaveLength(1);
  // Noted by the main window; this one hears of the sign-out from Rust.
  noted();
  act(() => accountEnded("a"));
  await settled();
  expect(kept()).toEqual([]);
  expect(await asked("quitting")).toBe(true);
  expect(kept()).toEqual([]);
});

it("says whose a text is in the messages window too, which has no list of accounts", async () => {
  accountsStore.getState().clear();
  vi.mocked(conversationRoom).mockResolvedValue({
    accountUserId: "@cy:h",
    room: {} as ConversationRoomVm["room"],
  });
  const followed = followRoom({ accountId: "01CY", roomId: "!r" });
  await settled();
  expect(ofAccounts(["01CY"])).toBe("matrix:@cy:h");
  followed.stop();
});

it("keeps what the account types once it is signed in again", async () => {
  render(<Page />);
  await settled();
  await signOut(true);
  cleanup();
  act(() => accountsStore.getState().addAccount(account("a2", "@ana:h")));
  render(<Page>{composer({ ...edited().props, accountId: "a2" })}</Page>);
  await settled();
  type(message(), WORDS);
  expect(await asked("quitting")).toBe(true);
  expect(kept()).toEqual([["Edited message, Chat: Family", WORDS]]);
});

it("leaves a text of no account, and one whose other account is still here, as they are", () => {
  act(() => accountsRestored([]));
  noted();
  readEndsAgain();
  expect(isEnded("matrix:@ana:h")).toBe(true);
  expect(isEnded("matrix:@ana:h @ana:work")).toBe(false);
  expect(isEnded("n1")).toBe(false);
  expect(untold()).toEqual([]);
});
