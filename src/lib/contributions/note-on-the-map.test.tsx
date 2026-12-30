/**
 * A note in the map's file frame (all-in-river Epic 3, Story 3.4: E03-REQ-08), on the real map with the real note
 * editor in it: made once, written in at once, kept as Notes keeps it, and one editor whatever the map learns of it.
 */
import { EditorView } from "@codemirror/view";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { NoteBodyBatch, NoteRefVm } from "@/lib/ipc/client";

const ipc = vi.hoisted(() => ({
  create: vi.fn(),
  open: vi.fn(),
  close: vi.fn(),
  save: vi.fn(),
  list: vi.fn(),
  journal: vi.fn(),
}));
const tray = vi.hoisted(() => ({ tell: (_: unknown) => {} }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (event: string, hear: (event: { payload: unknown }) => void) => {
    // The vaults are listened for as well: the tray has its own event.
    if (event !== "keeper://notes-open-note") return () => {};
    tray.tell = (payload) => hear({ payload });
    return () => {};
  }),
}));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  connectionOrigin: vi.fn(async () => null),
  settingsPublication: vi.fn(async () => null),
  filesDriveOf: vi.fn(async () => ({ domain: "tgdrive", drive: "main" })),
  filesReadonlyGet: vi.fn(async () => undefined),
  filesReadonlyList: ipc.list,
  filesReadonlyText: vi.fn(async (_: string, id: string) => ({ text: `Text of ${id}.\n` })),
  graphNodeOfNote: vi.fn(async () => null),
  notesBufferReport: vi.fn(async () => {}),
  notesClose: ipc.close,
  notesCreate: ipc.create,
  notesDeletePlan: vi.fn(async (_: string, id: string) => ({ path: PATHS[id] ?? `${id}.md` })),
  notesDiff: vi.fn(async () => null),
  notesJournalToday: ipc.journal,
  notesOpen: ipc.open,
  notesSave: ipc.save,
  notesTagTree: vi.fn(async () => ({ nodes: [] })),
}));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

import { dispatchPaletteAction } from "@/components/command-palette/actions";
import { LeafViewer } from "@/components/graph-journey/leaf-viewer";
import { FEATURE_STONE, FOLLOW_FILE, OPEN_FILE } from "@/components/graph-journey/pressed";
import RiverView from "@/components/graph-journey/river-view";
import type { JourneyShell } from "@/components/graph-journey/shell-port";
import { useNotesOpenNote } from "@/hooks/use-notes-open-note";
import { useNotesShortcut } from "@/hooks/use-notes-shortcut";
import { resetCoreClientForTest } from "@/lib/core";
import { nodeLink } from "@/lib/links/keeper-link";
import { tellNoteGone } from "@/lib/notes/gone";
import {
  entryOfOpenNote,
  leadToOpenNote,
  noteAt,
  onNoteFile,
  openLinkedNote,
  openNote,
} from "@/lib/open-note";
import { landOnRiverNodeNow, resetRequestedPlaceForTest } from "@/lib/places/requested-place";
import { riverGroundStore } from "@/lib/room/river-state";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { homeStore } from "@/lib/stores/home";
import { leafDraftsStore, resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";
import { resetNotesEditorStoreForTest } from "@/lib/stores/notes-editor";
import { notesVaultsStore, resetNotesVaultsStoreForTest } from "@/lib/stores/notes-vaults";
import { activePanel, panelsStore, resetPanelsStoreForTest } from "@/lib/stores/panels";
import { holdViewDoor, primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { homeVm } from "@/test/home-vm";
import { refuseInertFocus } from "@/test/inert-focus";
import { withRangeRects } from "@/test/layout";
import { settleNoteEditorBoot } from "@/test/note-editor-boot";
import { back, crumbs, forward, goTo, rig, settle, shellWith } from "@/test/river-map-rig";
import { leafEntryId, RIVER_IDS } from "../../../dev/river-fixture";
import { docFixture, placesFixture, placesPort } from "../../../dev/river-places-fixture";
import type { RiverTransport } from "../../../dev/river-transport";
import NoteInFrame from "./note-in-frame";

/** The day's journal, which is also the file `JOURNAL_NODE` of the drive. */
const JOURNAL: NoteRefVm = {
  vaultId: "v1",
  id: "journal",
  path: "journal/2026-12-28.md",
  title: "2026-12-28",
};
const JOURNAL_NODE = "f-notes-0";
const PATHS: Record<string, string> = { journal: JOURNAL.path };
const VAULT = { id: "v1", profileId: "p1", name: "Garden", subfolder: "notes" };
const NODE = "f-notes-0";
const NOTES = {
  editor: async () => NoteInFrame,
  entryOf: entryOfOpenNote,
  onFile: onNoteFile,
  noteAt,
};
let transport: RiverTransport;
let made = 0;
/** The bodies on the disk, and what the drive and the map have of them. */
let bodies: Map<string, string>;
let hasNode = false;
let restoreRects: (() => void) | null = null;
let allowInertFocus: () => void;

beforeAll(async () => {
  restoreRects = withRangeRects();
  await Promise.all([FEATURE_STONE, FOLLOW_FILE, OPEN_FILE].map((part) => part.load()));
});
afterAll(() => restoreRects?.());
beforeEach(() => {
  allowInertFocus = refuseInertFocus();
  made = 0;
  hasNode = false;
  bodies = new Map();
  resetRequestedPlaceForTest();
  resetPanelsStoreForTest();
  resetNotesVaultsStoreForTest();
  notesVaultsStore.getState().setVaults([VAULT as never]);
  notesVaultsStore.getState().setActiveVaultId("v1");
  capabilitiesStore
    .getState()
    .applySnapshot({ ...DEFAULT_CAPABILITIES, trayIcon: true, notes: true });
  homeStore.getState().applyHome(homeVm());
  primaryViewStore.setState({ view: RIVER_VIEW });
  for (const [side, size] of [
    ["clientWidth", 1260],
    ["clientHeight", 910],
  ] as const) {
    vi.spyOn(Element.prototype, side, "get").mockImplementation(function (this: Element) {
      return this.classList.contains("journey-plane") ? size : 0;
    });
  }
  ipc.create.mockReset().mockImplementation(async (vaultId: string) => {
    made += 1;
    const id = `new-${made}`;
    bodies.set(id, "");
    return { note: { vaultId, id, path: `${id}.md`, title: "Untitled" }, notices: [] };
  });
  ipc.open
    .mockReset()
    .mockImplementation(
      async (_vault: string, id: string, tell: (batch: NoteBodyBatch) => void) => {
        const text = bodies.get(id);
        if (text === undefined) throw { code: "internal", message: `no such note: ${id}` };
        const path = PATHS[id] ?? `${id}.md`;
        const body = { kind: "reset", text, frontmatter: "", rev: "r1", path } as const;
        tell({ ...body, cursor: null } as NoteBodyBatch);
        return `sub-${id}`;
      },
    );
  // An empty new note goes as its editor closes, unless somebody still has it.
  ipc.close
    .mockReset()
    .mockImplementation(async (sub: string, release: { text: string | null; discard: boolean }) => {
      const id = sub.slice("sub-".length);
      if (release?.text != null) bodies.set(id, release.text);
      return release?.discard === true && bodies.get(id) === "" && bodies.delete(id);
    });
  ipc.save.mockReset().mockImplementation(async (sub: string, text: string) => {
    bodies.set(sub.slice("sub-".length), text);
    return {
      rev: "r2",
      frontmatter: "",
      path: `${sub.slice("sub-".length)}.md`,
      conflictCopy: null,
    };
  });
  const entry = (id: string, path: string, node: string) => ({
    id,
    path: `notes/${path}`,
    kind: "file",
    node: { id: node, lifecycle: "active" },
  });
  ipc.list.mockReset().mockImplementation(async (_domain, _drive, path: string) => ({
    path,
    collection: null,
    entries: [
      ...(path === "notes" && hasNode ? [entry("e-1", "new-1.md", NODE)] : []),
      ...(path === "notes/journal"
        ? [entry(leafEntryId(JOURNAL_NODE), JOURNAL.path, JOURNAL_NODE)]
        : []),
    ],
  }));
  ipc.journal.mockReset().mockResolvedValue(JOURNAL);
});
afterEach(async () => {
  allowInertFocus();
  await settleNoteEditorBoot();
  riverGroundStore.getState().setMounted(false);
  resetRequestedPlaceForTest();
  resetLeafDraftsForTest();
  resetNotesEditorStoreForTest();
  resetCoreClientForTest();
  vi.restoreAllMocks();
});

const box = () => document.querySelector<HTMLElement>(".journey-file-box");
const inBar = (name: string | RegExp) => within(box() as HTMLElement).getByRole("button", { name });
const question = () => screen.queryByRole("alertdialog", { name: "Unsaved changes" });
const editor = () =>
  EditorView.findFromDOM(box()?.querySelector(".cm-editor") as HTMLElement) as EditorView;
const write = (text: string) =>
  act(() => editor().dispatch({ changes: { from: editor().state.doc.length, insert: text } }));
const holds = () => editor().state.doc.toString();

/** Where a conversation would stand beside a file. */
const Beside: JourneyShell["FileWorkspace"] = ({ children }) => (
  <div data-testid="beside">{children({})}</div>
);
function Keeper({ more = {} }: { more?: Partial<JourneyShell> }) {
  useNotesShortcut();
  useNotesOpenNote();
  const shell = {
    ...shellWith(placesPort(placesFixture(0), docFixture(0))),
    LeafViewer,
    nodeOfEntry: async () => (hasNode ? NODE : null),
    notes: NOTES,
    ...more,
  };
  return <RiverView shell={shell} />;
}
async function onTheMap(more?: Partial<JourneyShell>) {
  transport = rig({
    answer: (operation) => (operation === "files.put" ? { outcome: "accepted" } : undefined),
  });
  render(<Keeper more={more} />);
  await screen.findByRole("list", { name: "All drives entries" });
  // As the ground of keeper's own window says once the map stands.
  riverGroundStore.getState().setMounted(true);
}
/** The note stands in the frame with the cursor in it. */
async function noteIsThere(text = "") {
  await waitFor(() => expect(box()?.querySelector(".cm-content") ?? null).not.toBeNull());
  await waitFor(() => expect(editor().hasFocus).toBe(true));
  expect(holds()).toBe(text);
  await settle();
}
const recent: NoteRefVm = { vaultId: "v1", id: "old-1", path: "old-1.md", title: "Old" };

const WAYS: [string, () => unknown][] = [
  ["the palette", () => dispatchPaletteAction("notes-new", null)],
  [
    "the shortcut",
    () =>
      window.dispatchEvent(
        new KeyboardEvent("keydown", { metaKey: true, altKey: true, code: "KeyN", key: "n" }),
      ),
  ],
  [
    "the tray",
    async () => {
      // Made in Rust before the window hears of it.
      const { note } = await ipc.create("v1");
      tray.tell(note);
    },
  ],
];

describe.each(WAYS)("a new note from %s", (way, ask) => {
  const press = () => act(async () => void (await ask()));

  it("opens on the map with the cursor in it, once", async () => {
    await onTheMap();
    goTo("Messages");
    await screen.findByRole("heading", { name: "Messages" });
    await press();
    await noteIsThere();
    expect(box()?.dataset.room).toBe("stone");
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
    expect(ipc.create).toHaveBeenCalledOnce();
    expect(bodies.size).toBe(1);
    // It leads back to where they stood.
    fireEvent.click(inBar("Back to list"));
    await waitFor(() => expect(box()).toBeNull());
    expect(await screen.findByRole("heading", { name: "Messages" })).toBeInTheDocument();
  });

  it("opens over the map from a room, through its door", async () => {
    await onTheMap();
    primaryViewStore.setState({ view: "sync" });
    const release = holdViewDoor((go) => go());
    await press();
    release();
    await noteIsThere();
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
    expect(ipc.create).toHaveBeenCalledOnce();
  });

  it("moves nobody who stays in a room, and opens nothing", async () => {
    await onTheMap();
    primaryViewStore.setState({ view: "sync" });
    const release = holdViewDoor(() => {});
    await press();
    await settle(100);
    release();
    expect(primaryViewStore.getState().view).toBe("sync");
    expect(box()).toBeNull();
    expect(ipc.open).not.toHaveBeenCalled();
    if (way !== "the tray") expect(ipc.create).not.toHaveBeenCalled();
  });

  it("asks an open file with unsaved text first, and Back leads to that file", async () => {
    await onTheMap();
    act(() => {
      landOnRiverNodeNow(nodeLink("tgdrive", "f-notes-1"), { open: true });
    });
    await waitFor(() => expect(box()?.querySelector(".cm-content")).toHaveTextContent("Text of"));
    await settle();
    write("Mine.");
    await press();
    await waitFor(() => expect(question()).not.toBeNull());
    fireEvent.click(screen.getByRole("button", { name: "Keep editing" }));
    await settle();
    expect(holds()).toContain("Mine.");
    expect(ipc.open).not.toHaveBeenCalled();
    if (way !== "the tray") expect(ipc.create).not.toHaveBeenCalled();

    await press();
    await waitFor(() => expect(question()).not.toBeNull());
    fireEvent.click(screen.getByRole("button", { name: "Discard" }));
    await noteIsThere();
    if (way !== "the tray") expect(ipc.create).toHaveBeenCalledOnce();
    fireEvent.click(back());
    await waitFor(() => expect(box()?.querySelector(".cm-content")).toHaveTextContent("Text of"));
  });
});

const newNote = () => act(async () => dispatchPaletteAction("notes-new", null));

describe("a note in the frame", () => {
  it("needs no entry and no node: neither ever comes, and it is written in and kept", async () => {
    ipc.list.mockImplementation(() => new Promise(() => {}));
    await onTheMap();
    await newNote();
    await noteIsThere();
    write("# Harbor\n");
    expect(box()?.querySelector(".journey-file-bar")).toHaveTextContent("Harbor");
    fireEvent.click(inBar("Back to list"));
    await waitFor(() => expect(box()).toBeNull());
    expect(question()).toBeNull();
    await waitFor(() => expect(bodies.get("new-1")).toBe("# Harbor\n"));
    // The words ride the close, as from a closed panel of Notes.
    expect(ipc.close).toHaveBeenCalledExactlyOnceWith("sub-new-1", {
      text: "# Harbor\n",
      baseRev: "r1",
      discard: true,
    });
  });

  it("is gone once it is closed empty, and nothing leads to it any more", async () => {
    await onTheMap();
    await newNote();
    await noteIsThere();
    expect(activePanel(panelsStore.getState()).target).toBeNull();
    fireEvent.click(back());
    await waitFor(() => expect(box()).toBeNull());
    expect(ipc.close).toHaveBeenCalledExactlyOnceWith("sub-new-1", {
      text: null,
      baseRev: "r1",
      discard: true,
    });
    expect(bodies.size).toBe(0);
    await waitFor(() => expect(forward()).toBeDisabled());
  });

  it("is called in the path and by Back what its first line says, and keeps its editor", async () => {
    await onTheMap();
    await newNote();
    await noteIsThere();
    const was = editor();
    write("# Harbor walk\n");
    await waitFor(() => expect(crumbs().pop()).toContain("Harbor walk"));
    expect(editor()).toBe(was);
    fireEvent.click(back());
    await waitFor(() => expect(box()).toBeNull());
    await waitFor(() => expect(forward()).toHaveAccessibleName("Forward to Harbor walk"));
  });

  it("is a step of Back and Forward, with its text, in both rooms of the frame", async () => {
    await onTheMap();
    await newNote();
    await noteIsThere();
    write("Mine.");
    const was = editor();
    fireEvent.click(inBar("Full screen"));
    await waitFor(() => expect(box()?.dataset.room).toBe("full"));
    expect(editor()).toBe(was);
    fireEvent.keyDown(box()?.querySelector(".cm-content") as Element, { key: "Escape" });
    await waitFor(() => expect(box()?.dataset.room).toBe("stone"));
    expect(editor()).toBe(was);
    fireEvent.click(back());
    await waitFor(() => expect(box()).toBeNull());
    await waitFor(() => expect(bodies.get("new-1")).toBe("Mine."));
    fireEvent.click(forward());
    await noteIsThere("Mine.");
    expect(ipc.create).toHaveBeenCalledOnce();
  });

  it("is written on the rock itself in the river's colours, and on keeper's own ground in the full room", async () => {
    await onTheMap();
    await newNote();
    await noteIsThere();
    const river = () => editor().dom.closest(".journey-file-river");
    expect(river()).toHaveClass("dark");
    // The line that is written stays over the stone's foot, where the text goes out.
    editor().contentDOM.style.paddingBottom = "30px";
    const rooms = () =>
      editor()
        .state.facet(EditorView.scrollMargins)
        .filter((margins) => margins(editor())?.bottom === 30);
    await waitFor(() => expect(rooms()).toHaveLength(1));
    fireEvent.click(inBar("Full screen"));
    await waitFor(() => expect(box()?.dataset.room).toBe("full"));
    expect(river()).toBeNull();
    act(() => editor().contentDOM.blur());
    act(() => editor().focus());
    await settle();
    expect(rooms()).toHaveLength(1);
  });

  it("keeps its editor, its words and its cursor as the drive and the map get its file", async () => {
    await onTheMap();
    await newNote();
    await noteIsThere();
    write("Mine.");
    act(() => editor().dispatch({ selection: { anchor: 2 } }));
    const was = editor();
    hasNode = true;
    act(() => transport.emit());
    await waitFor(() => expect(leafDraftsStore.getState().openLeaf?.found).toBeDefined());
    await settle();
    expect(leafDraftsStore.getState().openLeaf).toMatchObject({
      entryId: "e-1",
      note: { vaultId: "v1", noteId: "new-1" },
      found: { place: { id: NODE } },
    });
    expect(editor()).toBe(was);
    expect(holds()).toBe("Mine.");
    expect(editor().state.selection.main.anchor).toBe(2);
    expect(ipc.open).toHaveBeenCalledOnce();
    // Whoever goes to the file by its node, or asks for the note again, is led to this one editor.
    const arrived = vi.fn();
    act(() => {
      landOnRiverNodeNow(nodeLink("tgdrive", NODE), { open: true, onArrive: arrived });
    });
    await waitFor(() => expect(arrived).toHaveBeenCalledOnce());
    await act(() => openNote({ vaultId: "v1", id: "new-1", path: "new-1.md", title: "" }));
    await settle();
    expect(editor()).toBe(was);
    expect(ipc.open).toHaveBeenCalledOnce();
  });

  it("opens the notes that keeper is told of one after the other, each once", async () => {
    bodies.set("old-1", "Old words.");
    await onTheMap();
    await act(async () => tray.tell(recent));
    await noteIsThere("Old words.");
    await newNote();
    await noteIsThere();
    fireEvent.click(back());
    await waitFor(() => expect(holds()).toBe("Old words."));
    expect(bodies.has("new-1")).toBe(false);
  });

  it("says what keeper had to say of its making, and once", async () => {
    ipc.create.mockImplementation(async () => {
      bodies.set("new-1", "");
      const note = { vaultId: "v1", id: "new-1", path: "new-1.md", title: "Untitled" };
      return { note, notices: ["It is not in that space."] };
    });
    await onTheMap();
    await newNote();
    await noteIsThere();
    expect(screen.getByText("It is not in that space.")).toHaveAttribute("role", "status");
    write("Mine.");
    fireEvent.click(back());
    await waitFor(() => expect(box()).toBeNull());
    fireEvent.click(forward());
    await noteIsThere("Mine.");
    expect(screen.queryByText("It is not in that space.")).toBeNull();
  });

  it("closes when it is deleted, and when it is not there any more", async () => {
    await onTheMap();
    await newNote();
    await noteIsThere();
    write("Mine.");
    act(() => tellNoteGone("v1", "new-1"));
    await waitFor(() => expect(box()).toBeNull());

    await act(async () => tray.tell(recent));
    await waitFor(() => expect(ipc.open).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(box()).toBeNull());
  });

  it("leaves the open file where it is when the note could not be made", async () => {
    ipc.create.mockRejectedValue({ code: "io", message: "The disk is full." });
    await onTheMap();
    act(() => {
      landOnRiverNodeNow(nodeLink("tgdrive", "f-notes-1"), { open: true });
    });
    await waitFor(() => expect(box()?.querySelector(".cm-content")).toHaveTextContent("Text of"));
    await settle();
    const was = editor();
    await newNote();
    await settle(100);
    expect(ipc.create).toHaveBeenCalledOnce();
    expect(editor()).toBe(was);
  });
});

/** Opens a file of the drive by its node, as a link does. */
async function openFile(id: string) {
  act(() => {
    landOnRiverNodeNow(nodeLink("tgdrive", id), { open: true });
  });
  await fileIsThere(id);
}
async function fileIsThere(id: string) {
  await waitFor(() =>
    expect(box()?.querySelector(".cm-content")).toHaveTextContent(`Text of ${leafEntryId(id)}.`),
  );
  await settle();
}
const journal = () => act(async () => dispatchPaletteAction("notes-journal-today", null));

describe("today's journal on the real map", () => {
  it.each<[string, () => Promise<unknown>]>([
    ["its node", () => openFile(JOURNAL_NODE)],
    [
      "its entry",
      async () => {
        const entryId = leafEntryId(JOURNAL_NODE);
        const bare = { domain: "tgdrive", entryId, path: `notes/${JOURNAL.path}` };
        act(() => {
          landOnRiverNodeNow("", { open: true, bare });
        });
        await fileIsThere(JOURNAL_NODE);
      },
    ],
  ])("stays as it is where it is open by %s: its words, its cursor and its room", async (_, open) => {
    await onTheMap();
    await open();
    write("Mine.");
    act(() => editor().dispatch({ selection: { anchor: 3 } }));
    fireEvent.click(inBar("Full screen"));
    await waitFor(() => expect(box()?.dataset.room).toBe("full"));
    const was = editor();
    await journal();
    await waitFor(() => expect(ipc.journal).toHaveBeenCalledOnce());
    await settle(200);
    expect(question()).toBeNull();
    expect(editor()).toBe(was);
    expect(holds()).toContain("Mine.");
    expect(editor().state.selection.main.anchor).toBe(3);
    expect(box()?.dataset.room).toBe("full");
    // Nor has the note editor opened it a second time.
    expect(ipc.open).not.toHaveBeenCalled();
  });

  it("stays as it is with nothing unsaved in it too, and is asked for by nobody first", async () => {
    await onTheMap();
    await openFile(JOURNAL_NODE);
    act(() => editor().dispatch({ selection: { anchor: 3 } }));
    fireEvent.click(inBar("Full screen"));
    await waitFor(() => expect(box()?.dataset.room).toBe("full"));
    const was = editor();
    await journal();
    await waitFor(() => expect(ipc.journal).toHaveBeenCalledOnce());
    await settle(200);
    expect(editor()).toBe(was);
    expect(editor().state.selection.main.anchor).toBe(3);
    expect(box()?.dataset.room).toBe("full");
    expect(ipc.open).not.toHaveBeenCalled();
  });

  it("opens as the file it is, and Back leads to the one that was open", async () => {
    await onTheMap();
    await openFile("f-notes-1");
    await journal();
    await fileIsThere(JOURNAL_NODE);
    expect(ipc.open).not.toHaveBeenCalled();
    // Off the file, and then to the one before it.
    fireEvent.click(back());
    await waitFor(() => expect(box()).toBeNull());
    await settle();
    fireEvent.click(back());
    await fileIsThere("f-notes-1");
  });

  it("opens as the note it is where its drive has not got it, and Back leads to the open file", async () => {
    ipc.list.mockResolvedValue({ path: "notes/journal", collection: null, entries: [] });
    bodies.set("journal", "# 2026-12-28\n");
    await onTheMap();
    await openFile("f-notes-1");
    await journal();
    await noteIsThere("# 2026-12-28\n");
    fireEvent.click(back());
    await fileIsThere("f-notes-1");
  });
});

describe("over the stone of the very folder they stand on", () => {
  const river = () => document.querySelector<HTMLElement>('[data-place="river"]')?.dataset.stone;
  const NOTES_LINK = nodeLink("tgdrive", RIVER_IDS.notes);

  it.each<[string, () => Promise<unknown>, string]>([
    ["today's journal, made for the first time", journal, "# Today"],
    ["a new note", () => newNote(), ""],
    [
      "a link to a file without a node",
      async () => {
        const bare = { domain: "tgdrive", entryId: "e-plan", path: "wiki/notes/Week plan.md" };
        act(() => {
          landOnRiverNodeNow(NOTES_LINK, { open: true, bare });
        });
      },
      "Text of e-plan.\n",
    ],
  ])("Back leads from %s to the file that was open", async (_, open, words) => {
    // The drive has not got the journal yet, and its folder is the stone of the open file.
    ipc.list.mockResolvedValue({
      path: "notes/journal",
      collection: RIVER_IDS.notes,
      entries: [],
    });
    bodies.set("journal", "# Today");
    await onTheMap();
    await openFile("f-notes-1");
    expect(river()).toBe(RIVER_IDS.notes);
    await open();
    await waitFor(() => expect(holds()).toBe(words));
    await settle();
    expect(river()).toBe(RIVER_IDS.notes);
    fireEvent.click(back());
    await fileIsThere("f-notes-1");
  });
});

it("one that another note links to can have a conversation beside it", async () => {
  bodies.set("new-1", "Linked.");
  await onTheMap({ FileWorkspace: Beside });
  await act(() => openLinkedNote({ vaultId: "v1", noteId: "new-1" }));
  await noteIsThere("Linked.");
  expect(within(screen.getByTestId("beside")).getByRole("textbox")).toBeInTheDocument();
});

describe("a yes that is old by the time the note is made", () => {
  /** The note is being made: `finish` makes it. */
  async function madeSlowly() {
    let finish = () => {};
    const make = ipc.create.getMockImplementation() as (vault: string) => Promise<unknown>;
    ipc.create.mockImplementation(async (vault: string) => {
      await new Promise<void>((done) => {
        finish = done;
      });
      return make(vault);
    });
    await onTheMap();
    await openFile("f-notes-1");
    write("Mine.");
    await newNote();
    await waitFor(() => expect(question()).not.toBeNull());
    fireEvent.click(screen.getByRole("button", { name: "Discard" }));
    await waitFor(() => expect(ipc.create).toHaveBeenCalledOnce());
    expect(box()?.querySelector(".cm-content")).toHaveTextContent("Mine.");
    return () => act(async () => finish());
  }

  it("does not hold for what is written since: they are asked again, and whoever stays has no note", async () => {
    const finish = await madeSlowly();
    write(" More.");
    fireEvent.input(editor().contentDOM);
    await finish();
    await waitFor(() => expect(question()).not.toBeNull());
    fireEvent.click(screen.getByRole("button", { name: "Keep editing" }));
    await settle(100);
    expect(holds()).toContain("Mine. More.");
    // Nobody came to see it, and nothing is left of it.
    await waitFor(() => expect(bodies.size).toBe(0));
  });

  it("does not hold for another file, which stays where it is", async () => {
    const finish = await madeSlowly();
    act(() => {
      landOnRiverNodeNow(nodeLink("tgdrive", "f-readme"), { open: true });
    });
    await waitFor(() => expect(question()).not.toBeNull());
    fireEvent.click(screen.getByRole("button", { name: "Discard" }));
    await fileIsThere("f-readme");
    const was = editor();
    await finish();
    await settle(200);
    expect(editor()).toBe(was);
    await waitFor(() => expect(bodies.size).toBe(0));
  });

  it("waits for a pen that has come down since, and takes nothing from under it", async () => {
    const finish = await madeSlowly();
    const was = editor();
    fireEvent.pointerDown(was.contentDOM);
    await finish();
    await settle(300);
    expect(editor()).toBe(was);
    fireEvent.pointerUp(was.contentDOM);
    await waitFor(() => expect(holds()).toBe(""));
    expect(bodies.size).toBe(1);
  });

  it("goes for both files at once: Back leads to the one that was left", async () => {
    const finish = await madeSlowly();
    await finish();
    await waitFor(() => expect(holds()).toBe(""));
    await settle();
    fireEvent.click(back());
    await fileIsThere("f-notes-1");
  });
});

describe("a note's place in its drive", () => {
  const open = () => leafDraftsStore.getState().openLeaf;

  it("is known from the start where its drive has it", async () => {
    // The node is not on the map yet. The drive is asked once, and slow from then on.
    ipc.list.mockReset().mockImplementation(() => new Promise(() => {}));
    ipc.list.mockResolvedValueOnce({
      path: "notes",
      collection: null,
      entries: [{ id: "e-old", path: "notes/old-1.md", kind: "file", node: null }],
    });
    bodies.set("old-1", "Old words.");
    await onTheMap();
    await act(async () => tray.tell(recent));
    await waitFor(() => expect(open()?.note?.noteId).toBe("old-1"));
    expect(open()?.entryId).toBe("e-old");
  });

  it("is looked for once its body says where it lies, with no word of the graph", async () => {
    // One that another note links to: nobody knows its path before it is open.
    bodies.set("new-1", "Linked.");
    hasNode = true;
    await onTheMap();
    await act(() => openLinkedNote({ vaultId: "v1", noteId: "new-1" }));
    await noteIsThere("Linked.");
    const was = editor();
    await waitFor(() => expect(open()?.found?.place.id).toBe(NODE));
    expect(open()).toMatchObject({
      entryId: "e-1",
      node: { link: "keeper://d/tgdrive/path/notes/new-1.md" },
    });
    expect(editor()).toBe(was);
  });

  it("is kept by Back and Forward as it was learnt", async () => {
    await onTheMap();
    await newNote();
    await noteIsThere();
    write("Mine.");
    hasNode = true;
    act(() => transport.emit());
    await waitFor(() => expect(open()?.found).toBeDefined());
    await settle();
    fireEvent.click(back());
    await waitFor(() => expect(box()).toBeNull());
    await settle();
    fireEvent.click(forward());
    await waitFor(() =>
      expect(open()).toMatchObject({ entryId: "e-1", note: { noteId: "new-1" } }),
    );
    await noteIsThere("Mine.");
  });
});

it("two quick presses make one note, and it is there", async () => {
  await onTheMap();
  await act(async () => {
    dispatchPaletteAction("notes-new", null);
    dispatchPaletteAction("notes-new", null);
  });
  await noteIsThere();
  await settle(200);
  expect(bodies.size).toBe(1);
  // Pressed again with it open: the empty one goes for the new one.
  await newNote();
  await waitFor(() => expect(ipc.create).toHaveBeenCalledTimes(2));
  await noteIsThere();
  await waitFor(() => expect(bodies.size).toBe(1));
});

it("is led to from under an answer, with the cursor in it", async () => {
  await onTheMap();
  await newNote();
  await noteIsThere();
  write("Mine.");
  const was = editor();
  const search = screen.getByRole("searchbox");
  fireEvent.focus(search);
  act(() => search.focus());
  fireEvent.change(search, { target: { value: "Harbor" } });
  await waitFor(() => expect(document.querySelector("[data-search-answer]")).not.toBeNull());
  fireEvent.blur(search);
  await waitFor(() => expect(box()).toHaveAttribute("inert"));
  await settle();
  let led = false;
  await act(async () => {
    led = await leadToOpenNote({ vaultId: "v1", noteId: "new-1" });
  });
  expect(led).toBe(true);
  await waitFor(() => expect(box()).not.toHaveAttribute("inert"));
  expect(editor()).toBe(was);
  expect(holds()).toBe("Mine.");
});
