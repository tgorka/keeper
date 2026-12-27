/**
 * Story 4.1 (epic-inbox-drop) tests:
 * - C4-REQ-01: Inbox place, flag, and stone take files, folders, and web addresses by drop & paste.
 * - C4-REQ-02: Desktop OS drops go by path via `filesShell.uploadPlan` / `uploadRun`.
 * - C4-REQ-03: Drops on another stone go to `inbox/new` with `keeper:target` pointing to that stone.
 * - C4-REQ-04: Partial failures name every item that did not arrive.
 * - C4-REQ-05 & INV-1: Multiple drives ask the person to choose and never cross domains.
 */
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { useRef } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { CoreClient } from "@/lib/core";
import type { DomainVm, GraphRiverNodeVm, GraphRiverStoneVm } from "@/lib/core/gen/operations";
import type { ConnectionChange } from "@/lib/ipc/gen/ConnectionChange";
import type { ConnectionDocumentVm } from "@/lib/ipc/gen/ConnectionDocumentVm";
import type { ConnectionRefusedVm } from "@/lib/ipc/gen/ConnectionRefusedVm";
import type { ConnectionsVm } from "@/lib/ipc/gen/ConnectionsVm";
import type { UploadPlanVm } from "@/lib/ipc/gen/UploadPlanVm";
import type { UploadRunVm } from "@/lib/ipc/gen/UploadRunVm";
import {
  connectionFixture,
  connectionsFixture,
  documentFixture,
  followingFixture,
} from "@/test/connections-fixture";
import type { Atlas } from "./atlas";
import { InboxDropDialog } from "./inbox-drop-dialog";
import { hitDropTarget } from "./inbox-drop-resolve";
import type { PlaceVm } from "./places/contract";
import type { JourneyConnectionsShell, JourneyFilesShell, WindowFileDropEvent } from "./shell-port";
import { type InboxDropRequest, useInboxDrop } from "./use-inbox-drop";

const ALPHA: DomainVm = { server: "https://hq.example", domain: "alpha" };
const BETA: DomainVm = { server: "https://hq.example", domain: "beta" };

function makeStone(id: string, title: string, module?: string): GraphRiverStoneVm {
  return {
    node: {
      id,
      title,
      kind: "Collection",
      link: `keeper://d/alpha/node/${id}`,
      priority: "normal",
      module: module ?? null,
    },
    entries: 0,
    collections: 0,
    below_priority: 0,
    hidden_edges: 0,
    hidden_nodes: 0,
    role: "child",
    unfolded: false,
    view: { mode: "names", rows: 0, sort: "priority", stored: false },
    rows: [],
  };
}

function makeInboxClient() {
  const edits: Array<{ domain: string; edit: unknown }> = [];
  let made = 0;
  const call = vi.fn(async (op: string, input: Record<string, unknown>) => {
    const target = input.target as { server: string; domain: string };
    const dom = target.domain;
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
    if (op === "graph.find" && input.kind === "Vocabulary") {
      return { count: 1, groups: [] };
    }
    if (op === "graph.view_node") {
      const node = String(input.node);
      if (node === `n-${dom}-inbox`) {
        return {
          node: { id: node, kind: "Collection", title: "Inbox" },
          parent: { id: `n-${dom}-root` },
          properties: [{ key: "okf:directory", value: `files:${dom}/e-${dom}-inbox` }],
        };
      }
      return {
        node: { id: node, kind: "Collection", title: "Projects" },
        parent: { id: `n-${dom}-root` },
        properties: [{ key: "okf:directory", value: `files:${dom}/e-${dom}-projects` }],
      };
    }
    if (op === "files.ls") {
      const entry = String(input.entry);
      if (entry === `e-${dom}-inbox`) {
        return {
          folder: {
            id: entry,
            drive: "main",
            path: "inbox",
            name: "inbox",
            kind: "dir",
            parent_id: `e-${dom}-root`,
          },
          entries: [
            {
              id: `e-${dom}-new`,
              drive: "main",
              path: "inbox/new",
              name: "new",
              kind: "dir",
              parent_id: entry,
              node: { id: `n-${dom}-new`, title: "new", lifecycle: "active" },
            },
          ],
        };
      }
      if (entry === `e-${dom}-projects`) {
        return {
          folder: {
            id: entry,
            drive: "main",
            path: "Projects",
            name: "Projects",
            kind: "dir",
            parent_id: `e-${dom}-root`,
          },
          entries: [],
        };
      }
      return {
        folder: { id: entry, drive: "main", path: "inbox/new", name: "new", kind: "dir" },
        entries: [],
      };
    }
    if (op === "graph.edit") {
      made += 1;
      edits.push({ domain: dom, edit: input.edit });
      return { ok: true, kept: true, created_node: `n-${dom}-made-${made}`, sentence: "Added." };
    }
    if (op === "files.put") return { outcome: "accepted", entry_id: "e-put" };
    throw new Error(`unexpected op ${op}`);
  });
  return { client: { call } as unknown as CoreClient, edits };
}

function makePlan(overrides: Partial<UploadPlanVm> = {}): UploadPlanVm {
  return {
    domain: "alpha",
    drive: "main",
    folder: "inbox/new",
    items: [
      {
        target: "inbox/new/archive-50mb.bin",
        size: 50 * 1024 * 1024,
        collides: false,
        refusal: null,
      },
    ],
    files: 1,
    folders: 0,
    bytes: 50 * 1024 * 1024,
    collisions: 0,
    refused: 0,
    refusal: null,
    summary: "1 file, 52.4 MB, into “new”.",
    question: null,
    choices: [],
    ...overrides,
  };
}

function makeRun(overrides: Partial<UploadRunVm> = {}): UploadRunVm {
  return {
    outcomes: [
      {
        target: "inbox/new/archive-50mb.bin",
        kind: "sent",
        sentence: "Sent.",
        entryId: "e-big-50mb",
      },
    ],
    folders: [],
    sent: 1,
    waiting: 0,
    unconfirmed: 0,
    refused: 0,
    skipped: 0,
    cancelled: false,
    summary: "1 file sent.",
    ...overrides,
  };
}

afterEach(() => {
  cleanup();
});

describe("hitDropTarget", () => {
  it("recognises Inbox place stone, Inbox strip, pinned Inbox flag, Inbox folder stone, and other stones", () => {
    const stones = [makeStone("n-inbox", "Inbox", "inbox"), makeStone("n-proj", "Projects")];
    const container = document.createElement("div");
    container.innerHTML = `
      <div data-place-stone="inbox"><span id="in-place"></span></div>
      <div data-place-strip="inbox"><span id="in-strip"></span></div>
      <div data-place-pin="inbox"><span id="in-pin"></span></div>
      <li data-stone="n-inbox"><span id="in-inbox-stone"></span></li>
      <li data-stone="n-proj"><span id="in-proj"></span></li>
      <li data-stone="journey-search"><span id="in-search"></span></li>
    `;
    const ctx = { stones, placeHereId: null, inFolderId: null, viewEl: container };
    expect(hitDropTarget(container.querySelector("#in-place"), ctx)?.kind).toBe("inbox");
    expect(hitDropTarget(container.querySelector("#in-strip"), ctx)?.kind).toBe("inbox");
    expect(hitDropTarget(container.querySelector("#in-pin"), ctx)?.kind).toBe("inbox");
    expect(hitDropTarget(container.querySelector("#in-inbox-stone"), ctx)).toMatchObject({
      kind: "inbox",
      stoneId: "n-inbox",
    });
    expect(hitDropTarget(container.querySelector("#in-proj"), ctx)).toMatchObject({
      kind: "stone",
      stoneId: "n-proj",
      title: "Projects",
    });
    expect(hitDropTarget(container.querySelector("#in-search"), ctx)).toBeNull();
  });
});

describe("InboxDropDialog", () => {
  it("uploads dropped folder & large file by path into inbox/new with keeper:target on another stone (C4-REQ-02, C4-REQ-03)", async () => {
    const { client, edits } = makeInboxClient();
    const uploadPlan = vi.fn(async () =>
      makePlan({
        files: 201,
        folders: 1,
        summary: "201 files, 55 MB, into “new”.",
      }),
    );
    const uploadRun = vi.fn(async () =>
      makeRun({
        folders: [{ target: "inbox/new/Batch", entryId: "e-batch" }],
        outcomes: [
          {
            target: "inbox/new/Batch/file-001.txt",
            kind: "sent",
            sentence: "Sent.",
            entryId: "e-inner",
          },
          {
            target: "inbox/new/archive-50mb.bin",
            kind: "sent",
            sentence: "Sent.",
            entryId: "e-big",
          },
        ],
        sent: 201,
        summary: "201 files sent.",
      }),
    );
    const shell: JourneyFilesShell = {
      rename: vi.fn(),
      deletePlan: vi.fn(),
      delete: vi.fn(),
      uploadPlan,
      uploadRun,
      uploadCancel: vi.fn(),
    };
    const onDone = vi.fn();
    const onClose = vi.fn();
    const request: InboxDropRequest = {
      kind: "paths",
      sources: ["/tmp/Batch", "/tmp/archive-50mb.bin"],
      targetTitle: "Projects",
      places: [{ drive: ALPHA, id: "n-alpha-projects" }],
    };

    render(
      <InboxDropDialog
        request={request}
        client={client}
        filesShell={shell}
        onClose={onClose}
        onDone={onDone}
      />,
    );

    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(uploadPlan).toHaveBeenCalledWith("alpha", "main", "inbox/new", [
      "/tmp/Batch",
      "/tmp/archive-50mb.bin",
    ]);
    expect(uploadRun).toHaveBeenCalledTimes(1);
    expect(onDone).toHaveBeenCalledTimes(1);
    expect(edits).toEqual([
      {
        domain: "alpha",
        edit: {
          kind: "add_entry",
          entry_id: "e-batch",
          text: undefined,
          target: "n-alpha-projects",
        },
      },
      {
        domain: "alpha",
        edit: {
          kind: "add_entry",
          entry_id: "e-big",
          text: undefined,
          target: "n-alpha-projects",
        },
      },
    ]);
  });

  it("names every item that did not arrive on partial failure (C4-REQ-04)", async () => {
    const { client } = makeInboxClient();
    const shell: JourneyFilesShell = {
      rename: vi.fn(),
      deletePlan: vi.fn(),
      delete: vi.fn(),
      uploadPlan: vi.fn(async () => makePlan({ refused: 1 })),
      uploadRun: vi.fn(async () =>
        makeRun({
          outcomes: [
            { target: "inbox/new/good.txt", kind: "sent", sentence: "Sent.", entryId: "e-good" },
            {
              target: "inbox/new/bad-link",
              kind: "refused",
              sentence: "It is a link; pick the file it points to instead.",
            },
          ],
          sent: 1,
          refused: 1,
          summary: "1 file sent, 1 not sent.",
        }),
      ),
    };
    const onClose = vi.fn();
    render(
      <InboxDropDialog
        request={{
          kind: "paths",
          sources: ["/tmp/good.txt", "/tmp/bad-link"],
          targetTitle: null,
          places: [{ drive: ALPHA, id: null }],
        }}
        client={client}
        filesShell={shell}
        onClose={onClose}
        onDone={vi.fn()}
      />,
    );

    const list = await screen.findByRole("list", { name: "Items that did not arrive" });
    expect(list.textContent).toContain("inbox/new/bad-link");
    expect(list.textContent).toContain("It is a link");
    expect(onClose).not.toHaveBeenCalled();
  });

  it("stops after the file under way when the files come by their bytes, and says what went", async () => {
    const { client } = makeInboxClient();
    let read: () => void = () => {};
    const first = new Promise<void>((done) => {
      read = done;
    });
    const file = (name: string, before?: Promise<void>) =>
      ({
        name,
        arrayBuffer: async () => {
          await before;
          return new ArrayBuffer(1);
        },
      }) as unknown as File;
    const second = file("b.txt");
    const bytes = vi.spyOn(second, "arrayBuffer");
    const onClose = vi.fn();
    render(
      <InboxDropDialog
        request={{
          kind: "files",
          files: [file("a.txt", first), second],
          targetTitle: null,
          places: [{ drive: ALPHA, id: null }],
        }}
        client={client}
        onClose={onClose}
        onDone={vi.fn()}
      />,
    );
    // Neither closes it: the file under way would go on unseen.
    const close = await screen.findByRole("button", { name: "Close" });
    expect((close as HTMLButtonElement).disabled).toBe(true);
    fireEvent.keyDown(window, { key: "Escape" });
    fireEvent.click(screen.getByRole("button", { name: "Stop after this file" }));
    read();
    expect(await screen.findByText("1 file added, 1 not added.")).toBeDefined();
    expect(screen.getByText(/b\.txt: Not sent: the upload was cancelled\./)).toBeDefined();
    expect(bytes).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
  });

  it("asks the person to choose a drive when more than one drive matches and keeps domain isolation (C4-REQ-05, INV-1)", async () => {
    const { client, edits } = makeInboxClient();
    const uploadPlan = vi.fn(async () => makePlan({ domain: "beta" }));
    const uploadRun = vi.fn(async () => makeRun());
    const shell: JourneyFilesShell = {
      rename: vi.fn(),
      deletePlan: vi.fn(),
      delete: vi.fn(),
      uploadPlan,
      uploadRun,
    };
    const onClose = vi.fn();
    render(
      <InboxDropDialog
        request={{
          kind: "paths",
          sources: ["/tmp/archive-50mb.bin"],
          targetTitle: "Projects",
          places: [
            { drive: ALPHA, id: "n-alpha-projects" },
            { drive: BETA, id: "n-beta-projects" },
          ],
        }}
        client={client}
        filesShell={shell}
        onClose={onClose}
        onDone={vi.fn()}
      />,
    );

    expect(uploadPlan).not.toHaveBeenCalled();
    fireEvent.click(screen.getByLabelText(/beta/i));
    fireEvent.click(screen.getByRole("button", { name: "Add to inbox" }));

    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(uploadPlan).toHaveBeenCalledWith("beta", "main", "inbox/new", ["/tmp/archive-50mb.bin"]);
    // INV-1: every graph edit stayed inside beta with beta's target node.
    expect(edits).toEqual([
      {
        domain: "beta",
        edit: {
          kind: "add_entry",
          entry_id: "e-big-50mb",
          text: undefined,
          target: "n-beta-projects",
        },
      },
    ]);
  });

  it("puts a dropped ordinary web address (or published Google Form) into inbox/new without a follow question (C4-REQ-01, C4-REQ-03)", async () => {
    const { client, edits } = makeInboxClient();
    const onClose = vi.fn();
    const connectionsShell: JourneyConnectionsShell = {
      subscribe: vi.fn(async () => "s1"),
      unsubscribe: vi.fn(async () => undefined),
      change: vi.fn(async () => null),
      leadToNewGoogleConnection: vi.fn(() => true),
    };
    render(
      <InboxDropDialog
        request={{
          kind: "address",
          address: "https://docs.google.com/forms/d/e/1FAIpQLSe/viewform",
          defaultTitle: "docs.google.com — viewform",
          targetTitle: "Projects",
          places: [{ drive: ALPHA, id: "n-alpha-projects" }],
        }}
        client={client}
        connectionsShell={connectionsShell}
        onClose={onClose}
        onDone={vi.fn()}
      />,
    );

    expect(screen.queryByRole("button", { name: "Follow" })).toBeNull();
    expect(connectionsShell.subscribe).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Add to inbox" }));
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(edits).toEqual([
      {
        domain: "alpha",
        edit: {
          kind: "connect",
          node_id: "n-alpha-new",
          relation: "contains",
          outgoing: true,
          target: {
            kind: "new",
            node_kind: "Resource",
            title: "docs.google.com — viewform",
            address: "https://docs.google.com/forms/d/e/1FAIpQLSe/viewform",
          },
        },
      },
      {
        domain: "alpha",
        edit: {
          kind: "connect",
          node_id: "n-alpha-made-1",
          relation: "keeper:target",
          outgoing: true,
          target: { kind: "existing", id: "n-alpha-projects" },
        },
      },
    ]);
  });
});

function makeGoogleDoc(more: Partial<ConnectionDocumentVm> = {}): ConnectionDocumentVm {
  return documentFixture({
    provider: "google",
    account: "ada",
    secret: "op://connections/ada",
    include: ["contacts", "folder:1existing"],
    branch: null,
    direction: "both",
    every: "1h",
    runner: "runner-1",
    target: "files/papers",
    keepDays: null,
    trusted: true,
    ...more,
  });
}

function makeConnectionsHarness(initial: ConnectionsVm) {
  let listener: ((vm: ConnectionsVm) => void) | null = null;
  const change = vi.fn<
    (domain: string, change: ConnectionChange) => Promise<ConnectionRefusedVm | null>
  >(async () => null);
  const leadToNewGoogleConnection = vi.fn(() => true);
  const shell: JourneyConnectionsShell = {
    subscribe: vi.fn(async (onVm) => {
      listener = onVm;
      onVm(structuredClone(initial));
      return "sub-1";
    }),
    unsubscribe: vi.fn(async () => undefined),
    change,
    leadToNewGoogleConnection,
  };
  return {
    shell,
    change,
    leadToNewGoogleConnection,
    emit(next: ConnectionsVm) {
      act(() => listener?.(structuredClone(next)));
    },
  };
}

describe("InboxDropDialog Google address follow (Story 4.2: C4-REQ-06..08)", () => {
  it("asks to follow or keep a link; keeping a link matches 4.1 behavior", async () => {
    const { client, edits } = makeInboxClient();
    const doc = makeGoogleDoc();
    const harness = makeConnectionsHarness(
      connectionsFixture(
        followingFixture("alpha", [connectionFixture({ name: "papers", document: doc })]),
      ),
    );
    const onClose = vi.fn();
    render(
      <InboxDropDialog
        request={{
          kind: "address",
          address: "https://docs.google.com/document/d/1xyzDoc/edit",
          defaultTitle: "docs.google.com — 1xyzDoc",
          targetTitle: "Projects",
          places: [{ drive: ALPHA, id: "n-alpha-projects" }],
        }}
        client={client}
        connectionsShell={harness.shell}
        onClose={onClose}
        onDone={vi.fn()}
      />,
    );

    expect(screen.getByText(/Recognised Google Docs document/)).toBeVisible();
    expect(screen.getByText(/Google's own picker must still allow this file/)).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Keep a link" }));
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(harness.change).not.toHaveBeenCalled();
    expect(edits).toHaveLength(2);
    expect(edits[0]?.edit).toMatchObject({
      target: { address: "https://docs.google.com/document/d/1xyzDoc/edit" },
    });
  });

  it("follows in a single Google connection, waits for server confirmation, and displays picker notice", async () => {
    const { client } = makeInboxClient();
    const doc = makeGoogleDoc();
    const harness = makeConnectionsHarness(
      connectionsFixture(
        followingFixture("alpha", [connectionFixture({ name: "papers", document: doc })]),
      ),
    );
    let resolveChange: ((value: ConnectionRefusedVm | null) => void) | null = null;
    harness.change.mockImplementation(
      () =>
        new Promise((resolve) => {
          resolveChange = resolve;
        }),
    );
    const onDone = vi.fn();
    render(
      <InboxDropDialog
        request={{
          kind: "address",
          address: "https://docs.google.com/document/d/1xyzDoc/edit",
          defaultTitle: "docs.google.com — 1xyzDoc",
          targetTitle: null,
          places: [{ drive: ALPHA, id: null }],
        }}
        client={client}
        connectionsShell={harness.shell}
        onClose={vi.fn()}
        onDone={onDone}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Follow" }));
    expect(screen.getByRole("status")).toHaveTextContent("Sending to papers");
    expect(screen.queryByText(/Followed by/)).toBeNull();
    expect(onDone).not.toHaveBeenCalled();

    expect(harness.change).toHaveBeenCalledWith("alpha", {
      kind: "replace",
      name: "papers",
      was: doc,
      document: { ...doc, include: ["contacts", "folder:1existing", "file:1xyzDoc"] },
    });

    // Server resolves RPC with null, but ConnectionsVm still says "Saving…" -> must not claim followed!
    await act(async () => {
      resolveChange?.(null);
    });
    harness.emit(
      connectionsFixture(
        followingFixture("alpha", [
          connectionFixture({
            name: "papers",
            document: { ...doc, include: ["contacts", "folder:1existing", "file:1xyzDoc"] },
            said: "Saving…",
          }),
        ]),
      ),
    );
    expect(screen.getByRole("status")).toHaveTextContent("Waiting for the server to confirm");
    expect(screen.queryByText(/Followed by/)).toBeNull();
    expect(onDone).not.toHaveBeenCalled();

    // Server confirms (said: null, current: true, include has file:1xyzDoc).
    harness.emit(
      connectionsFixture(
        followingFixture("alpha", [
          connectionFixture({
            name: "papers",
            document: { ...doc, include: ["contacts", "folder:1existing", "file:1xyzDoc"] },
            said: null,
          }),
        ]),
      ),
    );
    expect(await screen.findByRole("status")).toHaveTextContent(
      "Followed by papers (into files/papers).",
    );
    expect(
      screen.getByText(/Google's own picker must still allow this file for papers/),
    ).toBeVisible();
    expect(onDone).toHaveBeenCalledTimes(1);
  });

  it("lets the person choose when several Google connections exist on the drive", async () => {
    const { client } = makeInboxClient();
    const papers = makeGoogleDoc({ target: "files/papers" });
    const letters = makeGoogleDoc({
      account: "ada-letters",
      target: "files/letters",
      secret: null,
      runner: "runner-2",
    });
    const harness = makeConnectionsHarness(
      connectionsFixture(
        followingFixture("alpha", [
          connectionFixture({ name: "papers", document: papers }),
          connectionFixture({ name: "letters", document: letters }),
        ]),
      ),
    );
    render(
      <InboxDropDialog
        request={{
          kind: "address",
          address: "https://drive.google.com/drive/folders/1sharedFolder",
          defaultTitle: "drive.google.com — 1sharedFolder",
          targetTitle: null,
          places: [{ drive: ALPHA, id: null }],
        }}
        client={client}
        connectionsShell={harness.shell}
        onClose={vi.fn()}
        onDone={vi.fn()}
      />,
    );

    const followBtn = screen.getByRole("button", { name: "Follow" });
    expect(followBtn).toBeDisabled();
    fireEvent.click(screen.getByLabelText(/letters/i));
    expect(followBtn).toBeEnabled();
    expect(screen.getByText(/runner-2's Google sign-in picker/)).toBeVisible();
    expect(screen.getByText(/files inside it/)).toBeVisible();

    fireEvent.click(followBtn);
    await waitFor(() => expect(harness.change).toHaveBeenCalledTimes(1));
    expect(harness.change).toHaveBeenCalledWith("alpha", {
      kind: "replace",
      name: "letters",
      was: letters,
      document: { ...letters, include: [...letters.include, "folder:1sharedFolder"] },
    });
  });

  it("leads to creating a Google connection with the address kept when the drive has none", () => {
    const { client } = makeInboxClient();
    const harness = makeConnectionsHarness(connectionsFixture(followingFixture("alpha", [])));
    const onClose = vi.fn();
    render(
      <InboxDropDialog
        request={{
          kind: "address",
          address: "https://docs.google.com/spreadsheets/d/1sheet_9/edit#gid=0",
          defaultTitle: "docs.google.com — 1sheet_9",
          targetTitle: null,
          places: [{ drive: ALPHA, id: null }],
        }}
        client={client}
        connectionsShell={harness.shell}
        onClose={onClose}
        onDone={vi.fn()}
      />,
    );

    expect(screen.getByText(/This drive has no Google connection yet/)).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Connect Google…" }));
    expect(harness.leadToNewGoogleConnection).toHaveBeenCalledWith({
      domain: "alpha",
      provider: "google",
      include: "file:1sheet_9",
      address: "https://docs.google.com/spreadsheets/d/1sheet_9/edit#gid=0",
      googleKind: "file",
    });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("tells who may change connections before choosing when the person cannot change them", () => {
    const { client } = makeInboxClient();
    const fixed =
      "Only an owner of this drive changes its connections, and the server says you are none.";
    const harness = makeConnectionsHarness(
      connectionsFixture(
        followingFixture(
          "alpha",
          [connectionFixture({ name: "papers", document: makeGoogleDoc() })],
          {
            fixed,
            again: true,
          },
        ),
      ),
    );
    render(
      <InboxDropDialog
        request={{
          kind: "address",
          address: "https://docs.google.com/document/d/1docId/edit",
          defaultTitle: "docs.google.com — 1docId",
          targetTitle: null,
          places: [{ drive: ALPHA, id: null }],
        }}
        client={client}
        connectionsShell={harness.shell}
        onClose={vi.fn()}
        onDone={vi.fn()}
      />,
    );

    expect(screen.getByRole("status")).toHaveTextContent(fixed);
    expect(screen.queryByRole("button", { name: "Follow" })).toBeNull();
    expect(screen.getByRole("button", { name: "Keep a link" })).toBeEnabled();
  });

  it("says when the document is already followed and does not add it twice", () => {
    const { client } = makeInboxClient();
    const existing = makeGoogleDoc({ include: ["contacts", "file:1docId"] });
    const harness = makeConnectionsHarness(
      connectionsFixture(
        followingFixture("alpha", [connectionFixture({ name: "papers", document: existing })]),
      ),
    );
    render(
      <InboxDropDialog
        request={{
          kind: "address",
          address: "https://docs.google.com/document/d/1docId/edit",
          defaultTitle: "docs.google.com — 1docId",
          targetTitle: null,
          places: [{ drive: ALPHA, id: null }],
        }}
        client={client}
        connectionsShell={harness.shell}
        onClose={vi.fn()}
        onDone={vi.fn()}
      />,
    );

    expect(screen.getByRole("status")).toHaveTextContent(
      "Already followed by papers (into files/papers).",
    );
    expect(screen.queryByRole("button", { name: "Follow" })).toBeNull();
    expect(harness.change).not.toHaveBeenCalled();
  });

  it("does not overwrite a concurrent change elsewhere and leaves Keep a link open on server refusal", async () => {
    const { client, edits } = makeInboxClient();
    const initialDoc = makeGoogleDoc({ every: "1h" });
    const changedElsewhere = makeGoogleDoc({ every: "15m" });
    const harness = makeConnectionsHarness(
      connectionsFixture(
        followingFixture("alpha", [connectionFixture({ name: "papers", document: initialDoc })]),
      ),
    );
    harness.change.mockResolvedValue({
      key: null,
      sentence:
        "This connection was changed elsewhere meanwhile. Close the form to see how it stands, and make your change again.",
    });
    const onClose = vi.fn();
    render(
      <InboxDropDialog
        request={{
          kind: "address",
          address: "https://docs.google.com/document/d/1docRace/edit",
          defaultTitle: "docs.google.com — 1docRace",
          targetTitle: null,
          places: [{ drive: ALPHA, id: null }],
        }}
        client={client}
        connectionsShell={harness.shell}
        onClose={onClose}
        onDone={vi.fn()}
      />,
    );

    // Someone else edits the connection before the user clicks Follow.
    harness.emit(
      connectionsFixture(
        followingFixture("alpha", [
          connectionFixture({ name: "papers", document: changedElsewhere }),
        ]),
      ),
    );

    fireEvent.click(screen.getByRole("button", { name: "Follow" }));
    // Must pass the initial snapshot as `was` so Rust detects the concurrent edit.
    await waitFor(() => expect(harness.change).toHaveBeenCalledTimes(1));
    expect(harness.change).toHaveBeenCalledWith("alpha", {
      kind: "replace",
      name: "papers",
      was: initialDoc,
      document: { ...initialDoc, include: [...initialDoc.include, "file:1docRace"] },
    });

    expect(await screen.findByRole("alert")).toHaveTextContent("changed elsewhere meanwhile");
    // Choice to keep a link stays open after refusal.
    fireEvent.click(screen.getByRole("button", { name: "Keep a link" }));
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(edits).toHaveLength(1);
  });

  it("does not claim followed when offline (waiting until online) and leaves Keep a link open", async () => {
    const { client } = makeInboxClient();
    const doc = makeGoogleDoc();
    const harness = makeConnectionsHarness(
      connectionsFixture(
        followingFixture("alpha", [connectionFixture({ name: "papers", document: doc })], {
          current: false,
        }),
      ),
    );
    harness.change.mockImplementation(async () => {
      harness.emit(
        connectionsFixture(
          followingFixture(
            "alpha",
            [
              connectionFixture({
                name: "papers",
                document: { ...doc, include: [...doc.include, "file:1offlineDoc"] },
                said: "Waiting. It is saved when this device is online.",
              }),
            ],
            { current: false },
          ),
        ),
      );
      return null;
    });
    render(
      <InboxDropDialog
        request={{
          kind: "address",
          address: "https://docs.google.com/document/d/1offlineDoc/edit",
          defaultTitle: "docs.google.com — 1offlineDoc",
          targetTitle: null,
          places: [{ drive: ALPHA, id: null }],
        }}
        client={client}
        connectionsShell={harness.shell}
        onClose={vi.fn()}
        onDone={vi.fn()}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Follow" }));
    expect(await screen.findByRole("status")).toHaveTextContent(
      "Waiting. It is saved when this device is online.",
    );
    expect(screen.queryByText(/Followed by/)).toBeNull();
    expect(screen.getByRole("button", { name: "Keep a link" })).toBeEnabled();
  });
});

describe("useInboxDrop", () => {
  it("opens an inbox drop request on desktop OS file drop, URL drop, and paste on Inbox place", async () => {
    const capture: {
      fireOsDrop: ((event: WindowFileDropEvent) => void) | null;
      latestRequest: InboxDropRequest | null;
      clear: () => void;
    } = { fireOsDrop: null, latestRequest: null, clear: () => {} };
    const onPasteStoneAddress = vi.fn();
    const onRefuse = vi.fn();
    const stones = [makeStone("n-proj", "Projects")];
    const inboxPlace: PlaceVm = {
      id: "inbox",
      title: "Inbox",
      icon: "download",
      cloth: "amber",
      folders: ["keeper://d/alpha/node/n-alpha-inbox", "keeper://d/beta/node/n-beta-inbox"],
      reading: { tone: "quiet", text: "Nothing waits" },
      face: { acts: [], rows: [], links: [], empty: "" },
      ties: [],
    };
    const atlas = {
      drives: [ALPHA, BETA],
      foldersOf: (id: string) => (id === "n-proj" ? [{ drive: ALPHA, id: "n-alpha-proj" }] : []),
    } as unknown as Atlas;

    function Harness({ placeHere }: { placeHere: PlaceVm | null }) {
      const viewRef = useRef<HTMLElement>(null);
      const drop = useInboxDrop({
        viewRef,
        atlas,
        hiddenDrives: [],
        stones,
        current: stones[0],
        standing: false,
        placeHere,
        inFolder: null,
        inboxPlace,
        modalOpen: false,
        filesShell: {
          rename: vi.fn(),
          deletePlan: vi.fn(),
          delete: vi.fn(),
          onFileDrop: async (cb) => {
            capture.fireOsDrop = cb;
            return () => {};
          },
        },
        onRefuse,
        onPasteStoneAddress,
      });
      capture.latestRequest = drop.request;
      capture.clear = drop.clear;
      return (
        <section ref={viewRef} {...drop.dragProps}>
          <div data-place-stone="inbox">Inbox</div>
          <div data-stone="n-proj">Projects</div>
        </section>
      );
    }

    const { rerender } = render(<Harness placeHere={inboxPlace} />);
    await waitFor(() => expect(capture.fireOsDrop).not.toBeNull());

    // 1. OS drop on Inbox place with two drives -> opens paths request with both drives.
    const inboxEl = screen.getByText("Inbox");
    const origElementFromPoint = document.elementFromPoint;
    document.elementFromPoint = () => inboxEl;
    try {
      capture.fireOsDrop?.({ type: "drop", paths: ["/tmp/folder"], position: { x: 10, y: 10 } });
    } finally {
      document.elementFromPoint = origElementFromPoint;
    }
    await waitFor(() => expect(capture.latestRequest?.kind).toBe("paths"));
    expect(capture.latestRequest?.places.map((p) => p.drive.domain)).toEqual(["alpha", "beta"]);

    // 2. Paste a web address while standing on Inbox place -> opens address request.
    const pasteEvent = new Event("paste", { bubbles: true, cancelable: true }) as ClipboardEvent;
    Object.defineProperty(pasteEvent, "clipboardData", {
      value: {
        files: [],
        getData: (t: string) => (t === "text/plain" ? "https://example.org/a" : ""),
      },
    });
    // What came first keeps its place until it is done: its answer is for its own files.
    inboxEl.dispatchEvent(pasteEvent);
    await waitFor(() => expect(onRefuse).toHaveBeenCalledTimes(1));
    expect(capture.latestRequest?.kind).toBe("paths");
    act(() => capture.clear());
    inboxEl.dispatchEvent(pasteEvent);
    await waitFor(() => expect(capture.latestRequest?.kind).toBe("address"));
    expect(capture.latestRequest).toMatchObject({
      kind: "address",
      address: "https://example.org/a",
      targetTitle: null,
    });

    // 3. DOM drop of a URL on Projects stone -> opens address request with Projects as target.
    act(() => capture.clear());
    rerender(<Harness placeHere={null} />);
    const projEl = screen.getByText("Projects");
    fireEvent.drop(projEl, {
      dataTransfer: {
        types: ["text/uri-list"],
        files: [],
        getData: (t: string) => (t === "text/uri-list" ? "https://example.org/spec" : ""),
      },
    });
    await waitFor(() => expect(capture.latestRequest?.targetTitle).toBe("Projects"));
    expect(capture.latestRequest).toMatchObject({
      kind: "address",
      address: "https://example.org/spec",
      places: [{ drive: ALPHA, id: "n-alpha-proj" }],
    });

    // 4. Paste a web address on Projects stone -> delegates to existing onPasteStoneAddress.
    const pasteOnStone = new Event("paste", { bubbles: true, cancelable: true }) as ClipboardEvent;
    Object.defineProperty(pasteOnStone, "clipboardData", {
      value: {
        files: [],
        getData: (t: string) => (t === "text/plain" ? "https://example.org/b" : ""),
      },
    });
    projEl.dispatchEvent(pasteOnStone);
    expect(onPasteStoneAddress).toHaveBeenCalledWith(
      expect.objectContaining({ id: "n-proj" }) as GraphRiverNodeVm,
      "https://example.org/b",
    );
  });
});
