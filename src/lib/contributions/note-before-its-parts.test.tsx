/**
 * The first note of a run (all-in-river Epic 3, Story 3.4: E03-REQ-08), with nothing of what shows it loaded before: it is
 * made only once it can be seen, and whoever goes on meanwhile has none. This file loads no part ahead of the press.
 */
import { act, render, screen, waitFor } from "@testing-library/react";
import type { ComponentType } from "react";
import { afterAll, afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import type { NoteBodyBatch } from "@/lib/ipc/client";

const ipc = vi.hoisted(() => ({ create: vi.fn(), open: vi.fn(), close: vi.fn() }));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  filesDriveOf: vi.fn(async () => null),
  graphNodeOfNote: vi.fn(async () => null),
  notesBufferReport: vi.fn(async () => {}),
  notesClose: ipc.close,
  notesCreate: ipc.create,
  notesDiff: vi.fn(async () => null),
  notesOpen: ipc.open,
  notesTagTree: vi.fn(async () => ({ nodes: [] })),
}));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

import { FOLLOW_FILE, OPEN_FILE } from "@/components/graph-journey/pressed";
import RiverView from "@/components/graph-journey/river-view";
import type { NoteInFrameProps } from "@/components/graph-journey/shell-port";
import { resetCoreClientForTest } from "@/lib/core";
import { entryOfOpenNote, newNote, noteAt, onNoteFile } from "@/lib/open-note";
import { resetRequestedPlaceForTest } from "@/lib/places/requested-place";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { homeStore } from "@/lib/stores/home";
import { resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";
import { resetNotesEditorStoreForTest } from "@/lib/stores/notes-editor";
import { notesVaultsStore, resetNotesVaultsStoreForTest } from "@/lib/stores/notes-vaults";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { homeVm } from "@/test/home-vm";
import { withRangeRects } from "@/test/layout";
import { settleNoteEditorBoot } from "@/test/note-editor-boot";
import { goTo, rig, settle, shellWith } from "@/test/river-map-rig";
import { docFixture, placesFixture, placesPort } from "../../../dev/river-places-fixture";

const VAULT = { id: "v1", profileId: "p1", name: "Garden", subfolder: "notes" };
/** The notes on the disk. */
let bodies: Map<string, string>;
let restoreRects: () => void;

beforeAll(() => {
  restoreRects = withRangeRects();
});
afterAll(() => restoreRects());
beforeEach(() => {
  bodies = new Map();
  resetRequestedPlaceForTest();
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
    bodies.set("new", "");
    return { note: { vaultId, id: "new", path: "new.md", title: "Untitled" }, notices: [] };
  });
  ipc.open
    .mockReset()
    .mockImplementation(async (_: string, id: string, tell: (batch: NoteBodyBatch) => void) => {
      const body = { kind: "reset", text: "", frontmatter: "", rev: "r1", path: "new.md" } as const;
      tell({ ...body, cursor: null } as NoteBodyBatch);
      return `sub-${id}`;
    });
  ipc.close
    .mockReset()
    .mockImplementation(async (sub: string, release: { discard: boolean } | null) => {
      const id = sub.slice("sub-".length);
      return release?.discard === true && bodies.get(id) === "" && bodies.delete(id);
    });
});
afterEach(async () => {
  await settleNoteEditorBoot();
  resetRequestedPlaceForTest();
  resetLeafDraftsForTest();
  resetNotesEditorStoreForTest();
  resetCoreClientForTest();
  vi.restoreAllMocks();
});

const box = () => document.querySelector<HTMLElement>(".journey-file-box");
/** The map with the note editor on its way until `comes`. */
async function onTheMap() {
  let comes = () => {};
  const held = new Promise<void>((done) => {
    comes = done;
  });
  const editor = vi.fn(async (): Promise<ComponentType<NoteInFrameProps>> => {
    await held;
    return (await import("./note-in-frame")).default;
  });
  const shell = {
    ...shellWith(placesPort(placesFixture(0), docFixture(0))),
    notes: { editor, entryOf: entryOfOpenNote, onFile: onNoteFile, noteAt },
  };
  rig();
  render(<RiverView shell={shell} />);
  await screen.findByRole("list", { name: "All drives entries" });
  return { comes: () => act(async () => comes()), editor };
}

it("is not made for whoever went on before what shows it had come", async () => {
  expect([FOLLOW_FILE.get(), OPEN_FILE.get()]).toEqual([null, null]);
  const { comes, editor } = await onTheMap();
  await act(() => newNote());
  await waitFor(() => expect(editor).toHaveBeenCalledOnce());
  await settle(100);
  expect(ipc.create).not.toHaveBeenCalled();
  goTo("Messages");
  await screen.findByRole("heading", { name: "Messages" });
  await comes();
  await settle(200);
  expect(ipc.create).not.toHaveBeenCalled();
  expect(box()).toBeNull();
  expect(bodies.size).toBe(0);
});

it("is made once that has come, and the cursor is in it", async () => {
  const { comes } = await onTheMap();
  await act(() => newNote());
  await settle(100);
  await comes();
  await waitFor(() => expect(box()?.querySelector(".cm-content") ?? null).not.toBeNull());
  await waitFor(() => expect(box()?.querySelector(".cm-content")).toHaveFocus());
  expect(ipc.create).toHaveBeenCalledOnce();
});

it("goes again where its editor was closed as soon as it was there", async () => {
  const { comes } = await onTheMap();
  await comes();
  await act(() => newNote());
  await waitFor(() => expect(box()).not.toBeNull());
  act(() => screen.getByRole("button", { name: "Back to list" }).click());
  await waitFor(() => expect(box()).toBeNull());
  await waitFor(() => expect(bodies.size).toBe(0));
});
