/**
 * Story 4.1 Inbox place & stone intake tests (C4-REQ-01, C4-REQ-02, C4-REQ-04, C4-REQ-05):
 * picker for files and folders by path, address addition (including Google Docs as ordinary web
 * page in 4.1), multi-drive choice, partial-failure listing, and web-page row rendering.
 */
import { act, cleanup, render, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Inbox, InboxItem } from "@/lib/drive-inbox";
import type { ConnectionDocumentVm } from "@/lib/ipc/gen/ConnectionDocumentVm";
import type { ConnectionsVm } from "@/lib/ipc/gen/ConnectionsVm";
import { clearPendingConnection, pendingConnectionStore } from "@/lib/stores/pending-connection";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import {
  connectionFixture,
  connectionsFixture,
  documentFixture,
  followingFixture,
} from "@/test/connections-fixture";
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
  connectionsSubscribe: vi.fn(),
  connectionsUnsubscribe: vi.fn(async () => undefined),
  connectionChange: vi.fn(),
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
  connectionsSubscribe: mocks.connectionsSubscribe,
  connectionsUnsubscribe: mocks.connectionsUnsubscribe,
  connectionChange: mocks.connectionChange,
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

let hearConnections: ((vm: ConnectionsVm) => void) | null = null;

function googleDoc(more: Partial<ConnectionDocumentVm> = {}): ConnectionDocumentVm {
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
    trusted: false,
    ...more,
  });
}

beforeEach(() => {
  vi.clearAllMocks();
  clearPendingConnection();
  settingsUiStore.getState().clearReveal();
  primaryViewStore.getState().setView("graph");
  hearConnections = null;
  mocks.connectionsSubscribe.mockImplementation(async (onVm: (vm: ConnectionsVm) => void) => {
    hearConnections = onVm;
    return "sub-1";
  });
  mocks.connectionChange.mockResolvedValue(null);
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

  it("adds an ordinary web address without asking to follow (C4-REQ-01)", async () => {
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
      fields[0]?.change("https://example.org/spec");
    });

    expect(mocks.connectionsSubscribe).not.toHaveBeenCalled();
    const submit = inboxPlace()?.face.acts.find((a) => a.id === "add-address-submit");
    expect(submit).toBeDefined();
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
            address: "https://example.org/spec",
          }),
        }),
      }),
    );
  });

  it("asks to follow or keep a link when adding a Google Docs address on the Inbox stone, and confirms only after the server accepts (C4-REQ-06..08)", async () => {
    const doc = googleDoc();
    render(<InboxPlace at={[ALPHA]} />);
    await waitFor(() => {
      expect(inboxPlace()?.face.acts.some((a) => a.id === "add-address")).toBe(true);
    });

    act(() => {
      void inboxPlace()
        ?.face.acts.find((a) => a.id === "add-address")
        ?.run();
    });
    act(() => {
      inboxPlace()?.face.fields?.[0]?.change("https://docs.google.com/document/d/1docStone/edit");
    });
    await waitFor(() => expect(mocks.connectionsSubscribe).toHaveBeenCalledTimes(1));

    act(() => {
      hearConnections?.(
        connectionsFixture(
          followingFixture("alpha", [connectionFixture({ name: "papers", document: doc })]),
        ),
      );
    });

    expect(inboxPlace()?.face.lead).toContain("Follow in papers");
    expect(inboxPlace()?.face.note).toContain("Google's own picker");
    expect(inboxPlace()?.face.acts.map((a) => a.id)).toEqual(["keep-link", "follow-google"]);

    const followAct = inboxPlace()?.face.acts.find((a) => a.id === "follow-google");
    await act(async () => {
      await followAct?.run();
    });
    expect(mocks.connectionChange).toHaveBeenCalledWith("alpha", {
      kind: "replace",
      name: "papers",
      was: doc,
      document: { ...doc, include: ["contacts", "folder:1existing", "file:1docStone"] },
    });
    // Still confirming before server pushes updated ConnectionsVm.
    expect(inboxPlace()?.face.lead).toContain("Waiting for the server to confirm");
    expect(inboxPlace()?.face.done).not.toBe(true);

    // Server confirms.
    act(() => {
      hearConnections?.(
        connectionsFixture(
          followingFixture("alpha", [
            connectionFixture({
              name: "papers",
              document: { ...doc, include: ["contacts", "folder:1existing", "file:1docStone"] },
              said: null,
            }),
          ]),
        ),
      );
    });
    expect(inboxPlace()?.face.done).toBe(true);
    expect(inboxPlace()?.face.lead).toBe("Followed by papers (into files/papers).");
    expect(inboxPlace()?.face.rows[0]?.detail).toContain("Google's own picker");
  });

  it("shows server refusal on the Inbox stone with Keep a link still open, and leads to Settings when no Google connection exists", async () => {
    const doc = googleDoc();
    mocks.connectionChange.mockResolvedValue({
      key: null,
      sentence: "Not saved. The server did not accept it.",
    });
    render(<InboxPlace at={[ALPHA]} />);
    await waitFor(() => {
      expect(inboxPlace()?.face.acts.some((a) => a.id === "add-address")).toBe(true);
    });

    act(() => {
      void inboxPlace()
        ?.face.acts.find((a) => a.id === "add-address")
        ?.run();
    });
    act(() => {
      inboxPlace()?.face.fields?.[0]?.change("https://docs.google.com/document/d/1docRefused/edit");
    });
    await waitFor(() => expect(mocks.connectionsSubscribe).toHaveBeenCalledTimes(1));

    act(() => {
      hearConnections?.(
        connectionsFixture(
          followingFixture("alpha", [connectionFixture({ name: "papers", document: doc })]),
        ),
      );
    });

    await act(async () => {
      await inboxPlace()
        ?.face.acts.find((a) => a.id === "follow-google")
        ?.run();
    });
    expect(inboxPlace()?.face.rows[0]?.title).toBe("Not saved. The server did not accept it.");
    const keepLink = inboxPlace()?.face.acts.find((a) => a.id === "keep-link");
    expect(keepLink).toBeDefined();
    await act(async () => {
      await keepLink?.run();
    });
    expect(mocks.call).toHaveBeenCalledWith(
      "graph.edit",
      expect.objectContaining({
        edit: expect.objectContaining({
          target: expect.objectContaining({
            address: "https://docs.google.com/document/d/1docRefused/edit",
          }),
        }),
      }),
    );

    // No Google connection -> Connect Google… opens Settings › Connections with address kept.
    act(() => {
      void inboxPlace()
        ?.face.acts.find((a) => a.id === "add-address")
        ?.run();
    });
    act(() => {
      inboxPlace()?.face.fields?.[0]?.change("https://drive.google.com/drive/folders/1noConn");
    });
    await waitFor(() => expect(mocks.connectionsSubscribe).toHaveBeenCalledTimes(2));
    act(() => {
      hearConnections?.(connectionsFixture(followingFixture("alpha", [])));
    });
    const connectAct = inboxPlace()?.face.acts.find((a) => a.id === "connect-google");
    expect(connectAct).toBeDefined();
    act(() => {
      void connectAct?.run();
    });
    expect(pendingConnectionStore.getState().draft).toEqual({
      domain: "alpha",
      provider: "google",
      include: "folder:1noConn",
      address: "https://drive.google.com/drive/folders/1noConn",
      googleKind: "folder",
    });
    expect(settingsUiStore.getState().reveal?.section).toBe("connections");
    expect(primaryViewStore.getState().view).toBe("settings");
  });
});

describe("taking an upload into the inbox back", () => {
  const PLAN = {
    domain: "alpha",
    drive: "main",
    folder: "inbox/new",
    items: [{ target: "inbox/new/a.txt", size: 10, collides: false, refusal: null }],
    files: 1,
    folders: 0,
    bytes: 10,
    collisions: 0,
    refused: 0,
    refusal: null,
    summary: "1 file, 10 bytes, into “new”.",
    question: null,
    choices: [],
  };
  const RUN = {
    folders: [],
    outcomes: [{ target: "inbox/new/a.txt", kind: "sent", sentence: "Sent.", entryId: "e-a" }],
    sent: 1,
    waiting: 0,
    unconfirmed: 0,
    refused: 0,
    skipped: 0,
    cancelled: false,
    summary: "1 file sent.",
  };
  /** An answer that comes when the test says so. */
  function later<T>() {
    let come: (value: T) => void = () => {};
    const promise = new Promise<T>((done) => {
      come = done;
    });
    return { promise, come };
  }
  const face = () => inboxPlace()?.face;
  const press = (id: string) =>
    act(
      async () =>
        void face()
          ?.acts.find((a) => a.id === id)
          ?.run(),
    );
  async function shown(at: NodeAt[]) {
    mocks.openDialog.mockResolvedValue(["/tmp/a.txt"]);
    const { rerender } = render(<InboxPlace at={at} />);
    await waitFor(() => expect(face()?.acts[0]?.id).toBe("add-files"));
    await press("add-files");
    return (next: NodeAt[]) => rerender(<InboxPlace at={next} />);
  }

  it.each([
    ["one drive", [ALPHA]],
    ["a drive that was chosen", [ALPHA, BETA]],
  ])("sends nothing when it is cancelled while keeper looks at it, with %s", async (_, at) => {
    const plan = later<typeof PLAN>();
    mocks.uploadPlan.mockReturnValue(plan.promise);
    await shown(at);
    if (at.length > 1) {
      act(() => face()?.choices?.[0].choose("alpha"));
      await press("continue");
    }
    expect(mocks.uploadPlan).toHaveBeenCalledTimes(1);
    expect(face()?.lead).toBe("Looking at what you picked…");
    act(() => face()?.cancel?.());
    await act(async () => plan.come(PLAN));
    expect(mocks.uploadRun).not.toHaveBeenCalled();
    expect(face()?.acts[0]?.id).toBe("add-files");
  });

  it("does not take the next question away when an old plan comes late", async () => {
    const plan = later<typeof PLAN>();
    mocks.uploadPlan.mockReturnValue(plan.promise);
    await shown([ALPHA]);
    act(() => face()?.cancel?.());
    await press("add-address");
    await act(async () => plan.come({ ...PLAN, refusal: "Read only." } as never));
    expect(face()?.fields?.[0]).toBeDefined();
  });

  it("says that it is stopping, and what went though it was the last file", async () => {
    const run = later<typeof RUN>();
    mocks.uploadPlan.mockResolvedValue(PLAN);
    mocks.uploadCancel.mockResolvedValue(undefined);
    mocks.uploadRun.mockReturnValue(run.promise);
    await shown([ALPHA]);
    await press("stop-upload");
    expect(mocks.uploadCancel).toHaveBeenCalledTimes(1);
    expect(face()?.lead).toMatch(/^Stopping after this file\./);
    await act(async () => run.come(RUN));
    expect(face()).toMatchObject({ lead: "1 file sent.", done: true });
  });

  it("lets the same act be pressed again as soon as it was cancelled", async () => {
    mocks.uploadPlan.mockReturnValue(later<typeof PLAN>().promise);
    mocks.openDialog.mockResolvedValue(["/tmp/a.txt"]);
    render(<InboxPlace at={[ALPHA]} />);
    await waitFor(() => expect(face()?.acts[0]?.id).toBe("add-files"));
    const ended = vi.fn();
    await act(async () => void Promise.resolve(face()?.acts[0].run()).then(ended));
    expect(ended).not.toHaveBeenCalled();
    await act(async () => face()?.cancel?.());
    expect(ended).toHaveBeenCalledWith(null);
  });

  it("can be asked to stop again when the stop did not arrive", async () => {
    mocks.uploadPlan.mockResolvedValue(PLAN);
    mocks.uploadCancel.mockRejectedValueOnce(new Error("no"));
    mocks.uploadCancel.mockResolvedValue(undefined);
    let step: (progress: unknown) => void = () => {};
    mocks.uploadRun.mockImplementation((...args: unknown[]) => {
      step = args.find((arg) => typeof arg === "function") as typeof step;
      return later<typeof RUN>().promise;
    });
    const stand = await shown([ALPHA]);
    expect(face()?.heard).toBeNull();
    let said: unknown;
    await act(async () => {
      said = await face()?.acts[0].run();
    });
    // On the question itself, so that it goes with what there is to stop.
    expect(said).toBeNull();
    expect(face()?.lead).toBe(
      `The stop did not arrive, so it goes on. Press it again. ${PLAN.summary}`,
    );
    expect(face()?.heard).toBe("The stop did not arrive, so it goes on. Press it again.");
    expect(face()?.acts[0].off).toBeNull();
    // It stays said while the upload goes on, until it is pressed again.
    act(() => step({ sentence: "Sending a.txt.", done: 5, total: 10 }));
    expect(face()?.lead).toMatch(/^The stop did not arrive.*Sending a\.txt\./);
    // Also when the inbox was away for a moment, and its question with it.
    await act(async () => stand([]));
    expect(face()?.lead ?? "").not.toMatch(/Sending/);
    await act(async () => stand([ALPHA]));
    await waitFor(() => expect(face()?.acts.some((one) => one.id === "add-files")).toBe(true));
    act(() => step({ sentence: "Sending a.txt.", done: 6, total: 10 }));
    expect(face()?.lead).toMatch(/^The stop did not arrive.*Sending a\.txt\./);
    await press("stop-upload");
    expect(face()?.lead).toMatch(/^Stopping after this file\. Sending a\.txt\./);
    expect(mocks.uploadCancel).toHaveBeenCalledTimes(2);
  });

  /** The graph's own change waits until the test lets it go. */
  function holdTheMap(op: string) {
    const wait = later<void>();
    const answer = mocks.call.getMockImplementation() as (...args: unknown[]) => Promise<unknown>;
    mocks.call.mockImplementation(async (called: string, input: Record<string, unknown>) => {
      if (called === op) await wait.promise;
      return answer(called, input);
    });
    return wait;
  }

  it("says what went when it is stopped while the files are put on the map", async () => {
    mocks.uploadPlan.mockResolvedValue(PLAN);
    mocks.uploadCancel.mockResolvedValue(undefined);
    mocks.uploadRun.mockResolvedValue(RUN);
    const wait = holdTheMap("graph.edit");
    await shown([ALPHA]);
    await press("stop-upload");
    await act(async () => wait.come());
    await waitFor(() => expect(face()).toMatchObject({ lead: "1 file sent.", done: true }));
  });

  it.each([
    ["before", "graph.find"],
    ["while", "graph.edit"],
  ])("adds no address cancelled %s it goes out, or says that it went", async (when, held) => {
    render(<InboxPlace at={[ALPHA]} />);
    await waitFor(() => expect(face()?.acts.some((a) => a.id === "add-address")).toBe(true));
    await press("add-address");
    act(() => face()?.fields?.[0].change("https://example.org/spec"));
    act(() => face()?.fields?.[1].change("The spec"));
    mocks.call.mockClear();
    const wait = holdTheMap(held);
    let said: unknown;
    let adding: Promise<void> = Promise.resolve();
    await act(async () => {
      const add = face()?.acts.find((a) => a.id === "add-address-submit");
      adding = Promise.resolve(add?.run()).then((sentence) => {
        said = sentence;
      });
    });
    await waitFor(() => expect(mocks.call.mock.calls.some(([op]) => op === held)).toBe(true));
    act(() => face()?.cancel?.());
    await act(async () => {
      wait.come();
      await adding;
    });
    if (when === "before") {
      expect(said).toBeNull();
      expect(mocks.call.mock.calls.some(([op]) => op === "graph.edit")).toBe(false);
      return;
    }
    expect(said).toBe("“The spec” had already been sent when you cancelled. Added.");
  });

  it("names the address whose sending failed after the cancel", async () => {
    render(<InboxPlace at={[ALPHA]} />);
    await waitFor(() => expect(face()?.acts.some((a) => a.id === "add-address")).toBe(true));
    await press("add-address");
    act(() => face()?.fields?.[0].change("https://example.org/spec"));
    act(() => face()?.fields?.[1].change("The spec"));
    const answer = mocks.call.getMockImplementation() as (...args: unknown[]) => Promise<unknown>;
    let fail: () => void = () => {};
    mocks.call.mockImplementation((op: string, input: Record<string, unknown>) =>
      op === "graph.edit"
        ? new Promise((_, no) => {
            fail = () => no({ code: "x", message: "The connection broke." });
          })
        : answer(op, input),
    );
    let said: unknown;
    await act(async () => {
      const add = face()?.acts.find((a) => a.id === "add-address-submit");
      void Promise.resolve(add?.run()).then((sentence) => {
        said = sentence;
      });
    });
    act(() => face()?.cancel?.());
    await act(async () => fail());
    await waitFor(() =>
      expect(said).toMatch(/^“The spec” had already been sent when you cancelled\. /),
    );
  });
});
