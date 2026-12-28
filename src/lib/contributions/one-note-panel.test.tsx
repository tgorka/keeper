/** A note that the map's file frame has open has no second editor in Notes, and whoever presses it there is led to the first (all-in-river Epic 3, Story 3.4). */
import { act, fireEvent, render, renderHook, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

const ipc = vi.hoisted(() => ({ open: vi.fn(), list: vi.fn(), plan: vi.fn() }));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  filesDriveOf: vi.fn(async () => ({ domain: "harbor", drive: "main" })),
  filesReadonlyList: ipc.list,
  graphNodeOfNote: vi.fn(async () => null),
  notesBufferReport: vi.fn(async () => {}),
  notesClose: vi.fn(async () => false),
  notesDeletePlan: ipc.plan,
  notesDiff: vi.fn(async () => null),
  notesOpen: ipc.open,
  notesTagTree: vi.fn(async () => ({ nodes: [] })),
}));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

import { PanelStrip } from "@/components/layout/panel-strip";
import RoomOverRiver, { type RoomHandle } from "@/components/room/room";
import { bareLeaf } from "@/lib/bare-leaf";
import { resetRequestedPlaceForTest, useRequestedNode } from "@/lib/places/requested-place";
import { riverGroundStore } from "@/lib/room/river-state";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { homeStore } from "@/lib/stores/home";
import {
  type KeptOpenLeaf,
  leafDraftsStore,
  resetLeafDraftsForTest,
} from "@/lib/stores/leaf-drafts";
import { resetNotesEditorStoreForTest } from "@/lib/stores/notes-editor";
import { resetNotesListStoreForTest } from "@/lib/stores/notes-list";
import { notesVaultsStore, resetNotesVaultsStoreForTest } from "@/lib/stores/notes-vaults";
import { panelsStore, resetPanelsStoreForTest } from "@/lib/stores/panels";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { homeVm } from "@/test/home-vm";
import { withRangeRects } from "@/test/layout";
import { settleNoteEditorBoot } from "@/test/note-editor-boot";
import { NOTE_ON_THE_MAP_SENTENCE, SHOW_ON_THE_MAP_LABEL } from "./one-note-panel";

const VAULT = { id: "v1", profileId: "p1", name: "Garden", subfolder: "notes" };
const DRIVE = { server: "https://hq.example", domain: "harbor" };
const NOTE = {
  vaultId: "v1",
  noteId: "n1",
  title: "Plan",
  domain: "harbor",
  path: "notes/Plan.md",
};
/** The same file, opened by its node: only its entry tells that it is the note. */
const BY_NODE: KeptOpenLeaf = {
  node: { id: "k-1", kind: "Resource", link: "", priority: "normal", title: "Plan" },
  place: { drive: DRIVE, id: "k-1" },
  path: [],
  entryId: "e-1",
};
const ELSEWHERE: KeptOpenLeaf = {
  ...BY_NODE,
  place: { ...BY_NODE.place, drive: { ...DRIVE, domain: "depot" } },
};
const target = (noteId: string) => ({ kind: "note", vaultId: "v1", noteId }) as const;
const inFrame = (leaf: KeptOpenLeaf | null) => leafDraftsStore.setState({ openLeaf: leaf });
const editor = () => document.querySelector('[data-slot="note-editor-host"]');
/** The map, asked to bring the note before the person: also from under an answer, which no room could. */
const goNode = vi.fn<Parameters<typeof useRequestedNode>[0]>();
const led = (file: object) =>
  expect(goNode).toHaveBeenCalledExactlyOnceWith(
    "",
    undefined,
    true,
    expect.objectContaining(file),
  );
let offMap: () => void;
let restoreRects: () => void;

beforeEach(() => {
  restoreRects = withRangeRects();
  goNode.mockReset().mockResolvedValue(null);
  resetRequestedPlaceForTest();
  capabilitiesStore
    .getState()
    .applySnapshot({ ...DEFAULT_CAPABILITIES, trayIcon: true, notes: true });
  homeStore.getState().applyHome(homeVm());
  primaryViewStore.setState({ view: "notes" });
  offMap = renderHook(() => useRequestedNode(goNode, false)).unmount;
  resetPanelsStoreForTest();
  // The list of Notes shows neither of the two: a search lets none through, or it is not read yet.
  resetNotesListStoreForTest();
  resetNotesVaultsStoreForTest();
  notesVaultsStore.getState().setVaults([VAULT as never]);
  notesVaultsStore.getState().setActiveVaultId("v1");
  riverGroundStore.getState().setMounted(true);
  ipc.open.mockReset().mockImplementation(async (_vault, id: string, tell) => {
    tell({
      kind: "reset",
      text: `Text of ${id}`,
      frontmatter: "",
      rev: "r1",
      path: `${id}.md`,
      cursor: null,
    });
    return `sub-${id}`;
  });
  ipc.plan.mockReset().mockImplementation(async (_vault, id: string) => ({
    path: id === "n1" ? "Plan.md" : "Other.md",
  }));
  ipc.list.mockReset().mockResolvedValue({
    path: "notes",
    collection: null,
    entries: [
      { id: "e-1", path: "notes/Plan.md", kind: "file", node: null },
      { id: "e-2", path: "notes/Other.md", kind: "file", node: null },
    ],
  });
});
afterEach(async () => {
  await settleNoteEditorBoot();
  offMap();
  resetRequestedPlaceForTest();
  riverGroundStore.getState().setMounted(false);
  resetLeafDraftsForTest();
  resetNotesEditorStoreForTest();
  restoreRects();
});

function notesRoom() {
  const handle = { current: null as RoomHandle | null };
  return render(
    <RoomOverRiver
      view="notes"
      title="Notes"
      face={{ left: 200, top: 120, width: 900, height: 500 }}
      makesWay={false}
      handle={handle}
      onLeave={() => {}}
      onSize={() => {}}
      onNeed={() => {}}
    >
      <PanelStrip />
    </RoomOverRiver>,
  );
}
/** A press on its row in the list of Notes. */
const press = (noteId: string) =>
  act(async () => panelsStore.getState().setActiveTarget(target(noteId)));

it("says of a panel that had it where it is, leads there by a press alone, and has it again after", async () => {
  panelsStore.getState().setActiveTarget(target("n1"));
  inFrame(bareLeaf(NOTE, DRIVE));
  notesRoom();
  expect(await screen.findByText(NOTE_ON_THE_MAP_SENTENCE)).toBeInTheDocument();
  expect(editor()).toBeNull();
  expect(ipc.open).not.toHaveBeenCalled();
  // Whoever only opens Notes stays there.
  expect(goNode).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: SHOW_ON_THE_MAP_LABEL }));
  await waitFor(() => led({ noteId: "n1" }));
  act(() => inFrame(null));
  await waitFor(() => expect(editor()).not.toBeNull());
  expect(screen.queryByText(NOTE_ON_THE_MAP_SENTENCE)).toBeNull();
});

it.each<[string, KeptOpenLeaf]>([
  ["as the note it is", bareLeaf(NOTE, DRIVE)],
  ["as a file of the drive", BY_NODE],
])("leads whoever presses it to the frame that has it %s, and opens every other", async (_, leaf) => {
  inFrame(leaf);
  notesRoom();
  await press("n2");
  await waitFor(() => expect(editor()).not.toBeNull());
  expect(goNode).not.toHaveBeenCalled();
  await settleNoteEditorBoot();
  await press("n1");
  await waitFor(() => led({ noteId: "n1" }));
  expect(editor()).toBeNull();
  expect(ipc.open.mock.calls.map(([, id]) => id)).toEqual(["n2"]);
});

it.each<[string, KeptOpenLeaf, boolean, boolean]>([
  ["has its file open by the node", BY_NODE, true, false],
  ["has a file of another drive open", ELSEWHERE, true, true],
  ["has a file open and nobody can say where the note lies", BY_NODE, false, true],
])("of a panel that Notes comes back with, while the frame %s", async (_, leaf, isKnown, opens) => {
  if (!isKnown) ipc.plan.mockRejectedValue(new Error("no such note"));
  panelsStore.getState().setActiveTarget(target("n1"));
  inFrame(leaf);
  notesRoom();
  if (opens) await waitFor(() => expect(editor()).not.toBeNull());
  else {
    expect(await screen.findByText(NOTE_ON_THE_MAP_SENTENCE)).toBeInTheDocument();
    expect(ipc.open).not.toHaveBeenCalled();
  }
  expect(goNode).not.toHaveBeenCalled();
});

it("changes nothing where no map stands under Notes", async () => {
  riverGroundStore.getState().setMounted(false);
  panelsStore.getState().setActiveTarget(target("n1"));
  inFrame(bareLeaf(NOTE, DRIVE));
  notesRoom();
  await waitFor(() => expect(editor()).not.toBeNull());
  expect(ipc.plan).not.toHaveBeenCalled();
});
