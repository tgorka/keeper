import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// Stub the IPC client and the shared recording-control module so dispatch is
// assertable without a live backend (the palette component test covers the
// UI-side dispatch path; this covers the handler wiring itself).
const recordingRevealFolder = vi.fn();
const startRecordingWithCurrentSelections = vi.fn();
const stopRecording = vi.fn();

vi.mock("@/lib/ipc/client", () => ({
  archiveRoom: vi.fn(),
  chatNotifyModeSet: vi.fn(),
  favoriteRoom: vi.fn(),
  incognitoGet: vi.fn(),
  incognitoGetGlobal: vi.fn(),
  incognitoSetChat: vi.fn(),
  incognitoSetGlobal: vi.fn(),
  markRoomRead: vi.fn(),
  markRoomUnread: vi.fn(),
  pinRoom: vi.fn(),
  recordingRevealFolder: () => recordingRevealFolder(),
  syncNow: vi.fn(),
  unarchiveRoom: vi.fn(),
  unfavoriteRoom: vi.fn(),
  unpinRoom: vi.fn(),
}));

vi.mock("@/lib/recording-control", () => ({
  startRecordingWithCurrentSelections: () => startRecordingWithCurrentSelections(),
  stopRecording: () => stopRecording(),
}));

import { dispatchPaletteAction, paletteActionHandlers } from "@/components/command-palette/actions";
import { markRoomRead } from "@/lib/ipc/client";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { homeStore } from "@/lib/stores/home";
import {
  holdViewDoor,
  type PrimaryView,
  primaryViewStore,
  RIVER_VIEW,
} from "@/lib/stores/primary-view";
import { searchStore } from "@/lib/stores/search";
import { searchSurfaceStore } from "@/lib/stores/search-surface";
import { timelineStore } from "@/lib/stores/timeline";
import { homeVm } from "@/test/home-vm";

beforeEach(() => {
  recordingRevealFolder.mockReset().mockResolvedValue(undefined);
  startRecordingWithCurrentSelections.mockReset().mockResolvedValue(undefined);
  stopRecording.mockReset().mockResolvedValue(undefined);
  primaryViewStore.setState({ view: "inbox" });
});

afterEach(() => {
  primaryViewStore.setState({ view: "inbox" });
  vi.clearAllMocks();
});

describe("Mark read from the palette and the menu (D-53)", () => {
  const context = { accountId: "acct", roomId: "!r:h" };

  afterEach(() => timelineStore.getState().clear());

  it("names the view the open chat is drawn in, never another view of the room", async () => {
    timelineStore.getState().opened(7);
    await dispatchPaletteAction("mark-read", context);
    expect(vi.mocked(markRoomRead)).toHaveBeenCalledExactlyOnceWith("acct", "!r:h", 7);
  });

  it("names none while the chat is not drawn, as a chat row does", async () => {
    await dispatchPaletteAction("mark-read", context);
    expect(vi.mocked(markRoomRead)).toHaveBeenCalledExactlyOnceWith("acct", "!r:h", null);
  });
});

describe("recording palette handlers (Story 20.4)", () => {
  it("registers a handler for each recording action id in the Rust registry", () => {
    for (const id of ["recording-start", "recording-stop", "recording-open-folder"]) {
      expect(paletteActionHandlers[id], `handler for ${id}`).toBeTypeOf("function");
    }
  });

  it("recording-start switches to the Recording view and starts with current selections", async () => {
    await dispatchPaletteAction("recording-start", null);
    expect(primaryViewStore.getState().view).toBe("recording");
    expect(startRecordingWithCurrentSelections).toHaveBeenCalledTimes(1);
  });

  it("recording-stop routes through the shared stopRecording", async () => {
    await dispatchPaletteAction("recording-stop", null);
    expect(stopRecording).toHaveBeenCalledTimes(1);
    expect(primaryViewStore.getState().view).toBe("inbox");
  });

  it("recording-open-folder reveals the effective destination folder", async () => {
    await dispatchPaletteAction("recording-open-folder", null);
    expect(recordingRevealFolder).toHaveBeenCalledTimes(1);
  });

  it("recording-open-folder swallows a reveal failure (never crashes the palette)", async () => {
    recordingRevealFolder.mockRejectedValue(new Error("no finder"));
    await expect(dispatchPaletteAction("recording-open-folder", null)).resolves.toBeUndefined();
  });
});

describe("the Recordings archive entry (Story 45.20, FR-198)", () => {
  it("opens the archive, and not the capture surface", () => {
    // Two ids, two views, and the second assertion is the one that matters: the
    // reported gap was that the menu could open capture and not the archive, so
    // a handler that quietly resolved to "recording" would look wired and fix
    // nothing.
    expect(paletteActionHandlers["open-recordings"], "handler").toBeTypeOf("function");

    void dispatchPaletteAction("open-recordings", null);
    expect(primaryViewStore.getState().view).toBe("recordings");

    void dispatchPaletteAction("open-recording", null);
    expect(primaryViewStore.getState().view).toBe("recording");

    void dispatchPaletteAction("open-recordings", null);
    expect(primaryViewStore.getState().view).toBe("recordings");
  });

  it("registers a handler for every navigation id the Rust registry ships", () => {
    // The registry is in Rust and this map is in TypeScript; nothing but this
    // list joins them, and an id with no handler is a menu item that logs a
    // warning and does nothing. Every Navigation id, spelled out.
    for (const id of [
      "open-river",
      "open-home",
      "open-inbox",
      "open-archive",
      "open-agents",
      "open-approval",
      "open-bridges",
      "open-recording",
      "open-recordings",
      "open-sync",
      "open-files",
      "open-notes",
      "open-keeperbook",
      "open-graph",
      "open-settings",
    ]) {
      expect(paletteActionHandlers[id], `handler for ${id}`).toBeTypeOf("function");
    }
  });

  it("dispatches every room, River, and Settings navigation command through holdViewDoor (E01-REQ-10)", async () => {
    homeStore.getState().applyHome(homeVm());
    const doorTargets: PrimaryView[] = [];
    const release = holdViewDoor((go, view) => {
      doorTargets.push(view);
      go();
    });
    try {
      const cases: readonly [string, PrimaryView][] = [
        ["open-river", RIVER_VIEW],
        ["open-home", "home"],
        ["open-agents", "agents"],
        ["open-sync", "sync"],
        ["open-files", "files"],
        ["open-notes", "notes"],
        ["open-keeperbook", "keeperbook"],
        ["open-graph", "graph"],
        ["open-settings", "settings"],
      ];
      for (const [id, expected] of cases) {
        await dispatchPaletteAction(id, null);
        expect(primaryViewStore.getState().view, id).toBe(expected);
      }
      expect(doorTargets).toEqual(cases.map(([, view]) => view));
    } finally {
      release();
      homeStore.getState().reset();
    }
  });
});

describe("the Transcribe a File… verb", () => {
  /**
   * The registry entry and its handler are joined only by the id string, and
   * the gate is the id's membership in `TRANSCRIPTION_ACTION_IDS` — the list
   * `query` and `registry_sections` drop when the shell's transcription probe
   * says no. keeper-core's tests prove that list is honoured on all three
   * surfaces; this proves the id they gate is the one dispatched here.
   */
  it("is registered in the Rust registry, gated on transcription, and dispatched here", () => {
    const palette = readFileSync(
      resolve(import.meta.dirname, "../../../src-tauri/crates/keeper-core/src/palette.rs"),
      "utf8",
    );
    expect(palette).toContain(
      'pub const TRANSCRIPTION_TRANSCRIBE_FILE_ID: &str = "transcription-transcribe-file";',
    );
    expect(palette).toMatch(
      /const TRANSCRIPTION_ACTION_IDS: &\[&str\] = &\[TRANSCRIPTION_TRANSCRIBE_FILE_ID\];/,
    );
    expect(
      paletteActionHandlers["transcription-transcribe-file"],
      "handler for transcription-transcribe-file",
    ).toBeTypeOf("function");
  });
});

describe("open-search on the phone tier (Story 66.1, DW-111)", () => {
  /** A viewport-only phone: matchMedia says narrow, the capabilities say nothing. */
  function mockViewport(phone: boolean) {
    window.matchMedia = vi.fn().mockImplementation((query: string) => ({
      matches: phone && /max-width/.test(query),
      media: query,
      onchange: null,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      addListener: vi.fn(),
      removeListener: vi.fn(),
      dispatchEvent: vi.fn(),
    }));
  }

  const originalMatchMedia = window.matchMedia;
  beforeEach(() => {
    searchStore.setState({ isOpen: false });
    searchSurfaceStore.setState({ isOpen: false, scope: "chats", chatLock: null });
    capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: false });
  });
  afterEach(() => {
    window.matchMedia = originalMatchMedia;
  });

  it("opens the full-screen phone surface, never the desktop dialog, on a narrow viewport", () => {
    mockViewport(true);
    void dispatchPaletteAction("open-search", null);
    expect(searchSurfaceStore.getState().isOpen).toBe(true);
    expect(searchStore.getState().isOpen).toBe(false);
  });

  it("opens the phone surface on a reduced-capability platform at any width", () => {
    // An iPhone rotated wide is still an iPhone (Epic 65, AD-189): the tier is
    // the platform's, so the surface follows the capabilities, not the width.
    mockViewport(false);
    capabilitiesStore.getState().applySnapshot({ ...DEFAULT_CAPABILITIES, notes: true });
    void dispatchPaletteAction("open-search", null);
    expect(searchSurfaceStore.getState().isOpen).toBe(true);
    expect(searchStore.getState().isOpen).toBe(false);
  });

  it("keeps the desktop dialog on the desktop tier", () => {
    mockViewport(false);
    void dispatchPaletteAction("open-search", null);
    expect(searchStore.getState().isOpen).toBe(true);
    expect(searchStore.getState().scope).toBe("global");
    expect(searchSurfaceStore.getState().isOpen).toBe(false);
  });
});
