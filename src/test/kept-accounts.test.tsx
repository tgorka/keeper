/**
 * What was typed for a Matrix account and never sent is that account's, on this computer too: another one that signs in after it is
 * never shown it, and it goes with the account's archive.
 */
import {
  act,
  cleanup,
  fireEvent,
  render,
  renderHook,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AccountDialogs } from "@/components/account/account-dialogs";
import { ApprovalPane } from "@/components/approval/approval-pane";
import { DraftsStoneBody } from "@/components/approval/drafts-stone-body";
import { Composer } from "@/components/chat/composer";
import { InlineEdit } from "@/components/chat/room-people/inline-edit";
import { NewGroup } from "@/components/chat/room-people/new-group";
import type { PlaceBodyProps } from "@/components/graph-journey/places/contract";
import { useSessionRestore } from "@/hooks/use-session-restore";
import { useSignOut } from "@/hooks/use-sign-out";
import { signOutAct } from "@/lib/account-acts";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import * as ipc from "@/lib/ipc/client";
import type { ConversationRoomVm } from "@/lib/ipc/gen/ConversationRoomVm";
import { roomsAt } from "@/lib/ipc/messenger/addresses";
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
import { ownRow } from "@/lib/stores/drafts-stone";
import { accountEnded, followRoom } from "@/lib/stores/one-room";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { proposedDraftsStore, restForTest } from "@/lib/stores/proposed-drafts";
import { draftFixture, draftsFake } from "../../dev/messenger/drafts";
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
  frontendErrorReport: vi.fn(async () => undefined),
  listPendingDrafts: vi.fn(async () => []),
  loadDraft: vi.fn(async () => null),
  saveDraft: vi.fn(async () => {}),
  sessionRestore: vi.fn(async () => []),
  signOut: vi.fn(async () => {}),
  deleteAccountArchive: vi.fn(async () => {}),
}));
vi.mock("@/lib/ipc/messenger/window", async (original) => ({
  ...(await original<object>()),
  conversationRoom: vi.fn(async () => null),
}));
vi.mock("@/lib/ipc/messenger/addresses", async (original) => ({
  ...(await original<object>()),
  roomsAt: vi.fn(async () => []),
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

const signOut = async (deleteArchive: boolean, accountId = "a") => {
  const { result } = renderHook(useSignOut);
  await act(async () => await result.current(accountId, { deleteArchive }));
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
    "a program's draft for one of its rooms",
    () => {
      const fake = draftsFake([draftFixture("d1")]);
      resetCoreClientForTest({
        call: (operation: string, input: unknown) => fake.operations[operation](input),
      } as unknown as CoreClient);
      const room = { accountId: "a", roomId: "!r", name: "Family", network: null, members: 3 };
      vi.mocked(roomsAt).mockImplementation(
        async (addresses) =>
          addresses.map((address) => ({ address, rooms: [room] })) as unknown as Awaited<
            ReturnType<typeof roomsAt>
          >,
      );
      return <ApprovalPane />;
    },
    async () => {
      const edit = await screen.findByRole("button", { name: "Edit" });
      restForTest();
      act(() => edit.click());
      return screen.getByRole("textbox", { name: "Text of the draft" });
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
    const it = await field();
    await at(
      moment,
      () => type(it, WORDS),
      () => signOut(true),
    );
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
    const it = await field();
    await at(
      moment,
      () => type(it, WORDS),
      () => signOut(false),
    );
    await restarts([account("b", "@bo:h")]);
    expect(kept()).toHaveLength(1);
    expect(list()).toBeNull();
    // Ana comes back: keeper gives her account another id.
    act(() => accountsStore.getState().addAccount(account("a2", "@ana:h")));
    expect(await screen.findByRole("button", { name: "Unsaved text (1)" })).toBeVisible();
  });
});

it("goes with the archive wherever the sign-out is asked for: one dialog answers the menu and the map", async () => {
  render(
    <>
      <Page>{edited()}</Page>
      <AccountDialogs />
    </>,
  );
  await settled();
  type(message(), WORDS);
  await pauses();
  expect(kept()).toHaveLength(1);
  // What a row of the menu and one of Options draw.
  act(() => signOutAct(account("a", "@ana:h")).run());
  const dialog = within(await screen.findByRole("alertdialog"));
  fireEvent.click(dialog.getByRole("button", { name: "…and delete this Account's archive" }));
  type(dialog.getByRole("textbox", { name: "Type @ana:h to confirm deletion" }), "@ana:h");
  fireEvent.click(dialog.getByRole("button", { name: "Sign out and delete archive" }));
  await waitFor(() => expect(ipc.signOut).toHaveBeenCalledWith("a"));
  await pauses(2_000);
  expect(kept()).toEqual([]);
  expect(list()).toBeNull();
});

it("does not stand in a program's draft for whoever signs in next", async () => {
  const [, draw, field] = PLACES.find(([place]) => place.startsWith("a program's")) ?? PLACES[0];
  render(<Page>{draw()}</Page>);
  await settled();
  type(await field(), WORDS);
  await pauses();
  expect(Object.values(proposedDraftsStore.getState().edits)).toEqual([WORDS]);
  await signOut(false);
  act(() => accountsStore.getState().addAccount(account("b", "@bo:h")));
  await pauses();
  expect(proposedDraftsStore.getState().edits).toEqual({});
  expect(screen.queryByText(WORDS)).toBeNull();
  expect(list()).toBeNull();
  expect(kept()).toHaveLength(1);
});

it.each([
  ["a", 1],
  ["b", 0],
])("belongs to the account the person chose in the form last: account %s takes it along or not", async (gone, left) => {
  act(() => accountsStore.getState().addAccount(account("b", "@bo:h")));
  const group = (accountId: string) => (
    <Page>
      <NewGroup accountId={accountId} onNotInvited={vi.fn()} />
    </Page>
  );
  const { rerender } = render(group("a"));
  await settled();
  type(screen.getByRole("textbox", { name: "People" }), WORDS);
  await pauses();
  rerender(group("b"));
  await pauses();
  expect([...keeper.disk.values()].map(({ text }) => text.nodeId)).toEqual(["matrix:@bo:h"]);
  await signOut(true, gone);
  expect(kept()).toHaveLength(left);
});

it.each([
  ["goes with the archive", true],
  ["stays after a plain sign-out, for that account alone,", false],
])("%s also where it was kept beside another draft of its room", async (_, deleteArchive) => {
  const draft = {
    ...{ accountId: "a", accountUserId: "@ana:h", hueIndex: 0, roomId: "!r" },
    ...{ displayName: "Family", network: null, body: "As it was", updatedTs: 0 },
  };
  vi.mocked(ipc.listPendingDrafts).mockResolvedValue([draft]);
  // Another window wrote there meanwhile: neither text takes the other's place.
  vi.mocked(ipc.loadDraft).mockResolvedValue("Of another window");
  primaryViewStore.setState({ view: RIVER_VIEW });
  const { rerender } = render(
    <Page>
      <DraftsStoneBody bodyKey={ownRow("a", "!r")} {...({} as PlaceBodyProps)} />
    </Page>,
  );
  fireEvent.click(await screen.findByRole("button", { name: "Edit" }));
  type(await screen.findByRole("textbox", { name: "Edit draft for Family" }), WORDS);
  await pauses();
  rerender(<Page />);
  await pauses();
  expect(kept()).toEqual([["Message for Family", WORDS]]);
  expect([...keeper.disk.values()].map(({ text }) => text.nodeId)).toEqual(["matrix:@ana:h"]);
  expect(list()).toBeVisible();
  await signOut(deleteArchive);
  expect(kept()).toHaveLength(deleteArchive ? 0 : 1);
  expect(list()).toBeNull();
  act(() => accountsStore.getState().addAccount(account("a2", "@ana:h")));
  if (deleteArchive) expect(list()).toBeNull();
  else expect(list()).toBeVisible();
  vi.mocked(ipc.loadDraft).mockResolvedValue(null);
  vi.mocked(ipc.listPendingDrafts).mockResolvedValue([]);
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
