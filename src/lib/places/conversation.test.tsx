/**
 * The conversation as a place on the map (D-122): when there is one, what it is called, strict row
 * matching, local neighbour enrichment, deduplication, round-robin ordering, coalescing/cooldowns,
 * live graph invalidation, authority loss, order-independent IDs and failure isolation.
 */
import { act, cleanup, render, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PlaceVm } from "@/components/graph-journey/places/contract";
import { type CoreFrame, createCoreClient, resetCoreClientForTest } from "@/lib/core";
import * as crashReport from "@/lib/crash-report";
import { NO_VIEW } from "@/lib/ipc/companion-inside";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import type { ProjectLinks, SessionHere } from "@/lib/people/sessions";
import * as sessions from "@/lib/people/sessions";
import { accountsStore } from "@/lib/stores/accounts";
import { companionStore, resetCompanionForTest } from "@/lib/stores/companion";
import { companionInsideStore, resetCompanionInsideForTest } from "@/lib/stores/companion-inside";
import { COMPANION_VIEW, primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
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
  DRIVES_CHANGED_EVENT,
  getLocalObservationRevision,
  isNeighboursEligible,
  lookupPendingPull,
  NEIGHBOURS_BUSY_RETRY_MS,
  NEIGHBOURS_COALESCE_MS,
  NEIGHBOURS_HANDOFF_TTL_MS,
  NEIGHBOURS_IDENTITY_RETRY_MS,
  NEIGHBOURS_SUSTAINED_RETRY_MS,
  NEIGHBOURS_WATCH_REENUM_MS,
  notifyNeighboursBindingChanged,
  resetConversationNeighboursForTest,
  useFullScreenConversationObserver,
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
    opening: null,
  });

type NeighboursFn = (input: {
  environmentId: string;
  threadId: string;
}) => Promise<CompanionNeighboursVm>;
type DomainsFn = () => Promise<{ domains: { server: string; domain: string }[] }>;
let neighboursCall: ReturnType<typeof vi.fn<NeighboursFn>>;
let domainsCall: ReturnType<typeof vi.fn<DomainsFn>>;
let nextWatchId = 1;
let activeWatches: Map<
  number,
  { operation: string; input: unknown; onFrame: (frame: CoreFrame) => void }
>;
let watchStarts: Array<{
  id: number;
  operation: string;
  input: unknown;
  onFrame: (frame: CoreFrame) => void;
}>;
let cancelledWatches: number[];

beforeEach(() => {
  resetConversationNeighboursForTest();
  neighboursCall = vi.fn<NeighboursFn>(async () => EMPTY_NEIGHBOURS);
  domainsCall = vi.fn<DomainsFn>(async () => ({
    domains: [{ server: "https://hq.example", domain: "harbor" }],
  }));
  nextWatchId = 1;
  activeWatches = new Map();
  watchStarts = [];
  cancelledWatches = [];
  resetCoreClientForTest(
    createCoreClient({
      call: async (operation, input) => {
        if (operation === "companion.neighbours") {
          return await neighboursCall(input as { environmentId: string; threadId: string });
        }
        if (operation === "app.domains") {
          return await domainsCall();
        }
        throw new Error(`unexpected core call: ${operation}`);
      },
      watch: async (operation, input, onFrame) => {
        const id = nextWatchId++;
        const entry = { operation, input, onFrame };
        activeWatches.set(id, entry);
        watchStarts.push({ id, ...entry });
        return id;
      },
      cancel: async (id) => {
        cancelledWatches.push(id);
        activeWatches.delete(id);
      },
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
  it("builds exact canonical github.com pull URLs for the shared ASCII corpus and safe integers", () => {
    expect(canonicalGitHubPullUrl("tgorka/keeper", 42)).toBe(
      "https://github.com/tgorka/keeper/pull/42",
    );
    expect(canonicalGitHubPullUrl("acme-org/.github", 1)).toBe(
      "https://github.com/acme-org/.github/pull/1",
    );
    expect(canonicalGitHubPullUrl("a/b", Number.MAX_SAFE_INTEGER)).toBe(
      `https://github.com/a/b/pull/${Number.MAX_SAFE_INTEGER}`,
    );
    expect(canonicalGitHubPullUrl(`${"a".repeat(39)}/repo_1.2-3`, 9)).toBe(
      `https://github.com/${"a".repeat(39)}/repo_1.2-3/pull/9`,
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
    ["a.b/repo", 1],
    ["a-/r", 1],
    ["-a/r", 1],
    ["a_b/r", 1],
    [`${"a".repeat(40)}/r`, 1],
    ["../keeper", 1],
    ["a/...", 1],
    ["a/..", 1],
    ["a/.", 1],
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

describe("isNeighboursEligible", () => {
  const readyVm = { place: "inside" as const, state: "ready" as const };
  const base = {
    seen: true,
    vm: readyVm,
    opening: null,
    on: true,
    status: companionStatus(null),
    row: row("t-a"),
  };

  it("requires seen, ready inside view, no pending switch, enabled connected status and local row", () => {
    expect(isNeighboursEligible(base)).toBe(true);
    expect(isNeighboursEligible({ ...base, status: companionStatus("no_consent") })).toBe(true);
    expect(isNeighboursEligible({ ...base, seen: false })).toBe(false);
    expect(isNeighboursEligible({ ...base, vm: { place: "inside", state: "starting" } })).toBe(
      false,
    );
    expect(isNeighboursEligible({ ...base, vm: { place: "inside", state: "failed" } })).toBe(false);
    expect(isNeighboursEligible({ ...base, vm: { place: "window", state: "ready" } })).toBe(false);
    expect(isNeighboursEligible({ ...base, opening: { threadId: "t-b" } })).toBe(false);
    expect(isNeighboursEligible({ ...base, on: null })).toBe(false);
    expect(isNeighboursEligible({ ...base, on: false })).toBe(false);
    expect(isNeighboursEligible({ ...base, status: null })).toBe(false);
    expect(isNeighboursEligible({ ...base, status: companionStatus("not_running") })).toBe(false);
    expect(isNeighboursEligible({ ...base, status: companionStatus("revoked") })).toBe(false);
    expect(isNeighboursEligible({ ...base, row: null })).toBe(false);
    expect(
      isNeighboursEligible({
        ...base,
        row: linkedThread(companionMachine("env-birch"), "t-remote"),
      }),
    ).toBe(false);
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
      // Pass 0: one of each nonempty kind in exact table order
      "Saved in (file): Restore map position",
      "Changed (file): first.ts",
      "Pull request (arrow): tgorka/keeper #42",
      "Names (file): Release notes",
      "Person (person): Cora",
      "Works in (folder): Field guide",
      // Pass 1
      "Changed (file): second.ts",
      "Pull request (arrow): tgorka/keeper #41",
      "Names (file): Pier\uFFFDbrief",
      "Person (person): Ana",
      "Works in (folder): Winter dock",
      // Pass 2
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

  it("merges overlapping Changed + Person entries in a real CompanionNeighboursVm to Person with Changed detail", () => {
    const vm: CompanionNeighboursVm = {
      nodes: [
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-cora",
          title: "cora.md",
          kind: "changed",
        },
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-cora",
          title: "Cora",
          kind: "person",
        },
      ],
      pulls: [],
      partial: false,
    };

    const links = neighboursOf(row("t-a"), null, undefined, vm);
    expect(links).toEqual([
      {
        id: "person:keeper://d/harbor/node/n-cora",
        verb: "Person",
        title: "Cora",
        detail: "Changed",
        icon: "person",
        drive: { domain: "harbor", server: "https://hq.example" },
        target: { to: "node", link: "keeper://d/harbor/node/n-cora" },
        nodeRef: {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-cora",
          title: "Cora",
        },
      },
    ]);
  });

  it("never falls back to raw nodeId when a neighbour title is empty", () => {
    const vm: CompanionNeighboursVm = {
      nodes: [
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "secret-node-id-canary",
          title: "   ",
          kind: "changed",
        },
      ],
      pulls: [],
      partial: false,
    };

    const [link] = neighboursOf(row("t-a"), null, undefined, vm);
    expect(link.title).toBe("Untitled");
    expect(link.title).not.toContain("secret-node-id-canary");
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

  it("deduplicates nodes by (server, domain, nodeId) with order-independent collision IDs in both enriched and unenriched views", () => {
    const nodeHq = {
      server: "https://hq.example",
      domain: "harbor",
      nodeId: "n-1",
      title: "Plan",
      kind: "changed" as const,
    };
    const nodeOther = {
      server: "https://other.example",
      domain: "harbor",
      nodeId: "n-1",
      title: "Plan",
      kind: "changed" as const,
    };
    const nodeTwo = {
      server: "https://hq.example",
      domain: "harbor",
      nodeId: "n-2",
      title: "Plan",
      kind: "changed" as const,
    };
    const enrichedForward: CompanionNeighboursVm = {
      nodes: [
        nodeHq,
        nodeTwo,
        nodeOther,
        // Duplicate of nodeHq -> deduplicated.
        { ...nodeHq, title: "Plan renamed" },
      ],
      pulls: [
        { repository: "Tgorka/Keeper", number: 7 },
        { repository: "tgorka/keeper", number: 7 },
        // Hostile pull silently dropped.
        { repository: "evil/../../x", number: 9 },
      ],
      partial: false,
    };
    const enrichedReversed: CompanionNeighboursVm = {
      nodes: [nodeOther, nodeTwo, nodeHq],
      pulls: [{ repository: "tgorka/keeper", number: 7 }],
      partial: false,
    };

    const savedWithoutServer: SavedNodeResolution = {
      kind: "node",
      link: "keeper://d/harbor/node/n-2",
      domain: "harbor",
      nodeId: "n-2",
      title: "Saved Plan",
    };

    const forwardLinks = neighboursOf(row("t-a"), savedWithoutServer, undefined, enrichedForward);
    const reversedLinks = neighboursOf(row("t-a"), savedWithoutServer, undefined, enrichedReversed);

    expect(
      forwardLinks.map(({ verb, id, drive, detail }) => [verb, id, drive?.server, detail]),
    ).toEqual([
      ["Saved in", "saved", "https://hq.example", "Changed"],
      ["Changed", "changed:harbor:n-1@https://hq.example", "https://hq.example", undefined],
      ["Pull request", "pr:tgorka/keeper#7", undefined, "Opens github.com"],
      ["Changed", "changed:harbor:n-1@https://other.example", "https://other.example", undefined],
    ]);

    const idByServer = (list: typeof forwardLinks) =>
      new Map(
        list
          .filter((one) => one.verb === "Changed")
          .map((one) => [one.drive?.server ?? "", one.id]),
      );
    expect(idByServer(reversedLinks)).toEqual(idByServer(forwardLinks));

    // Unenriched multi-server inputs never collapse and keep identical target-to-ID mappings when reversed.
    const otherSession: SessionHere = { ...SESSION, server: "https://other.example" };
    const personHq = LINKS.people[0];
    const personOther = { ...personHq, session: otherSession };
    const unenrichedForward = neighboursOf(row("t-a"), null, {
      sessions: [SESSION, otherSession],
      rooms: [],
      people: [personHq, personOther],
      more: 0,
    });
    const unenrichedReversed = neighboursOf(row("t-a"), null, {
      sessions: [otherSession, SESSION],
      rooms: [],
      people: [personOther, personHq],
      more: 0,
    });
    expect(unenrichedForward).toHaveLength(4);
    const mapTargetIds = (list: typeof unenrichedForward) =>
      new Map(list.map((one) => [`${one.verb}|${one.drive?.server ?? ""}`, one.id]));
    expect(mapTargetIds(unenrichedReversed)).toEqual(mapTargetIds(unenrichedForward));
    expect(mapTargetIds(unenrichedForward)).toEqual(
      new Map([
        ["Works in|https://hq.example", "session:harbor:n-session@https://hq.example"],
        ["Works in|https://other.example", "session:harbor:n-session@https://other.example"],
        ["Person|https://hq.example", "person:keeper://d/harbor/node/n-ana@https://hq.example"],
        [
          "Person|https://other.example",
          "person:keeper://d/harbor/node/n-ana@https://other.example",
        ],
      ]),
    );
  });

  it("does not wildcard-merge an unknown-server saved or session node across multiple known servers", () => {
    const savedNoServer: SavedNodeResolution = {
      kind: "node",
      link: "keeper://d/harbor/node/n-1",
      domain: "harbor",
      nodeId: "n-1",
      title: "Saved Plan",
    };
    const changedHq = {
      server: "https://hq.example",
      domain: "harbor",
      nodeId: "n-1",
      title: "Plan HQ",
      kind: "changed" as const,
    };
    const changedOther = {
      server: "https://other.example",
      domain: "harbor",
      nodeId: "n-1",
      title: "Plan Other",
      kind: "changed" as const,
    };
    const personHq = {
      server: "https://hq.example",
      domain: "harbor",
      nodeId: "n-ana",
      title: "Ana HQ",
      kind: "person" as const,
    };
    const personOther = {
      server: "https://other.example",
      domain: "harbor",
      nodeId: "n-ana",
      title: "Ana Other",
      kind: "person" as const,
    };
    const sessionNoServer: SessionHere = { ...SESSION, server: undefined };
    const projectLinksNoServer: ProjectLinks = {
      sessions: [sessionNoServer],
      rooms: [],
      people: [
        {
          session: sessionNoServer,
          written: "20-people/ana.md",
          state: "here",
          name: "Ana Unknown",
          link: "keeper://d/harbor/node/n-ana",
        },
      ],
      more: 0,
    };

    const forward = neighboursOf(row("t-a"), savedNoServer, projectLinksNoServer, {
      nodes: [changedHq, changedOther, personHq, personOther],
      pulls: [],
      partial: false,
    });
    const reversed = neighboursOf(row("t-a"), savedNoServer, projectLinksNoServer, {
      nodes: [changedOther, changedHq, personOther, personHq],
      pulls: [],
      partial: false,
    });

    const summarize = (list: typeof forward) =>
      new Map(list.map((one) => [one.id, [one.verb, one.drive?.server, one.detail]]));
    expect(summarize(reversed)).toEqual(summarize(forward));
    expect(summarize(forward)).toEqual(
      new Map([
        ["saved", ["Saved in", undefined, undefined]],
        ["changed:harbor:n-1@https://hq.example", ["Changed", "https://hq.example", undefined]],
        [
          "changed:harbor:n-1@https://other.example",
          ["Changed", "https://other.example", undefined],
        ],
        [
          "person:keeper://d/harbor/node/n-ana@https://hq.example",
          ["Person", "https://hq.example", undefined],
        ],
        [
          "person:keeper://d/harbor/node/n-ana@https://other.example",
          ["Person", "https://other.example", undefined],
        ],
        ["person:keeper://d/harbor/node/n-ana@other", ["Person", undefined, undefined]],
        ["session:harbor:n-session", ["Works in", undefined, "2026-12-01-field-guide"]],
      ]),
    );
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

  it("makes zero companion.neighbours calls for Starting, Failed, unknown status, or pending switch", async () => {
    render(<ConversationPlace />);
    act(() => showPlaces(["conversation"]));

    // Starting view
    act(() =>
      companionInsideStore.setState({
        main: true,
        vm: { state: "starting", place: "inside", threadId: "t-a", environmentId: "env-fixture" },
        opening: null,
      }),
    );
    await act(async () => {
      await Promise.resolve();
    });
    expect(neighboursCall).not.toHaveBeenCalled();

    // Failed view
    act(() =>
      companionInsideStore.setState({
        vm: { state: "failed", place: "inside", threadId: "t-a", environmentId: "env-fixture" },
      }),
    );
    await act(async () => {
      await Promise.resolve();
    });
    expect(neighboursCall).not.toHaveBeenCalled();

    // Unknown status
    act(() => {
      companionStore.setState({ status: null });
      lives("t-a");
    });
    await act(async () => {
      await Promise.resolve();
    });
    expect(neighboursCall).not.toHaveBeenCalled();

    // Pending switch away (`opening !== null`)
    act(() => {
      companionStore.setState({ status: companionStatus(null) });
      companionInsideStore.setState({
        vm: { state: "ready", place: "inside", threadId: "t-a", environmentId: "env-fixture" },
        opening: { threadId: "t-b" },
      });
    });
    await act(async () => {
      await Promise.resolve();
    });
    expect(neighboursCall).not.toHaveBeenCalled();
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

  it("invalidates useSaved on same-ID cross-environment transitions and preserves remote oldMs freshness note without calling companion.neighbours", async () => {
    const cedar = companionMachine("env-cedar", {
      state: "silent",
      heardAtMs: Date.UTC(2026, 11, 1, 10, 0),
      sentence: "cedar does not answer.",
    });
    const localSame = row("t-same", { saved: "keeper://d/harbor/path/same.md" });
    const remoteSame = linkedThread(cedar, "t-same", {
      title: "Mend greenhouse",
      project: GUIDE,
      saved: "keeper://d/harbor/path/same.md",
    });
    const remoteSaved: SavedNodeResolution = {
      kind: "node",
      server: "https://hq.example",
      link: "keeper://d/harbor/node/n-remote-saved",
      domain: "harbor",
      nodeId: "n-remote-saved",
      title: "Remote saved note",
    };
    const resolveSpy = vi
      .spyOn(savedNodes, "resolveSavedNode")
      .mockImplementation((target) =>
        target.project.key.startsWith("env-cedar/") ? remoteSaved : SAVED,
      );
    vi.spyOn(sessions, "projectLinks").mockResolvedValue({
      of: { [GUIDE.key]: LINKS, [remoteSame.project.key]: LINKS },
      unread: [],
    });
    companionStore.setState({
      active: companionPage([localSame, remoteSame]),
    });

    render(<ConversationPlace />);
    act(() => {
      showPlaces(["conversation"]);
      lives("t-same", "env-fixture");
    });
    await waitFor(() =>
      expect(place()?.face.links.find((l) => l.id === "saved")?.title).toBe("Restore map position"),
    );
    expect(neighboursCall).toHaveBeenCalledTimes(1);
    expect(savedNodes.readSavedConversationNodes).toHaveBeenCalledTimes(1);

    // Switch to same thread ID & same saved path on remote env-cedar: must re-resolve saved and show remote freshness note without companion.neighbours.
    act(() => lives("t-same", "env-cedar"));
    await waitFor(() =>
      expect(place()?.face.links.find((l) => l.id === "saved")?.title).toBe("Remote saved note"),
    );
    expect(savedNodes.readSavedConversationNodes).toHaveBeenCalledTimes(2);
    expect(resolveSpy).toHaveBeenCalled();
    expect(neighboursCall).toHaveBeenCalledTimes(1);
    expect(place()?.face.note).toMatch(/^Last heard from this machine/);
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

  it("immediately clears stale enriched links and pending pulls on loss of authority", async () => {
    vi.useFakeTimers();
    neighboursCall
      .mockResolvedValueOnce({
        nodes: [
          {
            server: "https://hq.example",
            domain: "harbor",
            nodeId: "n-c1",
            title: "changed.ts",
            kind: "changed",
          },
        ],
        pulls: [{ repository: "tgorka/keeper", number: 77 }],
        partial: false,
      })
      .mockRejectedValueOnce({
        code: "UNAVAILABLE",
        reason: "revoked",
        message: "Revoked",
        retryable: false,
      });

    render(<ConversationPlace />);
    act(() => {
      showPlaces(["conversation"]);
      lives("t-b");
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(place()?.face.links.some(({ id }) => id === "pr:tgorka/keeper#77")).toBe(true);
    expect(lookupPendingPull("pr:tgorka/keeper#77")).not.toBeNull();

    // Trigger refresh -> authority loss immediately clears enriched nodes and pending pulls.
    act(() => {
      companionStore.setState({
        active: companionPage([row("t-b", { title: " ", updatedAtMs: 500 })]),
      });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS);
    });
    expect(place()?.face.links.some(({ id }) => id === "pr:tgorka/keeper#77")).toBe(false);
    expect(place()?.face.links.some(({ id }) => id === "changed:harbor:n-c1")).toBe(false);
    expect(lookupPendingPull("pr:tgorka/keeper#77")).toBeNull();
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

  it("retries in two steps on neighbours_busy (5 s then 25.5 s), preserves dirty during busy retry, and stops when hidden", async () => {
    vi.useFakeTimers();
    const busyError = {
      code: "REFUSED",
      reason: "neighbours_busy",
      message: "Busy.",
      retryable: true,
    };
    let rejectStepTwo!: (error: unknown) => void;
    neighboursCall
      // Initial fetch: busy -> 5 s retry: busy -> 25.5 s retry: succeeds!
      .mockRejectedValueOnce(busyError)
      .mockRejectedValueOnce(busyError)
      .mockResolvedValueOnce({
        nodes: [],
        pulls: [{ repository: "tgorka/keeper", number: 55 }],
        partial: false,
      })
      // Second wave: fetch busy -> 5 s retry busy -> 25.5 s retry deferred while dirty arrives -> rejects busy -> trailing 5 s retry succeeds!
      .mockRejectedValueOnce(busyError)
      .mockRejectedValueOnce(busyError)
      .mockImplementationOnce(
        () =>
          new Promise<CompanionNeighboursVm>((_resolve, reject) => {
            rejectStepTwo = reject;
          }),
      )
      .mockResolvedValueOnce({
        nodes: [],
        pulls: [{ repository: "tgorka/keeper", number: 56 }],
        partial: false,
      });

    const observed = getLocalObservationRevision();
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

    // Before 5 s cooldown: no hammer.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_BUSY_RETRY_MS - 100);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(1);

    // Busy, but what the message names may be known by now: who lists that asks again.
    expect(getLocalObservationRevision()).toBe(observed + 1);

    // At 5 s: first retry runs and also gets busy (30 s per-identity cooldown still active).
    await act(async () => {
      await vi.advanceTimersByTimeAsync(100);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(2);
    expect(place()?.face.note).toBe(PARTIAL_NEIGHBOURS_NOTE);

    // Before 25.5 s second retry: still no hammer.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_IDENTITY_RETRY_MS - 100);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(2);

    // At +25.5 s (~30.5 s total): second trailing retry succeeds and clears partial note!
    await act(async () => {
      await vi.advanceTimersByTimeAsync(100);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(3);
    expect(place()?.face.note).toBeNull();
    expect(place()?.face.links.some(({ id }) => id === "pr:tgorka/keeper#55")).toBe(true);

    // Trigger a new refresh that stays busy through step 2 while a dirty update arrives in flight.
    act(() => {
      companionStore.setState({
        active: companionPage([row("t-a"), row("t-b", { title: " ", updatedAtMs: 500 })]),
      });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(4);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_BUSY_RETRY_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(5);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_IDENTITY_RETRY_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(6);

    // Dirty update arrives while step-2 retry is in flight, then step-2 rejects with busy.
    act(() => {
      companionStore.setState({
        active: companionPage([row("t-a"), row("t-b", { title: " ", updatedAtMs: 600 })]),
      });
    });
    await act(async () => {
      rejectStepTwo(busyError);
      await vi.advanceTimersByTimeAsync(0);
    });
    // Does not hammer immediately; waits for cooldown then delivers the fresh read!
    expect(neighboursCall).toHaveBeenCalledTimes(6);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_BUSY_RETRY_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(7);
    expect(place()?.face.links.some(({ id }) => id === "pr:tgorka/keeper#56")).toBe(true);

    // Sustained Busy contention retains one pending refresh at 30.5 s until answered, then stops.
    neighboursCall
      .mockRejectedValueOnce(busyError)
      .mockRejectedValueOnce(busyError)
      .mockRejectedValueOnce(busyError)
      .mockRejectedValueOnce(busyError)
      .mockResolvedValueOnce({
        nodes: [],
        pulls: [{ repository: "tgorka/keeper", number: 57 }],
        partial: false,
      });
    act(() => {
      companionStore.setState({
        active: companionPage([row("t-a"), row("t-b", { title: " ", updatedAtMs: 700 })]),
      });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(8);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_BUSY_RETRY_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(9);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_IDENTITY_RETRY_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(10);
    // Retains one pending refresh at 30.5 s rather than dropping the unsatisfied update or hammering.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_SUSTAINED_RETRY_MS - 100);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(10);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(100);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(11);
    expect(place()?.face.note).toBe(PARTIAL_NEIGHBOURS_NOTE);

    // Next sustained retry clears once contention ends and stops polling afterwards.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_SUSTAINED_RETRY_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(12);
    expect(place()?.face.note).toBeNull();
    expect(place()?.face.links.some(({ id }) => id === "pr:tgorka/keeper#57")).toBe(true);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_SUSTAINED_RETRY_MS * 3);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(12);

    // Leaving the stone while a sustained Busy retry is armed cancels it cleanly.
    neighboursCall.mockRejectedValue(busyError);
    act(() => {
      companionStore.setState({
        active: companionPage([row("t-a"), row("t-b", { title: " ", updatedAtMs: 800 })]),
      });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(13);
    act(() => showPlaces([]));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_SUSTAINED_RETRY_MS * 2);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(13);
  });

  it("refreshes an otherwise idle seen stone on graph.watch events and cancels watches on leave", async () => {
    vi.useFakeTimers();
    neighboursCall.mockResolvedValueOnce(EMPTY_NEIGHBOURS).mockResolvedValueOnce({
      nodes: [
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-live",
          title: "updated.md",
          kind: "changed",
        },
      ],
      pulls: [],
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
    expect(activeWatches.size).toBe(1);
    const [watchId, watch] = [...activeWatches.entries()][0];
    expect(watch.operation).toBe("graph.watch");
    expect(watch.input).toEqual({ target: { server: "https://hq.example", domain: "harbor" } });

    // A graph change on the held drive refreshes the idle stone after coalesce debounce.
    act(() => {
      watch.onFrame({ type: "event", seq: 1, output: { revision: "rev-2" } });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(2);
    expect(place()?.face.links.some(({ id }) => id === "changed:harbor:n-live")).toBe(true);

    // Leaving the stone cancels the graph watch cleanly.
    act(() => showPlaces([]));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(cancelledWatches).toContain(watchId);
    expect(activeWatches.size).toBe(0);
  });

  it("clears stale links and pending pulls before retry on keeper:drives-changed, ignores stale in-flight replies, and updates useSaved", async () => {
    vi.useFakeTimers();
    let resolveStale!: (value: CompanionNeighboursVm) => void;
    let resolveFresh!: (value: CompanionNeighboursVm) => void;
    const stalePayload: CompanionNeighboursVm = {
      nodes: [
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-stale",
          title: "stale.ts",
          kind: "changed",
        },
      ],
      pulls: [{ repository: "tgorka/keeper", number: 88 }],
      partial: false,
    };
    neighboursCall
      .mockResolvedValueOnce(stalePayload)
      .mockImplementationOnce(
        () =>
          new Promise<CompanionNeighboursVm>((resolve) => {
            resolveStale = resolve;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise<CompanionNeighboursVm>((resolve) => {
            resolveFresh = resolve;
          }),
      )
      .mockResolvedValueOnce(EMPTY_NEIGHBOURS);

    render(<ConversationPlace />);
    act(() => {
      showPlaces(["conversation"]);
      lives("t-a");
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(place()?.face.links.some(({ id }) => id === "changed:harbor:n-stale")).toBe(true);
    expect(lookupPendingPull("pr:tgorka/keeper#88")).not.toBeNull();
    expect(savedNodes.readSavedConversationNodes).toHaveBeenCalledTimes(1);

    // Start an in-flight soft refresh from the old binding version.
    act(() => {
      companionStore.setState({
        active: companionPage([
          row("t-a", { saved: "keeper://d/harbor/path/a.md", updatedAtMs: 200 }),
          row("t-b", { title: " " }),
        ]),
      });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(2);

    // Local drive rebind event immediately clears stale links & pending pulls BEFORE retry resolves,
    // and advances useNeighboursEnvVersion so useSaved re-reads too.
    act(() => {
      window.dispatchEvent(new Event(DRIVES_CHANGED_EVENT));
    });
    expect(place()?.face.links.some(({ id }) => id === "changed:harbor:n-stale")).toBe(false);
    expect(place()?.face.links.some(({ id }) => id === "pr:tgorka/keeper#88")).toBe(false);
    expect(lookupPendingPull("pr:tgorka/keeper#88")).toBeNull();
    expect(savedNodes.readSavedConversationNodes).toHaveBeenCalledTimes(2);
    expect(neighboursCall).toHaveBeenCalledTimes(3);

    // Stale in-flight reply from the old revision must be discarded completely.
    await act(async () => {
      resolveStale(stalePayload);
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(place()?.face.links.some(({ id }) => id === "changed:harbor:n-stale")).toBe(false);
    expect(lookupPendingPull("pr:tgorka/keeper#88")).toBeNull();

    // Fresh retry installs cleanly; explicit binding notification also advances envVersion & refreshes.
    await act(async () => {
      resolveFresh(EMPTY_NEIGHBOURS);
      await vi.advanceTimersByTimeAsync(0);
    });
    act(() => notifyNeighboursBindingChanged());
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(savedNodes.readSavedConversationNodes).toHaveBeenCalledTimes(3);
    expect(neighboursCall).toHaveBeenCalledTimes(4);
  });

  it("invalidates immediately on graph.watch event and onEnd, ignores stale replies during Busy, and re-enumerates app.domains", async () => {
    vi.useFakeTimers();
    let resolveStale!: (value: CompanionNeighboursVm) => void;
    const busyError = {
      code: "REFUSED",
      reason: "neighbours_busy",
      message: "Busy.",
      retryable: true,
    };
    const firstPayload: CompanionNeighboursVm = {
      nodes: [
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-old",
          title: "old.ts",
          kind: "changed",
        },
      ],
      pulls: [{ repository: "tgorka/keeper", number: 90 }],
      partial: false,
    };
    const afterEventPayload: CompanionNeighboursVm = {
      nodes: [
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-after",
          title: "after.ts",
          kind: "changed",
        },
      ],
      pulls: [{ repository: "tgorka/keeper", number: 91 }],
      partial: false,
    };
    neighboursCall
      .mockResolvedValueOnce(firstPayload)
      .mockImplementationOnce(
        () =>
          new Promise<CompanionNeighboursVm>((resolve) => {
            resolveStale = resolve;
          }),
      )
      .mockRejectedValueOnce(busyError)
      .mockResolvedValueOnce(afterEventPayload)
      .mockResolvedValue(EMPTY_NEIGHBOURS);

    render(<ConversationPlace />);
    act(() => {
      showPlaces(["conversation"]);
      lives("t-a");
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(watchStarts).toHaveLength(1);
    expect(place()?.face.links.some(({ id }) => id === "changed:harbor:n-old")).toBe(true);
    expect(lookupPendingPull("pr:tgorka/keeper#90")).not.toBeNull();

    // Start a soft refresh, then emit a graph.watch event before it settles.
    act(() => {
      companionStore.setState({
        active: companionPage([
          row("t-a", { saved: "keeper://d/harbor/path/a.md", updatedAtMs: 250 }),
        ]),
      });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(2);

    act(() => {
      watchStarts[0].onFrame({ type: "event", seq: 1, output: { revision: "rev-2" } });
    });
    // Hard invalidation drops displayed links and pending pulls before any retry.
    expect(place()?.face.links.some(({ id }) => id === "changed:harbor:n-old")).toBe(false);
    expect(lookupPendingPull("pr:tgorka/keeper#90")).toBeNull();

    // Stale in-flight reply must be ignored; subsequent Busy retry keeps stale links absent.
    await act(async () => {
      resolveStale(firstPayload);
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(3);
    expect(place()?.face.links.some(({ id }) => id === "changed:harbor:n-old")).toBe(false);
    expect(place()?.face.note).toBe(PARTIAL_NEIGHBOURS_NOTE);

    // Busy retry delivers fresh links.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_BUSY_RETRY_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(4);
    expect(place()?.face.links.some(({ id }) => id === "changed:harbor:n-after")).toBe(true);
    expect(lookupPendingPull("pr:tgorka/keeper#91")).not.toBeNull();

    // Stream end clears displayed links & pending pulls immediately, refreshes, and re-enumerates app.domains after backoff.
    act(() => {
      watchStarts[0].onFrame({ type: "end" });
    });
    expect(place()?.face.links.some(({ id }) => id === "changed:harbor:n-after")).toBe(false);
    expect(lookupPendingPull("pr:tgorka/keeper#91")).toBeNull();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(5);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_WATCH_REENUM_MS);
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(domainsCall).toHaveBeenCalledTimes(2);
    expect(watchStarts).toHaveLength(2);

    // When the held domain set changes on re-enumeration, envVersion advances for useSaved and watches rebind to all domains.
    const savedCallsBefore = vi.mocked(savedNodes.readSavedConversationNodes).mock.calls.length;
    domainsCall.mockResolvedValue({
      domains: [
        { server: "https://hq.example", domain: "harbor" },
        { server: "https://hq.example", domain: "oak" },
      ],
    });
    act(() => {
      watchStarts[1].onFrame({ type: "end" });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_WATCH_REENUM_MS * 2);
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(vi.mocked(savedNodes.readSavedConversationNodes).mock.calls.length).toBeGreaterThan(
      savedCallsBefore,
    );
    const reboundTargets = watchStarts
      .slice(-2)
      .map(({ input }) => (input as { target: unknown }).target);
    expect(reboundTargets).toEqual([
      { server: "https://hq.example", domain: "harbor" },
      { server: "https://hq.example", domain: "oak" },
    ]);

    // Cleanup cancels the active watches cleanly.
    act(() => showPlaces([]));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(cancelledWatches).toEqual(
      expect.arrayContaining([watchStarts[2].id, watchStarts[3].id]),
    );
  });

  it("refreshes on companionStore page revision bumps even when updatedAtMs is unchanged and working is false", async () => {
    vi.useFakeTimers();
    companionStore.setState({
      active: companionPage([row("t-b", { title: " ", updatedAtMs: 130, working: false })], {
        revision: 1,
      }),
    });
    neighboursCall
      .mockResolvedValueOnce({
        nodes: [
          {
            server: "https://hq.example",
            domain: "harbor",
            nodeId: "n-before",
            title: "before.ts",
            kind: "changed",
          },
        ],
        pulls: [],
        partial: false,
      })
      .mockResolvedValueOnce({
        nodes: [
          {
            server: "https://hq.example",
            domain: "harbor",
            nodeId: "n-after",
            title: "after.ts",
            kind: "changed",
          },
        ],
        pulls: [],
        partial: false,
      })
      .mockResolvedValueOnce({
        nodes: [
          {
            server: "https://hq.example",
            domain: "harbor",
            nodeId: "n-settled",
            title: "settled.ts",
            kind: "changed",
          },
        ],
        pulls: [],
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
    expect(place()?.face.links.some(({ id }) => id === "changed:harbor:n-before")).toBe(true);

    // Quick run completion bumps page revision while updatedAtMs and working stay unchanged.
    act(() => {
      companionStore.setState({
        active: companionPage([row("t-b", { title: " ", updatedAtMs: 130, working: false })], {
          revision: 2,
        }),
      });
    });
    // Soft refresh keeps displayed links visible until the fresh read lands.
    expect(place()?.face.links.some(({ id }) => id === "changed:harbor:n-before")).toBe(true);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(2);
    expect(place()?.face.links.some(({ id }) => id === "changed:harbor:n-after")).toBe(true);

    // Revision bumps on the non-active (`other`) shelf also refresh cleanly.
    act(() => {
      companionStore.setState({
        other: {
          shelf: "settled",
          page: companionPage([row("t-b", { title: " ", updatedAtMs: 130, working: false })], {
            revision: 3,
          }),
          failed: null,
        },
      });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(3);
    expect(place()?.face.links.some(({ id }) => id === "changed:harbor:n-settled")).toBe(true);
  });

  it("synchronously clears stale links, pending pulls, and Saved on a daemon-only drivesRevision bump even through Busy", async () => {
    vi.useFakeTimers();
    const busyError = {
      code: "REFUSED",
      reason: "neighbours_busy",
      message: "Busy.",
      retryable: true,
    };
    const warmedPayload: CompanionNeighboursVm = {
      nodes: [
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-daemon",
          title: "moved.ts",
          kind: "changed",
        },
      ],
      pulls: [{ repository: "tgorka/keeper", number: 92 }],
      partial: false,
    };
    const freshPayload: CompanionNeighboursVm = {
      nodes: [
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-fresh",
          title: "fresh.ts",
          kind: "changed",
        },
      ],
      pulls: [],
      partial: false,
    };

    companionStore.setState({
      active: companionPage([row("t-a", { saved: "keeper://d/harbor/path/a.md" })], {
        revision: 1,
        drivesRevision: 1,
      }),
    });
    neighboursCall
      .mockResolvedValueOnce(warmedPayload)
      .mockRejectedValueOnce(busyError)
      .mockResolvedValueOnce(freshPayload);

    render(<ConversationPlace />);
    act(() => {
      showPlaces(["conversation"]);
      lives("t-a");
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(place()?.face.links.some(({ id }) => id === "changed:harbor:n-daemon")).toBe(true);
    expect(place()?.face.links.some(({ id }) => id === "pr:tgorka/keeper#92")).toBe(true);
    expect(lookupPendingPull("pr:tgorka/keeper#92")).not.toBeNull();
    const savedCallsBefore = vi.mocked(savedNodes.readSavedConversationNodes).mock.calls.length;

    // Daemon-only `drivesRevision` change arrives via `companion.next` with ZERO DOM event,
    // while the immediate refetch receives `neighbours_busy`.
    act(() => {
      companionStore.setState({
        active: companionPage([row("t-a", { saved: "keeper://d/harbor/path/a.md" })], {
          revision: 2,
          drivesRevision: 2,
        }),
      });
    });
    // Cleared immediately — never retained through Busy — and Saved advances its envVersion.
    expect(place()?.face.links.some(({ id }) => id === "changed:harbor:n-daemon")).toBe(false);
    expect(place()?.face.links.some(({ id }) => id === "pr:tgorka/keeper#92")).toBe(false);
    expect(lookupPendingPull("pr:tgorka/keeper#92")).toBeNull();
    expect(vi.mocked(savedNodes.readSavedConversationNodes).mock.calls.length).toBeGreaterThan(
      savedCallsBefore,
    );

    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(place()?.face.links.some(({ id }) => id === "changed:harbor:n-daemon")).toBe(false);
    expect(lookupPendingPull("pr:tgorka/keeper#92")).toBeNull();
    expect(place()?.face.note).toBe(PARTIAL_NEIGHBOURS_NOTE);

    // Retry after Busy cooldown installs fresh links cleanly.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_BUSY_RETRY_MS);
    });
    expect(place()?.face.links.some(({ id }) => id === "changed:harbor:n-fresh")).toBe(true);
    expect(place()?.face.note).toBeNull();
  });

  it("keeps ordinary revision bumps soft through Busy without advancing Saved when drivesRevision is unchanged", async () => {
    vi.useFakeTimers();
    const busyError = {
      code: "REFUSED",
      reason: "neighbours_busy",
      message: "Busy.",
      retryable: true,
    };
    const warmedPayload: CompanionNeighboursVm = {
      nodes: [
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-soft",
          title: "soft.ts",
          kind: "changed",
        },
      ],
      pulls: [{ repository: "tgorka/keeper", number: 93 }],
      partial: false,
    };

    companionStore.setState({
      active: companionPage([row("t-a", { saved: "keeper://d/harbor/path/a.md" })], {
        revision: 1,
        drivesRevision: 4,
      }),
    });
    neighboursCall.mockResolvedValueOnce(warmedPayload).mockRejectedValueOnce(busyError);

    render(<ConversationPlace />);
    act(() => {
      showPlaces(["conversation"]);
      lives("t-a");
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(place()?.face.links.some(({ id }) => id === "changed:harbor:n-soft")).toBe(true);
    expect(lookupPendingPull("pr:tgorka/keeper#93")).not.toBeNull();
    const savedCallsBefore = vi.mocked(savedNodes.readSavedConversationNodes).mock.calls.length;

    // Bump only ordinary `revision` while keeping `drivesRevision` identical.
    act(() => {
      companionStore.setState({
        active: companionPage([row("t-a", { saved: "keeper://d/harbor/path/a.md" })], {
          revision: 2,
          drivesRevision: 4,
        }),
      });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(2);
    expect(place()?.face.links.some(({ id }) => id === "changed:harbor:n-soft")).toBe(true);
    expect(place()?.face.links.some(({ id }) => id === "pr:tgorka/keeper#93")).toBe(true);
    expect(lookupPendingPull("pr:tgorka/keeper#93")).not.toBeNull();
    expect(place()?.face.note).toBe(PARTIAL_NEIGHBOURS_NOTE);
    expect(vi.mocked(savedNodes.readSavedConversationNodes).mock.calls.length).toBe(
      savedCallsBefore,
    );
  });

  it("re-enumerates app.domains and arms graph.watch when drivesRevision rises after an empty initial domain list", async () => {
    vi.useFakeTimers();
    domainsCall.mockResolvedValueOnce({ domains: [] });
    companionStore.setState({
      active: companionPage([row("t-b", { title: " " })], {
        revision: 1,
        drivesRevision: 10,
      }),
    });

    render(<ConversationPlace />);
    act(() => {
      showPlaces(["conversation"]);
      lives("t-b");
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(domainsCall).toHaveBeenCalledTimes(1);
    expect(watchStarts).toHaveLength(0);
    expect(activeWatches.size).toBe(0);

    // A newly held domain appears on the daemon with no prior watch ending.
    domainsCall.mockResolvedValue({
      domains: [{ server: "https://hq.example", domain: "harbor" }],
    });
    act(() => {
      companionStore.setState({
        active: companionPage([row("t-b", { title: " " })], {
          revision: 2,
          drivesRevision: 11,
        }),
      });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(domainsCall).toHaveBeenCalledTimes(2);
    expect(watchStarts).toHaveLength(1);
    expect(activeWatches.size).toBe(1);
    expect(watchStarts[0].operation).toBe("graph.watch");
    expect(watchStarts[0].input).toEqual({
      target: { server: "https://hq.example", domain: "harbor" },
    });

    // Leaving cancels the newly armed watch cleanly.
    act(() => showPlaces([]));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(cancelledWatches).toContain(watchStarts[0].id);
    expect(activeWatches.size).toBe(0);
  });

  it("logs only allowlisted CoreError codes and reasons, never leaking URL canaries in raw.code or raw.reason", async () => {
    vi.useFakeTimers();
    const reportSpy = vi.spyOn(crashReport, "reportFrontendError");
    neighboursCall
      .mockRejectedValueOnce({
        code: "https://evil.example/code-canary",
        reason: "https://evil.example/reason-canary",
        message: "https://evil.example/msg-canary",
        retryable: false,
      })
      .mockRejectedValueOnce({
        code: "UNAVAILABLE",
        reason: "https://evil.example/reason-canary-2",
        message: "https://evil.example/msg-canary-2",
        retryable: true,
      })
      .mockRejectedValueOnce({
        code: "TIMEOUT",
        reason: "disk",
        message: "https://evil.example/msg-canary-3",
        retryable: true,
      });

    render(<ConversationPlace />);
    act(() => {
      showPlaces(["conversation"]);
      lives("t-b");
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });

    act(() => {
      companionStore.setState({
        active: companionPage([row("t-b", { title: " ", updatedAtMs: 200 })]),
      });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS);
    });

    act(() => {
      companionStore.setState({
        active: companionPage([row("t-b", { title: " ", updatedAtMs: 300 })]),
      });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS);
    });

    const reported = reportSpy.mock.calls.map(([source, err]) => [
      source,
      err instanceof Error ? err.message : String(err),
    ]);
    expect(reported).toEqual([
      ["places.conversation.neighbours", "failed"],
      ["places.conversation.neighbours", "UNAVAILABLE"],
      ["places.conversation.neighbours", "TIMEOUT/disk"],
    ]);
    const serialized = JSON.stringify(reported);
    expect(serialized).not.toContain("evil.example");
    expect(serialized).not.toContain("code-canary");
    expect(serialized).not.toContain("reason-canary");
    expect(serialized).not.toContain("msg-canary");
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

  it("shares one observation coordinator across stone <-> full-screen switches without duplicate fetches or PR leaks (story 3.4)", async () => {
    vi.useFakeTimers();
    let resolveFirst!: (vm: CompanionNeighboursVm) => void;
    neighboursCall.mockImplementationOnce(
      () =>
        new Promise<CompanionNeighboursVm>((resolve) => {
          resolveFirst = resolve;
        }),
    );

    function FullScreenHost() {
      useFullScreenConversationObserver();
      return null;
    }

    primaryViewStore.setState({ view: RIVER_VIEW });
    const stone = render(<ConversationPlace />);
    act(() => {
      showPlaces(["conversation"]);
      lives("t-a");
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(1);

    // Switch from stone -> full screen while the single flight is still in progress.
    act(() => {
      showPlaces([]);
      primaryViewStore.setState({ view: COMPANION_VIEW });
    });
    const fullScreen = render(<FullScreenHost />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    // Still ONE single flight — no duplicate call!
    expect(neighboursCall).toHaveBeenCalledTimes(1);

    // Resolve the flight while only full screen is visible: bumps localObservationRevision,
    // registers ZERO PRs, and does NOT raise shelf revision.
    const revBefore = companionStore.getState().active?.revision;
    const obsBefore = getLocalObservationRevision();
    await act(async () => {
      resolveFirst({
        nodes: [],
        pulls: [{ repository: "tgorka/keeper", number: 91 }],
        partial: false,
      });
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(getLocalObservationRevision()).toBe(obsBefore + 1);
    expect(companionStore.getState().active?.revision).toBe(revBefore);
    expect(lookupPendingPull("pr:tgorka/keeper#91")).toBeNull();

    // Switch back full screen -> stone for the exact same conversation: adopts settled state
    // without another fetch, and NOW registers the stone's PRs!
    fullScreen.unmount();
    act(() => {
      primaryViewStore.setState({ view: RIVER_VIEW });
      showPlaces(["conversation"]);
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(1);
    expect(lookupPendingPull("pr:tgorka/keeper#91")?.url).toBe(
      "https://github.com/tgorka/keeper/pull/91",
    );

    stone.unmount();
    primaryViewStore.setState({ view: RIVER_VIEW });
  });

  it("preserves pending refresh debt and cooldown across stone <-> full-screen switches in both directions without stale PRs or shelf bumps", async () => {
    vi.useFakeTimers();

    function FullScreenHost() {
      useFullScreenConversationObserver();
      return null;
    }

    const oldPayload: CompanionNeighboursVm = {
      nodes: [
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-old",
          title: "old.ts",
          kind: "changed",
        },
      ],
      pulls: [{ repository: "tgorka/keeper", number: 10 }],
      partial: false,
    };
    const freshAfterStoneToFull: CompanionNeighboursVm = {
      nodes: [
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-fresh-1",
          title: "fresh1.ts",
          kind: "changed",
        },
      ],
      pulls: [{ repository: "tgorka/keeper", number: 20 }],
      partial: false,
    };
    const freshAfterFullToStone: CompanionNeighboursVm = {
      nodes: [
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-fresh-2",
          title: "fresh2.ts",
          kind: "changed",
        },
      ],
      pulls: [{ repository: "tgorka/keeper", number: 30 }],
      partial: false,
    };

    neighboursCall
      .mockResolvedValueOnce(oldPayload)
      .mockResolvedValueOnce(freshAfterStoneToFull)
      .mockResolvedValueOnce(freshAfterFullToStone);

    companionStore.setState({
      active: companionPage([row("t-a", { updatedAtMs: 100 })], { revision: 1 }),
    });
    primaryViewStore.setState({ view: RIVER_VIEW });
    const stone = render(<ConversationPlace />);
    act(() => {
      showPlaces(["conversation"]);
      lives("t-a");
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(1);
    expect(lookupPendingPull("pr:tgorka/keeper#10")?.url).toBe(
      "https://github.com/tgorka/keeper/pull/10",
    );

    // Direction 1: Stone -> Full screen DURING cooldown after updatedAtMs bump (same revision).
    const revBefore = companionStore.getState().active?.revision;
    const obsBefore = getLocalObservationRevision();
    act(() => {
      companionStore.setState({
        active: companionPage([row("t-a", { updatedAtMs: 200 })], { revision: 1 }),
      });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(100);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(1);

    act(() => {
      showPlaces([]);
      primaryViewStore.setState({ view: COMPANION_VIEW });
    });
    const fullScreen = render(<FullScreenHost />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS - 101);
    });
    // Cooldown deadline preserved: still 1 fetch 1 ms before deadline, zero PRs in full screen!
    expect(neighboursCall).toHaveBeenCalledTimes(1);
    expect(lookupPendingPull("pr:tgorka/keeper#10")).toBeNull();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(1);
    });
    // Exactly 1 trailing fetch fires at the preserved cooldown deadline!
    expect(neighboursCall).toHaveBeenCalledTimes(2);
    expect(getLocalObservationRevision()).toBe(obsBefore + 1);
    expect(companionStore.getState().active?.revision).toBe(revBefore);
    expect(lookupPendingPull("pr:tgorka/keeper#10")).toBeNull();
    expect(lookupPendingPull("pr:tgorka/keeper#20")).toBeNull();

    // Direction 2: Full screen -> Stone DURING cooldown after updatedAtMs bump (same revision).
    act(() => {
      companionStore.setState({
        active: companionPage([row("t-a", { updatedAtMs: 300 })], { revision: 1 }),
      });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(100);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(2);

    fullScreen.unmount();
    act(() => {
      primaryViewStore.setState({ view: RIVER_VIEW });
      showPlaces(["conversation"]);
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    // Refresh debt is pending: old PR #20 MUST NOT be installed on the stone before trailing read lands!
    expect(lookupPendingPull("pr:tgorka/keeper#20")).toBeNull();
    expect(neighboursCall).toHaveBeenCalledTimes(2);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS - 101);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(2);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(1);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(3);
    expect(companionStore.getState().active?.revision).toBe(revBefore);
    expect(place()?.face.links.some(({ id }) => id === "changed:harbor:n-fresh-2")).toBe(true);
    expect(lookupPendingPull("pr:tgorka/keeper#20")).toBeNull();
    expect(lookupPendingPull("pr:tgorka/keeper#30")?.url).toBe(
      "https://github.com/tgorka/keeper/pull/30",
    );

    stone.unmount();
    primaryViewStore.setState({ view: RIVER_VIEW });
  });

  it("rejects older in-flight completions during handoff before caching or registering PRs, and bounds ownerless handoff TTL", async () => {
    vi.useFakeTimers();

    function FullScreenHost() {
      useFullScreenConversationObserver();
      return null;
    }

    let resolveOlderFirst!: (vm: CompanionNeighboursVm) => void;
    let resolveOlderSecond!: (vm: CompanionNeighboursVm) => void;
    neighboursCall
      .mockImplementationOnce(
        () =>
          new Promise<CompanionNeighboursVm>((resolve) => {
            resolveOlderFirst = resolve;
          }),
      )
      .mockResolvedValueOnce({
        nodes: [
          {
            server: "https://hq.example",
            domain: "harbor",
            nodeId: "n-fresh-fs",
            title: "fresh-fs.ts",
            kind: "changed",
          },
        ],
        pulls: [{ repository: "tgorka/keeper", number: 52 }],
        partial: false,
      })
      .mockImplementationOnce(
        () =>
          new Promise<CompanionNeighboursVm>((resolve) => {
            resolveOlderSecond = resolve;
          }),
      )
      .mockResolvedValueOnce({
        nodes: [
          {
            server: "https://hq.example",
            domain: "harbor",
            nodeId: "n-fresh-stone",
            title: "fresh-stone.ts",
            kind: "changed",
          },
        ],
        pulls: [{ repository: "tgorka/keeper", number: 62 }],
        partial: false,
      });

    companionStore.setState({
      active: companionPage([row("t-a", { updatedAtMs: 100 })], { revision: 1 }),
    });
    primaryViewStore.setState({ view: RIVER_VIEW });
    const stone = render(<ConversationPlace />);
    act(() => {
      showPlaces(["conversation"]);
      lives("t-a");
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(1);

    // Bump updatedAtMs while Fetch #1 is in flight, then depart stone into handoff.
    const revBefore = companionStore.getState().active?.revision;
    const obsBefore = getLocalObservationRevision();
    act(() => {
      companionStore.setState({
        active: companionPage([row("t-a", { updatedAtMs: 200 })], { revision: 1 }),
      });
    });
    act(() => {
      showPlaces([]);
    });

    // Older Fetch #1 completes DURING the ownerless handoff gap -> must be rejected BEFORE caching!
    await act(async () => {
      resolveOlderFirst({
        nodes: [
          {
            server: "https://hq.example",
            domain: "harbor",
            nodeId: "n-stale-1",
            title: "stale1.ts",
            kind: "changed",
          },
        ],
        pulls: [{ repository: "tgorka/keeper", number: 51 }],
        partial: false,
      });
      await Promise.resolve();
    });
    expect(getLocalObservationRevision()).toBe(obsBefore);
    expect(lookupPendingPull("pr:tgorka/keeper#51")).toBeNull();

    // Full screen adopts handoff -> runs 1 trailing fetch, registers ZERO PRs, no shelf bump!
    act(() => {
      primaryViewStore.setState({ view: COMPANION_VIEW });
    });
    const fullScreen = render(<FullScreenHost />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(2);
    expect(getLocalObservationRevision()).toBe(obsBefore + 1);
    expect(companionStore.getState().active?.revision).toBe(revBefore);
    expect(lookupPendingPull("pr:tgorka/keeper#51")).toBeNull();
    expect(lookupPendingPull("pr:tgorka/keeper#52")).toBeNull();

    // Now test reverse: trigger Fetch #3 in full screen, supersede it, depart to handoff,
    // resolve older Fetch #3 in gap, mount stone -> stale PR #61 NEVER registered, trailing Fetch #4 delivers PR #62!
    act(() => {
      companionStore.setState({
        active: companionPage([row("t-a", { updatedAtMs: 300 })], { revision: 1 }),
      });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(3);

    act(() => {
      companionStore.setState({
        active: companionPage([row("t-a", { updatedAtMs: 400 })], { revision: 1 }),
      });
    });
    fullScreen.unmount();

    await act(async () => {
      resolveOlderSecond({
        nodes: [],
        pulls: [{ repository: "tgorka/keeper", number: 61 }],
        partial: false,
      });
      await Promise.resolve();
    });
    expect(lookupPendingPull("pr:tgorka/keeper#61")).toBeNull();

    act(() => {
      primaryViewStore.setState({ view: RIVER_VIEW });
      showPlaces(["conversation"]);
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(lookupPendingPull("pr:tgorka/keeper#61")).toBeNull();
    expect(lookupPendingPull("pr:tgorka/keeper#52")).toBeNull();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(4);
    expect(companionStore.getState().active?.revision).toBe(revBefore);
    expect(place()?.face.links.some(({ id }) => id === "changed:harbor:n-fresh-stone")).toBe(true);
    expect(lookupPendingPull("pr:tgorka/keeper#61")).toBeNull();
    expect(lookupPendingPull("pr:tgorka/keeper#62")?.url).toBe(
      "https://github.com/tgorka/keeper/pull/62",
    );

    // Ownerless handoff TTL expiry: unmounting stone and waiting past TTL cleans up handoff,
    // so mounting full screen later starts a fresh fetch (count -> 5).
    neighboursCall.mockResolvedValueOnce(EMPTY_NEIGHBOURS);
    act(() => {
      showPlaces([]);
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_HANDOFF_TTL_MS + 10);
    });
    act(() => {
      primaryViewStore.setState({ view: COMPANION_VIEW });
    });
    const freshFullScreen = render(<FullScreenHost />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(5);

    freshFullScreen.unmount();
    stone.unmount();
    primaryViewStore.setState({ view: RIVER_VIEW });
  });

  it("never re-registers an obsolete pull request on stone adoption after a non-busy refresh failure on full screen or during ownerless handoff", async () => {
    vi.useFakeTimers();

    function FullScreenHost() {
      useFullScreenConversationObserver();
      return null;
    }

    const transportError = {
      code: "UNAVAILABLE",
      reason: "disk",
      message: "Transport failure",
      retryable: true,
    };

    let rejectInHandoff!: (err: unknown) => void;
    neighboursCall
      // 1. Initial load on stone registers PR A (#101).
      .mockResolvedValueOnce({
        nodes: [],
        pulls: [{ repository: "tgorka/keeper", number: 101 }],
        partial: false,
      })
      // 2. Refresh on full screen rejects with a non-busy transport error.
      .mockRejectedValueOnce(transportError)
      // 3. Trailing retry after stone adoption succeeds with PR B (#102).
      .mockResolvedValueOnce({
        nodes: [],
        pulls: [{ repository: "tgorka/keeper", number: 102 }],
        partial: false,
      })
      // 4. Refresh started on full screen, rejected DURING ownerless handoff interval.
      .mockImplementationOnce(
        () =>
          new Promise<CompanionNeighboursVm>((_resolve, reject) => {
            rejectInHandoff = reject;
          }),
      )
      // 5. Trailing retry after stone adoption succeeds with PR C (#103).
      .mockResolvedValueOnce({
        nodes: [],
        pulls: [{ repository: "tgorka/keeper", number: 103 }],
        partial: false,
      });

    companionStore.setState({
      active: companionPage([row("t-a", { updatedAtMs: 100 })], { revision: 1 }),
    });
    primaryViewStore.setState({ view: RIVER_VIEW });
    const stone = render(<ConversationPlace />);
    act(() => {
      showPlaces(["conversation"]);
      lives("t-a");
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(lookupPendingPull("pr:tgorka/keeper#101")?.url).toBe(
      "https://github.com/tgorka/keeper/pull/101",
    );

    // Case 1: Move to full screen, bump freshness, reject refresh with non-busy transport error.
    act(() => {
      showPlaces([]);
      primaryViewStore.setState({ view: COMPANION_VIEW });
    });
    const fullScreen1 = render(<FullScreenHost />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(lookupPendingPull("pr:tgorka/keeper#101")).toBeNull();

    act(() => {
      companionStore.setState({
        active: companionPage([row("t-a", { updatedAtMs: 200 })], { revision: 1 }),
      });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(2);
    expect(lookupPendingPull("pr:tgorka/keeper#101")).toBeNull();

    // Return to stone: obsolete PR A MUST NEVER reappear before a current answer succeeds!
    fullScreen1.unmount();
    act(() => {
      primaryViewStore.setState({ view: RIVER_VIEW });
      showPlaces(["conversation"]);
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(lookupPendingPull("pr:tgorka/keeper#101")).toBeNull();
    expect(place()?.face.links.some(({ id }) => id === "pr:tgorka/keeper#101")).toBe(false);

    // Trailing retry succeeds with PR B (#102).
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(3);
    expect(lookupPendingPull("pr:tgorka/keeper#101")).toBeNull();
    expect(lookupPendingPull("pr:tgorka/keeper#102")?.url).toBe(
      "https://github.com/tgorka/keeper/pull/102",
    );

    // Case 2: Move to full screen, bump freshness so fetch #4 is in flight, enter ownerless handoff,
    // and reject fetch #4 DURING the ownerless handoff interval!
    act(() => {
      showPlaces([]);
      primaryViewStore.setState({ view: COMPANION_VIEW });
    });
    const fullScreen2 = render(<FullScreenHost />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    act(() => {
      companionStore.setState({
        active: companionPage([row("t-a", { updatedAtMs: 300 })], { revision: 1 }),
      });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(4);

    // Unmount full screen -> ownerless handoff interval; reject in-flight refresh now.
    fullScreen2.unmount();
    await act(async () => {
      rejectInHandoff(transportError);
      await Promise.resolve();
    });
    expect(lookupPendingPull("pr:tgorka/keeper#102")).toBeNull();

    // Adopt stone: obsolete PR B MUST NEVER reappear before a current answer succeeds!
    act(() => {
      primaryViewStore.setState({ view: RIVER_VIEW });
      showPlaces(["conversation"]);
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(lookupPendingPull("pr:tgorka/keeper#102")).toBeNull();
    expect(place()?.face.links.some(({ id }) => id === "pr:tgorka/keeper#102")).toBe(false);

    // Subsequent successful current answer installs PR C (#103) cleanly.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(5);
    expect(lookupPendingPull("pr:tgorka/keeper#102")).toBeNull();
    expect(lookupPendingPull("pr:tgorka/keeper#103")?.url).toBe(
      "https://github.com/tgorka/keeper/pull/103",
    );

    stone.unmount();
    primaryViewStore.setState({ view: RIVER_VIEW });
  });

  it("never restores stale actionable neighbours or pull requests when neighbours_busy lands after stone re-adoption", async () => {
    vi.useFakeTimers();

    function FullScreenHost() {
      useFullScreenConversationObserver();
      return null;
    }

    const busyError = {
      code: "REFUSED",
      reason: "neighbours_busy",
      message: "Busy.",
      retryable: true,
    };

    const enrichmentA: CompanionNeighboursVm = {
      nodes: [
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-stale-a",
          title: "stale-a.ts",
          kind: "changed",
        },
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-stale-note",
          title: "Stale note A",
          kind: "note",
        },
      ],
      pulls: [{ repository: "tgorka/keeper", number: 201 }],
      partial: false,
    };

    const enrichmentB: CompanionNeighboursVm = {
      nodes: [
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-fresh-b",
          title: "fresh-b.ts",
          kind: "changed",
        },
      ],
      pulls: [{ repository: "tgorka/keeper", number: 202 }],
      partial: false,
    };

    let rejectPendingAfterAdopt!: (err: unknown) => void;
    neighboursCall
      // 1. Initial load on stone renders enrichment A (nodes + PR #201).
      .mockResolvedValueOnce(enrichmentA)
      // 2. Newer refresh started on full screen stays pending across stone re-adoption, then rejects with busy.
      .mockImplementationOnce(
        () =>
          new Promise<CompanionNeighboursVm>((_resolve, reject) => {
            rejectPendingAfterAdopt = reject;
          }),
      )
      // 3. Busy retry resolves cleanly with enrichment B (only B).
      .mockResolvedValueOnce(enrichmentB);

    companionStore.setState({
      active: companionPage([row("t-a", { updatedAtMs: 100 })], { revision: 1 }),
    });
    primaryViewStore.setState({ view: RIVER_VIEW });
    const stone = render(<ConversationPlace />);
    act(() => {
      showPlaces(["conversation"]);
      lives("t-a");
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(place()?.face.links.some(({ id }) => id === "changed:harbor:n-stale-a")).toBe(true);
    expect(place()?.face.links.some(({ id }) => id === "note:harbor:n-stale-note")).toBe(true);
    expect(lookupPendingPull("pr:tgorka/keeper#201")?.url).toBe(
      "https://github.com/tgorka/keeper/pull/201",
    );

    // Move to full screen and advance freshness so newer fetch #2 is in flight.
    act(() => {
      showPlaces([]);
      primaryViewStore.setState({ view: COMPANION_VIEW });
    });
    const fullScreen = render(<FullScreenHost />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(lookupPendingPull("pr:tgorka/keeper#201")).toBeNull();

    act(() => {
      companionStore.setState({
        active: companionPage([row("t-a", { updatedAtMs: 200 })], { revision: 1 }),
      });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(2);

    // Return to stone while fetch #2 is still pending.
    fullScreen.unmount();
    act(() => {
      primaryViewStore.setState({ view: RIVER_VIEW });
      showPlaces(["conversation"]);
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });

    // Reject fetch #2 with `neighbours_busy` right after stone re-adoption!
    await act(async () => {
      rejectPendingAfterAdopt(busyError);
      await Promise.resolve();
    });

    // ZERO stale PRs AND ZERO stale actionable nodes (including typed Ask targets), only partial!
    const linksDuringBusy = place()?.face.links ?? [];
    expect(lookupPendingPull("pr:tgorka/keeper#201")).toBeNull();
    expect(linksDuringBusy.some(({ id }) => id === "pr:tgorka/keeper#201")).toBe(false);
    expect(linksDuringBusy.some(({ id }) => id === "changed:harbor:n-stale-a")).toBe(false);
    expect(linksDuringBusy.some(({ id }) => id === "note:harbor:n-stale-note")).toBe(false);
    expect(
      linksDuringBusy.some(
        ({ nodeRef }) => nodeRef?.nodeId === "n-stale-a" || nodeRef?.nodeId === "n-stale-note",
      ),
    ).toBe(false);
    expect(place()?.face.note).toBe(PARTIAL_NEIGHBOURS_NOTE);

    // Resolve the busy retry with B -> assert ONLY B is rendered and registered!
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_BUSY_RETRY_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(3);
    const linksAfterB = place()?.face.links ?? [];
    expect(lookupPendingPull("pr:tgorka/keeper#201")).toBeNull();
    expect(lookupPendingPull("pr:tgorka/keeper#202")?.url).toBe(
      "https://github.com/tgorka/keeper/pull/202",
    );
    expect(linksAfterB.some(({ id }) => id === "changed:harbor:n-stale-a")).toBe(false);
    expect(linksAfterB.some(({ id }) => id === "note:harbor:n-stale-note")).toBe(false);
    expect(linksAfterB.some(({ id }) => id === "pr:tgorka/keeper#201")).toBe(false);
    expect(linksAfterB.find(({ id }) => id === "changed:harbor:n-fresh-b")?.nodeRef).toEqual({
      server: "https://hq.example",
      domain: "harbor",
      nodeId: "n-fresh-b",
      title: "fresh-b.ts",
    });
    expect(linksAfterB.some(({ id }) => id === "pr:tgorka/keeper#202")).toBe(true);
    expect(place()?.face.note).toBeNull();

    // Case 2: Overlapping stone re-adoption (stone mounts while full screen is still mounted)
    // with a pending refresh that then rejects with `neighbours_busy` must also never restore
    // stale links from B before C arrives!
    const enrichmentC: CompanionNeighboursVm = {
      nodes: [
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-fresh-c",
          title: "fresh-c.ts",
          kind: "changed",
        },
      ],
      pulls: [{ repository: "tgorka/keeper", number: 203 }],
      partial: false,
    };
    let rejectOverlapAfterAdopt!: (err: unknown) => void;
    neighboursCall
      .mockImplementationOnce(
        () =>
          new Promise<CompanionNeighboursVm>((_resolve, reject) => {
            rejectOverlapAfterAdopt = reject;
          }),
      )
      .mockResolvedValueOnce(enrichmentC);

    act(() => {
      showPlaces([]);
      primaryViewStore.setState({ view: COMPANION_VIEW });
    });
    const fullScreen2 = render(<FullScreenHost />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    act(() => {
      companionStore.setState({
        active: companionPage([row("t-a", { updatedAtMs: 300 })], { revision: 1 }),
      });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(4);

    // Mount stone BEFORE full screen unmounts (overlapping ownership handoff), then reject busy.
    act(() => {
      primaryViewStore.setState({ view: RIVER_VIEW });
      showPlaces(["conversation"]);
    });
    fullScreen2.unmount();
    await act(async () => {
      rejectOverlapAfterAdopt(busyError);
      await Promise.resolve();
    });

    const overlapLinksDuringBusy = place()?.face.links ?? [];
    expect(lookupPendingPull("pr:tgorka/keeper#202")).toBeNull();
    expect(overlapLinksDuringBusy.some(({ id }) => id === "pr:tgorka/keeper#202")).toBe(false);
    expect(overlapLinksDuringBusy.some(({ id }) => id === "changed:harbor:n-fresh-b")).toBe(false);
    expect(overlapLinksDuringBusy.some(({ nodeRef }) => nodeRef?.nodeId === "n-fresh-b")).toBe(
      false,
    );
    expect(place()?.face.note).toBe(PARTIAL_NEIGHBOURS_NOTE);

    // Retry resolves with C -> ONLY C is rendered and registered!
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NEIGHBOURS_BUSY_RETRY_MS);
    });
    expect(neighboursCall).toHaveBeenCalledTimes(5);
    const linksAfterC = place()?.face.links ?? [];
    expect(lookupPendingPull("pr:tgorka/keeper#202")).toBeNull();
    expect(lookupPendingPull("pr:tgorka/keeper#203")?.url).toBe(
      "https://github.com/tgorka/keeper/pull/203",
    );
    expect(linksAfterC.some(({ id }) => id === "changed:harbor:n-fresh-b")).toBe(false);
    expect(linksAfterC.find(({ id }) => id === "changed:harbor:n-fresh-c")?.nodeRef).toEqual({
      server: "https://hq.example",
      domain: "harbor",
      nodeId: "n-fresh-c",
      title: "fresh-c.ts",
    });
    expect(place()?.face.note).toBeNull();

    stone.unmount();
    primaryViewStore.setState({ view: RIVER_VIEW });
  });

  it("emits typed nodeRef on verified Saved, Changed, Names, Person, and Session bank links from ConversationPlace and omits nodeRef on Pull Request links", async () => {
    neighboursCall.mockResolvedValueOnce({
      nodes: [
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-changed",
          title: "harbor.ts",
          kind: "changed",
        },
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-named",
          title: "Winter plan",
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
      pulls: [{ repository: "tgorka/keeper", number: 42 }],
      partial: false,
    });

    const view = render(<ConversationPlace />);
    act(() => {
      showPlaces(["conversation"]);
      lives("t-a");
    });

    await waitFor(() =>
      expect(place()?.face.links.some(({ id }) => id === "pr:tgorka/keeper#42")).toBe(true),
    );
    const links = place()?.face.links ?? [];
    const byId = new Map(links.map((one) => [one.id, one]));

    expect(byId.get("saved")?.nodeRef).toEqual({
      server: "https://hq.example",
      domain: "harbor",
      nodeId: "n-saved",
      title: "Restore map position",
    });
    expect(byId.get("changed:harbor:n-changed")?.nodeRef).toEqual({
      server: "https://hq.example",
      domain: "harbor",
      nodeId: "n-changed",
      title: "harbor.ts",
    });
    expect(byId.get("note:harbor:n-named")?.nodeRef).toEqual({
      server: "https://hq.example",
      domain: "harbor",
      nodeId: "n-named",
      title: "Winter plan",
    });
    expect(byId.get("person:keeper://d/harbor/node/n-cora")?.nodeRef).toEqual({
      server: "https://hq.example",
      domain: "harbor",
      nodeId: "n-cora",
      title: "Cora",
    });
    expect(byId.get("person:keeper://d/harbor/node/n-ana")?.nodeRef).toEqual({
      server: "https://hq.example",
      domain: "harbor",
      nodeId: "n-ana",
      title: "Ana",
    });
    expect(byId.get("session:harbor:n-session")?.nodeRef).toEqual({
      server: "https://hq.example",
      domain: "harbor",
      nodeId: "n-session",
      title: "Field guide",
    });
    expect(byId.get("pr:tgorka/keeper#42")?.nodeRef).toBeUndefined();

    // Also verify pre-enrichment fallback emits typed nodeRef on Saved, Person, and Session links.
    const unenriched = neighboursOf(row("t-a"), SAVED, LINKS);
    expect(unenriched.map((one) => [one.id, one.nodeRef])).toEqual([
      [
        "saved",
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-saved",
          title: "Restore map position",
        },
      ],
      [
        "session:harbor:n-session",
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-session",
          title: "Field guide",
        },
      ],
      [
        "person:keeper://d/harbor/node/n-ana",
        {
          server: "https://hq.example",
          domain: "harbor",
          nodeId: "n-ana",
          title: "Ana",
        },
      ],
    ]);

    view.unmount();
  });

  it("retains displayed enrichment and pending PR confirmation across window blur while pausing background refreshes", async () => {
    vi.useFakeTimers();
    try {
      neighboursCall
        .mockResolvedValueOnce({
          nodes: [],
          pulls: [{ repository: "tgorka/keeper", number: 77 }],
          partial: false,
        })
        .mockResolvedValueOnce({
          nodes: [],
          pulls: [{ repository: "tgorka/keeper", number: 77 }],
          partial: false,
        });

      const view = render(<ConversationPlace />);
      await act(async () => {
        showPlaces(["conversation"]);
        lives("t-a");
        await Promise.resolve();
      });

      expect(neighboursCall).toHaveBeenCalledTimes(1);
      expect(place()?.face.links.some(({ id }) => id === "pr:tgorka/keeper#77")).toBe(true);
      expect(lookupPendingPull("pr:tgorka/keeper#77")?.number).toBe(77);

      // Blur while conversation stone is shown: display links and pending PR remain intact,
      // and companion revision movement must NOT trigger a background neighbours fetch.
      act(() => {
        window.dispatchEvent(new Event("blur"));
      });
      await act(async () => {
        companionStore.setState((prev) => ({
          active:
            prev.active === null
              ? null
              : {
                  ...prev.active,
                  revision: prev.active.revision + 1,
                },
        }));
        await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS * 4);
      });
      expect(neighboursCall).toHaveBeenCalledTimes(1);
      expect(place()?.face.links.some(({ id }) => id === "pr:tgorka/keeper#77")).toBe(true);
      expect(lookupPendingPull("pr:tgorka/keeper#77")?.number).toBe(77);

      // Returning focus resumes the deferred refresh cleanly.
      await act(async () => {
        window.dispatchEvent(new Event("focus"));
        await vi.advanceTimersByTimeAsync(NEIGHBOURS_COALESCE_MS + 10);
      });
      expect(neighboursCall).toHaveBeenCalledTimes(2);
      expect(lookupPendingPull("pr:tgorka/keeper#77")?.number).toBe(77);

      view.unmount();
    } finally {
      window.dispatchEvent(new Event("focus"));
      vi.useRealTimers();
    }
  });
});
