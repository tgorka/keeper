/**
 * Live in-place file refresh in `LeafViewer` (story 1.5, C1-REQ-18):
 * - rendered HTML page, Source, and Markdown refresh in place on `graph.watch` without
 *   flashing a loading state, keep scroll position, and preserve selections outside the change;
 * - unsaved edits of the person are never overwritten: they are told and offered both texts.
 */
import { EditorView } from "@codemirror/view";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { TEXT_RUN_ATTR } from "@/components/viewers/html-view";
import { HTML_PANE_TESTID } from "@/components/viewers/raw-rendered-view";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import {
  connectionOrigin,
  filesReadonlyGet,
  filesReadonlyText,
  settingsPublication,
} from "@/lib/ipc/client";
import { RIVER_DOMAIN, RIVER_IDS, riverFrame } from "../../../dev/river-fixture";
import { riverTransport } from "../../../dev/river-transport";
import { CHANGED_ON_DISK, LeafViewer } from "./leaf-viewer";

vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  connectionOrigin: vi.fn(async () => null),
  filesReadonlyGet: vi.fn(),
  filesReadonlyText: vi.fn(),
  settingsPublication: vi.fn(async () => null),
}));

function yearNode(id: string) {
  const frame = riverFrame({
    target: { server: RIVER_DOMAIN.server, domain: RIVER_DOMAIN.domain },
    focus: RIVER_IDS.y2026,
    layout: "journey",
    budget: 9,
    page: 0,
    page_size: 5,
  });
  for (const stone of frame.stones) {
    const row = stone.rows.find((r) => r.node.id === id);
    if (row !== undefined) return { node: row.node, path: frame.path };
  }
  throw new Error(`no row ${id}`);
}

beforeEach(() => {
  vi.mocked(connectionOrigin).mockReset().mockResolvedValue(null);
  vi.mocked(filesReadonlyGet).mockReset().mockResolvedValue(undefined);
  vi.mocked(settingsPublication).mockReset().mockResolvedValue(null);
});

afterEach(() => {
  resetCoreClientForTest();
});

describe("LeafViewer live in-place file refresh (story 1.5, C1-REQ-18)", () => {
  it("refreshes rendered HTML in place on graph.watch with no loading flash, keeping scroll and untouched selection", async () => {
    const transport = riverTransport();
    resetCoreClientForTest(createCoreClient(transport));

    let htmlText =
      "<h1>Harbor Guide</h1><p>First untouched paragraph stays still.</p><p>Second paragraph version one.</p>";
    vi.mocked(filesReadonlyText).mockImplementation(async () => ({
      text: htmlText,
      truncated: false,
    }));

    const { node, path } = yearNode("f-2026-1");
    render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={node}
        path={path}
        onClose={() => {}}
        onJump={() => {}}
      />,
    );

    const pane = await screen.findByTestId(HTML_PANE_TESTID);
    await waitFor(() =>
      expect(pane.shadowRoot?.textContent).toContain("Second paragraph version one."),
    );

    // Scroll down and select a passage inside the first untouched paragraph.
    pane.scrollTop = 240;
    const runs = Array.from(
      pane.shadowRoot?.querySelectorAll<HTMLElement>(`[${TEXT_RUN_ATTR}]`) ?? [],
    );
    const firstParaSpan = runs.find((el) => el.textContent?.includes("First untouched paragraph"));
    if (!firstParaSpan?.firstChild) throw new Error("expected first paragraph span");
    const firstTextNode = firstParaSpan.firstChild;
    const range = document.createRange();
    range.setStart(firstTextNode, 0);
    range.setEnd(firstTextNode, 15);
    expect(range.toString()).toBe("First untouched");

    // Agent changes ONLY the second paragraph and ticks graph.watch.
    htmlText =
      "<h1>Harbor Guide</h1><p>First untouched paragraph stays still.</p><p>Second paragraph updated by agent.</p>";
    act(() => transport.emit(["f-2026-1"]));

    await waitFor(() =>
      expect(pane.shadowRoot?.textContent).toContain("Second paragraph updated by agent."),
    );
    // No loading flash, scroll preserved, and the untouched span + range stayed live without detaching.
    expect(screen.queryByTestId("journey-viewer-loading")).toBeNull();
    expect(pane.scrollTop).toBe(240);
    expect(firstParaSpan.isConnected).toBe(true);
    expect(firstParaSpan.firstChild).toBe(firstTextNode);
    expect(range.startContainer).toBe(firstTextNode);
    expect(range.startOffset).toBe(0);
    expect(range.endOffset).toBe(15);
    expect(range.toString()).toBe("First untouched");

    // Structural change (agent appends a new paragraph): still keeps scroll position with no flash.
    htmlText =
      "<h1>Harbor Guide</h1><p>First untouched paragraph stays still.</p><p>Second paragraph updated by agent.</p><p>Third paragraph added by agent.</p>";
    act(() => transport.emit(["f-2026-1"]));
    await waitFor(() =>
      expect(pane.shadowRoot?.textContent).toContain("Third paragraph added by agent."),
    );
    expect(screen.queryByTestId("journey-viewer-loading")).toBeNull();
    expect(pane.scrollTop).toBe(240);
  });

  it("refreshes Source view in place preserving scroll position and untouched CodeMirror selection", async () => {
    const transport = riverTransport();
    resetCoreClientForTest(createCoreClient(transport));

    let tomlText = '[jetty]\nname = "North Pier"\nrepairs = "11 Dec"\n';
    vi.mocked(filesReadonlyText).mockImplementation(async () => ({
      text: tomlText,
      truncated: false,
    }));

    const { node, path } = yearNode("f-2026-3");
    render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={node}
        path={path}
        onClose={() => {}}
        onJump={() => {}}
      />,
    );

    let view: EditorView | null = null;
    await waitFor(() => {
      const cm = document.querySelector<HTMLElement>(".cm-editor");
      view = cm ? EditorView.findFromDOM(cm) : null;
      expect(view).not.toBeNull();
    });
    if (view === null) throw new Error("expected CodeMirror EditorView");
    const cmView: EditorView = view;
    // Select `"North Pier"` on line 2 and set scrollTop.
    const from = tomlText.indexOf("North Pier");
    const to = from + "North Pier".length;
    cmView.dispatch({ selection: { anchor: from, head: to } });
    cmView.scrollDOM.scrollTop = 120;

    // Agent updates line 3 only.
    tomlText = '[jetty]\nname = "North Pier"\nrepairs = "24 Dec"\n';
    act(() => transport.emit(["f-2026-3"]));

    await waitFor(() => expect(cmView.state.doc.toString()).toBe(tomlText));
    expect(screen.queryByTestId("journey-viewer-loading")).toBeNull();
    expect(cmView.scrollDOM.scrollTop).toBe(120);
    const selected = cmView.state.sliceDoc(
      cmView.state.selection.main.from,
      cmView.state.selection.main.to,
    );
    expect(selected).toBe("North Pier");
  });

  it("refreshes Markdown view in place preserving scroll position and untouched selection", async () => {
    const transport = riverTransport();
    resetCoreClientForTest(createCoreClient(transport));

    let mdText = "# Harbor walk\n\nFirst line stays untouched.\n\nSecond line v1.\n";
    vi.mocked(filesReadonlyText).mockImplementation(async () => ({
      text: mdText,
      truncated: false,
    }));

    const { node, path } = yearNode("f-2026-0");
    render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={node}
        path={path}
        onClose={() => {}}
        onJump={() => {}}
      />,
    );

    let view: EditorView | null = null;
    await waitFor(() => {
      const cm = document.querySelector<HTMLElement>(".cm-editor");
      view = cm ? EditorView.findFromDOM(cm) : null;
      expect(view).not.toBeNull();
    });
    if (view === null) throw new Error("expected CodeMirror EditorView");
    const cmView: EditorView = view;
    const from = mdText.indexOf("First line");
    const to = from + "First line".length;
    cmView.dispatch({ selection: { anchor: from, head: to } });
    cmView.scrollDOM.scrollTop = 95;

    mdText = "# Harbor walk\n\nFirst line stays untouched.\n\nSecond line v2 from agent.\n";
    act(() => transport.emit(["f-2026-0"]));

    await waitFor(() => expect(cmView.state.doc.toString()).toBe(mdText));
    expect(screen.queryByTestId("journey-viewer-loading")).toBeNull();
    expect(cmView.scrollDOM.scrollTop).toBe(95);
    const selected = cmView.state.sliceDoc(
      cmView.state.selection.main.from,
      cmView.state.selection.main.to,
    );
    expect(selected).toBe("First line");
  });

  it("never overwrites unsaved edits when the file changes externally, tells the person, and offers both texts", async () => {
    const transport = riverTransport();
    resetCoreClientForTest(createCoreClient(transport));

    let diskText = '[jetty]\nrepairs = "11 Dec"\n';
    vi.mocked(filesReadonlyText).mockImplementation(async () => ({
      text: diskText,
      truncated: false,
    }));

    const { node, path } = yearNode("f-2026-3");
    render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={node}
        path={path}
        onClose={() => {}}
        onJump={() => {}}
      />,
    );

    let view: EditorView | null = null;
    await waitFor(() => {
      const cm = document.querySelector<HTMLElement>(".cm-editor");
      view = cm ? EditorView.findFromDOM(cm) : null;
      expect(view).not.toBeNull();
    });
    if (view === null) throw new Error("expected CodeMirror EditorView");
    const cmView: EditorView = view;

    // Person makes an unsaved edit.
    const personEdit = '[jetty]\nrepairs = "My unsaved edit"\n';
    act(() => {
      cmView.dispatch({
        changes: { from: 0, to: cmView.state.doc.length, insert: personEdit },
      });
    });
    await waitFor(() => expect(screen.getByText("Unsaved")).toBeInTheDocument());

    // Agent changes the file on disk while the person has unsaved edits.
    diskText = '[jetty]\nrepairs = "Agent update on disk"\n';
    act(() => transport.emit(["f-2026-3"]));

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(CHANGED_ON_DISK);
    // Person's unsaved edit is NEVER overwritten.
    expect(cmView.state.doc.toString()).toBe(personEdit);

    // Person can inspect both texts side by side.
    fireEvent.click(within(alert).getByRole("button", { name: "Show both texts" }));
    const both = await screen.findByTestId("unsaved-both-texts");
    expect(within(both).getByTestId("unsaved-both-yours")).toHaveTextContent("My unsaved edit");
    expect(within(both).getByTestId("unsaved-both-disk")).toHaveTextContent("Agent update on disk");

    // Choosing "Use the newer file" adopts the disk version and clears the conflict.
    fireEvent.click(within(both).getByRole("button", { name: "Use the newer file" }));
    await waitFor(() => expect(screen.queryByTestId("unsaved-both-texts")).toBeNull());
    await waitFor(() => expect(cmView.state.doc.toString()).toBe(diskText));
    expect(screen.queryByText("Unsaved")).toBeNull();
  });
});
