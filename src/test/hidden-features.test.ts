/**
 * Nothing of a hidden feature runs out of sight (makidrive home, E01-REQ-04).
 *
 * Every registry action, chord and shell event that acts on a view is pressed
 * with that view hidden, over a client whose every command is a spy: the person
 * is told in one sentence, stays where they are, and no command is called.
 */
import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, type Mock, vi } from "vitest";

const handlers = vi.hoisted(() => new Map<string, (event: { payload: unknown }) => void>());
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (event: string, handler: (event: { payload: unknown }) => void) => {
    handlers.set(event, handler);
    return () => {};
  },
}));
vi.mock("@/lib/ipc/client", async (importOriginal) =>
  Object.fromEntries(
    Object.entries(await importOriginal<typeof import("@/lib/ipc/client")>()).map(
      ([name, value]) =>
        typeof value === "function" && !name.startsWith("listen")
          ? [name, vi.fn(async () => null)]
          : [name, value],
    ),
  ),
);
vi.mock("sonner", () => ({ toast: Object.assign(vi.fn(), { error: vi.fn() }) }));

import { toast } from "sonner";
import { dispatchPaletteAction, paletteActionHandlers } from "@/components/command-palette/actions";
import { useApprovalShortcut } from "@/hooks/use-approval-shortcut";
import { useBridgesShortcut } from "@/hooks/use-bridges-shortcut";
import { GLOBAL_HOTKEY_EVENT, useGlobalHotkey } from "@/hooks/use-global-hotkey";
import { useNewChatShortcut } from "@/hooks/use-new-chat-shortcut";
import { useNotesOpenNote } from "@/hooks/use-notes-open-note";
import { useNotesShortcut } from "@/hooks/use-notes-shortcut";
import { RECORDING_HOTKEY_EVENT, useRecordingHotkey } from "@/hooks/use-recording-hotkey";
import { IDLE_RECORDING_STATUS, useRecordingSession } from "@/hooks/use-recording-session";
import { useRecordingShortcut } from "@/hooks/use-recording-shortcut";
import { useSearchShortcuts } from "@/hooks/use-search-shortcuts";
import { useViewShortcuts } from "@/hooks/use-view-shortcuts";
import { ACTION_VIEW } from "@/lib/action-views";
import { hiddenViewSentence, VIEW_NAME } from "@/lib/go-to-view";
import * as client from "@/lib/ipc/client";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { chatListFocusStore } from "@/lib/stores/chat-list-focus";
import { exportStore } from "@/lib/stores/export";
import { homeStore } from "@/lib/stores/home";
import { newChatStore } from "@/lib/stores/new-chat";
import { notesVaultsStore } from "@/lib/stores/notes-vaults";
import { panelsStore } from "@/lib/stores/panels";
import { type PrimaryView, primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { roomsStore } from "@/lib/stores/rooms";
import { searchStore } from "@/lib/stores/search";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { openNoteForFile, showNoteInFiles } from "@/lib/vault-link";
import { homeVm } from "@/test/home-vm";

const ROOM = { accountId: "a", roomId: "!r" };
const HERE = "settings";

/** The commands called since the last test began. */
const called = () =>
  Object.entries(client)
    .filter(([, value]) => vi.isMockFunction(value) && (value as Mock).mock.calls.length > 0)
    .map(([name]) => name);

const hide = (...hiddenViews: string[]) => homeStore.getState().applyHome(homeVm({ hiddenViews }));

/** One sentence said, the person where they were, nothing opened, nothing called. */
function expectOnlySaid(view: PrimaryView, stay: PrimaryView = HERE) {
  expect(vi.mocked(toast).mock.calls.map(([sentence]) => sentence)).toEqual([
    hiddenViewSentence(view),
  ]);
  expect(primaryViewStore.getState().view).toBe(stay);
  expect(called()).toEqual([]);
  expect(newChatStore.getState().isOpen).toBe(false);
  expect(searchStore.getState().isOpen).toBe(false);
  expect(exportStore.getState().isOpen).toBe(false);
}

beforeEach(() => {
  vi.clearAllMocks();
  handlers.clear();
  capabilitiesStore.getState().applySnapshot({
    ...DEFAULT_CAPABILITIES,
    trayIcon: true,
    notes: true,
    recording: true,
  });
  newChatStore.setState({ isOpen: false });
  searchStore.setState({ isOpen: false });
  exportStore.getState().close();
  notesVaultsStore.setState({ activeVaultId: "vault" });
  roomsStore.getState().selectRoom(null);
  primaryViewStore.setState({ view: HERE });
});

it("names each view as the shell registry does", () => {
  const titles = shellRegistryStore.getState().registry?.views.map(({ id, title }) => [id, title]);
  expect(Object.fromEntries(titles ?? [])).toMatchObject(VIEW_NAME);
  expect(hiddenViewSentence(RIVER_VIEW)).toBe("keeper does not show River on this device.");
});

describe("registry actions: the palette, the native menu, the tray", () => {
  it("each says which view it belongs to, or that it belongs to none", () => {
    expect(Object.keys(ACTION_VIEW).sort()).toEqual(Object.keys(paletteActionHandlers).sort());
  });

  it("only what serves no one view belongs to none, and a verb of a chat to Chats", () => {
    const of = (view: PrimaryView | null) =>
      Object.keys(ACTION_VIEW).filter((id) => ACTION_VIEW[id] === view);
    expect(of(null).sort()).toEqual([
      "add-account",
      "notes-back",
      "notes-forward",
      "sync-now",
      "toggle-incognito-global",
      "transcription-transcribe-file",
      "voice-toggle-listening",
    ]);
    const chat = /-chat$|^mark-(un)?read$|^open-(inbox|search)$|^start-export$/;
    expect(of("inbox").sort()).toEqual(
      Object.keys(ACTION_VIEW)
        .filter((id) => chat.test(id))
        .sort(),
    );
  });

  const ofAView = Object.entries(ACTION_VIEW).filter(
    (entry): entry is [string, PrimaryView] => entry[1] !== null && entry[0] !== "recording-stop",
  );
  it.each(ofAView)("%s does nothing with %s hidden but say so", async (id, view) => {
    const stay: PrimaryView = view === HERE ? "inbox" : HERE;
    primaryViewStore.setState({ view: stay });
    hide(view);
    await dispatchPaletteAction(id, ROOM);
    expectOnlySaid(view, stay);
  });

  it("stops a recording that is still running, whatever is hidden", async () => {
    hide("recording", "recordings");
    await dispatchPaletteAction("recording-stop", null);
    expect(called()).toEqual(["recordingStop"]);
    expect(toast).not.toHaveBeenCalled();
  });
});

function useEveryShortcut() {
  useViewShortcuts();
  useApprovalShortcut();
  useBridgesShortcut();
  useRecordingShortcut();
  useNotesShortcut();
  useNewChatShortcut();
  useSearchShortcuts();
}

const press = (init: KeyboardEventInit) =>
  act(async () => {
    window.dispatchEvent(new KeyboardEvent("keydown", { metaKey: true, ...init }));
  });

describe("chords", () => {
  const verb = (code: string) => ({ code, altKey: true });
  it.each<[string, KeyboardEventInit, PrimaryView]>([
    ["⌘1", { key: "1" }, "inbox"],
    ["⌘2", { key: "2" }, "archive"],
    ["⌘3", { key: "3" }, "approval"],
    ["⌘4", { key: "4" }, "bridges"],
    ["⌘5", { key: "5" }, "recording"],
    ["⌘6", { key: "6" }, "notes"],
    ["⌘N", { key: "n" }, "inbox"],
    ["⌘⌥N", verb("KeyN"), "notes"],
    ["⌘⌥K", verb("KeyK"), "notes"],
    ["⌘⌥J", verb("KeyJ"), "notes"],
    ["⌘⌥V", verb("KeyV"), "notes"],
  ])("%s does nothing with its view hidden but say so", async (_, init, view) => {
    hide(view);
    renderHook(useEveryShortcut);
    const { switcherNonce } = notesVaultsStore.getState();
    await press(init);
    expectOnlySaid(view);
    expect(notesVaultsStore.getState().switcherNonce).toBe(switcherNonce);
  });

  it.each([
    ["⌘⌥N", "KeyN"],
    ["⌘⌥J", "KeyJ"],
    ["⌘⌥V", "KeyV"],
  ])("%s does nothing in Notes while the list of places stands over it", async (_, code) => {
    primaryViewStore.setState({ view: "notes" });
    const view = document.createElement("section");
    view.className = "room";
    view.dataset.hidden = "";
    document.body.append(view);
    renderHook(useEveryShortcut);
    const { switcherNonce } = notesVaultsStore.getState();
    await press(verb(code));
    expect(called()).toEqual([]);
    expect(notesVaultsStore.getState().switcherNonce).toBe(switcherNonce);
    view.remove();
  });

  it("⌘⇧F searches the first source that is shown, and says so when none is", async () => {
    renderHook(useEveryShortcut);
    hide("inbox", "archive");
    await press({ key: "F", shiftKey: true });
    expect(searchStore.getState()).toMatchObject({ isOpen: true, source: "notes" });
    searchStore.setState({ isOpen: false });
    hide("inbox", "archive", "notes");
    await press({ key: "F", shiftKey: true });
    expectOnlySaid("inbox");
  });

  it("⌘F finds no open chat once Chats is hidden", async () => {
    roomsStore.getState().selectRoom(ROOM);
    hide("inbox", "archive");
    renderHook(useEveryShortcut);
    await press({ key: "f" });
    expect(searchStore.getState().isOpen).toBe(false);
  });
});

describe("what the shell sends", () => {
  const fire = (event: string, payload: unknown = null) =>
    act(async () => handlers.get(event)?.({ payload }));

  it("the recording hotkey starts nothing with Recording hidden, and still stops", async () => {
    hide("recording", "recordings");
    renderHook(() => useRecordingHotkey());
    await waitFor(() => expect(handlers.has(RECORDING_HOTKEY_EVENT)).toBe(true));
    vi.mocked(client.recordingStatus).mockResolvedValue(IDLE_RECORDING_STATUS);
    await fire(RECORDING_HOTKEY_EVENT);
    expect(client.recordingStart).not.toHaveBeenCalled();
    expect(toast).toHaveBeenCalledTimes(1);

    vi.mocked(client.recordingStatus).mockResolvedValue({
      ...IDLE_RECORDING_STATUS,
      state: "recording",
    });
    await fire(RECORDING_HOTKEY_EVENT);
    expect(client.recordingStop).toHaveBeenCalledTimes(1);
  });

  it("the tray's note opens in no panel with Notes hidden", async () => {
    const before = panelsStore.getState().panels;
    hide("notes");
    renderHook(() => useNotesOpenNote());
    await waitFor(() => expect(handlers.has(client.NOTES_OPEN_NOTE_EVENT)).toBe(true));
    await fire(client.NOTES_OPEN_NOTE_EVENT, { vaultId: "other", id: "n1", path: "n1.md" });
    expectOnlySaid("notes");
    expect(panelsStore.getState().panels).toBe(before);
  });

  it("the summon hotkey only raises keeper with Chats hidden", async () => {
    hide("inbox", "archive");
    renderHook(() => useGlobalHotkey());
    await waitFor(() => expect(handlers.has(GLOBAL_HOTKEY_EVENT)).toBe(true));
    const { focusNonce } = chatListFocusStore.getState();
    await fire(GLOBAL_HOTKEY_EVENT);
    expect(chatListFocusStore.getState().focusNonce).toBe(focusNonce);
    expect(primaryViewStore.getState().view).toBe(HERE);
    expect(toast).not.toHaveBeenCalled();
  });
});

describe("a control inside another view", () => {
  it("no recorder starts a session with Recording hidden", async () => {
    vi.mocked(client.recordingStatus).mockResolvedValue(IDLE_RECORDING_STATUS);
    hide("recording", "recordings");
    const { result } = renderHook(() => useRecordingSession());
    await act(async () => expect(await result.current.start()).toBeNull());
    expect(client.recordingStart).not.toHaveBeenCalled();
    expect(toast).toHaveBeenCalledTimes(1);
  });

  it("Open in Notes answers with the sentence, for its caller to draw, with Notes hidden", async () => {
    hide("notes");
    const vaults = [{ id: "v", profileId: "p", subfolder: "notes" }];
    expect(await openNoteForFile(vaults, "p", "notes/a.md")).toBe(hiddenViewSentence("notes"));
    expect(called()).toEqual([]);
    expect(primaryViewStore.getState().view).toBe(HERE);
  });

  it("Show in Files opens no panel with Files hidden", () => {
    const before = panelsStore.getState().panels;
    hide("files");
    expect(showNoteInFiles({ id: "v", profileId: "p", subfolder: "notes" }, "a.md")).toBe(false);
    expectOnlySaid("files");
    expect(panelsStore.getState().panels).toBe(before);
  });
});
