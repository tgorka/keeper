/**
 * Unsaved file drafts survive view switches, second files, external changes, and app quit
 * (epic-open-and-read, story 1.3 review; INV-3).
 */
import { EditorView } from "@codemirror/view";
import {
  act,
  fireEvent,
  render,
  renderHook,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import RoomOverRiver, { type RoomHandle } from "@/components/room/room";
import { useQuitting } from "@/hooks/use-quitting";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import {
  filesDelete,
  filesDeletePlan,
  filesReadonlyGet,
  filesReadonlyText,
  filesRename,
  journeyOpenWindow,
  windowUnsavedFilesSet,
} from "@/lib/ipc/client";
import { type Room, useRoom } from "@/lib/room/room";
import { leafDraftsStore, resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";
import { resetOpenFilesPrefForTest } from "@/lib/stores/open-files-pref";
import { primaryViewStore, RIVER_VIEW, usePrimaryView } from "@/lib/stores/primary-view";
import { leafEntryId, RIVER_DOMAIN, RIVER_IDS, riverLeafText } from "../../../dev/river-fixture";
import { riverTransport } from "../../../dev/river-transport";
import { CHANGED_MEANWHILE, LeafViewer } from "./leaf-viewer";
import RiverView from "./river-view";
import type { JourneyShell } from "./shell-port";

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async () => () => {}),
}));

vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  journeyOpenWindow: vi.fn(async () => "opened"),
  filesReadonlyGet: vi.fn(),
  filesReadonlyText: vi.fn(),
  filesRename: vi.fn(),
  filesDeletePlan: vi.fn(),
  filesDelete: vi.fn(),
  connectionOrigin: vi.fn(async () => null),
  settingsPublication: vi.fn(async () => null),
  settingsPublish: vi.fn(async () => null),
  windowUnsavedFilesSet: vi.fn(async () => {}),
}));

const testShell: JourneyShell = {
  openWindow: journeyOpenWindow,
  LeafViewer,
};

const stoneOf = (id: string) => document.querySelector<HTMLElement>(`[data-stone="${id}"]`);

function typeIntoCodeMirror(nextText: string) {
  const cm = document.querySelector(".cm-content") as HTMLElement | null;
  if (cm === null) throw new Error("CodeMirror editor not mounted");
  const view = EditorView.findFromDOM(cm);
  if (view === null) throw new Error("EditorView not found");
  act(() => {
    view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: nextText } });
  });
}

function editorText(): string {
  const cm = document.querySelector(".cm-content") as HTMLElement | null;
  if (cm === null) return "";
  const view = EditorView.findFromDOM(cm);
  return view?.state.doc.toString() ?? "";
}

/** Switches between RiverView and another primary view, unmounting RiverView just as AppShell does. */
function ViewSwitcher() {
  const view = usePrimaryView();
  return view === RIVER_VIEW ? <RiverView shell={testShell} /> : <div data-testid="other-view" />;
}

let fileBodies: Record<string, string>;
let putCalls: unknown[];
let putOutcome: Record<string, unknown>;
let editOutcome: Record<string, unknown>;

function setupDrive() {
  fileBodies = {
    [leafEntryId("f-2026-0")]: riverLeafText("f-2026-0") ?? "# Harbor walk\n",
    [leafEntryId("f-2026-1")]: riverLeafText("f-2026-1") ?? "# Winter light\n",
    [leafEntryId("f-2026-3")]: riverLeafText("f-2026-3") ?? "version = 1\n",
  };
  putCalls = [];
  putOutcome = { outcome: "accepted" };
  editOutcome = { ok: true, kept: false };
  vi.mocked(filesReadonlyGet)
    .mockReset()
    .mockImplementation(async (_domain, entryId) => ({
      name:
        entryId === leafEntryId("f-2026-3")
          ? "jetty-repairs.toml"
          : entryId === leafEntryId("f-2026-1")
            ? "winter-light.md"
            : "harbor-walk.md",
      media_type: entryId === leafEntryId("f-2026-3") ? "application/toml" : "text/markdown",
      size_bytes: 42,
      fetched: false,
      drive_id: null,
    }));
  vi.mocked(filesReadonlyText)
    .mockReset()
    .mockImplementation(async (_domain, entryId) => ({
      text: fileBodies[entryId] ?? "",
      truncated: false,
    }));

  const transport = riverTransport({
    answer(operation, input) {
      if (operation === "files.put") {
        putCalls.push(input);
        const rec = input as { entry?: string };
        return { entry_id: rec.entry ?? leafEntryId("f-2026-3"), ...putOutcome };
      }
      if (operation === "files.drives") return { drives: [{ name: "alpha", root_id: "r-root" }] };
      if (operation === "files.ls") {
        return {
          entries: [
            {
              id: leafEntryId("f-2026-3"),
              drive: "alpha",
              name: "jetty-repairs.toml",
              path: "jetty-repairs.toml",
              kind: "file",
              parent_id: "r-root",
            },
          ],
        };
      }
      if (operation === "graph.edit") return editOutcome;
      return undefined;
    },
  });
  resetCoreClientForTest(createCoreClient(transport));
}

async function openFileFromYear(titlePattern: RegExp) {
  await waitFor(() => expect(stoneOf(RIVER_IDS.notes)).not.toBeNull());
  fireEvent.click(stoneOf(RIVER_IDS.notes) as HTMLElement);
  await waitFor(() => expect(stoneOf(RIVER_IDS.journal)).not.toBeNull());
  fireEvent.click(stoneOf(RIVER_IDS.journal) as HTMLElement);
  await waitFor(() => expect(stoneOf(RIVER_IDS.y2026)).not.toBeNull());
  fireEvent.click(stoneOf(RIVER_IDS.y2026) as HTMLElement);
  await waitFor(() => expect(stoneOf(RIVER_IDS.y2026)?.dataset.place).toBe("river"));
  const list = await screen.findByRole("list", { name: "2026 entries" });
  const row = await within(list).findByRole("link", { name: titlePattern });
  fireEvent.doubleClick(row);
  const workspace = await screen.findByTestId("file-workspace");
  await waitFor(() => expect(document.querySelector(".cm-content")).not.toBeNull());
  return workspace;
}

beforeEach(() => {
  resetLeafDraftsForTest();
  resetOpenFilesPrefForTest();
  primaryViewStore.getState().setView(RIVER_VIEW);
  vi.mocked(windowUnsavedFilesSet).mockReset().mockResolvedValue(undefined);
  setupDrive();
});

afterEach(() => {
  resetCoreClientForTest();
  resetLeafDraftsForTest();
  resetOpenFilesPrefForTest();
  primaryViewStore.getState().setView("inbox");
});

describe("unsaved file drafts survive view switches, second files, and external changes (INV-3)", () => {
  it("keeps typed text across switching primary views and reopens the unsaved file when returning to the river", async () => {
    render(<ViewSwitcher />);
    await openFileFromYear(/Jetty repairs/i);

    typeIntoCodeMirror("version = 2\n# unsaved edit\n");
    expect(screen.getByText("Unsaved")).toBeInTheDocument();

    // Switch primary view away from River (unmounts RiverView and LeafViewer).
    act(() => primaryViewStore.getState().setView("inbox"));
    expect(screen.getByTestId("other-view")).toBeInTheDocument();
    expect(screen.queryByTestId("file-workspace")).toBeNull();

    // Return to River: the unsaved file reopens with the typed text and Unsaved mark.
    act(() => primaryViewStore.getState().setView(RIVER_VIEW));
    const workspace = await screen.findByTestId("file-workspace");
    await waitFor(() => expect(document.querySelector(".cm-content")).not.toBeNull());
    expect(editorText()).toBe("version = 2\n# unsaved edit\n");
    expect(within(workspace).getByText("Unsaved")).toBeInTheDocument();
  });

  it("keeps drafts independently for a second file when switching between files", async () => {
    const fileA = {
      id: "f-2026-3",
      kind: "Resource" as const,
      title: "Jetty repairs",
      priority: "normal" as const,
      link: "keeper://d/alpha/node/f-2026-3",
    };
    const fileB = {
      id: "f-2026-0",
      kind: "Resource" as const,
      title: "Harbor walk",
      priority: "normal" as const,
      link: "keeper://d/alpha/node/f-2026-0",
    };

    // Open file A (TOML, raw editor) and edit it.
    const first = render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={fileA}
        path={[]}
        embedded
        onClose={() => {}}
        onJump={() => {}}
      />,
    );
    await waitFor(() => expect(document.querySelector(".cm-content")).not.toBeNull());
    typeIntoCodeMirror("draft A\n");
    expect(screen.getByText("Unsaved")).toBeInTheDocument();
    first.unmount();

    // Open file B (Markdown — switch to Source to type) and edit it.
    const second = render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={fileB}
        path={[]}
        embedded
        onClose={() => {}}
        onJump={() => {}}
      />,
    );
    const sourceTab = await screen.findByRole("tab", { name: "Source" });
    fireEvent.click(sourceTab);
    await waitFor(() => expect(document.querySelector(".cm-content")).not.toBeNull());
    typeIntoCodeMirror("# Draft B\n");
    expect(screen.getByText("Unsaved")).toBeInTheDocument();
    second.unmount();

    // Reopen file A: draft A is intact and marked Unsaved.
    const third = render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={fileA}
        path={[]}
        embedded
        onClose={() => {}}
        onJump={() => {}}
      />,
    );
    await waitFor(() => expect(document.querySelector(".cm-content")).not.toBeNull());
    expect(editorText()).toBe("draft A\n");
    expect(screen.getByText("Unsaved")).toBeInTheDocument();
    third.unmount();

    // Reopen file B: draft B is also intact and marked Unsaved.
    render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={fileB}
        path={[]}
        embedded
        onClose={() => {}}
        onJump={() => {}}
      />,
    );
    fireEvent.click(await screen.findByRole("tab", { name: "Source" }));
    await waitFor(() => expect(document.querySelector(".cm-content")).not.toBeNull());
    expect(editorText()).toBe("# Draft B\n");
    expect(screen.getByText("Unsaved")).toBeInTheDocument();
  });

  it("keeps the draft unsaved and blocks silent overwrite when the file changed meanwhile", async () => {
    render(<ViewSwitcher />);
    await openFileFromYear(/Jetty repairs/i);

    typeIntoCodeMirror("my local edit\n");
    expect(screen.getByText("Unsaved")).toBeInTheDocument();

    // Leave River, and change the file on the drive while away.
    act(() => primaryViewStore.getState().setView("settings"));
    fileBodies[leafEntryId("f-2026-3")] = "newer text from elsewhere\n";

    // Return to River: kept draft is still shown as Unsaved with the conflict warning.
    act(() => primaryViewStore.getState().setView(RIVER_VIEW));
    await screen.findByTestId("file-workspace");
    await waitFor(() => expect(document.querySelector(".cm-content")).not.toBeNull());
    expect(editorText()).toBe("my local edit\n");
    expect(screen.getByText("Unsaved")).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent(CHANGED_MEANWHILE);

    // First Save refuses to overwrite the newer text silently (no files.put call).
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await act(async () => {});
    expect(putCalls).toHaveLength(0);
    expect(screen.getByText("Unsaved")).toBeInTheDocument();

    // Second explicit Save proceeds (and if the server returns conflict_copy, the draft stays unsaved).
    putOutcome = {
      outcome: "conflict_copy",
      conflict: { name: "crew-card (conflict).toml", entry_id: "e-conf" },
    };
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(putCalls).toHaveLength(1));
    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent(/conflict copy/i));
    expect(screen.getByText("Unsaved")).toBeInTheDocument();
  });

  it("forgets the kept draft on Save, Discard, and Reload", async () => {
    const fileA = {
      id: "f-2026-3",
      kind: "Resource" as const,
      title: "Jetty repairs",
      priority: "normal" as const,
      link: "keeper://d/alpha/node/f-2026-3",
    };

    // 1. Discard forgets the draft.
    const onClose = vi.fn();
    const first = render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={fileA}
        path={[]}
        embedded
        onClose={onClose}
        onJump={() => {}}
      />,
    );
    await waitFor(() => expect(document.querySelector(".cm-content")).not.toBeNull());
    typeIntoCodeMirror("to discard\n");
    fireEvent.click(screen.getByRole("button", { name: "Close viewer" }));
    fireEvent.click(screen.getByRole("button", { name: "Discard" }));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(leafDraftsStore.getState().listDrafts()).toHaveLength(0);
    first.unmount();

    // 2. Reload forgets the draft and shows the file's text.
    const second = render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={fileA}
        path={[]}
        embedded
        onClose={() => {}}
        onJump={() => {}}
      />,
    );
    await waitFor(() => expect(document.querySelector(".cm-content")).not.toBeNull());
    typeIntoCodeMirror("to reload\n");
    fireEvent.contextMenu(screen.getByTestId("journey-viewer"));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Reload file" }));
    fireEvent.click(screen.getByRole("button", { name: "Discard" }));
    await waitFor(() => expect(editorText()).toBe(fileBodies[leafEntryId("f-2026-3")]));
    expect(leafDraftsStore.getState().listDrafts()).toHaveLength(0);

    // 3. Save forgets the draft once accepted.
    typeIntoCodeMirror("saved cleanly\n");
    expect(leafDraftsStore.getState().listDrafts()).toHaveLength(1);
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(leafDraftsStore.getState().listDrafts()).toHaveLength(0));
    second.unmount();
  });

  it("updates draft name on Rename and forgets draft on Delete", async () => {
    vi.mocked(filesRename).mockResolvedValue("renamed-card.toml");
    vi.mocked(filesDeletePlan).mockResolvedValue({
      question: "Delete renamed-card.toml?",
      detail: "This removes the file from alpha.",
      confirm: "Delete",
      refusal: null,
    });
    vi.mocked(filesDelete).mockResolvedValue(undefined);

    const fileA = {
      id: "f-2026-3",
      kind: "Resource" as const,
      title: "Jetty repairs",
      priority: "normal" as const,
      link: "keeper://d/alpha/node/f-2026-3",
    };

    const onClose = vi.fn();
    render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={fileA}
        path={[]}
        embedded
        onClose={onClose}
        onJump={() => {}}
      />,
    );
    await waitFor(() => expect(document.querySelector(".cm-content")).not.toBeNull());
    typeIntoCodeMirror("edited before rename\n");
    expect(leafDraftsStore.getState().listDrafts()[0]?.name).toBe("jetty-repairs.toml");

    // Rename updates the stored draft's name without dropping the unsaved text.
    fireEvent.click(screen.getByRole("button", { name: "Rename file" }));
    const renameDialog = await screen.findByRole("dialog");
    const input = within(renameDialog).getByRole("textbox");
    fireEvent.change(input, { target: { value: "renamed-card.toml" } });
    fireEvent.click(within(renameDialog).getByRole("button", { name: "Rename" }));
    await waitFor(() =>
      expect(leafDraftsStore.getState().listDrafts()[0]?.name).toBe("renamed-card.toml"),
    );
    expect(editorText()).toBe("edited before rename\n");

    // Delete forgets the kept draft.
    fireEvent.click(screen.getByRole("button", { name: "Delete file" }));
    const deleteDialog = await screen.findByRole("dialog");
    fireEvent.click(within(deleteDialog).getByRole("button", { name: "Delete" }));
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(leafDraftsStore.getState().listDrafts()).toHaveLength(0);
  });

  it("reports unsaved file names to Rust for the quit guard and clears them when saved or discarded", async () => {
    renderHook(() => useQuitting());

    act(() => {
      leafDraftsStore.getState().setDraft({
        domain: "alpha",
        entryId: "e-1",
        nodeId: "n-1",
        name: "notes.md",
        draft: "unsaved",
        baseText: "orig",
      });
    });
    await waitFor(() => expect(windowUnsavedFilesSet).toHaveBeenLastCalledWith(["notes.md"]));

    act(() => {
      leafDraftsStore.getState().clearDraft("alpha", "e-1");
    });
    await waitFor(() => expect(windowUnsavedFilesSet).toHaveBeenLastCalledWith([]));
  });

  it("records the resolved locator entryId on openLeaf so Files can match synchronously on Linux and macOS", async () => {
    const fileA = {
      id: "f-2026-0",
      kind: "Resource" as const,
      title: "Harbor walk",
      priority: "normal" as const,
      link: `keeper://d/${RIVER_DOMAIN.domain}/node/f-2026-0`,
    };
    const drive = { server: RIVER_DOMAIN.server, domain: RIVER_DOMAIN.domain, drive: "harbor" };
    leafDraftsStore.getState().setOpenLeaf({
      node: fileA,
      place: { drive, id: fileA.id },
      path: [],
    });

    render(
      <LeafViewer
        domain={drive}
        node={fileA}
        path={[]}
        embedded
        onClose={() => {}}
        onJump={() => {}}
      />,
    );

    await waitFor(() => expect(document.querySelector(".cm-content")).not.toBeNull());
    expect(leafDraftsStore.getState().openLeaf?.entryId).toBe(leafEntryId("f-2026-0"));
  });

  it("updates openLeaf entryId and node id on recreate so leadToOpen matches both", async () => {
    const fileA = {
      id: "f-2026-3",
      kind: "Resource" as const,
      title: "Jetty repairs",
      priority: "normal" as const,
      link: `keeper://d/${RIVER_DOMAIN.domain}/node/f-2026-3`,
    };
    const drive = { server: RIVER_DOMAIN.server, domain: RIVER_DOMAIN.domain, drive: "harbor" };
    leafDraftsStore.getState().setOpenLeaf({
      node: fileA,
      place: { drive, id: fileA.id },
      path: [],
    });

    putOutcome = { outcome: "recreated", recreated: { entry_id: "e-recreated" } };
    editOutcome = { ok: true, kept: false, created_node: "n-recreated" };

    render(
      <LeafViewer
        domain={drive}
        node={fileA}
        path={[]}
        embedded
        onClose={() => {}}
        onJump={() => {}}
      />,
    );

    await waitFor(() => expect(document.querySelector(".cm-content")).not.toBeNull());
    expect(leafDraftsStore.getState().openLeaf?.entryId).toBe(leafEntryId("f-2026-3"));

    typeIntoCodeMirror("version = 2\n");
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(leafDraftsStore.getState().openLeaf?.entryId).toBe("e-recreated"));
    expect(leafDraftsStore.getState().openLeaf?.node.id).toBe("n-recreated");
    expect(leafDraftsStore.getState().openLeaf?.place.id).toBe("f-2026-3");

    // Re-setting openLeaf from the River's original stone reference preserves recreated ids.
    leafDraftsStore.getState().setOpenLeaf({
      node: fileA,
      place: { drive, id: fileA.id },
      path: [],
    });
    expect(leafDraftsStore.getState().openLeaf?.entryId).toBe("e-recreated");
    expect(leafDraftsStore.getState().openLeaf?.node.id).toBe("n-recreated");

    // A room's leadToOpen matches synchronously by recreated entryId, recreated node, or original node.
    let roomRef: Room | null = null;
    function Probe() {
      roomRef = useRoom();
      return null;
    }
    const onLeave = vi.fn();
    const handle = { current: null as RoomHandle | null };
    render(
      <RoomOverRiver
        view="files"
        title="Files"
        face={{ left: 200, top: 120, width: 648, height: 500 }}
        makesWay={false}
        handle={handle}
        onLeave={onLeave}
        onSize={() => {}}
        onNeed={() => {}}
      >
        <Probe />
      </RoomOverRiver>,
    );
    const activeRoom = roomRef as Room | null;
    expect(activeRoom).not.toBeNull();
    expect(activeRoom?.leadToOpen({ domain: drive.domain, entryId: leafEntryId("f-2026-3") })).toBe(
      false,
    );
    expect(activeRoom?.leadToOpen({ domain: drive.domain, entryId: "e-recreated" })).toBe(true);
    expect(activeRoom?.leadToOpen({ domain: drive.domain, node: "n-recreated" })).toBe(true);
    expect(activeRoom?.leadToOpen({ domain: drive.domain, node: "f-2026-3" })).toBe(true);
    expect(onLeave).toHaveBeenCalledTimes(3);
  });
});
