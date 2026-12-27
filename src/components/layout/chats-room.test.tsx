/**
 * Chats (`inbox`) and Archive (`archive`) standing in rooms over the River map (Story 1.3):
 * one mount of the map, floating details below 960 px room width vs pinned at >= 960 px,
 * Escape closing inline details before the room, unmounting on close and preserving drafts.
 */
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { useEffect, useLayoutEffect } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AppShell } from "@/components/layout/app-shell";
import { ChatsRoom, ROOM_DETAIL_FLOAT_BREAKPOINT } from "@/components/layout/chats-room";
import { TooltipProvider } from "@/components/ui/tooltip";
import { useKeptDraft } from "@/lib/kept-drafts";
import type { RoomOnRiver } from "@/lib/room/ground";
import { PaneWidthContext } from "@/lib/room/pane-width";
import { type Room, RoomContext } from "@/lib/room/room";
import { ROOM_SIZE_COOKIE, readRoomSizesForTest } from "@/lib/room/rooms";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { detailStore } from "@/lib/stores/detail-ui";
import { homeStore } from "@/lib/stores/home";
import { type PrimaryView, primaryViewStore } from "@/lib/stores/primary-view";

const FACE = { left: 200, top: 120, width: 900, height: 540 };
const map = vi.hoisted(() => ({
  mounts: 0,
  room: null as RoomOnRiver | null,
}));
const conversation = vi.hoisted(() => ({
  mounts: 0,
  unmounts: 0,
  kept: [] as string[],
}));

vi.mock("@/lib/contributions/journey-shell", () => ({
  DesktopJourneyView: ({ room }: { room: RoomOnRiver | null }) => {
    map.room = room;
    useEffect(() => {
      map.mounts += 1;
    }, []);
    useLayoutEffect(() => room?.door.place(FACE), [room]);
    return <section aria-label="River" />;
  },
}));

vi.mock("@/components/layout/conversation-pane", () => ({
  ConversationPane: ({
    detailOpen,
    onToggleDetail,
    toggleRef,
  }: {
    detailOpen: boolean;
    onToggleDetail: () => void;
    toggleRef?: React.Ref<HTMLButtonElement>;
  }) => {
    useEffect(() => {
      conversation.mounts += 1;
      return () => {
        conversation.unmounts += 1;
      };
    }, []);
    useKeptDraft(() => {
      conversation.kept.push("chat-draft");
      return null;
    });
    return (
      <main>
        <button
          ref={toggleRef}
          type="button"
          aria-label="Toggle detail panel"
          aria-pressed={detailOpen}
          onClick={onToggleDetail}
        >
          Details
        </button>
        <textarea aria-label="Message" />
      </main>
    );
  },
}));

const originalMatchMedia = window.matchMedia;
function mockViewportWidth(width: number) {
  window.matchMedia = vi.fn().mockImplementation((query: string) => {
    const match = query.match(/max-width:\s*(\d+)px/);
    const maxWidth = match ? Number(match[1]) : Number.POSITIVE_INFINITY;
    return {
      matches: width <= maxWidth,
      media: query,
      onchange: null,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      addListener: vi.fn(),
      removeListener: vi.fn(),
      dispatchEvent: vi.fn(),
    };
  });
}

function makeRoom(width: number): Room {
  return {
    width,
    height: 500,
    size: "stone",
    faces: null,
    within: () => () => {},
    beforeLeave: () => () => {},
    need: () => {},
    hold: () => () => {},
    bar: () => {},
    place: () => {},
    leadToOpen: () => false,
  };
}

const go = (view: string) => act(() => primaryViewStore.getState().setView(view as PrimaryView));

beforeEach(() => {
  Object.assign(map, { mounts: 0, room: null });
  Object.assign(conversation, { mounts: 0, unmounts: 0, kept: [] });
  detailStore.setState({ open: false });
  capabilitiesStore.setState({
    capabilities: { ...DEFAULT_CAPABILITIES, trayIcon: true },
    hydrated: true,
  });
});

afterEach(() => {
  cleanup();
  window.matchMedia = originalMatchMedia;
  homeStore.getState().reset();
  detailStore.setState({ open: false });
  primaryViewStore.setState({ view: "inbox" });
  capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: false });
  // biome-ignore lint/suspicious/noDocumentCookie: clearing cookie state between tests
  document.cookie = `${ROOM_SIZE_COOKIE}=; path=/; max-age=0`;
  readRoomSizesForTest();
});

describe("Chats and Archive in rooms over the River", () => {
  it("opens Chats and Archive with 768x420 floor, keeps one River mount, unmounts cleanly and keeps drafts", async () => {
    render(<AppShell />);
    go("journey");
    expect(map.mounts).toBe(1);

    go("inbox");
    expect(await screen.findByRole("region", { name: "Chats" })).toBeInTheDocument();
    expect(map.room).toMatchObject({
      view: "inbox",
      width: 768,
      prefer: 900,
      height: 420,
      covered: false,
    });
    expect(screen.getByRole("main")).toBeInTheDocument();
    expect(map.mounts).toBe(1);

    // Switching to Archive replaces the room over the same single River mount.
    go("archive");
    expect(await screen.findByRole("region", { name: "Archive" })).toBeInTheDocument();
    expect(map.room).toMatchObject({
      view: "archive",
      width: 768,
      prefer: 900,
      height: 420,
      covered: false,
    });
    expect(map.mounts).toBe(1);

    // Escape from composer blurs to heading first, then leaves the room, unmounting ConversationPane
    // through leaveKeepingDrafts so drafts are kept and no unseen chat marks messages read.
    const composer = screen.getByRole("textbox", { name: "Message" });
    composer.focus();
    fireEvent.keyDown(composer, { key: "Escape" });
    expect(primaryViewStore.getState().view).toBe("archive");
    expect(screen.getByRole("heading", { name: "Archive" })).toHaveFocus();

    fireEvent.keyDown(screen.getByRole("heading", { name: "Archive" }), { key: "Escape" });
    expect(primaryViewStore.getState().view).toBe("journey");
    expect(screen.queryByRole("main")).toBeNull();
    expect(conversation.unmounts).toBe(conversation.mounts);
    expect(conversation.kept).toContain("chat-draft");
    expect(map.mounts).toBe(1);
  });

  it("closes an inline DetailPanel on Escape before closing the Chats room", async () => {
    // At 960 px room width, details pin inline rather than floating in a Sheet.
    const widthSpy = vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(960);
    try {
      render(<AppShell />);
      go("journey");
      go("inbox");
      await screen.findByRole("region", { name: "Chats" });

      const toggle = screen.getByRole("button", { name: "Toggle detail panel" });
      fireEvent.click(toggle);
      expect(screen.getByRole("complementary", { name: "Details" })).toBeInTheDocument();
      expect(screen.queryByRole("dialog")).toBeNull();

      // First Escape closes the inline DetailPanel and returns focus to the toggle, staying in Chats.
      const heading = screen.getByRole("heading", { name: "Chats" });
      heading.focus();
      fireEvent.keyDown(heading, { key: "Escape" });
      expect(detailStore.getState().open).toBe(false);
      expect(screen.queryByRole("complementary", { name: "Details" })).toBeNull();
      expect(toggle).toHaveFocus();
      expect(primaryViewStore.getState().view).toBe("inbox");

      // Second Escape closes the Chats room.
      fireEvent.keyDown(toggle, { key: "Escape" });
      expect(primaryViewStore.getState().view).toBe("journey");
    } finally {
      widthSpy.mockRestore();
    }
  });
});

describe("detail panel floating breakpoint inside vs outside a room", () => {
  it("floats details in a Sheet below 960 px room width even on a 1440 px viewport", () => {
    mockViewportWidth(1440);
    detailStore.setState({ open: true });
    render(
      <TooltipProvider>
        <PaneWidthContext value={ROOM_DETAIL_FLOAT_BREAKPOINT - 1}>
          <RoomContext value={makeRoom(ROOM_DETAIL_FLOAT_BREAKPOINT - 1)}>
            <ChatsRoom />
          </RoomContext>
        </PaneWidthContext>
      </TooltipProvider>,
    );
    expect(screen.getByRole("dialog")).toBeInTheDocument();
    expect(screen.getByRole("complementary", { name: "Details" })).toBeInTheDocument();
  });

  it("pins details inline at >= 960 px room width even on a 1200 px viewport", () => {
    mockViewportWidth(1200);
    detailStore.setState({ open: true });
    render(
      <TooltipProvider>
        <PaneWidthContext value={ROOM_DETAIL_FLOAT_BREAKPOINT}>
          <RoomContext value={makeRoom(ROOM_DETAIL_FLOAT_BREAKPOINT)}>
            <ChatsRoom />
          </RoomContext>
        </PaneWidthContext>
      </TooltipProvider>,
    );
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByRole("complementary", { name: "Details" })).toBeInTheDocument();
  });

  it("preserves the 1280 px viewport breakpoint outside a room", () => {
    mockViewportWidth(1200);
    detailStore.setState({ open: true });
    render(
      <TooltipProvider>
        <ChatsRoom />
      </TooltipProvider>,
    );
    expect(screen.getByRole("dialog")).toBeInTheDocument();

    cleanup();
    mockViewportWidth(1280);
    render(
      <TooltipProvider>
        <ChatsRoom />
      </TooltipProvider>,
    );
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByRole("complementary", { name: "Details" })).toBeInTheDocument();
  });
});
