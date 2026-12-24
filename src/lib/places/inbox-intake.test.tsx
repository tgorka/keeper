/**
 * Story 4.1 Inbox place & stone intake tests (C4-REQ-01, C4-REQ-02, C4-REQ-04, C4-REQ-05):
 * picker for files and folders by path, address addition (including Google Docs as ordinary web
 * page in 4.1), multi-drive choice, partial-failure listing, and web-page row rendering.
 */
import { act, cleanup, render, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Inbox, InboxItem } from "@/lib/drive-inbox";
import { InboxPlace, type InboxRead, inboxVm } from "./inbox";
import type { NodeAt } from "./module-nodes";
import { publishedStore } from "./published";

const mocks = vi.hoisted(() => ({
  call: vi.fn(),
  watch: vi.fn(),
  openDialog: vi.fn(),
  uploadPlan: vi.fn(),
  uploadRun: vi.fn(),
  uploadCancel: vi.fn(),
}));

vi.mock("@/lib/core", async (original) => ({
  ...(await original<object>()),
  coreClient: () => ({ call: mocks.call, watch: mocks.watch }),
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: mocks.openDialog }));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<object>()),
  filesUploadPlan: mocks.uploadPlan,
  filesUploadRun: mocks.uploadRun,
  filesUploadCancel: mocks.uploadCancel,
}));
vi.mock("@/lib/failure", () => ({ logFailure: () => () => {}, sayFailure: () => () => {} }));

const SERVER = "https://hq.example";
const ALPHA: NodeAt = { domain: "alpha", server: SERVER, node: "n-alpha-inbox" };
const BETA: NodeAt = { domain: "beta", server: SERVER, node: "n-beta-inbox" };

function setupCoreForDrives() {
  mocks.watch.mockReturnValue({ started: Promise.resolve(), stop: vi.fn() });
  mocks.call.mockImplementation(async (op: string, input: Record<string, unknown>) => {
    const target = input.target as { domain: string };
    const dom = target.domain;
    if (op === "graph.view_node") {
      return { properties: [{ key: "okf:directory", value: `files:${dom}/e-${dom}-inbox` }] };
    }
    if (op === "files.ls" && input.entry === `e-${dom}-inbox`) {
      return {
        folder: { id: `e-${dom}-inbox`, drive: "main", path: "inbox", name: "inbox", kind: "dir" },
        entries: [
          {
            id: `e-${dom}-new`,
            drive: "main",
            path: "inbox/new",
            name: "new",
            kind: "dir",
            node: { id: `n-${dom}-new`, title: "new", lifecycle: "active" },
          },
        ],
      };
    }
    if (op === "files.ls") {
      return {
        folder: {
          id: `e-${dom}-new`,
          drive: "main",
          path: "inbox/new",
          name: "new",
          kind: "dir",
          node: { id: `n-${dom}-new`, title: "new", lifecycle: "active" },
        },
        entries: [],
      };
    }
    if (op === "graph.cypher") return { rows: [] };
    if (op === "graph.find" && input.kind === "Collection") {
      return {
        count: 1,
        groups: [
          {
            collection: null,
            path: [],
            hits: [{ node: { id: `n-${dom}-inbox`, title: "Inbox" } }],
          },
        ],
      };
    }
    if (op === "graph.find" && input.kind === "Vocabulary") return { count: 1, groups: [] };
    if (op === "graph.find") return { count: 0, groups: [] };
    if (op === "graph.edit")
      return { ok: true, kept: true, created_node: `n-${dom}-item`, sentence: "Added." };
    throw new Error(`unexpected ${op}`);
  });
}

beforeEach(() => {
  vi.clearAllMocks();
  setupCoreForDrives();
});

const inboxPlace = () => publishedStore.getState().places.find(({ id }) => id === "inbox");

afterEach(() => {
  cleanup();
});

describe("InboxPlace picker and address intake (Story 4.1)", () => {
  it("renders web-page items waiting in the inbox with bookmark icon and target", () => {
    const inbox: Inbox = {
      entryId: "e-inbox",
      drive: "main",
      path: "inbox",
      lists: { new: { entryId: "e-new", drive: "main", path: "inbox/new", nodeId: "n-new" } },
    };
    const webItem: InboxItem = {
      list: "new",
      domain: "alpha",
      server: SERVER,
      drive: "main",
      path: "inbox/new",
      entryId: "",
      name: "Spec doc",
      nodeId: "n-web-1",
      title: "Spec doc",
      folder: false,
      size: null,
      atMs: null,
      target: { nodeId: "n-proj", title: "Projects" },
      source: "web",
    };
    const read: InboxRead = { at: ALPHA, held: { inbox, items: [webItem] }, failed: false };
    const vm = inboxVm([read], async () => null);
    const row = vm.face.rows.find((r) => r.title === "Spec doc");
    expect(row).toMatchObject({
      icon: "bookmark",
      detail: "For Projects",
      target: { to: "node", link: "keeper://d/alpha/node/n-web-1" },
      acts: [],
    });
  });

  it("picks a folder by path, asks which drive when two drives exist, and names partial failures (C4-REQ-01, C4-REQ-02, C4-REQ-04, C4-REQ-05)", async () => {
    mocks.openDialog.mockResolvedValue(["/tmp/Folder200"]);
    mocks.uploadPlan.mockResolvedValue({
      domain: "beta",
      drive: "main",
      folder: "inbox/new",
      items: [{ target: "inbox/new/Folder200/a.txt", size: 10, collides: false, refusal: null }],
      files: 1,
      folders: 1,
      bytes: 10,
      collisions: 0,
      refused: 1,
      refusal: null,
      summary: "1 file, 10 bytes, into “new”.",
      question: null,
      choices: [],
    });
    mocks.uploadRun.mockResolvedValue({
      folders: [{ target: "inbox/new/Folder200", entryId: "e-folder-200" }],
      outcomes: [
        {
          target: "inbox/new/Folder200/a.txt",
          kind: "sent",
          sentence: "Sent.",
          entryId: "e-a",
        },
        {
          target: "inbox/new/Folder200/bad.link",
          kind: "refused",
          sentence: "It is a link; pick the file it points to instead.",
        },
      ],
      sent: 1,
      waiting: 0,
      unconfirmed: 0,
      refused: 1,
      skipped: 0,
      cancelled: false,
      summary: "1 file sent, 1 not sent.",
    });

    render(<InboxPlace at={[ALPHA, BETA]} />);
    await waitFor(() => {
      const vm = inboxPlace();
      expect(vm?.face.acts.map((a) => a.id)).toEqual(["add-files", "add-folder", "add-address"]);
    });

    // Click "Add folder…" -> asks which drive because alpha and beta both have inboxes.
    const addFolder = inboxPlace()?.face.acts.find((a) => a.id === "add-folder");
    await act(async () => {
      await addFolder?.run();
    });
    expect(mocks.openDialog).toHaveBeenCalledWith({ multiple: true, directory: true });
    expect(mocks.uploadPlan).not.toHaveBeenCalled();

    const driveChoice = inboxPlace()?.face.choices?.[0];
    expect(driveChoice?.options.map((o) => o.id)).toEqual(["alpha", "beta"]);
    act(() => {
      driveChoice?.choose("beta");
    });

    const submit = inboxPlace()?.face.acts.find((a) => a.id === "continue");
    await act(async () => {
      await submit?.run();
    });

    expect(mocks.uploadPlan).toHaveBeenCalledWith("beta", "main", "inbox/new", ["/tmp/Folder200"]);
    expect(mocks.uploadRun).toHaveBeenCalledTimes(1);

    // Partial failure names the refused item in the stone's rows.
    const resultRows = inboxPlace()?.face.rows ?? [];
    expect(resultRows).toEqual([
      expect.objectContaining({
        title: "inbox/new/Folder200/bad.link",
        detail: "It is a link; pick the file it points to instead.",
        tone: "warn",
      }),
    ]);
  });

  it("adds a Google Docs address as an ordinary web-page item in the inbox (C4-REQ-01, 4.2 seam)", async () => {
    render(<InboxPlace at={[ALPHA]} />);
    await waitFor(() => {
      const vm = inboxPlace();
      expect(vm?.face.acts.some((a) => a.id === "add-address")).toBe(true);
    });

    act(() => {
      const actBtn = inboxPlace()?.face.acts.find((a) => a.id === "add-address");
      void actBtn?.run();
    });
    act(() => {
      const fields = inboxPlace()?.face.fields ?? [];
      fields[0]?.change("https://docs.google.com/document/d/1doc/edit");
    });

    const submit = inboxPlace()?.face.acts.find((a) => a.id === "add-address-submit");
    await act(async () => {
      await submit?.run();
    });

    expect(mocks.call).toHaveBeenCalledWith(
      "graph.edit",
      expect.objectContaining({
        target: { server: SERVER, domain: "alpha" },
        edit: expect.objectContaining({
          kind: "connect",
          node_id: "n-alpha-new",
          relation: "contains",
          target: expect.objectContaining({
            kind: "new",
            node_kind: "Resource",
            address: "https://docs.google.com/document/d/1doc/edit",
          }),
        }),
      }),
    );
  });
});
