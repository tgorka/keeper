import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const calls = vi.hoisted(() => ({ toast: vi.fn(), messagesOpen: vi.fn(), logged: vi.fn() }));
vi.mock("sonner", () => ({ toast: calls.toast }));
vi.mock("@/lib/ipc/messenger/window", () => ({ messagesOpen: calls.messagesOpen }));
vi.mock("@/lib/failure", () => ({ logFailure: () => calls.logged }));

import { hiddenViewSentence } from "@/lib/go-to-view";
import type { PlatformDisclosureVm } from "@/lib/ipc/client";
import { openRoom, openRoomsHere } from "@/lib/open-room";
import { homeStore } from "@/lib/stores/hidden-views";
import { platformStore } from "@/lib/stores/platform";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { roomsStore } from "@/lib/stores/rooms";
import { homeVm } from "@/test/home-vm";

const ROOM = { accountId: "a2", roomId: "!r:example.org" };
const inChats = () => ({
  view: primaryViewStore.getState().view,
  selected: roomsStore.getState().selected,
});
const NOT_MOVED = { view: "graph", selected: null };
const IN_CHATS = { view: "inbox", selected: ROOM };

beforeEach(() => {
  primaryViewStore.getState().setView("graph");
  calls.messagesOpen.mockResolvedValue(true);
});

afterEach(() => {
  roomsStore.getState().selectRoom(null);
  homeStore.getState().reset();
  platformStore.setState({ disclosure: null });
  vi.clearAllMocks();
});

describe("openRoom", () => {
  it("opens the messages window at the room and leaves this one where it is", async () => {
    openRoom(ROOM);
    await vi.waitFor(() =>
      expect(calls.messagesOpen).toHaveBeenCalledExactlyOnceWith(ROOM.accountId, ROOM.roomId),
    );
    expect(inChats()).toEqual(NOT_MOVED);
  });

  it("goes to Chats where the window could not open", async () => {
    calls.messagesOpen.mockResolvedValueOnce(false);
    openRoom(ROOM);
    await vi.waitFor(() => expect(inChats()).toEqual(IN_CHATS));

    primaryViewStore.getState().setView("graph");
    roomsStore.getState().selectRoom(null);
    calls.messagesOpen.mockRejectedValueOnce({ code: "internal" });
    openRoom(ROOM);
    await vi.waitFor(() => expect(inChats()).toEqual(IN_CHATS));
    expect(calls.logged).toHaveBeenCalledOnce();
  });

  it("goes to Chats on a phone, which has one window", () => {
    platformStore.setState({ disclosure: {} as PlatformDisclosureVm });
    openRoom(ROOM);
    expect(inChats()).toEqual(IN_CHATS);
    expect(calls.messagesOpen).not.toHaveBeenCalled();
  });

  it("opens nothing where this device hides Chats, and says so", () => {
    homeStore.getState().applyHome(homeVm({ hiddenViews: ["inbox"] }));
    openRoom(ROOM);
    expect(inChats()).toEqual(NOT_MOVED);
    expect(calls.messagesOpen).not.toHaveBeenCalled();
    expect(calls.toast).toHaveBeenCalledWith(hiddenViewSentence("inbox"), expect.anything());
  });

  it("opens in place in the messages window itself", () => {
    const go = vi.fn();
    const stop = openRoomsHere(go);
    openRoom(ROOM);
    expect(go).toHaveBeenCalledExactlyOnceWith(ROOM);
    expect(calls.messagesOpen).not.toHaveBeenCalled();
    stop();
    openRoom(ROOM);
    expect(calls.messagesOpen).toHaveBeenCalledOnce();
  });
});
