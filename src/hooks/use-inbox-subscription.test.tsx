/**
 * The shell's one inbox subscription (JP/AD-8). What the chat list shows of it is
 * `chat-list-pane.test.tsx`'s, and that River still hears a new unread is `messages.test.tsx`'s; here
 * is what only the hook decides: when it starts again.
 */
import { act, cleanup, render, waitFor } from "@testing-library/react";
import { StrictMode } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { AccountVm, InboxBatch, InboxRoomVm } from "@/lib/ipc/client";
import { accountsStore } from "@/lib/stores/accounts";
import { homeStore } from "@/lib/stores/hidden-views";
import { networksStore } from "@/lib/stores/networks";
import { roomsStore } from "@/lib/stores/rooms";
import { homeVm } from "@/test/home-vm";
import { askInboxAgain, inboxStreamStore, useInboxSubscription } from "./use-inbox-subscription";

const ipc = vi.hoisted(() => ({ subscribeInbox: vi.fn(), unsubscribeInbox: vi.fn() }));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  ...ipc,
}));

const account = (accountId: string): AccountVm => ({
  accountId,
  userId: `@${accountId}:example.org`,
  homeserverUrl: "https://example.org/",
  hueIndex: 0,
  provider: "password",
});
const roomOf = (accountId: string) => ({ accountId, roomId: "!a" }) as InboxRoomVm;

let onInbox: (batch: InboxBatch) => void;
function Shell() {
  useInboxSubscription();
  return null;
}

beforeEach(() => {
  accountsStore.getState().clear();
  roomsStore.getState().clear();
  networksStore.getState().clear();
  let id = 0;
  ipc.unsubscribeInbox.mockReset().mockResolvedValue(undefined);
  ipc.subscribeInbox.mockReset().mockImplementation(async (sink: typeof onInbox) => {
    onInbox = sink;
    id += 1;
    return id;
  });
});
afterEach(cleanup);

it("asks again after a refused start, and only then", async () => {
  ipc.subscribeInbox.mockRejectedValueOnce({ message: "locked" });
  accountsStore.getState().hydrateAll([account("ada")]);
  render(<Shell />);
  await waitFor(() => expect(inboxStreamStore.getState().errored).toBe(true));
  act(askInboxAgain);
  await waitFor(() => expect(inboxStreamStore.getState().startedAtMs).not.toBeNull());
  expect(inboxStreamStore.getState().errored).toBe(false);
  act(() => onInbox({ ops: [{ op: "reset", rooms: [roomOf("ada")] }], total: 1 }));
  inboxStreamStore.setState({ startedAtMs: Date.now() - 10_000 });
  act(askInboxAgain);
  expect(ipc.subscribeInbox).toHaveBeenCalledTimes(2);
});

it("asks again for an account Rust left out, but not while a filter hides rooms", async () => {
  accountsStore.getState().hydrateAll([account("ada"), account("bob")]);
  render(<Shell />);
  await waitFor(() => expect(inboxStreamStore.getState().startedAtMs).not.toBeNull());
  act(() => onInbox({ ops: [{ op: "reset", rooms: [roomOf("ada")] }], total: 1 }));
  // Its rooms may still be on their way.
  act(askInboxAgain);
  expect(ipc.subscribeInbox).toHaveBeenCalledTimes(1);
  inboxStreamStore.setState({ startedAtMs: Date.now() - 10_000 });
  networksStore.getState().setActiveNetwork("Signal");
  act(askInboxAgain);
  expect(ipc.subscribeInbox).toHaveBeenCalledTimes(1);
  networksStore.getState().setActiveNetwork(null);
  act(askInboxAgain);
  await waitFor(() => expect(ipc.unsubscribeInbox).toHaveBeenCalledWith(1));
  expect(ipc.subscribeInbox).toHaveBeenCalledTimes(2);
});

it("hears nothing where the home hides Chats, and all of it again when it is back", async () => {
  accountsStore.getState().hydrateAll([account("ada")]);
  homeStore.getState().applyHome(homeVm({ hiddenViews: ["inbox", "archive"] }));
  render(<Shell />);
  expect(ipc.subscribeInbox).not.toHaveBeenCalled();
  act(() => homeStore.getState().applyHome(homeVm({ hiddenViews: ["inbox"] })));
  await waitFor(() => expect(inboxStreamStore.getState().startedAtMs).not.toBeNull());
  act(() => homeStore.getState().applyHome(homeVm({ hiddenViews: ["inbox", "archive"] })));
  expect(ipc.unsubscribeInbox).toHaveBeenCalledWith(1);
});

it("leaves one stream behind a double mount, and none behind the shell", async () => {
  accountsStore.getState().hydrateAll([account("ada")]);
  const { unmount } = render(
    <StrictMode>
      <Shell />
    </StrictMode>,
  );
  await waitFor(() => expect(ipc.unsubscribeInbox).toHaveBeenCalledTimes(1));
  expect(ipc.subscribeInbox).toHaveBeenCalledTimes(2);
  unmount();
  expect(ipc.unsubscribeInbox.mock.calls.map(([id]) => id).sort()).toEqual([1, 2]);
  expect(inboxStreamStore.getState()).toMatchObject({ startedAtMs: null, loadedInbox: false });
});
