/**
 * The conversation as a place on the map (D-122): when there is one, what it is called, strict row
 * matching, local neighbour enrichment, deduplication, round-robin ordering, coalescing/cooldowns
 * and failure isolation.
 */
import { act, cleanup, render, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PlaceVm } from "@/components/graph-journey/places/contract";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import { NO_VIEW } from "@/lib/ipc/companion-inside";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import type { ProjectLinks, SessionHere } from "@/lib/people/sessions";
import * as sessions from "@/lib/people/sessions";
import { accountsStore } from "@/lib/stores/accounts";
import { companionStore, resetCompanionForTest } from "@/lib/stores/companion";
import { companionInsideStore, resetCompanionInsideForTest } from "@/lib/stores/companion-inside";
import {
  companionMachine,
  companionPage,
  companionProject,
  companionStatus,
  companionThread,
  linkedThread,
} from "../../../dev/companion-fixture";
import type { SavedNodeResolution } from "./companion-saved";
import * as savedNodes from "./companion-saved";
import {
  ConversationPlace,
  conversationVm,
  matchConversationRow,
  neighboursOf,
  PARTIAL_NEIGHBOURS_NOTE,
} from "./conversation";
import {
  type CompanionNeighboursVm,
  canonicalGitHubPullUrl,
  lookupPendingPull,
  NEIGHBOURS_BUSY_RETRY_MS,
  NEIGHBOURS_COALESCE_MS,
  resetConversationNeighboursForTest,
} from "./conversation-neighbours";
import { publishedStore, showPlaces } from "./published";

const GUIDE = companionProject("guide", "Field guide", "field-guide");
const row = (id: string, parts: Partial<ThreadRowVm> = {}) =>
  companionThread(id, { title: "Restore map position", project: GUIDE, ...parts });
const SESSION: SessionHere = {
  server: "https://hq.example",
  domain: "harbor",
  node: "n-session",
  title: "Field guide",
  active: true,
  projects: [GUIDE.key],
  rooms: [],
  people: [],
  drive: "harbor",
  folder: "2026-12-01-field-guide",
  stone: "keeper://d/harbor/node/n-session",
};
const LINKS: ProjectLinks = {
  sessions: [SESSION],
  rooms: [
    {
      session: SESSION,
      written: "#pier:example.org",
      at: {
        address: "#pier:example.org",
        uri: "matrix:r/pier:example.org",
        rooms: [
          { accountId: "a-1", roomId: "!r", name: "Pier\u202Eplan", network: null },
          { accountId: "a-2", roomId: "!r", name: "Pier plan", network: null },
        ],
      } as never,
    },
    { session: SESSION, written: "#gone:example.org", at: null },
  ],
  people: [
    {
      session: SESSION,
      written: "20-people/ana.md",
      state: "here",
      name: "Ana",
      link: "keeper://d/harbor/node/n-ana",
    },
    { session: SESSION, written: "20-people/ben.md", state: "here", name: "Ben", link: null },
    { session: SESSION, written: "../out.md", state: "outside" },
  ],
  more: 0,
};
const SAVED: SavedNodeResolution = {
  kind: "node",
  server: "https://hq.example",
  link: "keeper://d/harbor/node/n-saved",
  domain: "harbor",
  nodeId: "n-saved",
  title: "Restore map position",
};

const EMPTY_NEIGHBOURS: CompanionNeighboursVm = { nodes: [], pulls: [], partial: false };

const place = (): PlaceVm | undefined =>
  publishedStore.getState().places.find(({ id }) => id === "conversation");
const lives = (threadId: string | null, environmentId: string | null = "env-fixture") =>
  companionInsideStore.setState({
    main: true,
    vm: { state: "ready", place: "inside", threadId, environmentId },
  });

type NeighboursFn = (input: {
  environmentId: string;
  threadId: string;
}) => Promise<CompanionNeighboursVm>;
let neighboursCall: ReturnType<typeof vi.fn<NeighboursFn>>;

beforeEach(() => {
  resetConversationNeighboursForTest();
  neighboursCall = vi.fn<NeighboursFn>(async () => EMPTY_NEIGHBOURS);
  resetCoreClientForTest(
    createCoreClient({
      call: async (operation, input) => {
        if (operation === "companion.neighbours") {
          return await neighboursCall(input as { environmentId: string; threadId: string });
        }
        throw new Error(`unexpected core call: ${operation}`);
      },
      watch: async () => 1,
      cancel: async () => {},
      describe: async () => ({
        appVersion: "test",
        catalogueDigest: "",
        moduleDigests: {},
        operations: [],
      }),
    }),
  );
  resetCompanionForTest(true);
  resetCompanionInsideForTest({ main: true });
  companionStore.setState({
    status: companionStatus(null),
    active: companionPage([
      row("t-a", { saved: "keeper://d/harbor/path/a.md" }),
      row("t-b", { title: " " }),
    ]),
  });
  showPlaces([]);
  vi.spyOn(sessions, "projectLinks").mockResolvedValue({ of: { [GUIDE.key]: LINKS }, unread: [] });
  vi.spyOn(savedNodes, "readSavedConversationNodes").mockResolvedValue({
    byThread: new Map(),
    presentDomains: new Set(["harbor"]),
    unread: [],
  });
  vi.spyOn(savedNodes, "resolveSavedNode").mockReturnValue(SAVED);
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
  resetCoreClientForTest();
  resetConversationNeighboursForTest();
  vi.restoreAllMocks();
});

describe("canonicalGitHubPullUrl", () => {
  it("builds exact canonical github.com pull URLs for valid ASCII slugs and safe integers", () => {
    expect(canonicalGitHubPullUrl("tgorka/keeper", 42)).toBe(
      "https://github.com/tgorka/keeper/pull/42",
    );
    expect(canonicalGitHubPullUrl("acme-org/.github", 1)).toBe(
      "https://github.com/acme-org/.github/pull/1",
    );
  });

  it.each([
    ["tgorka/keeper", 0],
    ["tgorka/keeper", -3],
    ["tgorka/keeper", 1.5],
    ["tgorka/keeper", Number.NaN],
    ["tgorka/keeper", Number.MAX_SAFE_INTEGER + 1],
    ["", 1],
    ["tgorka", 1],
    ["tgorka/keeper/extra", 1],
    ["../keeper", 1],
    ["tgorka/..", 1],
    ["tgorka/.", 1],
    ["user:pass@github.com/o", 1],
    ["tgorka/keeper?tab=files", 1],
    ["tgorka/keeper#top", 1],
    ["tgorka%2Fkeeper/a", 1],
    ["аcme/repo", 1],
    ["tgorka/keep er", 1],
    ["tgorka/keeper\n", 1],
  ] as const)("rejects hostile or invalid pull target %s #%s", (repository, number) => {
    expect(canonicalGitHubPullUrl(repository, number)).toBeNull();
  });
});

describe("its neighbours", () => {
  it("preserves the existing order with no enrichment, and leaves rooms out", () => {
    const links = neighboursOf(row("t-a"), SAVED, LINKS);
    expect(links.map(({ verb, title }) => `${verb}: ${title}`)).toEqual([
      "Saved in: Restore map position",
      "Works in: Field guide",
      "Person: Ana",
    ]);
    expect(links.map(({ target }) => target.to)).toEqual(["node", "node", "node"]);
    expect(neighboursOf(row("t-a"), SAVED, LINKS, EMPTY_NEIGHBOURS).map((l) => l.verb)).toEqual([
      "Saved in",
      "Works in",
      "Person",
    ]);
    const hides = { ...SESSION, title: "Pier\u202Eplan", folder: "2026\u200B-pier" };
    const [link] = neighboursOf(row("t-b"), null, { ...LINKS, sessions: [hides] });
    expect([link.title, link.detail]).toEqual(["Pier\uFFFDplan", "2026\uFFFD-pier"]);
  });

  it("are none where nothing is known: no file that is gone, no person the map has no stone of", () => {
    expect(neighboursOf(row("t-a"), { kind: "unkept" }, undefined)).toEqual([]);
    const gone = { kind: "gone", domain: "harbor", sentence: "Gone." } as const;
    expect(neighboursOf(row("t-a"), gone, { ...LINKS, sessions: [], rooms: [] })).toHaveLength(1);
  });

  it("emits one of each nonempty kind in table order, then round-robins the rest", () => {
    const confirmPull = vi.fn();
    const secondSession: SessionHere = {
      ...SESSION,
      node: "n-session-2",
      title: "Winter dock",
      folder: "2026-11-01-winter-dock",
      stone: "keeper://d/harbor/node/n-session-2",
    };
    const enriched: CompanionNeighboursVm = {
      nodes: [
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-c1",
          title: "first.ts",
          kind: "changed",
        },
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-c2",
          title: "second.ts",
          kind: "changed",
        },
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-c3",
          title: "third.ts",
          kind: "changed",
        },
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-note-1",
          title: "Release notes",
          kind: "note",
        },
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-note-2",
          title: "Pier\u202Ebrief",
          kind: "note",
        },
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-cora",
          title: "Cora",
          kind: "person",
        },
      ],
      pulls: [
        { repository: "tgorka/keeper", number: 42 },
        { repository: "tgorka/keeper", number: 41 },
      ],
      partial: false,
    };

    const links = neighboursOf(
      row("t-a"),
      SAVED,
      { ...LINKS, sessions: [SESSION, secondSession] },
      enriched,
      confirmPull,
    );

    expect(links.map(({ verb, title, icon }) => `${verb} (${icon}): ${title}`)).toEqual([
      // Round 0: one of each nonempty kind in exact table order
      "Saved in (file): Restore map position",
      "Changed (file): first.ts",
      "Pull request (arrow): tgorka/keeper #42",
      "Names (file): Release notes",
      "Person (person): Cora",
      "Works in (folder): Field guide",
      // Round 1
      "Changed (file): second.ts",
      "Pull request (arrow): tgorka/keeper #41",
      "Names (file): Pier\uFFFDbrief",
      "Person (person): Ana",
      "Works in (folder): Winter dock",
      // Round 2
      "Changed (file): third.ts",
    ]);

    // Stable IDs independent of bank position.
    expect(links.slice(0, 6).map(({ id }) => id)).toEqual([
      "saved",
      "changed:harbor:n-c1",
      "pr:tgorka/keeper#42",
      "note:harbor:n-note-1",
      "person:keeper://d/harbor/node/n-cora",
      "session:harbor:n-session",
    ]);

    // Pull request closure passes only the link ID and shows "Opens github.com".
    const pr = links[2];
    expect(pr.detail).toBe("Opens github.com");
    expect(pr.target.to).toBe("elsewhere");
    if (pr.target.to === "elsewhere") pr.target.run();
    expect(confirmPull).toHaveBeenCalledWith("pr:tgorka/keeper#42");
  });

  it("applies collision priority Saved > Person > Changed > Names and preserves merged provenance", () => {
    const enriched: CompanionNeighboursVm = {
      nodes: [
        // Collides with SAVED (n-saved)
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-saved",
          title: "saved-file.md",
          kind: "changed",
        },
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-saved",
          title: "Saved note",
          kind: "note",
        },
        // Collides with session Person Ana (n-ana)
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-ana",
          title: "ana.md",
          kind: "changed",
        },
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-ana",
          title: "Ana note",
          kind: "note",
        },
        // Collides Changed vs Names on n-file
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-file",
          title: "guide.md",
          kind: "changed",
        },
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-file",
          title: "Guide",
          kind: "note",
        },
      ],
      pulls: [],
      partial: false,
    };

    const links = neighboursOf(row("t-a"), SAVED, LINKS, enriched);
    expect(links.map(({ id, verb, detail }) => [id, verb, detail])).toEqual([
      ["saved", "Saved in", "Changed · Named"],
      ["changed:harbor:n-file", "Changed", "Named"],
      ["person:keeper://d/harbor/node/n-ana", "Person", "Changed · Named"],
      ["session:harbor:n-session", "Works in", "2026-12-01-field-guide"],
    ]);
  });

  it("deduplicates nodes by (server, domain, nodeId), never by title, and pulls by lowercase repo + number", () => {
    const enriched: CompanionNeighboursVm = {
      nodes: [
        // Same title, different nodeId -> both kept.
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-1",
          title: "Plan",
          kind: "changed",
        },
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-2",
          title: "Plan",
          kind: "changed",
        },
        // Same (domain, nodeId) on a DIFFERENT server -> NOT deduplicated!
        {
          server: "https://other.example",
          domain: "harbor",
          nodeId: "n-1",
          title: "Plan",
          kind: "changed",
        },
        // Same (server, domain, nodeId) -> deduplicated!
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-1",
          title: "Plan renamed",
          kind: "changed",
        },
      ],
      pulls: [
        { repository: "Tgorka/Keeper", number: 7 },
        { repository: "tgorka/keeper", number: 7 },
        // Hostile pull silently dropped.
        { repository: "evil/../../x", number: 9 },
      ],
      partial: false,
    };

    const savedWithoutServer: SavedNodeResolution = {
      kind: "node",
      link: "keeper://d/harbor/node/n-2",
      domain: "harbor",
      nodeId: "n-2",
      title: "Saved Plan",
    };

    const links = neighboursOf(row("t-a"), savedWithoutServer, undefined, enriched);
    // n-2 (no server on saved) merges with (hq.example, harbor, n-2); n-1 on hq.example and other.example stay distinct.
    expect(links.map(({ verb, id, drive, detail }) => [verb, id, drive?.server, detail])).toEqual([
      ["Saved in", "saved", "https://hq.example", "Changed"],
      ["Changed", "changed:harbor:n-1", "https://hq.example", undefined],
      ["Pull request", "pr:tgorka/keeper#7", undefined, "Opens github.com"],
      ["Changed", "changed:harbor:n-1@https://other.example", "https://other.example", undefined],
    ]);
  });
});

describe("matchConversationRow", () => {
  const birch = companionMachine("env-birch");
  const localRow = row("t-same");
  const remoteRow = linkedThread(birch, "t-same", { title: "Remote same ID" });

  it("requires machine.here when environmentId is null and never picks a remote row", () => {
    expect(matchConversationRow("t-same", null, [remoteRow], undefined)).toBeNull();
    expect(matchConversationRow("t-same", null, [remoteRow, localRow], undefined)).toBe(localRow);
  });

  it("matches machine.environmentId strictly when provided", () => {
    expect(matchConversationRow("t-same", "env-birch", [localRow, remoteRow], undefined)).toBe(
      remoteRow,
    );
    expect(matchConversationRow("t-same", "env-far", [localRow, remoteRow], undefined)).toBeNull();
  });

  it("deduplicates identical (environmentId, id) across active and other, and rejects ambiguous matches", () => {
    const activeCopy = row("t-same", { title: "Fresh copy" });
    const otherCopy = row("t-same", { title: "Older copy" });
    expect(matchConversationRow("t-same", "env-fixture", [activeCopy], [otherCopy])).toBe(
      activeCopy,
    );

    const otherLocal = row("t-same", {
      machine: { environmentId: "env-second", label: "", here: true, oldMs: null },
    });
    expect(matchConversationRow("t-same", null, [localRow], [otherLocal])).toBeNull();
  });
});

describe("the place", () => {
  const INSIDE = { vm: NO_VIEW, opening: null, refusal: null, access: true };
  const READY = { ...NO_VIEW, state: "ready", threadId: "t-a" } as const;

  it("is there while the view is inside, is asked for, or was refused; and never without access", () => {
    expect(conversationVm(INSIDE, null, [])).toBeNull();
    expect(conversationVm({ ...INSIDE, vm: READY }, null, [])).not.toBeNull();
    expect(conversationVm({ ...INSIDE, opening: { threadId: "t-a" } }, null, [])).not.toBeNull();
    expect(conversationVm({ ...INSIDE, refusal: "It is asleep." }, null, [])).not.toBeNull();
    expect(conversationVm({ ...INSIDE, vm: { ...READY, place: "window" } }, null, [])).toBeNull();
    expect(conversationVm({ ...INSIDE, vm: READY, access: false }, null, [])).toBeNull();
  });

  it("is not held by a refusal once the conversation is in its own window, but by one on its way", () => {
    const apart = { ...INSIDE, vm: { ...READY, place: "window" as const }, refusal: "Asleep." };
    expect(conversationVm(apart, null, [])).toBeNull();
    expect(conversationVm({ ...apart, opening: { threadId: "t-b" } }, null, [])).not.toBeNull();
  });

  it("is called what the row says as plain text, and carries note even with zero links", () => {
    const named = (title: string) =>
      conversationVm({ ...INSIDE, vm: READY }, row("t-a", { title }), [])?.title;
    expect(named("Plan\u202E<b>\u0007")).toBe("Plan\uFFFD<b>\uFFFD");
    expect(named(" ")).toBe("Untitled conversation");
    expect(conversationVm({ ...INSIDE, vm: READY }, null, [])?.title).toBe("Conversation");
    const fresh = { ...INSIDE, opening: { prompt: "" } };
    expect(conversationVm(fresh, null, [])?.title).toBe("New conversation");
    const withNote = conversationVm(
      { ...INSIDE, vm: READY },
      row("t-a"),
      [],
      PARTIAL_NEIGHBOURS_NOTE,
    );
    expect(withNote?.face.links).toEqual([]);
    expect(withNote?.face.note).toBe(PARTIAL_NEIGHBOURS_NOTE);
    expect(withNote?.ties).toEqual([]);
  });
});

describe("the feed", () => {
  it("says nothing without a conversation, and reads nothing until the person stands there", async () => {
    render(<ConversationPlace />);
    expect(place()).toBeUndefined();
    act(() => lives("t-a"));
    expect(place()).toMatchObject({ title: "Restore map position", face: { links: [] }, ties: [] });
    expect(place()?.face.draw).toBeTypeOf("function");
    expect(sessions.projectLinks).not.toHaveBeenCalled();
    expect(savedNodes.readSavedConversationNodes).not.toHaveBeenCalled();
    expect(neighboursCall).not.toHaveBeenCalled();
    act(() => showPlaces(["conversation"]));
    await waitFor(() => expect(place()?.face.links).toHaveLength(3));
    expect(sessions.projectLinks).toHaveBeenCalledWith([GUIDE.key]);
    expect(neighboursCall).toHaveBeenCalledWith({ environmentId: "env-fixture", threadId: "t-a" });
  });

  it("never calls readSavedConversationNodes when unsaved, and adds no ties", async () => {
    neighboursCall.mockResolvedValue({
      nodes: [
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-c1",
          title: "changed.ts",
          kind: "changed",
        },
      ],
      pulls: [{ repository: "tgorka/keeper", number: 12 }],
      partial: false,
    });
    render(<ConversationPlace />);
    act(() => {
      showPlaces(["conversation"]);
      lives("t-b");
    });
    await waitFor(() =>
      expect(place()?.face.links.map(({ verb }) => verb)).toEqual([
        "Changed",
        "Pull request",
        "Person",
        "Works in",
      ]),
    );
    expect(savedNodes.readSavedConversationNodes).not.toHaveBeenCalled();
    expect(place()?.ties).toEqual([]);
    expect(lookupPendingPull("pr:tgorka/keeper#12")?.url).toBe(
      "https://github.com/tgorka/keeper/pull/12",
    );
  });

  it("follows T3 Code to another conversation: its title, and only its own neighbours", async () => {
    render(<ConversationPlace />);
    act(() => {
      showPlaces(["conversation"]);
      lives("t-a");
    });
    await waitFor(() => expect(place()?.face.links).toHaveLength(3));
    act(() => lives("t-b"));
    expect(place()?.title).toBe("Untitled conversation");
    expect(place()?.face.links.map(({ verb }) => verb)).toEqual(["Works in", "Person"]);
  });

  it("has no row for another machine's conversation with an unmatched env, and makes zero neighbour calls for linked machines", async () => {
    const birch = companionMachine("env-birch");
    const remote = linkedThread(birch, "t-remote", {
      title: "Graft pears",
      project: GUIDE,
    });
    const remoteProjectKey = remote.project.key;
    vi.spyOn(sessions, "projectLinks").mockResolvedValue({
      of: { [remoteProjectKey]: LINKS },
      unread: [],
    });
    companionStore.setState({
      active: companionPage([row("t-a"), remote]),
    });

    render(<ConversationPlace />);
    act(() => {
      showPlaces(["conversation"]);
      lives("t-a", "env-far");
    });
    expect(place()).toMatchObject({ title: "Conversation", face: { links: [], note: null } });
    expect(neighboursCall).not.toHaveBeenCalled();

    // Opening the linked machine's row shows its title & existing project sessions/people, never calling companion.neighbours.
    act(() => lives("t-remote", "env-birch"));
    await waitFor(() => expect(place()?.face.links).toHaveLength(2));
    expect(place()?.title).toBe("Graft pears");
    expect(place()?.face.note).toBeNull();
    expect(neighboursCall).not.toHaveBeenCalled();
  });

  it("leaves existing links usable and sets the quiet note on failed or partial snapshots, even on zero links", async () => {
    vi.spyOn(sessions, "projectLinks").mockResolvedValue({ of: {}, unread: [] });
    neighboursCall.mockRejectedValueOnce({
      code: "UNAVAILABLE",
      reason: "timeout",
      message: "Timed out",
      retryable: true,
    });
    const first = render(<ConversationPlace />);
    act(() => {
      showPlaces(["conversation"]);
      lives("t-b");
    });
    await waitFor(() => expect(place()?.face.note).toBe(PARTIAL_NEIGHBOURS_NOTE));
    expect(place()?.face.links).toEqual([]);
    first.unmount();

    // Now with existing links usable on a partial response:
    vi.spyOn(sessions, "projectLinks").mockResolvedValue({
      of: { [GUIDE.key]: LINKS },
      unread: [],
    });
    neighboursCall.mockResolvedValueOnce({ nodes: [], pulls: [], partial: true });
    act(() => lives("t-a"));
    render(<ConversationPlace />);
    act(() => showPlaces(["conversation"]));
    await waitFor(() => {
      expect(place()?.face.links).toHaveLength(3);
      expect(place()?.face.note).toBe(PARTIAL_NEIGHBOURS_NOTE);
    });
  });

  it("discards late neighbour responses on rapid thread switch and clears pending pulls on leave", async () => {
    let resolveA!: (value: CompanionNeighboursVm) => void;
    let resolveB!: (value: CompanionNeighboursVm) => void;
    neighboursCall
      .mockImplementationOnce(
        () =>
          new Promise<CompanionNeighboursVm>((resolve) => {
            resolveA = resolve;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise<CompanionNeighboursVm>((resolve) => {
            resolveB = resolve;
          }),
      );

    render(<ConversationPlace />);
    act(() => {
      showPlaces(["conversation"]);
      lives("t-a");
    });
    await waitFor(() => expect(neighboursCall).toHaveBeenCalledTimes(1));

    // Switch rapidly to t-b before t-a answers.
    act(() => lives("t-b"));
    await waitFor(() => expect(neighboursCall).toHaveBeenCalledTimes(2));

    // t-b resolves first with its own PR; then late t-a resolves and must be discarded.
    await act(async () => {
      resolveB({ nodes: [], pulls: [{ repository: "tgorka/keeper", number: 2 }], partial: false });
    });
    await waitFor(() =>
      expect(place()?.face.links.some(({ id }) => id === "pr:tgorka/keeper#2")).toBe(true),
    );
    expect(lookupPendingPull("pr:tgorka/keeper#2")).not.toBeNull();

    await act(async () => {
      resolveA({ nodes: [], pulls: [{ repository: "tgorka/keeper", number: 1 }], partial: false });
      await new Promise((done) => setTimeout(done, 0));
    });
    expect(place()?.face.links.some(({ id }) => id === "pr:tgorka/keeper#1")).toBe(false);
    expect(place()?.face.links.some(({ id }) => id === "pr:tgorka/keeper#2")).toBe(true);
    expect(lookupPendingPull("pr:tgorka/keeper#1")).toBeNull();

    // Leaving the stone clears cached UI results and pending PRs.
    act(() => showPlaces([]));
    expect(lookupPendingPull("pr:tgorka/keeper#2")).toBeNull();
    expect(place()?.face.links.some(({ id }) => id === "pr:tgorka/keeper#2")).toBe(false);
  });

  it("retries once after cooldown on neighbours_busy without hammering, and stops when hidden", async () => {
    vi.useFakeTimers();
    const busyError = {
      code: "REFUSED",
      reason: "neighbours_busy",
      message: "Busy.",
      retryable: true,
    };
    neighboursCall.mockRejectedValueOnce(busyError).mockResolvedValueOnce({
      nodes: [],
      pulls: [{ repository: "tgorka/keeper", number: 55 }],
      partial: false,
    });

    render(<ConversationPlace />);
    act(() => {
      showPlaces(["conversation"]);
      lives("t-b");
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(1);
    expect(place()?.face.note).toBe(PARTIAL_NEIGHBOURS_NOTE);

    // Before cooldown elapses: no hammer.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_BUSY_RETRY_MS - 100);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(1);

    // At cooldown: one trailing retry runs and clears the partial note.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(100);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(2);
    expect(place()?.face.note).toBeNull();
    expect(place()?.face.links.some(({ id }) => id === "pr:tgorka/keeper#55")).toBe(true);

    // A second busy refusal followed by another busy refusal must not loop.
    neighboursCall.mockRejectedValue(busyError);
    act(() => {
      companionStore.setState({
        active: companionPage([row("t-a"), row("t-b", { title: " ", updatedAtMs: 500 })]),
      });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(3);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_BUSY_RETRY_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(4);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_BUSY_RETRY_MS * 4);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(4);

    // Leaving the stone stops any further background polling.
    act(() => showPlaces([]));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_BUSY_RETRY_MS * 4);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(4);
  });

  it("coalesces rapid updatedAtMs churn and refreshes on run completion and account changes", async () => {
    vi.useFakeTimers();
    companionStore.setState({
      active: companionPage([row("t-b", { title: " ", updatedAtMs: 100, working: true })]),
    });
    render(<ConversationPlace />);
    act(() => {
      showPlaces(["conversation"]);
      lives("t-b");
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(1);

    // Rapid updatedAtMs bursts coalesce into one trailing refresh.
    for (const ts of [110, 120, 130]) {
      act(() => {
        companionStore.setState({
          active: companionPage([row("t-b", { title: " ", updatedAtMs: ts, working: true })]),
        });
      });
    }
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(2);

    // Run completion (working true -> false) refreshes even with identical updatedAtMs.
    act(() => {
      companionStore.setState({
        active: companionPage([row("t-b", { title: " ", updatedAtMs: 130, working: false })]),
      });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(3);

    // Account change invalidates and re-reads while seen.
    const beforeAccounts = accountsStore.getState().accounts;
    act(() => {
      accountsStore.setState({ accounts: [...beforeAccounts] });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(4);
  });

  it.each(["not_connected", "revoked", "off"] as const)("goes from the map when %s", (reason) => {
    render(<ConversationPlace />);
    act(() => lives("t-a"));
    expect(place()).toBeDefined();
    act(() => companionStore.setState({ status: companionStatus(reason) }));
    expect(place()).toBeUndefined();
  });

  it("stays when T3 Code only stopped, and goes with the map", () => {
    const { unmount } = render(<ConversationPlace />);
    act(() => lives("t-a"));
    act(() => companionStore.setState({ status: companionStatus("not_running") }));
    expect(place()).toBeDefined();
    unmount();
    expect(place()).toBeUndefined();
  });

  it.each(["before", "after"])("says how large the river is, drawn %s it", async (when) => {
    const river = document.createElement("div");
    river.className = "journey-plane";
    Object.defineProperties(river, {
      clientWidth: { value: 1368 },
      clientHeight: { value: 910 },
    });
    if (when === "before") document.body.append(river);
    render(<ConversationPlace />);
    if (when === "after") document.body.append(river);
    await waitFor(() =>
      expect(companionInsideStore.getState().river).toMatchObject({ width: 1368, height: 910 }),
    );
    river.remove();
  });

  it("looks for the river only until it is there, then at what holds it", async () => {
    const river = (width: number) => {
      const plane = document.createElement("div");
      plane.className = "journey-plane";
      Object.defineProperties(plane, {
        clientWidth: { value: width },
        clientHeight: { value: 910 },
      });
      return plane;
    };
    const held = document.createElement("main");
    held.append(river(1368));
    document.body.append(held);
    const watch = vi.spyOn(MutationObserver.prototype, "observe");
    const { unmount } = render(<ConversationPlace />);
    const width = () => companionInsideStore.getState().river?.width;
    expect(width()).toBe(1368);
    expect(watch.mock.calls.filter(([, how]) => how?.subtree && how.childList)).toEqual([]);
    expect(watch).toHaveBeenLastCalledWith(held, { childList: true, subtree: false });
    // Made anew in the same place, also after it was gone for a moment.
    held.replaceChildren(river(1200));
    await waitFor(() => expect(width()).toBe(1200));
    held.replaceChildren();
    await act(async () => {});
    held.replaceChildren(river(1000));
    await waitFor(() => expect(width()).toBe(1000));
    unmount();
    held.remove();
    watch.mockRestore();
  });
});
