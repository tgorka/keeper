/**
 * `LeafViewer` live co-editing integration tests (story 6.6, C6-REQ-14, -15, CV/AD-12):
 * - Automatic live join when server supports live files; shows peers & routes Save through
 *   `files.live_checkpoint` (never `files.put`, no conflict copy).
 * - Suppresses `CHANGED_ON_DISK` / "changed on disk" prompt while live; outside changes (e.g.
 *   agent edits on disk) arrive cleanly via `files.live_follow`.
 * - Hand-over in BOTH directions with unsaved text: ordinary -> live passes kept unsaved draft
 *   into `files.live_join`; live -> ordinary preserves unsaved text on leave.
 * - Unsupported server offers nothing at all.
 * - Passage comments (1.4) and embedded conversation mode (1.5) continue working on live text.
 */
import { EditorView } from "@codemirror/view";
import { open as openFolder } from "@tauri-apps/plugin-dialog";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  UNREADABLE_DELETE_CONFIRM_LABEL,
  UNREADABLE_DELETE_LABEL,
  UNREADABLE_DRAFTS_HEADING,
  UNREADABLE_SAVE_LABEL,
} from "@/components/files/unreadable-drafts";
import { CHANGED_ON_DISK, LeafViewer } from "@/components/graph-journey/leaf-viewer";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type { GraphRiverNodeVm, GraphRiverOutput, ViewNode } from "@/lib/core/gen/operations";
import {
  filesReadonlyGet,
  filesReadonlyText,
  filesUnreadableDraftDelete,
  filesUnreadableDraftSave,
  filesUnreadableDrafts,
} from "@/lib/ipc/client";
import { holdFile, resetKeptTextsForTest, setOffers, untold } from "@/lib/kept-texts";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { leafDraftsStore } from "@/lib/stores/leaf-drafts";
import {
  leafEntryId,
  RIVER_DOMAIN,
  RIVER_IDS,
  riverFrame,
  riverLeafText,
  riverViewNode,
} from "../../../../dev/river-fixture";

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(),
}));

vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  connectionKeep: vi.fn(async () => null),
  connectionOrigin: vi.fn(async () => null),
  filesReadonlyGet: vi.fn(),
  filesReadonlyText: vi.fn(),
  filesRename: vi.fn(),
  filesUnreadableDrafts: vi.fn(async () => []),
  filesUnreadableDraftSave: vi.fn(),
  filesUnreadableDraftDelete: vi.fn(async () => true),
  settingsPublication: vi.fn(async () => null),
  settingsPublish: vi.fn(async () => null),
  journeyHoldClose: vi.fn(async () => {}),
}));

function year(): GraphRiverOutput {
  return riverFrame({
    target: { server: RIVER_DOMAIN.server, domain: RIVER_DOMAIN.domain },
    focus: RIVER_IDS.y2026,
    layout: "journey",
    budget: 9,
    page: 0,
    page_size: 5,
  });
}

function rowNode(id: string): GraphRiverNodeVm {
  const frame = year();
  for (const stone of frame.stones) {
    const row = stone.rows.find((r) => r.node.id === id);
    if (row !== undefined) return row.node;
  }
  throw new Error(`no row ${id}`);
}

beforeEach(() => {
  leafDraftsStore.setState({ drafts: {}, comments: {}, openLeaf: null });
  vi.mocked(filesReadonlyGet).mockImplementation(async () => ({
    name: "roadmap.md",
    media_type: "text/markdown",
    size_bytes: 128,
    fetched: false,
    drive_id: null,
  }));
  vi.mocked(filesReadonlyText).mockImplementation(async (_domain, entryId) => ({
    text: riverLeafText(entryId) ?? "# Initial\n\nBody text.\n",
    truncated: false,
  }));
  vi.mocked(filesUnreadableDrafts).mockReset().mockResolvedValue([]);
  vi.mocked(filesUnreadableDraftSave).mockReset();
  vi.mocked(filesUnreadableDraftDelete).mockReset().mockResolvedValue(true);
  vi.mocked(openFolder).mockReset();
});

afterEach(() => {
  cleanup();
  capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: false });
  resetCoreClientForTest();
});

describe("LeafViewer live co-editing integration", () => {
  it("suppresses changed-on-disk prompt while live, receives outside change via live_follow, and saves via live_checkpoint", async () => {
    const calls: Array<{ op: string; input: unknown }> = [];
    let emitGraph: ((ev: { changed: string[]; more: boolean }) => void) | null = null;
    let emitLive: ((ev: Record<string, unknown>) => void) | null = null;

    const entryId = leafEntryId("f-2026-0");
    const initialText = riverLeafText(entryId) ?? "# Initial\n";
    let serverText = initialText;

    const client = {
      async call(op: string, input: unknown) {
        calls.push({ op, input });
        if (op === "graph.view_node") {
          return riverViewNode(input as ViewNode);
        }
        if (op === "files.live_join") {
          return {
            status: "live",
            role: "editor",
            live_key: `${RIVER_DOMAIN.domain}/${entryId}`,
            text: serverText,
            base_revision: "1",
            dirty: false,
            can_undo: false,
            can_redo: false,
            no_eligible_writer: false,
            link_state: "connected",
            peers: [
              {
                actor_id: "person-marta",
                client_id: "dev-marta",
                display_name: "Marta Kowalska",
                anchor: 0,
                head: 5,
              },
            ],
            doc_version: 1,
            message: null,
          };
        }
        if (op === "files.live_edit") {
          return {
            doc_version: 2,
            last_applied_edit_id: 1,
            accepted: true,
            text: null,
            dirty: true,
            can_undo: true,
            can_redo: false,
            flushed: true,
            outbox_pending: 0,
            refused_code: null,
            message: null,
          };
        }
        if (op === "files.live_checkpoint") {
          return {
            checkpointed: true,
            merged_outside: true,
            base_revision: "2",
            text: serverText,
            doc_version: 3,
            last_applied_edit_id: 1,
            dirty: false,
            no_eligible_writer: false,
            message: null,
          };
        }
        if (op === "files.live_leave") {
          return {
            text: serverText,
            saved_text: serverText,
            dirty: false,
            closed: true,
            message: null,
          };
        }
        if (op === "files.live_presence") {
          return { published: true };
        }
        throw { code: "NOT_FOUND", reason: "unknown_operation", message: "no", retryable: false };
      },
      watch(op: string, _input: unknown, handlers: { onEvent: (ev: unknown) => void }) {
        if (op === "graph.watch") {
          emitGraph = handlers.onEvent as typeof emitGraph;
        } else if (op === "files.live_follow") {
          emitLive = handlers.onEvent as typeof emitLive;
        }
        return { started: Promise.resolve(), stop() {} };
      },
      describe: () => Promise.reject(new Error("unused")),
    };
    resetCoreClientForTest(client as unknown as CoreClient);

    const onPutInChat = vi.fn(async () => true);
    const frame = year();
    render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={rowNode("f-2026-0")}
        path={frame.path}
        embedded
        onPutCommentsInChat={onPutInChat}
        onClose={() => {}}
        onJump={() => {}}
      />,
    );

    // Wait for live peer chip from directory.
    await waitFor(() => {
      expect(screen.getByTestId("live-peer-chip").textContent).toBe("Marta Kowalska");
    });

    // Simulate an agent editing the file on disk while live: graph.watch fires AND
    // filesReadonlyText would return different bytes. While live, NO "changed on disk" banner!
    vi.mocked(filesReadonlyText).mockResolvedValueOnce({
      text: `${initialText}\n[agent edit on disk]`,
      truncated: false,
    });
    await act(async () => {
      emitGraph?.({ changed: ["f-2026-0"], more: false });
    });
    expect(screen.queryByText(CHANGED_ON_DISK)).toBeNull();
    expect(screen.queryByTestId("unsaved-both-texts")).toBeNull();

    // Instead, the merged outside change arrives smoothly through `files.live_follow`!
    serverText = `${initialText}\n[merged by server]`;
    await act(async () => {
      emitLive?.({
        kind: "sync",
        entry_id: entryId,
        doc_version: 2,
        last_applied_edit_id: 0,
        text: serverText,
        base_revision: "2",
        dirty: true,
        role: "editor",
        can_undo: false,
        can_redo: false,
        no_eligible_writer: false,
        link_state: "connected",
        outbox_pending: 0,
        peers: [
          {
            actor_id: "person-marta",
            client_id: "dev-marta",
            display_name: "Marta Kowalska",
            anchor: 0,
            head: 5,
          },
        ],
        refused_code: null,
        message: null,
      });
    });

    // Save routes through `files.live_checkpoint` (NOT `files.put`!).
    const saveBtn = screen.getByRole("button", { name: "Save" });
    expect(saveBtn.hasAttribute("disabled")).toBe(false);
    await act(async () => {
      fireEvent.click(saveBtn);
    });
    await waitFor(() => {
      expect(calls.some((c) => c.op === "files.live_checkpoint")).toBe(true);
    });
    expect(calls.some((c) => c.op === "files.put")).toBe(false);

    // Passage comments panel (1.4) remains available while live & embedded beside conversation (1.5).
    const commentsBtn = screen.getByRole("button", { name: /^Comments/ });
    await act(async () => {
      fireEvent.click(commentsBtn);
    });
    await waitFor(() => {
      expect(screen.getByText(/No comments yet|Comments/)).not.toBeNull();
    });
  });

  it("hands over unsaved text in BOTH directions (ordinary -> live and live -> ordinary)", async () => {
    const entryId = leafEntryId("f-2026-0");
    const baseText = riverLeafText(entryId) ?? "# Base";
    const keptUnsaved = `${baseText}\n[unsaved before live]`;

    // Pre-populate kept unsaved draft before opening (ordinary -> live hand-over).
    const held = holdFile(RIVER_DOMAIN.domain, entryId, "f-2026-0", "roadmap.md");
    held.wrote = true;
    held.write(keptUnsaved, baseText);

    let capturedJoinInput: unknown = null;
    let leaveCalled = false;
    const mergedText = `${keptUnsaved}\n[peer edit]`;

    const client = {
      async call(op: string, input: unknown) {
        if (op === "graph.view_node") return riverViewNode(input as ViewNode);
        if (op === "files.live_join") {
          capturedJoinInput = input;
          return {
            status: "live",
            role: "editor",
            live_key: `${RIVER_DOMAIN.domain}/${entryId}`,
            text: mergedText,
            base_revision: "1",
            dirty: true,
            can_undo: true,
            can_redo: false,
            no_eligible_writer: false,
            link_state: "connected",
            peers: [],
            doc_version: 2,
            message: null,
          };
        }
        if (op === "files.live_edit") {
          return {
            doc_version: 2,
            last_applied_edit_id: 1,
            accepted: true,
            text: null,
            dirty: true,
            can_undo: true,
            can_redo: false,
            flushed: true,
            outbox_pending: 0,
            refused_code: null,
            message: null,
          };
        }
        if (op === "files.live_leave") {
          leaveCalled = true;
          return {
            text: mergedText,
            saved_text: baseText,
            dirty: true,
            closed: false,
            message: null,
          };
        }
        if (op === "files.live_presence") return { published: true };
        throw { code: "NOT_FOUND", reason: "unknown_operation", message: "no", retryable: false };
      },
      watch: () => ({ started: Promise.resolve(), stop() {} }),
      describe: () => Promise.reject(new Error("unused")),
    };
    resetCoreClientForTest(client as unknown as CoreClient);

    const frame = year();
    const { unmount } = render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={rowNode("f-2026-0")}
        path={frame.path}
        onClose={() => {}}
        onJump={() => {}}
      />,
    );

    // Ordinary -> live passed both `base_text` and `draft_text`!
    await waitFor(() => {
      expect(capturedJoinInput).not.toBeNull();
    });
    expect((capturedJoinInput as { unsaved: unknown }).unsaved).toEqual({
      base_text: baseText,
      draft_text: keptUnsaved,
    });

    // Unmount triggers live -> ordinary hand-over preserving dirty text in `leafDraftsStore`.
    unmount();
    await waitFor(() => {
      expect(leaveCalled).toBe(true);
      expect(leafDraftsStore.getState().getDraft(RIVER_DOMAIN.domain, entryId)?.draft).toBe(
        mergedText,
      );
    });
  });

  it.each([
    {
      status: "too_large",
      role: "none",
      live_key: null,
      text: null,
      why: "with them it is too large",
    },
    {
      status: "read_only",
      role: "reader",
      live_key: "k",
      text: "# Theirs",
      why: "they may only read",
    },
  ])("keeps unsaved text the live file did not take: $why", async ({ why: _, ...answer }) => {
    const entryId = leafEntryId("f-2026-0");
    const baseText = riverLeafText(entryId) ?? "# Base";
    const unsaved = `${baseText}\n[unsaved before live]`;
    const kept = () => leafDraftsStore.getState().getDraft(RIVER_DOMAIN.domain, entryId)?.draft;
    const held = holdFile(RIVER_DOMAIN.domain, entryId, "f-2026-0", "roadmap.md");
    held.wrote = true;
    held.write(unsaved, baseText);
    let joined = false;
    const client = {
      async call(op: string, input: unknown) {
        if (op === "graph.view_node") return riverViewNode(input as ViewNode);
        if (op === "files.live_join") {
          joined = true;
          return {
            ...answer,
            base_revision: "1",
            dirty: false,
            can_undo: false,
            can_redo: false,
            no_eligible_writer: false,
            link_state: "connected",
            peers: [],
            doc_version: 1,
            message: "Not taken.",
          };
        }
        if (op === "files.live_leave") {
          return { text: "# Theirs", saved_text: "# Theirs", dirty: false, closed: false };
        }
        if (op === "files.live_presence") return { published: true };
        throw { code: "NOT_FOUND", reason: "unknown_operation", message: "no", retryable: false };
      },
      watch: () => ({ started: Promise.resolve(), stop() {} }),
      describe: () => Promise.reject(new Error("unused")),
    };
    resetCoreClientForTest(client as unknown as CoreClient);
    const { path } = year();
    const { unmount } = render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={rowNode("f-2026-0")}
        path={path}
        onClose={() => {}}
        onJump={() => {}}
      />,
    );
    await waitFor(() => expect(joined).toBe(true));
    await act(() => new Promise((resolve) => setTimeout(resolve, 100)));
    expect(kept()).toBe(unsaved);
    unmount();
    await act(() => new Promise((resolve) => setTimeout(resolve, 50)));
    expect(kept()).toBe(unsaved);
  });

  it("offers nothing at all when the server does not know live files yet", async () => {
    const client = {
      async call(op: string, input: unknown) {
        if (op === "graph.view_node") return riverViewNode(input as ViewNode);
        if (op === "files.live_join") {
          return {
            status: "unsupported",
            role: "none",
            live_key: null,
            text: null,
            base_revision: null,
            dirty: false,
            can_undo: false,
            can_redo: false,
            no_eligible_writer: false,
            link_state: "connected",
            peers: [],
            doc_version: 0,
            message: null,
          };
        }
        throw { code: "NOT_FOUND", reason: "unknown_operation", message: "no", retryable: false };
      },
      watch: () => ({ started: Promise.resolve(), stop() {} }),
      describe: () => Promise.reject(new Error("unused")),
    };
    resetCoreClientForTest(client as unknown as CoreClient);

    const frame = year();
    render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={rowNode("f-2026-0")}
        path={frame.path}
        onClose={() => {}}
        onJump={() => {}}
      />,
    );

    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Save" })).not.toBeNull();
    });
    expect(screen.queryByTestId("live-status-bar")).toBeNull();
    expect(screen.queryByTestId("live-status-banner")).toBeNull();
  });

  it("joins nothing for a text in a window of its own: keeper's windows share one session of a file", async () => {
    const asked: string[] = [];
    const client = {
      async call(op: string, input: unknown) {
        asked.push(op);
        if (op === "graph.view_node") return riverViewNode(input as never);
        throw { code: "NOT_FOUND", reason: "unknown_operation", message: "no", retryable: false };
      },
      watch: () => ({ started: Promise.resolve(), stop() {} }),
      describe: () => Promise.reject(new Error("unused")),
    };
    resetCoreClientForTest(client as unknown as CoreClient);
    render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={rowNode("f-2026-0")}
        path={year().path}
        standalone
        onClose={() => {}}
        onJump={() => {}}
      />,
    );
    await waitFor(() => expect(filesReadonlyText).toHaveBeenCalled());
    await screen.findByRole("button", { name: "Save" });
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 50));
    });
    expect(asked).toContain("graph.view_node");
    expect(asked).not.toContain("files.live_join");
  });

  it("keeps unsaved text as a draft when leave() fails and allows local editing after role loss (Findings 4 & 5)", async () => {
    const entryId = leafEntryId("f-2026-0");
    const initialText = riverLeafText(entryId) ?? "# Initial\n";
    let emitLive: ((ev: Record<string, unknown>) => void) | null = null;

    const client = {
      async call(op: string, input: unknown) {
        if (op === "graph.view_node") return riverViewNode(input as ViewNode);
        if (op === "files.live_join") {
          return {
            status: "live",
            role: "editor",
            live_key: `${RIVER_DOMAIN.domain}/${entryId}`,
            text: initialText,
            base_revision: "1",
            dirty: false,
            can_undo: false,
            can_redo: false,
            no_eligible_writer: false,
            link_state: "connected",
            peers: [],
            doc_version: 1,
            message: null,
          };
        }
        if (op === "files.live_leave") {
          // Simulate leave() RPC failing (Finding 4)!
          throw new Error("socket closed");
        }
        if (op === "files.live_presence") return { published: true };
        if (op === "files.live_edit") {
          return {
            doc_version: 2,
            last_applied_edit_id: 1,
            accepted: true,
            text: null,
            dirty: true,
            can_undo: true,
            can_redo: false,
            flushed: true,
            outbox_pending: 0,
            refused_code: null,
            message: null,
          };
        }
        throw { code: "NOT_FOUND", reason: "unknown_operation", message: "no", retryable: false };
      },
      watch(op: string, _input: unknown, handlers: { onEvent: (ev: unknown) => void }) {
        if (op === "files.live_follow") {
          emitLive = handlers.onEvent as typeof emitLive;
        }
        return { started: Promise.resolve(), stop() {} };
      },
      describe: () => Promise.reject(new Error("unused")),
    };
    resetCoreClientForTest(client as unknown as CoreClient);

    const frame = year();
    const { unmount } = render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={rowNode("f-2026-0")}
        path={frame.path}
        onClose={() => {}}
        onJump={() => {}}
      />,
    );

    await waitFor(() => {
      expect(emitLive).not.toBeNull();
    });

    // Role is removed mid-edit (`kind: "role_lost"`): user sees plain-English notice explaining
    // they can keep editing/copying as a local draft, AND Save is no longer offered to the drive.
    const editedText = `${initialText}\n[typed before role loss]`;
    await act(async () => {
      emitLive?.({
        kind: "role_lost",
        entry_id: entryId,
        doc_version: 2,
        last_applied_edit_id: 0,
        text: editedText,
        base_revision: "1",
        dirty: true,
        role: "none",
        can_undo: false,
        can_redo: false,
        no_eligible_writer: false,
        link_state: "connected",
        outbox_pending: 0,
        peers: [],
        refused_code: "files_live.not_editor",
        message:
          "You no longer have permission to edit this file. You can keep editing or copying your text here — it stays as a local draft and will not sync to the drive.",
      });
    });

    await waitFor(() => {
      expect(screen.getByRole("alert").textContent).toContain("local draft");
    });

    // Even when `files.live_leave` throws on unmount, unsaved text is preserved in `leafDraftsStore`!
    unmount();
    await waitFor(() => {
      expect(leafDraftsStore.getState().getDraft(RIVER_DOMAIN.domain, entryId)?.draft).toBe(
        editedText,
      );
    });
  });

  it("preserves letters typed while files.live_join is still in flight (Finding 3)", async () => {
    const entryId = leafEntryId("f-2026-0");
    const initialText = riverLeafText(entryId) ?? "# Initial\n";
    let resolveJoin: ((value: unknown) => void) | null = null;
    const editCalls: Array<Record<string, unknown>> = [];

    const client = {
      async call(op: string, input: unknown) {
        if (op === "graph.view_node") return riverViewNode(input as ViewNode);
        if (op === "files.live_join") {
          return new Promise((resolve) => {
            resolveJoin = resolve;
          });
        }
        if (op === "files.live_edit") {
          editCalls.push(input as Record<string, unknown>);
          return {
            doc_version: 2,
            last_applied_edit_id: (input as { client_edit_id: number }).client_edit_id,
            accepted: true,
            text: null,
            dirty: true,
            can_undo: true,
            can_redo: false,
            flushed: true,
            outbox_pending: 0,
            refused_code: null,
            message: null,
          };
        }
        if (op === "files.live_leave") {
          return {
            text: initialText,
            saved_text: initialText,
            dirty: false,
            closed: true,
            message: null,
          };
        }
        if (op === "files.live_presence") return { published: true };
        throw { code: "NOT_FOUND", reason: "unknown_operation", message: "no", retryable: false };
      },
      watch: () => ({ started: Promise.resolve(), stop() {} }),
      describe: () => Promise.reject(new Error("unused")),
    };
    resetCoreClientForTest(client as unknown as CoreClient);

    const frame = year();
    render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={rowNode("f-2026-0")}
        path={frame.path}
        onClose={() => {}}
        onJump={() => {}}
      />,
    );

    // Wait until `files.live_join` has started (and is still pending) AND the editor is mounted.
    await waitFor(() => {
      expect(resolveJoin).not.toBeNull();
      expect(document.querySelector(".cm-editor")).not.toBeNull();
    });
    const cmEditor = document.querySelector<HTMLElement>(".cm-editor");

    // User edits the document WHILE `files.live_join` is still in flight!
    const cmView = cmEditor ? EditorView.findFromDOM(cmEditor) : null;
    expect(cmView).not.toBeNull();
    await act(async () => {
      cmView?.dispatch({ changes: { from: 0, to: 0, insert: "TypedDuringJoin: " } });
    });
    expect(cmView?.state.doc.toString()).toContain("TypedDuringJoin: ");

    // Now `files.live_join` resolves with server text that ALSO has a peer edit at the end!
    const serverJoinText = `${initialText}\n[peer before join]`;
    await act(async () => {
      resolveJoin?.({
        status: "live",
        role: "editor",
        live_key: `${RIVER_DOMAIN.domain}/${entryId}`,
        text: serverJoinText,
        base_revision: "1",
        dirty: true,
        can_undo: false,
        can_redo: false,
        no_eligible_writer: false,
        link_state: "connected",
        peers: [],
        doc_version: 1,
        message: null,
      });
    });

    // Both the letters typed during join AND the peer's text from join MUST survive, and the
    // typed letters must be sent to the core via `files.live_edit`!
    await waitFor(() => {
      expect(editCalls.length).toBeGreaterThan(0);
      const liveEditor = document.querySelector<HTMLElement>(".cm-editor");
      const liveView = liveEditor ? EditorView.findFromDOM(liveEditor) : null;
      expect(liveView?.state.doc.toString()).toContain("TypedDuringJoin: ");
      expect(liveView?.state.doc.toString()).toContain("[peer before join]");
    });
    expect(JSON.stringify(editCalls[0])).toContain("TypedDuringJoin: ");
  });

  it("prefers local edits after role loss on visibilitychange and dirty leave (Blocker 6a)", async () => {
    resetKeptTextsForTest();
    setOffers({ turn: 3, texts: [] });
    const entryId = leafEntryId("f-2026-0");
    const initialText = riverLeafText(entryId) ?? "# Initial\n";
    const liveBeforeLoss = `${initialText}\n[live before role loss]`;
    let emitLive: ((ev: Record<string, unknown>) => void) | null = null;

    const client = {
      async call(op: string, input: unknown) {
        if (op === "graph.view_node") return riverViewNode(input as ViewNode);
        if (op === "files.live_join") {
          return {
            status: "live",
            role: "editor",
            live_key: `${RIVER_DOMAIN.domain}/${entryId}`,
            text: liveBeforeLoss,
            base_revision: "1",
            dirty: true,
            can_undo: true,
            can_redo: false,
            no_eligible_writer: false,
            link_state: "connected",
            peers: [],
            doc_version: 2,
            message: null,
          };
        }
        if (op === "files.live_leave") {
          // Live session still only knows `liveBeforeLoss` (dirty=true), NOT the post-role-loss local words!
          return {
            text: liveBeforeLoss,
            saved_text: initialText,
            dirty: true,
            closed: false,
            message: null,
          };
        }
        if (op === "files.live_presence") return { published: true };
        throw { code: "NOT_FOUND", reason: "unknown_operation", message: "no", retryable: false };
      },
      watch(op: string, _input: unknown, handlers: { onEvent: (ev: unknown) => void }) {
        if (op === "files.live_follow") emitLive = handlers.onEvent as typeof emitLive;
        return { started: Promise.resolve(), stop() {} };
      },
      describe: () => Promise.reject(new Error("unused")),
    };
    resetCoreClientForTest(client as unknown as CoreClient);

    const { unmount } = render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={rowNode("f-2026-0")}
        path={year().path}
        onClose={() => {}}
        onJump={() => {}}
      />,
    );
    await waitFor(() => expect(emitLive).not.toBeNull());

    // Role is lost while live text is dirty.
    await act(async () => {
      emitLive?.({
        kind: "role_lost",
        entry_id: entryId,
        doc_version: 2,
        last_applied_edit_id: 0,
        text: liveBeforeLoss,
        base_revision: "1",
        dirty: true,
        role: "none",
        can_undo: false,
        can_redo: false,
        no_eligible_writer: false,
        link_state: "connected",
        outbox_pending: 0,
        peers: [],
        refused_code: "files_live.not_editor",
        message: "You no longer have permission to edit this file.",
      });
    });
    await waitFor(() => expect(screen.getByRole("alert")).not.toBeNull());

    // User types additional local words after role loss (`bridge == null`).
    const cmEditor = document.querySelector<HTMLElement>(".cm-editor");
    const cmView = cmEditor ? EditorView.findFromDOM(cmEditor) : null;
    expect(cmView).not.toBeNull();
    await act(async () => {
      cmView?.dispatch({ changes: { from: 0, to: 0, insert: "LOCAL_AFTER_LOSS: " } });
    });
    const expectedLocal = `LOCAL_AFTER_LOSS: ${liveBeforeLoss}`;
    await waitFor(() =>
      expect(untold()[0]?.texts).toContainEqual(expect.objectContaining({ text: expectedLocal })),
    );

    // Hiding the window (`persistAndFlush`) must NOT overwrite durable recovery with older `s.viewText()`.
    Object.defineProperty(document, "visibilityState", { value: "hidden", configurable: true });
    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    Object.defineProperty(document, "visibilityState", { value: "visible", configurable: true });
    expect(untold()[0]?.texts).toContainEqual(expect.objectContaining({ text: expectedLocal }));

    // Unmounting (`leave()` returning dirty older text) must NOT overwrite durable recovery either!
    unmount();
    await waitFor(() => {
      expect(leafDraftsStore.getState().getDraft(RIVER_DOMAIN.domain, entryId)?.draft).toBe(
        expectedLocal,
      );
      expect(untold()[0]?.texts).toContainEqual(expect.objectContaining({ text: expectedLocal }));
    });
  });

  it("does not mark saved or navigate when live_checkpoint answers dirty=true, checkpointed=false (Blocker 6b)", async () => {
    resetKeptTextsForTest();
    setOffers({ turn: 3, texts: [] });
    const entryId = leafEntryId("f-2026-0");
    const initialText = riverLeafText(entryId) ?? "# Initial\n";
    const editedText = `UNCHECKPOINTED: ${initialText}`;
    const onClose = vi.fn();

    const client = {
      async call(op: string, input: unknown) {
        if (op === "graph.view_node") return riverViewNode(input as ViewNode);
        if (op === "files.live_join") {
          return {
            status: "live",
            role: "editor",
            live_key: `${RIVER_DOMAIN.domain}/${entryId}`,
            text: initialText,
            base_revision: "1",
            dirty: false,
            can_undo: false,
            can_redo: false,
            no_eligible_writer: false,
            link_state: "connected",
            peers: [],
            doc_version: 1,
            message: null,
          };
        }
        if (op === "files.live_edit") {
          return {
            doc_version: 2,
            last_applied_edit_id: (input as { client_edit_id: number }).client_edit_id,
            accepted: true,
            text: editedText,
            dirty: true,
            can_undo: true,
            can_redo: false,
            flushed: false,
            outbox_pending: 1,
            refused_code: null,
            message: null,
          };
        }
        if (op === "files.live_checkpoint") {
          // Server could not checkpoint local edits yet: text === viewText, but dirty=true & checkpointed=false!
          return {
            checkpointed: false,
            merged_outside: false,
            base_revision: "1",
            text: editedText,
            doc_version: 2,
            last_applied_edit_id: 1,
            dirty: true,
            no_eligible_writer: false,
            message: "Changes have not reached the drive yet.",
          };
        }
        if (op === "files.live_leave") {
          return {
            text: editedText,
            saved_text: initialText,
            dirty: true,
            closed: false,
            message: null,
          };
        }
        if (op === "files.live_presence") return { published: true };
        throw { code: "NOT_FOUND", reason: "unknown_operation", message: "no", retryable: false };
      },
      watch: () => ({ started: Promise.resolve(), stop() {} }),
      describe: () => Promise.reject(new Error("unused")),
    };
    resetCoreClientForTest(client as unknown as CoreClient);

    render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={rowNode("f-2026-0")}
        path={year().path}
        onClose={onClose}
        onJump={() => {}}
      />,
    );
    await waitFor(() => expect(document.querySelector(".cm-editor")).not.toBeNull());
    const cmView = EditorView.findFromDOM(document.querySelector(".cm-editor") as HTMLElement);
    await act(async () => {
      cmView?.dispatch({ changes: { from: 0, to: 0, insert: "UNCHECKPOINTED: " } });
    });
    // Try closing -> prompts Save & continue -> click Save & continue.
    fireEvent.click(screen.getByRole("button", { name: "Close viewer" }));
    const saveAndContinue = await screen.findByRole("button", { name: "Save & continue" });
    await act(async () => {
      fireEvent.click(saveAndContinue);
    });
    await waitFor(() =>
      expect(screen.getByRole("alert")).toHaveTextContent(
        "Changes have not reached the drive yet.",
      ),
    );
    expect(onClose).not.toHaveBeenCalled();
    expect(untold()[0]?.ended ?? []).toEqual([]);
    expect(untold()[0]?.texts).toContainEqual(expect.objectContaining({ text: editedText }));
  });

  it.each([
    false,
    true,
  ])("preserves post-role-loss local typing when an in-flight checkpoint resolves with checkpointed=%s (B6)", async (checkpointed) => {
    resetKeptTextsForTest();
    setOffers({ turn: 3, texts: [] });
    const entryId = leafEntryId("f-2026-0");
    const initialText = riverLeafText(entryId) ?? "# Initial\n";
    const liveBeforeLoss = `${initialText}\n[live before loss]`;
    const onClose = vi.fn();
    let emitLive: ((ev: Record<string, unknown>) => void) | null = null;
    let resolveCheckpoint: ((res: Record<string, unknown>) => void) | null = null;

    const client = {
      async call(op: string, input: unknown) {
        if (op === "graph.view_node") return riverViewNode(input as ViewNode);
        if (op === "files.live_join") {
          return {
            status: "live",
            role: "editor",
            live_key: `${RIVER_DOMAIN.domain}/${entryId}`,
            text: liveBeforeLoss,
            base_revision: "1",
            dirty: true,
            can_undo: true,
            can_redo: false,
            no_eligible_writer: false,
            link_state: "connected",
            peers: [],
            doc_version: 2,
            message: null,
          };
        }
        if (op === "files.live_checkpoint") {
          return await new Promise((resolve) => {
            resolveCheckpoint = resolve;
          });
        }
        if (op === "files.live_leave") {
          return {
            text: liveBeforeLoss,
            saved_text: initialText,
            dirty: true,
            closed: false,
            message: null,
          };
        }
        if (op === "files.live_presence") return { published: true };
        throw { code: "NOT_FOUND", reason: "unknown_operation", message: "no", retryable: false };
      },
      watch(op: string, _input: unknown, handlers: { onEvent: (ev: unknown) => void }) {
        if (op === "files.live_follow") emitLive = handlers.onEvent as typeof emitLive;
        return { started: Promise.resolve(), stop() {} };
      },
      describe: () => Promise.reject(new Error("unused")),
    };
    resetCoreClientForTest(client as unknown as CoreClient);

    render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={rowNode("f-2026-0")}
        path={year().path}
        onClose={onClose}
        onJump={() => {}}
      />,
    );
    await waitFor(() => {
      expect(emitLive).not.toBeNull();
      expect(screen.getByText("Unsaved")).toBeInTheDocument();
    });

    // Start checkpoint via Save & continue.
    fireEvent.click(screen.getByRole("button", { name: "Close viewer" }));
    const saveAndContinue = await screen.findByRole("button", { name: "Save & continue" });
    fireEvent.click(saveAndContinue);
    await waitFor(() => expect(resolveCheckpoint).not.toBeNull());

    // Lose role while checkpoint is still in flight, then type local words after role loss.
    await act(async () => {
      emitLive?.({
        kind: "role_lost",
        entry_id: entryId,
        doc_version: 2,
        last_applied_edit_id: 0,
        text: liveBeforeLoss,
        base_revision: "1",
        dirty: true,
        role: "none",
        can_undo: false,
        can_redo: false,
        no_eligible_writer: false,
        link_state: "connected",
        outbox_pending: 0,
        peers: [],
        refused_code: "files_live.not_editor",
        message: "You no longer have permission to edit this file.",
      });
    });
    await waitFor(() => expect(screen.getByRole("alert")).not.toBeNull());

    const cmView = EditorView.findFromDOM(document.querySelector(".cm-editor") as HTMLElement);
    await act(async () => {
      cmView?.dispatch({ changes: { from: 0, to: 0, insert: "LOCAL_AFTER_LOSS: " } });
    });
    const expectedLocal = `LOCAL_AFTER_LOSS: ${liveBeforeLoss}`;
    await waitFor(() =>
      expect(untold()[0]?.texts).toContainEqual(expect.objectContaining({ text: expectedLocal })),
    );

    // Now resolve the stale in-flight checkpoint with the older pre-loss text.
    await act(async () => {
      resolveCheckpoint?.({
        checkpointed,
        merged_outside: false,
        base_revision: checkpointed ? "2" : "1",
        text: liveBeforeLoss,
        doc_version: 2,
        last_applied_edit_id: 0,
        dirty: !checkpointed,
        no_eligible_writer: false,
        message: checkpointed ? null : "Role lost before checkpoint.",
      });
    });

    // Editor buffer AND durable recovery MUST retain LOCAL_AFTER_LOSS, and viewer MUST NOT close!
    expect(onClose).not.toHaveBeenCalled();
    expect(cmView?.state.doc.toString()).toBe(expectedLocal);
    expect(leafDraftsStore.getState().getDraft(RIVER_DOMAIN.domain, entryId)?.draft).toBe(
      expectedLocal,
    );
    expect(untold()[0]?.texts).toContainEqual(expect.objectContaining({ text: expectedLocal }));
    expect(untold()[0]?.ended ?? []).toEqual([]);
  });

  it("shows a non-blocking banner when opening a live file with an unreadable draft, lets the person save it as is, and deletes it only on confirmation", async () => {
    capabilitiesStore.setState({
      capabilities: { ...DEFAULT_CAPABILITIES, revealInFileManager: true },
      hydrated: true,
    });
    const entryId = leafEntryId("f-2026-0");
    const damaged = {
      id: `${"0123456789abcdef".repeat(4)}-cut.json`,
      domain: RIVER_DOMAIN.domain,
      kind: "draft" as const,
      drive: "notes",
      entryId,
      path: "roadmap.md",
      byteLen: 118,
      size: "118 B",
      sentence:
        "keeper holds words for this file that it cannot read. You can save them as they are and delete them when you no longer need them.",
    };
    vi.mocked(filesUnreadableDrafts).mockResolvedValueOnce([damaged]).mockResolvedValueOnce([]);
    vi.mocked(openFolder).mockResolvedValue("/Users/ana/Saved");
    vi.mocked(filesUnreadableDraftSave).mockResolvedValue({
      path: "/Users/ana/Saved/roadmap.md-unreadable-draft-1234abcd.txt",
      fileName: "roadmap.md-unreadable-draft-1234abcd.txt",
      byteLen: 118,
      sentence:
        "Saved as roadmap.md-unreadable-draft-1234abcd.txt (118 B). The copy in keeper stays until you delete it.",
    });

    const client = {
      async call(op: string, input: unknown) {
        if (op === "graph.view_node") return riverViewNode(input as ViewNode);
        if (op === "files.live_join") {
          return {
            status: "live",
            role: "editor",
            live_key: `${RIVER_DOMAIN.domain}/${entryId}`,
            text: "# Roadmap\n",
            base_revision: "1",
            dirty: false,
            can_undo: false,
            can_redo: false,
            no_eligible_writer: false,
            link_state: "connected",
            peers: [],
            doc_version: 1,
            message: null,
          };
        }
        if (op === "files.live_leave") {
          return {
            text: "# Roadmap\n",
            saved_text: "# Roadmap\n",
            dirty: false,
            closed: true,
            message: null,
          };
        }
        if (op === "files.live_presence") return { ok: true };
        return {};
      },
      watch: () => ({ started: Promise.resolve(), stop() {} }),
      describe: async () => ({}),
    } as unknown as CoreClient;
    resetCoreClientForTest(client);

    const node = rowNode("f-2026-0");
    render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={node}
        path={[node]}
        onClose={vi.fn()}
        onJump={vi.fn()}
      />,
    );

    const banner = await screen.findByRole("region", { name: UNREADABLE_DRAFTS_HEADING });
    expect(banner).toHaveTextContent(damaged.sentence);
    expect(filesUnreadableDraftDelete).not.toHaveBeenCalled();

    // Save as is: exports verbatim and keeps the banner/draft intact.
    fireEvent.click(screen.getByRole("button", { name: `${UNREADABLE_SAVE_LABEL}: roadmap.md` }));
    await waitFor(() =>
      expect(filesUnreadableDraftSave).toHaveBeenCalledWith(
        RIVER_DOMAIN.domain,
        damaged.id,
        "/Users/ana/Saved",
      ),
    );
    expect(banner).toHaveTextContent("The copy in keeper stays until you delete it.");
    expect(filesUnreadableDraftDelete).not.toHaveBeenCalled();

    // Explicit delete removes the damaged draft and clears the banner.
    fireEvent.click(screen.getByRole("button", { name: `${UNREADABLE_DELETE_LABEL}: roadmap.md` }));
    fireEvent.click(
      screen.getByRole("button", { name: `${UNREADABLE_DELETE_CONFIRM_LABEL}: roadmap.md` }),
    );
    await waitFor(() =>
      expect(filesUnreadableDraftDelete).toHaveBeenCalledWith(RIVER_DOMAIN.domain, damaged.id),
    );
    await waitFor(() =>
      expect(screen.queryByRole("region", { name: UNREADABLE_DRAFTS_HEADING })).toBeNull(),
    );
  });
});
