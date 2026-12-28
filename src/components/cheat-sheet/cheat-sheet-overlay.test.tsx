import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DesktopVm, MenuSectionVm } from "@/lib/ipc/client";

// Mock the typed IPC client so the overlay never touches Tauri. `cheatSheetSections`
// is the only backend call the overlay makes; the rest of the client is kept real via
// `importOriginal` so the AppShell gating test below can mount the full shell.
const cheatSheetSections = vi.fn();
vi.mock("@/lib/ipc/client", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/ipc/client")>();
  return {
    ...actual,
    cheatSheetSections: () => cheatSheetSections(),
  };
});

import { CheatSheetOverlay } from "@/components/cheat-sheet/cheat-sheet-overlay";
import { AppShell } from "@/components/layout/app-shell";
import { riverFailureStore, riverGroundStore } from "@/lib/room/river-state";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { cheatSheetStore } from "@/lib/stores/cheat-sheet";
import { homeStore } from "@/lib/stores/home";
import { platformStore } from "@/lib/stores/platform";
import { RIVER_VIEW } from "@/lib/stores/primary-view";
import { homeVm } from "@/test/home-vm";

/** All seven capabilities present = the desktop tier (cheat sheet mounts). */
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
  sync: false,
  notes: false,
  overlayTitleBar: false,
  companionInside: false,
  transcription: false,
  graphView: false,
};

const SECTIONS: MenuSectionVm[] = [
  {
    category: "Navigation",
    items: [
      {
        id: "open-inbox",
        title: "Open Inbox",
        shortcut: "⌘1",
        toggleGroup: null,
        requiresOpenChat: false,
      },
      {
        id: "open-archive",
        title: "Open Archive",
        shortcut: "⌘2",
        toggleGroup: null,
        requiresOpenChat: false,
      },
    ],
  },
  {
    category: "Chat",
    items: [
      {
        id: "archive-chat",
        title: "Archive / Unarchive Chat",
        shortcut: "E",
        toggleGroup: "archive",
        requiresOpenChat: true,
      },
      {
        id: "mark-read",
        title: "Mark as Read / Unread",
        shortcut: "U",
        toggleGroup: "read",
        requiresOpenChat: true,
      },
    ],
  },
];

beforeEach(() => {
  cheatSheetSections.mockResolvedValue(SECTIONS);
  cheatSheetStore.setState({ isOpen: false });
});

afterEach(() => {
  cheatSheetStore.setState({ isOpen: false });
  platformStore.setState({ desktop: null });
  riverFailureStore.getState().setFailed(false);
  capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: false });
  vi.clearAllMocks();
});

async function openOverlay() {
  render(<CheatSheetOverlay />);
  act(() => {
    cheatSheetStore.setState({ isOpen: true });
  });
  await waitFor(() => expect(cheatSheetSections).toHaveBeenCalled());
}

describe("CheatSheetOverlay", () => {
  it("does not fetch or render rows while closed", () => {
    render(<CheatSheetOverlay />);
    expect(cheatSheetSections).not.toHaveBeenCalled();
    expect(screen.queryByText("Open Inbox")).not.toBeInTheDocument();
  });

  it("renders sections grouped by category with shortcut chips on open", async () => {
    await openOverlay();
    await screen.findByText("Open Inbox");
    expect(screen.getByText("Navigation")).toBeInTheDocument();
    expect(screen.getByText("Chat")).toBeInTheDocument();
    expect(screen.getByText("Open Inbox")).toBeInTheDocument();
    expect(screen.getByText("⌘1")).toBeInTheDocument();
  });

  it("leaves out the shortcuts of a hidden view, and a group left empty (E01-REQ-04)", async () => {
    homeStore.getState().applyHome(homeVm({ hiddenViews: ["inbox"] }));
    await openOverlay();
    expect(await screen.findByText("Open Archive")).toBeInTheDocument();
    expect(screen.queryByText("Open Inbox")).toBeNull();
    expect(screen.queryByText("Chat")).toBeNull();
  });

  it("names the side menu's chord beside the registry's, as this system writes it", async () => {
    await openOverlay();
    const row = (await screen.findByText("Show / Hide Side Menu")).closest("[cmdk-item]");
    expect(row).toHaveTextContent("⌘⇧B");
    expect(row?.closest("[cmdk-group]")).toHaveTextContent("Open Inbox");
    act(() => cheatSheetStore.setState({ isOpen: false }));
    platformStore.setState({ desktop: { chord: "linux" } as DesktopVm });
    cheatSheetSections.mockResolvedValue([]);
    act(() => cheatSheetStore.setState({ isOpen: true }));
    expect(await screen.findByText("Alt+Shift+B")).toBeInTheDocument();
  });

  it("shows each toggle pair as ONE collapsed row", async () => {
    await openOverlay();
    // Combined single row for the archive pair, and no separate unarchive row.
    expect(await screen.findByText("Archive / Unarchive Chat")).toBeInTheDocument();
    expect(screen.getByText("Mark as Read / Unread")).toBeInTheDocument();
    expect(screen.queryByText("Unarchive Chat")).not.toBeInTheDocument();
    expect(screen.getByText("E")).toBeInTheDocument();
  });

  it("filters rows by substring search over title/category/shortcut", async () => {
    await openOverlay();
    await screen.findByText("Open Inbox");
    const input = screen.getByPlaceholderText("Search shortcuts…");
    act(() => {
      fireEvent.change(input, { target: { value: "arch" } });
    });
    await waitFor(() => {
      // "arch" matches Open Archive (title) and Archive / Unarchive Chat (title).
      expect(screen.queryByText("Open Inbox")).not.toBeInTheDocument();
    });
    expect(screen.getByText("Open Archive")).toBeInTheDocument();
    expect(screen.getByText("Archive / Unarchive Chat")).toBeInTheDocument();
  });

  it("withholds Alt+1..5 chips on Linux while Ground is mounted and River is active, keeping other chords (AR/AD-9)", async () => {
    platformStore.setState({ desktop: { chord: "linux" } as DesktopVm });
    riverGroundStore.getState().setMounted(true);
    cheatSheetSections.mockResolvedValue([
      {
        category: "Navigation",
        items: [
          {
            id: "open-inbox",
            title: "Open Inbox",
            shortcut: "Alt+1",
            toggleGroup: null,
            requiresOpenChat: false,
          },
          {
            id: "open-bridges",
            title: "Open Bridges",
            shortcut: "Alt+4",
            toggleGroup: null,
            requiresOpenChat: false,
          },
          {
            id: "open-notes",
            title: "Open Notes",
            shortcut: "Alt+6",
            toggleGroup: null,
            requiresOpenChat: false,
          },
          {
            id: "new-chat",
            title: "New Chat",
            shortcut: "Alt+N",
            toggleGroup: null,
            requiresOpenChat: false,
          },
        ],
      },
    ]);
    await openOverlay();
    await screen.findByText("Open Inbox");
    expect(screen.queryByText("Alt+1")).not.toBeInTheDocument();
    expect(screen.queryByText("Alt+4")).not.toBeInTheDocument();
    expect(screen.getByText("Alt+6")).toBeInTheDocument();
    expect(screen.getByText("Alt+N")).toBeInTheDocument();

    // Unmounting Ground (Settings/Keeperbook/Companion) restores Alt+1 and Alt+4.
    act(() => riverGroundStore.getState().setMounted(false));
    expect(screen.getByText("Alt+1")).toBeInTheDocument();
    expect(screen.getByText("Alt+4")).toBeInTheDocument();

    // Mounting Ground again hides them; hiding River restores them again.
    act(() => riverGroundStore.getState().setMounted(true));
    expect(screen.queryByText("Alt+1")).not.toBeInTheDocument();
    act(() => homeStore.getState().applyHome(homeVm({ hiddenViews: [RIVER_VIEW] })));
    expect(screen.getByText("Alt+1")).toBeInTheDocument();
    expect(screen.getByText("Alt+4")).toBeInTheDocument();
  });
});

// The cheat-sheet overlay is mounted by AppShell on the desktop tier (Story 13.7),
// with or without a native menu bar (Linux has none). These tests assert the
// mount/unmount at that gate: an unmounted overlay simply cannot render, even
// when the store is opened.
describe("CheatSheetOverlay capability gating in AppShell", () => {
  it("desktop: mounts the overlay so opening the store renders it", async () => {
    capabilitiesStore.getState().applySnapshot(DESKTOP_CAPABILITIES);
    render(<AppShell />);
    act(() => {
      cheatSheetStore.setState({ isOpen: true });
    });
    // The mounted overlay resolves its sections and renders its search box.
    expect(await screen.findByPlaceholderText("Search shortcuts…")).toBeInTheDocument();
  });

  it("Linux: no menu bar, and the cheat sheet still mounts", async () => {
    capabilitiesStore.getState().applySnapshot({ ...DESKTOP_CAPABILITIES, nativeMenuBar: false });
    render(<AppShell />);
    act(() => {
      cheatSheetStore.setState({ isOpen: true });
    });
    expect(await screen.findByPlaceholderText("Search shortcuts…")).toBeInTheDocument();
  });

  it("iOS: the overlay is unmounted, so opening the store renders nothing", () => {
    capabilitiesStore.getState().applySnapshot(DEFAULT_CAPABILITIES);
    render(<AppShell />);
    act(() => {
      cheatSheetStore.setState({ isOpen: true });
    });
    // Unmounted by the gate: no fetch, no search box, even with the store open.
    expect(cheatSheetSections).not.toHaveBeenCalled();
    expect(screen.queryByPlaceholderText("Search shortcuts…")).not.toBeInTheDocument();
  });
});
