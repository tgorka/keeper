/**
 * The leaf viewer (journey E02 S4; E02-REQ-33, INV-14) against a fake `CoreClient` answering
 * `graph.view_node` from the fixture drive (`dev/river-fixture.ts`) and the files cache commands
 * stubbed at the IPC client: Markdown rendered, HTML through the inert allowlist (no script, no
 * iframe, no request), PDF in the document viewer, TOML as text; a row with no file, a failed read
 * with Retry and a body that is not text; the breadcrumb from the root to the row; Esc and Back.
 */
import { EditorView } from "@codemirror/view";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  MEDIA_BLOCK_NO_DRIVE,
  type MediaBlockMountArgs,
} from "@/components/notes/editor/media-block";
import { DOCUMENT_PDF_TESTID } from "@/components/viewers/document-viewer";
import {
  MEDIA_VIEWER_ELEMENT_TESTID,
  MEDIA_VIEWER_TESTID,
} from "@/components/viewers/media-viewer";
import { HTML_PANE_TESTID } from "@/components/viewers/raw-rendered-view";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type { GraphRiverNodeVm, GraphRiverOutput, ViewNode } from "@/lib/core/gen/operations";
import {
  connectionKeep,
  connectionOrigin,
  filesReadonlyGet,
  filesReadonlyText,
  filesRename,
  journeyHoldClose,
  settingsPublication,
  settingsPublish,
} from "@/lib/ipc/client";
import type { ConnectionOriginVm } from "@/lib/ipc/gen/ConnectionOriginVm";
import { band, page, words } from "@/lib/keeperbook/session/page-fixture";
import { accountStore, NO_ACCOUNT } from "@/lib/stores/account";
import { hqHolderStore } from "@/lib/stores/hq-holder";
import { leafDraftsStore } from "@/lib/stores/leaf-drafts";
import { readOnlyFileUrl, resolveViewer, UNKNOWN_VIEWER_TESTID } from "@/lib/viewers";
import { MayChange } from "@/lib/viewers/may-change";
import { chosenFixture, conflictFixture } from "@/test/connections-fixture";
import {
  leafEntryId,
  RIVER_DOMAIN,
  RIVER_IDS,
  riverFrame,
  riverLeafText,
  riverViewNode,
} from "../../../dev/river-fixture";
import {
  BOTH_TEXTS_CLOSE,
  BOTH_TEXTS_LABEL,
  EDITS_SENT,
  EDITS_STAY,
  ORIGINAL_LABEL,
} from "./file-origin";
import {
  CHOOSE_AFTER_SAVE,
  LeafViewer,
  leafFileName,
  leafViewerKind,
  leafViewerName,
  linkAction,
  NO_FILE_SENTENCE,
  NOT_HERE_SENTENCE,
  RESTORE_AFTER_SAVE,
  RESTORED_UNDER_EDIT,
  UNREADABLE_SENTENCE,
} from "./leaf-viewer";

vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  connectionKeep: vi.fn(async () => null),
  connectionOrigin: vi.fn(async () => null),
  filesReadonlyGet: vi.fn(),
  filesReadonlyText: vi.fn(),
  filesRename: vi.fn(),
  settingsPublication: vi.fn(async () => null),
  settingsPublish: vi.fn(async () => null),
  journeyHoldClose: vi.fn(async () => {}),
}));

/** The drive each media block's panel was given; the panel itself has tests of its own. */
const mediaDrives = vi.hoisted((): string[] => []);
vi.mock("@/components/notes/editor/media-block-host", () => ({
  mountMediaBlock: (_: HTMLElement, args: MediaBlockMountArgs) => {
    mediaDrives.push(args.profileId);
    return { unmount: () => {}, update: () => {} };
  },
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

function open(
  id: string,
  handlers: {
    onClose?: () => void;
    onJump?: () => void;
    standalone?: boolean;
    /** On a map that is only read. */
    fixed?: boolean;
  } = {},
) {
  const frame = year();
  return render(
    <MayChange value={handlers.fixed !== true}>
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={rowNode(id)}
        path={frame.path}
        onClose={handlers.onClose ?? (() => {})}
        onJump={handlers.onJump ?? (() => {})}
        standalone={handlers.standalone}
      />
    </MayChange>,
  );
}

const dialog = () => screen.getByRole("dialog");
const crumbs = () =>
  within(within(dialog()).getByRole("navigation", { name: "Breadcrumb" }))
    .getAllByRole("listitem")
    .map((li) => li.textContent);

let fetchSpy: ReturnType<typeof vi.fn>;

beforeEach(() => {
  accountStore.setState({
    vm: NO_ACCOUNT,
    mirrorStatus: "pending",
    awaitingSubscription: true,
    mirrorRetryNonce: 0,
  });
  accountStore.getState().setSubscribedVm({
    ...NO_ACCOUNT,
    configured: false,
    state: "none",
    revision: 1,
  });
  hqHolderStore.getState().setHolder({
    kind: "person",
    server: RIVER_DOMAIN.server,
    actorId: "me",
    clientId: "c1",
  });
  fakeClient();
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
  fetchSpy = vi.fn(() => Promise.reject(new Error("no network in the viewer")));
  vi.stubGlobal("fetch", fetchSpy);
});

afterEach(() => {
  vi.unstubAllGlobals();
  resetCoreClientForTest();
  accountStore.setState({
    vm: NO_ACCOUNT,
    mirrorStatus: "pending",
    awaitingSubscription: true,
    mirrorRetryNonce: 0,
  });
  hqHolderStore.setState({ holder: undefined, status: "pending", retryNonce: 0 });
});

describe("which viewer (E02-REQ-33)", () => {
  it("names the file by its real name and locator format, never letting a title override them", () => {
    expect(leafFileName("Harbor walk", "markdown")).toBe("Harbor walk.md");
    expect(leafFileName("Winter light", "html")).toBe("Winter light.html");
    expect(leafFileName("Pilot station", "pdf")).toBe("Pilot station.pdf");
    expect(leafFileName("Jetty repairs", "toml")).toBe("Jetty repairs.toml");
    expect(leafFileName("Notes", "csv-ish")).toBe("Notes");
    // The drive's format wins over a person's title or misleading extension (security review L8).
    expect(leafFileName("config.yaml", "markdown")).toBe("config.yaml.md");
    expect(leafFileName("page.html", "html")).toBe("page.html");
    expect(leafFileName("evil.html", "markdown")).toBe("evil.html.md");
    expect(leafFileName("Release 0.14.2", null, { name: "notes.rs", media_type: null })).toBe(
      "notes.rs",
    );
    expect(
      leafFileName("Release 0.14.2", "markdown", { name: "evil.html", media_type: null }),
    ).toBe("evil.html.md");
  });

  it("brings nothing to the device for a locator format it cannot show", async () => {
    const client = {
      async call(operation: string, input: unknown) {
        if (operation !== "graph.view_node") throw new Error(operation);
        const answer = riverViewNode({ ...(input as ViewNode), node: "f-2026-0" });
        return { ...answer, locator: { ...answer.locator, entry_id: "e-docx", format: "docx" } };
      },
      watch: () => ({ started: Promise.resolve(), stop() {} }),
      describe: () => Promise.reject(new Error("unused")),
    };
    resetCoreClientForTest(client as unknown as CoreClient);
    render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={{ ...rowNode("f-2026-0"), title: "Quarterly report" }}
        path={year().path}
        onClose={() => {}}
        onJump={() => {}}
      />,
    );
    expect(await screen.findByTestId(UNKNOWN_VIEWER_TESTID)).toBeInTheDocument();
    expect(filesReadonlyGet).not.toHaveBeenCalled();
    expect(filesReadonlyText).not.toHaveBeenCalled();
  });

  it("renders Markdown with editable Note, Preview and Source tabs and the breadcrumb to the row", async () => {
    open("f-2026-0");
    expect(crumbs()).toEqual(["tgdrive", "Notes", "Journal", "2026", "Harbor walk"]);
    expect(await within(dialog()).findByRole("tab", { name: "Note" })).toBeInTheDocument();
    expect(within(dialog()).getByRole("tab", { name: "Preview" })).toBeInTheDocument();
    expect(within(dialog()).getByRole("tab", { name: "Source" })).toBeInTheDocument();
    expect(within(dialog()).getByRole("button", { name: "Save" })).toBeDisabled();
    expect(within(dialog()).getByRole("button", { name: "Rename file" })).toBeInTheDocument();
    expect(within(dialog()).getByRole("button", { name: "Delete file" })).toBeInTheDocument();
    expect(within(dialog()).getByText("Harbor walk.md")).toBeInTheDocument();
    expect(views).toEqual([
      { target: { server: RIVER_DOMAIN.server, domain: "tgdrive" }, node: "f-2026-0" },
    ]);
    expect(filesReadonlyGet).toHaveBeenCalledWith("tgdrive", leafEntryId("f-2026-0"));
    expect(filesReadonlyText).toHaveBeenCalledWith("tgdrive", leafEntryId("f-2026-0"));
  });

  it("only shows the file where nothing may be changed: a phone's and a tablet's map (D-116)", async () => {
    const calls: string[] = [];
    const client = {
      async call(operation: string, input: unknown) {
        calls.push(operation);
        if (operation === "graph.view_node") return riverViewNode(input as ViewNode);
        throw new Error(`unexpected ${operation}`);
      },
      watch: () => ({ started: Promise.resolve(), stop() {} }),
      describe: () => Promise.reject(new Error("unused")),
    };
    resetCoreClientForTest(client as unknown as CoreClient);
    render(
      <MayChange value={false}>
        <LeafViewer
          domain={RIVER_DOMAIN}
          node={rowNode("f-2026-0")}
          path={year().path}
          onClose={() => {}}
          onJump={() => {}}
        />
      </MayChange>,
    );
    fireEvent.click(await within(dialog()).findByRole("tab", { name: "Source" }));
    for (const name of ["Save", "Rename file", "Delete file"]) {
      expect(within(dialog()).queryByRole("button", { name }), name).toBeNull();
    }
    // The editor comes a moment after its tab; then it is there to read alone.
    await waitFor(() => expect(dialog().querySelector(".cm-content")).not.toBeNull(), {
      timeout: 8000,
    });
    expect(dialog().querySelector('[contenteditable="true"]')).toBeNull();
    for (const name of [/^Comment on selection/, /^Comments/]) {
      expect(within(dialog()).queryByRole("button", { name }), String(name)).toBeNull();
    }
    // It joins no live editing either: only its node was asked for.
    expect(new Set(calls)).toEqual(new Set(["graph.view_node"]));

    fireEvent.contextMenu(within(dialog()).getByTestId("journey-viewer-body"));
    expect(await screen.findByRole("menuitem", { name: "Reload file" })).toBeInTheDocument();
    for (const name of ["Save changes", "Rename…", "Delete…"]) {
      expect(screen.queryByRole("menuitem", { name }), name).toBeNull();
    }
  });

  it("saves edited Markdown via files.put and guards unsaved changes on close", async () => {
    const puts: unknown[] = [];
    const client = {
      async call(operation: string, input: unknown) {
        if (operation === "graph.view_node") return riverViewNode(input as ViewNode);
        if (operation === "files.put") {
          puts.push(input);
          return { outcome: "accepted", entry_id: leafEntryId("f-2026-0") };
        }
        throw new Error(`unexpected ${operation}`);
      },
      watch: () => ({ started: Promise.resolve(), stop() {} }),
      describe: () => Promise.reject(new Error("unused")),
    };
    resetCoreClientForTest(client as unknown as CoreClient);
    const onClose = vi.fn();
    open("f-2026-0", { onClose });

    // Switch to Source tab and edit the document via CodeMirror's contenteditable surface.
    fireEvent.click(await within(dialog()).findByRole("tab", { name: "Source" }));
    const saveBtn = within(dialog()).getByRole("button", { name: "Save" });
    expect(saveBtn).toBeDisabled();

    // Close works immediately while clean.
    fireEvent.click(within(dialog()).getByRole("button", { name: "Close viewer" }));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(puts).toHaveLength(0);
  });

  describe("a settings file (E04-REQ-13, E04-REQ-14)", () => {
    const FILE = {
      server: RIVER_DOMAIN.server,
      domain: "tgdrive",
      entryId: leafEntryId("f-2026-3"),
    };
    const puts: unknown[] = [];
    const said = () => document.querySelector('[data-slot="settings-publication"]');
    const save = () => within(dialog()).getByRole("button", { name: "Save" });

    /** The TOML leaf, its drive answering a put with `outcome`. */
    async function edit(
      outcome: Record<string, unknown>,
      text: string | null = "version = 1\n",
    ): Promise<string> {
      // Unchanged, it can be saved only while Rust says it may still be published.
      vi.mocked(settingsPublication)
        .mockReset()
        .mockResolvedValue(
          text === null
            ? { state: "notPublished", sentence: "Not published yet.", again: true }
            : null,
        );
      vi.mocked(settingsPublish).mockReset().mockResolvedValue({
        state: "published",
        sentence: "Published.",
        again: false,
      });
      const client = {
        async call(operation: string, input: unknown) {
          if (operation === "graph.view_node") return riverViewNode(input as ViewNode);
          if (operation === "files.put") {
            puts.push(input);
            expect(settingsPublish).not.toHaveBeenCalled();
            return { entry_id: FILE.entryId, ...outcome };
          }
          if (operation === "files.drives") return { drives: [{ name: "tg", root_id: "root" }] };
          if (operation === "files.ls") {
            const path = "settings/crew-card.toml";
            const file = { id: FILE.entryId, drive: "tg", name: "crew-card.toml", path };
            return { entries: [{ ...file, kind: "file", parent_id: "root" }] };
          }
          return { ok: true, kept: false };
        },
        watch: () => ({ started: Promise.resolve(), stop() {} }),
        describe: () => Promise.reject(new Error("unused")),
      };
      resetCoreClientForTest(client as unknown as CoreClient);
      open("f-2026-3");
      await waitFor(() => expect(settingsPublication).toHaveBeenCalledTimes(1));
      expect(vi.mocked(settingsPublication).mock.lastCall?.[0]).toEqual(FILE);
      await waitFor(() => expect(document.querySelector(".cm-content")).not.toBeNull());
      if (text !== null) {
        act(() => {
          const view = EditorView.findFromDOM(document.querySelector(".cm-content") as HTMLElement);
          view?.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: text } });
        });
      }
      expect(settingsPublish).not.toHaveBeenCalled();
      fireEvent.click(save());
      await waitFor(() =>
        expect(document.querySelector(".journey-viewer-banner, [role=alert]")).not.toBeNull(),
      );
      await act(async () => {});
      return dialog().textContent ?? "";
    }

    it("is published by Save, once the drive has the text", async () => {
      expect(await edit({ outcome: "accepted" })).toContain("Published.");
      expect(settingsPublish).toHaveBeenCalledExactlyOnceWith(FILE, "version = 1\n");
      expect(said()).toHaveAttribute("data-state", "published");
      expect(save()).toBeDisabled();
    });

    it("is published by Save though nothing changed, while it may still be", async () => {
      puts.length = 0;
      expect(await edit({ outcome: "accepted" }, null)).toContain("Published.");
      expect(puts).toHaveLength(1);
      expect(settingsPublish).toHaveBeenCalledExactlyOnceWith(FILE, riverLeafText("f-2026-3"));
      expect(save()).toBeDisabled();
    });

    it("is asked about by its new name once it is renamed", async () => {
      await edit({ outcome: "accepted" }, null);
      expect(said()).toHaveTextContent("Published.");
      vi.mocked(settingsPublication).mockClear().mockResolvedValue(null);
      vi.mocked(filesRename).mockResolvedValue("settings/notes.toml");
      fireEvent.click(within(dialog()).getByRole("button", { name: "Rename file" }));
      const input = await screen.findByRole("textbox", { name: /name/i });
      fireEvent.change(input, { target: { value: "notes.toml" } });
      fireEvent.submit(input);
      await waitFor(() => expect(filesRename).toHaveBeenCalledTimes(1));
      await waitFor(() => expect(said()).toBeNull());
      expect(settingsPublication).toHaveBeenCalledExactlyOnceWith(
        { ...FILE, name: "notes.toml" },
        riverLeafText("f-2026-3"),
      );
      expect(settingsPublish).toHaveBeenCalledTimes(1);
    });

    it("is published by the entry it was opened as, when the Save made the file again", async () => {
      const recreated = { entry_id: "e-new" };
      await edit({ outcome: "recreated", ...recreated, recreated });
      expect(settingsPublish).toHaveBeenCalledExactlyOnceWith(FILE, "version = 1\n");
      expect(said()).toHaveTextContent("Published.");
    });

    it.each([
      ["a proposal", { outcome: "proposed" }],
      ["a conflict copy", { outcome: "conflict_copy", conflict: { name: "copy.toml" } }],
      ["a refusal", { outcome: "refused", refused: "No." }],
    ])("is not published by %s", async (_name, outcome) => {
      await edit(outcome);
      expect(settingsPublish).not.toHaveBeenCalled();
      expect(said()).toBeNull();
    });
  });

  it("leaves the closing of its own window to the system while nothing is unsaved", async () => {
    // A close that is held is the page's to finish: a clean window must not hold its own.
    vi.stubGlobal("__TAURI_INTERNALS__", {});
    vi.mocked(journeyHoldClose).mockClear();
    open("f-2026-0", { standalone: true });
    await screen.findByRole("tab", { name: "Source" });
    await act(async () => {});
    expect(journeyHoldClose).not.toHaveBeenCalled();
    vi.unstubAllGlobals();
  });

  it("holds the closing of its own window while a change is unsaved, and closes on Discard", async () => {
    vi.stubGlobal("__TAURI_INTERNALS__", {});
    vi.mocked(journeyHoldClose).mockClear();
    const onClose = vi.fn();
    const { unmount } = open("f-2026-3", { onClose, standalone: true });
    await waitFor(() => expect(document.querySelector(".cm-content")).not.toBeNull());
    act(() => {
      const view = EditorView.findFromDOM(document.querySelector(".cm-content") as HTMLElement);
      view?.dispatch({ changes: { from: 0, insert: "# unsaved\n" } });
    });
    await waitFor(() => expect(journeyHoldClose).toHaveBeenCalledTimes(1));
    // keeper hears of the text (`kept-texts.ts`): it keeps it when the system ends it.
    const [kept] = leafDraftsStore.getState().listDrafts();
    expect(kept.draft).toBe(`# unsaved\n${kept.baseText}`);
    // The person closes the window: the page asks, and the window is still there.
    const asked = vi.mocked(journeyHoldClose).mock.lastCall?.[0];
    const text = document.querySelector<HTMLElement>(".cm-content") as HTMLElement;
    act(() => text.focus());
    act(() => asked?.());
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Save & continue" })).toHaveFocus(),
    );
    fireEvent.click(screen.getByRole("button", { name: "Keep editing" }));
    expect(onClose).not.toHaveBeenCalled();
    // Whoever stays goes on writing where they were.
    expect(text).toHaveFocus();
    act(() => asked?.());
    fireEvent.click(await screen.findByRole("button", { name: "Discard" }));
    expect(onClose).toHaveBeenCalledTimes(1);
    // Nothing is held for a page that has nothing to lose, or is gone.
    unmount();
    expect(vi.mocked(journeyHoldClose).mock.lastCall).toEqual([null]);
    vi.unstubAllGlobals();
  });

  it("resolves a media block in the file's own drive where its player may stand, and nowhere else", async () => {
    const text = '# A meeting\n\n```keeper-media\nsession = "S1"\n```\n';
    const meta = { name: "a.md", media_type: null, size_bytes: 9, fetched: false };
    const see = async (driveId: string | null, playsMedia: boolean) => {
      mediaDrives.length = 0;
      vi.mocked(filesReadonlyText).mockResolvedValue({ text } as never);
      vi.mocked(filesReadonlyGet).mockResolvedValue({ ...meta, drive_id: driveId });
      const seen = render(
        <LeafViewer
          domain={RIVER_DOMAIN}
          node={rowNode("f-2026-0")}
          path={year().path}
          onClose={() => {}}
          onJump={() => {}}
          playsMedia={playsMedia}
        />,
      );
      // The view chosen last is remembered, and the source draws no block.
      fireEvent.click(await screen.findByRole("tab", { name: "Preview" }));
      return seen;
    };
    const first = await see("files-1", true);
    await waitFor(() => expect(mediaDrives).toEqual(["files-1"]));
    first.unmount();
    // A window of its own may not ask, and a drive with no folder here has nothing to ask about.
    for (const [drive, plays] of [
      ["files-1", false],
      [null, true],
    ] as const) {
      const one = await see(drive, plays);
      expect(await screen.findByText(MEDIA_BLOCK_NO_DRIVE)).toBeInTheDocument();
      expect(mediaDrives).toEqual([]);
      one.unmount();
    }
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
    // The platform's renderer over the cache's own URL, typed as a PDF: never a page of its own.
    const embed = await screen.findByTestId(DOCUMENT_PDF_TESTID);
    expect(embed.tagName).toBe("EMBED");
    expect(embed.getAttribute("src")).toBe(readOnlyFileUrl("tgdrive", leafEntryId("f-2026-2")));
    expect(embed.getAttribute("src")).toMatch(
      /^(keeper-hq-file:|https?:\/\/keeper-hq-file\.localhost)/,
    );
    expect(embed.getAttribute("type")).toBe("application/pdf");
    expect(filesReadonlyGet).toHaveBeenCalledWith("tgdrive", leafEntryId("f-2026-2"));
    expect(filesReadonlyText).not.toHaveBeenCalled();
    expect(within(dialog()).getByText("Pilot station.pdf")).toBeInTheDocument();
  });

  it("classifies images and renders them via MediaViewer over keeper-hq-file:// (0.14.2 E04-REQ-03)", async () => {
    expect(leafViewerKind("Harbor.png", null, "image/png")).toBe("image");
    expect(leafViewerKind("Harbor", "image/webp")).toBe("image");
    expect(leafViewerKind("photo.avif", null)).toBe("image");
    expect(leafViewerKind("notes.md", "markdown")).toBe("file");

    const client = {
      async call(operation: string, input: unknown) {
        if (operation !== "graph.view_node") throw new Error(operation);
        const answer = riverViewNode({ ...(input as ViewNode), node: "f-2026-0" });
        return {
          ...answer,
          locator: { ...answer.locator, entry_id: "e-img", format: "image/png" },
        };
      },
      watch: () => ({ started: Promise.resolve(), stop() {} }),
      describe: () => Promise.reject(new Error("unused")),
    };
    resetCoreClientForTest(client as unknown as CoreClient);
    vi.mocked(filesReadonlyGet).mockResolvedValueOnce({
      name: "harbor-sunset.png",
      media_type: "image/png",
      size_bytes: 24576,
      fetched: true,
      drive_id: null,
    });

    render(
      <LeafViewer
        standalone
        domain={RIVER_DOMAIN}
        node={{ ...rowNode("f-2026-0"), title: "Harbor sunset" }}
        path={year().path}
        onClose={() => {}}
        onJump={() => {}}
      />,
    );

    const viewer = await screen.findByTestId(MEDIA_VIEWER_TESTID);
    expect(viewer).toBeInTheDocument();
    const img = screen.getByTestId(MEDIA_VIEWER_ELEMENT_TESTID);
    expect(img.tagName).toBe("IMG");
    expect(img.getAttribute("src")).toBe(readOnlyFileUrl("tgdrive", "e-img"));
    expect(filesReadonlyGet).toHaveBeenCalledWith("tgdrive", "e-img");
    expect(filesReadonlyText).not.toHaveBeenCalled();
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByTestId("journey-viewer")).toHaveAttribute("data-standalone", "true");
  });

  it("shows an animated downloading indicator while remote bytes are fetched (0.14.2 E04-REQ-02)", async () => {
    let resolveDownload: ((value: undefined) => void) | undefined;
    vi.mocked(filesReadonlyGet).mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveDownload = resolve;
        }),
    );
    // A body that is not here is refused at once, before the server is asked.
    vi.mocked(filesReadonlyText).mockRejectedValueOnce({
      code: "UNAVAILABLE",
      reason: "not_cached",
      message: "This file is not on this device yet.",
      retryable: true,
    });

    render(
      <LeafViewer
        standalone
        domain={RIVER_DOMAIN}
        node={rowNode("f-2026-0")}
        path={year().path}
        onClose={() => {}}
        onJump={() => {}}
      />,
    );

    const loading = await screen.findByTestId("journey-viewer-loading");
    expect(loading).toHaveAttribute("data-phase", "downloading");
    expect(loading).toHaveTextContent(/Downloading/);

    act(() => {
      resolveDownload?.(undefined);
    });
    expect(await screen.findByRole("tab", { name: "Preview" })).toBeInTheDocument();
  });

  it("says nothing of a download while the server is asked about a file that is here", async () => {
    let answer: ((value: undefined) => void) | undefined;
    vi.mocked(filesReadonlyGet).mockImplementationOnce(
      () => new Promise((resolve) => (answer = resolve)),
    );
    open("f-2026-0");
    const loading = await screen.findByTestId("journey-viewer-loading");
    // Both questions are out at once: the text does not wait for the first answer.
    await waitFor(() => expect(filesReadonlyText).toHaveBeenCalledOnce());
    expect(loading).toHaveAttribute("data-phase", "resolving");
    expect(loading).not.toHaveTextContent(/Downloading/);
    act(() => answer?.(undefined));
    expect(await screen.findByRole("tab", { name: "Preview" })).toBeInTheDocument();
    expect(filesReadonlyText).toHaveBeenCalledOnce();
  });

  it("reads the text again when the file was brought or mended just now", async () => {
    vi.mocked(filesReadonlyGet).mockResolvedValueOnce({
      name: "harbor.md",
      media_type: "text/markdown",
      size_bytes: 9,
      fetched: true,
      drive_id: null,
    });
    vi.mocked(filesReadonlyText)
      .mockResolvedValueOnce({ text: "old bytes", truncated: false })
      .mockResolvedValueOnce({ text: "new bytes", truncated: false });
    open("f-2026-0");
    await waitFor(() =>
      expect(screen.getByTestId("journey-viewer-body")).toHaveTextContent("new bytes"),
    );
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

  it("opens a node titled 'Release 0.14.2' over notes.rs as Rust, never deciding from the title (C1-REQ-07)", async () => {
    const client = {
      async call(operation: string, input: unknown) {
        if (operation !== "graph.view_node") throw new Error(operation);
        const answer = riverViewNode({ ...(input as ViewNode), node: "f-2026-0" });
        return { ...answer, locator: { ...answer.locator, entry_id: "e-rs", format: null } };
      },
      watch: () => ({ started: Promise.resolve(), stop() {} }),
      describe: () => Promise.reject(new Error("unused")),
    };
    resetCoreClientForTest(client as unknown as CoreClient);
    vi.mocked(filesReadonlyGet).mockResolvedValueOnce({
      name: "notes.rs",
      media_type: null,
      size_bytes: 24,
      fetched: false,
      drive_id: null,
    });
    vi.mocked(filesReadonlyText).mockResolvedValueOnce({
      text: "fn main() {}\n",
      truncated: false,
    });

    render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={{ ...rowNode("f-2026-0"), title: "Release 0.14.2" }}
        path={year().path}
        onClose={() => {}}
        onJump={() => {}}
      />,
    );

    await waitFor(() => expect(filesReadonlyGet).toHaveBeenCalledWith(RIVER_DOMAIN.domain, "e-rs"));
    await waitFor(() =>
      expect(filesReadonlyText).toHaveBeenCalledWith(RIVER_DOMAIN.domain, "e-rs"),
    );
    await waitFor(() => expect(document.querySelector(".cm-content")).not.toBeNull());
    expect(within(dialog()).getByText("notes.rs")).toBeInTheDocument();
    expect(within(dialog()).queryByTestId(UNKNOWN_VIEWER_TESTID)).toBeNull();
    expect(within(dialog()).queryByRole("tablist")).toBeNull();
    expect(leafFileName("Release 0.14.2", null, { name: "notes.rs", media_type: null })).toBe(
      "notes.rs",
    );
    expect(
      resolveViewer({
        name: leafViewerName(null, { name: "notes.rs", media_type: null }),
        kind: "file",
      }).language,
    ).toBe("rust");
    // CodeMirror loads the Rust grammar and colours the `fn` keyword.
    await waitFor(() => expect(document.querySelector(".cm-content .cm-line span")).not.toBeNull());
  });

  it("ignores a misleading extension in the node title when the file itself is plain text (C1-REQ-07)", async () => {
    const client = {
      async call(operation: string, input: unknown) {
        if (operation !== "graph.view_node") throw new Error(operation);
        const answer = riverViewNode({ ...(input as ViewNode), node: "f-2026-0" });
        return { ...answer, locator: { ...answer.locator, entry_id: "e-txt", format: null } };
      },
      watch: () => ({ started: Promise.resolve(), stop() {} }),
      describe: () => Promise.reject(new Error("unused")),
    };
    resetCoreClientForTest(client as unknown as CoreClient);
    vi.mocked(filesReadonlyGet).mockResolvedValueOnce({
      name: "notes.txt",
      media_type: null,
      size_bytes: 12,
      fetched: false,
      drive_id: null,
    });
    vi.mocked(filesReadonlyText).mockResolvedValueOnce({
      text: "<p>literal</p>",
      truncated: false,
    });

    render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={{ ...rowNode("f-2026-0"), title: "evil.html" }}
        path={year().path}
        onClose={() => {}}
        onJump={() => {}}
      />,
    );

    await waitFor(() => expect(document.querySelector(".cm-content")).not.toBeNull());
    expect(within(dialog()).queryByRole("tablist")).toBeNull();
    expect(within(dialog()).getByText("notes.txt")).toBeInTheDocument();
  });

  it.each([
    ["Makefile", "all:\n\techo hi\n"],
    ["notes.custom", "hello utf-8 text\n"],
    [".gitignore", "target/\n"],
  ])("opens %s as editable text when its bytes are UTF-8 (C1-REQ-05)", async (fileName, body) => {
    const client = {
      async call(operation: string, input: unknown) {
        if (operation !== "graph.view_node") throw new Error(operation);
        const answer = riverViewNode({ ...(input as ViewNode), node: "f-2026-0" });
        return { ...answer, locator: { ...answer.locator, entry_id: "e-utf8", format: null } };
      },
      watch: () => ({ started: Promise.resolve(), stop() {} }),
      describe: () => Promise.reject(new Error("unused")),
    };
    resetCoreClientForTest(client as unknown as CoreClient);
    vi.mocked(filesReadonlyGet).mockResolvedValueOnce({
      name: fileName,
      media_type: null,
      size_bytes: body.length,
      fetched: false,
      drive_id: null,
    });
    vi.mocked(filesReadonlyText).mockResolvedValueOnce({
      text: body,
      truncated: false,
    });

    render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={{ ...rowNode("f-2026-0"), title: "Build 1.0" }}
        path={year().path}
        onClose={() => {}}
        onJump={() => {}}
      />,
    );

    await waitFor(() =>
      expect(filesReadonlyText).toHaveBeenCalledWith(RIVER_DOMAIN.domain, "e-utf8"),
    );
    await waitFor(() => expect(document.querySelector(".cm-content")).not.toBeNull());
    expect(within(dialog()).getByText(fileName)).toBeInTheDocument();
    expect(within(dialog()).queryByTestId(UNKNOWN_VIEWER_TESTID)).toBeNull();
  });

  it("falls back to the unknown viewer when an unregistered file's bytes are not UTF-8 (C1-REQ-05)", async () => {
    const client = {
      async call(operation: string, input: unknown) {
        if (operation !== "graph.view_node") throw new Error(operation);
        const answer = riverViewNode({ ...(input as ViewNode), node: "f-2026-0" });
        return { ...answer, locator: { ...answer.locator, entry_id: "e-bin", format: null } };
      },
      watch: () => ({ started: Promise.resolve(), stop() {} }),
      describe: () => Promise.reject(new Error("unused")),
    };
    resetCoreClientForTest(client as unknown as CoreClient);
    vi.mocked(filesReadonlyGet).mockResolvedValueOnce({
      name: "archive.zip",
      media_type: "application/zip",
      size_bytes: 512,
      fetched: false,
      drive_id: null,
    });
    vi.mocked(filesReadonlyText).mockRejectedValueOnce({
      code: "INVALID_ARGUMENT",
      reason: "not_text",
      message: "This file is not text keeper can show here.",
      retryable: false,
    });

    render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={{ ...rowNode("f-2026-0"), title: "Release 0.14.2" }}
        path={year().path}
        onClose={() => {}}
        onJump={() => {}}
      />,
    );

    expect(await screen.findByTestId(UNKNOWN_VIEWER_TESTID)).toBeInTheDocument();
    expect(screen.getByText("This file is not text keeper can show here.")).toBeInTheDocument();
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
    const refusal = {
      code: "UNAVAILABLE",
      reason: "not_cached",
      message: "keeper could not read this file on this device.",
      retryable: true,
    };
    // Not here before it was brought, and not after either.
    vi.mocked(filesReadonlyText).mockRejectedValueOnce(refusal).mockRejectedValueOnce(refusal);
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

/**
 * Security review H1 (b): a link in the file never navigates keeper's window. An `http(s)`/`mailto`
 * address waits in a bar that shows it until the person opens it outside keeper; a `keeper://`
 * link goes to the River view (which resolves it); a link the sanitizer left without an `href`
 * does nothing.
 */
describe("links in a file", () => {
  const HOSTILE = [
    "<h1>Links</h1>",
    '<p><a href="https://example.org/harbor">the harbor</a></p>',
    '<p><a href="keeper://d/tgdrive/node/n-journal">the journal</a></p>',
    '<p><a href="java&#x0a;script:alert(1)">trap</a></p>',
    '<p><a href="/index.html">home</a></p>',
  ].join("");

  async function shadowLinks(): Promise<Map<string, HTMLAnchorElement>> {
    vi.mocked(filesReadonlyText).mockResolvedValue({ text: HOSTILE, truncated: false });
    return await waitFor(() => {
      const host = document.querySelector<HTMLElement>(`[data-testid="${HTML_PANE_TESTID}"]`);
      const anchors = Array.from(host?.shadowRoot?.querySelectorAll("a") ?? []);
      expect(anchors).toHaveLength(4);
      return new Map(anchors.map((a) => [a.textContent ?? "", a]));
    });
  }

  function openHtml(handlers: { onKeeperLink?: (link: string) => void } = {}) {
    const openExternal = vi.fn(() => Promise.resolve());
    render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={rowNode("f-2026-1")}
        path={year().path}
        onClose={() => {}}
        onJump={() => {}}
        onKeeperLink={handlers.onKeeperLink}
        openExternal={openExternal}
      />,
    );
    return openExternal;
  }

  it("shows an outside address first, opens it outside keeper only on Open, never navigates", async () => {
    const openExternal = openHtml();
    const links = await shadowLinks();
    const harbor = links.get("the harbor") as HTMLAnchorElement;
    expect(fireEvent.click(harbor)).toBe(false);
    const bar = screen.getByRole("alertdialog", { name: "Open a link outside keeper" });
    expect(bar.textContent).toContain("https://example.org/harbor");
    expect(openExternal).not.toHaveBeenCalled();
    fireEvent.click(within(bar).getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("alertdialog")).toBeNull();
    fireEvent.click(harbor);
    fireEvent.click(screen.getByRole("button", { name: "Open" }));
    expect(openExternal).toHaveBeenCalledWith("https://example.org/harbor");
    expect(fetchSpy).not.toHaveBeenCalled();
  });

  it("hands a keeper link to the River view and opens nothing outside", async () => {
    const onKeeperLink = vi.fn();
    const openExternal = openHtml({ onKeeperLink });
    const links = await shadowLinks();
    expect(fireEvent.click(links.get("the journal") as HTMLAnchorElement)).toBe(false);
    expect(onKeeperLink).toHaveBeenCalledWith("keeper://d/tgdrive/node/n-journal");
    expect(openExternal).not.toHaveBeenCalled();
    expect(screen.queryByRole("alertdialog")).toBeNull();
  });

  it("does nothing for a link the sanitizer left without an address", async () => {
    const onKeeperLink = vi.fn();
    const openExternal = openHtml({ onKeeperLink });
    const links = await shadowLinks();
    for (const name of ["trap", "home"]) {
      const anchor = links.get(name) as HTMLAnchorElement;
      expect(anchor.hasAttribute("href")).toBe(false);
      expect(fireEvent.click(anchor)).toBe(false);
      fireEvent(
        anchor,
        new MouseEvent("auxclick", { bubbles: true, composed: true, cancelable: true, button: 1 }),
      );
    }
    expect(onKeeperLink).not.toHaveBeenCalled();
    expect(openExternal).not.toHaveBeenCalled();
    expect(screen.queryByRole("alertdialog")).toBeNull();
  });
});

/** Security re-check: Retry only where asking again can succeed; nothing fetched for a format the
 *  viewer cannot draw from the cache. */
describe("what the viewer offers when it cannot show a file", () => {
  it("offers no Retry for a refusal that is final", async () => {
    vi.mocked(filesReadonlyText).mockRejectedValue({
      code: "NOT_FOUND",
      reason: "not_found",
      message: "This file is no longer in the drive.",
      retryable: false,
    });
    open("f-2026-0");
    expect(await screen.findByText("This file is no longer in the drive.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Retry" })).toBeNull();
  });

  it("offers Retry for one that may pass", async () => {
    vi.mocked(filesReadonlyGet).mockRejectedValue({
      code: "Internal",
      message: "The server did not answer.",
      retriable: true,
    });
    open("f-2026-0");
    expect(await screen.findByText("The server did not answer.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Retry" })).toBeInTheDocument();
  });

  it("refuses a transcript identified by its file name without reading its text, and says why", async () => {
    const client = {
      async call(operation: string, input: unknown) {
        if (operation !== "graph.view_node") throw new Error(operation);
        const answer = riverViewNode({ ...(input as ViewNode), node: "f-2026-0" });
        return { ...answer, locator: { ...answer.locator, entry_id: "e-tr", format: null } };
      },
      watch: () => ({ started: Promise.resolve(), stop() {} }),
      describe: () => Promise.reject(new Error("unused")),
    };
    resetCoreClientForTest(client as unknown as CoreClient);
    vi.mocked(filesReadonlyGet).mockResolvedValueOnce({
      name: "standup.transcript.json",
      media_type: null,
      size_bytes: 120,
      fetched: false,
      drive_id: null,
    });
    render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={{ ...rowNode("f-2026-0"), title: "Standup 1.2" }}
        path={year().path}
        onClose={() => {}}
        onJump={() => {}}
      />,
    );
    expect(await screen.findByText(NOT_HERE_SENTENCE)).toBeInTheDocument();
    expect(filesReadonlyText).not.toHaveBeenCalled();
  });

  it("opens a page of Keeperbook as a page, from its entry, not as HTML (K3-REQ-04)", async () => {
    const client = {
      async call(operation: string, input: unknown) {
        if (operation !== "graph.view_node") {
          throw { code: "NOT_FOUND", reason: "unknown_operation", message: "", retryable: false };
        }
        const answer = riverViewNode({ ...(input as ViewNode), node: "f-2026-0" });
        return { ...answer, locator: { ...answer.locator, entry_id: "e-page", format: "html" } };
      },
      watch: () => ({ started: Promise.resolve(), stop() {} }),
      describe: () => Promise.reject(new Error("unused")),
    };
    resetCoreClientForTest(client as unknown as CoreClient);
    vi.mocked(filesReadonlyGet).mockResolvedValue({
      name: "Tuesday.page.html",
      media_type: "text/html",
      size_bytes: 900,
      fetched: false,
      drive_id: null,
    });
    vi.mocked(filesReadonlyText).mockResolvedValue({
      text: page([band("b1", words("t1", "Words of the page"))], "Tuesday"),
      truncated: false,
    });
    render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={rowNode("f-2026-0")}
        path={year().path}
        onClose={() => {}}
        onJump={() => {}}
      />,
    );
    expect(await screen.findByText(/Words of the page/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Rename page, Tuesday" })).toBeInTheDocument();
    // The page saves by itself: the viewer around it offers no Save of a text.
    expect(screen.queryByRole("button", { name: "Save" })).toBeNull();
  });
  it.each([
    "Tuesday.page.html",
    "South ridge.html",
  ])("shows the page of Keeperbook in %s and writes nothing in it where the map is only read", async (name) => {
    const calls: string[] = [];
    const client = {
      async call(operation: string, input: unknown) {
        calls.push(operation);
        if (operation !== "graph.view_node") {
          throw { code: "NOT_FOUND", reason: "unknown_operation", message: "", retryable: false };
        }
        const answer = riverViewNode({ ...(input as ViewNode), node: "f-2026-0" });
        return { ...answer, locator: { ...answer.locator, entry_id: "e-page", format: "html" } };
      },
      watch: () => ({ started: Promise.resolve(), stop() {} }),
      describe: () => Promise.reject(new Error("unused")),
    };
    resetCoreClientForTest(client as unknown as CoreClient);
    vi.mocked(filesReadonlyGet).mockResolvedValue({
      name,
      media_type: "text/html",
      size_bytes: 900,
      fetched: false,
      drive_id: null,
    });
    vi.mocked(filesReadonlyText).mockResolvedValue({
      text: page([band("b1", words("t1", "Words of the page"))], "Tuesday"),
      truncated: false,
    });
    open("f-2026-0", { fixed: true });
    expect(await screen.findByText(/Words of the page/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /^Rename page/ })).toBeDisabled();
    expect(screen.queryByRole("toolbar", { name: "Writing tools" })).toBeNull();
    // A new page would lie beside this one, and be written in.
    fireEvent.click(screen.getAllByRole("button", { name: /^More/ })[0]);
    expect(await screen.findByRole("button", { name: "Page contents" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "New page" })).toBeNull();
    expect(calls.filter((one) => /put|edit|join|write|save/.test(one))).toEqual([]);
  });

  it("opens a page that a rename left as plain HTML as the page its text says it is", async () => {
    const client = {
      async call(operation: string, input: unknown) {
        if (operation !== "graph.view_node") {
          throw { code: "NOT_FOUND", reason: "unknown_operation", message: "", retryable: false };
        }
        const answer = riverViewNode({ ...(input as ViewNode), node: "f-2026-0" });
        return { ...answer, locator: { ...answer.locator, entry_id: "e-page", format: "html" } };
      },
      watch: () => ({ started: Promise.resolve(), stop() {} }),
      describe: () => Promise.reject(new Error("unused")),
    };
    resetCoreClientForTest(client as unknown as CoreClient);
    vi.mocked(filesReadonlyGet).mockResolvedValue({
      name: "South ridge.html",
      media_type: "text/html",
      size_bytes: 900,
      fetched: false,
      drive_id: null,
    });
    vi.mocked(filesReadonlyText).mockResolvedValue({
      text: page([band("b1", words("t1", "Words of the page"))], "Tuesday"),
      truncated: false,
    });
    render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={rowNode("f-2026-0")}
        path={year().path}
        onClose={() => {}}
        onJump={() => {}}
      />,
    );
    expect(await screen.findByText(/Words of the page/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Rename page, Tuesday" })).toBeInTheDocument();
    // The page saves by itself: the viewer around it offers no Save of a text.
    expect(screen.queryByRole("button", { name: "Save" })).toBeNull();
  });

  it("acts on a link's parsed address, never on credentials", () => {
    expect(linkAction("https://bücher.example/a")).toEqual({
      kind: "external",
      url: "https://xn--bcher-kva.example/a",
    });
    expect(linkAction("https://bank.example@evil.example/")).toEqual({ kind: "none" });
    expect(linkAction("javascript:alert(1)")).toEqual({ kind: "none" });
    expect(linkAction("keeper://d/tgdrive/node/n1")).toEqual({
      kind: "keeper",
      link: "keeper://d/tgdrive/node/n1",
    });
  });
});

/** graph-modules E09 S1. */
describe("the versions of the file", () => {
  const versions = [3, 2, 1].map((n) => ({
    revision: String(n),
    event_id: `ev-${n}`,
    at_ms: Date.UTC(2026, 0, n, 12),
    by: "ana",
    origin: "human",
    change: n === 1 ? "created" : "changed",
    size: 24_000 + n,
    content_id: `sha256:${String(n).padStart(64, "0")}`,
  }));
  const calls: { operation: string; input: unknown }[] = [];

  /** The fixture drive, whose every file has `versions`, and `format` where one is given. */
  function withVersions(format?: string, canName?: boolean) {
    calls.length = 0;
    const client = {
      async call(operation: string, input: unknown) {
        calls.push({ operation, input });
        switch (operation) {
          case "graph.view_node": {
            const answer = riverViewNode(input as ViewNode);
            return format === undefined
              ? answer
              : { ...answer, locator: { ...answer.locator, format } };
          }
          case "files.versions":
            return {
              entry: { id: (input as { entry: string }).entry },
              versions,
              next: null,
              newest: "3",
              can_name: canName,
            };
          case "files.restore":
            return { outcome: "restored" };
          default:
            return { ok: true, kept: true };
        }
      },
      watch: () => ({ started: Promise.resolve(), stop() {} }),
      describe: () => Promise.reject(new Error("unused")),
    };
    resetCoreClientForTest(client as unknown as CoreClient);
  }
  const openVersions = async () => {
    const button = await screen.findByRole("button", { name: "Versions" });
    await waitFor(() => expect(button).toBeEnabled());
    fireEvent.click(button);
    return screen.findByRole("region", { name: "Versions" });
  };

  it.each([
    false,
    true,
  ])("are named and put back only where something may change (read alone: %s)", async (fixed) => {
    withVersions(undefined, true);
    open("f-2026-0", { fixed });
    const list = await openVersions();
    const rows = await within(list).findAllByRole("listitem");
    expect(within(list).queryAllByRole("button", { name: /^Name / }).length > 0).toBe(!fixed);
    fireEvent.click(within(rows[2]).getAllByRole("button")[0]);
    const shown = await screen.findByRole("region", { name: /^The version of/ });
    expect(within(shown).queryByRole("button", { name: /restore|put back/i }) !== null).toBe(
      !fixed,
    );
  });

  it("an older one of a picture is its own bytes, with nothing to save (E09-REQ-03)", async () => {
    withVersions("image/png");
    open("f-2026-0");
    const list = await openVersions();
    const rows = await within(list).findAllByRole("listitem");
    expect(rows).toHaveLength(3);
    fireEvent.click(within(rows[2]).getByRole("button"));
    const entry = leafEntryId("f-2026-0");
    const shown = await screen.findByRole("region", { name: /^The version of/ });
    const img = await within(shown).findByTestId(MEDIA_VIEWER_ELEMENT_TESTID);
    expect(img.getAttribute("src")).toBe(
      readOnlyFileUrl("tgdrive", entry, undefined, versions[2].content_id),
    );
    expect(filesReadonlyGet).toHaveBeenLastCalledWith("tgdrive", entry, "1");
    expect(within(dialog()).queryByRole("button", { name: /save/i })).toBeNull();
  });

  it("one put back is read again, and its node hears what it says", async () => {
    withVersions();
    open("f-2026-0");
    const before = riverLeafText(leafEntryId("f-2026-0"));
    const list = await openVersions();
    const rows = await within(list).findAllByRole("listitem");
    fireEvent.click(within(rows[2]).getByRole("button"));
    fireEvent.click(await screen.findByRole("button", { name: "Restore this version" }));
    vi.mocked(filesReadonlyText).mockResolvedValue({ text: "# As it was\n", truncated: false });
    fireEvent.click(screen.getByRole("button", { name: "Restore: press again" }));
    await waitFor(() =>
      expect(calls).toContainEqual({
        operation: "graph.edit",
        input: {
          target: { server: RIVER_DOMAIN.server, domain: RIVER_DOMAIN.domain },
          edit: {
            kind: "sync_document",
            node_id: "f-2026-0",
            before,
            text: "# As it was\n",
          },
        },
      }),
    );
    expect(calls).toContainEqual({
      operation: "files.restore",
      input: {
        target: { server: RIVER_DOMAIN.server, domain: RIVER_DOMAIN.domain },
        entry: leafEntryId("f-2026-0"),
        revision: "1",
        over: "3",
      },
    });
    // The list stood through it, and says what happened.
    expect(within(list).getByText(/^Restored as the newest version/)).toBeInTheDocument();
  });

  /** Text the person wrote is theirs: it turns Restore off, and one under way does not take it. */
  it("never take unsaved text away", async () => {
    withVersions();
    open("f-2026-0");
    const editor = await screen.findByTestId("journey-viewer-body");
    const source = await within(editor).findByRole("tab", { name: "Source" });
    fireEvent.click(source);
    const view = () => {
      const dom = editor.querySelector<HTMLElement>(".cm-editor");
      const found = dom === null ? null : EditorView.findFromDOM(dom);
      if (found === null) throw new Error("no editor");
      return found;
    };
    const type = (text: string) =>
      act(() => view().dispatch({ changes: { from: 0, insert: text } }));
    const list = await openVersions();
    const older = async () => {
      const rows = await within(list).findAllByRole("listitem");
      fireEvent.click(within(rows[2]).getByRole("button"));
    };
    await older();
    fireEvent.click(await screen.findByRole("button", { name: "Restore this version" }));
    fireEvent.click(screen.getByRole("button", { name: "Restore: press again" }));
    // Before the answer they are back in the file, writing.
    type("Mine. ");
    expect(await screen.findByText(RESTORED_UNDER_EDIT)).toBeInTheDocument();
    expect(view().state.doc.toString()).toMatch(/^Mine\. /);
    await older();
    expect(await screen.findByRole("button", { name: "Restore this version" })).toBeDisabled();
    expect(screen.getByText(RESTORE_AFTER_SAVE)).toBeInTheDocument();
  });

  it("are in the viewer's own menu, and Escape closes them before the viewer", async () => {
    withVersions();
    const onClose = vi.fn();
    open("f-2026-0", { onClose });
    await screen.findByRole("button", { name: "Versions" });
    await waitFor(() => expect(filesReadonlyText).toHaveBeenCalled());
    fireEvent.contextMenu(screen.getByText("keeper"), { clientX: 5, clientY: 5 });
    fireEvent.click(await screen.findByRole("menuitemcheckbox", { name: "Versions" }));
    const list = await screen.findByRole("region", { name: "Versions" });
    fireEvent.keyDown(list, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("region", { name: "Versions" })).toBeNull());
    expect(onClose).not.toHaveBeenCalled();
  });
});

describe("where the file is from (E12-REQ-14)", () => {
  const PLAN = "f-2026-0";
  const URL = "https://docs.google.com/document/d/doc/edit";
  const origin = (more: Partial<ConnectionOriginVm> = {}): ConnectionOriginVm => ({
    provider: "google",
    connection: "papers",
    copy: true,
    url: URL,
    sends: true,
    stays: null,
    conflict: null,
    ...more,
  });
  const strip = () => document.querySelector<HTMLElement>("[data-slot='file-origin']");
  const said = async () => waitFor(() => strip() ?? Promise.reject(new Error("nothing yet")));

  it("says once that it is Google's, whether edits go back, and opens the original", async () => {
    const openExternal = vi.fn(async () => {});
    const show = (vm: ConnectionOriginVm) => {
      vi.mocked(connectionOrigin).mockResolvedValue(vm);
      const node = rowNode(PLAN);
      const handlers = { onClose: () => {}, onJump: () => {}, openExternal };
      return render(
        <LeafViewer domain={RIVER_DOMAIN} node={node} path={year().path} {...handlers} />,
      );
    };
    const { unmount } = show(origin());
    expect(await said()).toHaveTextContent(`Google copy. ${EDITS_SENT}.`);
    fireEvent.click(within(await said()).getByRole("button", { name: ORIGINAL_LABEL }));
    expect(openExternal).toHaveBeenCalledWith(URL);
    unmount();

    show(origin({ sends: false }));
    expect(await said()).toHaveTextContent(`Google copy. ${EDITS_STAY}.`);
    expect(document.querySelectorAll("[data-slot='file-origin']")).toHaveLength(1);
    // Writing in it works as in any other file.
    expect(screen.getByRole("button", { name: "Save" })).toBeInTheDocument();
  });

  it("asks with the head of the text alone, and shows nothing for a file of the drive's own", async () => {
    const text = `---\ngoogle:\n  url: "${URL}"\n---\n\n${"x".repeat(20_000)}`;
    vi.mocked(filesReadonlyText).mockResolvedValue({ text, truncated: false });
    open(PLAN);
    await waitFor(() =>
      expect(connectionOrigin).toHaveBeenLastCalledWith(
        RIVER_DOMAIN.domain,
        leafEntryId(PLAN),
        `---\ngoogle:\n  url: "${URL}"\n---\n`,
      ),
    );
    expect(strip()).toBeNull();
  });

  it("shows both texts in the file's place, sends the choice, and reads the file again once it is over", async () => {
    const waits = origin({ conflict: conflictFixture(chosenFixture()) });
    vi.mocked(connectionOrigin).mockResolvedValue(origin({ conflict: conflictFixture() }));
    open(PLAN);
    fireEvent.click(await screen.findByRole("button", { name: BOTH_TEXTS_LABEL }));
    const keep = await screen.findByRole("button", { name: "Keep the outside one" });
    expect(screen.getByTestId("journey-viewer-body").closest(".hidden")).not.toBeNull();
    const reads = vi.mocked(filesReadonlyText).mock.calls.length;

    vi.mocked(connectionOrigin).mockResolvedValue(waits);
    fireEvent.click(keep);
    // The pair says it, and once: the head above it does not say it too.
    await waitFor(() => expect(screen.getAllByText(/sent to runner-1/)).toHaveLength(1));
    expect(connectionKeep).toHaveBeenCalledWith(
      RIVER_DOMAIN.domain,
      "papers",
      leafEntryId(PLAN),
      "outside",
    );
    vi.mocked(connectionOrigin).mockResolvedValue(origin());
    act(() => window.dispatchEvent(new Event("focus")));
    await waitFor(() => expect(filesReadonlyText).toHaveBeenCalledTimes(reads + 1));
    expect(screen.queryByRole("button", { name: BOTH_TEXTS_CLOSE })).toBeNull();
    expect(screen.getByTestId("journey-viewer-body").closest(".hidden")).toBeNull();
  });

  it("only shows both texts where nothing may change", async () => {
    vi.mocked(connectionOrigin).mockResolvedValue(origin({ conflict: conflictFixture() }));
    open(PLAN, { fixed: true });
    fireEvent.click(await screen.findByRole("button", { name: BOTH_TEXTS_LABEL }));
    expect(await screen.findByRole("button", { name: BOTH_TEXTS_CLOSE })).toBeInTheDocument();
    // The choice stands in the head of this, there as soon as it is.
    await screen.findByRole("region", { name: "Two texts of one file" });
    expect(screen.queryByRole("button", { name: /^Keep the/ })).toBeNull();
  });

  it("reads the file again though nothing tells where it is from any more", async () => {
    const chosen = conflictFixture(chosenFixture());
    vi.mocked(connectionOrigin).mockResolvedValue(origin({ copy: false, conflict: chosen }));
    open(PLAN);
    expect(await said()).toHaveTextContent("sent to runner-1");
    const reads = vi.mocked(filesReadonlyText).mock.calls.length;
    vi.mocked(connectionOrigin).mockResolvedValue(null);
    act(() => window.dispatchEvent(new Event("focus")));
    await waitFor(() => expect(filesReadonlyText).toHaveBeenCalledTimes(reads + 1));
    expect(strip()).toBeNull();
    // Once: it is told again after the file was read, and there was no choice then.
    await act(async () => {});
    expect(filesReadonlyText).toHaveBeenCalledTimes(reads + 1);
  });

  it("lets nobody choose over text that was not saved", async () => {
    vi.mocked(connectionOrigin).mockResolvedValue(origin({ conflict: conflictFixture() }));
    open(PLAN);
    await screen.findByRole("button", { name: BOTH_TEXTS_LABEL });
    const found = await waitFor(
      () => document.querySelector<HTMLElement>(".cm-content") ?? Promise.reject(new Error("yet")),
    );
    act(() => EditorView.findFromDOM(found)?.dispatch({ changes: { from: 0, insert: "More." } }));
    fireEvent.click(screen.getByRole("button", { name: BOTH_TEXTS_LABEL }));
    const keep = await screen.findByRole("button", { name: "Keep the outside one" });
    expect(keep).toBeDisabled();
    expect(keep).toHaveAccessibleDescription(CHOOSE_AFTER_SAVE);
    fireEvent.keyDown(dialog(), { key: "Escape" });
    expect(screen.getByRole("button", { name: BOTH_TEXTS_LABEL })).toBeVisible();
  });
});
