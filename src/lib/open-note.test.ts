/**
 * The one way to a note from outside the map (all-in-river Epic 3, Story 3.4: E03-REQ-08): when a note is made, and
 * where it opens. What opens over the map is in `src/lib/contributions/note-on-the-map.test.tsx`.
 */
import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const ipc = vi.hoisted(() => ({
  create: vi.fn(),
  journal: vi.fn(),
  driveOf: vi.fn(),
  list: vi.fn(),
  vaults: vi.fn(),
}));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  notesCreate: ipc.create,
  notesJournalToday: ipc.journal,
  filesDriveOf: ipc.driveOf,
  filesReadonlyList: ipc.list,
  notesVaults: ipc.vaults,
  notesVaultActive: vi.fn(async () => "v1"),
  notesVaultSetActive: vi.fn(async () => {}),
  notesTree: vi.fn(async () => ({ relDir: "", dirs: [], notes: [{ id: "n1", path: "Plan.md" }] })),
}));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));
vi.mock("sonner", () => ({ toast: Object.assign(vi.fn(), { error: vi.fn() }) }));

import { toast } from "sonner";
import { bareLeaf } from "@/lib/bare-leaf";
import type { PlatformDisclosureVm } from "@/lib/ipc/client";
import type { NamedFile } from "@/lib/leaf-key";
import { leadToOpenNote, newNote, noteAt, openNote, todaysJournal } from "@/lib/open-note";
import {
  requestedNodeStore,
  resetRequestedPlaceForTest,
  useRequestedNode,
} from "@/lib/places/requested-place";
import { riverFailureStore, riverGroundStore } from "@/lib/room/river-state";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { filesTargetStore } from "@/lib/stores/files-target";
import { homeStore } from "@/lib/stores/home";
import { leafDraftsStore, resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";
import { notesVaultsStore, resetNotesVaultsStoreForTest } from "@/lib/stores/notes-vaults";
import { activePanel, panelsStore, resetPanelsStoreForTest } from "@/lib/stores/panels";
import { platformStore } from "@/lib/stores/platform";
import { holdViewDoor, primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { openNoteForFile, showNoteInFiles } from "@/lib/vault-link";
import { homeVm } from "@/test/home-vm";

const VAULT = { id: "v1", profileId: "p1", name: "Garden", subfolder: "notes" };
const DRIVE = { server: "https://hq.example", domain: "alpha" };
const REF = { vaultId: "v1", id: "n1", path: "journal/2026-12-28.md", title: "2026-12-28" };
const FILE = {
  vaultId: "v1",
  noteId: "n1",
  title: "2026-12-28",
  inVault: "journal/2026-12-28.md",
  domain: "alpha",
  path: "notes/journal/2026-12-28.md",
};
/** The same, once its folder was listed. */
const LISTED = { ...FILE, entryId: "e-1" };
const EMPTY = {
  title: null,
  body: null,
  template: null,
  dest: null,
  tags: [],
  space: null,
  spaceVaultId: null,
};
/** The folder of the note, with its entry and that one's node where they are there. */
const listing = (node: string | null, collection: string | null = null, listed = true) => ({
  path: "notes/journal",
  collection,
  entries: listed
    ? [
        {
          id: "e-1",
          path: FILE.path,
          kind: "file",
          node: node && { id: node, lifecycle: "active" },
        },
      ]
    : [],
});

const goNode = vi.fn<Parameters<typeof useRequestedNode>[0]>();
const view = () => primaryViewStore.getState().view;
const panel = () => activePanel(panelsStore.getState()).target;
/** What the map does once the open file has let the person go. */
const make = () => (goNode.mock.lastCall?.[3] as () => Promise<NamedFile | null>)();
let unmount: () => void;

beforeEach(() => {
  resetRequestedPlaceForTest();
  resetNotesVaultsStoreForTest();
  resetPanelsStoreForTest();
  capabilitiesStore
    .getState()
    .applySnapshot({ ...DEFAULT_CAPABILITIES, trayIcon: true, notes: true });
  platformStore.setState({ desktop: null, disclosure: null, tablet: false });
  homeStore.getState().applyHome(homeVm());
  riverFailureStore.getState().setFailed(false);
  primaryViewStore.setState({ view: RIVER_VIEW });
  goNode.mockReset().mockResolvedValue(null);
  vi.mocked(toast).mockClear();
  vi.mocked(toast.error).mockClear();
  ipc.create.mockReset().mockResolvedValue({
    note: { ...REF, path: "Untitled.md", title: "Untitled" },
    notices: ["Said."],
  });
  ipc.journal.mockReset().mockResolvedValue(REF);
  ipc.driveOf.mockReset().mockResolvedValue({ domain: "alpha", drive: "main" });
  ipc.list.mockReset().mockResolvedValue(listing(null));
  ipc.vaults.mockReset().mockResolvedValue([VAULT]);
  unmount = renderHook(() => useRequestedNode(goNode, false)).unmount;
});
afterEach(() => {
  unmount();
  resetRequestedPlaceForTest();
  resetLeafDraftsForTest();
  riverGroundStore.getState().setMounted(false);
  riverFailureStore.getState().setFailed(false);
});

describe("a new note", () => {
  it("is made once, by the code that makes it in Notes, when the map says that the person goes", async () => {
    await act(() => newNote());
    expect(view()).toBe(RIVER_VIEW);
    expect(goNode).toHaveBeenCalledExactlyOnceWith("", undefined, true, expect.any(Function));
    // Nobody has let them go yet.
    expect(ipc.create).not.toHaveBeenCalled();
    const made = await make();
    expect(ipc.create).toHaveBeenCalledExactlyOnceWith("v1", EMPTY);
    expect(made).toEqual({
      file: {
        vaultId: "v1",
        noteId: "n1",
        title: "Untitled",
        inVault: "Untitled.md",
        domain: "alpha",
        path: "notes/Untitled.md",
        notices: ["Said."],
      },
      folder: "",
      unseen: expect.any(Function),
    });
    // No entry was looked for, and no panel holds it: an empty one could not go again.
    expect(ipc.list).not.toHaveBeenCalled();
    expect(panel()).toBeNull();
  });

  it("is not made while the person stays in a room, and nothing waits for them", async () => {
    primaryViewStore.setState({ view: "sync" });
    const release = holdViewDoor(() => {});
    try {
      await act(() => newNote());
      expect(view()).toBe("sync");
      expect(goNode).not.toHaveBeenCalled();
      expect(requestedNodeStore.getState().link).toBeNull();
      expect(ipc.create).not.toHaveBeenCalled();
    } finally {
      release();
    }
  });

  it("opens without its drive where that cannot be said", async () => {
    ipc.driveOf.mockRejectedValue(new Error("no such profile"));
    await act(() => newNote());
    expect(await make()).toMatchObject({ file: { noteId: "n1", domain: undefined }, folder: "" });
  });

  it("says why there is none, and opens nothing", async () => {
    ipc.create.mockRejectedValue({ code: "io", message: "The disk is full." });
    await act(() => newNote());
    expect(await make()).toBeNull();
    expect(toast.error).toHaveBeenCalledExactlyOnceWith("The disk is full.");
  });

  it("leaves whoever went on while the vaults were read for the first time", async () => {
    let answer = (_: unknown) => {};
    ipc.vaults.mockImplementation(
      () =>
        new Promise((resolve) => {
          answer = resolve;
        }),
    );
    const slow = newNote();
    primaryViewStore.setState({ view: "settings" });
    answer([VAULT]);
    await act(() => slow);
    expect(view()).toBe("settings");
    expect(goNode).not.toHaveBeenCalled();
  });

  it("goes to Notes where no vault is active, which says so, and makes none", async () => {
    ipc.vaults.mockResolvedValue([]);
    await act(() => newNote());
    expect(view()).toBe("notes");
    expect(ipc.create).not.toHaveBeenCalled();
    expect(goNode).not.toHaveBeenCalled();
  });

  it("does nothing but say so where Notes is hidden", async () => {
    homeStore.getState().applyHome(homeVm({ hiddenViews: ["notes"] }));
    await act(() => newNote());
    await act(() => todaysJournal());
    await act(() => openNote(REF));
    expect(toast).toHaveBeenCalled();
    expect(view()).toBe(RIVER_VIEW);
    expect([ipc.create, ipc.journal, goNode].map((one) => one.mock.calls.length)).toEqual([
      0, 0, 0,
    ]);
  });
});

/** What a phone and a tablet have to say of themselves; a desktop has none. */
const PHONE = {} as PlatformDisclosureVm;

describe("without a healthy river on a desktop", () => {
  it.each([
    ["it failed", () => riverFailureStore.getState().setFailed(true)],
    [
      "this home hides it",
      () => homeStore.getState().applyHome(homeVm({ hiddenViews: ["journey"] })),
    ],
    ["it is a phone", () => platformStore.setState({ disclosure: PHONE })],
    ["it is a tablet", () => platformStore.setState({ disclosure: PHONE, tablet: true })],
  ])("Notes has them as before where %s", async (_, arrange) => {
    arrange();
    notesVaultsStore.getState().setActiveVaultId("v1");
    primaryViewStore.setState({ view: "inbox" });
    await act(() => newNote());
    expect(view()).toBe("notes");
    expect(ipc.create).toHaveBeenCalledExactlyOnceWith("v1", EMPTY);
    expect(panel()).toEqual({ kind: "note", vaultId: "v1", noteId: "n1" });

    resetPanelsStoreForTest();
    primaryViewStore.setState({ view: "inbox" });
    await act(() => todaysJournal());
    expect(view()).toBe("notes");
    expect(panel()).toEqual({ kind: "note", vaultId: "v1", noteId: "n1" });

    resetPanelsStoreForTest();
    primaryViewStore.setState({ view: "inbox" });
    await act(() => openNote(REF));
    expect(view()).toBe("notes");
    expect(panel()).toEqual({ kind: "note", vaultId: "v1", noteId: "n1" });
    expect(goNode).not.toHaveBeenCalled();
  });
});

describe("today's journal and a recent note", () => {
  it("open as any named file where the map has theirs", async () => {
    ipc.list.mockResolvedValue(listing("k-1", "k-journal"));
    await act(() => todaysJournal());
    expect(ipc.journal).not.toHaveBeenCalled();
    const link = "keeper://d/alpha/node/k-1";
    const named = {
      file: { ...LISTED, node: "k-1" },
      folder: "keeper://d/alpha/node/k-journal",
    };
    expect(await make()).toEqual(named);
    expect(ipc.journal).toHaveBeenCalledExactlyOnceWith("v1");
    expect(ipc.list).toHaveBeenCalledExactlyOnceWith("alpha", "main", "notes/journal");

    // On its way still when the map finds that it does not know the node.
    goNode.mockReset().mockReturnValue(new Promise(() => {}));
    await act(() => openNote(REF));
    expect(goNode).toHaveBeenCalledExactlyOnceWith(link, expect.any(Function), true);
    // It is the note itself then.
    const missing = goNode.mock.lastCall?.[1] as () => void;
    act(() => missing());
    expect(goNode).toHaveBeenLastCalledWith(named.folder, undefined, true, named.file);
  });

  it.each([
    ["its file has no node", listing(null, "k-journal"), "keeper://d/alpha/node/k-journal", LISTED],
    ["the drive has not got it", listing(null, null, false), "", FILE],
  ])("open as themselves where %s", async (_, listed, folder, file) => {
    ipc.list.mockResolvedValue(listed);
    await act(() => openNote(REF));
    expect(goNode).toHaveBeenCalledExactlyOnceWith(folder, undefined, true, file);
  });

  it("open as themselves when their folder cannot be listed", async () => {
    ipc.list.mockRejectedValue(new Error("offline"));
    await act(() => openNote(REF));
    expect(goNode).toHaveBeenCalledExactlyOnceWith("", undefined, true, FILE);
  });

  it("are led to as they are while the frame has them, whatever the map has got since", async () => {
    ipc.list.mockResolvedValue(listing("k-1", "k-journal"));
    leafDraftsStore.getState().setOpenLeaf(bareLeaf(FILE, DRIVE));
    await act(() => openNote(REF));
    expect(goNode).toHaveBeenCalledExactlyOnceWith("", undefined, true, FILE);
    expect(ipc.list).not.toHaveBeenCalled();
  });

  it("stay in Notes while that has them open", async () => {
    panelsStore.getState().setActiveTarget({ kind: "note", vaultId: "v1", noteId: "n1" });
    panelsStore.getState().openPanel({ kind: "note", vaultId: "v1", noteId: "n2" });
    primaryViewStore.setState({ view: "notes" });
    notesVaultsStore.getState().setVaults([VAULT as never]);
    notesVaultsStore.getState().setActiveVaultId("v1");
    await act(() => openNote(REF));
    expect(panel()).toMatchObject({ noteId: "n1" });
    panelsStore.getState().openPanel({ kind: "note", vaultId: "v1", noteId: "n2" });
    await act(() => todaysJournal());
    expect(panel()).toMatchObject({ noteId: "n1" });
    expect(panelsStore.getState().panels).toHaveLength(2);
    expect(view()).toBe("notes");
    expect(goNode).not.toHaveBeenCalled();
  });
});

/** Words in the open file that no drive has yet. */
const unsaved = (domain: string, entryId: string) => {
  const draft = { domain, entryId, nodeId: entryId, name: "", draft: "Mine.", baseText: "" };
  leafDraftsStore.setState({ drafts: { [`${domain}/${entryId}`]: draft } });
};

describe("today's journal while a file is open", () => {
  const entry = { domain: "alpha", entryId: "e-1", path: FILE.path };
  beforeEach(() => riverGroundStore.getState().setMounted(true));

  it("is not looked for, and so not made, while a room or a file that asks nothing is to be left", async () => {
    primaryViewStore.setState({ view: "sync" });
    const release = holdViewDoor(() => {});
    leafDraftsStore.getState().setOpenLeaf(bareLeaf({ ...entry, entryId: "e-2" }, DRIVE));
    await act(() => todaysJournal());
    release();
    expect(ipc.journal).not.toHaveBeenCalled();
    expect(view()).toBe("sync");
  });

  it("is led to with no question where it is that file", async () => {
    leafDraftsStore.getState().setOpenLeaf(bareLeaf(entry, DRIVE));
    unsaved("alpha", "e-1");
    await act(() => todaysJournal());
    expect(goNode).toHaveBeenCalledExactlyOnceWith("", undefined, true, LISTED);
  });

  it("is made once where it is another file of the drive, and opened when that has let them go", async () => {
    leafDraftsStore.getState().setOpenLeaf(bareLeaf({ ...entry, entryId: "e-2" }, DRIVE));
    unsaved("alpha", "e-2");
    await act(() => todaysJournal());
    expect(goNode).toHaveBeenCalledExactlyOnceWith("", undefined, true, expect.any(Function));
    expect(await make()).toMatchObject({ file: LISTED });
    expect(ipc.journal).toHaveBeenCalledOnce();
  });

  it("is not made before they have left a file of another drive", async () => {
    const drive = { ...DRIVE, domain: "beta" };
    leafDraftsStore.getState().setOpenLeaf(bareLeaf({ ...entry, domain: "beta" }, drive));
    unsaved("beta", "e-1");
    await act(() => todaysJournal());
    expect(ipc.journal).not.toHaveBeenCalled();
    expect(goNode).toHaveBeenCalledExactlyOnceWith("", undefined, true, expect.any(Function));
  });
});

describe("a vault whose folder has other letters in Settings than on the drive", () => {
  const real = "Notes/journal/2026-12-28.md";
  beforeEach(() => {
    const there = listing("k-1");
    ipc.list.mockResolvedValue({
      ...there,
      path: "Notes/journal",
      entries: there.entries.map((one) => ({ ...one, path: real })),
    });
  });

  it("knows the entry and the node of a note, and goes to them", async () => {
    await act(() => openNote(REF));
    expect(goNode).toHaveBeenCalledExactlyOnceWith(
      "keeper://d/alpha/node/k-1",
      expect.any(Function),
      true,
    );
  });

  it("finds a note open that was opened as its file", async () => {
    notesVaultsStore.getState().setVaults([VAULT as never]);
    riverGroundStore.getState().setMounted(true);
    const entry = { domain: "alpha", entryId: "e-1", path: real };
    leafDraftsStore.getState().setOpenLeaf(bareLeaf(entry, DRIVE));
    await act(async () => {
      expect(await leadToOpenNote({ vaultId: "v1", noteId: "n1", path: REF.path })).toBe(true);
    });
  });

  it("knows the note of a file on that drive", async () => {
    expect(await noteAt("alpha", "Notes/Plan.md")).toEqual({ vaultId: "v1", noteId: "n1" });
    expect(await noteAt("alpha", "Notes/Other.md")).toBeNull();
    expect(await noteAt("alpha", "docs/Plan.md")).toBeNull();
    expect(await noteAt("beta", "Notes/Plan.md")).toBeNull();
  });
});

describe("Show in Files", () => {
  beforeEach(() => {
    notesVaultsStore.getState().setVaults([VAULT as never]);
    filesTargetStore.setState({ target: null });
  });

  it("marks the row of a note that the map has open, and opens no second editor of it", async () => {
    riverGroundStore.getState().setMounted(true);
    leafDraftsStore.getState().setOpenLeaf(bareLeaf(FILE, DRIVE));
    await act(async () => {
      expect(showNoteInFiles(VAULT, REF.path)).toBe(true);
    });
    expect(view()).toBe("files");
    expect(filesTargetStore.getState().target).toMatchObject({
      domain: "alpha",
      drive: "main",
      folder: "notes/journal",
      entryId: "e-1",
    });
    expect(filesTargetStore.getState().target?.open).toBeUndefined();
    expect(panel()).toBeNull();
  });

  it("opens the file of any other, as ever", async () => {
    riverGroundStore.getState().setMounted(true);
    leafDraftsStore.getState().setOpenLeaf(bareLeaf({ ...FILE, inVault: "Other.md" }, DRIVE));
    await act(async () => {
      expect(showNoteInFiles(VAULT, REF.path)).toBe(true);
    });
    expect(view()).toBe("files");
    expect(panel()).toEqual({ kind: "file", profileId: "p1", relativePath: FILE.path });
    expect(filesTargetStore.getState().target).toBeNull();
  });
});

describe("a note that the frame has open", () => {
  it("is led to there from Notes, though a panel has it too", async () => {
    vaults();
    notesVaultsStore.getState().setActiveVaultId("v1");
    panelsStore.getState().setActiveTarget({ kind: "note", vaultId: "v1", noteId: "n1" });
    panelsStore.getState().openPanel({ kind: "note", vaultId: "v1", noteId: "n2" });
    riverGroundStore.getState().setMounted(true);
    // Opened as a file of its drive, by its entry.
    leafDraftsStore
      .getState()
      .setOpenLeaf(bareLeaf({ domain: "alpha", entryId: "e-1", path: FILE.path }, DRIVE));
    for (const ask of [todaysJournal, () => openNote(REF)]) {
      primaryViewStore.setState({ view: "notes" });
      goNode.mockClear();
      await act(ask);
      expect(goNode).toHaveBeenCalledExactlyOnceWith("", undefined, true, LISTED);
      expect(panel()).toMatchObject({ noteId: "n2" });
    }
  });

  const vaults = () => notesVaultsStore.getState().setVaults([VAULT as never]);
  const note = { vaultId: "v1", noteId: "n1", path: REF.path };

  it("is led to by its own name and by its entry, and no other is", async () => {
    vaults();
    riverGroundStore.getState().setMounted(true);
    expect(await leadToOpenNote(note)).toBe(false);
    leafDraftsStore.getState().setOpenLeaf(bareLeaf(FILE, DRIVE));
    expect(await leadToOpenNote({ ...note, noteId: "n2" })).toBe(false);
    expect(goNode).not.toHaveBeenCalled();
    let led = false;
    await act(async () => {
      led = await leadToOpenNote(note);
    });
    expect(led).toBe(true);
    expect(goNode).toHaveBeenLastCalledWith(
      "",
      undefined,
      true,
      expect.objectContaining({ noteId: "n1" }),
    );

    const entry = { domain: "alpha", entryId: "e-1", path: FILE.path };
    leafDraftsStore.getState().setOpenLeaf(null);
    leafDraftsStore.getState().setOpenLeaf(bareLeaf(entry, DRIVE));
    await act(async () => {
      led = await leadToOpenNote(note);
    });
    expect(led).toBe(true);
    expect(goNode).toHaveBeenLastCalledWith(
      "",
      undefined,
      true,
      expect.objectContaining({ noteId: "n1", entryId: "e-1" }),
    );
    leafDraftsStore.getState().setOpenLeaf(null);
    leafDraftsStore.getState().setOpenLeaf(bareLeaf({ ...entry, entryId: "e-2" }, DRIVE));
    expect(await leadToOpenNote(note)).toBe(false);
  });

  it("is nowhere once the map was taken off the screen", async () => {
    vaults();
    leafDraftsStore.getState().setOpenLeaf(bareLeaf(FILE, DRIVE));
    expect(await leadToOpenNote(note)).toBe(false);
  });

  it("is led to by whoever opens a file as a note, and no panel is opened for it", async () => {
    vaults();
    notesVaultsStore.getState().setActiveVaultId("v1");
    primaryViewStore.setState({ view: "keeperbook" });
    // Nowhere open over the map: a panel of Notes, as ever.
    expect(await openNoteForFile([VAULT], "p1", "notes/Plan.md")).toBeNull();
    expect(view()).toBe("notes");
    expect(panel()).toMatchObject({ noteId: "n1" });

    resetPanelsStoreForTest();
    riverGroundStore.getState().setMounted(true);
    leafDraftsStore.getState().setOpenLeaf(bareLeaf({ ...FILE, path: "notes/Plan.md" }, DRIVE));
    await act(async () => {
      expect(await openNoteForFile([VAULT], "p1", "notes/Plan.md")).toBeNull();
    });
    expect(view()).toBe(RIVER_VIEW);
    expect(panel()).toBeNull();
    expect(goNode).toHaveBeenCalledOnce();
  });
});
