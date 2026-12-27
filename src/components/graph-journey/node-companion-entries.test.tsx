/**
 * Node → conversation & node → promotion doors (story 2.6, C2-REQ-17, CV/AD-2, CV/AD-3, CV/AD-5)
 * and shared single-flight Ask runner (story 3.4, A3-REQ-05).
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import type { CoreClient } from "@/lib/core";
import type { DomainVm, GraphRiverNodeVm, GraphViewNodeOutput } from "@/lib/core/gen/operations";
import { frontendErrorReport } from "@/lib/ipc/client";
import { ASK_NOT_OPENED, ASK_TIMED_OUT, ASK_UNAVAILABLE, resetAskAboutForTest } from "./ask-about";
import type { RiverMenuEntry } from "./context-menu";
import {
  ASKS_WITHIN_MS,
  askAbout,
  type NodeCompanionActs,
  nodeCompanionEntries,
} from "./node-companion-entries";
import type {
  AskAttemptOptions,
  JourneyConversationShell,
  JourneyPromoteShell,
  TalkSubject,
} from "./shell-port";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  frontendErrorReport: vi.fn(async () => undefined),
}));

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

describe("nodeCompanionEntries (story 2.6) & askAbout (story 3.4)", () => {
  afterEach(() => {
    resetAskAboutForTest();
    vi.mocked(frontendErrorReport).mockClear();
  });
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

  it("omits deferred Ask from nodeCompanionEntries so slow/failing graph reads never delay it", async () => {
    const folder = nodeVm({ id: "n-both", title: "Winter tides", kind: "Collection" });
    const conversation: JourneyConversationShell = {
      localEnvironment: () => "env-local",
      canChat: () => true,
      openInT3: vi.fn(async () => true),
      ask: vi.fn(async () => true),
    };
    const both = [
      { drive: ALPHA, id: "n-alpha" },
      { drive: { ...ALPHA, domain: "beta" }, id: "n-beta" },
    ];
    // Ask is an immediate entry in map-menu.tsx, not deferred behind graph.view_node.
    expect(
      itemEntries(
        await nodeCompanionEntries(
          fakeClient(viewOf(folder, [])),
          both,
          folder,
          conversation,
          undefined,
          fakeActs(),
        ),
      ),
    ).toEqual([]);
    const deaf = { call: vi.fn(async () => Promise.reject(new Error("no graph"))) } as never;
    expect(
      itemEntries(
        await nodeCompanionEntries(deaf, both, folder, conversation, undefined, fakeActs()),
      ),
    ).toEqual([]);
  });

  it("enforces shared single-flight, watchdog discard, fixed refusal copy, and code-only logging", async () => {
    vi.useFakeTimers();
    try {
      const discardPendingDraft = vi.fn();
      const refuse = vi.fn();
      let resolveAsk!: (ok: boolean) => void;
      const ask = vi.fn(
        (_: TalkSubject, _opts?: AskAttemptOptions) =>
          new Promise<boolean>((resolve) => {
            resolveAsk = resolve;
          }),
      );
      let chatReady = true;
      const conversation: JourneyConversationShell = {
        localEnvironment: () => "env-local",
        canChat: () => chatReady,
        openInT3: vi.fn(async () => true),
        ask,
        discardPendingDraft,
      };
      const about: TalkSubject = { title: "Winter tides", link: "keeper://d/alpha/node/n-alpha" };

      // Single-flight blocks second concurrent call until first finishes.
      expect(askAbout(about, conversation, refuse)).toBe(true);
      expect(askAbout(about, conversation, refuse)).toBe(false);
      expect(ask).toHaveBeenCalledTimes(1);
      expect(ask).toHaveBeenCalledWith(
        about,
        expect.objectContaining({ actionId: expect.any(Number), isCurrent: expect.any(Function) }),
      );
      const firstOpts = ask.mock.calls[0]?.[1];
      expect(firstOpts?.isCurrent?.()).toBe(true);

      // Watchdog expires at 60s, invalidates isCurrent, discards scoped actionId, shows fixed timeout copy, and ignores late resolve.
      vi.advanceTimersByTime(ASKS_WITHIN_MS);
      expect(firstOpts?.isCurrent?.()).toBe(false);
      expect(discardPendingDraft).toHaveBeenCalledExactlyOnceWith(firstOpts?.actionId);
      expect(refuse).toHaveBeenCalledExactlyOnceWith(ASK_TIMED_OUT);
      resolveAsk(false);
      await Promise.resolve();
      expect(refuse).toHaveBeenCalledTimes(1);

      // Returning false discards pending draft and shows fixed refusal copy.
      refuse.mockClear();
      discardPendingDraft.mockClear();
      ask.mockResolvedValueOnce(false);
      expect(askAbout(about, conversation, refuse)).toBe(true);
      await Promise.resolve();
      expect(discardPendingDraft).toHaveBeenCalledTimes(1);
      expect(refuse).toHaveBeenCalledExactlyOnceWith(ASK_NOT_OPENED);

      // Synchronous throw is caught, discards pending draft, and releases lock.
      refuse.mockClear();
      discardPendingDraft.mockClear();
      ask.mockImplementationOnce(() => {
        throw {
          code: "INTERNAL",
          reason: "disk",
          message: "SECRET prompt keeper://d/alpha/node/n-alpha",
        };
      });
      expect(askAbout(about, conversation, refuse)).toBe(true);
      expect(discardPendingDraft).toHaveBeenCalledTimes(1);
      expect(refuse).toHaveBeenCalledExactlyOnceWith(ASK_NOT_OPENED);
      const loggedSync = JSON.stringify(vi.mocked(frontendErrorReport).mock.calls);
      expect(loggedSync).not.toContain("SECRET");
      expect(loggedSync).not.toContain("keeper://");

      // Rejection with allowlisted reason maps to fixed copy and logs code/reason only.
      refuse.mockClear();
      discardPendingDraft.mockClear();
      vi.mocked(frontendErrorReport).mockClear();
      ask.mockRejectedValueOnce({
        code: "UNAVAILABLE",
        reason: "not_running",
        message: "LEAKED_MESSAGE http://127.0.0.1:9999/?prompt=secret",
      });
      expect(askAbout(about, conversation, refuse)).toBe(true);
      await Promise.resolve();
      await Promise.resolve();
      expect(discardPendingDraft).toHaveBeenCalledTimes(1);
      expect(refuse).toHaveBeenCalledExactlyOnceWith("Companion is not running on this device.");
      const loggedAsync = JSON.stringify(vi.mocked(frontendErrorReport).mock.calls);
      expect(loggedAsync).toContain("UNAVAILABLE/not_running");
      expect(loggedAsync).not.toContain("LEAKED_MESSAGE");
      expect(loggedAsync).not.toContain("127.0.0.1");

      // Rechecks canAskAbout inside askAbout.
      refuse.mockClear();
      chatReady = false;
      expect(askAbout(about, conversation, refuse)).toBe(false);
      expect(refuse).toHaveBeenCalledExactlyOnceWith(ASK_UNAVAILABLE);

      // Watchdog starts AFTER async beforeAsk resolves, not while the user decides on unsaved changes.
      chatReady = true;
      refuse.mockClear();
      let resolveGuard!: (ok: boolean) => void;
      ask.mockResolvedValueOnce(true);
      expect(
        askAbout(about, conversation, refuse, {
          beforeAsk: () =>
            new Promise<boolean>((resolve) => {
              resolveGuard = resolve;
            }),
        }),
      ).toBe(true);
      vi.advanceTimersByTime(ASKS_WITHIN_MS * 2);
      expect(refuse).not.toHaveBeenCalled();
      resolveGuard(true);
      await Promise.resolve();
      await Promise.resolve();
      expect(ask).toHaveBeenLastCalledWith(
        about,
        expect.objectContaining({ actionId: expect.any(Number), isCurrent: expect.any(Function) }),
      );
      expect(refuse).not.toHaveBeenCalled();

      // Watchdog expiry followed by a second Ask releasing old work last: old work stays invalid
      // and never discards or refuses the second Ask (B1).
      refuse.mockClear();
      discardPendingDraft.mockClear();
      const resolvers: Array<(ok: boolean) => void> = [];
      const seenOpts: Array<{ actionId?: number; isCurrent?: () => boolean } | undefined> = [];
      ask.mockImplementation((_subj, opts) => {
        seenOpts.push(opts);
        return new Promise<boolean>((resolve) => {
          resolvers.push(resolve);
        });
      });
      const aboutSecond: TalkSubject = { title: "Second", link: "keeper://d/alpha/node/n-2" };
      expect(askAbout(about, conversation, refuse)).toBe(true);
      vi.advanceTimersByTime(ASKS_WITHIN_MS);
      expect(seenOpts[0]?.isCurrent?.()).toBe(false);
      expect(discardPendingDraft).toHaveBeenCalledExactlyOnceWith(seenOpts[0]?.actionId);

      // Start second Ask while first is still unresolved.
      refuse.mockClear();
      discardPendingDraft.mockClear();
      expect(askAbout(aboutSecond, conversation, refuse)).toBe(true);
      expect(seenOpts[1]?.actionId).not.toBe(seenOpts[0]?.actionId);
      expect(seenOpts[1]?.isCurrent?.()).toBe(true);

      // Release old Ask last -> must NOT invalidate, discard, or refuse the second Ask!
      resolvers[0](false);
      await Promise.resolve();
      expect(seenOpts[1]?.isCurrent?.()).toBe(true);
      expect(discardPendingDraft).not.toHaveBeenCalled();
      expect(refuse).not.toHaveBeenCalled();
      resolvers[1](true);
      await Promise.resolve();
      expect(refuse).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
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
