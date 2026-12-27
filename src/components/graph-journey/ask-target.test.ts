/**
 * Shared synchronous graph-node target resolver tests (story 3.4).
 */
import { act, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { type CoreClient, type CoreWatchHandlers, resetCoreClientForTest } from "@/lib/core";
import type {
  DomainVm,
  GraphRiverNodeVm,
  GraphRiverOutput,
  GraphRiverStoneVm,
  GraphWatchOutput,
} from "@/lib/core/gen/operations";
import {
  DUPLICATE_DOMAIN_REFUSAL,
  hasDuplicateDomain,
  type RiverFocusContext,
  resolveAtlasNode,
  resolveInspectorTarget,
  resolveOpenFileTarget,
  resolvePlaceNode,
  resolveRiverFocusTarget,
  resolveSearchHit,
  sameAskTarget,
  validateAskTarget,
} from "./ask-target";
import { ALL_DRIVES, type Atlas, driveKey, type Place, type SearchHit } from "./atlas";
import type { OpenLeaf } from "./open-file/use-open-file";
import type { PlaceVm } from "./places/contract";
import { useLinks } from "./places/links";
import { SEARCH_STONE } from "./search-found";
import type { Inspector } from "./use-inspector";
import { useRiver } from "./use-river";

const D_ALPHA: DomainVm = { server: "https://hq-a.example", domain: "alpha" };
const D_BETA: DomainVm = { server: "https://hq-a.example", domain: "beta" };
const D_ALPHA_DUP: DomainVm = { server: "https://hq-b.example", domain: "alpha" };

function nodeVm(parts: Partial<GraphRiverNodeVm> = {}): GraphRiverNodeVm {
  return {
    id: "n-1",
    link: "keeper://d/alpha/node/n-1",
    kind: "Resource",
    title: "Harbor walk",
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

function fakeAtlas({
  drives = [D_ALPHA, D_BETA],
  places = {},
  roots = new Set<string>(),
}: {
  drives?: readonly DomainVm[];
  places?: Record<string, Place[]>;
  roots?: Set<string>;
} = {}): Atlas {
  return {
    drives,
    several: drives.length > 1,
    placesOf: (id: string) => places[id] ?? [],
    foldersOf: (id: string) => places[id] ?? [],
    isRoot: (id: string) => roots.has(id),
  } as unknown as Atlas;
}

function baseCtx(parts: Partial<RiverFocusContext> = {}): RiverFocusContext {
  return {
    activeElement: null,
    viewEl: null,
    mapEl: null,
    atlas: fakeAtlas({
      places: {
        root: [
          { drive: D_ALPHA, id: "r-a" },
          { drive: D_BETA, id: "r-b" },
        ],
        col: [{ drive: D_ALPHA, id: "c-1" }],
        row1: [{ drive: D_ALPHA, id: "n-1" }],
        row2: [{ drive: D_ALPHA, id: "n-2" }],
        merged: [
          { drive: D_ALPHA, id: "m-a" },
          { drive: D_BETA, id: "m-b" },
        ],
      },
      roots: new Set(["root"]),
    }),
    frame: {
      focus: "col",
      stones: [
        {
          node: nodeVm({ id: "col", title: "Journal", kind: "Collection" }),
          rows: [
            nodeVm({ id: "row1", title: "Harbor walk" }),
            nodeVm({ id: "row2", title: "Winter light" }),
          ],
        } as unknown as GraphRiverStoneVm,
      ],
      path: [],
      revision: "1",
    } as unknown as RiverFocusContext["frame"],
    hidden: [],
    current: {
      node: nodeVm({ id: "col", title: "Journal", kind: "Collection" }),
      rows: [],
    } as unknown as GraphRiverStoneVm,
    finderHits: [
      {
        node: nodeVm({ id: "row1", title: "Harbor walk" }),
        incoming: 0,
        collection: null,
        path: [],
      },
      {
        node: nodeVm({ id: "row2", title: "Winter light" }),
        incoming: 0,
        collection: null,
        path: [],
      },
    ],
    selection: { id: "row1", node: nodeVm({ id: "row1", title: "Harbor walk" }) },
    crumbs: [nodeVm({ id: "col", title: "Journal", kind: "Collection" })],
    lastCrumb: nodeVm({ id: "row1", title: "Harbor walk" }),
    found: null,
    picked: null,
    placeHere: null,
    inFolder: null,
    inspectorOpen: false,
    inspected: null,
    inspectedAt: null,
    inspector: null,
    ofNode: true,
    filed: false,
    openLeaf: null,
    fileOwnsEvent: false,
    ...parts,
  };
}

afterEach(() => {
  document.body.innerHTML = "";
});

describe("validateAskTarget & duplicate-domain refusal", () => {
  it("validates canonical node links and rejects invalid identities", () => {
    const ok = validateAskTarget(
      { server: D_ALPHA.server, domain: "alpha", nodeId: "n-1", title: "Harbor walk" },
      [D_ALPHA],
    );
    expect(ok).toEqual({
      kind: "target",
      target: {
        server: D_ALPHA.server,
        domain: "alpha",
        nodeId: "n-1",
        title: "Harbor walk",
        link: "keeper://d/alpha/node/n-1",
      },
    });
    expect(
      sameAskTarget(
        { server: D_ALPHA.server, domain: "alpha", nodeId: "n-1" },
        { server: D_ALPHA.server, domain: "alpha", nodeId: "n-1" },
      ),
    ).toBe(true);
    expect(
      sameAskTarget(
        { server: D_ALPHA.server, domain: "alpha", nodeId: "n-1" },
        { server: D_ALPHA_DUP.server, domain: "alpha", nodeId: "n-1" },
      ),
    ).toBe(false);

    for (const badId of ["", ".", "..", "a/b", "a\\b", "a\nb", "a\u202Eb", "x".repeat(1025)]) {
      expect(
        validateAskTarget(
          { server: D_ALPHA.server, domain: "alpha", nodeId: badId, title: "Bad" },
          [D_ALPHA],
        ),
      ).toEqual({ kind: "none" });
    }
  });

  it("refuses when two held servers share a domain even if one is hidden from the map", () => {
    const drives = [D_ALPHA, D_ALPHA_DUP];
    expect(hasDuplicateDomain(drives, "alpha")).toBe(true);
    expect(
      validateAskTarget(
        { server: D_ALPHA.server, domain: "alpha", nodeId: "n-1", title: "Harbor walk" },
        drives,
      ),
    ).toEqual({ kind: "refuse", sentence: DUPLICATE_DOMAIN_REFUSAL });

    const atlas = fakeAtlas({
      drives,
      places: {
        n: [
          { drive: D_ALPHA, id: "n-1" },
          { drive: D_ALPHA_DUP, id: "n-2" },
        ],
      },
    });
    // Hide the second server's drive from the map — refusal STILL fires!
    expect(
      resolveAtlasNode("n", "Harbor walk", { atlas, hidden: [driveKey(D_ALPHA_DUP)] }),
    ).toEqual({ kind: "refuse", sentence: DUPLICATE_DOMAIN_REFUSAL });
  });
});

describe("resolveAtlasNode, resolveSearchHit, resolvePlaceNode, resolveInspectorTarget", () => {
  it("resolves merged stones via explicit drive -> Inspector choice -> first visible in Atlas order", () => {
    const atlas = fakeAtlas({
      places: {
        merged: [
          { drive: D_ALPHA, id: "m-a" },
          { drive: D_BETA, id: "m-b" },
        ],
      },
    });

    // Default: first visible drive in Atlas order, marked merged.
    expect(resolveAtlasNode("merged", "Shared", { atlas, hidden: [] })).toEqual({
      kind: "target",
      target: {
        server: D_ALPHA.server,
        domain: "alpha",
        nodeId: "m-a",
        title: "Shared",
        link: "keeper://d/alpha/node/m-a",
        merged: true,
      },
    });

    // Inspector choice selects beta.
    expect(
      resolveAtlasNode("merged", "Shared", {
        atlas,
        hidden: [],
        inspectorChoice: { nodeId: "merged", at: { drive: D_BETA, id: "m-b" }, open: true },
      }),
    ).toMatchObject({ kind: "target", target: { domain: "beta", nodeId: "m-b", merged: true } });

    // Explicit drive wins over Inspector choice and is not marked merged.
    expect(
      resolveAtlasNode("merged", "Shared", {
        atlas,
        hidden: [],
        explicitDrive: D_ALPHA,
        inspectorChoice: { nodeId: "merged", at: { drive: D_BETA, id: "m-b" }, open: true },
      }),
    ).toMatchObject({ kind: "target", target: { domain: "alpha", nodeId: "m-a" } });

    // Hiding alpha falls back to beta.
    expect(
      resolveAtlasNode("merged", "Shared", { atlas, hidden: [driveKey(D_ALPHA)] }),
    ).toMatchObject({ kind: "target", target: { domain: "beta", nodeId: "m-b" } });
  });

  it("excludes synthetic All drives root and synthetic place/search ids, allows single-drive root", () => {
    const multi = fakeAtlas({
      places: {
        root: [
          { drive: D_ALPHA, id: "r-a" },
          { drive: D_BETA, id: "r-b" },
        ],
      },
      roots: new Set(["root"]),
    });
    expect(resolveAtlasNode("root", ALL_DRIVES, { atlas: multi, hidden: [] })).toEqual({
      kind: "none",
    });
    expect(resolveAtlasNode(SEARCH_STONE, "Search", { atlas: multi, hidden: [] })).toEqual({
      kind: "none",
    });

    const single = fakeAtlas({
      drives: [D_ALPHA],
      places: { root: [{ drive: D_ALPHA, id: "r-a" }] },
      roots: new Set(["root"]),
    });
    expect(resolveAtlasNode("root", "alpha", { atlas: single, hidden: [] })).toMatchObject({
      kind: "target",
      target: { domain: "alpha", nodeId: "r-a", title: "alpha" },
    });
  });

  it("resolves placed search hits using hit.drive even when hidden, and rejects raw search files", () => {
    const atlas = fakeAtlas({
      places: { n1: [{ drive: D_BETA, id: "n-b" }] },
    });
    const placedHit = {
      id: "h-1",
      drive: D_BETA,
      placed: {
        node: nodeVm({ id: "n1", title: "Found note" }),
        incoming: 0,
        collection: null,
        path: [],
      },
      file: null,
    } as unknown as SearchHit;
    expect(resolveSearchHit(placedHit, atlas, [driveKey(D_BETA)])).toMatchObject({
      kind: "target",
      target: { domain: "beta", nodeId: "n-b", title: "Found note" },
    });

    const rawHit = {
      id: "h-2",
      drive: D_ALPHA,
      placed: null,
      file: { link: "keeper://d/alpha/path/a.md" },
    } as unknown as SearchHit;
    expect(resolveSearchHit(rawHit, atlas, [])).toEqual({ kind: "none" });
  });

  it("resolves People rows via typed nodeRef carrying person name, never handle/room rows", () => {
    expect(
      resolvePlaceNode(
        {
          title: "Their note",
          nodeRef: { server: D_ALPHA.server, domain: "alpha", nodeId: "n-ada", title: "Ada" },
          target: { to: "node", link: "keeper://d/alpha/node/n-ada" },
        },
        [D_ALPHA],
      ),
    ).toMatchObject({
      kind: "target",
      target: { domain: "alpha", nodeId: "n-ada", title: "Ada" },
    });
    expect(
      resolvePlaceNode({ title: "Room", target: { to: "elsewhere", run: () => {} } }, [D_ALPHA]),
    ).toEqual({ kind: "none" });
  });

  it("rejects unresolved, gone, stale, or forgotten-history links and requires typed nodeRef or fresh live proof", async () => {
    const atlas = fakeAtlas({
      places: {
        "n-live": [{ drive: D_ALPHA, id: "n-live" }],
        "n-forgotten": [{ drive: D_ALPHA, id: "n-forgotten" }],
      },
    });
    const liveFrame = {
      focus: "col",
      stones: [
        {
          node: nodeVm({ id: "col", title: "Journal", kind: "Collection" }),
          rows: [{ node: nodeVm({ id: "n-live", title: "Live frame note" }) }],
        } as unknown as GraphRiverStoneVm,
      ],
      path: [],
      revision: "1",
    } as unknown as RiverFocusContext["frame"];
    const linkLive = "keeper://d/alpha/node/n-live";
    const linkForgotten = "keeper://d/alpha/node/n-forgotten";
    const linkGone = "keeper://d/alpha/node/n-gone";
    const linkUnresolved = "keeper://d/alpha/node/n-missing";

    // Arbitrary parsable link with no nodeRef and no live Atlas/link resolution is rejected.
    expect(
      resolvePlaceNode(
        { title: "Missing", target: { to: "node", link: linkUnresolved } },
        [D_ALPHA],
        { atlas, frame: liveFrame, getLink: () => undefined },
      ),
    ).toEqual({ kind: "none" });

    // Node retained ONLY in historical atlas.placesOf (e.g. after atlas.forget()) and NOT in frame or fresh getLink is rejected!
    expect(
      resolvePlaceNode(
        {
          title: "Forgotten note",
          drive: { domain: "alpha", server: D_ALPHA.server },
          target: { to: "node", link: linkForgotten },
        },
        [D_ALPHA],
        { atlas, frame: liveFrame, getLink: () => undefined },
      ),
    ).toEqual({ kind: "none" });
    expect(
      resolvePlaceNode(
        {
          title: "No frame",
          drive: { domain: "alpha", server: D_ALPHA.server },
          target: { to: "node", link: linkLive },
        },
        [D_ALPHA],
        { atlas, getLink: () => undefined },
      ),
    ).toEqual({ kind: "none" });

    // Explicitly gone/away/failed link is rejected even if parsable (and even if nodeRef was stale).
    for (const badState of ["gone", "away", "failed"] as const) {
      expect(
        resolvePlaceNode({ title: "Gone", target: { to: "node", link: linkGone } }, [D_ALPHA], {
          atlas,
          frame: liveFrame,
          getLink: () => badState,
        }),
      ).toEqual({ kind: "none" });
      expect(
        resolvePlaceNode(
          {
            title: "Gone with stale ref",
            nodeRef: { server: D_ALPHA.server, domain: "alpha", nodeId: "n-gone", title: "Gone" },
            target: { to: "node", link: linkGone },
          },
          [D_ALPHA],
          { atlas, frame: liveFrame, getLink: () => badState },
        ),
      ).toEqual({ kind: "none" });
    }

    // Stale entry retained by places.links after a failed refresh MUST be rejected!
    expect(
      resolvePlaceNode(
        {
          title: "Stale refreshed note",
          drive: { domain: "alpha", server: D_ALPHA.server },
          target: { to: "node", link: linkLive },
        },
        [D_ALPHA],
        {
          atlas,
          frame: liveFrame,
          getLink: (link) =>
            link === linkLive
              ? {
                  drive: D_ALPHA,
                  hit: {
                    node: nodeVm({ id: "n-live", title: "Stale note" }),
                    incoming: 0,
                    collection: null,
                    path: [],
                  },
                  stone: null,
                  stale: true,
                }
              : undefined,
        },
      ),
    ).toEqual({ kind: "none" });

    // Fresh non-stale live link resolved via places.links.get with exact drive + node succeeds.
    expect(
      resolvePlaceNode(
        {
          title: "Stale title",
          drive: { domain: "alpha", server: D_ALPHA.server },
          target: { to: "node", link: linkLive },
        },
        [D_ALPHA],
        {
          atlas,
          frame: liveFrame,
          getLink: (link) =>
            link === linkLive
              ? {
                  drive: D_ALPHA,
                  hit: {
                    node: nodeVm({ id: "n-live", title: "Live note" }),
                    incoming: 0,
                    collection: null,
                    path: [],
                  },
                  stone: null,
                }
              : undefined,
        },
      ),
    ).toMatchObject({
      kind: "target",
      target: { server: D_ALPHA.server, domain: "alpha", nodeId: "n-live", title: "Live note" },
    });

    // Active live link currently rendered in frame succeeds for exact drive+node.
    expect(
      resolvePlaceNode(
        {
          title: "Atlas note",
          drive: { domain: "alpha", server: D_ALPHA.server },
          target: { to: "node", link: linkLive },
        },
        [D_ALPHA],
        { atlas, frame: liveFrame, getLink: () => undefined },
      ),
    ).toMatchObject({
      kind: "target",
      target: { server: D_ALPHA.server, domain: "alpha", nodeId: "n-live", title: "Atlas note" },
    });

    // Cold unpinned verified neighbour carrying typed nodeRef resolves even when absent from frame & places.links!
    expect(
      resolvePlaceNode(
        {
          title: "Cold note",
          drive: { domain: "alpha", server: D_ALPHA.server },
          nodeRef: {
            server: D_ALPHA.server,
            domain: "alpha",
            nodeId: "n-cold-unpinned",
            title: "Cold note",
          },
          target: { to: "node", link: "keeper://d/alpha/node/n-cold-unpinned" },
        },
        [D_ALPHA],
        { atlas, frame: liveFrame, getLink: () => undefined },
      ),
    ).toMatchObject({
      kind: "target",
      target: {
        server: D_ALPHA.server,
        domain: "alpha",
        nodeId: "n-cold-unpinned",
        title: "Cold note",
      },
    });

    // Server mismatch on link is rejected.
    expect(
      resolvePlaceNode(
        {
          title: "Wrong server",
          drive: { domain: "alpha", server: D_ALPHA_DUP.server },
          target: { to: "node", link: linkLive },
        },
        [D_ALPHA],
        { atlas, frame: liveFrame, getLink: () => undefined },
      ),
    ).toEqual({ kind: "none" });

    // Real useLinks marks a previously positive entry stale when a subsequent background refresh fails.
    vi.useFakeTimers();
    try {
      // Real useLinks scopes proof to active wanted membership, current Atlas, and tick.seq generation:
      // 1. Pin -> fail refresh -> unpin -> fresh typed conversation bank nodeRef MUST qualify!
      // 2. Pin -> resolve positive -> graph change (before delayed refresh resolves) -> untyped link
      //    MUST NOT qualify from stale retained display data or historical atlas.placesOf!
      const linkFirstFail = "keeper://d/alpha/node/n-first-fail";
      const emptyFrame = {
        focus: "col",
        stones: [
          {
            node: nodeVm({ id: "col", title: "Journal", kind: "Collection" }),
            rows: [],
          } as unknown as GraphRiverStoneVm,
        ],
        path: [],
        revision: "2",
      } as unknown as RiverFocusContext["frame"];
      let resolveDelayedLive:
        | ((val: { kind: "node"; server: string; domain: string; node: string }) => void)
        | null = null;
      let liveMode: "ok" | "fail" | "delay" = "ok";
      const client = {
        call: vi.fn(async (op: string, input: { link?: string }) => {
          if (op === "link.resolve") {
            if (input.link === linkFirstFail) {
              throw { code: "INTERNAL", reason: "disk", message: "transient", retryable: true };
            }
            if (liveMode === "fail") {
              throw { code: "INTERNAL", reason: "disk", message: "transient", retryable: true };
            }
            if (liveMode === "delay") {
              return new Promise((resolve) => {
                resolveDelayedLive = resolve;
              });
            }
            return { kind: "node", server: D_ALPHA.server, domain: "alpha", node: "n-live" };
          }
          if (op === "graph.river") {
            return {
              selected: nodeVm({ id: "n-live", title: "Live note" }),
              path: [nodeVm({ id: "n-live", title: "Live note" })],
              stones: [],
            };
          }
          throw new Error(`unexpected ${op}`);
        }),
      };
      const linksAtlas = {
        drives: [D_ALPHA],
        missing: [],
        pathOf: () => [],
        idOf: (_drive: DomainVm, id: string) => id,
        placesOf: (id: string) => (id === "n-live" ? [{ drive: D_ALPHA, id: "n-live" }] : []),
      } as unknown as Atlas;
      const { result, rerender, unmount } = renderHook(
        ({ seq, wanted, atlasRef }: { seq: number; wanted: readonly string[]; atlasRef: Atlas }) =>
          useLinks(client as never, atlasRef, wanted, { seq, event: null, recent: [] }),
        { initialProps: { seq: 0, wanted: [linkLive, linkFirstFail], atlasRef: linksAtlas } },
      );
      await act(async () => {
        await Promise.resolve();
        await Promise.resolve();
      });
      const initial = result.current.get(linkLive);
      expect(typeof initial === "object" && initial.stale).toBeFalsy();
      expect(result.current.proof(linkLive)).toEqual(initial);
      expect(result.current.get(linkFirstFail)).toBe("failed");

      // Untyped link qualifies at current (atlas, seq=0, wanted) when proof is fresh.
      expect(
        resolvePlaceNode(
          {
            title: "Live note",
            drive: { domain: "alpha", server: D_ALPHA.server },
            target: { to: "node", link: linkLive },
          },
          [D_ALPHA],
          { atlas: linksAtlas, frame: emptyFrame, getLink: result.current.proof },
        ),
      ).toMatchObject({ kind: "target", target: { nodeId: "n-live", title: "Live note" } });

      // Sequence 2a: Graph change (seq=1) BEFORE delayed refresh timer fires ->
      // retained display data stays in `get()`, but `proof()` is undefined and untyped link is REJECTED
      // even though historical `linksAtlas.placesOf("n-live")` still holds it!
      liveMode = "delay";
      rerender({ seq: 1, wanted: [linkLive, linkFirstFail], atlasRef: linksAtlas });
      expect(result.current.get(linkLive)).toEqual(initial);
      expect(result.current.proof(linkLive)).toBeUndefined();
      expect(
        resolvePlaceNode(
          {
            title: "Live note",
            drive: { domain: "alpha", server: D_ALPHA.server },
            target: { to: "node", link: linkLive },
          },
          [D_ALPHA],
          { atlas: linksAtlas, frame: emptyFrame, getLink: result.current.proof },
        ),
      ).toEqual({ kind: "none" });

      // Sequence 2b: Timer fires and refresh RPC is STILL in flight -> untyped link STILL REJECTED!
      await act(async () => {
        vi.advanceTimersByTime(1_600);
        await Promise.resolve();
      });
      expect(resolveDelayedLive).not.toBeNull();
      expect(result.current.proof(linkLive)).toBeUndefined();
      expect(
        resolvePlaceNode(
          {
            title: "Live note",
            drive: { domain: "alpha", server: D_ALPHA.server },
            target: { to: "node", link: linkLive },
          },
          [D_ALPHA],
          { atlas: linksAtlas, frame: emptyFrame, getLink: result.current.proof },
        ),
      ).toEqual({ kind: "none" });

      // Once delayed refresh resolves for seq=1, proof becomes live again!
      await act(async () => {
        resolveDelayedLive?.({
          kind: "node",
          server: D_ALPHA.server,
          domain: "alpha",
          node: "n-live",
        });
        resolveDelayedLive = null;
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(result.current.proof(linkLive)).toBeDefined();
      expect(
        resolvePlaceNode(
          {
            title: "Live note",
            drive: { domain: "alpha", server: D_ALPHA.server },
            target: { to: "node", link: linkLive },
          },
          [D_ALPHA],
          { atlas: linksAtlas, frame: emptyFrame, getLink: result.current.proof },
        ),
      ).toMatchObject({ kind: "target", target: { nodeId: "n-live" } });

      // Sequence 1: Advance river tick so refresh FAILS -> retained display entry is marked stale,
      // then UNPIN both nodes -> obsolete stale/failed history MUST NOT veto fresh typed bank nodeRef!
      liveMode = "fail";
      rerender({ seq: 2, wanted: [linkLive, linkFirstFail], atlasRef: linksAtlas });
      await act(async () => {
        vi.advanceTimersByTime(1_600);
        await Promise.resolve();
        await Promise.resolve();
      });
      const afterFail = result.current.get(linkLive);
      expect(typeof afterFail === "object" && afterFail.stale).toBe(true);
      expect(
        resolvePlaceNode(
          {
            title: "Live note",
            drive: { domain: "alpha", server: D_ALPHA.server },
            target: { to: "node", link: linkLive },
          },
          [D_ALPHA],
          { atlas: linksAtlas, frame: emptyFrame, getLink: result.current.proof },
        ),
      ).toEqual({ kind: "none" });

      // Unpin both nodes!
      rerender({ seq: 2, wanted: [], atlasRef: linksAtlas });
      expect(result.current.proof(linkLive)).toBeUndefined();
      expect(result.current.proof(linkFirstFail)).toBeUndefined();
      // Fresh typed conversation bank nodeRef MUST qualify even though retained display history failed!
      expect(
        resolvePlaceNode(
          {
            title: "Live note",
            drive: { domain: "alpha", server: D_ALPHA.server },
            nodeRef: {
              server: D_ALPHA.server,
              domain: "alpha",
              nodeId: "n-live",
              title: "Live note",
            },
            target: { to: "node", link: linkLive },
          },
          [D_ALPHA],
          { atlas: linksAtlas, frame: emptyFrame, getLink: result.current.proof },
        ),
      ).toMatchObject({ kind: "target", target: { nodeId: "n-live", title: "Live note" } });
      expect(
        resolvePlaceNode(
          {
            title: "Recovered note",
            drive: { domain: "alpha", server: D_ALPHA.server },
            nodeRef: {
              server: D_ALPHA.server,
              domain: "alpha",
              nodeId: "n-first-fail",
              title: "Recovered note",
            },
            target: { to: "node", link: linkFirstFail },
          },
          [D_ALPHA],
          { atlas: linksAtlas, frame: emptyFrame, getLink: result.current.proof },
        ),
      ).toMatchObject({
        kind: "target",
        target: { nodeId: "n-first-fail", title: "Recovered note" },
      });

      // Swapping Atlas instance at the same seq also invalidates prior-Atlas proof immediately.
      liveMode = "ok";
      rerender({ seq: 2, wanted: [linkLive], atlasRef: linksAtlas });
      await act(async () => {
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(result.current.proof(linkLive)).toBeDefined();
      const nextAtlas = { ...linksAtlas } as unknown as Atlas;
      liveMode = "delay";
      rerender({ seq: 2, wanted: [linkLive], atlasRef: nextAtlas });
      expect(result.current.proof(linkLive)).toBeUndefined();
      unmount();
    } finally {
      vi.useRealTimers();
    }
  });

  it("refuses untyped links from a populated retained frame across deletion ticks, delayed/failed rereads, overflow, and watch loss while keeping verified typed nodeRefs accepted", async () => {
    const linkLive = "keeper://d/alpha/node/n-live";
    const rootNode = nodeVm({
      id: "root-a",
      link: "keeper://d/alpha/node/root-a",
      kind: "Collection",
      title: "Alpha",
    });
    const liveNode = nodeVm({ id: "n-live", link: linkLive, title: "Live note" });

    const makeRiverFrame = (revision: string, includeLive: boolean): GraphRiverOutput => ({
      ok: true,
      domain: "alpha",
      layout: "journey",
      page: 0,
      budget: 9,
      below_priority: 0,
      hidden_edges: 0,
      hidden_nodes: 0,
      focus: rootNode.id,
      parent: null,
      min_priority: "normal",
      revision,
      path: [rootNode],
      stones: [
        {
          node: rootNode,
          entries: includeLive ? 1 : 0,
          collections: 0,
          shown: includeLive ? 1 : 0,
          incoming: 0,
          rows: includeLive ? [{ node: liveNode, incoming: 0, kind: "contains" }] : [],
        } as unknown as GraphRiverStoneVm,
      ],
      banks: [],
      edges: [],
      selected: null,
    });

    const watches: CoreWatchHandlers<GraphWatchOutput>[] = [];
    let riverMode: "ok-with-live" | "ok-without-live" | "delay" | "fail" = "ok-with-live";
    let riverRev = "1";
    let pendingRiver: {
      resolve: (val: GraphRiverOutput) => void;
      reject: (err: unknown) => void;
    } | null = null;
    const fakeCore: Pick<CoreClient, "call" | "watch" | "describe"> = {
      call: vi.fn(async (op: string) => {
        if (op === "app.domains") return { domains: [D_ALPHA] };
        if (op === "graph.river") {
          if (riverMode === "delay") {
            return new Promise<GraphRiverOutput>((resolve, reject) => {
              pendingRiver = { resolve, reject };
            });
          }
          if (riverMode === "fail") {
            throw { code: "INTERNAL", reason: "disk", message: "reread failed", retryable: true };
          }
          return makeRiverFrame(riverRev, riverMode === "ok-with-live");
        }
        if (op === "link.resolve") {
          throw { code: "NOT_FOUND", reason: "not_found", message: "gone", retryable: false };
        }
        throw new Error(`unexpected op ${op}`);
      }) as CoreClient["call"],
      watch: ((_op: string, _input: unknown, handlers: CoreWatchHandlers<GraphWatchOutput>) => {
        watches.push(handlers);
        return { started: Promise.resolve(), stop() {} };
      }) as CoreClient["watch"],
      describe: () => Promise.reject(new Error("unused")),
    };
    resetCoreClientForTest(fakeCore as CoreClient);
    try {
      const { result, unmount } = renderHook(() => {
        const river = useRiver();
        const links = useLinks(fakeCore, river.atlas, [linkLive], river.tick);
        return { river, links };
      });
      await act(async () => {
        await Promise.resolve();
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(result.current.river.status).toBe("ready");
      expect(result.current.river.frame).not.toBeNull();
      expect(result.current.river.atlas).not.toBeNull();
      expect(result.current.river.isFrameDriveFresh(driveKey(D_ALPHA))).toBe(true);
      expect(watches.length).toBe(1);

      const untypedPin = {
        title: "Live note",
        drive: { domain: "alpha", server: D_ALPHA.server },
        target: { to: "node" as const, link: linkLive },
      };
      const typedBankNeighbour = {
        title: "Live note",
        drive: { domain: "alpha", server: D_ALPHA.server },
        nodeRef: {
          server: D_ALPHA.server,
          domain: "alpha",
          nodeId: "n-live",
          title: "Live note",
        },
        target: { to: "node" as const, link: linkLive },
      };
      const resolveUntyped = () =>
        resolvePlaceNode(untypedPin, [D_ALPHA], {
          atlas: result.current.river.atlas,
          frame: result.current.river.frame,
          getLink: () => undefined,
          isFrameDriveFresh: result.current.river.isFrameDriveFresh,
        });
      const resolveTyped = () =>
        resolvePlaceNode(typedBankNeighbour, [D_ALPHA], {
          atlas: result.current.river.atlas,
          frame: result.current.river.frame,
          getLink: () => undefined,
          isFrameDriveFresh: result.current.river.isFrameDriveFresh,
        });

      // Baseline: populated fresh frame qualifies untyped link even without link-proof entry.
      expect(resolveUntyped()).toMatchObject({ kind: "target", target: { nodeId: "n-live" } });
      expect(resolveTyped()).toMatchObject({ kind: "target", target: { nodeId: "n-live" } });

      // 1. Deletion tick while reread is DELAYED: old populated frame stays displayed,
      //    but drive freshness is immediately invalidated -> NO Ask for untyped link; typed ref STILL accepted!
      riverMode = "delay";
      await act(async () => {
        watches[0].onEvent({ domain: "alpha", revision: "2", changed: ["n-live"], more: false });
        await Promise.resolve();
      });
      expect(result.current.river.frame?.stones[0].rows).toHaveLength(1);
      expect(result.current.river.isFrameDriveFresh(driveKey(D_ALPHA))).toBe(false);
      expect(result.current.links.proof(linkLive)).toBeUndefined();
      expect(pendingRiver).not.toBeNull();
      expect(resolveUntyped()).toEqual({ kind: "none" });
      expect(resolveTyped()).toMatchObject({ kind: "target", target: { nodeId: "n-live" } });

      // 2. Delayed reread FAILS: populated old frame is STILL retained for display,
      //    drive stays invalidated -> NO Ask for untyped link; typed ref STILL accepted!
      await act(async () => {
        pendingRiver?.reject({
          code: "INTERNAL",
          reason: "disk",
          message: "reread failed",
          retryable: true,
        });
        pendingRiver = null;
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(result.current.river.frame?.stones[0].rows).toHaveLength(1);
      expect(result.current.river.isFrameDriveFresh(driveKey(D_ALPHA))).toBe(false);
      expect(resolveUntyped()).toEqual({ kind: "none" });
      expect(resolveTyped()).toMatchObject({ kind: "target", target: { nodeId: "n-live" } });

      // 3. Overflow tick with fresh successful reread where deleted node is absent ->
      //    frame becomes fresh, deleted node is gone -> still NO Ask for untyped link.
      riverMode = "ok-without-live";
      riverRev = "3";
      await act(async () => {
        watches[0].onEvent({ domain: "alpha", revision: "3", changed: [], more: true });
        await Promise.resolve();
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(result.current.river.isFrameDriveFresh(driveKey(D_ALPHA))).toBe(true);
      expect(result.current.river.frame?.stones[0].rows).toHaveLength(0);
      expect(resolveUntyped()).toEqual({ kind: "none" });
      expect(resolveTyped()).toMatchObject({ kind: "target", target: { nodeId: "n-live" } });

      // 4. Fresh successful reread containing n-live -> untyped link is re-accepted!
      riverMode = "ok-with-live";
      riverRev = "4";
      await act(async () => {
        watches[0].onEvent({ domain: "alpha", revision: "4", changed: ["n-live"], more: false });
        await Promise.resolve();
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(result.current.river.isFrameDriveFresh(driveKey(D_ALPHA))).toBe(true);
      expect(resolveUntyped()).toMatchObject({ kind: "target", target: { nodeId: "n-live" } });

      // 5. Watch loss (onEnd): populated old frame stays displayed, drive freshness drops immediately ->
      //    NO Ask for untyped link; typed ref STILL accepted; re-accepted only after fresh retry read!
      await act(async () => {
        watches[0].onEnd?.(null);
        await Promise.resolve();
      });
      expect(result.current.river.frame?.stones[0].rows).toHaveLength(1);
      expect(result.current.river.isFrameDriveFresh(driveKey(D_ALPHA))).toBe(false);
      expect(resolveUntyped()).toEqual({ kind: "none" });
      expect(resolveTyped()).toMatchObject({ kind: "target", target: { nodeId: "n-live" } });

      // Retry fails first -> STILL refused!
      riverMode = "fail";
      await act(async () => {
        result.current.river.retry();
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(result.current.river.frame?.stones[0].rows).toHaveLength(1);
      expect(result.current.river.isFrameDriveFresh(driveKey(D_ALPHA))).toBe(false);
      expect(resolveUntyped()).toEqual({ kind: "none" });

      // Fresh successful retry containing n-live -> re-accepted!
      riverMode = "ok-with-live";
      riverRev = "5";
      await act(async () => {
        result.current.river.retry();
        await Promise.resolve();
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(result.current.river.isFrameDriveFresh(driveKey(D_ALPHA))).toBe(true);
      expect(resolveUntyped()).toMatchObject({ kind: "target", target: { nodeId: "n-live" } });

      unmount();
    } finally {
      resetCoreClientForTest();
    }
  });

  it("resolves verified bank neighbour beside drawn conversation face while ignoring native/PR/gone links", () => {
    document.body.innerHTML = `
      <div class="drawn-face" tabindex="0">Native view host</div>
      <button data-place-link="bank-verified">Verified note</button>
      <button data-place-link="bank-pr">org/repo #42</button>
      <button data-place-link="bank-gone">Deleted note</button>
    `;
    const drawnFace = document.querySelector<HTMLElement>(".drawn-face") as HTMLElement;
    const bankVerified = document.querySelector<HTMLElement>(
      '[data-place-link="bank-verified"]',
    ) as HTMLElement;
    const bankPr = document.querySelector<HTMLElement>(
      '[data-place-link="bank-pr"]',
    ) as HTMLElement;
    const bankGone = document.querySelector<HTMLElement>(
      '[data-place-link="bank-gone"]',
    ) as HTMLElement;

    const drawnConversation = {
      id: "conversation",
      title: "Conversation",
      face: {
        draw: async () => () => null,
        acts: [],
        rows: [],
        empty: "",
        links: [
          {
            id: "bank-verified",
            verb: "Saved in",
            title: "Harbor walk",
            icon: "file",
            drive: { domain: "alpha", server: D_ALPHA.server },
            nodeRef: {
              server: D_ALPHA.server,
              domain: "alpha",
              nodeId: "n-1",
              title: "Harbor walk",
            },
            target: { to: "node", link: "keeper://d/alpha/node/n-1" },
          },
          {
            id: "bank-pr",
            verb: "Pull request",
            title: "org/repo #42",
            icon: "arrow",
            target: { to: "elsewhere", run: () => {} },
          },
          {
            id: "bank-gone",
            verb: "Mentions",
            title: "Deleted note",
            icon: "file",
            drive: { domain: "alpha", server: D_ALPHA.server },
            target: { to: "node", link: "keeper://d/alpha/node/n-deleted" },
          },
        ],
      },
    } as unknown as PlaceVm;

    // Verified bank neighbour resolves!
    expect(
      resolveRiverFocusTarget(
        baseCtx({ activeElement: bankVerified, placeHere: drawnConversation }),
      ),
    ).toMatchObject({
      kind: "target",
      target: { server: D_ALPHA.server, domain: "alpha", nodeId: "n-1", title: "Harbor walk" },
    });

    // Drawn face / body focus is ignored (no fallback to map selection!).
    expect(
      resolveRiverFocusTarget(baseCtx({ activeElement: drawnFace, placeHere: drawnConversation })),
    ).toEqual({ kind: "none" });
    expect(
      resolveRiverFocusTarget(
        baseCtx({ activeElement: document.body, placeHere: drawnConversation }),
      ),
    ).toEqual({ kind: "none" });

    // PR button is ignored!
    expect(
      resolveRiverFocusTarget(baseCtx({ activeElement: bankPr, placeHere: drawnConversation })),
    ).toEqual({ kind: "none" });

    // Unresolved/gone link is ignored!
    expect(
      resolveRiverFocusTarget(
        baseCtx({
          activeElement: bankGone,
          placeHere: drawnConversation,
          getLink: () => "gone",
        }),
      ),
    ).toEqual({ kind: "none" });
  });

  it("resolves only loaded, non-editing, matching Inspector models and open leaves", () => {
    const at: Place = { drive: D_ALPHA, id: "n-1" };
    const ready = {
      status: "ready",
      error: null,
      editing: false,
      driveKey: driveKey(D_ALPHA),
      model: { node: nodeVm({ id: "n-1", title: "Harbor walk" }) },
    } as unknown as Inspector;
    expect(resolveInspectorTarget(ready, at, [D_ALPHA])).toMatchObject({
      kind: "target",
      target: { domain: "alpha", nodeId: "n-1", title: "Harbor walk" },
    });
    expect(resolveInspectorTarget({ ...ready, editing: true }, at, [D_ALPHA])).toEqual({
      kind: "none",
    });
    expect(resolveInspectorTarget({ ...ready, error: "failed" }, at, [D_ALPHA])).toEqual({
      kind: "none",
    });
    expect(resolveInspectorTarget({ ...ready, driveKey: driveKey(D_BETA) }, at, [D_ALPHA])).toEqual(
      { kind: "none" },
    );

    const leaf = {
      place: at,
      node: nodeVm({ id: "n-1", title: "Harbor walk" }),
    } as unknown as OpenLeaf;
    expect(resolveOpenFileTarget(leaf, [D_ALPHA])).toMatchObject({
      kind: "target",
      target: { domain: "alpha", nodeId: "n-1", title: "Harbor walk" },
    });
  });
});

describe("resolveRiverFocusTarget", () => {
  it("focused rendered target wins over a different selection, with no fallback from unresolved focus", () => {
    document.body.innerHTML = `
      <button data-row="row2">Winter light</button>
      <button data-ask-none="true">No target</button>
    `;
    const row2Btn = document.querySelector<HTMLElement>('[data-row="row2"]') as HTMLElement;
    const noneBtn = document.querySelector<HTMLElement>("[data-ask-none]") as HTMLElement;

    // Focus on row2 wins over selection on row1.
    expect(resolveRiverFocusTarget(baseCtx({ activeElement: row2Btn }))).toMatchObject({
      kind: "target",
      target: { nodeId: "n-2", title: "Winter light" },
    });

    // Unresolved focus does NOT fall back to selected row1 or current stone col!
    expect(resolveRiverFocusTarget(baseCtx({ activeElement: noneBtn }))).toEqual({
      kind: "none",
    });
  });

  it("uses foremost surface defaults on unoccupied ground and never leaks map underneath", () => {
    // Map ground: selected row wins, else current concrete collection.
    expect(resolveRiverFocusTarget(baseCtx({ activeElement: document.body }))).toMatchObject({
      kind: "target",
      target: { nodeId: "n-1", title: "Harbor walk" },
    });
    expect(
      resolveRiverFocusTarget(baseCtx({ activeElement: document.body, selection: null })),
    ).toMatchObject({
      kind: "target",
      target: { nodeId: "c-1", title: "Journal" },
    });

    // Search standing with no picked result: NEVER falls back to underlying map selection!
    expect(
      resolveRiverFocusTarget(
        baseCtx({ activeElement: document.body, found: { hits: [] }, picked: null }),
      ),
    ).toEqual({ kind: "none" });

    // People list without chosen person: NEVER falls back to underlying map selection!
    const peopleList = {
      id: "people",
      title: "People",
      face: { acts: [], rows: [], links: [], empty: "" },
    } as unknown as PlaceVm;
    expect(
      resolveRiverFocusTarget(baseCtx({ activeElement: document.body, placeHere: peopleList })),
    ).toEqual({ kind: "none" });

    // People chosen person face: resolves to face.nodeRef!
    const peopleChosen = {
      id: "people",
      title: "People",
      face: {
        acts: [],
        rows: [],
        links: [],
        empty: "",
        nodeRef: { server: D_ALPHA.server, domain: "alpha", nodeId: "n-ada", title: "Ada" },
      },
    } as unknown as PlaceVm;
    expect(
      resolveRiverFocusTarget(baseCtx({ activeElement: document.body, placeHere: peopleChosen })),
    ).toMatchObject({
      kind: "target",
      target: { domain: "alpha", nodeId: "n-ada", title: "Ada" },
    });
  });
});
