/**
 * The leaf viewer (journey E02 S4; E02-REQ-33, INV-14) against a fake `CoreClient` answering
 * `graph.view_node` from the fixture drive (`dev/river-fixture.ts`) and the files cache commands
 * stubbed at the IPC client: Markdown rendered, HTML through the inert allowlist (no script, no
 * iframe, no request), PDF in the document viewer, TOML as text; a row with no file, a failed read
 * with Retry and a body that is not text; the breadcrumb from the root to the row; Esc and Back.
 */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { HTML_PANE_TESTID } from "@/components/viewers/raw-rendered-view";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type { GraphRiverNodeVm, GraphRiverOutput, ViewNode } from "@/lib/core/gen/operations";
import { filesReadonlyGet, filesReadonlyText } from "@/lib/ipc/client";
import { UNKNOWN_VIEWER_TESTID } from "@/lib/viewers";
import {
  leafEntryId,
  RIVER_DOMAIN,
  RIVER_IDS,
  riverFrame,
  riverLeafText,
  riverViewNode,
} from "../../../dev/river-fixture";
import { LeafViewer, leafFileName, NO_FILE_SENTENCE, UNREADABLE_SENTENCE } from "./leaf-viewer";

vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  filesReadonlyGet: vi.fn(),
  filesReadonlyText: vi.fn(),
}));

const views: ViewNode[] = [];

function fakeClient() {
  views.length = 0;
  const client = {
    async call(operation: string, input: unknown) {
      if (operation === "graph.view_node") {
        views.push(input as ViewNode);
        return riverViewNode(input as ViewNode);
      }
      throw { code: "NOT_FOUND", reason: "unknown_operation", message: "no", retryable: false };
    },
    watch: () => ({ started: Promise.resolve(), stop() {} }),
    describe: () => Promise.reject(new Error("not in this test")),
  };
  resetCoreClientForTest(client as unknown as CoreClient);
}

/** The frame of 2026 at the falls: its rows are the four records of the matrix. */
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

function open(id: string, handlers: { onClose?: () => void; onJump?: () => void } = {}) {
  const frame = year();
  return render(
    <LeafViewer
      domain={RIVER_DOMAIN}
      node={rowNode(id)}
      path={frame.path}
      onClose={handlers.onClose ?? (() => {})}
      onJump={handlers.onJump ?? (() => {})}
    />,
  );
}

const dialog = () => screen.getByRole("dialog");
const crumbs = () =>
  within(within(dialog()).getByRole("navigation", { name: "Breadcrumb" }))
    .getAllByRole("listitem")
    .map((li) => li.textContent);

let fetchSpy: ReturnType<typeof vi.fn>;

beforeEach(() => {
  fakeClient();
  vi.mocked(filesReadonlyGet).mockReset().mockResolvedValue(undefined);
  vi.mocked(filesReadonlyText)
    .mockReset()
    .mockImplementation(async (_domain, entryId) => {
      const text = riverLeafText(entryId);
      if (text === null) throw new Error("no text");
      return { text, truncated: false };
    });
  fetchSpy = vi.fn(() => Promise.reject(new Error("no network in the viewer")));
  vi.stubGlobal("fetch", fetchSpy);
});

afterEach(() => {
  vi.unstubAllGlobals();
  resetCoreClientForTest();
});

describe("which viewer (E02-REQ-33)", () => {
  it("names the file by its title, else its locator's format", () => {
    expect(leafFileName("Harbor walk", "markdown")).toBe("Harbor walk.md");
    expect(leafFileName("Winter light", "html")).toBe("Winter light.html");
    expect(leafFileName("Pilot station", "pdf")).toBe("Pilot station.pdf");
    expect(leafFileName("Jetty repairs", "toml")).toBe("Jetty repairs.toml");
    expect(leafFileName("Notes", "csv-ish")).toBe("Notes.txt");
    expect(leafFileName("config.yaml", "markdown")).toBe("config.yaml");
  });

  it("renders Markdown in the read-only raw/rendered viewer, with the breadcrumb to the row", async () => {
    open("f-2026-0");
    expect(crumbs()).toEqual(["tgdrive", "Notes", "Journal", "2026", "Harbor walk"]);
    expect(await within(dialog()).findByRole("tab", { name: "Preview" })).toBeInTheDocument();
    expect(within(dialog()).getByRole("tab", { name: "Source" })).toBeInTheDocument();
    expect(within(dialog()).queryByRole("tab", { name: "Note" })).toBeNull();
    expect(within(dialog()).getByText("Harbor walk.md")).toBeInTheDocument();
    expect(views).toEqual([
      { target: { server: RIVER_DOMAIN.server, domain: "tgdrive" }, node: "f-2026-0" },
    ]);
    expect(filesReadonlyGet).toHaveBeenCalledWith("tgdrive", leafEntryId("f-2026-0"));
    expect(filesReadonlyText).toHaveBeenCalledWith("tgdrive", leafEntryId("f-2026-0"));
  });

  it("renders HTML through the inert allowlist: no script, no iframe, no request", async () => {
    const { container } = open("f-2026-1");
    const host = await waitFor(() => {
      const found = container.querySelector<HTMLElement>(`[data-testid="${HTML_PANE_TESTID}"]`);
      expect(found?.shadowRoot?.textContent).toContain("Winter light");
      return found as HTMLElement;
    });
    const root = host.shadowRoot as ShadowRoot;
    expect(root.textContent).toContain("The low sun.");
    expect(root.querySelector("script, iframe, object, embed")).toBeNull();
    expect(document.querySelector("script, iframe")).toBeNull();
    expect(dialog().querySelector("script, iframe")).toBeNull();
    expect(fetchSpy).not.toHaveBeenCalled();
  });

  it("shows a PDF in the document viewer from the cache's URL, reading no text", async () => {
    open("f-2026-2");
    const viewer = await screen.findByTestId("document-viewer");
    expect(viewer.dataset.format).toBe("pdf");
    expect(filesReadonlyGet).toHaveBeenCalledWith("tgdrive", leafEntryId("f-2026-2"));
    expect(filesReadonlyText).not.toHaveBeenCalled();
    expect(within(dialog()).getByText("Pilot station.pdf")).toBeInTheDocument();
  });

  it("shows TOML as text, with no rendered view", async () => {
    open("f-2026-3");
    await waitFor(() =>
      expect(filesReadonlyText).toHaveBeenCalledWith("tgdrive", leafEntryId("f-2026-3")),
    );
    await waitFor(() => expect(within(dialog()).getByText("Jetty repairs.toml")).toBeVisible());
    expect(within(dialog()).queryByRole("tablist")).toBeNull();
    expect(within(dialog()).queryByTestId(UNKNOWN_VIEWER_TESTID)).toBeNull();
  });
});

describe("what a leaf cannot show (E02-REQ-33)", () => {
  it("says a row with no file has none", async () => {
    const frame = year();
    render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={frame.path[frame.path.length - 1]}
        path={frame.path.slice(0, -1)}
        onClose={() => {}}
        onJump={() => {}}
      />,
    );
    expect(await screen.findByText(NO_FILE_SENTENCE)).toBeInTheDocument();
    expect(filesReadonlyGet).not.toHaveBeenCalled();
  });

  it("says a body it could not bring, with Retry that asks again", async () => {
    vi.mocked(filesReadonlyGet).mockRejectedValueOnce({
      code: "internal",
      message: "",
      accountId: null,
      retriable: true,
    });
    open("f-2026-0");
    expect(await screen.findByText(UNREADABLE_SENTENCE)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await within(dialog()).findByRole("tab", { name: "Preview" })).toBeInTheDocument();
    expect(filesReadonlyGet).toHaveBeenCalledTimes(2);
  });

  it("gives a body that is not text, or too large, to the unknown viewer with Rust's sentence", async () => {
    vi.mocked(filesReadonlyText).mockRejectedValueOnce({
      code: "INVALID_ARGUMENT",
      reason: "not_text",
      message: "This file is not text keeper can show here.",
      retryable: false,
    });
    open("f-2026-3");
    expect(await screen.findByTestId(UNKNOWN_VIEWER_TESTID)).toBeInTheDocument();
    expect(screen.getByText("This file is not text keeper can show here.")).toBeInTheDocument();
  });

  it("says a text read that failed otherwise, with Retry", async () => {
    vi.mocked(filesReadonlyText).mockRejectedValueOnce({
      code: "UNAVAILABLE",
      reason: "not_cached",
      message: "keeper could not read this file on this device.",
      retryable: true,
    });
    open("f-2026-3");
    expect(
      await screen.findByText("keeper could not read this file on this device."),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Retry" })).toBeInTheDocument();
  });
});

describe("closing (E02-REQ-34)", () => {
  it("closes on Escape, the close button and Back to river", async () => {
    const onClose = vi.fn();
    open("f-2026-0", { onClose });
    await within(dialog()).findByRole("tab", { name: "Preview" });
    expect(dialog()).toHaveFocus();
    fireEvent.keyDown(dialog(), { key: "Escape" });
    fireEvent.click(screen.getByRole("button", { name: "Close viewer" }));
    fireEvent.click(screen.getByRole("button", { name: /Back to river/ }));
    expect(onClose).toHaveBeenCalledTimes(3);
  });

  it("a crumb closes the viewer and jumps the map there", async () => {
    const onClose = vi.fn();
    const onJump = vi.fn();
    open("f-2026-0", { onClose, onJump });
    await act(async () => {});
    fireEvent.click(within(dialog()).getByRole("button", { name: "Journal" }));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(onJump).toHaveBeenCalledWith(expect.objectContaining({ id: RIVER_IDS.journal }), 3);
  });
});
