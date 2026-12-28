/** The filter at the head of the chat list, and the menu's groups beside it: one state (all-in-river E04-REQ-03). */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AccountVm, InboxRoomVm } from "@/lib/ipc/client";

const spaceFilter = vi.fn(async (_accountId: string | null, _spaceId: string | null) => {});
const networkFilter = vi.fn(async (_name: string | null) => {});
const mute = vi.fn(async (_name: string, _muted: boolean) => {});
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<object>()),
  setSpaceFilter: (accountId: string | null, spaceId: string | null) =>
    spaceFilter(accountId, spaceId),
  setNetworkFilter: (name: string | null) => networkFilter(name),
  networkMuteGet: async () => false,
  networkMuteSet: (name: string, muted: boolean) => mute(name, muted),
  getFavoritesCollapsed: async () => false,
  listDrafts: async () => [],
  subscribeDraftMirror: async () => 1,
  unsubscribeDraftMirror: async () => {},
}));

import { AccountFooter } from "@/components/layout/account-footer";
import { ChatListPane } from "@/components/layout/chat-list-pane";
import { NetworksGroup } from "@/components/layout/networks-group";
import { SpacesGroup } from "@/components/layout/spaces-group";
import { TooltipProvider } from "@/components/ui/tooltip";
import { accountsStore } from "@/lib/stores/accounts";
import { resetColumnFoldForTest } from "@/lib/stores/column-fold";
import { networksStore } from "@/lib/stores/networks";
import { roomsStore } from "@/lib/stores/rooms";
import { spacesStore } from "@/lib/stores/spaces";

const account = (name: string): AccountVm => ({
  accountId: `id-${name}`,
  userId: `@${name}:example.org`,
  homeserverUrl: "https://matrix.example.org/",
  hueIndex: 0,
  provider: "password",
});
const [alice, bob] = [account("alice"), account("bob")];
const room = (of: AccountVm, displayName: string): InboxRoomVm =>
  ({
    accountId: of.accountId,
    hueIndex: 0,
    roomId: `!${displayName}:example.org`,
    displayName,
    lastMessage: "Until tomorrow.",
    timestamp: 1_700_000_000_000,
    avatarUrl: null,
    isUnread: false,
    mentionCount: 0,
    isArchived: false,
    isFavourite: false,
    isPinned: false,
    network: null,
    muteState: "none",
  }) as InboxRoomVm;

beforeEach(() => {
  spaceFilter.mockClear();
  networkFilter.mockClear();
  resetColumnFoldForTest();
  accountsStore.getState().hydrateAll([alice, bob]);
  spacesStore.setState({
    spaces: [
      { accountId: alice.accountId, spaceId: "!s:example.org", name: "Boat club", avatarUrl: null },
      { accountId: bob.accountId, spaceId: "!t:example.org", name: "Harbour", avatarUrl: null },
    ],
  } as never);
  networksStore.setState({ networks: [{ name: "Signal" }, { name: "Telegram" }] } as never);
  roomsStore.setState({ rooms: [room(alice, "Berths"), room(bob, "Tides")] });
});
afterEach(() => {
  accountsStore.setState({ accounts: [], filterAccountId: null });
  spacesStore.getState().clear();
  networksStore.getState().clear();
  roomsStore.getState().clear();
});

const draw = (menu = false) =>
  render(
    <TooltipProvider>
      {menu && (
        <nav aria-label="Views">
          <SpacesGroup />
          <NetworksGroup />
          <AccountFooter collapsed={false} />
        </nav>
      )}
      <ChatListPane />
    </TooltipProvider>,
  );
const filter = () => screen.queryByRole("button", { name: "Filter" });
const open = async () => {
  fireEvent.click(filter() as HTMLElement);
  return within(await screen.findByRole("dialog", { name: "Filter chats" }));
};
const chips = () =>
  screen.queryAllByRole("button", { name: /^Clear .+ filter$/ }).map((one) => one.ariaLabel);
const chats = () =>
  within(screen.getByRole("list", { name: "Conversations" }))
    .queryAllByRole("button")
    .map((one) => /Berths|Tides/.exec(one.getAttribute("aria-label") ?? "")?.[0]);

describe("the filter of Chats", () => {
  it("chooses an account, a Space and a Network, one of each, with a chip for what is on", async () => {
    draw();
    expect(chats()).toEqual(["Berths", "Tides"]);
    const groups = await open();
    expect(groups.getAllByRole("region").map((one) => one.getAttribute("aria-label"))).toEqual([
      "Accounts",
      "Spaces",
      "Networks",
    ]);
    const press = (name: string) => fireEvent.click(groups.getByRole("button", { name }));
    press(bob.userId);
    expect(chats()).toEqual(["Tides"]);
    press(alice.userId);
    expect(chats()).toEqual(["Berths"]);
    press("Boat club");
    press("Harbour");
    press("Signal");
    expect(spaceFilter).toHaveBeenLastCalledWith(bob.accountId, "!t:example.org");
    expect(networkFilter).toHaveBeenLastCalledWith("Signal");
    expect(groups.getAllByRole("button", { pressed: true })).toHaveLength(3);
    fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    // Escape was for the filter that stood open, and took nothing of what is on.
    expect(chips()).toEqual([
      `Clear ${alice.userId} filter`,
      "Clear Harbour filter",
      "Clear Signal filter",
    ]);

    fireEvent.click(screen.getByRole("button", { name: `Clear ${alice.userId} filter` }));
    expect(accountsStore.getState().filterAccountId).toBeNull();
    expect(chips()).toEqual(["Clear Harbour filter", "Clear Signal filter"]);
  });

  it("is one state with the menu: what is set there is on here, and the other way round", async () => {
    draw(true);
    const menu = within(screen.getByRole("navigation", { name: "Views" }));
    fireEvent.click(menu.getByRole("button", { name: "Telegram" }));
    // By the menu's own row and the act it draws.
    fireEvent.pointerDown(menu.getByRole("button", { name: `Account menu for ${bob.userId}` }));
    fireEvent.click(
      await screen.findByRole("menuitemcheckbox", { name: `Filter inbox to ${bob.userId}` }),
    );
    expect(chats()).toEqual(["Tides"]);
    // The menu gives the focus back to its row as it goes.
    await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
    await act(() => new Promise((done) => setTimeout(done, 20)));
    expect(chips()).toEqual([`Clear ${bob.userId} filter`, "Clear Telegram filter"]);
    const groups = await open();
    const on = (name: string) => groups.getByRole("button", { name, pressed: true });
    expect(on("Telegram")).toBeInTheDocument();
    expect(on(bob.userId)).toBeInTheDocument();
    fireEvent.click(on("Telegram"));
    expect(networkFilter).toHaveBeenLastCalledWith(null);
    fireEvent.click(groups.getByRole("button", { name: "Harbour" }));
    // The popover keeps the rest from a screen reader while it is open.
    const inMenu = (name: string) =>
      within(document.querySelector("nav") as HTMLElement).getByRole("button", {
        name,
        hidden: true,
      });
    expect(inMenu("Telegram")).toHaveAttribute("aria-pressed", "false");
    expect(inMenu("Harbour")).toHaveAttribute("aria-pressed", "true");
    // Both groups are on the page, and each fold names its own rows.
    const ids = [...document.querySelectorAll("[id]")].map(({ id }) => id);
    expect(ids).toEqual([...new Set(ids)]);
  });

  it("mutes a network in one place for the menu too, at once, and takes both back where that was not kept", async () => {
    draw(true);
    const rows = () =>
      screen.getAllByRole("button", { name: /^Signal/, hidden: true }).map((one) => one.ariaLabel);
    await open();
    expect(rows()).toEqual(["Signal", "Signal"]);
    let refuse = () => {};
    mute.mockImplementationOnce(
      () =>
        new Promise((_, no) => {
          refuse = () => no(new Error("not kept"));
        }),
    );
    fireEvent.contextMenu(screen.getAllByRole("button", { name: /^Signal/, hidden: true })[1]);
    fireEvent.click(await screen.findByText("Mute Network"));
    expect(mute).toHaveBeenLastCalledWith("Signal", true);
    expect(rows()).toEqual(["Signal, muted", "Signal, muted"]);
    await act(async () => refuse());
    expect(rows()).toEqual(["Signal", "Signal"]);
  });

  it("clears everything by Escape in the list, and names an account nobody wrote to", async () => {
    draw();
    act(() => accountsStore.getState().toggleFilter(alice.accountId));
    act(() => roomsStore.setState({ rooms: [room(bob, "Tides")] }));
    act(() => networksStore.getState().setActiveNetwork("Signal"));
    await waitFor(() => expect(chips()).toHaveLength(2));
    fireEvent.keyDown(document.getElementById("column-chat-list") as HTMLElement, {
      key: "Escape",
    });
    expect(chips()).toEqual([]);
    expect(networkFilter).toHaveBeenLastCalledWith(null);
    expect(chats()).toEqual(["Tides"]);
  });

  it("is reached from the folded list too, which it unfolds", async () => {
    draw();
    fireEvent.click(screen.getByRole("button", { name: "Collapse chat list" }));
    expect(screen.queryByRole("list", { name: "Conversations" })).toBeNull();
    fireEvent.click(filter() as HTMLElement);
    expect(await screen.findByRole("dialog", { name: "Filter chats" })).toBeInTheDocument();
    expect(document.getElementById("column-chat-list")).not.toHaveAttribute("data-folded");
  });

  it("is not there where there is nothing to choose", () => {
    accountsStore.setState({ accounts: [] });
    spacesStore.getState().clear();
    networksStore.getState().clear();
    draw();
    expect(filter()).toBeNull();
  });
});
