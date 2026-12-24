/**
 * Passage comments in `LeafViewer` (epic-open-and-read, story 1.4, CV/AD-9; C1-REQ-13..15, INV-2).
 *
 * Proves:
 * - two comments on an HTML page (inside its shadow root) arrive as one unsent draft through
 *   `companion_open` with file link, both quotes, and short selector paths;
 * - selections in Source and Markdown Preview produce comments with 1-based line anchors;
 * - nothing is sent, the file itself is never changed (Save stays disabled, `files.put` uncalled),
 *   and comments are cleared only once `companion_open` answers `true`;
 * - unsaved comments survive switching primary views (`leafDraftsStore`);
 * - story 1.5 can supply `onPutCommentsInChat` (one function taking the finished draft) or
 *   `commentThreadId` for `companion_open { threadId, prompt }`;
 * - comments code is loaded lazily (no static runtime import in `leaf-viewer.tsx`).
 */
import { readFileSync } from "node:fs";
import path from "node:path";
import { EditorView } from "@codemirror/view";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { writeCookie } from "@/components/ui/cookie-writer";
import { TEXT_RUN_ATTR } from "@/components/viewers/html-view";
import { HTML_PANE_TESTID } from "@/components/viewers/raw-rendered-view";
import { type CoreClient, createCoreClient, resetCoreClientForTest } from "@/lib/core";
import type { GraphRiverNodeVm, ViewNode } from "@/lib/core/gen/operations";
import {
  companionOpen,
  connectionKeep,
  connectionOrigin,
  filesReadonlyGet,
  filesReadonlyText,
  journeyOpenWindow,
} from "@/lib/ipc/client";
import { leafDraftsStore, resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";
import { primaryViewStore, RIVER_VIEW, usePrimaryView } from "@/lib/stores/primary-view";
import {
  leafEntryId,
  RIVER_DOMAIN,
  RIVER_IDS,
  riverFrame,
  riverLeafText,
  riverViewNode,
} from "../../../dev/river-fixture";
import { riverTransport } from "../../../dev/river-transport";
import { LeafViewer } from "./leaf-viewer";
import RiverView from "./river-view";
import type { JourneyShell } from "./shell-port";

vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  companionOpen: vi.fn(async () => true),
  connectionKeep: vi.fn(async () => null),
  connectionOrigin: vi.fn(async () => null),
  filesReadonlyGet: vi.fn(),
  filesReadonlyText: vi.fn(),
  journeyOpenWindow: vi.fn(async () => "opened"),
  settingsPublication: vi.fn(async () => null),
  settingsPublish: vi.fn(async () => null),
  journeyHoldClose: vi.fn(async () => {}),
}));

let putCalls: unknown[] = [];

function setupClient() {
  putCalls = [];
  const client = {
    async call(operation: string, input: unknown) {
      if (operation === "graph.view_node") return riverViewNode(input as ViewNode);
      if (operation === "files.put") {
        putCalls.push(input);
        return { outcome: "accepted", entry_id: "e-put" };
      }
      throw { code: "NOT_FOUND", reason: "unknown_operation", message: "no", retryable: false };
    },
    watch: () => ({ started: Promise.resolve(), stop() {} }),
    describe: () => Promise.reject(new Error("not in this test")),
  };
  resetCoreClientForTest(client as unknown as CoreClient);
}

function yearFrame() {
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
  const frame = yearFrame();
  for (const stone of frame.stones) {
    const row = stone.rows.find((r) => r.node.id === id);
    if (row !== undefined) return row.node;
  }
  throw new Error(`no row ${id}`);
}

async function findHtmlPane(): Promise<HTMLElement> {
  const pane = await screen.findByTestId(HTML_PANE_TESTID);
  await waitFor(() => expect(pane.shadowRoot).not.toBeNull());
  return pane;
}

function selectShadowText(host: HTMLElement, textMatch: string) {
  const root = host.shadowRoot;
  if (root === null) throw new Error("shadowRoot missing");
  const span = Array.from(root.querySelectorAll<HTMLElement>(`[${TEXT_RUN_ATTR}]`)).find((s) =>
    (s.textContent ?? "").includes(textMatch),
  );
  if (span === undefined || span.firstChild === null) {
    throw new Error(`span with "${textMatch}" not found`);
  }
  const textNode = span.firstChild;
  const full = textNode.textContent ?? "";
  const start = full.indexOf(textMatch);
  const range = document.createRange();
  range.setStart(textNode, start);
  range.setEnd(textNode, start + textMatch.length);
  // jsdom's document.getSelection().addRange ignores ShadowRoot ranges; expose the Chromium
  // ShadowRoot.getSelection() API on the open shadow root.
  (root as ShadowRoot & { getSelection?: () => Selection }).getSelection = () =>
    ({
      rangeCount: 1,
      isCollapsed: false,
      getRangeAt: () => range,
    }) as unknown as Selection;
  fireEvent.mouseUp(span);
}

beforeEach(() => {
  resetLeafDraftsForTest();
  primaryViewStore.setState({ view: RIVER_VIEW });
  setupClient();
  vi.mocked(companionOpen).mockReset().mockResolvedValue(true);
  vi.mocked(connectionKeep).mockReset().mockResolvedValue(null);
  vi.mocked(connectionOrigin).mockReset().mockResolvedValue(null);
  vi.mocked(filesReadonlyGet).mockReset().mockResolvedValue(undefined);
  vi.mocked(filesReadonlyText)
    .mockReset()
    .mockImplementation(async (_domain, entryId) => {
      const text = riverLeafText(entryId);
      if (text === null) throw new Error("no text");
      return { text, truncated: false };
    });
  // Reset view mode cookie so HTML opens on Page and Markdown opens on Preview/Note predictably.
  writeCookie("keeper.viewer.mode=; max-age=0; path=/");
});

afterEach(() => {
  document.getSelection()?.removeAllRanges();
  resetLeafDraftsForTest();
  resetCoreClientForTest();
});

describe("LeafViewer passage comments (story 1.4, CV/AD-9)", () => {
  it("collects two comments on an HTML page into one unsent companion_open draft without changing the file", async () => {
    const htmlNode = rowNode("f-2026-1");
    render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={htmlNode}
        path={yearFrame().path}
        onClose={() => {}}
        onJump={() => {}}
      />,
    );

    const htmlPane = await findHtmlPane();

    // 1. Select "Winter light" inside the shadow root and comment via button.
    selectShadowText(htmlPane, "Winter light");
    const commentBtn = await screen.findByRole("button", { name: /Comment on selection/i });
    await waitFor(() => expect(commentBtn).toBeEnabled());
    fireEvent.click(commentBtn);

    const input1 = await screen.findByLabelText("Your comment");
    fireEvent.change(input1, { target: { value: "Shorten this heading." } });
    fireEvent.click(screen.getByRole("button", { name: "Add comment" }));

    // 2. Select "The low sun." inside the shadow root and comment via keyboard shortcut Alt+Shift+C.
    selectShadowText(htmlPane, "The low sun.");
    await waitFor(() =>
      expect(screen.getByRole("button", { name: /Comment on selection/i })).toBeEnabled(),
    );
    fireEvent.keyDown(screen.getByTestId("journey-viewer"), {
      key: "Ç",
      code: "KeyC",
      altKey: true,
      shiftKey: true,
    });

    const input2 = await screen.findByLabelText("Your comment");
    fireEvent.change(input2, { target: { value: "Add the season." } });
    fireEvent.click(screen.getByRole("button", { name: "Add comment" }));

    // Both comments are collected in the list beside the file; the file itself is unchanged.
    const panel = screen.getByTestId("comments-panel");
    expect(within(panel).getByText("Shorten this heading.")).toBeInTheDocument();
    expect(within(panel).getByText("Add the season.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    expect(putCalls).toHaveLength(0);

    // Put in the chat -> one companion_open call with both quotes, file link, and selectors.
    fireEvent.click(within(panel).getByRole("button", { name: "Put in the chat" }));

    await waitFor(() => expect(companionOpen).toHaveBeenCalledTimes(1));
    const arg = vi.mocked(companionOpen).mock.calls[0]?.[0];
    expect(arg).toBeDefined();
    expect(arg?.prompt).toContain(htmlNode.link);
    expect(arg?.prompt).toContain("> Winter light");
    expect(arg?.prompt).toContain("> The low sun.");
    expect(arg?.prompt).toContain("h1");
    expect(arg?.prompt).toContain("p");
    expect(arg?.prompt).toContain("Shorten this heading.");
    expect(arg?.prompt).toContain("Add the season.");

    // Cleared after companion answered `true`; file still untouched.
    await waitFor(() =>
      expect(within(panel).queryByText("Shorten this heading.")).not.toBeInTheDocument(),
    );
    expect(putCalls).toHaveLength(0);
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
  });

  it("takes a comment with a 1-based line from Source and from Markdown Preview", async () => {
    const mdNode = rowNode("f-2026-0");
    render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={mdNode}
        path={yearFrame().path}
        commentThreadId="t-harbor"
        onClose={() => {}}
        onJump={() => {}}
      />,
    );

    // Switch to Markdown Preview tab.
    fireEvent.click(await screen.findByRole("tab", { name: "Preview" }));
    await waitFor(() => expect(document.querySelector(".cm-content")).not.toBeNull());

    const previewCm = document.querySelector(".cm-content") as HTMLElement;
    const previewView = EditorView.findFromDOM(previewCm);
    expect(previewView).not.toBeNull();
    const previewDoc = previewView?.state.doc.toString() ?? "";
    const seawallAt = previewDoc.indexOf("old seawall");
    expect(seawallAt).toBeGreaterThan(0);

    act(() => {
      previewView?.dispatch({ selection: { anchor: seawallAt, head: seawallAt + 11 } });
    });

    const commentBtn = await screen.findByRole("button", { name: /Comment on selection/i });
    await waitFor(() => expect(commentBtn).toBeEnabled());
    fireEvent.click(commentBtn);

    const input1 = await screen.findByLabelText("Your comment");
    fireEvent.change(input1, { target: { value: "Verify pier name." } });
    fireEvent.click(screen.getByRole("button", { name: "Add comment" }));

    // Switch to Source tab and select on line 1.
    fireEvent.click(screen.getByRole("tab", { name: "Source" }));
    const sourceView = await waitFor(() => {
      const cm = document.querySelector(".cm-content") as HTMLElement | null;
      if (cm === null) throw new Error("Source CodeMirror not mounted yet");
      const view = EditorView.findFromDOM(cm);
      if (view === null || view === previewView) throw new Error("Source EditorView not ready");
      return view;
    });
    act(() => {
      sourceView.dispatch({ selection: { anchor: 2, head: 13 } });
    });

    await waitFor(() =>
      expect(screen.getByRole("button", { name: /Comment on selection/i })).toBeEnabled(),
    );
    fireEvent.click(screen.getByRole("button", { name: /Comment on selection/i }));

    const input2 = await screen.findByLabelText("Your comment");
    fireEvent.change(input2, { target: { value: "Capitalize Walk." } });
    fireEvent.click(screen.getByRole("button", { name: "Add comment" }));

    fireEvent.click(screen.getByRole("button", { name: "Put in the chat" }));

    await waitFor(() => expect(companionOpen).toHaveBeenCalledTimes(1));
    const arg = vi.mocked(companionOpen).mock.calls[0]?.[0];
    expect(arg?.threadId).toBe("t-harbor");
    expect(arg?.prompt).toContain("line 3");
    expect(arg?.prompt).toContain("> old seawall");
    expect(arg?.prompt).toContain("line 1");
    expect(arg?.prompt).toContain("> Harbor walk");
  });

  it("keeps comments when companion_open answers false and supports story 1.5's onPutCommentsInChat", async () => {
    vi.mocked(companionOpen).mockResolvedValueOnce(false);
    const htmlNode = rowNode("f-2026-1");
    const dockedPut = vi.fn<(draft: string) => Promise<boolean>>(async () => true);

    const { rerender } = render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={htmlNode}
        path={yearFrame().path}
        onClose={() => {}}
        onJump={() => {}}
      />,
    );

    const htmlPane = await findHtmlPane();
    selectShadowText(htmlPane, "Winter light");
    await waitFor(() =>
      expect(screen.getByRole("button", { name: /Comment on selection/i })).toBeEnabled(),
    );
    fireEvent.click(screen.getByRole("button", { name: /Comment on selection/i }));
    fireEvent.change(await screen.findByLabelText("Your comment"), {
      target: { value: "Keep me if companion fails." },
    });
    fireEvent.click(screen.getByRole("button", { name: "Add comment" }));

    fireEvent.click(screen.getByRole("button", { name: "Put in the chat" }));
    await waitFor(() => expect(companionOpen).toHaveBeenCalledTimes(1));
    expect(await screen.findByRole("alert")).toBeInTheDocument();
    expect(screen.getByText("Keep me if companion fails.")).toBeInTheDocument();

    // Story 1.5 passes its own draft handler instead of companion_open.
    rerender(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={htmlNode}
        path={yearFrame().path}
        onPutCommentsInChat={dockedPut}
        onClose={() => {}}
        onJump={() => {}}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Put in the chat" }));
    await waitFor(() => expect(dockedPut).toHaveBeenCalledTimes(1));
    expect(dockedPut.mock.calls[0]?.[0]).toContain("Keep me if companion fails.");
    await waitFor(() =>
      expect(screen.queryByText("Keep me if companion fails.")).not.toBeInTheDocument(),
    );
  });

  it("preserves unsaved comments across a change of primary view in leafDraftsStore", async () => {
    resetCoreClientForTest(createCoreClient(riverTransport()));

    const testShell: JourneyShell = {
      openWindow: journeyOpenWindow,
      LeafViewer,
    };

    function ViewSwitcher() {
      const view = usePrimaryView();
      return view === RIVER_VIEW ? <RiverView shell={testShell} /> : <div data-testid="other" />;
    }

    render(<ViewSwitcher />);
    // Travel down the fixture river to 2026 just as leaf-drafts.test.tsx does.
    for (const stoneId of [RIVER_IDS.notes, RIVER_IDS.journal, RIVER_IDS.y2026]) {
      const stone = await waitFor(() => {
        const el = document.querySelector<HTMLElement>(`[data-stone="${stoneId}"]`);
        if (el === null) throw new Error(`stone ${stoneId} not drawn`);
        return el;
      });
      fireEvent.click(stone);
    }
    await waitFor(() =>
      expect(
        document.querySelector<HTMLElement>(`[data-stone="${RIVER_IDS.y2026}"]`)?.dataset.place,
      ).toBe("river"),
    );
    const list = await screen.findByRole("list", { name: "2026 entries" });
    const row = await within(list).findByRole("link", { name: /Winter light/i });
    fireEvent.doubleClick(row);

    const htmlPane = await findHtmlPane();
    selectShadowText(htmlPane, "The low sun.");
    await waitFor(() =>
      expect(screen.getByRole("button", { name: /Comment on selection/i })).toBeEnabled(),
    );
    fireEvent.click(screen.getByRole("button", { name: /Comment on selection/i }));
    fireEvent.change(await screen.findByLabelText("Your comment"), {
      target: { value: "Survives switching views." },
    });
    fireEvent.click(screen.getByRole("button", { name: "Add comment" }));

    expect(
      leafDraftsStore.getState().getComments(RIVER_DOMAIN.domain, leafEntryId("f-2026-1")),
    ).toHaveLength(1);

    // Switch primary view away from River (unmounts RiverView and LeafViewer).
    act(() => {
      primaryViewStore.setState({ view: "inbox" });
    });
    expect(screen.getByTestId("other")).toBeInTheDocument();

    // Switch back to River: the open file and its unsaved comment return intact.
    act(() => {
      primaryViewStore.setState({ view: RIVER_VIEW });
    });
    expect(await screen.findByText("Survives switching views.")).toBeInTheDocument();
  });

  it("loads the comments code lazily rather than statically importing it into leaf-viewer.tsx", () => {
    const leafViewerSource = readFileSync(
      path.resolve(import.meta.dirname, "leaf-viewer.tsx"),
      "utf8",
    );
    // Any static value import from viewers/comments would bloat leaf-viewer's 30 KB chunk.
    const staticValueImports = leafViewerSource
      .split("\n")
      .filter((line) => /^\s*import\s+(?!type\b).*viewers\/comments/.test(line));
    expect(staticValueImports).toEqual([]);
  });
});
