import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  AccountVm,
  ApprovalDraftVm,
  BridgeDiscoveryVm,
  BridgeNetworkVm,
  InboxBatch,
  InboxRoomVm,
} from "@/lib/ipc/client";
import { accountStore, NO_ACCOUNT } from "@/lib/stores/account";
import { accountStatusStore } from "@/lib/stores/account-status";
import { accountsStore } from "@/lib/stores/accounts";
import { archiveRoomsStore } from "@/lib/stores/archive-rooms";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { composerStore } from "@/lib/stores/composer";
import { detailStore } from "@/lib/stores/detail-ui";
import { encryptionStatusStore } from "@/lib/stores/encryption-status";
import { favoritesRoomsStore } from "@/lib/stores/favorites-rooms";
import { leadingDrawerStore } from "@/lib/stores/leading-drawer";
import { mapBarStore } from "@/lib/stores/map-bar";
import { pinsRoomsStore } from "@/lib/stores/pins-rooms";
import { platformStore } from "@/lib/stores/platform";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { roomsStore } from "@/lib/stores/rooms";
import { searchSurfaceStore } from "@/lib/stores/search-surface";
import { accountVm } from "@/test/account-fixture";

// Mock the typed IPC wrapper so the mounted panes never touch Tauri. The inbox
// subscription captures its `onInbox` handler so a test can stream rows; every
// other subscription resolves a stub id and never emits, and one-shot reads
// resolve benign empties — the stack under test only projects selection state.
const subscribeInbox = vi.fn();
const syncNow = vi.fn(async (): Promise<void> => {});
// Story 66.1: the view surfaces' reads. Approvals lists drafts; Bridges
// discovers per account; Sync reads the profile mirror. Each is a spy so a
// surface test can seed what its pane draws.
const listPendingDrafts = vi.fn(async (): Promise<ApprovalDraftVm[]> => []);
const approveDraft = vi.fn(async (_a: string, _r: string, _b: string): Promise<void> => {});
const clearDraft = vi.fn(async (_a: string, _r: string): Promise<void> => {});
const bridgeCatalog = vi.fn(async (): Promise<BridgeNetworkVm[]> => []);
const bridgeDiscover = vi.fn(
  async (): Promise<BridgeDiscoveryVm> => ({ homeserver: "example.org", networks: [] }),
);
const bbctlAvailability = vi.fn();
/** A read that never answers, for the voice surfaces (AD-179: unanswered renders nothing). */
const pending = new Promise<never>(() => {});
vi.mock("@/lib/ipc/client", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/ipc/client")>();
  return {
    ...actual,
    subscribeInbox: (...handlers: unknown[]) => subscribeInbox(...handlers),
    agentsSessionsSubscribe: vi.fn(async () => "database-sessions"),
    agentsSessionsUnsubscribe: vi.fn(async () => {}),
    agentApprovalsSubscribe: vi.fn(async () => "database-approvals"),
    agentApprovalsUnsubscribe: vi.fn(async () => {}),
    unsubscribeInbox: vi.fn(async (): Promise<void> => {}),
    listDrafts: vi.fn(async (): Promise<Array<[string, string]>> => []),
    getFavoritesCollapsed: vi.fn(async (): Promise<boolean> => false),
    setFavoritesCollapsed: vi.fn(async (): Promise<void> => {}),
    subscribeDraftMirror: vi.fn(async (): Promise<number> => 1),
    unsubscribeDraftMirror: vi.fn(async (): Promise<void> => {}),
    subscribeTimeline: vi.fn(async (): Promise<number> => 1),
    unsubscribeTimeline: vi.fn(async (): Promise<void> => {}),
    subscribeTyping: vi.fn(async (): Promise<number> => 1),
    unsubscribeTyping: vi.fn(async (): Promise<void> => {}),
    subscribeOutbox: vi.fn(async (): Promise<number> => 1),
    unsubscribeOutbox: vi.fn(async (): Promise<void> => {}),
    markRoomRead: vi.fn(async (): Promise<void> => {}),
    releaseReceipt: vi.fn(async (): Promise<void> => {}),
    couplingCaveats: vi.fn(async () => []),
    incognitoGet: vi.fn(async () => ({
      effective: false,
      source: "global" as const,
      global: false,
      account: null,
      chat: null,
    })),
    loadDraft: vi.fn(async (): Promise<string | null> => null),
    saveDraft: vi.fn(async (): Promise<void> => {}),
    keepDraft: vi.fn(async (): Promise<void> => {}),
    loadRemoteDraft: vi.fn(async () => null),
    mirrorDraft: vi.fn(async (): Promise<void> => {}),
    clearDraftMirror: vi.fn(async (): Promise<void> => {}),
    // The leading drawer mounts SidebarPane → SettingsDialog, which reads the
    // encryption posture on open. Stub it so opening the drawer never hits Tauri.
    encryptionPosture: vi.fn(() => Promise.resolve(false)),
    // The always-mounted PhoneSearchSurface queries these when opened; stub them
    // so a pull-down/magnifier open in the stack tests never reaches Tauri.
    paletteQuery: vi.fn(async () => ({ contacts: [], chats: [], actions: [] })),
    searchArchive: vi.fn(async () => []),
    // Pull-to-refresh (Story 13.6): the sync-loop kick is a spy.
    syncNow: () => syncNow(),
    // The Approvals surface (Story 66.1).
    listPendingDrafts: () => listPendingDrafts(),
    approveDraft: (a: string, r: string, b: string) => approveDraft(a, r, b),
    clearDraft: (a: string, r: string) => clearDraft(a, r),
    // The Bridges surface (Story 66.1): discovery, no runner.
    bridgeCatalog: () => bridgeCatalog(),
    bridgeDiscover: () => bridgeDiscover(),
    bbctlAvailability: () => bbctlAvailability(),
    // Unanswered (the mock never resolves), so no voice affordance renders (AD-179).
    voiceAvailability: vi.fn(() => pending),
    voiceWakeGet: vi.fn(() => pending),
  };
});

// SidebarPane's account footer renders `useSignOut` (imports the IPC client);
// mock the hook so opening the drawer never reaches Tauri.
vi.mock("@/hooks/use-sign-out", () => ({
  useSignOut: () => vi.fn(),
}));

// The stale-resume "Connecting…" pill state (Story 14.4) is driven by a
// visibility/status hook with its own unit suite; here the shell's RENDERING of
// that state is under test, so the hook is a settable stub.
const staleResumePill = { connecting: false };
vi.mock("@/hooks/use-stale-resume-pill", () => ({
  useStaleResumePill: () => staleResumePill.connecting,
}));

// The conversation pane subscribes to native drag-drop via `getCurrentWebview()`.
// Mock it so the listener registers (and unregisters) without a real Tauri webview.
vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({
    onDragDropEvent: vi.fn((_handler?: (e: unknown) => void) => Promise.resolve(() => {})),
  }),
}));

import { dispatchPaletteAction } from "@/components/command-palette/actions";
import { PhoneShell, TABLET_NO_ROOM_SENTENCE } from "@/components/layout/phone-shell";
import { PROXY_DOCK_LABEL } from "@/components/layout/proxy-dock-sheet";
import { SETTINGS_PHONE_BACK_TO_LIST } from "@/components/layout/settings-pane";
import { sidebarViews } from "@/components/layout/sidebar-pane";
import { VERIFY_BANNER_TEXT } from "@/components/layout/verify-banner";
import {
  SETTINGS_BACK_LABEL,
  SETTINGS_CATEGORIES_LABEL,
} from "@/components/settings/settings-categories";
import { useInboxSubscription } from "@/hooks/use-inbox-subscription";
import { isChatWindowView, phoneRoutesView } from "@/lib/phone-surfaces";
import { homeStore } from "@/lib/stores/home";
import { keeperbookStore } from "@/lib/stores/keeperbook";
import { homeVm } from "@/test/home-vm";

const account: AccountVm = {
  accountId: "01ARZ3NDEKTSV4RRFFQ69G5FAV",
  userId: "@alice:example.org",
  homeserverUrl: "https://matrix.example.org/",
  hueIndex: 0,
  provider: "password",
};

const selection = { accountId: account.accountId, roomId: "!a:example.org" };

function inboxRoom(roomId: string, displayName: string): InboxRoomVm {
  return {
    accountId: account.accountId,
    hueIndex: 0,
    roomId,
    displayName,
    lastMessage: "",
    timestamp: null,
    avatarUrl: null,
    isUnread: false,
    mentionCount: 0,
    isArchived: false,
    isPinned: false,
    isFavourite: false,
    network: null,
    networkId: null,
    muteState: "none",
  };
}

/**
 * Mock matchMedia at a phone-tier width so any `max-width: <bp>` query matches
 * when the simulated viewport is below that breakpoint, and drive the
 * `(prefers-reduced-motion: reduce)` query for `useReducedMotion` (Story 13.2).
 * Tests default to reduced motion so pops unmount synchronously (jsdom never
 * fires `transitionend`); motion-specific tests pass `reducedMotion: false`
 * and end transitions by hand. `resize` changes the viewport and fires every
 * registered `change` listener, as the on-screen keyboard does.
 */
const originalMatchMedia = window.matchMedia;
function mockViewportWidth(width: number, { reducedMotion = true, height = 844 } = {}) {
  const viewport = { width, height };
  const listeners = new Set<() => void>();
  window.matchMedia = vi.fn().mockImplementation((query: string) => ({
    // Every `max-width`/`min-width`/`min-height` feature joined by `and` must
    // hold, as in a browser.
    get matches() {
      return query.includes("prefers-reduced-motion")
        ? reducedMotion
        : query.split(" and ").every((feature) => {
            const [, name, px] = feature.match(/(max-width|min-width|min-height):\s*(\d+)px/) ?? [];
            const bound = Number(px);
            return name === "max-width"
              ? viewport.width <= bound
              : name === "min-width"
                ? viewport.width >= bound
                : name === "min-height"
                  ? viewport.height >= bound
                  : true;
          });
    },
    media: query,
    onchange: null,
    addEventListener: (_: string, listener: () => void) => listeners.add(listener),
    removeEventListener: (_: string, listener: () => void) => listeners.delete(listener),
    addListener: vi.fn(),
    removeListener: vi.fn(),
    dispatchEvent: vi.fn(),
  }));
  return {
    resize(nextWidth: number, nextHeight: number) {
      viewport.width = nextWidth;
      viewport.height = nextHeight;
      for (const listener of listeners) {
        listener();
      }
    },
  };
}

/** The stack as the shell mounts it: beside the one inbox subscription its list reads (JP/AD-8). */
function Phone() {
  useInboxSubscription();
  return <PhoneShell />;
}

/** Render the stack and stream a set of inbox rows through the captured emitter. */
async function renderWithRooms(rooms: Array<{ roomId: string; displayName: string }>) {
  const captured: { onInbox: ((b: InboxBatch) => void) | null } = { onInbox: null };
  subscribeInbox.mockImplementation((onInbox: (b: InboxBatch) => void) => {
    captured.onInbox = onInbox;
    return Promise.resolve(1);
  });
  accountsStore.getState().addAccount(account);
  const view = render(<Phone />);
  act(() => {
    captured.onInbox?.({
      ops: [{ op: "reset", rooms: rooms.map((r) => inboxRoom(r.roomId, r.displayName)) }],
      total: rooms.length,
    });
  });
  await waitFor(() => {
    expect(screen.getByText(rooms[0].displayName)).toBeInTheDocument();
  });
  return view;
}

/** The stack-level wrapper for the given level (presence + transform target). */
function stackLevel(level: 0 | 1 | 2): HTMLElement {
  const node = document.querySelector<HTMLElement>(`[data-level="${level}"]`);
  if (node === null) {
    throw new Error(`stack level ${level} is not mounted`);
  }
  return node;
}

/** Mock every rect at the given width so the edge-swipe reads a real drag range. */
function mockRectWidth(width: number) {
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockReturnValue({
    width,
    height: 700,
    top: 0,
    left: 0,
    right: width,
    bottom: 700,
    x: 0,
    y: 0,
    toJSON: () => ({}),
  } as DOMRect);
}

beforeEach(() => {
  mockViewportWidth(390);
  homeStore.getState().reset();
  accountsStore.getState().clear();
  accountsStore.setState({ filterAccountId: null });
  roomsStore.getState().clear();
  roomsStore.getState().selectRoom(null);
  roomsStore.getState().clearFocus();
  archiveRoomsStore.getState().clear();
  pinsRoomsStore.getState().clear();
  favoritesRoomsStore.getState().clear();
  primaryViewStore.getState().setView("inbox");
  detailStore.setState({ open: false });
  leadingDrawerStore.getState().close();
  searchSurfaceStore.setState({ isOpen: false, scope: "chats", chatLock: null });
  composerStore.setState({ focusNonce: 0 });
  accountStatusStore.getState().reset();
  capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: false });
  subscribeInbox.mockReset();
  subscribeInbox.mockResolvedValue(1);
  syncNow.mockReset();
  syncNow.mockResolvedValue(undefined);
  staleResumePill.connecting = false;
});

afterEach(() => {
  window.matchMedia = originalMatchMedia;
  vi.restoreAllMocks();
});

describe("PhoneShell", () => {
  it("renders only the Inbox at level 0", () => {
    render(<Phone />);
    // No account → the chat list sits in its loading state; the Room and Detail
    // levels are unmounted and no back control exists at the stack root.
    expect(screen.getByLabelText("Loading conversations")).toBeInTheDocument();
    expect(screen.queryByRole("main")).not.toBeInTheDocument();
    expect(screen.queryByRole("complementary")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Back/ })).not.toBeInTheDocument();
  });

  it("pushes the Room level over the still-mounted Inbox when a room is selected", async () => {
    render(<Phone />);
    act(() => {
      roomsStore.getState().selectRoom(selection);
    });
    await waitFor(() => {
      expect(screen.getByRole("main")).toBeInTheDocument();
    });
    expect(screen.getByRole("button", { name: "Back to Inbox" })).toBeInTheDocument();
    // Level 0 stays mounted underneath the opaque Room overlay.
    expect(screen.getByLabelText("Loading conversations")).toBeInTheDocument();
    expect(screen.queryByRole("complementary")).not.toBeInTheDocument();
  });

  it("pushes the Detail level over the Room when detail opens", async () => {
    render(<Phone />);
    act(() => {
      roomsStore.getState().selectRoom(selection);
    });
    // Open Detail in a separate commit: the DW-109 effect closes Detail on any
    // selection change, so a same-batch select+open would (correctly) land on
    // the Room level.
    act(() => {
      detailStore.getState().openDetail();
    });
    await waitFor(() => {
      expect(screen.getByRole("complementary", { name: "Details" })).toBeInTheDocument();
    });
    // The Room and Inbox levels stay mounted underneath. With no streamed room
    // VM the Detail header's back name degrades to a generic "Back".
    expect(screen.getByRole("main")).toBeInTheDocument();
    expect(screen.getByLabelText("Loading conversations")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Back" })).toBeInTheDocument();
  });

  it("back pops exactly one level: Detail -> Room -> Inbox", async () => {
    render(<Phone />);
    act(() => {
      roomsStore.getState().selectRoom(selection);
    });
    // Open Detail in a separate commit: the DW-109 effect closes Detail on any
    // selection change, so a same-batch select+open would (correctly) land on
    // the Room level.
    act(() => {
      detailStore.getState().openDetail();
    });
    await waitFor(() => {
      expect(screen.getByRole("complementary", { name: "Details" })).toBeInTheDocument();
    });

    // Level 2 -> 1: detail closes, the Room stays open, selection preserved.
    fireEvent.click(screen.getByRole("button", { name: "Back" }));
    expect(screen.queryByRole("complementary")).not.toBeInTheDocument();
    expect(screen.getByRole("main")).toBeInTheDocument();
    expect(detailStore.getState().open).toBe(false);
    expect(roomsStore.getState().selected).toEqual(selection);

    // Level 1 -> 0: selection clears, only the Inbox remains.
    fireEvent.click(screen.getByRole("button", { name: "Back to Inbox" }));
    expect(roomsStore.getState().selected).toBeNull();
    await waitFor(() => {
      expect(screen.queryByRole("main")).not.toBeInTheDocument();
    });
    expect(screen.getByLabelText("Loading conversations")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Back/ })).not.toBeInTheDocument();
  });

  it("keeps the Inbox list mounted (same node) across a push and back", async () => {
    await renderWithRooms([
      { roomId: "!a:example.org", displayName: "Alpha" },
      { roomId: "!b:example.org", displayName: "Beta" },
    ]);
    const list = screen.getByRole("list", { name: "Conversations" });

    act(() => {
      roomsStore.getState().selectRoom(selection);
    });
    await waitFor(() => {
      expect(screen.getByRole("main")).toBeInTheDocument();
    });
    // The exact same DOM node survives the push — no unmount, so the Inbox
    // scroll offset is preserved.
    expect(screen.getByRole("list", { name: "Conversations" })).toBe(list);

    fireEvent.click(screen.getByRole("button", { name: "Back to Inbox" }));
    await waitFor(() => {
      expect(screen.queryByRole("main")).not.toBeInTheDocument();
    });
    expect(screen.getByRole("list", { name: "Conversations" })).toBe(list);
  });

  it("deep-links via requestFocus to the Room level with back returning to the Inbox", async () => {
    render(<Phone />);
    act(() => {
      roomsStore.getState().requestFocus({
        accountId: account.accountId,
        roomId: "!a:example.org",
        eventId: "$deep:example.org",
      });
    });
    await waitFor(() => {
      expect(screen.getByRole("main")).toBeInTheDocument();
    });
    expect(roomsStore.getState().selected).toEqual(selection);

    fireEvent.click(screen.getByRole("button", { name: "Back to Inbox" }));
    expect(roomsStore.getState().selected).toBeNull();
    await waitFor(() => {
      expect(screen.queryByRole("main")).not.toBeInTheDocument();
    });
    expect(screen.getByLabelText("Loading conversations")).toBeInTheDocument();
  });

  it("does not bump the composer focusNonce when a chat opens on the phone", async () => {
    await renderWithRooms([{ roomId: "!a:example.org", displayName: "Alpha" }]);
    const container = screen.getByLabelText("Conversations");

    // Row-open via the keyboard path (the one that focuses the composer on
    // desktop): the phone tier must not steal composer focus (UX-DR22).
    fireEvent.keyDown(container, { key: "ArrowDown" });
    fireEvent.keyDown(container, { key: "Enter" });

    expect(roomsStore.getState().selected).toEqual(selection);
    await waitFor(() => {
      expect(screen.getByRole("main")).toBeInTheDocument();
    });
    expect(composerStore.getState().focusNonce).toBe(0);
  });

  it("renders exactly one header bar at the Room level (UX-DR21)", async () => {
    await renderWithRooms([{ roomId: "!a:example.org", displayName: "Alpha" }]);
    act(() => {
      roomsStore.getState().selectRoom(selection);
    });
    await waitFor(() => {
      expect(screen.getByRole("main")).toBeInTheDocument();
    });

    // One PhoneHeader-owned bar inside the active Room level: back "Inbox" +
    // identity → Detail + ⋯ overflow. (Level 0's own Inbox header stays mounted
    // but inert underneath — a different level's bar, not a second Room bar.)
    const roomLevel = stackLevel(1);
    expect(within(roomLevel).getAllByRole("banner")).toHaveLength(1);
    const header = within(roomLevel).getByRole("banner");
    expect(within(header).getByRole("button", { name: "Back to Inbox" })).toBeInTheDocument();
    expect(within(header).getByRole("button", { name: "Open details" })).toBeInTheDocument();
    expect(within(header).getByRole("button", { name: "More" })).toBeInTheDocument();
    // ConversationPane's own header row is suppressed (showHeader={false}): its
    // desktop-only controls must not exist anywhere in the stack.
    expect(screen.queryByRole("button", { name: "Toggle detail panel" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Export this chat" })).not.toBeInTheDocument();
  });

  it("pushes Detail when the header identity block is tapped", async () => {
    await renderWithRooms([{ roomId: "!a:example.org", displayName: "Alpha" }]);
    act(() => {
      roomsStore.getState().selectRoom(selection);
    });
    await waitFor(() => {
      expect(screen.getByRole("main")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole("button", { name: "Open details" }));
    await waitFor(() => {
      expect(screen.getByRole("complementary", { name: "Details" })).toBeInTheDocument();
    });
    // The Detail header's back chevron carries the room's display name.
    expect(screen.getByRole("button", { name: "Back to Alpha" })).toBeInTheDocument();
  });

  it("slides a push in with the level beneath shifted back 25% when motion is allowed", async () => {
    mockViewportWidth(390, { reducedMotion: false });
    render(<Phone />);
    act(() => {
      roomsStore.getState().selectRoom(selection);
    });
    await waitFor(() => {
      expect(screen.getByRole("main")).toBeInTheDocument();
    });

    const room = stackLevel(1);
    expect(room.className).toContain("transition-transform");
    expect(room.className).toContain("duration-[250ms]");
    expect(room.style.transform).toBe("translateX(0)");
    // The covered Inbox shifts back and is dimmed + inert underneath.
    const inbox = stackLevel(0);
    expect(inbox.style.transform).toBe("translateX(-25%)");
    expect(inbox.className).toContain("brightness-95");
  });

  it("renders pushes as instant cuts (duration-0) under prefers-reduced-motion", async () => {
    render(<Phone />);
    act(() => {
      roomsStore.getState().selectRoom(selection);
    });
    await waitFor(() => {
      expect(screen.getByRole("main")).toBeInTheDocument();
    });
    expect(stackLevel(1).className).toContain("duration-0");
    expect(stackLevel(1).style.transform).toBe("translateX(0)");
  });

  it("keeps a popped level mounted until its slide-out transition ends", async () => {
    mockViewportWidth(390, { reducedMotion: false });
    render(<Phone />);
    act(() => {
      roomsStore.getState().selectRoom(selection);
    });
    await waitFor(() => {
      expect(screen.getByRole("main")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole("button", { name: "Back to Inbox" }));
    expect(roomsStore.getState().selected).toBeNull();
    // Presence: the Room level stays mounted at the trailing edge while the
    // pop transition runs…
    const room = stackLevel(1);
    expect(screen.getByRole("main")).toBeInTheDocument();
    expect(room.style.transform).toBe("translateX(100%)");
    // …and unmounts when its own transform transition completes.
    fireEvent.transitionEnd(room, { propertyName: "transform" });
    expect(screen.queryByRole("main")).not.toBeInTheDocument();
  });

  it("moves focus to the new back button on push and restores the pusher on pop", async () => {
    await renderWithRooms([{ roomId: "!a:example.org", displayName: "Alpha" }]);
    const row = screen.getByRole("button", { name: "Conversation with Alpha" });

    // Push 0 -> 1 from the focused row: focus lands on the Room back button.
    act(() => {
      row.focus();
    });
    fireEvent.click(row);
    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Back to Inbox" })).toHaveFocus();
    });

    // Push 1 -> 2 from the identity block: focus lands on the Detail back button.
    const identity = screen.getByRole("button", { name: "Open details" });
    act(() => {
      identity.focus();
    });
    fireEvent.click(identity);
    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Back to Alpha" })).toHaveFocus();
    });

    // Pop 2 -> 1 restores the element that pushed Detail…
    fireEvent.click(screen.getByRole("button", { name: "Back to Alpha" }));
    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Open details" })).toHaveFocus();
    });

    // …and pop 1 -> 0 restores the Inbox row that pushed the Room.
    fireEvent.click(screen.getByRole("button", { name: "Back to Inbox" }));
    await waitFor(() => {
      expect(row).toHaveFocus();
    });
  });

  it("pops one level per Escape press", async () => {
    await renderWithRooms([{ roomId: "!a:example.org", displayName: "Alpha" }]);
    act(() => {
      roomsStore.getState().selectRoom(selection);
    });
    // Open Detail in a separate commit: the DW-109 effect closes Detail on any
    // selection change, so a same-batch select+open would (correctly) land on
    // the Room level.
    act(() => {
      detailStore.getState().openDetail();
    });
    await waitFor(() => {
      expect(screen.getByRole("complementary", { name: "Details" })).toBeInTheDocument();
    });

    fireEvent.keyDown(screen.getByRole("complementary", { name: "Details" }), { key: "Escape" });
    expect(detailStore.getState().open).toBe(false);
    expect(roomsStore.getState().selected).toEqual(selection);

    fireEvent.keyDown(screen.getByRole("button", { name: "Back to Inbox" }), { key: "Escape" });
    expect(roomsStore.getState().selected).toBeNull();
  });

  it("marks covered levels inert while a higher level is on top", async () => {
    await renderWithRooms([{ roomId: "!a:example.org", displayName: "Alpha" }]);
    act(() => {
      roomsStore.getState().selectRoom(selection);
    });
    // Open Detail in a separate commit: the DW-109 effect closes Detail on any
    // selection change, so a same-batch select+open would (correctly) land on
    // the Room level.
    act(() => {
      detailStore.getState().openDetail();
    });
    await waitFor(() => {
      expect(screen.getByRole("complementary", { name: "Details" })).toBeInTheDocument();
    });

    expect(stackLevel(0)).toHaveAttribute("inert");
    expect(stackLevel(1)).toHaveAttribute("inert");
    expect(stackLevel(2)).not.toHaveAttribute("inert");

    fireEvent.click(screen.getByRole("button", { name: "Back to Alpha" }));
    expect(stackLevel(0)).toHaveAttribute("inert");
    expect(stackLevel(1)).not.toHaveAttribute("inert");
  });

  it("commits back when an edge-swipe crosses half the width", async () => {
    mockRectWidth(390);
    render(<Phone />);
    act(() => {
      roomsStore.getState().selectRoom(selection);
    });
    await waitFor(() => {
      expect(screen.getByRole("main")).toBeInTheDocument();
    });

    const zone = screen.getByTestId("edge-swipe-back");
    fireEvent.pointerDown(zone, { pointerId: 1, clientX: 5 });
    fireEvent.pointerMove(zone, { pointerId: 1, clientX: 250 });
    // Mid-drag the active level tracks the finger and the covered level returns
    // proportionally toward 0.
    expect(stackLevel(1).style.transform).toBe("translateX(245px)");
    expect(stackLevel(0).style.transform).not.toBe("translateX(-25%)");
    fireEvent.pointerUp(zone, { pointerId: 1, clientX: 250 });

    expect(roomsStore.getState().selected).toBeNull();
    await waitFor(() => {
      expect(screen.queryByRole("main")).not.toBeInTheDocument();
    });
  });

  it("snaps back without popping when the edge-swipe releases below the threshold", async () => {
    mockRectWidth(390);
    render(<Phone />);
    act(() => {
      roomsStore.getState().selectRoom(selection);
    });
    await waitFor(() => {
      expect(screen.getByRole("main")).toBeInTheDocument();
    });

    const zone = screen.getByTestId("edge-swipe-back");
    fireEvent.pointerDown(zone, { pointerId: 1, clientX: 5 });
    fireEvent.pointerMove(zone, { pointerId: 1, clientX: 30 });
    fireEvent.pointerUp(zone, { pointerId: 1, clientX: 30 });

    // Below half width and below the flick minimum: no pop, the level snaps to 0.
    expect(roomsStore.getState().selected).toEqual(selection);
    expect(screen.getByRole("main")).toBeInTheDocument();
    expect(stackLevel(1).style.transform).toBe("translateX(0)");
  });

  it("commits back on a fast flick even below half the width", async () => {
    mockRectWidth(390);
    render(<Phone />);
    act(() => {
      roomsStore.getState().selectRoom(selection);
    });
    await waitFor(() => {
      expect(screen.getByRole("main")).toBeInTheDocument();
    });

    const zone = screen.getByTestId("edge-swipe-back");
    // ~95px in the few ms between synchronously-fired events: a flick.
    fireEvent.pointerDown(zone, { pointerId: 1, clientX: 5 });
    fireEvent.pointerMove(zone, { pointerId: 1, clientX: 100 });
    fireEvent.pointerUp(zone, { pointerId: 1, clientX: 100 });

    expect(roomsStore.getState().selected).toBeNull();
  });

  it("pops from the Detail level too when the edge-swipe commits", async () => {
    mockRectWidth(390);
    render(<Phone />);
    act(() => {
      roomsStore.getState().selectRoom(selection);
    });
    // Open Detail in a separate commit: the DW-109 effect closes Detail on any
    // selection change, so a same-batch select+open would (correctly) land on
    // the Room level.
    act(() => {
      detailStore.getState().openDetail();
    });
    await waitFor(() => {
      expect(screen.getByRole("complementary", { name: "Details" })).toBeInTheDocument();
    });

    const zone = screen.getByTestId("edge-swipe-back");
    fireEvent.pointerDown(zone, { pointerId: 1, clientX: 5 });
    fireEvent.pointerMove(zone, { pointerId: 1, clientX: 250 });
    fireEvent.pointerUp(zone, { pointerId: 1, clientX: 250 });

    // Exactly one level pops: Detail closes, the Room survives.
    expect(detailStore.getState().open).toBe(false);
    expect(roomsStore.getState().selected).toEqual(selection);
  });

  it("reserves level 0's leading edge (no back gesture) for the drawer", () => {
    render(<Phone />);
    // The edge-swipe-BACK hit zone exists only on the active overlay at level >= 1;
    // level 0's leading edge carries the drawer-OPEN zone instead.
    expect(screen.queryByTestId("edge-swipe-back")).not.toBeInTheDocument();
    expect(screen.getByTestId("edge-swipe-open")).toBeInTheDocument();
  });

  it("shows exactly one Inbox header with the status cluster and no bottom tab bar at level 0", () => {
    render(<Phone />);
    // Exactly one header bar (the Inbox header) at level 0.
    expect(screen.getAllByRole("banner")).toHaveLength(1);
    const header = screen.getByRole("banner");
    expect(within(header).getByRole("button", { name: "Open navigation" })).toBeInTheDocument();
    expect(within(header).getByRole("button", { name: "Search" })).toBeInTheDocument();
    expect(within(header).getByRole("button", { name: "New chat" })).toBeInTheDocument();
    // No bottom tab bar anywhere.
    expect(screen.queryByRole("tablist")).not.toBeInTheDocument();
    // The chat list renders below the header (its loading state with no account).
    expect(screen.getByLabelText("Loading conversations")).toBeInTheDocument();
  });

  // Above the stack it sat under the status bar, untappable (kalypso,
  // 2026-10-18); the Inbox header is what clears the safe area.
  it("puts the verify banner under the Inbox header, inside the safe area", () => {
    accountsStore.getState().hydrateAll([
      {
        accountId: "a",
        userId: "@a:example.org",
        homeserverUrl: "https://matrix.example.org/",
        hueIndex: 0,
        provider: "password",
      },
    ]);
    encryptionStatusStore.getState().setStatus("a", "unverified");
    try {
      render(<Phone />);
      const header = screen.getByRole("banner");
      const banner = screen.getByText(VERIFY_BANNER_TEXT);
      expect(
        header.compareDocumentPosition(banner) & Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
      expect(header).not.toContainElement(banner);
    } finally {
      encryptionStatusStore.getState().reset();
    }
  });

  it("opens the leading drawer from the Inbox header avatar and renders the reused sidebar", async () => {
    render(<Phone />);
    fireEvent.click(screen.getByRole("button", { name: "Open navigation" }));
    // The reused SidebarPane nav mounts inside the drawer.
    const nav = await screen.findByRole("navigation", { name: "Views" });
    expect(within(nav).getByRole("button", { name: /^Chats/ })).toBeInTheDocument();
    expect(leadingDrawerStore.getState().isOpen).toBe(true);
  });

  it("keeps the drawer-open swipe zone below the header so it never shadows the avatar button", () => {
    render(<Phone />);
    const zone = screen.getByTestId("edge-swipe-open");
    // The zone must start below the header — safe-top + 52px since Story 13.5,
    // never `inset-y-0` — so a tap on the avatar drawer button's leading edge
    // activates the button, not a below-threshold swipe.
    expect(zone.className).toContain("top-[calc(var(--safe-top)+var(--phone-header))]");
    expect(zone.className).not.toContain("inset-y-0");
  });

  it("opens the drawer via a level-0 leading-edge swipe past the threshold", () => {
    mockRectWidth(390);
    render(<Phone />);
    const zone = screen.getByTestId("edge-swipe-open");
    fireEvent.pointerDown(zone, { pointerId: 1, clientX: 5 });
    fireEvent.pointerUp(zone, { pointerId: 1, clientX: 250 });
    expect(leadingDrawerStore.getState().isOpen).toBe(true);
  });

  it("does not open the drawer when the level-0 edge swipe releases below the threshold", () => {
    mockRectWidth(390);
    render(<Phone />);
    const zone = screen.getByTestId("edge-swipe-open");
    fireEvent.pointerDown(zone, { pointerId: 1, clientX: 5 });
    fireEvent.pointerUp(zone, { pointerId: 1, clientX: 30 });
    expect(leadingDrawerStore.getState().isOpen).toBe(false);
  });

  it("keeps the level >= 1 edge-swipe popping (13.2 non-regression) with no drawer-open zone", async () => {
    mockRectWidth(390);
    render(<Phone />);
    act(() => {
      roomsStore.getState().selectRoom(selection);
    });
    await waitFor(() => {
      expect(screen.getByRole("main")).toBeInTheDocument();
    });
    // At level 1 the leading edge is the back-swipe, not the drawer-open zone.
    expect(screen.queryByTestId("edge-swipe-open")).not.toBeInTheDocument();
    const zone = screen.getByTestId("edge-swipe-back");
    fireEvent.pointerDown(zone, { pointerId: 1, clientX: 5 });
    fireEvent.pointerMove(zone, { pointerId: 1, clientX: 250 });
    fireEvent.pointerUp(zone, { pointerId: 1, clientX: 250 });
    expect(roomsStore.getState().selected).toBeNull();
    expect(leadingDrawerStore.getState().isOpen).toBe(false);
  });

  it("closes the drawer and returns focus to the avatar button when a row/view is selected", async () => {
    render(<Phone />);
    const avatar = screen.getByRole("button", { name: "Open navigation" });
    act(() => {
      avatar.focus();
    });
    fireEvent.click(avatar);
    const nav = await screen.findByRole("navigation", { name: "Views" });

    // Selecting a primary view applies it and closes the drawer.
    fireEvent.click(within(nav).getByRole("button", { name: /^Approvals/ }));
    expect(primaryViewStore.getState().view).toBe("approval");
    await waitFor(() => {
      expect(leadingDrawerStore.getState().isOpen).toBe(false);
    });
    // Focus returns to the avatar drawer button (UX-DR28).
    await waitFor(() => {
      expect(avatar).toHaveFocus();
    });
  });

  it("closes the drawer on Escape and restores focus to the avatar button", async () => {
    render(<Phone />);
    const avatar = screen.getByRole("button", { name: "Open navigation" });
    act(() => {
      avatar.focus();
    });
    fireEvent.click(avatar);
    const dialog = await screen.findByRole("dialog");

    fireEvent.keyDown(dialog, { key: "Escape" });
    await waitFor(() => {
      expect(leadingDrawerStore.getState().isOpen).toBe(false);
    });
    await waitFor(() => {
      expect(avatar).toHaveFocus();
    });
  });

  it("renders the drawer content with the reduced-motion cut class", async () => {
    render(<Phone />);
    fireEvent.click(screen.getByRole("button", { name: "Open navigation" }));
    const content = await screen.findByTestId("leading-drawer-content");
    expect(content.className).toContain("motion-reduce:animate-none");
  });

  it("mounts the merged Search surface (closed) alongside the drawer at level 0", () => {
    render(<Phone />);
    // Always mounted, store-driven, and closed by default (no surface content).
    expect(searchSurfaceStore.getState().isOpen).toBe(false);
    expect(screen.queryByTestId("phone-search-surface")).not.toBeInTheDocument();
  });

  it("opens Search via a level-0 pull-down past the reveal threshold (list at top)", () => {
    mockRectWidth(390);
    render(<Phone />);
    // No account → loading state, no ScrollArea viewport, so the list counts as
    // at-top and the pull arms.
    const zone = screen.getByTestId("pull-down-search");
    fireEvent.pointerDown(zone, { pointerId: 1, clientY: 5 });
    fireEvent.pointerUp(zone, { pointerId: 1, clientY: 120 });
    expect(searchSurfaceStore.getState().isOpen).toBe(true);
  });

  it("does not open Search when the level-0 pull releases below the threshold", () => {
    mockRectWidth(390);
    render(<Phone />);
    const zone = screen.getByTestId("pull-down-search");
    fireEvent.pointerDown(zone, { pointerId: 1, clientY: 5 });
    fireEvent.pointerUp(zone, { pointerId: 1, clientY: 30 });
    expect(searchSurfaceStore.getState().isOpen).toBe(false);
  });

  it("does not open Search when the Inbox list is scrolled away from the top", async () => {
    await renderWithRooms([
      { roomId: "!a:example.org", displayName: "Alpha" },
      { roomId: "!b:example.org", displayName: "Beta" },
    ]);
    // Scroll the list's viewport away from the top so the pull is left to native
    // scrolling (armed === false).
    const viewport = document.querySelector<HTMLElement>('[data-slot="scroll-area-viewport"]');
    if (viewport !== null) {
      Object.defineProperty(viewport, "scrollTop", { configurable: true, value: 200 });
    }
    const zone = screen.getByTestId("pull-down-search");
    fireEvent.pointerDown(zone, { pointerId: 1, clientY: 5 });
    fireEvent.pointerUp(zone, { pointerId: 1, clientY: 300 });
    expect(searchSurfaceStore.getState().isOpen).toBe(false);
  });

  it("does not strand the pull after a scrolled-away press whose release never reaches the zone", async () => {
    await renderWithRooms([{ roomId: "!a:example.org", displayName: "Alpha" }]);
    const viewport = document.querySelector<HTMLElement>('[data-slot="scroll-area-viewport"]');
    // Scrolled away: a press arms nothing and takes no pointer capture, so its
    // release can land off the thin band (no pointerup on the zone here).
    if (viewport !== null) {
      Object.defineProperty(viewport, "scrollTop", { configurable: true, value: 200 });
    }
    const zone = screen.getByTestId("pull-down-search");
    fireEvent.pointerDown(zone, { pointerId: 1, clientY: 5 });
    // Back at the top: a fresh pull past the reveal threshold must still open
    // Search — the earlier orphaned press must not have stranded the tracker.
    if (viewport !== null) {
      Object.defineProperty(viewport, "scrollTop", { configurable: true, value: 0 });
    }
    fireEvent.pointerDown(zone, { pointerId: 2, clientY: 5 });
    fireEvent.pointerUp(zone, { pointerId: 2, clientY: 100 });
    expect(searchSurfaceStore.getState().isOpen).toBe(true);
  });

  it("keeps the 13.2 back-swipe and 13.3 drawer gestures unregressed with the surface mounted", async () => {
    mockRectWidth(390);
    render(<Phone />);
    // Drawer-open swipe still works at level 0.
    const openZone = screen.getByTestId("edge-swipe-open");
    fireEvent.pointerDown(openZone, { pointerId: 1, clientX: 5 });
    fireEvent.pointerUp(openZone, { pointerId: 1, clientX: 250 });
    expect(leadingDrawerStore.getState().isOpen).toBe(true);
    leadingDrawerStore.getState().close();

    // Back-swipe still pops at level >= 1.
    act(() => {
      roomsStore.getState().selectRoom(selection);
    });
    await waitFor(() => {
      expect(screen.getByRole("main")).toBeInTheDocument();
    });
    const backZone = screen.getByTestId("edge-swipe-back");
    fireEvent.pointerDown(backZone, { pointerId: 2, clientX: 5 });
    fireEvent.pointerMove(backZone, { pointerId: 2, clientX: 250 });
    fireEvent.pointerUp(backZone, { pointerId: 2, clientX: 250 });
    expect(roomsStore.getState().selected).toBeNull();
  });

  it("closes Detail when the selection changes so it lands on the Room level (DW-109)", async () => {
    await renderWithRooms([
      { roomId: "!a:example.org", displayName: "Alpha" },
      { roomId: "!b:example.org", displayName: "Beta" },
    ]);
    act(() => {
      roomsStore.getState().selectRoom(selection);
    });
    // Open Detail in a separate commit: the DW-109 effect closes Detail on any
    // selection change, so a same-batch select+open would (correctly) land on
    // the Room level.
    act(() => {
      detailStore.getState().openDetail();
    });
    await waitFor(() => {
      expect(screen.getByRole("complementary", { name: "Details" })).toBeInTheDocument();
    });

    // A different room is selected while Detail is open: the stack must land on
    // the Room level, never on Detail.
    act(() => {
      roomsStore.getState().selectRoom({ accountId: account.accountId, roomId: "!b:example.org" });
    });
    await waitFor(() => {
      expect(detailStore.getState().open).toBe(false);
    });
    expect(screen.queryByRole("complementary")).not.toBeInTheDocument();
    expect(screen.getByRole("main")).toBeInTheDocument();
  });
});

describe("PhoneShell pull-to-refresh (Story 13.6)", () => {
  it("switches the pull affordance from Release-to-search to the refresh spinner across the threshold", () => {
    mockRectWidth(390);
    render(<Phone />);
    const zone = screen.getByTestId("pull-down-search");

    fireEvent.pointerDown(zone, { pointerId: 1, clientY: 5 });
    // Below the reveal band: no indicator at all.
    fireEvent.pointerMove(zone, { pointerId: 1, clientY: 40 });
    expect(screen.queryByTestId("pull-indicator")).not.toBeInTheDocument();
    // In the Search band: the reveal affordance.
    fireEvent.pointerMove(zone, { pointerId: 1, clientY: 100 });
    expect(screen.getByTestId("pull-release-search")).toHaveTextContent("Release to search");
    expect(screen.queryByTestId("pull-refresh-spinner")).not.toBeInTheDocument();
    // Past the refresh threshold: the spinner affordance takes over.
    fireEvent.pointerMove(zone, { pointerId: 1, clientY: 160 });
    expect(screen.getByTestId("pull-refresh-spinner")).toBeInTheDocument();
    expect(screen.queryByTestId("pull-release-search")).not.toBeInTheDocument();
    fireEvent.pointerCancel(zone, { pointerId: 1 });
  });

  it("kicks the sync loop (not Search) when released past the refresh threshold", () => {
    mockRectWidth(390);
    render(<Phone />);
    const zone = screen.getByTestId("pull-down-search");

    fireEvent.pointerDown(zone, { pointerId: 1, clientY: 5 });
    fireEvent.pointerMove(zone, { pointerId: 1, clientY: 160 });
    fireEvent.pointerUp(zone, { pointerId: 1, clientY: 160 });

    expect(syncNow).toHaveBeenCalledTimes(1);
    expect(searchSurfaceStore.getState().isOpen).toBe(false);
    // The spinner persists past the release, until the next status tick.
    expect(screen.getByTestId("pull-refresh-spinner")).toBeInTheDocument();
  });

  it("still opens Search when released inside the [reveal, refresh) band (13.4 preserved)", () => {
    mockRectWidth(390);
    render(<Phone />);
    const zone = screen.getByTestId("pull-down-search");

    fireEvent.pointerDown(zone, { pointerId: 1, clientY: 5 });
    fireEvent.pointerUp(zone, { pointerId: 1, clientY: 105 });
    expect(searchSurfaceStore.getState().isOpen).toBe(true);
    expect(syncNow).not.toHaveBeenCalled();
  });

  it("clears the refresh spinner on the next connection-status tick", async () => {
    mockRectWidth(390);
    accountsStore.getState().addAccount(account);
    render(<Phone />);
    const zone = screen.getByTestId("pull-down-search");

    fireEvent.pointerDown(zone, { pointerId: 1, clientY: 5 });
    fireEvent.pointerMove(zone, { pointerId: 1, clientY: 160 });
    fireEvent.pointerUp(zone, { pointerId: 1, clientY: 160 });
    expect(screen.getByTestId("pull-refresh-spinner")).toBeInTheDocument();

    act(() => {
      accountStatusStore.getState().setStatus(account.accountId, "online");
    });
    await waitFor(() => {
      expect(screen.queryByTestId("pull-refresh-spinner")).not.toBeInTheDocument();
    });
  });

  it("resolves the spinner into the persistent offline pill when every account is offline", () => {
    mockRectWidth(390);
    accountsStore.getState().addAccount(account);
    act(() => {
      accountStatusStore.getState().setStatus(account.accountId, "offline");
    });
    render(<Phone />);
    const zone = screen.getByTestId("pull-down-search");

    fireEvent.pointerDown(zone, { pointerId: 1, clientY: 5 });
    fireEvent.pointerMove(zone, { pointerId: 1, clientY: 160 });
    fireEvent.pointerUp(zone, { pointerId: 1, clientY: 160 });

    // The offline pill, not a spinner — and never an error toast (no toast
    // surface is even wired into this path).
    const pill = screen.getByTestId("pull-offline-pill");
    expect(pill).toHaveTextContent(
      "Offline — showing your local archive. Messages queue until you're back.",
    );
    expect(screen.queryByTestId("pull-refresh-spinner")).not.toBeInTheDocument();
    // The kick is still attempted (best-effort resume — harmless offline).
    expect(syncNow).toHaveBeenCalledTimes(1);
  });

  it("swallows a sync_now IpcError: the spinner clears with no toast", async () => {
    mockRectWidth(390);
    syncNow.mockRejectedValue({ code: "internal", message: "boom", retriable: false });
    render(<Phone />);
    const zone = screen.getByTestId("pull-down-search");

    fireEvent.pointerDown(zone, { pointerId: 1, clientY: 5 });
    fireEvent.pointerMove(zone, { pointerId: 1, clientY: 160 });
    fireEvent.pointerUp(zone, { pointerId: 1, clientY: 160 });

    await waitFor(() => {
      expect(screen.queryByTestId("pull-refresh-spinner")).not.toBeInTheDocument();
    });
    // No error surface: the shell renders no alert/toast for a failed kick.
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("does not refresh from a pull that starts scrolled away from the top", async () => {
    await renderWithRooms([
      { roomId: "!a:example.org", displayName: "Alpha" },
      { roomId: "!b:example.org", displayName: "Beta" },
    ]);
    const viewport = document.querySelector<HTMLElement>('[data-slot="scroll-area-viewport"]');
    if (viewport !== null) {
      Object.defineProperty(viewport, "scrollTop", { configurable: true, value: 200 });
    }
    const zone = screen.getByTestId("pull-down-search");
    fireEvent.pointerDown(zone, { pointerId: 1, clientY: 5 });
    fireEvent.pointerMove(zone, { pointerId: 1, clientY: 200 });
    fireEvent.pointerUp(zone, { pointerId: 1, clientY: 200 });
    expect(syncNow).not.toHaveBeenCalled();
    expect(searchSurfaceStore.getState().isOpen).toBe(false);
  });
});

describe("PhoneShell stale-resume pill (Story 14.4)", () => {
  it("renders the quiet Connecting… pill under the Inbox header while connecting", () => {
    staleResumePill.connecting = true;
    render(<Phone />);

    const pill = screen.getByTestId("stale-resume-pill");
    expect(pill).toHaveTextContent("Connecting…");
    expect(pill).toHaveAttribute("role", "status");
  });

  it("is absent when not connecting", () => {
    render(<Phone />);
    expect(screen.queryByTestId("stale-resume-pill")).not.toBeInTheDocument();
  });

  it("is absent at level ≥ 1 (the pill is an Inbox-header surface)", async () => {
    staleResumePill.connecting = true;
    render(<Phone />);
    act(() => {
      roomsStore.getState().selectRoom(selection);
    });
    await waitFor(() => {
      expect(screen.getByRole("main")).toBeInTheDocument();
    });
    expect(screen.queryByTestId("stale-resume-pill")).not.toBeInTheDocument();
  });

  it("hides only while an actual refresh spinner is in flight, then returns", async () => {
    mockRectWidth(390);
    staleResumePill.connecting = true;
    accountsStore.getState().addAccount(account);
    render(<Phone />);
    expect(screen.getByTestId("stale-resume-pill")).toBeInTheDocument();

    // A released pull past the refresh threshold puts a real spinner in flight —
    // the two indicators would say the same thing, so the pill yields.
    const zone = screen.getByTestId("pull-down-search");
    fireEvent.pointerDown(zone, { pointerId: 1, clientY: 5 });
    fireEvent.pointerMove(zone, { pointerId: 1, clientY: 160 });
    fireEvent.pointerUp(zone, { pointerId: 1, clientY: 160 });
    expect(screen.getByTestId("pull-refresh-spinner")).toBeInTheDocument();
    expect(screen.queryByTestId("stale-resume-pill")).not.toBeInTheDocument();

    // The refresh resolves on the next status tick: the pill may return (the
    // connecting state itself is the pill hook's concern).
    act(() => {
      accountStatusStore.getState().setStatus(account.accountId, "online");
    });
    await waitFor(() => {
      expect(screen.queryByTestId("pull-refresh-spinner")).not.toBeInTheDocument();
    });
    expect(screen.getByTestId("stale-resume-pill")).toBeInTheDocument();
  });

  it("yields to the pull affordance during an active reveal drag, then returns", () => {
    mockRectWidth(390);
    staleResumePill.connecting = true;
    render(<Phone />);

    // Drag into the Search reveal band [reveal, refresh) without releasing: the
    // reveal affordance and the pill share this exact absolute slot, so during an
    // active gesture the pull affordance owns it and the pill yields — no overlap
    // (Review R2). The user is interacting, not passively watching for reconnect.
    const zone = screen.getByTestId("pull-down-search");
    fireEvent.pointerDown(zone, { pointerId: 1, clientY: 5 });
    fireEvent.pointerMove(zone, { pointerId: 1, clientY: 100 });
    expect(screen.getByTestId("pull-release-search")).toBeInTheDocument();
    expect(screen.queryByTestId("stale-resume-pill")).not.toBeInTheDocument();

    // Gesture ends without a refresh: the passive reconnect indicator returns.
    fireEvent.pointerCancel(zone, { pointerId: 1 });
    expect(screen.getByTestId("stale-resume-pill")).toBeInTheDocument();
  });

  it("stays hidden while genuinely offline (Connecting… would be dishonest)", () => {
    staleResumePill.connecting = true;
    accountsStore.getState().addAccount(account);
    render(<Phone />);
    // Pill is up while connectivity is unknown/online…
    expect(screen.getByTestId("stale-resume-pill")).toBeInTheDocument();
    // …but the moment every account is offline, "Connecting…" is untrue — the
    // offline surface owns that state, so the pill yields (Review R2).
    act(() => {
      accountStatusStore.getState().setStatus(account.accountId, "offline");
    });
    expect(screen.queryByTestId("stale-resume-pill")).not.toBeInTheDocument();
  });
});

describe("PhoneShell persistent offline pill (Story 14.6)", () => {
  /** All seven capabilities present = the desktop tier (the pill never renders). */
  const DESKTOP_CAPABILITIES = {
    trayIcon: true,
    globalHotkey: true,
    launchAtLogin: true,
    inAppUpdater: true,
    nativeMenuBar: true,
    bridgeSidecar: true,
    revealInFileManager: true,
    // Story 66.3: the phone's reveal; false on every desktop fixture.
    shareOut: false,
    recording: false,
    notes: false,
    overlayTitleBar: false,
    companionInside: false,
    transcription: false,
    graphView: false,
  };

  /** Hydrate the capabilities mirror as the reduced (iOS/phone) tier. */
  function arrangeReducedTier() {
    capabilitiesStore.getState().applySnapshot(DEFAULT_CAPABILITIES);
  }

  /** One signed-in account whose connection status is `offline`. */
  function arrangeOfflineAccount() {
    accountsStore.getState().addAccount(account);
    act(() => {
      accountStatusStore.getState().setStatus(account.accountId, "offline");
    });
  }

  it("shows the persistent pill while every account is offline, with no toast", () => {
    arrangeReducedTier();
    arrangeOfflineAccount();
    render(<Phone />);

    const pill = screen.getByTestId("offline-pill");
    expect(pill).toHaveTextContent(
      "Offline — showing your local archive. Messages queue until you're back.",
    );
    expect(pill).toHaveAttribute("role", "status");
    // Pill only — never a toast/alert; the Inbox keeps rendering underneath.
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(screen.getByLabelText("Loading conversations")).toBeInTheDocument();
  });

  it("clears the pill on reconnect (status back to online)", () => {
    arrangeReducedTier();
    arrangeOfflineAccount();
    render(<Phone />);
    expect(screen.getByTestId("offline-pill")).toBeInTheDocument();

    act(() => {
      accountStatusStore.getState().setStatus(account.accountId, "online");
    });
    expect(screen.queryByTestId("offline-pill")).not.toBeInTheDocument();
  });

  it("owns the header slot over the Connecting… pill while offline (single-pill precedence)", () => {
    staleResumePill.connecting = true;
    arrangeReducedTier();
    arrangeOfflineAccount();
    render(<Phone />);

    // Offline within the post-resume window: the offline pill — never a
    // dishonest "Connecting…" — and never both at once.
    expect(screen.getByTestId("offline-pill")).toBeInTheDocument();
    expect(screen.queryByTestId("stale-resume-pill")).not.toBeInTheDocument();
  });

  it("yields to an active pull gesture, then returns on release", () => {
    mockRectWidth(390);
    arrangeReducedTier();
    arrangeOfflineAccount();
    render(<Phone />);
    expect(screen.getByTestId("offline-pill")).toBeInTheDocument();

    // An armed drag (even below the reveal band) owns the shared slot.
    const zone = screen.getByTestId("pull-down-search");
    fireEvent.pointerDown(zone, { pointerId: 1, clientY: 5 });
    fireEvent.pointerMove(zone, { pointerId: 1, clientY: 40 });
    expect(screen.queryByTestId("offline-pill")).not.toBeInTheDocument();

    // Gesture ends without a refresh: the persistent surface returns.
    fireEvent.pointerCancel(zone, { pointerId: 1 });
    expect(screen.getByTestId("offline-pill")).toBeInTheDocument();
  });

  it("yields to the refresh-scoped pull-offline pill while a refresh is in flight", () => {
    mockRectWidth(390);
    arrangeReducedTier();
    arrangeOfflineAccount();
    render(<Phone />);

    // A released pull past the refresh threshold puts a refresh in flight: the
    // pull-offline pill owns the slot — exactly one connectivity indicator.
    const zone = screen.getByTestId("pull-down-search");
    fireEvent.pointerDown(zone, { pointerId: 1, clientY: 5 });
    fireEvent.pointerMove(zone, { pointerId: 1, clientY: 160 });
    fireEvent.pointerUp(zone, { pointerId: 1, clientY: 160 });
    expect(screen.getByTestId("pull-offline-pill")).toBeInTheDocument();
    expect(screen.queryByTestId("offline-pill")).not.toBeInTheDocument();
  });

  it("never renders on the desktop tier, even when every account is offline", () => {
    capabilitiesStore.getState().applySnapshot(DESKTOP_CAPABILITIES);
    arrangeOfflineAccount();
    render(<Phone />);
    expect(screen.queryByTestId("offline-pill")).not.toBeInTheDocument();
  });

  it("never renders pre-hydration (the safe default must not advertise the phone pill)", () => {
    // beforeEach leaves the mirror un-hydrated: all-false DEFAULT_CAPABILITIES
    // with hydrated=false is the desktop-safe default, not the reduced tier.
    arrangeOfflineAccount();
    render(<Phone />);
    expect(screen.queryByTestId("offline-pill")).not.toBeInTheDocument();
  });
});

describe("PhoneShell organisation account line (Epic 82, UX-DR116 (4))", () => {
  const BLOCKED =
    "This sign-in belongs to someone else: tgorka/user.toml records a different account. Settings from the repository were not loaded.";

  afterEach(() => {
    accountStore.setState({ vm: NO_ACCOUNT, setupLink: null });
  });

  it("speaks on a narrow desktop window, where this shell replaces the sidebar", () => {
    // beforeEach leaves the desktop-safe default: this is not the phone tier.
    accountStore.getState().setVm(accountVm({ state: "blocked", sentence: BLOCKED }));
    render(<Phone />);

    expect(screen.getByText(BLOCKED).closest("[role=status]")).not.toBeNull();
  });

  it("sits beside the phone's offline pill rather than replacing it", () => {
    capabilitiesStore.getState().applySnapshot(DEFAULT_CAPABILITIES);
    accountsStore.getState().addAccount(account);
    act(() => {
      accountStatusStore.getState().setStatus(account.accountId, "offline");
    });
    accountStore.getState().setVm(
      accountVm({
        state: "needsSignIn",
        sentence: "Sign in again to keep your settings in sync.",
      }),
    );
    render(<Phone />);

    expect(screen.getByTestId("offline-pill")).toBeInTheDocument();
    expect(
      screen.getByText("Sign in again to keep your settings in sync.").closest("[role=status]"),
    ).not.toBeNull();
  });

  it("yields the header slot to a pull gesture, then returns", () => {
    mockRectWidth(390);
    accountStore.getState().setVm(accountVm({ state: "blocked", sentence: BLOCKED }));
    render(<Phone />);
    expect(screen.getByText(BLOCKED)).toBeInTheDocument();

    const zone = screen.getByTestId("pull-down-search");
    fireEvent.pointerDown(zone, { pointerId: 1, clientY: 5 });
    fireEvent.pointerMove(zone, { pointerId: 1, clientY: 40 });
    expect(screen.queryByText(BLOCKED)).not.toBeInTheDocument();

    fireEvent.pointerCancel(zone, { pointerId: 1 });
    expect(screen.getByText(BLOCKED)).toBeInTheDocument();
  });

  it("is silent while the account is up to date", () => {
    accountStore.getState().setVm(accountVm());
    render(<Phone />);
    expect(screen.queryByText("Up to date.")).not.toBeInTheDocument();
  });
});

describe("PhoneShell keyboard inset (Story 13.5)", () => {
  /**
   * A minimal `visualViewport` stand-in (jsdom has none): a real `EventTarget`
   * carrying the mutable `height`/`offsetTop` the keyboard-inset hook reads.
   */
  class MockVisualViewport extends EventTarget {
    height: number;
    offsetTop = 0;

    constructor(height: number) {
      super();
      this.height = height;
    }
  }

  function installVisualViewport(viewport: MockVisualViewport | undefined) {
    Object.defineProperty(window, "visualViewport", {
      value: viewport as unknown as VisualViewport | undefined,
      configurable: true,
      writable: true,
    });
  }

  afterEach(() => {
    installVisualViewport(undefined);
    document.documentElement.style.removeProperty("--kb-inset");
  });

  it("drives --kb-inset from visualViewport on the phone tier", () => {
    Object.defineProperty(window, "innerHeight", {
      value: 700,
      configurable: true,
      writable: true,
    });
    const viewport = new MockVisualViewport(700);
    installVisualViewport(viewport);
    render(<Phone />);

    // Keyboard closed: the visual viewport fills the layout viewport.
    expect(document.documentElement.style.getPropertyValue("--kb-inset")).toBe("0px");

    // Keyboard opens: the composer inset rises to the covered height…
    act(() => {
      viewport.height = 420;
      viewport.dispatchEvent(new Event("resize"));
    });
    expect(document.documentElement.style.getPropertyValue("--kb-inset")).toBe("280px");

    // …and dismissal returns it to 0px with no stranded offset.
    act(() => {
      viewport.height = 700;
      viewport.dispatchEvent(new Event("resize"));
    });
    expect(document.documentElement.style.getPropertyValue("--kb-inset")).toBe("0px");
  });

  it("does not subscribe to visualViewport off the phone tier", () => {
    // ≥768px: the shell's tier gate must leave the keyboard engine off even if
    // the component itself is mounted.
    mockViewportWidth(1024);
    const viewport = new MockVisualViewport(700);
    installVisualViewport(viewport);
    const addSpy = vi.spyOn(viewport, "addEventListener");
    render(<Phone />);

    expect(addSpy).not.toHaveBeenCalled();
    // A keyboard-sized viewport change moves nothing: the var stays at its idle
    // value ("" fresh, or the "0px" a previous unmount's cleanup restored).
    act(() => {
      viewport.height = 420;
      viewport.dispatchEvent(new Event("resize"));
    });
    expect(["", "0px"]).toContain(document.documentElement.style.getPropertyValue("--kb-inset"));
  });
});

describe("PhoneShell view surfaces (Story 66.1, AD-197)", () => {
  /** The tier a phone hydrates to once its folder links (Epic 66) and that folder has a
   *  sessions zone (98.2): only what the OS refuses is off. */
  const PHONE_WITH_FOLDER = { ...DEFAULT_CAPABILITIES, notes: true };

  const draft: ApprovalDraftVm = {
    accountId: account.accountId,
    accountUserId: account.userId,
    hueIndex: 0,
    roomId: "!r1:example.org",
    displayName: "Room One",
    network: null,
    body: "half a message",
    updatedTs: Date.now() - 5 * 60_000,
  };
  /** Open the drawer and tap the row with this label; resolves once the drawer has gone. */
  async function tapDrawerRow(label: RegExp) {
    fireEvent.click(screen.getByRole("button", { name: "Open navigation" }));
    const nav = await screen.findByRole("navigation", { name: "Views" });
    fireEvent.click(within(nav).getByRole("button", { name: label }));
    await waitFor(() => expect(leadingDrawerStore.getState().isOpen).toBe(false));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  }

  it("opens Approvals from the drawer as a level 1 with the phone idioms reachable", async () => {
    mockRectWidth(390);
    capabilitiesStore.getState().applySnapshot(PHONE_WITH_FOLDER);
    const second: ApprovalDraftVm = {
      ...draft,
      roomId: "!r2:example.org",
      displayName: "Room Two",
    };
    listPendingDrafts.mockResolvedValue([draft, second]);
    accountsStore.getState().addAccount(account);
    render(<Phone />);
    expect(document.querySelector('[data-level="1"]')).toBeNull();

    await tapDrawerRow(/^Approvals/);
    expect(primaryViewStore.getState().view).toBe("approval");
    const level = stackLevel(1);
    expect(within(level).getByRole("button", { name: "Back to Inbox" })).toBeInTheDocument();
    const pane = within(level).getByRole("region", { name: "Approvals" });
    // The trailing swipe discards — the surface appears past the commit point.
    const row = await within(pane).findByRole("button", { name: /Draft in Room Two/ });
    fireEvent.pointerDown(row, { pointerId: 1, clientX: 300, clientY: 30 });
    fireEvent.pointerMove(row, { pointerId: 1, clientX: 100, clientY: 30 });
    expect(within(pane).getByTestId("approval-swipe-discard")).toHaveTextContent("Discard");
    fireEvent.pointerUp(row, { pointerId: 1, clientX: 100, clientY: 30 });
    expect(clearDraft).toHaveBeenCalledWith(account.accountId, "!r2:example.org");
    // The ≥44pt per-row Approve, through the single gate.
    const approve = within(pane).getByRole("button", { name: "Approve draft for Room One" });
    expect(approve).toHaveClass("min-h-11");
    // The chat holds what the row says, which Send looks at first.
    vi.mocked((await import("@/lib/ipc/client")).loadDraft).mockResolvedValueOnce("half a message");
    fireEvent.click(approve);
    await waitFor(() =>
      expect(approveDraft).toHaveBeenCalledWith(
        account.accountId,
        "!r1:example.org",
        "half a message",
      ),
    );

    // Back pops to the Inbox view, and the level unmounts (reduced motion).
    fireEvent.click(within(level).getByRole("button", { name: "Back to Inbox" }));
    expect(primaryViewStore.getState().view).toBe("inbox");
    await waitFor(() => expect(document.querySelector('[data-level="1"]')).toBeNull());
  });

  it("opens Bridges from the drawer with discovery and no runner", async () => {
    capabilitiesStore.getState().applySnapshot(PHONE_WITH_FOLDER);
    const network: BridgeNetworkVm = {
      networkId: "whatsapp",
      name: "WhatsApp",
      glyph: "WA",
      tier: "low",
      tierLabel: "Low-risk",
      badgeStyle: "secondary",
      requiresAck: false,
      ackCopy: null,
    };
    bridgeCatalog.mockResolvedValue([network]);
    bridgeDiscover.mockResolvedValue({
      homeserver: "beeper.com",
      networks: [{ networkId: "whatsapp", bot: "whatsappbot", status: "notLoggedIn" }],
    });
    // A Beeper account is the one that could run its own bridge on a Mac.
    accountsStore.getState().addAccount({ ...account, provider: "beeper" });
    render(<Phone />);

    await tapDrawerRow(/^Bridges/);
    expect(primaryViewStore.getState().view).toBe("bridges");
    const level = stackLevel(1);
    expect(within(level).getByRole("button", { name: "Back to Inbox" })).toBeInTheDocument();
    const pane = within(level).getByRole("region", { name: "Bridges" });
    expect(await within(pane).findByText("WhatsApp")).toBeInTheDocument();
    // Discovery, provisioning and health survive; the sidecar runner does not.
    expect(within(pane).queryByRole("region", { name: "Run your own bridge" })).toBeNull();
    expect(bbctlAvailability).not.toHaveBeenCalled();
  });

  it("routes the palette's open-approval / open-bridges and ⌘3 / ⌘4 to the same levels", async () => {
    capabilitiesStore.getState().applySnapshot(PHONE_WITH_FOLDER);
    render(<Phone />);
    await act(async () => {
      await dispatchPaletteAction("open-bridges", null);
    });
    expect(within(stackLevel(1)).getByRole("region", { name: "Bridges" })).toBeInTheDocument();
    await act(async () => {
      await dispatchPaletteAction("open-approval", null);
    });
    expect(within(stackLevel(1)).getByRole("region", { name: "Approvals" })).toBeInTheDocument();
    // The chords set the same store; the level follows without a phone branch.
    act(() => {
      primaryViewStore.getState().setView("bridges");
    });
    expect(within(stackLevel(1)).getByRole("region", { name: "Bridges" })).toBeInTheDocument();
  });

  it("pops a Settings category with the stack's own back before it leaves Settings", async () => {
    // Story 102.8 (R471): the category is a sub-level of the Settings level,
    // so the header's back, Escape and the edge swipe each return it to the
    // category list — focus on the row it came from — and only the list's
    // back returns to the Inbox. The list draws no second back of its own.
    mockRectWidth(390);
    capabilitiesStore.getState().applySnapshot(PHONE_WITH_FOLDER);
    render(<Phone />);
    act(() => {
      primaryViewStore.getState().setView("settings");
    });
    const level = stackLevel(1);
    const row = () =>
      within(within(level).getByRole("navigation", { name: SETTINGS_CATEGORIES_LABEL })).getByRole(
        "button",
        { name: "Privacy & diagnostics" },
      );
    const drillIn = () => {
      fireEvent.click(row());
      const back = within(level).getByRole("button", { name: SETTINGS_PHONE_BACK_TO_LIST });
      expect(back).toHaveFocus();
      expect(within(level).getByRole("heading", { name: "Privacy & diagnostics" })).toBeVisible();
      expect(within(level).queryByRole("button", { name: SETTINGS_BACK_LABEL })).toBeNull();
      expect(within(level).queryByRole("button", { name: "Back to Inbox" })).toBeNull();
      return back;
    };
    const onTheList = () => {
      expect(primaryViewStore.getState().view).toBe("settings");
      expect(row()).toHaveFocus();
      expect(within(level).getByRole("button", { name: "Back to Inbox" })).toBeInTheDocument();
    };

    // The header's back.
    fireEvent.click(drillIn());
    onTheList();

    // Escape.
    fireEvent.keyDown(drillIn(), { key: "Escape" });
    onTheList();

    // The edge swipe.
    drillIn();
    const zone = screen.getByTestId("edge-swipe-back");
    fireEvent.pointerDown(zone, { pointerId: 1, clientX: 5 });
    fireEvent.pointerMove(zone, { pointerId: 1, clientX: 250 });
    fireEvent.pointerUp(zone, { pointerId: 1, clientX: 250 });
    onTheList();

    // Settings left from inside a category, by another view, opens on the list again.
    drillIn();
    act(() => {
      primaryViewStore.getState().setView("bridges");
    });
    act(() => {
      primaryViewStore.getState().setView("settings");
    });
    expect(
      within(stackLevel(1)).getByRole("navigation", { name: SETTINGS_CATEGORIES_LABEL }),
    ).toBeInTheDocument();
    expect(within(level).getByRole("button", { name: "Back to Inbox" })).toBeInTheDocument();

    // From the list, the same back leaves Settings.
    fireEvent.click(within(level).getByRole("button", { name: "Back to Inbox" }));
    expect(primaryViewStore.getState().view).toBe("inbox");
    await waitFor(() => expect(document.querySelector('[data-level="1"]')).toBeNull());
  });

  it("every drawer row on the phone lands on a level (the registry against the surfaces)", async () => {
    // Generic on purpose: whatever rows `SidebarPane` draws for this tier are
    // tapped one by one, and each must leave the stack either on level 0
    // (the chat windows) or on a level 1 with a way back. A surface added
    // to `phone-surfaces.ts` without its branch in the shell fails here as a
    // level with no back control; a row the shell cannot route is filtered
    // out of the drawer by the same table, so the count is asserted too.
    capabilitiesStore.getState().applySnapshot(PHONE_WITH_FOLDER);
    render(<Phone />);
    fireEvent.click(screen.getByRole("button", { name: "Open navigation" }));
    const nav = await screen.findByRole("navigation", { name: "Views" });
    const list = nav.querySelector<HTMLElement>("#sidebar-views");
    if (list === null) {
      throw new Error("the views list is not mounted");
    }
    const labels = within(list)
      .getAllByRole("button")
      .map((button) => button.textContent ?? "");
    const routable = sidebarViews(PHONE_WITH_FOLDER).filter((entry) =>
      phoneRoutesView(entry.view, PHONE_WITH_FOLDER),
    );
    expect(labels).toEqual(routable.map((entry) => entry.label));
    expect(labels).toEqual(expect.arrayContaining(["Approvals", "Bridges", "Settings"]));

    // Leave the drawer by Escape, as a finger would, so the first tap below
    // opens a fresh one.
    fireEvent.keyDown(screen.getByRole("dialog"), { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());

    for (const entry of routable) {
      // The drawer closes on a CHANGE of view (Story 13.3); a tap on the row
      // already current is a no-op there, so start each tap from elsewhere.
      if (primaryViewStore.getState().view === entry.view) {
        act(() => {
          primaryViewStore.getState().setView(entry.view === "inbox" ? "archive" : "inbox");
        });
      }
      await tapDrawerRow(new RegExp(`^${entry.label}`));
      expect(primaryViewStore.getState().view).toBe(entry.view);
      if (entry.view === "home" || isChatWindowView(entry.view)) {
        expect(document.querySelector('[data-level="1"]'), entry.label).toBeNull();
        continue;
      }
      const level = stackLevel(1);
      // Keeperbook's own bar leaves it, and says so in its own words, also while it loads.
      const name = entry.view === "keeperbook" ? "Back to keeper" : "Back to Inbox";
      expect(within(level).getByRole("button", { name }), entry.label).toBeVisible();
      fireEvent.click(within(level).getByRole("button", { name }));
      await waitFor(() => expect(document.querySelector('[data-level="1"]')).toBeNull());
    }
  });
});

describe("PhoneShell Home (makidrive home, E01-REQ-04)", () => {
  const PHONE = { ...DEFAULT_CAPABILITIES };
  const hideChats = () =>
    homeStore.getState().applyHome(homeVm({ hiddenViews: ["inbox", "archive"] }));

  it("draws Home as a window with the drawer and the search, over an Inbox that stays the root", () => {
    capabilitiesStore.getState().applySnapshot(PHONE);
    homeStore.getState().applyHome(homeVm());
    render(<Phone />);
    act(() => primaryViewStore.getState().setView("home"));
    expect(screen.getByRole("region", { name: "Home" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Open navigation" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Search" })).toBeInTheDocument();
    act(() => primaryViewStore.getState().setView("settings"));
    fireEvent.click(screen.getByRole("button", { name: "Back to Inbox" }));
    expect(primaryViewStore.getState().view).toBe("inbox");
  });

  it("is the root where Chats is hidden: every surface goes back to Home, and names it", async () => {
    capabilitiesStore.getState().applySnapshot({ ...PHONE, notes: true });
    hideChats();
    render(<Phone />);
    expect(primaryViewStore.getState().view).toBe("home");
    expect(screen.queryByLabelText("Loading conversations")).toBeNull();
    for (const view of ["settings", "approval", "bridges", "sync", "files", "notes"] as const) {
      act(() => primaryViewStore.getState().setView(view));
      // Level 0, beneath the surface, is Home too.
      expect(within(stackLevel(0)).getByLabelText("Home"), view).toBeInTheDocument();
      expect(screen.queryByLabelText("Loading conversations"), view).toBeNull();
      expect(screen.queryByRole("button", { name: "Back to Inbox" }), view).toBeNull();
      fireEvent.click(screen.getByRole("button", { name: "Back to Home" }));
      expect(primaryViewStore.getState().view, view).toBe("home");
    }
  });

  it("as the root keeps the Inbox's offline pill, verify banner and focus on the way back", async () => {
    capabilitiesStore.getState().applySnapshot(PHONE);
    accountsStore.getState().hydrateAll([account]);
    encryptionStatusStore.getState().setStatus(account.accountId, "unverified");
    accountStatusStore.getState().setStatus(account.accountId, "offline");
    hideChats();
    try {
      render(<Phone />);
      expect(screen.getByRole("region", { name: "Home" })).toBeInTheDocument();
      expect(screen.getByTestId("offline-pill")).toBeInTheDocument();
      expect(screen.getByText(VERIFY_BANNER_TEXT)).toBeInTheDocument();

      const navigation = screen.getByRole("button", { name: "Open navigation" });
      act(() => navigation.focus());
      act(() => primaryViewStore.getState().setView("settings"));
      await waitFor(() =>
        expect(screen.getByRole("button", { name: "Back to Home" })).toHaveFocus(),
      );
      fireEvent.click(screen.getByRole("button", { name: "Back to Home" }));
      await waitFor(() => expect(navigation).toHaveFocus());
    } finally {
      act(() => {
        encryptionStatusStore.getState().reset();
        accountStatusStore.getState().reset();
      });
    }
  });

  it("opens no room where Chats is hidden, now or over the next surface", async () => {
    capabilitiesStore.getState().applySnapshot(PHONE);
    hideChats();
    render(<Phone />);
    // As a notification does it.
    act(() => {
      primaryViewStore.getState().setView("inbox");
      roomsStore.getState().selectRoom(selection);
    });
    expect(screen.getByRole("region", { name: "Home" })).toBeInTheDocument();
    await waitFor(() => expect(roomsStore.getState().selected).toBeNull());
    act(() => primaryViewStore.getState().setView("settings"));
    expect(screen.queryByRole("main")).toBeNull();
  });
});

// ── The Android tablet (Epic 98, story 98.3 #5, UX-DR146) ─────────────────────
describe("PhoneShell with Keeperbook (K3-REQ-01, KB/AD-8)", () => {
  afterEach(() => keeperbookStore.getState().closePage());

  it("gives an open page the whole level: no bar of the shell, no swipe zone at the pen's edge", () => {
    capabilitiesStore.getState().applySnapshot({ ...DEFAULT_CAPABILITIES, notes: true });
    render(<Phone />);
    act(() => primaryViewStore.getState().setView("keeperbook"));
    expect(within(stackLevel(1)).getByTestId("edge-swipe-back")).toBeInTheDocument();
    // Keeperbook draws its own bar: the shell adds none above it.
    expect(screen.queryByRole("button", { name: "Back to Inbox" })).toBeNull();

    act(() =>
      keeperbookStore
        .getState()
        .openPage({ server: "https://hq.example", domain: "alpha", entryId: "e1", title: "One" }),
    );
    expect(within(stackLevel(1)).queryByTestId("edge-swipe-back")).toBeNull();

    // Back leaves the page first, then the shelf.
    fireEvent.keyDown(stackLevel(1), { key: "Escape" });
    expect(keeperbookStore.getState().page).toBeNull();
    expect(primaryViewStore.getState().view).toBe("keeperbook");
    fireEvent.keyDown(stackLevel(1), { key: "Escape" });
    expect(primaryViewStore.getState().view).toBe("inbox");
  });
});

describe("PhoneShell on an Android tablet", () => {
  // Android's answer: every `cfg!(desktop)` flag false, the folder flags on;
  // whether the device is a tablet is Rust's fact (`PlatformVm.tablet`).
  const ANDROID = { ...DEFAULT_CAPABILITIES, notes: true };
  const onDevice = (tablet: boolean) => {
    capabilitiesStore.getState().applySnapshot(ANDROID);
    platformStore.getState().applySnapshot({ urlForm: "localhost", tablet, disclosure: null });
  };

  afterEach(() => {
    platformStore.getState().applySnapshot({ urlForm: "scheme", tablet: false, disclosure: null });
  });

  it("on its side, gives Home the whole width where Chats is hidden", () => {
    mockViewportWidth(1280, { height: 800 });
    onDevice(true);
    homeStore.getState().applyHome(homeVm({ hiddenViews: ["inbox", "archive"] }));
    render(<Phone />);
    expect(screen.getByRole("region", { name: "Home" })).toBeInTheDocument();
    expect(screen.queryByText(TABLET_NO_ROOM_SENTENCE)).toBeNull();
  });

  it("gives the river map the whole screen on its side, and keeps its bar upright", () => {
    const viewport = mockViewportWidth(1280, { height: 800 });
    const screenIs = (width: number, height: number) => {
      vi.spyOn(window.screen, "width", "get").mockReturnValue(width);
      vi.spyOn(window.screen, "height", "get").mockReturnValue(height);
    };
    screenIs(1280, 800);
    onDevice(true);
    render(<Phone />);
    act(() => primaryViewStore.getState().setView(RIVER_VIEW));
    const back = () => within(stackLevel(1)).queryByRole("button", { name: "Back to Inbox" });
    expect(back()).toBeNull();
    // The way back by the edge stays.
    expect(within(stackLevel(1)).getByTestId("edge-swipe-back")).toBeInTheDocument();
    // A keyboard on the screen takes from the window and brings no bar back.
    act(() => viewport.resize(1280, 450));
    expect(back()).toBeNull();
    act(() => viewport.resize(800, 1280));
    expect(back()).not.toBeNull();
    // A screen too low for the wide map keeps the bar too: the flags stand along the top there.
    screenIs(1024, 600);
    act(() => viewport.resize(1024, 600));
    expect(back()).not.toBeNull();
    vi.restoreAllMocks();
  });

  it("lays a page over the map, which is drawn no more but stays as it was, and leads back to it", () => {
    mockViewportWidth(800, { height: 1280 });
    onDevice(true);
    render(<Phone />);
    act(() => primaryViewStore.getState().setView(RIVER_VIEW));
    const back = within(stackLevel(1)).getByRole("button", { name: "Back to Inbox" });
    const map = back.closest("[data-level]")?.querySelector("header + div");
    // The map puts its new page at the end of this bar.
    expect(back.closest("header")).toContainElement(mapBarStore.getState().slot);
    act(() => back.focus());
    const page = { server: "https://hq.example", domain: "alpha", entryId: "e1", title: "One" };
    act(() => keeperbookStore.getState().openOverMap(page));
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
    // At its place at once: no slide, and no swipe zone at the pen's edge.
    expect(stackLevel(2).style.transform).toBe("translateX(0)");
    expect(stackLevel(2)).toHaveClass("duration-0");
    expect(within(stackLevel(2)).queryByTestId("edge-swipe-back")).toBeNull();
    expect(stackLevel(1)).toHaveAttribute("inert");
    expect(stackLevel(1).style.transform).toBe("translateX(0)");
    expect(stackLevel(1).querySelector("header + div")).toBe(map);
    expect(stackLevel(1).querySelector(".invisible")).not.toBeNull();
    // Keys are heard there from the first moment, before the page has the focus itself.
    expect(stackLevel(2)).toContainElement(document.activeElement as HTMLElement);

    // What is open in the page goes first, then the page.
    const within1 = vi.fn(() => true);
    act(() => keeperbookStore.getState().setWithin(within1));
    fireEvent.keyDown(stackLevel(2), { key: "Escape" });
    expect(within1).toHaveBeenCalledTimes(1);
    expect(keeperbookStore.getState().page).toEqual(page);
    act(() => keeperbookStore.getState().setWithin(null));
    fireEvent.keyDown(stackLevel(2), { key: "Escape" });
    expect(document.querySelector('[data-level="2"]')).toBeNull();
    expect(stackLevel(1).querySelector(".invisible")).toBeNull();
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
    expect(back).toHaveFocus();
  });

  it("leads back to the nearest row when the page's own is gone from the map meanwhile", () => {
    mockViewportWidth(1280, { height: 800 });
    onDevice(true);
    render(<Phone />);
    act(() => primaryViewStore.getState().setView(RIVER_VIEW));
    const map = document.createElement("div");
    map.className = "journey-view";
    const rows = ["a", "b", "c"].map((name) => {
      const row = document.createElement("button");
      row.textContent = name;
      map.append(row);
      return row;
    });
    // Where the river stands: the strip for the swipe back, which comes first, goes while a page lies over the map.
    stackLevel(1).lastElementChild?.append(map);
    act(() => rows[1]?.focus());
    act(() =>
      keeperbookStore
        .getState()
        .openOverMap({ server: "s", domain: "alpha", entryId: "e1", title: "One" }),
    );
    rows[1]?.remove();
    act(() => keeperbookStore.getState().closePage());
    expect(rows[2]).toHaveFocus();
  });

  it("does not keep a page over the map for whoever left the map another way", () => {
    mockViewportWidth(1280, { height: 800 });
    onDevice(true);
    render(<Phone />);
    act(() => primaryViewStore.getState().setView(RIVER_VIEW));
    act(() =>
      keeperbookStore
        .getState()
        .openOverMap({ server: "s", domain: "alpha", entryId: "e1", title: "One" }),
    );
    // As the second icon on the home screen does.
    act(() => primaryViewStore.getState().setView("keeperbook"));
    expect(keeperbookStore.getState().page).toBeNull();
    expect(within(stackLevel(1)).getByTestId("edge-swipe-back")).toBeInTheDocument();

    // A room opened by a key leaves the view as it is.
    act(() => primaryViewStore.getState().setView(RIVER_VIEW));
    act(() =>
      keeperbookStore
        .getState()
        .openOverMap({ server: "s", domain: "alpha", entryId: "e1", title: "One" }),
    );
    act(() => roomsStore.getState().selectRoom({ accountId: "a", roomId: "!r" } as never));
    expect(keeperbookStore.getState().page).toBeNull();
    act(() => roomsStore.getState().selectRoom(null));
  });

  it("on its side, keeps the rooms list live beside the open room and offers the dock", async () => {
    mockViewportWidth(1280, { height: 800 });
    onDevice(true);
    await renderWithRooms([{ roomId: "!r1:example.org", displayName: "Room One" }]);
    expect(screen.getByText(TABLET_NO_ROOM_SENTENCE)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: PROXY_DOCK_LABEL })).toBeInTheDocument();

    act(() => {
      roomsStore.getState().selectRoom(selection);
    });
    await waitFor(() => expect(screen.getByRole("main")).toBeInTheDocument());
    // Side by side: the Inbox is neither covered nor inert, so its rows stay
    // reachable while the room is open.
    expect(stackLevel(0)).not.toHaveAttribute("inert");
    expect(stackLevel(0).style.transform).toBe("translateX(0)");
    expect(stackLevel(1)).not.toHaveAttribute("inert");
    expect(screen.getByText("Room One")).toBeInTheDocument();
  });

  it("keeps the Assistant sheet open and the rooms list beside the room when the keyboard opens", async () => {
    const viewport = mockViewportWidth(1280, { height: 800 });
    onDevice(true);
    await renderWithRooms([{ roomId: "!r1:example.org", displayName: "Room One" }]);
    act(() => {
      roomsStore.getState().selectRoom(selection);
    });
    await waitFor(() => expect(screen.getByRole("main")).toBeInTheDocument());
    fireEvent.click(screen.getByRole("button", { name: PROXY_DOCK_LABEL }));
    expect(await screen.findByTestId("proxy-dock-sheet")).toBeInTheDocument();

    // A landscape keyboard takes well over 200 dp of the layout viewport
    // (`interactive-widget=resizes-content`).
    act(() => viewport.resize(1280, 450));
    expect(screen.getByTestId("proxy-dock-sheet")).toBeInTheDocument();
    expect(stackLevel(0)).not.toHaveAttribute("inert");
    expect(stackLevel(0).style.transform).toBe("translateX(0)");
  });

  it("upright, is the phone's one-level stack, with the dock still offered", async () => {
    mockViewportWidth(800, { height: 1280 });
    onDevice(true);
    await renderWithRooms([{ roomId: "!r1:example.org", displayName: "Room One" }]);
    expect(screen.getByRole("button", { name: PROXY_DOCK_LABEL })).toBeInTheDocument();
    expect(screen.queryByText(TABLET_NO_ROOM_SENTENCE)).not.toBeInTheDocument();

    act(() => {
      roomsStore.getState().selectRoom(selection);
    });
    await waitFor(() => expect(screen.getByRole("main")).toBeInTheDocument());
    expect(stackLevel(0)).toHaveAttribute("inert");
  });

  it("offers no dock on a phone, upright, on its side, or with a tablet-sized viewport", async () => {
    onDevice(false);
    for (const [width, height] of [
      [390, 844],
      [844, 390],
      [1280, 800],
    ]) {
      mockViewportWidth(width, { height });
      const view = await renderWithRooms([{ roomId: "!r1:example.org", displayName: "Room One" }]);
      expect(screen.queryByRole("button", { name: PROXY_DOCK_LABEL })).toBeNull();
      expect(screen.queryByText(TABLET_NO_ROOM_SENTENCE)).toBeNull();
      view.unmount();
    }
  });
});

it("closes the navigation drawer when entering the database Agents window", async () => {
  render(<Phone />);
  fireEvent.click(screen.getByRole("button", { name: "Open navigation" }));
  const navigation = await screen.findByRole("dialog", { name: "Navigation" });
  fireEvent.click(within(navigation).getByRole("button", { name: "Agents" }));
  await waitFor(() => expect(leadingDrawerStore.getState().isOpen).toBe(false));
  expect(await screen.findByRole("region", { name: "Agent sessions" })).toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "New chat" })).not.toBeInTheDocument();
});
