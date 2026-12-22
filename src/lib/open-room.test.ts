import { afterEach, describe, expect, it, vi } from "vitest";

const toast = vi.hoisted(() => vi.fn());
vi.mock("sonner", () => ({ toast }));

import { hiddenViewSentence } from "@/lib/go-to-view";
import { openRoom } from "@/lib/open-room";
import { homeStore } from "@/lib/stores/hidden-views";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { roomsStore } from "@/lib/stores/rooms";
import { homeVm } from "@/test/home-vm";

afterEach(() => {
  roomsStore.getState().selectRoom(null);
  homeStore.getState().reset();
  toast.mockReset();
});

describe("openRoom", () => {
  it("goes to Chats at the room, on its account", () => {
    primaryViewStore.getState().setView("graph");
    openRoom({ accountId: "a2", roomId: "!r:example.org" });
    expect(primaryViewStore.getState().view).toBe("inbox");
    expect(roomsStore.getState().selected).toEqual({ accountId: "a2", roomId: "!r:example.org" });
  });

  it("opens nothing where this device hides Chats, and says so", () => {
    primaryViewStore.getState().setView("graph");
    homeStore.getState().applyHome(homeVm({ hiddenViews: ["inbox"] }));
    openRoom({ accountId: "a2", roomId: "!r:example.org" });
    expect(primaryViewStore.getState().view).toBe("graph");
    expect(roomsStore.getState().selected).toBeNull();
    expect(toast).toHaveBeenCalledWith(hiddenViewSentence("inbox"), expect.anything());
  });
});
