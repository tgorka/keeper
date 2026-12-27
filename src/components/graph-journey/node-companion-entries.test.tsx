/**
 * Node → conversation & node → promotion doors (story 2.6, C2-REQ-17, CV/AD-2, CV/AD-3, CV/AD-5).
 */
import { describe, expect, it, vi } from "vitest";
import type { CoreClient } from "@/lib/core";
import type { DomainVm, GraphRiverNodeVm, GraphViewNodeOutput } from "@/lib/core/gen/operations";
import type { RiverMenuEntry } from "./context-menu";
import {
  ASKS_WITHIN_MS,
  askAbout,
  type NodeCompanionActs,
  nodeCompanionEntries,
} from "./node-companion-entries";
import type { JourneyConversationShell, JourneyPromoteShell, TalkSubject } from "./shell-port";

const ALPHA: DomainVm = { server: "https://hq.example", domain: "alpha" };

function nodeVm(parts: Partial<GraphRiverNodeVm> = {}): GraphRiverNodeVm {
  return {
    id: "n-1",
    link: "keeper://d/alpha/node/n-1",
    kind: "Resource",
    title: "Fix the login",
    priority: "normal",
    priority_number: null,
    importance: null,
    module: null,
    tag: null,
    date: null,
    source: undefined,
    ...parts,
  };
}

function viewOf(
  node: GraphRiverNodeVm,
  properties: { key: string; value: unknown }[],
): GraphViewNodeOutput {
  return {
    ok: true,
    domain: ALPHA.domain,
    revision: "1",
    node,
    description: undefined,
    sentence: undefined,
    lifecycle: "active",
    node_revision: "1",
    parent: null,
    tags: [],
    tags_removing: [],
    properties: properties.map(({ key, value }) => ({
      key,
      value,
      display: String(value),
      kind: typeof value === "object" ? "structured" : "text",
      editable: false,
      removable: false,
      reason: null,
      lock: "none",
      pending: null,
    })),
    locator: null,
    incoming: [],
    incoming_total: 0,
    variants: [],
    variant_of: null,
    can_vary: false,
    view: null,
    editable: true,
    read_only_reason: null,
    parent_lock: null,
    queue_sentence: null,
  };
}

function itemEntries(entries: RiverMenuEntry[]) {
  return entries.filter((e): e is Extract<RiverMenuEntry, { kind: "item" }> => e.kind === "item");
}

function fakeActs(): NodeCompanionActs {
  return {
    openChat: vi.fn(),
    openPromote: vi.fn(),
    refuse: vi.fn(),
  };
}

function fakeClient(
  view: GraphViewNodeOutput,
  folderPath?: string,
  driveName = "alpha",
): Pick<CoreClient, "call"> {
  return {
    call: vi.fn(async (operation: string) => {
      if (operation === "graph.view_node") return view;
      if (operation === "graph.cypher") {
        return {
          ok: true,
          domain: ALPHA.domain,
          revision: "1",
          columns: ["folder.`okf:directory`"],
          rows: folderPath ? [[{ value: "files:alpha/e-dir" }]] : [],
          truncated: false,
          problem: null,
        };
      }
      if (operation === "files.ls") {
        return {
          folder: folderPath
            ? { id: "e-dir", drive: driveName, path: folderPath, kind: "folder", revision: "1" }
            : null,
          entries: [],
        };
      }
      throw new Error(`unexpected ${operation}`);
    }) as unknown as CoreClient["call"],
  };
}

describe("nodeCompanionEntries (story 2.6)", () => {
  it("opens keeper's own chat view for a local saved conversation when chat is reachable", async () => {
    const file = nodeVm({ id: "n-conv", title: "Fix the login" });
    const client = fakeClient(
      viewOf(file, [
        {
          key: "okf:extra",
          value: {
            type: "Chat Log",
            t3_environment: "env-local",
            t3_project: "proj-1",
            t3_thread: "t-local-1",
            part: 1,
          },
        },
      ]),
    );
    const conversation: JourneyConversationShell = {
      localEnvironment: () => "env-local",
      canChat: () => true,
      openInT3: vi.fn(async () => true),
      chat: vi.fn(async () => () => null),
    };
    const acts = fakeActs();

    const items = itemEntries(
      await nodeCompanionEntries(
        client,
        [{ drive: ALPHA, id: file.id }],
        file,
        conversation,
        undefined,
        acts,
      ),
    );
    expect(items.map((i) => i.label)).toEqual(["Open conversation"]);
    items[0].onSelect();
    expect(acts.openChat).toHaveBeenCalledWith({
      node: file,
      threadId: "t-local-1",
      environmentId: "env-local",
      title: "Fix the login",
    });
    expect(conversation.openInT3).not.toHaveBeenCalled();
  });

  it("falls back to T3's window through companion_open when keeper's chat view is not reachable", async () => {
    const file = nodeVm({ id: "n-conv", title: "Fix the login" });
    const client = fakeClient(
      viewOf(file, [
        {
          key: "okf:extra",
          value: {
            t3_environment: "env-local",
            t3_project: "proj-1",
            t3_thread: "t-local-1",
          },
        },
      ]),
    );
    const openInT3 = vi.fn(async () => true);
    const conversation: JourneyConversationShell = {
      localEnvironment: () => "env-local",
      canChat: () => false,
      openInT3,
      chat: vi.fn(async () => () => null),
    };
    const acts = fakeActs();

    const items = itemEntries(
      await nodeCompanionEntries(
        client,
        [{ drive: ALPHA, id: file.id }],
        file,
        conversation,
        undefined,
        acts,
      ),
    );
    expect(items.map((i) => i.label)).toEqual(["Open conversation in T3 Code"]);
    items[0].onSelect();
    expect(acts.openChat).not.toHaveBeenCalled();
    expect(openInT3).toHaveBeenCalledWith({ threadId: "t-local-1", environmentId: "env-local" });
  });

  it("labels another machine's T3 conversation and opens it as a linked conversation (2.3)", async () => {
    const file = nodeVm({ id: "n-remote", title: "Remote audit" });
    const client = fakeClient(
      viewOf(file, [
        {
          key: "okf:extra",
          value: {
            t3_environment: "env-other-machine",
            t3_project: "proj-remote",
            t3_thread: "t-remote-9",
          },
        },
      ]),
    );
    const openInT3 = vi.fn(async () => {
      throw {
        code: "UNAVAILABLE",
        reason: "peer_unreachable",
        message: "The other machine did not answer — it may be asleep or offline.",
      };
    });
    const conversation: JourneyConversationShell = {
      localEnvironment: () => "env-local",
      canChat: () => true,
      openInT3,
      chat: vi.fn(async () => () => null),
    };
    const acts = fakeActs();

    const items = itemEntries(
      await nodeCompanionEntries(
        client,
        [{ drive: ALPHA, id: file.id }],
        file,
        conversation,
        undefined,
        acts,
      ),
    );
    expect(items.map((i) => i.label)).toEqual(["Open conversation (another machine)"]);
    items[0].onSelect();
    await Promise.resolve();
    expect(acts.openChat).not.toHaveBeenCalled();
    expect(openInT3).toHaveBeenCalledWith({
      threadId: "t-remote-9",
      environmentId: "env-other-machine",
    });
    expect(acts.refuse).toHaveBeenCalledWith(
      "The other machine did not answer — it may be asleep or offline.",
    );
  });

  it("says so when a question about a node is never answered, and takes the next one", async () => {
    vi.useFakeTimers();
    try {
      const ask = vi.fn((_: TalkSubject) => new Promise<boolean>(() => {}));
      const conversation: JourneyConversationShell = {
        localEnvironment: () => "env-local",
        canChat: () => true,
        openInT3: vi.fn(async () => true),
        ask,
      };
      const refuse = vi.fn();
      const about = { title: "Winter tides", link: "keeper://d/alpha/node/n-1" };
      askAbout(about, conversation, refuse);
      vi.advanceTimersByTime(ASKS_WITHIN_MS - 1);
      askAbout(about, conversation, refuse);
      expect(ask).toHaveBeenCalledOnce();
      expect(refuse).not.toHaveBeenCalled();
      vi.advanceTimersByTime(1);
      expect(refuse).toHaveBeenCalledExactlyOnceWith(
        "The conversation has not opened yet. Look at Companion before you ask again.",
      );
      ask.mockResolvedValueOnce(true);
      askAbout(about, conversation, refuse);
      expect(ask).toHaveBeenCalledTimes(2);
      await vi.runAllTimersAsync();
      expect(refuse).toHaveBeenCalledOnce();
    } finally {
      vi.useRealTimers();
    }
  });

  it("begins a conversation about any node, by title and link, in the first drive that has it", async () => {
    const folder = nodeVm({ id: "n-both", title: "Winter tides", kind: "Collection" });
    const ask = vi.fn(async (_: TalkSubject) => true);
    let connected = true;
    const conversation: JourneyConversationShell = {
      localEnvironment: () => "env-local",
      canChat: () => connected,
      openInT3: vi.fn(async () => true),
      ask,
    };
    const acts = fakeActs();
    const both = [
      { drive: ALPHA, id: "n-alpha" },
      { drive: { ...ALPHA, domain: "beta" }, id: "n-beta" },
    ];
    const listed = async (client = fakeClient(viewOf(folder, [])), shell = conversation) =>
      itemEntries(await nodeCompanionEntries(client, both, folder, shell, undefined, acts));
    const [entry] = await listed();
    expect(entry.label).toBe("Ask about this…");
    entry.onSelect();
    // Nothing else of the node goes along.
    expect(ask.mock.calls).toEqual([
      [{ title: "Winter tides", link: "keeper://d/alpha/node/n-alpha" }],
    ]);
    expect(acts.refuse).not.toHaveBeenCalled();

    // Pressed twice in a hurry it is one conversation, and one again once that has opened.
    let open = (_: boolean) => {};
    ask.mockImplementationOnce(() => new Promise((done) => (open = done)));
    const pressed = (times: number) =>
      vi.waitFor(() => {
        entry.onSelect();
        expect(ask).toHaveBeenCalledTimes(times);
      });
    await pressed(2);
    entry.onSelect();
    expect(ask).toHaveBeenCalledTimes(2);
    open(true);
    await pressed(3);
    await Promise.resolve();

    // It needs nothing the graph says of the node; what refuses it says why.
    const deaf = { call: vi.fn(async () => Promise.reject(new Error("no graph"))) } as never;
    ask.mockRejectedValue({ message: "The companion is asleep." });
    (await listed(deaf))[0].onSelect();
    await vi.waitFor(() => expect(acts.refuse).toHaveBeenCalledWith("The companion is asleep."));

    // Not while the companion is away, and not where no conversation can be begun.
    connected = false;
    expect(await listed()).toEqual([]);
    connected = true;
    expect(await listed(undefined, { ...conversation, ask: undefined })).toEqual([]);
  });

  it("never links a file by title or Chat Log type alone without all three t3_* fields", async () => {
    const file = nodeVm({ id: "n-fake", title: "Fix the login" });
    const client = fakeClient(
      viewOf(file, [
        {
          key: "okf:extra",
          value: { type: "Chat Log", title: "Fix the login", t3_thread: "only-thread" },
        },
      ]),
    );
    const conversation: JourneyConversationShell = {
      localEnvironment: () => "env-local",
      canChat: () => true,
      openInT3: vi.fn(async () => true),
    };
    const items = itemEntries(
      await nodeCompanionEntries(
        client,
        [{ drive: ALPHA, id: file.id }],
        file,
        conversation,
        undefined,
        fakeActs(),
      ),
    );
    expect(items).toEqual([]);
  });

  it("offers Promote… on a session folder node and on a saved conversation inside one, never outside", async () => {
    const promote: JourneyPromoteShell = {
      target: vi.fn(async (_domain, _drive, path, allowInside) => {
        if (
          path === "60-sessions/active/2026-08-12-alpha" ||
          (allowInside && path.startsWith("60-sessions/active/2026-08-12-alpha/"))
        ) {
          return {
            rootId: "files-alpha",
            sessionId: "sess-1",
            title: "Alpha session",
            sessionPath: "active/2026-08-12-alpha",
            unavailable: null,
          };
        }
        return null;
      }),
      panel: vi.fn(async () => () => null),
    };
    const conversation: JourneyConversationShell = {
      localEnvironment: () => "env-local",
      canChat: () => true,
      openInT3: vi.fn(async () => true),
      chat: vi.fn(async () => () => null),
    };

    // 1. Session folder node -> Promote… (allowInside = false)
    const sessionFolder = nodeVm({
      id: "n-sess",
      kind: "Collection",
      title: "2026-08-12-alpha",
    });
    const acts1 = fakeActs();
    const folderItems = itemEntries(
      await nodeCompanionEntries(
        fakeClient(
          viewOf(sessionFolder, [{ key: "okf:directory", value: "files:alpha/e-dir" }]),
          "60-sessions/active/2026-08-12-alpha",
        ),
        [{ drive: ALPHA, id: sessionFolder.id }],
        sessionFolder,
        conversation,
        promote,
        acts1,
      ),
    );
    expect(folderItems.map((i) => i.label)).toEqual(["Promote…"]);
    folderItems[0].onSelect();
    expect(acts1.openPromote).toHaveBeenCalledWith({
      node: sessionFolder,
      rootId: "files-alpha",
      sessionId: "sess-1",
      sessionTitle: "Alpha session",
    });

    // 2. Saved conversation inside the session -> BOTH Open conversation AND Promote…
    const savedInSession = nodeVm({ id: "n-conv-in", title: "Alpha talk" });
    const acts2 = fakeActs();
    const convInItems = itemEntries(
      await nodeCompanionEntries(
        fakeClient(
          viewOf(savedInSession, [
            {
              key: "okf:extra",
              value: {
                t3_environment: "env-local",
                t3_project: "proj-1",
                t3_thread: "t-1",
              },
            },
          ]),
          "60-sessions/active/2026-08-12-alpha/conversations",
        ),
        [{ drive: ALPHA, id: savedInSession.id }],
        savedInSession,
        conversation,
        promote,
        acts2,
      ),
    );
    expect(convInItems.map((i) => i.label)).toEqual(["Open conversation", "Promote…"]);
    convInItems[1].onSelect();
    expect(acts2.openPromote).toHaveBeenCalledWith({
      node: savedInSession,
      rootId: "files-alpha",
      sessionId: "sess-1",
      sessionTitle: "Alpha session",
    });

    // 3. Saved conversation moved outside any session folder -> Open conversation ONLY (no Promote…)
    const savedOutside = nodeVm({ id: "n-conv-out", title: "Moved talk" });
    const convOutItems = itemEntries(
      await nodeCompanionEntries(
        fakeClient(
          viewOf(savedOutside, [
            {
              key: "okf:extra",
              value: {
                t3_environment: "env-local",
                t3_project: "proj-1",
                t3_thread: "t-2",
              },
            },
          ]),
          "10-notes/archive",
        ),
        [{ drive: ALPHA, id: savedOutside.id }],
        savedOutside,
        conversation,
        promote,
        fakeActs(),
      ),
    );
    expect(convOutItems.map((i) => i.label)).toEqual(["Open conversation"]);

    // 4. Session folder whose zone is not kept on this device -> Promote… disabled with reason
    const unavailablePromote: JourneyPromoteShell = {
      target: vi.fn(async () => ({
        rootId: null,
        sessionId: null,
        title: "2026-08-12-alpha",
        sessionPath: "active/2026-08-12-alpha",
        unavailable:
          "Keep this drive's sessions folder on this device to promote files from this session.",
      })),
      panel: vi.fn(async () => () => null),
    };
    const unavailItems = itemEntries(
      await nodeCompanionEntries(
        fakeClient(
          viewOf(sessionFolder, [{ key: "okf:directory", value: "files:alpha/e-dir" }]),
          "60-sessions/active/2026-08-12-alpha",
        ),
        [{ drive: ALPHA, id: sessionFolder.id }],
        sessionFolder,
        conversation,
        unavailablePromote,
        fakeActs(),
      ),
    );
    expect(unavailItems).toHaveLength(1);
    expect(unavailItems[0].why).toContain("Keep this drive's sessions folder on this device");
  });
});
