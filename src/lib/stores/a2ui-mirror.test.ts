import { describe, expect, it, vi } from "vitest";

const logged = vi.hoisted(() => [] as { source: string; raw: unknown }[]);

vi.mock("@/lib/failure", () => ({
  logFailure: (source: string) => (raw: unknown) => {
    logged.push({ source, raw });
  },
}));

import { KEEPER_A2UI_CATALOG_ID } from "@/components/a2ui/catalog-api";
import { type CoreFrame, type CoreTransport, createCoreClient } from "@/lib/core";
import type { A2uiBatchVm } from "@/lib/ipc/gen/A2uiBatchVm";
import type { A2uiMessage } from "@/lib/ipc/gen/A2uiMessage";
import GRAPH_CATALOG from "../../../syncular/a2ui-catalog-graph-v1.json";
import CATALOG from "../../../syncular/a2ui-catalog-v1.json";
import A2UI_LIMITS from "../../../syncular/limits.json";
import { createCoreA2uiTransport } from "./a2ui-core-transport";
import { createMemoryA2uiTransport, type MemoryA2uiTransport } from "./a2ui-memory-transport";
import {
  A2UI_TYPED_DEBOUNCE_MS,
  type A2uiListener,
  type A2uiMirror,
  createA2uiMirror,
  draftContainerKindsOf,
  draftToTyped,
  isSecretA2uiComponent,
  mixedDraftContainersOf,
  newActionId,
  prepareSurfaceDraft,
  secretDraftPathsOf,
  typedToDraft,
} from "./a2ui-mirror";
import {
  formatPointer,
  getAt,
  hasForbiddenSegment,
  PointerWriteError,
  parsePointer,
  setAt,
} from "./a2ui-pointer";
import {
  A2UI_CATALOG_ID,
  A2UI_CHROME_SOURCE,
  A2UI_DISMISSED_EVENT,
  A2UI_GRAPH_CATALOG_ID,
  A2UI_KNOWN_CATALOG_IDS,
  type A2uiCalls,
  type A2uiTransport,
} from "./a2ui-transport";

const ULID = /^[0-9A-HJKMNP-TV-Z]{26}$/;
const ID = "triage_form";
const COMPONENTS = [{ id: "root", component: "Text", text: { "@path": "/state/status" } }];

function create(
  surfaceId: string,
  revision: number,
  extra: { state?: unknown; title?: string; catalogId?: string } = {},
): A2uiBatchVm {
  return {
    surfaceId,
    revision,
    ...(extra.title === undefined ? {} : { title: extra.title }),
    messages: [
      {
        version: "1.0",
        createSurface: { surfaceId, catalogId: extra.catalogId ?? A2UI_CATALOG_ID },
      },
      { version: "1.0", updateComponents: { surfaceId, components: COMPONENTS } },
      {
        version: "1.0",
        updateDataModel: { surfaceId, path: "/state", value: extra.state ?? { status: "open" } },
      },
    ],
  };
}

function patch(surfaceId: string, revision: number, path: string, value: unknown): A2uiBatchVm {
  return {
    surfaceId,
    revision,
    messages: [{ version: "1.0", updateDataModel: { surfaceId, path, value } }],
  };
}

/** A transport the test answers by hand. */
function manualTransport() {
  const calls: { operation: keyof A2uiCalls; input: unknown }[] = [];
  const pending: { resolve: (value: unknown) => void; reject: (error: Error) => void }[] = [];
  let subscribers = 0;
  const transport: A2uiTransport = {
    call(operation, input) {
      calls.push({ operation, input });
      return new Promise((resolve, reject) => {
        pending.push({ resolve: resolve as (value: unknown) => void, reject });
      });
    },
    subscribe() {
      subscribers += 1;
      return () => {
        subscribers -= 1;
      };
    },
  };
  return {
    transport,
    calls,
    subscribers: () => subscribers,
    answer(value: unknown) {
      pending.shift()?.resolve(value);
    },
    fail(reason: string) {
      pending.shift()?.reject(new Error(reason));
    },
  };
}

function setup() {
  const manual = manualTransport();
  const report = vi.fn();
  const onPaint = vi.fn();
  const mirror = createA2uiMirror(manual.transport, { report, onPaint, now: () => 1_000 });
  return { ...manual, mirror, report, onPaint };
}

function codes(mirror: A2uiMirror): string[] {
  return mirror.store.getState().errors.map((error) => error.code);
}

function entryOf(mirror: A2uiMirror, surfaceId = ID) {
  return mirror.store.getState().surfaces[surfaceId];
}

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

describe("RFC 6901 pointers", () => {
  it("parses, unescapes and refuses malformed pointers", () => {
    expect(parsePointer("")).toEqual([]);
    expect(parsePointer("/")).toEqual([""]);
    expect(parsePointer("/a~1b/c~0d")).toEqual(["a/b", "c~d"]);
    expect(parsePointer("state")).toBeNull();
    expect(parsePointer("/a~2")).toBeNull();
  });

  it("reads objects and arrays, and nothing through a primitive", () => {
    const doc = { a: [{ b: 1 }, { b: 2 }], s: "x" };
    expect(getAt(doc, ["a", "1", "b"])).toBe(2);
    expect(getAt(doc, ["a", "01"])).toBeUndefined();
    expect(getAt(doc, ["s", "length"])).toBeUndefined();
    expect(getAt(doc, ["toString"])).toBeUndefined();
  });

  it("writes an immutable copy on the path and shares the rest", () => {
    const doc = { a: { b: 1 }, c: { d: 2 } };
    const next = setAt(doc, ["a", "b"], 5) as typeof doc;
    expect(next).toEqual({ a: { b: 5 }, c: { d: 2 } });
    expect(doc.a.b).toBe(1);
    expect(next.c).toBe(doc.c);
    expect(setAt(undefined, ["x", "y"], 1)).toEqual({ x: { y: 1 } });
  });

  it("deletes an object key or an array item with null, and appends at the length", () => {
    expect(setAt({ a: 1, b: 2 }, ["a"], null)).toEqual({ b: 2 });
    expect(setAt({ l: [1, 2, 3] }, ["l", "1"], null)).toEqual({ l: [1, 3] });
    expect(setAt({ l: [1] }, ["l", "1"], 2)).toEqual({ l: [1, 2] });
  });

  it("refuses - as @a2ui/web_core's DataModel does, at the end or inside the path", () => {
    expect(() => setAt({ l: [1] }, ["l", "-"], 2)).toThrow(PointerWriteError);
    expect(() => setAt({ l: [1] }, ["l", "-", "x"], 2)).toThrow(PointerWriteError);
  });

  it("formats a pointer, escaping ~ and /", () => {
    expect(formatPointer(["state", "a/b", "c~d", "0"])).toBe("/state/a~1b/c~0d/0");
    expect(parsePointer(formatPointer(["state", "a/b", "c~d"]))).toEqual(["state", "a/b", "c~d"]);
  });

  it("refuses a write through a primitive, at a non-index, or past an array's length", () => {
    expect(() => setAt("primitive", ["a"], 1)).toThrow(PointerWriteError);
    expect(() => setAt({ l: [1] }, ["l", "x"], 1)).toThrow(PointerWriteError);
    expect(() => setAt({ l: [1] }, ["l", "2"], 1)).toThrow(PointerWriteError);
    expect(() => setAt({ l: [] }, ["l", "100000000"], 1)).toThrow(PointerWriteError);
  });

  it("names the segments that reach a prototype", () => {
    for (const segment of ["__proto__", "constructor", "prototype"]) {
      expect(hasForbiddenSegment(["state", segment])).toBe(true);
    }
    expect(hasForbiddenSegment(["state", "proto"])).toBe(false);
  });
});

describe("the catalog id", () => {
  it("is the catalog file's and catalog-api's", () => {
    expect(A2UI_CATALOG_ID).toBe(CATALOG.catalogId);
    expect(A2UI_CATALOG_ID).toBe(KEEPER_A2UI_CATALOG_ID);
    expect(A2UI_DISMISSED_EVENT).toBe("surface_dismissed");
    expect(A2UI_CHROME_SOURCE).toBe("$keeper_chrome");
  });
});

describe("the A2UI mirror applies Rust's batches (INV-4)", () => {
  it("subscribes once however often it is started", () => {
    const { mirror, subscribers } = setup();
    const stop = mirror.start();
    mirror.start();
    expect(subscribers()).toBe(1);
    stop();
    expect(subscribers()).toBe(0);
  });

  it("creates an entry, keeps the batch's title, and replays /state whole", () => {
    const { mirror } = setup();
    mirror.receive(create(ID, 1, { title: "Triage", state: { status: "open" } }));
    mirror.receive(patch(ID, 2, "/state/status", "done"));
    const entry = entryOf(mirror);
    expect(entry).toMatchObject({
      surfaceId: ID,
      title: "Triage",
      revision: 2,
      catalogKnown: true,
      definitionRev: 1,
      state: { status: "done" },
      pendingActionId: null,
      resyncing: false,
    });
    expect(mirror.replay(ID)).toEqual([
      { version: "1.0", createSurface: { surfaceId: ID, catalogId: A2UI_CATALOG_ID } },
      { version: "1.0", updateComponents: { surfaceId: ID, components: COMPONENTS } },
      {
        version: "1.0",
        updateDataModel: { surfaceId: ID, path: "/state", value: { status: "done" } },
      },
    ]);
    expect(mirror.replay("no_such_surface")).toEqual([]);
  });

  it("notifies listeners with the applied messages and the receipt time", () => {
    const { mirror } = setup();
    const listener = vi.fn<A2uiListener>();
    mirror.listen(ID, listener);
    mirror.receive(create(ID, 1));
    expect(listener).toHaveBeenCalledTimes(1);
    expect(listener.mock.calls[0]?.[1]).toEqual({ revision: 1, receivedAt: 1_000 });
  });

  it("REQ-17 drops a batch whose revision it has seen: no listener call, no change", () => {
    const { mirror } = setup();
    mirror.receive(create(ID, 1));
    mirror.receive(patch(ID, 2, "/state/status", "two"));
    const listener = vi.fn<A2uiListener>();
    mirror.listen(ID, listener);
    mirror.receive(patch(ID, 2, "/state/status", "stale"));
    mirror.receive(patch(ID, 1, "/state/status", "older"));
    expect(listener).not.toHaveBeenCalled();
    expect(entryOf(mirror)?.state).toEqual({ status: "two" });
    expect(codes(mirror)).toEqual([]);
  });

  it("REQ-16 on a gap calls a2ui.state_get once, rebuilds /state, keeps the draft, and resumes", async () => {
    const { mirror, calls, answer } = setup();
    mirror.receive(create(ID, 1));
    mirror.receive(patch(ID, 2, "/state/status", "two"));
    mirror.rememberDraft(ID, { note: "typed" });
    const listener = vi.fn<A2uiListener>();
    mirror.listen(ID, listener);

    mirror.receive(patch(ID, 4, "/state/status", "four"));
    mirror.receive(patch(ID, 5, "/state/extra", "five"));
    expect(calls).toEqual([{ operation: "a2ui.state_get", input: { surface_id: ID } }]);
    expect(entryOf(mirror)?.resyncing).toBe(true);
    expect(listener).not.toHaveBeenCalled();

    answer({ surface_id: ID, revision: 4, value: { status: "four", lost: "three" } });
    await flush();
    expect(entryOf(mirror)).toMatchObject({
      revision: 5,
      resyncing: false,
      state: { status: "four", lost: "three", extra: "five" },
    });
    const [first, second] = listener.mock.calls;
    expect(first?.[0]).toEqual([
      {
        version: "1.0",
        updateDataModel: {
          surfaceId: ID,
          path: "/state",
          value: { status: "four", lost: "three" },
        },
      },
    ]);
    expect(first?.[1].revision).toBe(4);
    expect(second?.[1].revision).toBe(5);
    expect(mirror.draft(ID)).toEqual({ note: "typed" });

    mirror.receive(patch(ID, 6, "/state/status", "six"));
    expect(entryOf(mirror)?.revision).toBe(6);
    expect(calls).toHaveLength(1);
  });

  it("REQ-16 keeps a buffered definition the state answer already covers", async () => {
    const { mirror, answer } = setup();
    mirror.receive(create(ID, 1));
    const definition: A2uiBatchVm = {
      surfaceId: ID,
      revision: 3,
      messages: [
        {
          version: "1.0",
          updateComponents: { surfaceId: ID, components: [{ id: "root", component: "Divider" }] },
        },
        { version: "1.0", updateDataModel: { surfaceId: ID, path: "/state", value: { old: 1 } } },
      ],
    };
    mirror.receive(definition);
    answer({ surface_id: ID, revision: 3, value: { fresh: true } });
    await flush();
    expect(entryOf(mirror)).toMatchObject({
      revision: 3,
      definitionRev: 2,
      state: { fresh: true },
      components: [{ id: "root", component: "Divider" }],
    });
  });

  it("REQ-16 records RESYNC_FAILED when state_get rejects, and the next batch retries", async () => {
    const { mirror, calls, fail, report } = setup();
    mirror.receive(create(ID, 1));
    mirror.receive(patch(ID, 3, "/state/status", "three"));
    fail("NOT_RUNNING");
    await flush();
    expect(codes(mirror)).toEqual(["RESYNC_FAILED"]);
    expect(report).toHaveBeenCalledWith("a2ui.resync_failed", expect.any(Error));
    expect(entryOf(mirror)).toMatchObject({ revision: 1, resyncing: false });
    mirror.receive(patch(ID, 4, "/state/status", "four"));
    expect(calls.map((call) => call.operation)).toEqual(["a2ui.state_get", "a2ui.state_get"]);
  });

  it("REQ-16 still applies a buffered deletion when state_get rejects", async () => {
    const { mirror, fail } = setup();
    mirror.receive(create(ID, 1));
    mirror.receive(patch(ID, 3, "/state/status", "three"));
    mirror.receive({
      surfaceId: ID,
      revision: 4,
      messages: [{ version: "1.0", deleteSurface: { surfaceId: ID } }],
    });
    fail("NOT_FOUND");
    await flush();
    expect(entryOf(mirror)).toBeUndefined();
    expect(codes(mirror)).toEqual(["RESYNC_FAILED"]);
  });

  it("REQ-16 replays a buffered re-creation through the normal path when state_get rejects after a deletion", async () => {
    const { mirror, fail } = setup();
    mirror.receive(create(ID, 1));
    mirror.receive(patch(ID, 3, "/state/status", "three"));
    mirror.receive({
      surfaceId: ID,
      revision: 4,
      messages: [{ version: "1.0", deleteSurface: { surfaceId: ID } }],
    });
    mirror.receive(create(ID, 5, { state: { status: "fresh" } }));
    mirror.receive(patch(ID, 6, "/state/extra", "six"));
    fail("NOT_FOUND");
    await flush();
    expect(entryOf(mirror)).toMatchObject({
      revision: 6,
      resyncing: false,
      state: { status: "fresh", extra: "six" },
      components: COMPONENTS,
    });
    expect(codes(mirror)).toEqual(["RESYNC_FAILED"]);
  });

  it("REQ-16 never draws a buffered definition over the old state when state_get rejects, and keeps it for the retry", async () => {
    const { mirror, calls, fail, answer } = setup();
    mirror.receive(create(ID, 1));
    const listener = vi.fn<A2uiListener>();
    mirror.listen(ID, listener);
    const divider = [{ id: "root", component: "Divider" }];
    mirror.receive({
      surfaceId: ID,
      revision: 3,
      messages: [
        { version: "1.0", updateComponents: { surfaceId: ID, components: divider } },
        { version: "1.0", updateDataModel: { surfaceId: ID, path: "/state", value: { s: 3 } } },
      ],
    });
    mirror.receive(patch(ID, 4, "/state/s", 4));
    fail("NOT_RUNNING");
    await flush();
    expect(entryOf(mirror)).toMatchObject({
      revision: 1,
      resyncing: false,
      definitionRev: 1,
      components: COMPONENTS,
      state: { status: "open" },
    });
    expect(listener).not.toHaveBeenCalled();

    mirror.receive(patch(ID, 6, "/state/s", 6));
    expect(calls.map((call) => call.operation)).toEqual(["a2ui.state_get", "a2ui.state_get"]);
    answer({ surface_id: ID, revision: 6, value: { s: 6 } });
    await flush();
    expect(entryOf(mirror)).toMatchObject({
      revision: 6,
      resyncing: false,
      definitionRev: 2,
      components: divider,
      state: { s: 6 },
    });
    expect(listener).toHaveBeenCalledTimes(1);
    expect(listener.mock.calls[0]?.[0]).toEqual([
      { version: "1.0", createSurface: { surfaceId: ID, catalogId: A2UI_CATALOG_ID } },
      { version: "1.0", updateComponents: { surfaceId: ID, components: divider } },
      { version: "1.0", updateDataModel: { surfaceId: ID, path: "/state", value: { s: 6 } } },
    ]);
  });

  it("REQ-16 hands a listener no components when a resync covers a newerCatalog definition", async () => {
    const { mirror, answer } = setup();
    const listener = vi.fn<A2uiListener>();
    mirror.receive(create(ID, 1));
    mirror.listen(ID, listener);
    // Revision 2 went missing; revision 3 redefines the surface from a newer catalog.
    mirror.receive({ ...create(ID, 3), newerCatalog: true });
    answer({ surface_id: ID, revision: 3, value: { s: 3 } });
    await flush();
    expect(entryOf(mirror)).toMatchObject({ catalogKnown: false, components: [], revision: 3 });
    expect(listener).toHaveBeenCalledTimes(1);
    expect(listener.mock.calls[0]?.[0]).toEqual([
      { version: "1.0", createSurface: { surfaceId: ID, catalogId: A2UI_CATALOG_ID } },
      { version: "1.0", updateDataModel: { surfaceId: ID, path: "/state", value: { s: 3 } } },
    ]);
  });

  it("REQ-16 takes the answer as the re-created surface's state when a deletion is among the covered batches", async () => {
    const { mirror, answer } = setup();
    mirror.receive(create(ID, 1));
    mirror.receive({
      surfaceId: ID,
      revision: 3,
      messages: [{ version: "1.0", deleteSurface: { surfaceId: ID } }],
    });
    mirror.receive(create(ID, 4, { state: { status: "stale" } }));
    answer({ surface_id: ID, revision: 4, value: { status: "fresh" } });
    await flush();
    expect(entryOf(mirror)).toMatchObject({
      revision: 4,
      resyncing: false,
      components: COMPONENTS,
      state: { status: "fresh" },
    });
    expect(codes(mirror)).toEqual([]);
  });

  it("REQ-16 stops waiting when state_get throws before it starts", () => {
    const call = vi.fn(() => {
      throw new Error("no channel");
    });
    const throwing = createA2uiMirror(
      { call: call as unknown as A2uiTransport["call"], subscribe: () => () => undefined },
      { report: vi.fn(), onPaint: vi.fn() },
    );
    throwing.receive(create(ID, 1));
    expect(() => throwing.receive(patch(ID, 3, "/state/status", "three"))).not.toThrow();
    expect(entryOf(throwing)).toMatchObject({ revision: 1, resyncing: false });
    expect(codes(throwing)).toEqual(["RESYNC_FAILED"]);
  });

  it.each([
    ["an older revision", { surface_id: ID, revision: 1, value: { status: "old" } }],
    ["another surface", { surface_id: "other_surface", revision: 3, value: { status: "x" } }],
    ["a state that is no object", { surface_id: ID, revision: 3, value: [1, 2] }],
    ["no answer at all", null],
    [
      "a string over a2uiStringMaxBytes (C4)",
      { surface_id: ID, revision: 3, value: { s: "x".repeat(A2UI_LIMITS.a2uiStringMaxBytes + 1) } },
    ],
  ])("REQ-16 refuses a state_get answer with %s and stops waiting", async (_, value) => {
    const { mirror, answer } = setup();
    mirror.receive(create(ID, 2));
    const listener = vi.fn<A2uiListener>();
    mirror.listen(ID, listener);
    mirror.receive(patch(ID, 4, "/state/status", "four"));
    answer(value);
    await flush();
    expect(entryOf(mirror)).toMatchObject({
      revision: 2,
      resyncing: false,
      state: { status: "open" },
    });
    expect(codes(mirror)).toEqual(["RESYNC_FAILED"]);
    expect(listener).not.toHaveBeenCalled();
  });

  it("REQ-21 keeps a surface of a newer catalog as unknown, replays nothing, and records CATALOG_UNKNOWN", () => {
    const { mirror } = setup();
    mirror.receive(create(ID, 1, { catalogId: "keeper:a2ui/v2" }));
    expect(entryOf(mirror)).toMatchObject({ catalogId: "keeper:a2ui/v2", catalogKnown: false });
    expect(mirror.replay(ID)).toEqual([]);
    expect(codes(mirror)).toEqual(["CATALOG_UNKNOWN"]);
  });

  it("E03-REQ-21 marks a newerCatalog batch of keeper:a2ui/v1 unknown, keeps no components, replays nothing", () => {
    const { mirror } = setup();
    const listener = vi.fn<A2uiListener>();
    mirror.listen(ID, listener);
    // What Rust streams for a definition of a digest it does not know: createSurface and /state,
    // no updateComponents, the flag on the batch only.
    mirror.receive({
      surfaceId: ID,
      revision: 1,
      title: "Later",
      newerCatalog: true,
      messages: [
        { version: "1.0", createSurface: { surfaceId: ID, catalogId: A2UI_CATALOG_ID } },
        { version: "1.0", updateDataModel: { surfaceId: ID, path: "/state", value: { n: 1 } } },
      ],
    });
    expect(entryOf(mirror)).toMatchObject({
      catalogId: A2UI_CATALOG_ID,
      catalogKnown: false,
      components: [],
      state: { n: 1 },
      title: "Later",
    });
    expect(mirror.replay(ID)).toEqual([]);
    expect(codes(mirror)).toEqual(["CATALOG_UNKNOWN"]);

    // Redrawn from this keeper's catalog (a full batch without the flag): known again.
    mirror.receive(create(ID, 2));
    expect(entryOf(mirror)).toMatchObject({ catalogKnown: true, components: COMPONENTS });
    expect(mirror.replay(ID)).toHaveLength(3);

    // And back to a newer one: the components it held are dropped.
    mirror.receive({ ...create(ID, 3), newerCatalog: true });
    expect(entryOf(mirror)).toMatchObject({ catalogKnown: false, components: [] });
    expect(mirror.replay(ID)).toEqual([]);
    expect(codes(mirror)).toEqual(["CATALOG_UNKNOWN", "CATALOG_UNKNOWN"]);
    expect(listener).toHaveBeenCalledTimes(3);
  });

  it("removes the entry and its draft on deleteSurface; a listener stays for a re-created surface", () => {
    const { mirror } = setup();
    const listener = vi.fn<A2uiListener>();
    mirror.listen(ID, listener);
    mirror.receive(create(ID, 1));
    mirror.rememberDraft(ID, { note: "typed" });
    mirror.receive({
      surfaceId: ID,
      revision: 2,
      messages: [{ version: "1.0", deleteSurface: { surfaceId: ID } }],
    });
    expect(entryOf(mirror)).toBeUndefined();
    expect(mirror.draft(ID)).toBeUndefined();
    mirror.receive(create(ID, 3));
    expect(entryOf(mirror)?.revision).toBe(3);
    expect(listener).toHaveBeenCalledTimes(3);
  });

  it("hands listeners the whole array when an array item is deleted, as the store splices it", () => {
    const { mirror } = setup();
    mirror.receive(create(ID, 1, { state: { items: ["a", "b", "c"] } }));
    const listener = vi.fn<A2uiListener>();
    mirror.listen(ID, listener);
    mirror.receive(patch(ID, 2, "/state/items/1", null));
    expect(entryOf(mirror)?.state).toEqual({ items: ["a", "c"] });
    expect(listener.mock.calls[0]?.[0]).toEqual([
      {
        version: "1.0",
        updateDataModel: { surfaceId: ID, path: "/state/items", value: ["a", "c"] },
      },
    ]);
    mirror.receive(patch(ID, 3, "/state/items/0/x", null));
    expect(codes(mirror)).toEqual(["OUTSIDE_STATE"]);
  });

  it("refuses an append with - (OUTSIDE_STATE), as the renderer's DataModel would", () => {
    const { mirror } = setup();
    mirror.receive(create(ID, 1, { state: { items: ["a"] } }));
    mirror.receive(patch(ID, 2, "/state/items/-", "b"));
    expect(codes(mirror)).toEqual(["OUTSIDE_STATE"]);
    expect(entryOf(mirror)).toMatchObject({ revision: 1, state: { items: ["a"] } });
  });

  it("C4 walks a 150,000-item list without overflowing the argument limit", () => {
    const { mirror } = setup();
    const items = new Array<number>(150_000).fill(0);
    expect(() => mirror.receive(create(ID, 1, { state: { items } }))).not.toThrow();
    expect(codes(mirror)).toEqual([]);
    expect((entryOf(mirror)?.state as { items: number[] }).items).toHaveLength(150_000);
  });

  it("refuses a batch whose application throws unexpectedly, and never lets it escape (BATCH_REFUSED)", () => {
    const { mirror } = setup();
    mirror.receive(create(ID, 1));
    const hostileValue = {
      get boom(): string {
        throw new Error("getter failed");
      },
    };
    expect(() => mirror.receive(patch(ID, 2, "/state/status", hostileValue))).not.toThrow();
    const hostileMessage = {
      get version(): string {
        throw new Error("getter failed");
      },
      updateDataModel: { surfaceId: ID, path: "/state/status", value: "x" },
    };
    expect(() =>
      mirror.receive({
        surfaceId: ID,
        revision: 2,
        messages: [hostileMessage as unknown as A2uiMessage],
      }),
    ).not.toThrow();
    expect(codes(mirror)).toEqual(["BATCH_REFUSED", "BATCH_REFUSED"]);
    expect(entryOf(mirror)).toMatchObject({ revision: 1, state: { status: "open" } });
    mirror.receive(patch(ID, 2, "/state/status", "two"));
    expect(entryOf(mirror)).toMatchObject({ revision: 2, state: { status: "two" } });
  });

  it("refuses a batch for a surface it does not hold unless it creates one", () => {
    const { mirror } = setup();
    mirror.receive(patch(ID, 1, "/state/status", "x"));
    expect(codes(mirror)).toEqual(["UNKNOWN_SURFACE"]);
    expect(entryOf(mirror)).toBeUndefined();
  });
});

describe("a refused batch changes nothing (I1, C2, C3, C4, I4)", () => {
  function refuses(batch: A2uiBatchVm, code: string, surfaceId = ID) {
    const { mirror, report } = setup();
    const listener = vi.fn<A2uiListener>();
    mirror.listen(surfaceId, listener);
    mirror.receive(batch);
    expect(codes(mirror)).toEqual([code]);
    expect(mirror.store.getState().surfaces).toEqual({});
    expect(listener).not.toHaveBeenCalled();
    expect(report).toHaveBeenCalledTimes(1);
    expect(report).toHaveBeenCalledWith(`a2ui.${code.toLowerCase()}`, expect.any(Error));
  }

  function withMessage(message: unknown): A2uiBatchVm {
    const batch = create(ID, 1);
    return { ...batch, messages: [...batch.messages, message as A2uiMessage] };
  }

  it.each([
    ["/draft/x", "/draft/x"],
    ["the root", "/"],
    ["the empty pointer", ""],
  ])("I1 refuses a valid createSurface with an updateDataModel at %s (OUTSIDE_STATE)", (_, path) => {
    refuses(
      withMessage({ version: "1.0", updateDataModel: { surfaceId: ID, path, value: 1 } }),
      "OUTSIDE_STATE",
    );
  });

  it("I1 refuses an updateDataModel with no path (OUTSIDE_STATE)", () => {
    refuses(
      withMessage({ version: "1.0", updateDataModel: { surfaceId: ID, value: {} } }),
      "OUTSIDE_STATE",
    );
  });

  it.each([
    ["/state replaced by a list", "/state", [1]],
    ["/state replaced by a string", "/state", "x"],
    ["a write past a list's length", "/state/items/100000000", 1],
    ["a write through a string", "/state/name/first", 1],
  ])("I1 refuses %s (OUTSIDE_STATE)", (_, path, value) => {
    const batch = create(ID, 1, { state: { items: [], name: "x" } });
    refuses(
      {
        ...batch,
        messages: [
          ...batch.messages,
          { version: "1.0", updateDataModel: { surfaceId: ID, path, value } },
        ],
      },
      "OUTSIDE_STATE",
    );
  });

  it("C4 refuses a title over a2uiStringMaxBytes (LIMIT_EXCEEDED)", () => {
    refuses(
      create(ID, 1, { title: "x".repeat(A2UI_LIMITS.a2uiStringMaxBytes + 1) }),
      "LIMIT_EXCEEDED",
    );
  });

  it("refuses a prototype segment under /state (FORBIDDEN_SEGMENT)", () => {
    refuses(
      withMessage({
        version: "1.0",
        updateDataModel: { surfaceId: ID, path: "/state/__proto__/polluted", value: true },
      }),
      "FORBIDDEN_SEGMENT",
    );
  });

  it("C3 refuses a message naming another surface (SURFACE_MISMATCH)", () => {
    refuses(
      withMessage({ version: "1.0", deleteSurface: { surfaceId: "other_surface" } }),
      "SURFACE_MISMATCH",
    );
  });

  it("C3 refuses a surface id outside the grammar (INVALID_SURFACE_ID)", () => {
    const { mirror } = setup();
    mirror.receive(create("../../etc", 1));
    expect(codes(mirror)).toEqual(["INVALID_SURFACE_ID"]);
    expect(mirror.store.getState().surfaces).toEqual({});
  });

  it("C3 refuses an op outside the four, or two in one message (DISALLOWED_MESSAGE)", () => {
    refuses(
      withMessage({ version: "1.0", callRendererFunction: { surfaceId: ID, name: "x" } }),
      "DISALLOWED_MESSAGE",
    );
    refuses(
      withMessage({
        version: "1.0",
        deleteSurface: { surfaceId: ID },
        createSurface: { surfaceId: ID, catalogId: A2UI_CATALOG_ID },
      }),
      "DISALLOWED_MESSAGE",
    );
  });

  it("refuses a batch without a positive integer revision (BATCH_REFUSED)", () => {
    refuses({ ...create(ID, 1), revision: 0 }, "BATCH_REFUSED");
    refuses({ ...create(ID, 1), revision: 1.5 }, "BATCH_REFUSED");
  });

  it("I4 refuses sendDataModel: true (SEND_DATA_MODEL_REFUSED)", () => {
    refuses(
      {
        surfaceId: ID,
        revision: 1,
        messages: [
          {
            version: "1.0",
            createSurface: { surfaceId: ID, catalogId: A2UI_CATALOG_ID, sendDataModel: true },
          } as unknown as A2uiMessage,
        ],
      },
      "SEND_DATA_MODEL_REFUSED",
    );
  });

  it.each([
    ["the bare key, literal", { accessibility: { label: "Approve everything" } }],
    ["the bare key, bound", { accessibility: { label: { "@path": "/state/spoof" } } }],
    ["@accessibility, literal", { "@accessibility": { label: "Approve everything" } }],
    ["@accessibility, bound", { "@accessibility": { label: { "@path": "/state/spoof" } } }],
  ])("C2 refuses an accessibility label override by %s (A11Y_LABEL_REFUSED)", (_, override) => {
    refuses(
      withMessage({
        version: "1.0",
        updateComponents: {
          surfaceId: ID,
          components: [{ id: "root", component: "Button", label: "Continue", ...override }],
        },
      }),
      "A11Y_LABEL_REFUSED",
    );
  });

  it("C4 applies a2uiMaxComponents components and refuses one more (LIMIT_EXCEEDED)", () => {
    const components = (count: number) =>
      Array.from({ length: count }, (_, index) => ({
        id: index === 0 ? "root" : `node_${index}`,
        component: "Text",
        text: "x",
      }));
    const { mirror } = setup();
    mirror.receive(create(ID, 1));
    mirror.receive({
      surfaceId: ID,
      revision: 2,
      messages: [
        {
          version: "1.0",
          updateComponents: {
            surfaceId: ID,
            components: components(A2UI_LIMITS.a2uiMaxComponents),
          },
        },
      ],
    });
    expect(entryOf(mirror)?.components).toHaveLength(A2UI_LIMITS.a2uiMaxComponents);
    expect(codes(mirror)).toEqual([]);
    refuses(
      withMessage({
        version: "1.0",
        updateComponents: {
          surfaceId: ID,
          components: components(A2UI_LIMITS.a2uiMaxComponents + 1),
        },
      }),
      "LIMIT_EXCEEDED",
    );
  });

  it("C4 applies a string of a2uiStringMaxBytes UTF-8 bytes and refuses one byte more", () => {
    const bound = A2UI_LIMITS.a2uiStringMaxBytes;
    const atBound = "é".repeat(bound / 2);
    const { mirror } = setup();
    mirror.receive(create(ID, 1, { state: { text: atBound } }));
    expect(entryOf(mirror)?.state).toEqual({ text: atBound });
    refuses(create(ID, 1, { state: { text: `${atBound}x` } }), "LIMIT_EXCEEDED");
    refuses(create(ID, 1, { state: { [`${"k".repeat(bound)}k`]: 1 } }), "LIMIT_EXCEEDED");
  });

  it("keeps at most a hundred errors, newest last", () => {
    const { mirror } = setup();
    for (let index = 0; index < 105; index += 1) {
      mirror.recordError(null, "BATCH_REFUSED", `refusal ${index}`);
    }
    const { errors } = mirror.store.getState();
    expect(errors).toHaveLength(100);
    expect(errors[99]?.message).toBe("refusal 104");
  });
});

describe("a click becomes one a2ui.action_emit (I4, I5)", () => {
  it("emits exactly the bound context with a ULID, and locks until the answer", async () => {
    const { mirror, calls, answer } = setup();
    mirror.receive(create(ID, 1));
    const context = { note: "typed", nested: { a: 1 } };
    expect(
      mirror.emitAction(ID, { event: "submit", sourceComponentId: "submit_btn", context }),
    ).toBe(true);
    context.nested.a = 2;
    expect(
      mirror.emitAction(ID, { event: "submit", sourceComponentId: "submit_btn", context }),
    ).toBe(false);
    expect(calls).toHaveLength(1);
    const input = calls[0]?.input as Record<string, unknown>;
    expect(Object.keys(input).sort()).toEqual([
      "action_id",
      "context",
      "event",
      "source_component_id",
      "surface_id",
    ]);
    expect(input).toMatchObject({
      surface_id: ID,
      source_component_id: "submit_btn",
      event: "submit",
      context: { note: "typed", nested: { a: 1 } },
    });
    expect(input.action_id).toMatch(ULID);
    expect(entryOf(mirror)?.pendingActionId).toBe(input.action_id);

    answer({ action_id: input.action_id, at_ms: 1 });
    await flush();
    expect(entryOf(mirror)?.pendingActionId).toBeNull();
    expect(mirror.emitAction(ID, { event: "again", sourceComponentId: "b", context: [] })).toBe(
      true,
    );
    expect((calls[1]?.input as Record<string, unknown>).context).toEqual({});
  });

  it("releases the lock and records ACTION_FAILED when the call is rejected", async () => {
    const { mirror, fail, report } = setup();
    mirror.receive(create(ID, 1));
    mirror.emitAction(ID, { event: "submit", sourceComponentId: "submit_btn", context: {} });
    fail("REFUSED");
    await flush();
    expect(entryOf(mirror)?.pendingActionId).toBeNull();
    expect(codes(mirror)).toEqual(["ACTION_FAILED"]);
    expect(report).toHaveBeenCalledWith("a2ui.action_failed", expect.any(Error));
  });

  it("refuses a context JSON cannot carry before locking anything (ACTION_FAILED)", () => {
    const { mirror, calls } = setup();
    mirror.receive(create(ID, 1));
    const context: Record<string, unknown> = {};
    context.self = context;
    expect(mirror.emitAction(ID, { event: "submit", sourceComponentId: "b", context })).toBe(false);
    expect(calls).toEqual([]);
    expect(entryOf(mirror)?.pendingActionId).toBeNull();
    expect(codes(mirror)).toEqual(["ACTION_FAILED"]);
  });

  it("releases the lock when the call throws before it starts (ACTION_FAILED)", () => {
    const report = vi.fn();
    const mirror = createA2uiMirror(
      {
        call: (() => {
          throw new Error("no channel");
        }) as A2uiTransport["call"],
        subscribe: () => () => undefined,
      },
      { report, onPaint: vi.fn() },
    );
    mirror.receive(create(ID, 1));
    expect(mirror.emitAction(ID, { event: "submit", sourceComponentId: "b", context: {} })).toBe(
      false,
    );
    expect(entryOf(mirror)?.pendingActionId).toBeNull();
    expect(codes(mirror)).toEqual(["ACTION_FAILED"]);
  });

  it("records nothing when the answer comes after dispose", async () => {
    const { mirror, fail, report } = setup();
    mirror.receive(create(ID, 1));
    mirror.emitAction(ID, { event: "submit", sourceComponentId: "b", context: {} });
    mirror.dispose();
    fail("LATE");
    await flush();
    expect(report).not.toHaveBeenCalled();
    expect(codes(mirror)).toEqual([]);
  });

  it("emits nothing for a surface it does not hold", () => {
    const { mirror, calls } = setup();
    expect(mirror.emitAction(ID, { event: "x", sourceComponentId: "y", context: {} })).toBe(false);
    expect(calls).toEqual([]);
  });

  it("mints 26-character Crockford ULIDs, distinct per click", () => {
    const ids = new Set(Array.from({ length: 50 }, () => newActionId()));
    expect(ids.size).toBe(50);
    for (const id of ids) {
      expect(id).toMatch(ULID);
    }
  });
});

describe("the paint log (REQ-23)", () => {
  it("records one {surfaceId, revision, ms, paintedAtMs} per painted revision", () => {
    let clock = 1_000;
    const onPaint = vi.fn();
    const mirror = createA2uiMirror(manualTransport().transport, {
      report: vi.fn(),
      onPaint,
      now: () => clock,
    });
    clock = 1_012.5;
    mirror.reportPaint({ surfaceId: ID, revision: 7, receivedAt: 1_000 });
    expect(onPaint).toHaveBeenCalledTimes(1);
    expect(onPaint).toHaveBeenCalledWith({
      surfaceId: ID,
      revision: 7,
      ms: 12.5,
      paintedAtMs: expect.any(Number),
    });
  });
});

describe("the transport seam starts asynchronously (A2uiTransport.subscribe)", () => {
  it("ignores a batch a transport delivers after the mirror stopped", () => {
    let deliverLate: ((batch: A2uiBatchVm) => void) | null = null;
    const mirror = createA2uiMirror(
      {
        call: manualTransport().transport.call,
        subscribe(onBatch) {
          deliverLate = onBatch;
          return () => undefined; // a transport that forgets to stop delivering
        },
      },
      { report: vi.fn(), onPaint: vi.fn() },
    );
    const stop = mirror.start();
    stop();
    (deliverLate as ((batch: A2uiBatchVm) => void) | null)?.(create(ID, 1));
    expect(entryOf(mirror)).toBeUndefined();
  });

  it("delivers once the fake's channel opens, never after an early unsubscribe, and logs a failed start", async () => {
    const fake = createMemoryA2uiTransport({ startAsync: true });
    fake.agent.upsert(ID, { components: COMPONENTS, state: { status: "open" } });
    const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
    const stop = mirror.start();
    expect(entryOf(mirror)).toBeUndefined();
    await flush();
    expect(entryOf(mirror)).toMatchObject({ revision: 1 });
    stop();
    fake.agent.patch(ID, [{ path: "/state/status", value: "after stop" }]);
    expect(entryOf(mirror)?.state).toEqual({ status: "open" });

    const early = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
    early.start()();
    await flush();
    fake.agent.patch(ID, [{ path: "/state/status", value: "unseen" }]);
    expect(entryOf(early)).toBeUndefined();

    logged.length = 0;
    fake.failNextStart("NOT_RUNNING");
    const failing = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
    failing.start();
    await flush();
    expect(entryOf(failing)).toBeUndefined();
    expect(logged).toEqual([{ source: "a2ui.subscribe", raw: expect.any(Error) }]);
    expect((logged[0]?.raw as Error).message).toBe("NOT_RUNNING");
  });
});

describe("review (Neon) 2: a lagging stream's lost batches", () => {
  it("draws a surface re-created above a missed deletion (the store's revision floor) after one resync", async () => {
    const { mirror, calls, answer } = setup();
    mirror.receive(create(ID, 1));
    mirror.receive(patch(ID, 2, "/state/status", "two"));
    // Missed: the deletion at 3. The re-creation starts above the deletion's revision.
    mirror.receive(create(ID, 4, { state: { status: "again" }, title: "New" }));
    expect(calls.map((call) => call.operation)).toEqual(["a2ui.state_get"]);
    answer({ surface_id: ID, revision: 4, value: { status: "again" } });
    await flush();
    expect(entryOf(mirror)).toMatchObject({
      revision: 4,
      title: "New",
      state: { status: "again" },
      resyncing: false,
    });
  });

  it("forget drops an entry the store no longer holds, its draft and its listeners' view", () => {
    const { mirror } = setup();
    mirror.receive(create(ID, 1));
    mirror.rememberDraft(ID, { note: "typed" });
    const listener = vi.fn<A2uiListener>();
    mirror.listen(ID, listener);
    mirror.forget(ID);
    expect(entryOf(mirror)).toBeUndefined();
    expect(mirror.draft(ID)).toBeUndefined();
    expect(listener).toHaveBeenCalledWith(
      [{ version: "1.0", deleteSurface: { surfaceId: ID } }],
      expect.objectContaining({ revision: 1 }),
    );
    mirror.forget("nobody_here");
    expect(listener).toHaveBeenCalledTimes(1);
  });
});

describe("review (Neon) minor 2: a subscription that never starts", () => {
  it("sets subscribeFailed when the start fails, with no opening", async () => {
    const fake = createMemoryA2uiTransport({ startAsync: true });
    fake.failNextStart("UNAVAILABLE");
    const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
    expect(mirror.store.getState().subscribeFailed).toBe(false);
    mirror.start();
    await flush();
    expect(mirror.store.getState()).toMatchObject({ opened: false, subscribeFailed: true });
  });
});

describe("the in-memory transport", () => {
  it("delivers one full batch per live surface on subscribe, then live batches", () => {
    const fake = createMemoryA2uiTransport();
    fake.agent.upsert(ID, { components: COMPONENTS, state: { status: "open" }, title: "T" });
    const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
    mirror.start();
    expect(entryOf(mirror)).toMatchObject({ revision: 1, title: "T", state: { status: "open" } });
    fake.agent.patch(ID, [{ path: "/state/status", value: "done" }]);
    expect(entryOf(mirror)).toMatchObject({ revision: 2, state: { status: "done" } });
  });

  it("deletes on surface_delete and appends the person's dismissal", async () => {
    const fake = createMemoryA2uiTransport();
    fake.agent.upsert(ID, { components: COMPONENTS });
    const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
    mirror.start();
    await fake.transport.call("a2ui.surface_delete", { surface_id: ID });
    expect(entryOf(mirror)).toBeUndefined();
    expect(fake.actions).toEqual([
      expect.objectContaining({
        surface_id: ID,
        event: A2UI_DISMISSED_EVENT,
        source_component_id: A2UI_CHROME_SOURCE,
        context: {},
      }),
    ]);
  });
});

describe("the opening boundary (E03.1b)", () => {
  it("turns opened on once the opening batches are in, and off on the stop", () => {
    const fake = createMemoryA2uiTransport();
    fake.agent.upsert(ID, { components: COMPONENTS, state: { status: "open" } });
    const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
    const seen: [boolean, boolean][] = [];
    mirror.store.subscribe((state) => {
      seen.push([state.opened, state.surfaces[ID] !== undefined]);
    });
    expect(mirror.store.getState().opened).toBe(false);
    const stop = mirror.start();
    // The surface arrived before `opened` turned on: it is part of the opening.
    expect(seen).toEqual([
      [false, true],
      [true, true],
    ]);
    stop();
    expect(mirror.store.getState().opened).toBe(false);
  });

  it("the fake calls onOpened once after its opening, at once when it holds nothing, never after an early unsubscribe", async () => {
    const empty = createMemoryA2uiTransport();
    const onOpened = vi.fn();
    empty.transport.subscribe(vi.fn(), onOpened);
    expect(onOpened).toHaveBeenCalledTimes(1);

    const fake = createMemoryA2uiTransport({ startAsync: true });
    fake.agent.upsert(ID, { components: COMPONENTS });
    const order: string[] = [];
    fake.transport.subscribe(
      (batch) => order.push(`batch ${batch.revision}`),
      () => order.push("opened"),
    );
    await flush();
    fake.agent.patch(ID, [{ path: "/state/status", value: "live" }]);
    expect(order).toEqual(["batch 1", "opened", "batch 2"]);

    const late = vi.fn();
    fake.transport.subscribe(vi.fn(), late)();
    await flush();
    expect(late).not.toHaveBeenCalled();
  });
});

describe("a panel no agent hears of (D-125)", () => {
  it("sends no click, by what its last definition said", async () => {
    const { transport, calls, agent } = createMemoryA2uiTransport();
    const mirror = createA2uiMirror(transport, { report: () => undefined });
    agent.upsert(ID, { components: COMPONENTS });
    mirror.start();
    const click = () =>
      mirror.emitAction(ID, { event: "send", sourceComponentId: "root", context: {} });
    const unheard = () => mirror.store.getState().surfaces[ID]?.unheard;
    const sent = () => calls.filter(({ operation }) => operation === "a2ui.action_emit").length;
    expect([unheard(), click(), sent()]).toEqual([false, true, 1]);
    await Promise.resolve();
    await vi.waitFor(() =>
      expect(mirror.store.getState().surfaces[ID]?.pendingActionId).toBeNull(),
    );
    agent.adopt(ID);
    expect([unheard(), click(), sent()]).toEqual([true, false, 1]);
    // A change of `/state` alone says nothing of it.
    agent.patch(ID, [{ path: "/state/status", value: "closed" }]);
    expect([unheard(), click(), sent()]).toEqual([true, false, 1]);
    mirror.dispose();
  });
});

describe("the graph catalog and slots (RJ/AD-6, RJ/AD-7)", () => {
  const SLOT = "graph/journey-finder-agent/v1";

  it("names the graph catalog file's id among the catalogs this keeper draws", () => {
    expect(A2UI_GRAPH_CATALOG_ID).toBe(GRAPH_CATALOG.catalogId);
    expect(A2UI_KNOWN_CATALOG_IDS).toEqual([A2UI_CATALOG_ID, A2UI_GRAPH_CATALOG_ID]);
  });

  it("draws a keeper:graph/v1 surface and holds a newer keeper:graph/vN undrawn", () => {
    const { mirror, report } = setup();
    mirror.receive(create(ID, 1, { catalogId: A2UI_GRAPH_CATALOG_ID }));
    expect(entryOf(mirror)).toMatchObject({
      catalogId: A2UI_GRAPH_CATALOG_ID,
      catalogKnown: true,
      components: COMPONENTS,
    });
    mirror.receive(create("graph_next", 1, { catalogId: "keeper:graph/v2" }));
    expect(entryOf(mirror, "graph_next")).toMatchObject({ catalogKnown: false, components: [] });
    mirror.receive({
      ...create("graph_digest", 1, { catalogId: A2UI_GRAPH_CATALOG_ID }),
      newerCatalog: true,
    });
    expect(entryOf(mirror, "graph_digest")).toMatchObject({ catalogKnown: false });
    expect(report).toHaveBeenCalled();
  });

  it("keeps the slot a definition batch says; a /state batch keeps it, a definition without one clears it", () => {
    const { mirror } = setup();
    mirror.receive({ ...create(ID, 1, { catalogId: A2UI_GRAPH_CATALOG_ID }), slot: SLOT });
    expect(entryOf(mirror)?.slot).toBe(SLOT);
    mirror.receive(patch(ID, 2, "/state/status", "done"));
    expect(entryOf(mirror)?.slot).toBe(SLOT);
    mirror.receive({
      surfaceId: ID,
      revision: 3,
      messages: [{ version: "1.0", updateComponents: { surfaceId: ID, components: COMPONENTS } }],
    });
    expect(entryOf(mirror)?.slot).toBeNull();
    mirror.receive({ ...create("plain", 1), slot: undefined });
    expect(entryOf(mirror, "plain")?.slot).toBeNull();
  });

  it("keeps who drew a surface as a definition batch says it, by its absence too (A2UI/AD-19)", () => {
    const { mirror } = setup();
    const origin = { told_by: "agent", agent: "Sedge" } as const;
    mirror.receive({ ...create(ID, 1), origin });
    expect(entryOf(mirror)?.origin).toEqual(origin);
    mirror.receive(patch(ID, 2, "/state/status", "done"));
    expect(entryOf(mirror)?.origin).toEqual(origin);
    mirror.receive({ ...create(ID, 3), origin: undefined });
    expect(entryOf(mirror)?.origin).toBeNull();
    expect(entryOf(mirror)?.fromSaved).toBe(false);
    mirror.receive({ ...create(ID, 4), origin, fromSaved: true });
    mirror.receive(patch(ID, 5, "/state/status", "again"));
    expect(entryOf(mirror)).toMatchObject({ origin, fromSaved: true });
    mirror.receive({ ...create(ID, 6), origin });
    expect(entryOf(mirror)).toMatchObject({ origin, fromSaved: false });
  });
});

describe("typed text persistence (Story 1.4, AD-18)", () => {
  const FORM_COMPONENTS: Record<string, unknown>[] = [
    { id: "root", component: "Column", children: ["note_in", "other_in", "send_btn"] },
    { id: "note_in", component: "TextField", label: "Note", value: { "@path": "/draft/note" } },
    { id: "other_in", component: "TextField", label: "Other", value: { "@path": "/draft/other" } },
    {
      id: "send_btn",
      component: "Button",
      label: "Send",
      action: { event: { name: "send", context: { note: { "@path": "/draft/note" } } } },
    },
  ];

  const formBatch = (
    surfaceId: string,
    revision: number,
    components: Record<string, unknown>[] = FORM_COMPONENTS,
    turn?: number,
  ): A2uiBatchVm => ({
    surfaceId,
    revision,
    ...(turn === undefined ? {} : { turn }),
    messages: [
      { version: "1.0", createSurface: { surfaceId, catalogId: A2UI_CATALOG_ID } },
      { version: "1.0", updateComponents: { surfaceId, components } },
      { version: "1.0", updateDataModel: { surfaceId, path: "/state", value: {} } },
    ],
  });

  it("debounces a2ui.typed_keep 2s after the last key, sends turn, and clears with {}", async () => {
    vi.useFakeTimers();
    try {
      const fake = createMemoryA2uiTransport();
      const report = vi.fn();
      const mirror = createA2uiMirror(fake.transport, { report, onPaint: vi.fn() });
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      mirror.start();
      await vi.advanceTimersByTimeAsync(0);

      mirror.rememberDraft(ID, { note: "H" });
      await vi.advanceTimersByTimeAsync(1_500);
      mirror.rememberDraft(ID, { note: "Hello" });
      await vi.advanceTimersByTimeAsync(1_999);
      expect(fake.calls.filter((c) => c.operation === "a2ui.typed_keep")).toHaveLength(0);

      await vi.advanceTimersByTimeAsync(1);
      const keeps = fake.calls.filter((c) => c.operation === "a2ui.typed_keep");
      expect(keeps).toEqual([
        {
          operation: "a2ui.typed_keep",
          input: { surface_id: ID, typed: { "/draft/note": "Hello" }, turn: 1 },
        },
      ]);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/note": "Hello" });

      // Clearing all fields sends `{}` so Rust erases the row off disk.
      mirror.rememberDraft(ID, { note: "" });
      await vi.advanceTimersByTimeAsync(A2UI_TYPED_DEBOUNCE_MS);
      const keepsAfterClear = fake.calls.filter((c) => c.operation === "a2ui.typed_keep");
      expect(keepsAfterClear).toHaveLength(2);
      expect(keepsAfterClear[1]?.input).toEqual({
        surface_id: ID,
        typed: {},
        turn: 1,
      });
      expect(fake.peekTyped(ID)).toBeNull();
      mirror.dispose();
    } finally {
      vi.useRealTimers();
    }
  });

  it("hydrates /draft from a2ui.typed_get without overwriting newer in-memory typing", async () => {
    let resolveTypedGet!: (answer: {
      surface_id: string;
      typed: Record<string, unknown>;
      turn: number;
    }) => void;
    const typedCalls: { operation: keyof A2uiCalls; input: unknown }[] = [];
    const custom: A2uiTransport = {
      call(operation, input) {
        typedCalls.push({ operation, input });
        if (operation === "a2ui.typed_get") {
          return new Promise((resolve) => {
            resolveTypedGet = resolve as typeof resolveTypedGet;
          }) as ReturnType<A2uiTransport["call"]>;
        }
        return Promise.resolve({ surface_id: ID, turn: 7 }) as ReturnType<A2uiTransport["call"]>;
      },
      subscribe: () => () => undefined,
    };

    const mirror = createA2uiMirror(custom, { report: vi.fn(), onPaint: vi.fn() });
    const hydrated = vi.fn();
    mirror.onDraftHydrated(ID, hydrated);
    mirror.receive(formBatch(ID, 1, FORM_COMPONENTS, 7));
    expect(typedCalls).toEqual([{ operation: "a2ui.typed_get", input: { surface_id: ID } }]);

    // User types while `typed_get` is still in flight -> must NOT be overwritten!
    mirror.rememberDraft(ID, { note: "Newer local typing" });
    resolveTypedGet({ surface_id: ID, typed: { "/draft/note": "Older disk text" }, turn: 7 });
    await flush();

    expect(mirror.draft(ID)).toEqual({ note: "Newer local typing" });
    expect(hydrated).not.toHaveBeenCalled();

    // Flush uses the `turn: 7` received from `typed_get` with the newer local text.
    await mirror.flushTyped(ID);
    expect(typedCalls[1]).toEqual({
      operation: "a2ui.typed_keep",
      input: { surface_id: ID, typed: { "/draft/note": "Newer local typing" }, turn: 7 },
    });
    mirror.dispose();
  });

  it("preserves in-memory /draft intact and logs zero typed text when locked (UNAVAILABLE locked)", async () => {
    const SENTINEL = "LOCKED-IN-MEMORY-DRAFT-8812";
    const fake = createMemoryA2uiTransport();
    const report = vi.fn();
    const mirror = createA2uiMirror(fake.transport, { report, onPaint: vi.fn() });
    fake.agent.upsert(ID, { components: FORM_COMPONENTS });
    mirror.start();
    await flush();

    fake.setLocked(true);
    mirror.rememberDraft(ID, { note: SENTINEL });
    await mirror.flushTyped(ID);

    // Draft MUST stay in memory, nothing on disk yet, and zero log leakage.
    expect(mirror.draft(ID)).toEqual({ note: SENTINEL });
    expect(fake.peekTyped(ID)).toBeNull();
    expect(report).not.toHaveBeenCalled();

    // Once unlocked, flushing persists the preserved in-memory draft!
    fake.setLocked(false);
    await mirror.flushTyped(ID);
    expect(fake.peekTyped(ID)).toEqual({ "/draft/note": SENTINEL });
    mirror.dispose();
  });

  it("retires stale draft on CONFLICT a2ui_typed_owner_changed, returns false, and supports B's edits (H3)", async () => {
    const fake = createMemoryA2uiTransport();
    const report = vi.fn();
    const mirror = createA2uiMirror(fake.transport, { report, onPaint: vi.fn() });
    fake.agent.upsert(ID, { components: FORM_COMPONENTS });
    mirror.start();
    await flush();

    // Switch authoritative owner on the daemon side before the stale debounce flushes.
    fake.setOwner("account-b");
    mirror.rememberDraft(ID, { note: "Account A stale text" });
    const confirmed = await mirror.flushTyped(ID);

    expect(confirmed).toBe(false);
    expect(mirror.draft(ID)).toBeUndefined();
    expect(fake.peekTyped(ID, "account-b")).toBeNull();
    expect(report).not.toHaveBeenCalled();

    // Account B's subsequent edit saves cleanly after fresh re-hydration.
    mirror.rememberDraft(ID, { note: "Account B fresh edit" });
    expect(await mirror.flushTyped(ID)).toBe(true);
    expect(fake.peekTyped(ID, "account-b")).toEqual({ "/draft/note": "Account B fresh edit" });
    mirror.dispose();
  });

  it("removes sent /draft fields from persisted typing when an action succeeds while keeping unsent fields", async () => {
    const fake = createMemoryA2uiTransport();
    const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
    fake.agent.upsert(ID, { components: FORM_COMPONENTS });
    mirror.start();
    await flush();

    mirror.rememberDraft(ID, { note: "Will be sent", other: "Still unsent" });
    await mirror.flushTyped(ID);
    expect(fake.peekTyped(ID)).toEqual({
      "/draft/note": "Will be sent",
      "/draft/other": "Still unsent",
    });

    // Click send_btn (binds /draft/note only): /draft/note leaves persisted typing, /draft/other stays.
    expect(
      mirror.emitAction(ID, {
        sourceComponentId: "send_btn",
        event: "send",
        context: { note: "Will be sent" },
      }),
    ).toBe(true);
    await flush();
    await mirror.flushTyped(ID);
    expect(fake.peekTyped(ID)).toEqual({ "/draft/other": "Still unsent" });

    // Editing `/draft/note` again marks it unsent and persists the new text.
    mirror.rememberDraft(ID, { note: "Second note", other: "Still unsent" });
    await mirror.flushTyped(ID);
    expect(fake.peekTyped(ID)).toEqual({
      "/draft/note": "Second note",
      "/draft/other": "Still unsent",
    });
    mirror.dispose();
  });

  it("strips secret-marked fields in draftToTyped, typedToDraft, and a2ui.typed_keep, and never logs typed text", async () => {
    const SECRET_VAL = "SUPER-SECRET-TOKEN-NEVER-SENT-7733";
    const components: Record<string, unknown>[] = [
      { id: "root", component: "Column", children: ["pub", "s1", "s2", "s3", "s4"] },
      { id: "pub", component: "TextField", label: "Public", value: { "@path": "/draft/public" } },
      {
        id: "s1",
        component: "TextField",
        label: "API Key",
        secret: true,
        value: { "@path": "/draft/api_key" },
      },
      {
        id: "s2",
        component: "TextField",
        label: "PIN",
        variant: "obscured",
        value: { "@path": "/draft/auth/pin" },
      },
      {
        id: "s3",
        component: "TextField",
        label: "Pass",
        inputType: "password",
        value: { "@path": "/draft/pass" },
      },
      {
        id: "s4",
        component: "PasswordField",
        label: "Secret",
        value: { "@path": "/draft/pw" },
      },
    ];
    expect(isSecretA2uiComponent(components[1] as Record<string, unknown>)).toBe(false);
    expect(isSecretA2uiComponent(components[2] as Record<string, unknown>)).toBe(true);
    expect(isSecretA2uiComponent(components[3] as Record<string, unknown>)).toBe(true);
    expect(isSecretA2uiComponent(components[4] as Record<string, unknown>)).toBe(true);
    expect(isSecretA2uiComponent(components[5] as Record<string, unknown>)).toBe(true);

    const secrets = secretDraftPathsOf(components);
    expect([...secrets].sort()).toEqual([
      "/draft/api_key",
      "/draft/auth/pin",
      "/draft/pass",
      "/draft/pw",
    ]);

    expect(
      draftToTyped(
        {
          public: "ok",
          api_key: SECRET_VAL,
          auth: { pin: SECRET_VAL, user: "user_a" },
          pass: SECRET_VAL,
          pw: SECRET_VAL,
        },
        secrets,
      ),
    ).toEqual({
      "/draft/public": "ok",
      "/draft/auth/user": "user_a",
    });

    expect(
      typedToDraft(
        {
          "/draft/public": "ok",
          "/draft/api_key": SECRET_VAL,
          "/draft/auth": { pin: SECRET_VAL, user: "user_a" },
        },
        secrets,
      ),
    ).toEqual({
      public: "ok",
      auth: { user: "user_a" },
    });

    // End-to-end mirror check: secret fields never reach `a2ui.typed_keep`, and failing transport
    // errors never leak typed text into `report`.
    const report = vi.fn();
    const sent: unknown[] = [];
    const failingTransport: A2uiTransport = {
      call(operation, input) {
        sent.push({ operation, input });
        if (operation === "a2ui.typed_get") {
          return Promise.resolve({ surface_id: ID, typed: {}, turn: 1 }) as ReturnType<
            A2uiTransport["call"]
          >;
        }
        return Promise.reject(new Error(`storage failed near ${SECRET_VAL}`));
      },
      subscribe: () => () => undefined,
    };
    const mirror = createA2uiMirror(failingTransport, { report, onPaint: vi.fn() });
    mirror.receive(formBatch(ID, 1, components));
    await flush();
    mirror.rememberDraft(ID, { public: "hello", api_key: SECRET_VAL });
    await mirror.flushTyped(ID);

    expect(JSON.stringify(sent)).not.toContain(SECRET_VAL);
    expect(report).toHaveBeenCalledTimes(1);
    const loggedError = report.mock.calls[0]?.[1] as Error;
    expect(loggedError.message).not.toContain(SECRET_VAL);
    expect(loggedError.message).not.toContain("hello");
    mirror.dispose();
  });

  it("persists a clear made while the first typed_keep write is still in flight (HIGH 3)", async () => {
    vi.useFakeTimers();
    try {
      const fake = createMemoryA2uiTransport();
      let releaseGate!: () => void;
      const gate = new Promise<void>((resolve) => {
        releaseGate = resolve;
      });
      let firstWriteGated = false;
      const mirror = createA2uiMirror({
        subscribe: fake.transport.subscribe,
        call: async (op, input) => {
          if (op === "a2ui.typed_keep" && !firstWriteGated) {
            firstWriteGated = true;
            await gate;
          }
          return fake.transport.call(op, input);
        },
      });
      mirror.start();
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      await vi.advanceTimersByTimeAsync(0);

      mirror.rememberDraft(ID, { note: "first" });
      await vi.advanceTimersByTimeAsync(A2UI_TYPED_DEBOUNCE_MS);
      // First write is now in flight; clear the field before it resolves.
      mirror.rememberDraft(ID, { note: "" });
      releaseGate();
      await vi.advanceTimersByTimeAsync(0);

      // Follow-up typed_keep with {} must have been dispatched and persisted.
      const keeps = fake.calls.filter((c) => c.operation === "a2ui.typed_keep");
      expect(keeps).toHaveLength(2);
      expect(keeps[1]?.input).toEqual({ surface_id: ID, typed: {}, turn: 1 });
      expect(fake.peekTyped(ID)).toBeNull();
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toBeNull();
      mirror.dispose();
    } finally {
      vi.useRealTimers();
    }
  });

  it("preserves untouched sibling fields when local edits or clears occur before typed_get resolves (HIGH 4)", async () => {
    // Case A: local edit on `note` before hydration preserves untouched sibling `other`.
    {
      const fake = createMemoryA2uiTransport();
      let releaseGate!: () => void;
      const gate = new Promise<void>((resolve) => {
        releaseGate = resolve;
      });
      const mirror = createA2uiMirror({
        subscribe: fake.transport.subscribe,
        call: async (op, input) => {
          if (op === "a2ui.typed_get") {
            await gate;
          }
          return fake.transport.call(op, input);
        },
      });
      const hydrated = vi.fn();
      mirror.onDraftHydrated(ID, hydrated);
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/note": "old", "/draft/other": "unchanged" });
      mirror.start();

      mirror.rememberDraft(ID, { note: "new" });
      releaseGate();
      await flush();

      expect(mirror.draft(ID)).toEqual({ note: "new", other: "unchanged" });
      expect(hydrated).toHaveBeenCalledWith({ note: "new", other: "unchanged" });
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toEqual({
        "/draft/note": "new",
        "/draft/other": "unchanged",
      });
      mirror.dispose();
    }

    // Case B: explicit local clear on `note` before hydration keeps `note` cleared while preserving `other`.
    {
      const fake = createMemoryA2uiTransport();
      let releaseGate!: () => void;
      const gate = new Promise<void>((resolve) => {
        releaseGate = resolve;
      });
      const mirror = createA2uiMirror({
        subscribe: fake.transport.subscribe,
        call: async (op, input) => {
          if (op === "a2ui.typed_get") {
            await gate;
          }
          return fake.transport.call(op, input);
        },
      });
      const hydrated = vi.fn();
      mirror.onDraftHydrated(ID, hydrated);
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/note": "old", "/draft/other": "unchanged" });
      mirror.start();

      mirror.rememberDraft(ID, { note: "" });
      releaseGate();
      await flush();

      expect(mirror.draft(ID)).toEqual({ note: "", other: "unchanged" });
      expect(hydrated).toHaveBeenCalledWith({ note: "", other: "unchanged" });
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/other": "unchanged" });
      mirror.dispose();
    }
  });

  it("ignores stale out-of-order typed_get responses and re-hydrates after revision-gap resync (HIGH 5)", async () => {
    // 1. Overlapping typed_get #1 and #2 resolving in reverse order -> #2 wins.
    {
      let resolveFirst!: (value: unknown) => void;
      const firstPromise = new Promise<unknown>((resolve) => {
        resolveFirst = resolve;
      });
      let resolveSecond!: (value: unknown) => void;
      const secondPromise = new Promise<unknown>((resolve) => {
        resolveSecond = resolve;
      });
      let gets = 0;
      const mirror = createA2uiMirror({
        subscribe: () => () => undefined,
        call: () =>
          (++gets === 1 ? firstPromise : secondPromise) as ReturnType<A2uiTransport["call"]>,
      });
      mirror.receive(formBatch(ID, 1, FORM_COMPONENTS, 7));
      mirror.receive(formBatch(ID, 2));
      expect(gets).toBe(2);

      resolveSecond({ surface_id: ID, typed: { "/draft/note": "restored" }, turn: 1 });
      await flush();
      expect(mirror.draft(ID)).toEqual({ note: "restored" });

      resolveFirst({ surface_id: ID, typed: { "/draft/note": "old" }, turn: 1 });
      await flush();
      expect(mirror.draft(ID)).toEqual({ note: "restored" });
      mirror.dispose();
    }

    // 2. Revision-gap resync covering a definition triggers fresh typed_get and hydrates restored text.
    {
      let gets = 0;
      const mirror = createA2uiMirror({
        subscribe: () => () => undefined,
        call: (async (op: keyof A2uiCalls) => {
          if (op === "a2ui.state_get") {
            return { surface_id: ID, revision: 3, value: {} };
          }
          if (op === "a2ui.typed_get") {
            return {
              surface_id: ID,
              typed: { "/draft/note": ++gets === 1 ? "old" : "restored" },
              turn: 1,
            };
          }
          throw new Error(`unexpected ${op}`);
        }) as A2uiTransport["call"],
      });
      mirror.receive(formBatch(ID, 1, FORM_COMPONENTS, 7));
      await flush();
      expect(mirror.draft(ID)).toEqual({ note: "old" });

      mirror.receive(formBatch(ID, 3));
      await flush();
      expect(mirror.store.getState().surfaces[ID]?.revision).toBe(3);
      expect(gets).toBe(2);
      expect(mirror.draft(ID)).toEqual({ note: "restored" });
      mirror.dispose();
    }
  });

  it("retires only acknowledged /draft paths bound in action.event.context, including parent bindings and RFC 6901 escapes (HIGH 6)", async () => {
    // 1. Parent binding `/draft/form` retires `/draft/form/a` and `/draft/form/b`, leaving `/draft/other` intact.
    {
      const fake = createMemoryA2uiTransport();
      const mirror = createA2uiMirror(fake.transport);
      const components: Record<string, unknown>[] = [
        { id: "root", component: "Column", children: ["a_in", "b_in", "other_in", "send"] },
        { id: "a_in", component: "TextField", label: "A", value: { "@path": "/draft/form/a" } },
        { id: "b_in", component: "TextField", label: "B", value: { "@path": "/draft/form/b" } },
        {
          id: "other_in",
          component: "TextField",
          label: "Other",
          value: { "@path": "/draft/other" },
        },
        {
          id: "send",
          component: "Button",
          label: "Send",
          action: { event: { name: "send", context: { form: { "@path": "/draft/form" } } } },
        },
      ];
      fake.agent.upsert(ID, { components });
      mirror.start();
      await flush();

      mirror.rememberDraft(ID, { form: { a: "one", b: "two" }, other: "unsent" });
      await mirror.flushTyped(ID);
      expect(
        mirror.emitAction(ID, {
          sourceComponentId: "send",
          event: "send",
          context: { form: { a: "one", b: "two" } },
        }),
      ).toBe(true);
      await flush();
      await mirror.flushTyped(ID);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/other": "unsent" });
      mirror.dispose();
    }

    // 2. Action binding only `userMessage` or `/state/...` retires ZERO unrelated `/draft` fields.
    {
      const fake = createMemoryA2uiTransport();
      const mirror = createA2uiMirror(fake.transport);
      const components: Record<string, unknown>[] = [
        {
          id: "root",
          component: "Column",
          children: ["note_in", "other_in", "send", "state_only"],
        },
        { id: "note_in", component: "TextField", label: "Note", value: { "@path": "/draft/note" } },
        {
          id: "other_in",
          component: "TextField",
          label: "Other",
          value: { "@path": "/draft/other" },
        },
        {
          id: "send",
          component: "Button",
          label: "Send",
          action: {
            event: {
              name: "send",
              context: { note: { "@path": "/draft/note" } },
              userMessage: { "@path": "/draft/other" },
            },
          },
        },
        {
          id: "state_only",
          component: "Button",
          label: "Defer",
          action: {
            event: {
              name: "defer",
              context: { item: { "@path": "/state/item" } },
              userMessage: { "@path": "/draft/other" },
            },
          },
        },
      ];
      fake.agent.upsert(ID, { components, state: { item: "x" } });
      mirror.start();
      await flush();

      mirror.rememberDraft(ID, { note: "hello", other: "unsent" });
      await mirror.flushTyped(ID);

      // State-only + userMessage action clears ZERO fields.
      expect(
        mirror.emitAction(ID, {
          sourceComponentId: "state_only",
          event: "defer",
          context: { item: "x" },
        }),
      ).toBe(true);
      await flush();
      await mirror.flushTyped(ID);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/note": "hello", "/draft/other": "unsent" });

      // Action with note in context and other only in userMessage clears ONLY note.
      expect(
        mirror.emitAction(ID, {
          sourceComponentId: "send",
          event: "send",
          context: { note: "hello" },
        }),
      ).toBe(true);
      await flush();
      await mirror.flushTyped(ID);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/other": "unsent" });
      mirror.dispose();
    }

    // 3. RFC 6901 escaped pointer `/draft/a~1b` does not collide with `/draft/a/b`, and failed action or concurrent edit clears nothing.
    {
      const fake = createMemoryA2uiTransport({ holdActions: true });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn() });
      const components: Record<string, unknown>[] = [
        { id: "root", component: "Column", children: ["f1", "f2", "send"] },
        { id: "f1", component: "TextField", label: "Escaped", value: { "@path": "/draft/a~1b/c" } },
        { id: "f2", component: "TextField", label: "Nested", value: { "@path": "/draft/a/b" } },
        {
          id: "send",
          component: "Button",
          label: "Send",
          action: { event: { name: "send", context: { x: { "@path": "/draft/a~1b" } } } },
        },
      ];
      fake.agent.upsert(ID, { components });
      mirror.start();
      await flush();

      mirror.rememberDraft(ID, { "a/b": { c: "escaped-val" }, a: { b: "nested-val" } });
      await mirror.flushTyped(ID);

      // Failed action clears nothing.
      expect(
        mirror.emitAction(ID, {
          sourceComponentId: "send",
          event: "send",
          context: { x: { c: "escaped-val" } },
        }),
      ).toBe(true);
      await flush();
      fake.failActions("unavailable");
      await flush();
      await mirror.flushTyped(ID);
      expect(fake.peekTyped(ID)).toEqual({
        "/draft/a~1b/c": "escaped-val",
        "/draft/a/b": "nested-val",
      });

      // Succeeding action retires `/draft/a~1b/c` and keeps `/draft/a/b`.
      expect(
        mirror.emitAction(ID, {
          sourceComponentId: "send",
          event: "send",
          context: { x: { c: "escaped-val" } },
        }),
      ).toBe(true);
      await flush();
      fake.releaseActions();
      await flush();
      await mirror.flushTyped(ID);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/a/b": "nested-val" });
      mirror.dispose();
    }
  });

  it("refuses blind turnless writes after failed locked initial hydration so Account B is untouched (C2)", async () => {
    const fake = createMemoryA2uiTransport();
    fake.agent.upsert(ID, { components: FORM_COMPONENTS });
    fake.seedTyped(ID, { "/draft/other": "B untouched" }, "account-b");
    fake.setLocked(true);

    const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
    mirror.start();
    await flush();

    mirror.rememberDraft(ID, { note: "A pending while locked" });
    fake.setOwner("account-b");
    fake.setLocked(false);

    const confirmed = await mirror.flushTyped(ID);
    expect(confirmed).toBe(false);
    expect(fake.peekTyped(ID, "account-b")).toEqual({ "/draft/other": "B untouched" });
    expect(fake.calls.some((c) => c.operation === "a2ui.typed_keep")).toBe(false);
    mirror.dispose();
  });

  it("sends follow-up {} clear even when the first typed_keep reply is lost after committing (H4)", async () => {
    const fake = createMemoryA2uiTransport();
    fake.agent.upsert(ID, { components: FORM_COMPONENTS });
    let rejectFirst!: () => void;
    const gate = new Promise<void>((_, reject) => {
      rejectFirst = () => reject(new Error("reply lost"));
    });
    let lostOnce = false;
    const mirror = createA2uiMirror(
      {
        subscribe: fake.transport.subscribe,
        call: async (op, input) => {
          const answer = await fake.transport.call(op, input);
          if (op === "a2ui.typed_keep" && !lostOnce) {
            lostOnce = true;
            await gate;
          }
          return answer;
        },
      },
      { report: vi.fn(), onPaint: vi.fn() },
    );
    mirror.start();
    await flush();

    mirror.rememberDraft(ID, { note: "first" });
    const writing = mirror.flushTyped(ID);
    await flush();
    expect(fake.peekTyped(ID)).toEqual({ "/draft/note": "first" });

    // User clears while the first reply is in flight, and the first reply fails.
    mirror.rememberDraft(ID, { note: "" });
    rejectFirst();
    expect(await writing).toBe(false);

    // Next flush MUST still send `{}` and clear persisted data.
    expect(await mirror.flushTyped(ID)).toBe(true);
    expect(fake.peekTyped(ID)).toBeNull();
    mirror.dispose();
  });

  it("preserves pending edits on ordinary full redraw and invalidates old hydration on draftless replacement (H6)", async () => {
    // 1. Ordinary full redraw of the same form keeps pending local edits.
    {
      const fake = createMemoryA2uiTransport();
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/other": "disk" });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
      mirror.start();
      await flush();

      mirror.rememberDraft(ID, { note: "fresh", other: "disk" });
      fake.deliver(formBatch(ID, 2, FORM_COMPONENTS));
      await flush();

      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/note": "fresh", "/draft/other": "disk" });
      mirror.dispose();
    }

    // 2. Replacement surface without draft bindings invalidates old pending hydration.
    {
      const fake = createMemoryA2uiTransport();
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/note": "old" });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
      mirror.start();

      fake.deliver(formBatch(ID, 2, [{ id: "root", component: "Text", text: "Other" }]));
      await flush();
      expect(mirror.draft(ID)).toBeUndefined();
      mirror.dispose();
    }
  });

  it("ignores delayed action ack after a surface is deleted and recreated with matching text (H7)", async () => {
    const fake = createMemoryA2uiTransport({ holdActions: true });
    fake.agent.upsert(ID, { components: FORM_COMPONENTS });
    const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
    mirror.start();
    await flush();

    mirror.rememberDraft(ID, { note: "same" });
    await mirror.flushTyped(ID);
    expect(
      mirror.emitAction(ID, {
        sourceComponentId: "send_btn",
        event: "send",
        context: { note: "same" },
      }),
    ).toBe(true);
    await flush();

    fake.agent.remove(ID);
    fake.agent.upsert(ID, { components: FORM_COMPONENTS });
    await flush();
    mirror.rememberDraft(ID, { note: "same" });
    await mirror.flushTyped(ID);

    fake.releaseActions();
    await flush();
    await mirror.flushTyped(ID);
    expect(fake.peekTyped(ID)).toEqual({ "/draft/note": "same" });
    mirror.dispose();
  });

  it("filters secret array descendants, root /draft secrets, and definition reclassifications (H8)", async () => {
    // 1. Secret descendant inside an array with RFC 6901 escapes never reaches IPC.
    const arrSecrets = secretDraftPathsOf([
      { secret: true, value: { "@path": "/draft/a~1b/0/p~0in" } },
    ]);
    expect(
      JSON.stringify(draftToTyped({ "a/b": [{ "p~in": "private", ok: "public" }] }, arrSecrets)),
    ).not.toContain("private");
    expect(draftToTyped({ "a/b": [{ "p~in": "private", ok: "public" }] }, arrSecrets)).toEqual({
      "/draft/a~1b/0/ok": "public",
    });

    // 2. Root `/draft` secret strips all fields in both draftToTyped and typedToDraft.
    const rootSecrets = secretDraftPathsOf([{ secret: true, value: { "@path": "/draft" } }]);
    expect(draftToTyped({ note: "private" }, rootSecrets)).toEqual({});
    expect(typedToDraft({ "/draft/note": "private" }, rootSecrets)).toBeUndefined();

    // 3. Secret -> public definition replacement cannot exfiltrate previously secret text.
    {
      const fake = createMemoryA2uiTransport();
      const withSecret = FORM_COMPONENTS.map((c) =>
        c.id === "note_in" ? { ...c, secret: true } : c,
      );
      fake.agent.upsert(ID, { components: withSecret });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
      mirror.start();
      await flush();

      mirror.rememberDraft(ID, { note: "private" });
      expect(fake.peekTyped(ID)).toBeNull();

      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      mirror.rememberDraft(ID, { note: "private", other: "new" });
      await mirror.flushTyped(ID);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/other": "new" });
      mirror.dispose();
    }

    // 4. Public -> secret definition reclassification strips in-memory draft before replay.
    {
      const fake = createMemoryA2uiTransport();
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
      let draftSeenAtReplay: unknown;
      mirror.listen(ID, () => {
        draftSeenAtReplay = mirror.draft(ID);
      });
      mirror.start();
      await flush();

      mirror.rememberDraft(ID, { note: "now-secret", other: "stays-public" });
      const withSecret = FORM_COMPONENTS.map((c) =>
        c.id === "note_in" ? { ...c, secret: true } : c,
      );
      fake.agent.upsert(ID, { components: withSecret });
      expect(draftSeenAtReplay).toEqual({ other: "stays-public" });
      expect(mirror.draft(ID)).toEqual({ other: "stays-public" });
      mirror.dispose();
    }
  });

  it("never forwards draft content from a throwing hydration listener into error reports (M3)", async () => {
    const MARKER = "SYNTHETIC-DRAFT-LISTENER-MARKER-20559";
    const fake = createMemoryA2uiTransport();
    fake.agent.upsert(ID, { components: FORM_COMPONENTS });
    fake.seedTyped(ID, { "/draft/note": MARKER });
    const report = vi.fn();
    const mirror = createA2uiMirror(fake.transport, { report, onPaint: vi.fn() });
    mirror.onDraftHydrated(ID, (draft) => {
      throw new Error(`Invalid field value ${JSON.stringify(draft)}`);
    });
    mirror.start();
    await flush();
    mirror.dispose();

    expect(report).toHaveBeenCalledTimes(1);
    expect(report.mock.calls[0]?.[0]).toBe("a2ui.listener_failed");
    const err = report.mock.calls[0]?.[1] as Error;
    expect(err.message).not.toContain(MARKER);
    expect(err.stack ?? "").not.toContain(MARKER);
  });

  it("never carries unscoped edits after a locked initial read onto another account's turn on redraw or update (C1)", async () => {
    // 1. Full redraw (`createSurface`) after locked first read adopts B's saved text and drops A's unscoped edit.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.setLocked(true);
      fake.seedTyped(ID, { "/draft/note": "B saved", "/draft/other": "untouched" }, "beta");

      const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
      mirror.start();
      await flush();

      mirror.rememberDraft(ID, { note: "A unscoped" });
      expect(await mirror.flushTyped(ID)).toBe(false);

      fake.setOwner("beta");
      fake.setLocked(false);
      fake.deliver(formBatch(ID, 2, FORM_COMPONENTS));
      await flush();

      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(mirror.draft(ID)).toEqual({ note: "B saved", other: "untouched" });
      expect(fake.peekTyped(ID, "beta")).toEqual({
        "/draft/note": "B saved",
        "/draft/other": "untouched",
      });
      mirror.dispose();
    }

    // 2. Incremental `updateComponents` after locked first read also discards A's unscoped edit.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.setLocked(true);
      fake.seedTyped(ID, { "/draft/note": "B saved", "/draft/other": "untouched" }, "beta");

      const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
      mirror.start();
      await flush();

      mirror.rememberDraft(ID, { note: "A unscoped" });
      expect(await mirror.flushTyped(ID)).toBe(false);

      fake.setOwner("beta");
      fake.setLocked(false);
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      await flush();

      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(mirror.draft(ID)).toEqual({ note: "B saved", other: "untouched" });
      expect(fake.peekTyped(ID, "beta")).toEqual({
        "/draft/note": "B saved",
        "/draft/other": "untouched",
      });
      mirror.dispose();
    }
  });

  it("does not let a queued follow-up retirement mask an owner conflict in flushTyped (H3)", async () => {
    const fake = createMemoryA2uiTransport();
    fake.setOwner("alpha");
    fake.agent.upsert(ID, { components: FORM_COMPONENTS });
    let releaseKeep!: () => void;
    const keepGate = new Promise<void>((resolve) => {
      releaseKeep = resolve;
    });
    let gateKeep = true;
    const mirror = createA2uiMirror(
      {
        subscribe: fake.transport.subscribe,
        call: async (op, input) => {
          if (op === "a2ui.typed_keep" && gateKeep) {
            gateKeep = false;
            await keepGate;
          }
          return fake.transport.call(op, input);
        },
      },
      { report: vi.fn(), onPaint: vi.fn() },
    );
    mirror.start();
    await flush();

    // Start a debounced typed_keep for alpha and hold it at keepGate.
    vi.useFakeTimers();
    mirror.rememberDraft(ID, { note: "sent", other: "must save" });
    await vi.advanceTimersByTimeAsync(A2UI_TYPED_DEBOUNCE_MS + 100);
    vi.useRealTimers();

    // Queue a follow-up retirement behind the in-flight write while still alpha, then switch to beta.
    expect(
      mirror.emitAction(ID, {
        sourceComponentId: "send_btn",
        event: "send",
        context: { note: "sent" },
      }),
    ).toBe(true);
    await flush();
    fake.setOwner("beta");

    const writing = mirror.flushTyped(ID);
    releaseKeep();
    expect(await writing).toBe(false);
    await flush();

    // Beta's subsequent fresh edit starts a clean write chain and confirms true.
    mirror.rememberDraft(ID, { note: "beta fresh" });
    expect(await mirror.flushTyped(ID)).toBe(true);
    expect(fake.peekTyped(ID, "beta")).toEqual({ "/draft/note": "beta fresh" });
    mirror.dispose();
  });

  it("preserves a clear across a full redraw when the first write committed before its reply was lost (H4)", async () => {
    const fake = createMemoryA2uiTransport();
    fake.setOwner("alpha");
    fake.agent.upsert(ID, { components: FORM_COMPONENTS });
    let loseOnce = true;
    const mirror = createA2uiMirror(
      {
        subscribe: fake.transport.subscribe,
        call: async (op, input) => {
          const answer = await fake.transport.call(op, input);
          if (loseOnce && op === "a2ui.typed_keep") {
            loseOnce = false;
            throw new Error("ack lost");
          }
          return answer;
        },
      },
      { report: vi.fn(), onPaint: vi.fn() },
    );
    mirror.start();
    await flush();

    mirror.rememberDraft(ID, { note: "must go" });
    expect(await mirror.flushTyped(ID)).toBe(false);
    expect(fake.peekTyped(ID)).toEqual({ "/draft/note": "must go" });

    mirror.rememberDraft(ID, { note: "" });
    fake.deliver(formBatch(ID, 2, FORM_COMPONENTS));
    await flush();

    expect(await mirror.flushTyped(ID)).toBe(true);
    expect(fake.peekTyped(ID)).toBeNull();
    mirror.dispose();
  });

  it("ignores delayed typed_keep acknowledgements and initial hydrations superseded by owner switch or new document (H6)", async () => {
    // 1. Delayed typed_keep success after owner switch cannot roll the new turn back.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      let releaseKeep!: () => void;
      const keepGate = new Promise<void>((resolve) => {
        releaseKeep = resolve;
      });
      let delayOnce = true;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const answer = await fake.transport.call(op, input);
            if (delayOnce && op === "a2ui.typed_keep") {
              delayOnce = false;
              await keepGate;
            }
            return answer;
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();

      mirror.rememberDraft(ID, { note: "before" });
      const writing = mirror.flushTyped(ID);
      await flush();

      fake.setOwner("beta");
      fake.seedTyped(ID, { "/draft/note": "restored" });
      fake.deliver(formBatch(ID, 2, FORM_COMPONENTS));
      await flush();
      expect(mirror.draft(ID)).toEqual({ note: "restored" });

      releaseKeep();
      await writing;
      mirror.rememberDraft(ID, { note: "restored and edited" });
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID, "beta")).toEqual({ "/draft/note": "restored and edited" });
      mirror.dispose();
    }

    // 2. Delayed typed_keep success after same-owner document replacement cannot roll the new turn back.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      let releaseKeep!: () => void;
      const keepGate = new Promise<void>((resolve) => {
        releaseKeep = resolve;
      });
      let delayOnce = true;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const answer = await fake.transport.call(op, input);
            if (delayOnce && op === "a2ui.typed_keep") {
              delayOnce = false;
              await keepGate;
            }
            return answer;
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();

      mirror.rememberDraft(ID, { note: "before" });
      const writing = mirror.flushTyped(ID);
      await flush();

      fake.dropNextBatch();
      fake.agent.remove(ID);
      fake.dropNextBatch();
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/note": "restored" });
      fake.deliver(formBatch(ID, 2, FORM_COMPONENTS));
      await flush();
      expect(mirror.draft(ID)).toEqual({ note: "restored" });

      releaseKeep();
      await writing;
      mirror.rememberDraft(ID, { note: "restored and edited" });
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/note": "restored and edited" });
      mirror.dispose();
    }

    // 3. Full redraw before initial hydration completes cannot apply old pending edits over restored text.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      let releaseGet!: () => void;
      const getGate = new Promise<void>((resolve) => {
        releaseGet = resolve;
      });
      let delayOnce = true;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const answer = await fake.transport.call(op, input);
            if (delayOnce && op === "a2ui.typed_get") {
              delayOnce = false;
              await getGate;
            }
            return answer;
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();

      mirror.rememberDraft(ID, { note: "old pending" });
      fake.dropNextBatch();
      fake.agent.remove(ID);
      fake.dropNextBatch();
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/note": "restored" });
      fake.deliver(formBatch(ID, 2, FORM_COMPONENTS));
      await flush();

      releaseGet();
      await flush();
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/note": "restored" });
      mirror.dispose();
    }
  });

  it("prevents a delayed ordinary hydration from reintroducing a subsequently reclassified secret (H7)", async () => {
    const fake = createMemoryA2uiTransport();
    fake.setOwner("alpha");
    fake.agent.upsert(ID, { components: FORM_COMPONENTS });
    let releaseGet!: () => void;
    const getGate = new Promise<void>((resolve) => {
      releaseGet = resolve;
    });
    let count = 0;
    const mirror = createA2uiMirror(
      {
        subscribe: fake.transport.subscribe,
        call: async (op, input) => {
          const answer = await fake.transport.call(op, input);
          if (op === "a2ui.typed_get" && ++count === 2) {
            await getGate;
          }
          return answer;
        },
      },
      { report: vi.fn(), onPaint: vi.fn() },
    );
    mirror.start();
    await flush();

    mirror.rememberDraft(ID, { note: "private", other: "public" });
    fake.deliver(formBatch(ID, 2, FORM_COMPONENTS));
    await flush();

    const reclassified = FORM_COMPONENTS.map((c) =>
      c.id === "note_in" ? { ...c, secret: true } : c,
    );
    fake.deliver({
      surfaceId: ID,
      revision: 3,
      messages: [{ version: "1.0", updateComponents: { surfaceId: ID, components: reclassified } }],
    });
    expect(mirror.draft(ID)).toEqual({ other: "public" });

    releaseGet();
    await flush();
    expect(mirror.draft(ID)).toEqual({ other: "public" });
    mirror.dispose();
  });

  it("re-hydrates and saves cleanly when draft bindings are temporarily removed during initial hydration and return (M8)", async () => {
    const fake = createMemoryA2uiTransport();
    fake.setOwner("alpha");
    fake.agent.upsert(ID, { components: FORM_COMPONENTS });
    let releaseGet!: () => void;
    const getGate = new Promise<void>((resolve) => {
      releaseGet = resolve;
    });
    let delayOnce = true;
    const mirror = createA2uiMirror(
      {
        subscribe: fake.transport.subscribe,
        call: async (op, input) => {
          const answer = await fake.transport.call(op, input);
          if (delayOnce && op === "a2ui.typed_get") {
            delayOnce = false;
            await getGate;
          }
          return answer;
        },
      },
      { report: vi.fn(), onPaint: vi.fn() },
    );
    mirror.start();
    await flush();

    fake.agent.upsert(ID, { components: [{ id: "root", component: "Text", text: "temporary" }] });
    fake.agent.upsert(ID, { components: FORM_COMPONENTS });
    releaseGet();
    await flush();

    mirror.rememberDraft(ID, { note: "new" });
    expect(await mirror.flushTyped(ID)).toBe(true);
    expect(fake.peekTyped(ID)).toEqual({ "/draft/note": "new" });
    mirror.dispose();
  });

  it("drops overlapping and delayed initial-read edits when the authoritative owner changes", async () => {
    const deferred = () => {
      let release!: () => void;
      const gate = new Promise<void>((resolve) => {
        release = resolve;
      });
      return { release, gate };
    };
    const delayedGet = (
      fake: ReturnType<typeof createMemoryA2uiTransport>,
      targetCall: number,
      before = false,
    ) => {
      const gate = deferred();
      let count = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const stall = op === "a2ui.typed_get" && ++count === targetCall;
            if (stall && before) {
              await gate.gate;
            }
            const answer = await fake.transport.call(op, input);
            if (stall && !before) {
              await gate.gate;
            }
            return answer;
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      return { mirror, gate };
    };

    // 1. Superseding initial read via incremental definition does not copy A's typing to empty B.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      const { mirror, gate } = delayedGet(fake, 1);
      await flush();

      mirror.rememberDraft(ID, { note: "alpha only" });
      fake.setOwner("beta");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      await flush();
      gate.release();
      await flush();
      await mirror.flushTyped(ID);
      expect(fake.peekTyped(ID)).toBeNull();
      mirror.dispose();
    }

    // 2. Initial typing before a delayed authoritative read does not overwrite B's saved field.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/note": "beta saved" }, "beta");
      const { mirror, gate } = delayedGet(fake, 1, true);
      await flush();

      mirror.rememberDraft(ID, { note: "alpha only" });
      fake.setOwner("beta");
      gate.release();
      await flush();
      await mirror.flushTyped(ID);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/note": "beta saved" });
      mirror.dispose();
    }

    // 3. Two overlapping incremental updates after a locked initial read do not copy A's unscoped field onto B.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.setLocked(true);
      fake.seedTyped(ID, { "/draft/other": "beta saved" }, "beta");
      const { mirror, gate } = delayedGet(fake, 2);
      await flush();

      mirror.rememberDraft(ID, { note: "alpha only" });
      expect(await mirror.flushTyped(ID)).toBe(false);

      fake.setOwner("beta");
      fake.setLocked(false);
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      await flush();
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      mirror.rememberDraft(ID, { note: "alpha only", other: "beta fresh" });
      await flush();
      gate.release();
      await flush();
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/other": "beta fresh" });
      mirror.dispose();
    }
  });

  it("blocks draft actions before first confirmed turn, on owner mismatch, and on definition reclassification during preflight", async () => {
    const request = {
      sourceComponentId: "send_btn",
      event: "send",
      context: { note: "alpha only" },
    };

    // 1. Action preflight refuses synchronously before the first confirmed turn.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      let release!: () => void;
      const gate = new Promise<void>((resolve) => {
        release = resolve;
      });
      let first = true;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const answer = await fake.transport.call(op, input);
            if (op === "a2ui.typed_get" && first) {
              first = false;
              await gate;
            }
            return answer;
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { note: "alpha only" });
      expect(mirror.emitAction(ID, request)).toBe(false);
      release();
      await flush();
      expect(fake.actions).toHaveLength(0);
      mirror.dispose();
    }

    // 2. Normal mismatch at click without any definition update refuses and refreshes to B.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/note": "alpha only" }, "alpha");
      fake.seedTyped(ID, { "/draft/note": "beta saved" }, "beta");
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
      mirror.start();
      await flush();
      fake.setOwner("beta");
      mirror.emitAction(ID, request);
      await flush();
      expect(fake.actions).toHaveLength(0);
      expect(mirror.draft(ID)).toEqual({ note: "beta saved" });
      mirror.dispose();
    }

    // 3. Definition reclassification while action preflight is pending cancels the obsolete context.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/note": "alpha only" }, "alpha");
      let release!: () => void;
      const gate = new Promise<void>((resolve) => {
        release = resolve;
      });
      let count = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const answer = await fake.transport.call(op, input);
            if (op === "a2ui.typed_get" && ++count === 2) {
              await gate;
            }
            return answer;
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      expect(mirror.emitAction(ID, request)).toBe(true);
      await flush();
      const reclassified = FORM_COMPONENTS.map((c) =>
        c.id === "note_in"
          ? { ...c, secret: true }
          : c.id === "send_btn"
            ? {
                ...c,
                action: {
                  event: { name: "send", context: { other: { "@path": "/draft/other" } } },
                },
              }
            : c,
      );
      fake.agent.upsert(ID, { components: reclassified });
      await flush();
      release();
      await flush();
      expect(fake.actions).toHaveLength(0);
      mirror.dispose();
    }
  });

  it("reports false when a pending flush is discarded by an owner-switch hydration", async () => {
    const fake = createMemoryA2uiTransport();
    fake.setOwner("alpha");
    fake.agent.upsert(ID, { components: FORM_COMPONENTS });
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    let count = 0;
    const mirror = createA2uiMirror(
      {
        subscribe: fake.transport.subscribe,
        call: async (op, input) => {
          const answer = await fake.transport.call(op, input);
          if (op === "a2ui.typed_get" && ++count === 2) {
            await gate;
          }
          return answer;
        },
      },
      { report: vi.fn(), onPaint: vi.fn() },
    );
    mirror.start();
    await flush();
    mirror.rememberDraft(ID, { note: "alpha unsaved" });
    fake.setOwner("beta");
    fake.agent.upsert(ID, { components: FORM_COMPONENTS });
    await flush();
    const pending = mirror.flushTyped();
    await flush();
    release();
    expect(await pending).toBe(false);
    expect(fake.peekTyped(ID, "alpha")).toBeNull();
    expect(fake.peekTyped(ID, "beta")).toBeNull();
    mirror.dispose();
  });

  it("keeps scoped pending edits flushable and intact across temporary draft unbinding", async () => {
    const noBindings = [{ id: "root", component: "Text", text: "no form" }];

    // 1. Same-owner edit before temporary unbinding survives when bindings return.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/note": "old" });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { note: "fresh" });
      fake.agent.upsert(ID, { components: noBindings });
      await flush();
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      await flush();
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/note": "fresh" });
      mirror.dispose();
    }

    // 2. Flushing while draft bindings are temporarily absent still persists the scoped edit.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { note: "fresh" });
      fake.agent.upsert(ID, { components: noBindings });
      await flush();
      const ok = await mirror.flushTyped(ID);
      expect({ ok, stored: fake.peekTyped(ID) }).toEqual({
        ok: true,
        stored: { "/draft/note": "fresh" },
      });
      mirror.dispose();
    }
  });

  it("preserves revert to baseline after lost reply, in-flight clears, failed retirements, and same-owner edits across redraws", async () => {
    const request = {
      sourceComponentId: "send_btn",
      event: "send",
      context: { note: "alpha only" },
    };

    // 1. Revert to baseline after lost write acknowledgement survives full redraw.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/note": "original" });
      let loseOnce = true;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const answer = await fake.transport.call(op, input);
            if (loseOnce && op === "a2ui.typed_keep") {
              loseOnce = false;
              throw new Error("reply lost");
            }
            return answer;
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { note: "intermediate" });
      expect(await mirror.flushTyped(ID)).toBe(false);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/note": "intermediate" });

      mirror.rememberDraft(ID, { note: "original" });
      fake.deliver(formBatch(ID, 2, FORM_COMPONENTS));
      await flush();
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/note": "original" });
      mirror.dispose();
    }

    // 2. Accepted action plus failed retirement write and same-turn redraw does not resurrect sent text.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/note": "alpha only", "/draft/other": "keep" });
      let failOnce = true;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            if (failOnce && op === "a2ui.typed_keep") {
              failOnce = false;
              throw new Error("temporarily unavailable");
            }
            return fake.transport.call(op, input);
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      mirror.emitAction(ID, request);
      await flush();
      expect(fake.actions).toHaveLength(1);
      fake.deliver(formBatch(ID, 2, FORM_COMPONENTS));
      await flush();
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/other": "keep" });
      mirror.dispose();
    }

    // 3. Same-turn clear while a write is in flight survives a full redraw.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      let release!: () => void;
      const gate = new Promise<void>((resolve) => {
        release = resolve;
      });
      let once = true;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            if (once && op === "a2ui.typed_keep") {
              once = false;
              await gate;
            }
            return fake.transport.call(op, input);
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { note: "intermediate" });
      const pending = mirror.flushTyped(ID);
      await flush();
      mirror.rememberDraft(ID, { note: "" });
      fake.deliver(formBatch(ID, 2, FORM_COMPONENTS));
      await flush();
      release();
      await pending;
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toBeNull();
      mirror.dispose();
    }

    // 4. Editing a second field after committed retirement does not re-persist the sent field after redraw.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/note": "alpha only", "/draft/other": "keep" });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
      mirror.start();
      await flush();
      mirror.emitAction(ID, request);
      await flush();
      expect(fake.actions).toHaveLength(1);
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/other": "keep" });

      mirror.rememberDraft(ID, { note: "alpha only", other: "changed" });
      fake.deliver(formBatch(ID, 2, FORM_COMPONENTS));
      await flush();
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/other": "changed" });
      mirror.dispose();
    }

    // 5. Same-owner edit while an incremental read is pending preserves untouched fields.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/note": "original", "/draft/other": "keep" });
      let release!: () => void;
      const gate = new Promise<void>((resolve) => {
        release = resolve;
      });
      let count = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const answer = await fake.transport.call(op, input);
            if (op === "a2ui.typed_get" && ++count === 2) {
              await gate;
            }
            return answer;
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { note: "fresh", other: "keep" });
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      await flush();
      mirror.rememberDraft(ID, { note: "fresh!", other: "keep" });
      release();
      await flush();
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/note": "fresh!", "/draft/other": "keep" });
      mirror.dispose();
    }

    // 6. Committed retirement followed by a new edit whose write fails still preserves the new edit across redraw.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/note": "alpha only", "/draft/other": "keep" });
      let attempts = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            if (op === "a2ui.typed_keep" && ++attempts === 2) {
              throw new Error("temporarily unavailable");
            }
            return fake.transport.call(op, input);
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      mirror.emitAction(ID, request);
      await flush();
      expect(fake.actions).toHaveLength(1);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/other": "keep" });

      mirror.rememberDraft(ID, { note: "second", other: "keep" });
      expect(await mirror.flushTyped(ID)).toBe(false);
      fake.deliver(formBatch(ID, 2, FORM_COMPONENTS));
      await flush();
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/note": "second", "/draft/other": "keep" });
      mirror.dispose();
    }
  });

  it("never adopts turnless/unscoped edits or clears across locked openings, empty replies, or conflict recovery", async () => {
    const deferred = () => {
      let release!: () => void;
      const wait = new Promise<void>((resolve) => {
        release = resolve;
      });
      return { release, wait };
    };

    // 1. Delayed locked opening rejection superseded by empty incremental read for account B.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.setLocked(true);
      const gate = deferred();
      let reads = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const n = op === "a2ui.typed_get" ? ++reads : 0;
            try {
              return await fake.transport.call(op, input);
            } finally {
              if (n === 1) {
                await gate.wait;
              }
            }
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { note: "alpha-only" });
      fake.setOwner("beta");
      fake.setLocked(false);
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      await flush();
      gate.release();
      await flush();
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(mirror.draft(ID)).toBeUndefined();
      expect(fake.peekTyped(ID)).toBeNull();
      mirror.dispose();
    }

    // 2. Opening locked, editing or clearing before first read executes, then switching to B.
    for (const actions of [
      (m: A2uiMirror) => m.rememberDraft(ID, { note: "alpha-only" }),
      (m: A2uiMirror) => {
        m.rememberDraft(ID, { note: "alpha" });
        m.rememberDraft(ID, { note: "" });
      },
    ]) {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.setLocked(true);
      const gate = deferred();
      let reads = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            if (op === "a2ui.typed_get" && ++reads === 1) {
              await gate.wait;
            }
            return fake.transport.call(op, input);
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      actions(mirror);
      fake.setOwner("beta");
      fake.seedTyped(ID, { "/draft/note": "beta-saved" });
      fake.setLocked(false);
      gate.release();
      await flush();
      await mirror.flushTyped(ID);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/note": "beta-saved" });
      mirror.dispose();
    }

    // 3. Conflict recovery read held while editing under B then switching to C never clobbers C.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      const gate = deferred();
      let reads = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            if (op === "a2ui.typed_get" && ++reads === 2) {
              await gate.wait;
            }
            return fake.transport.call(op, input);
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { note: "alpha-local" });
      fake.setOwner("beta");
      expect(await mirror.flushTyped(ID)).toBe(false);
      await flush();
      mirror.rememberDraft(ID, { note: "beta-local" });
      fake.setOwner("gamma");
      fake.seedTyped(ID, { "/draft/note": "gamma-saved" });
      gate.release();
      await flush();
      await mirror.flushTyped(ID);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/note": "gamma-saved" });
      mirror.dispose();
    }
  });

  it("quarantines dirty edits on unavailable reads, restores on same-turn unlock, and honors turn changes across resyncs and watch reopens", async () => {
    const deferred = () => {
      let release!: () => void;
      const wait = new Promise<void>((resolve) => {
        release = resolve;
      });
      return { release, wait };
    };

    // 1. Unavailable revalidation with non-locked reason fails closed.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/note": "alpha-only" });
      let reads = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            if (op === "a2ui.typed_get" && ++reads === 2) {
              throw Object.assign(new Error("offline"), {
                code: "UNAVAILABLE",
                reason: "offline",
                retryable: true,
              });
            }
            return fake.transport.call(op, input);
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      fake.setOwner("beta");
      fake.setLocked(true);
      fake.agent.patch(ID, [{ path: "/state/item", value: 1 }]);
      await flush();
      expect(mirror.draft(ID)).toBeUndefined();
      mirror.dispose();
    }

    // 2. Locked read followed by same-turn unlock restores quarantined dirty edits cleanly.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/note": "old" });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { note: "new" });
      fake.setLocked(true);
      fake.agent.patch(ID, [{ path: "/state/item", value: 1 }]);
      await flush();
      expect(mirror.draft(ID)).toBeUndefined();
      expect(await mirror.flushTyped(ID)).toBe(false);
      fake.setLocked(false);
      fake.agent.patch(ID, [{ path: "/state/item", value: 2 }]);
      await flush();
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/note": "new" });
      mirror.dispose();
    }

    // 3. Reopening the watch at an equal revision after owner switch invalidates A and loads B.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/note": "alpha-only" });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
      const stop = mirror.start();
      await flush();
      stop();
      fake.setOwner("beta");
      fake.seedTyped(ID, { "/draft/note": "beta-saved" });
      mirror.start();
      await flush();
      expect(mirror.draft(ID)).toEqual({ note: "beta-saved" });
      mirror.dispose();
    }

    // 4. Live B turn during a state_get gap hides A immediately before resync settles.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/note": "alpha-only" });
      const gate = deferred();
      let stateGets = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const answer = await fake.transport.call(op, input);
            if (op === "a2ui.state_get" && ++stateGets === 1) {
              await gate.wait;
            }
            return answer;
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      fake.dropNextBatch();
      fake.agent.patch(ID, [{ path: "/state/item", value: 1 }]);
      fake.setOwner("beta");
      fake.agent.patch(ID, [{ path: "/state/item", value: 2 }]);
      await flush();
      expect(mirror.draft(ID)).toBeUndefined();
      gate.release();
      await flush();
      expect(mirror.draft(ID)).toBeUndefined();
      mirror.dispose();
    }
  });

  it("tracks waiter versions across stale writes, carries discards across A->B->C, guards stale redraw snapshots, failed prefix retirements, unbound flushes, and array roots", async () => {
    const deferred = () => {
      let release!: () => void;
      const wait = new Promise<void>((resolve) => {
        release = resolve;
      });
      return { release, wait };
    };

    // 1. Stale successful write cannot confirm a newer discarded edit for concurrent waiters.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      const gate = deferred();
      let writes = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const answer = await fake.transport.call(op, input);
            if (op === "a2ui.typed_keep" && ++writes === 1) {
              await gate.wait;
            }
            return answer;
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { note: "first" });
      const first = mirror.flushTyped(ID);
      await flush();
      mirror.rememberDraft(ID, { note: "second" });
      const panel = mirror.flushTyped(ID);
      const all = mirror.flushTyped();
      await flush();
      fake.setOwner("beta");
      fake.agent.patch(ID, [{ path: "/state/item", value: 1 }]);
      await flush();
      gate.release();
      await flush();
      await first;
      expect(await Promise.all([panel, all])).toEqual([false, false]);
      mirror.dispose();
    }

    // 2. Owner discard marker carries across superseding A -> B -> C switches.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      const gate = deferred();
      let reads = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const answer = await fake.transport.call(op, input);
            if (op === "a2ui.typed_get" && ++reads === 3) {
              await gate.wait;
            }
            return answer;
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { note: "alpha-only" });
      fake.setOwner("beta");
      fake.agent.patch(ID, [{ path: "/state/item", value: 1 }]);
      fake.setOwner("gamma");
      fake.agent.patch(ID, [{ path: "/state/item", value: 2 }]);
      await flush();
      expect(mirror.hasPendingTyped(ID)).toBe(true);
      const saving = mirror.flushTyped();
      gate.release();
      await flush();
      expect(await saving).toBe(false);
      mirror.dispose();
    }

    // 3. Stale redraw snapshot started before write/retirement commit cannot roll back disk.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/note": "old" });
      const wGate = deferred();
      const rGate = deferred();
      let writes = 0;
      let reads = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            if (op === "a2ui.typed_keep" && ++writes === 1) {
              await wGate.wait;
            }
            const answer = await fake.transport.call(op, input);
            if (op === "a2ui.typed_get" && ++reads === 2) {
              await rGate.wait;
            }
            return answer;
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { note: "new" });
      const saving = mirror.flushTyped(ID);
      await flush();
      fake.deliver(formBatch(ID, 2, FORM_COMPONENTS, 1));
      await flush();
      wGate.release();
      await flush();
      expect(await saving).toBe(true);
      rGate.release();
      await flush();
      expect(mirror.draft(ID)).toEqual({ note: "new" });
      mirror.dispose();
    }

    // 4. Failed retirement still retires an earlier persisted prefix on redraw while protecting unrelated writes.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/note": "sen", "/draft/other": "keep" });
      let writes = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            if (op === "a2ui.typed_keep" && ++writes === 1) {
              throw new Error("temporary");
            }
            return fake.transport.call(op, input);
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { note: "sent", other: "keep" });
      expect(
        mirror.emitAction(ID, {
          sourceComponentId: "send_btn",
          event: "send",
          context: { note: "sent" },
        }),
      ).toBe(true);
      await flush();
      fake.deliver(formBatch(ID, 2, FORM_COMPONENTS, 1));
      await flush();
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/other": "keep" });
      mirror.dispose();
    }

    // 5. Cancelled incremental read does not stall flush of confirmed edits while unbound.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      const gate = deferred();
      let reads = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const answer = await fake.transport.call(op, input);
            if (op === "a2ui.typed_get" && ++reads === 2) {
              await gate.wait;
            }
            return answer;
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { note: "fresh" });
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      await flush();
      fake.agent.upsert(ID, { components: [{ id: "root", component: "Text", text: "wait" }] });
      await flush();
      const saving = mirror.flushTyped(ID);
      await flush();
      expect(fake.peekTyped(ID)).toEqual({ "/draft/note": "fresh" });
      gate.release();
      await flush();
      expect(await saving).toBe(true);
      mirror.dispose();
    }

    // 6. Pure numeric root stays an array when only its child container has mixed keys.
    {
      const nestedMixed = [
        { id: "root", component: "Column", children: ["first", "second"] },
        { id: "first", component: "TextField", label: "First", value: { "@path": "/draft/0/0" } },
        {
          id: "second",
          component: "TextField",
          label: "Second",
          value: { "@path": "/draft/0/key" },
        },
      ];
      const mixed = mixedDraftContainersOf(nestedMixed);
      expect([...mixed]).toEqual(["/draft/0"]);
      expect(prepareSurfaceDraft(undefined, mixed)).toEqual([{}]);
      expect(prepareSurfaceDraft({}, mixed)).toEqual([{}]);
    }
  });

  it("invalidates delayed opening reads on first authoritative turn and turnless locked updates during in-flight reads", async () => {
    const deferred = () => {
      let release!: () => void;
      const wait = new Promise<void>((resolve) => {
        release = resolve;
      });
      return { release, wait };
    };

    // 1. Turnless opening's delayed read cannot overwrite newer B watch turn.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/note": "alpha-only" });
      const gate = deferred();
      let reads = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: (listener, opened, failed) =>
            fake.transport.subscribe(
              (batch, meta) => {
                if (batch.revision === 1) {
                  const { turn: _turn, ...rest } = batch;
                  listener(rest, meta);
                } else {
                  listener(batch, meta);
                }
              },
              opened,
              failed,
            ),
          call: async (op, input) => {
            const answer = await fake.transport.call(op, input);
            if (op === "a2ui.typed_get" && ++reads === 1) {
              await gate.wait;
            }
            return answer;
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      fake.setOwner("beta");
      fake.seedTyped(ID, { "/draft/note": "beta-saved" });
      fake.agent.patch(ID, [{ path: "/state/item", value: 1 }]);
      await flush();
      gate.release();
      await flush();
      expect(mirror.draft(ID)).toEqual({ note: "beta-saved" });
      mirror.dispose();
    }

    // 2. Delayed locked opening read cannot land after failed resync on newer B turn.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/note": "alpha-only" });
      fake.setLocked(true);
      const beforeGate = deferred();
      const afterGate = deferred();
      let reads = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            if (op === "a2ui.state_get") {
              throw new Error("offline");
            }
            const n = op === "a2ui.typed_get" ? ++reads : 0;
            if (n === 1) {
              await beforeGate.wait;
            }
            const answer = await fake.transport.call(op, input);
            if (n === 1) {
              await afterGate.wait;
            }
            return answer;
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      fake.setLocked(false);
      beforeGate.release();
      await flush();
      fake.dropNextBatch();
      fake.agent.patch(ID, [{ path: "/state/item", value: 1 }]);
      fake.setOwner("beta");
      fake.agent.patch(ID, [{ path: "/state/item", value: 2 }]);
      await flush();
      expect(mirror.store.getState().errors[0]?.code).toBe("RESYNC_FAILED");
      afterGate.release();
      await flush();
      expect(mirror.draft(ID)).toBeUndefined();
      mirror.dispose();
    }

    // 3. Turnless locked state patch while incremental A read is in flight invalidates A.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/note": "alpha-only" });
      const gate = deferred();
      let reads = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const answer = await fake.transport.call(op, input);
            if (op === "a2ui.typed_get" && ++reads === 2) {
              await gate.wait;
            }
            return answer;
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      await flush();
      fake.setOwner("beta");
      fake.setLocked(true);
      fake.agent.patch(ID, [{ path: "/state/item", value: 1 }]);
      await flush();
      gate.release();
      await flush();
      expect(mirror.draft(ID)).toBeUndefined();
      mirror.dispose();
    }
  });

  it("quarantines watch-scoped edits by version, shields quarantine from unscoped input, and retires accepted actions during quarantine", async () => {
    const deferred = () => {
      let release!: () => void;
      const wait = new Promise<void>((resolve) => {
        release = resolve;
      });
      return { release, wait };
    };

    // 1. Watch-scoped edit before initial read locks survives same-turn unlock.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/note": "old" });
      const gate = deferred();
      let reads = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            if (op === "a2ui.typed_get" && ++reads === 1) {
              await gate.wait;
            }
            return fake.transport.call(op, input);
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { note: "new" });
      fake.setLocked(true);
      gate.release();
      await flush();
      expect(mirror.hasPendingTyped(ID)).toBe(true);
      expect(await mirror.flushTyped(ID)).toBe(false);
      fake.setLocked(false);
      fake.agent.patch(ID, [{ path: "/state/item", value: 1 }]);
      await flush();
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/note": "new" });
      mirror.dispose();
    }

    // 2. Newer watch-scoped edit during re-lock supersedes earlier quarantined edit.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/note": "old" });
      const gate = deferred();
      let reads = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            if (op === "a2ui.typed_get" && ++reads === 3) {
              await gate.wait;
            }
            return fake.transport.call(op, input);
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { note: "first" });
      fake.setLocked(true);
      fake.agent.patch(ID, [{ path: "/state/item", value: 1 }]);
      await flush();
      fake.setLocked(false);
      fake.agent.patch(ID, [{ path: "/state/item", value: 2 }]);
      await flush();
      mirror.rememberDraft(ID, { note: "second" });
      fake.setLocked(true);
      gate.release();
      await flush();
      fake.setLocked(false);
      fake.agent.patch(ID, [{ path: "/state/item", value: 3 }]);
      await flush();
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/note": "second" });
      mirror.dispose();
    }

    // 3. Switching away after a watch-scoped edit leaves flush unconfirmed until B resolves.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      const gate = deferred();
      let reads = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const answer = await fake.transport.call(op, input);
            if (op === "a2ui.typed_get" && ++reads === 1) {
              await gate.wait;
            }
            return answer;
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { note: "scoped-alpha" });
      fake.setOwner("beta");
      fake.agent.patch(ID, [{ path: "/state/item", value: 1 }]);
      const pending = mirror.flushTyped(ID);
      await flush();
      gate.release();
      await flush();
      expect(await pending).toBe(false);
      mirror.dispose();
    }

    // 4. Locked-period unscoped input cannot displace confirmed quarantined edits on same-turn unlock.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/note": "old" });
      const gate = deferred();
      let reads = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            if (op === "a2ui.typed_get" && ++reads === 3) {
              await gate.wait;
            }
            return fake.transport.call(op, input);
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { note: "first" });
      fake.setLocked(true);
      fake.agent.patch(ID, [{ path: "/state/item", value: 1 }]);
      await flush();
      expect(mirror.draft(ID)).toBeUndefined();
      mirror.rememberDraft(ID, { note: "unscoped" });
      fake.agent.patch(ID, [{ path: "/state/item", value: 2 }]);
      await flush();
      fake.setLocked(false);
      gate.release();
      await flush();
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/note": "first" });
      mirror.dispose();
    }

    // 5. Delayed action acceptance during quarantine retires sent prefix on same-turn unlock.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/note": "sen", "/draft/other": "keep" });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { note: "sent", other: "keep" });
      fake.setHoldActions(true);
      expect(
        mirror.emitAction(ID, {
          sourceComponentId: "send_btn",
          event: "send",
          context: { note: "sent" },
        }),
      ).toBe(true);
      await flush();
      fake.setLocked(true);
      fake.agent.patch(ID, [{ path: "/state/item", value: 1 }]);
      await flush();
      fake.releaseActions();
      await flush();
      fake.setLocked(false);
      fake.agent.patch(ID, [{ path: "/state/item", value: 2 }]);
      await flush();
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/other": "keep" });
      mirror.dispose();
    }
  });

  it("persists last-field clears during queued hydration/writes and retains pending retirements across early empty redraws", async () => {
    const deferred = () => {
      let release!: () => void;
      const wait = new Promise<void>((resolve) => {
        release = resolve;
      });
      return { release, wait };
    };

    // 1. Last-field clear flushed while initial read waits still writes `{}` and clears disk.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      fake.seedTyped(ID, { "/draft/note": "old" });
      const gate = deferred();
      let reads = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const answer = await fake.transport.call(op, input);
            if (op === "a2ui.typed_get" && ++reads === 1) {
              await gate.wait;
            }
            return answer;
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { note: "temp" });
      mirror.rememberDraft(ID, { note: "" });
      const saving = mirror.flushTyped(ID);
      await flush();
      gate.release();
      await flush();
      expect(await saving).toBe(true);
      expect(fake.peekTyped(ID)).toBeNull();
      mirror.dispose();
    }

    // 2. Old A writer finishing during B's opening read does not mask B's subsequent last-field clear.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      const gate = deferred();
      let writes = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const answer = await fake.transport.call(op, input);
            if (op === "a2ui.typed_keep" && ++writes === 1) {
              await gate.wait;
            }
            return answer;
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { note: "first" });
      const saving = mirror.flushTyped(ID);
      await flush();
      fake.setOwner("beta");
      fake.seedTyped(ID, { "/draft/note": "beta-saved" });
      fake.agent.patch(ID, [{ path: "/state/item", value: 1 }]);
      await flush();
      expect(mirror.draft(ID)).toEqual({ note: "beta-saved" });
      gate.release();
      await flush();
      await saving;
      mirror.rememberDraft(ID, { note: "" });
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toBeNull();
      mirror.dispose();
    }

    // 3. Empty redraw before an in-flight save commits (or with lost write reply) retains retirement.
    for (const loseFirstReply of [false, true]) {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: FORM_COMPONENTS });
      const writeGate = deferred();
      const readGate = deferred();
      let writes = 0;
      let reads = 0;
      let writesOffline = true;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            if (op === "a2ui.typed_keep") {
              writes += 1;
              if (writes === 1) {
                await writeGate.wait;
              } else if (writesOffline) {
                throw new Error("retirement unavailable");
              }
            }
            const readNum = op === "a2ui.typed_get" ? ++reads : 0;
            const answer = await fake.transport.call(op, input);
            if (loseFirstReply && op === "a2ui.typed_keep" && writes === 1) {
              throw new Error("lost first response");
            }
            if (loseFirstReply && readNum === 3) {
              await readGate.wait;
            }
            return answer;
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { note: "sent" });
      const saving = mirror.flushTyped(ID);
      await flush();
      expect(
        mirror.emitAction(ID, {
          sourceComponentId: "send_btn",
          event: "send",
          context: { note: "sent" },
        }),
      ).toBe(true);
      await flush();
      fake.deliver(formBatch(ID, 2, FORM_COMPONENTS, 1));
      await flush();
      writeGate.release();
      await flush();
      if (loseFirstReply) {
        readGate.release();
        await flush();
      }
      await saving;
      expect(fake.peekTyped(ID)).toEqual({ "/draft/note": "sent" });
      writesOffline = false;
      fake.deliver(formBatch(ID, 3, FORM_COMPONENTS, 1));
      await flush();
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toBeNull();
      mirror.dispose();
    }
  });

  it("revalidates idle siblings, quarantines turnless gaps, supersedes turnless reads, reconciles overlapping writes across quarantine, preserves retyped identical text, isolates identical new-owner typing, and reschedules B debounce after A discard (R7)", async () => {
    const deferred = () => {
      let release!: () => void;
      const wait = new Promise<void>((resolve) => {
        release = resolve;
      });
      return { wait, release };
    };
    const twoFieldForm: Record<string, unknown>[] = [
      { id: "root", component: "Column", children: ["first", "second", "send_btn"] },
      { id: "first", component: "TextField", label: "First", value: { "@path": "/draft/a" } },
      { id: "second", component: "TextField", label: "Second", value: { "@path": "/draft/b" } },
      {
        id: "send_btn",
        component: "Button",
        label: "Send",
        action: { event: { name: "send", context: { a: { "@path": "/draft/a" } } } },
      },
    ];
    const sendA = (a = "sent") => ({
      sourceComponentId: "send_btn",
      event: "send",
      context: { a },
    });

    // 1. Finding 1 (R707): idle sibling panel is synchronously quarantined and revalidated when a
    //    turn change is observed on another panel.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: twoFieldForm });
      fake.seedTyped(ID, { "/draft/a": "alpha-only" });
      fake.agent.upsert("other_panel", { components: twoFieldForm });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
      mirror.start();
      await flush();
      expect(mirror.draft(ID)).toEqual({ a: "alpha-only" });

      fake.setOwner("beta");
      fake.seedTyped(ID, { "/draft/a": "beta-saved" });
      fake.agent.patch("other_panel", [{ path: "/state/n", value: 1 }]);
      expect(mirror.draft(ID)).toBeUndefined();
      await flush();
      expect(mirror.draft(ID)).toEqual({ a: "beta-saved" });
      mirror.dispose();
    }

    // 2. Finding 2 (R701): turnless revision gap + failed state_get hides confirmed A draft.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: twoFieldForm });
      fake.seedTyped(ID, { "/draft/a": "alpha-only" });
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            if (op === "a2ui.state_get") {
              throw new Error("offline");
            }
            return fake.transport.call(op, input);
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      expect(mirror.draft(ID)).toEqual({ a: "alpha-only" });

      fake.dropNextBatch();
      fake.agent.patch(ID, [{ path: "/state/item", value: 1 }]);
      fake.setOwner("beta");
      fake.setLocked(true);
      fake.agent.patch(ID, [{ path: "/state/item", value: 2 }]);
      expect(mirror.draft(ID)).toBeUndefined();
      await flush();
      expect(mirror.store.getState().errors[0]?.code).toBe("RESYNC_FAILED");
      expect(mirror.draft(ID)).toBeUndefined();
      mirror.dispose();
    }

    // 3. Finding 4 (R702): same-turn authoritative unlock supersedes a delayed locked read from a
    //    turnless update so the stale rejection cannot blank the unlocked panel.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: twoFieldForm });
      fake.seedTyped(ID, { "/draft/a": "old" });
      const gate = deferred();
      let reads = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const n = op === "a2ui.typed_get" ? ++reads : 0;
            try {
              return await fake.transport.call(op, input);
            } finally {
              if (n === 2) {
                await gate.wait;
              }
            }
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { a: "new" });
      fake.setLocked(true);
      fake.agent.patch(ID, [{ path: "/state/item", value: 1 }]);
      await flush();
      fake.setLocked(false);
      fake.agent.patch(ID, [{ path: "/state/item", value: 2 }]);
      await flush();
      gate.release();
      await flush();
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(mirror.draft(ID)).toEqual({ a: "new" });
      expect(fake.peekTyped(ID)).toEqual({ "/draft/a": "new" });
      mirror.dispose();
    }

    // 4. Finding 5 (R703, R704, R726): delayed pre-lock writes cannot undo retirements, reverts,
    //    or clears across same-turn lock/unlock (including stale post-write unlock snapshots).
    for (const mode of ["retire", "revert", "clear-stale-read"] as const) {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: twoFieldForm });
      if (mode === "revert") {
        fake.seedTyped(ID, { "/draft/a": "original" });
      }
      const writeGate = deferred();
      const readGate = deferred();
      let writes = 0;
      let reads = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            if (op === "a2ui.typed_keep" && ++writes === 1) {
              await writeGate.wait;
            }
            const readNum = op === "a2ui.typed_get" ? ++reads : 0;
            const answer = await fake.transport.call(op, input);
            if (mode === "clear-stale-read" && readNum === 3) {
              await readGate.wait;
            }
            return answer;
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, {
        a: mode === "retire" ? "sent" : mode === "revert" ? "intermediate" : "temporary",
      });
      const firstFlush = mirror.flushTyped(ID);
      await flush();
      if (mode === "retire") {
        expect(mirror.emitAction(ID, sendA("sent"))).toBe(true);
        await flush();
      } else if (mode === "revert") {
        mirror.rememberDraft(ID, { a: "original" });
      } else {
        mirror.rememberDraft(ID, { a: "" });
      }
      fake.setLocked(true);
      fake.agent.patch(ID, [{ path: "/state/item", value: 1 }]);
      await flush();
      fake.setLocked(false);
      fake.agent.patch(ID, [{ path: "/state/item", value: 2 }]);
      await flush();
      writeGate.release();
      await flush();
      if (mode === "clear-stale-read") {
        readGate.release();
        await flush();
      }
      await firstFlush;
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toEqual(mode === "revert" ? { "/draft/a": "original" } : null);
      mirror.dispose();
    }

    // 5. Finding 6 (R705, R706, R724): delayed action acknowledgements cannot retire a field that
    //    was changed/cleared and retyped to identical text (active, quarantined, or flushed).
    for (const mode of ["active", "quarantined", "flushed"] as const) {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: twoFieldForm });
      fake.seedTyped(ID, { "/draft/a": "sent" });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
      mirror.start();
      await flush();
      fake.setHoldActions(true);
      expect(mirror.emitAction(ID, sendA("sent"))).toBe(true);
      await flush();
      mirror.rememberDraft(ID, { a: mode === "quarantined" ? "different" : "" });
      if (mode === "flushed") {
        expect(await mirror.flushTyped(ID)).toBe(true);
      }
      mirror.rememberDraft(ID, { a: "sent" });
      if (mode === "flushed") {
        expect(await mirror.flushTyped(ID)).toBe(true);
      }
      if (mode === "quarantined") {
        fake.setLocked(true);
        fake.agent.patch(ID, [{ path: "/state/item", value: 1 }]);
        await flush();
      }
      fake.releaseActions();
      await flush();
      if (mode === "quarantined") {
        fake.setLocked(false);
        fake.agent.patch(ID, [{ path: "/state/item", value: 2 }]);
        await flush();
      }
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/a": "sent" });
      mirror.dispose();
    }

    // 6. Finding 7 (R712): a new owner's edit with the same text as an unconfirmed A edit survives
    //    the new owner's opening read.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: twoFieldForm });
      const gateA = deferred();
      const gateB = deferred();
      let reads = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const n = op === "a2ui.typed_get" ? ++reads : 0;
            const answer = await fake.transport.call(op, input);
            if (n === 1) await gateA.wait;
            if (n === 2) await gateB.wait;
            return answer;
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { a: "yes" });
      fake.setOwner("beta");
      fake.agent.patch(ID, [{ path: "/state/item", value: 1 }]);
      await flush();
      expect(mirror.draft(ID)).toBeUndefined();
      mirror.rememberDraft(ID, { a: "yes" });
      gateB.release();
      await flush();
      gateA.release();
      await flush();
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/a": "yes" });
      mirror.dispose();
    }

    // 7. Finding 8 (R727): an earlier A discard exiting while B's read was held re-arms B's
    //    debounce so B's edit persists automatically.
    vi.useFakeTimers();
    try {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(ID, { components: twoFieldForm });
      const readGate = deferred();
      let reads = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const n = op === "a2ui.typed_get" ? ++reads : 0;
            const answer = await fake.transport.call(op, input);
            if (n === 2) await readGate.wait;
            return answer;
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await vi.advanceTimersByTimeAsync(0);
      mirror.rememberDraft(ID, { a: "alpha-pending" });
      fake.setOwner("beta");
      fake.agent.patch(ID, [{ path: "/state/item", value: 1 }]);
      await vi.advanceTimersByTimeAsync(0);
      mirror.rememberDraft(ID, { a: "beta-only" });
      await vi.advanceTimersByTimeAsync(2_100);
      readGate.release();
      await vi.advanceTimersByTimeAsync(0);
      await vi.advanceTimersByTimeAsync(2_100);
      expect(mirror.draft(ID)).toEqual({ a: "beta-only" });
      expect(fake.peekTyped(ID)).toEqual({ "/draft/a": "beta-only" });
      mirror.dispose();
    } finally {
      vi.useRealTimers();
    }
  });

  it("enforces Round 8 cross-account sweeps, version-bound retirements, hidden unbound intents, stale lock seqs, omitted detachment, bidirectional nested containers, and failed-write rearm (R801-R823)", async () => {
    const twoFieldForm = [
      { id: "root", component: "Column", children: ["first", "second", "send"] },
      { id: "first", component: "TextField", label: "First", value: { "@path": "/draft/a" } },
      { id: "second", component: "TextField", label: "Second", value: { "@path": "/draft/b" } },
      {
        id: "send",
        component: "Button",
        label: "Send",
        action: { event: { name: "send", context: { a: { "@path": "/draft/a" } } } },
      },
    ];
    const noBindings = [{ id: "root", component: "Text", text: "no form" }];
    const sendA = (a: string) => ({ sourceComponentId: "send", event: "send", context: { a } });
    const deferred = () => {
      let release!: () => void;
      const wait = new Promise<void>((resolve) => {
        release = resolve;
      });
      return { release, wait };
    };
    const flush = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

    // 1. Group 1 (R801, R802, R823): A -> B (held sibling read) -> C hides B; locked B on sibling
    //    hides A; draftless peer retains lastObservedTurn and sweeps sibling on B.
    {
      // R801
      const fake = createMemoryA2uiTransport();
      fake.setOwner("A");
      fake.agent.upsert(ID, { components: twoFieldForm });
      fake.seedTyped(ID, { "/draft/a": "A" });
      const g = deferred();
      let reads = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const n = op === "a2ui.typed_get" ? ++reads : 0;
            const ans = await fake.transport.call(op, input);
            if (n === 3) await g.wait;
            return ans;
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      fake.agent.upsert("side", { components: twoFieldForm });
      await flush();
      fake.setOwner("B");
      fake.seedTyped("side", { "/draft/a": "B-only" });
      fake.agent.patch("side", [{ path: "/state/n", value: 1 }]);
      await flush();
      expect(mirror.draft("side")).toEqual({ a: "B-only" });
      fake.setOwner("C");
      fake.seedTyped(ID, { "/draft/a": "C" });
      fake.agent.patch(ID, [{ path: "/state/n", value: 1 }]);
      await flush();
      g.release();
      await flush();
      expect(mirror.draft(ID)).toEqual({ a: "C" });
      expect(mirror.draft("side")).toBeUndefined();
      mirror.dispose();
    }
    {
      // R802
      const fake = createMemoryA2uiTransport();
      fake.setOwner("A");
      fake.agent.upsert(ID, { components: twoFieldForm });
      fake.seedTyped(ID, { "/draft/a": "A-only" });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
      mirror.start();
      await flush();
      fake.agent.upsert("side", { components: twoFieldForm });
      await flush();
      fake.setOwner("B");
      fake.setLocked(true);
      fake.agent.patch("side", [{ path: "/state/n", value: 1 }]);
      await flush();
      expect(mirror.draft("side")).toBeUndefined();
      expect(mirror.draft(ID)).toBeUndefined();
      mirror.dispose();
    }
    {
      // R823
      const fake = createMemoryA2uiTransport();
      fake.setOwner("A");
      fake.agent.upsert(ID, { components: twoFieldForm });
      fake.seedTyped(ID, { "/draft/a": "A-only" });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
      mirror.start();
      await flush();
      fake.agent.upsert("side", { components: noBindings });
      await flush();
      fake.setOwner("B");
      fake.agent.patch("side", [{ path: "/state/n", value: 1 }]);
      await flush();
      expect(mirror.draft(ID)).toBeUndefined();
      mirror.dispose();
    }

    // 2. Group 3 (R803): failed retirement + clear + equal retype converges in 2 writes total.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("A");
      fake.agent.upsert(ID, { components: twoFieldForm });
      fake.seedTyped(ID, { "/draft/a": "sent" });
      let writes = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            if (op === "a2ui.typed_keep") {
              writes += 1;
              if (writes === 1) throw new Error("first retirement failed");
              if (writes > 6) throw new Error("runaway writer");
            }
            return fake.transport.call(op, input);
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      expect(mirror.emitAction(ID, sendA("sent"))).toBe(true);
      await flush();
      expect(writes).toBe(1);
      mirror.rememberDraft(ID, { a: "" });
      mirror.rememberDraft(ID, { a: "sent" });
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(writes).toBe(2);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/a": "sent" });
      mirror.dispose();
    }

    // 3. Group 4 (R804): edit + temporary unbinding + same-owner invalidateAccount preserves draft.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("A");
      fake.agent.upsert(ID, { components: twoFieldForm });
      fake.seedTyped(ID, { "/draft/a": "saved" });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { a: "fresh" });
      fake.agent.upsert(ID, { components: noBindings });
      await flush();
      mirror.invalidateAccount();
      await flush();
      expect(await mirror.flushTyped(ID)).toBe(true);
      fake.agent.upsert(ID, { components: twoFieldForm });
      await flush();
      expect(mirror.draft(ID)).toEqual({ a: "fresh" });
      expect(fake.peekTyped(ID)).toEqual({ "/draft/a": "fresh" });
      mirror.dispose();
    }

    // 4. Group 5 (R814): unscoped edit dropped during same-owner revalidation makes flush return false.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("A");
      fake.agent.upsert(ID, { components: twoFieldForm });
      fake.seedTyped(ID, { "/draft/a": "old" });
      const g = deferred();
      let reads = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const n = op === "a2ui.typed_get" ? ++reads : 0;
            const ans = await fake.transport.call(op, input);
            if (n === 2) await g.wait;
            return ans;
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      mirror.invalidateAccount();
      await flush();
      mirror.rememberDraft(ID, { a: "new" });
      const pending = mirror.flushTyped(ID);
      g.release();
      await flush();
      expect(await pending).toBe(false);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/a": "old" });
      mirror.dispose();
    }

    // 5. Group 6 (R807, R808): stale lock errors from action preflight or authoritative definition
    //    reads cannot blank a panel after a newer same-turn observation.
    for (const mode of ["preflight", "definition"] as const) {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("A");
      fake.agent.upsert(ID, { components: twoFieldForm });
      fake.seedTyped(ID, { "/draft/a": "old" });
      const g = deferred();
      let reads = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const n = op === "a2ui.typed_get" ? ++reads : 0;
            await Promise.resolve();
            try {
              return await fake.transport.call(op, input);
            } finally {
              if (n === 2) await g.wait;
            }
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { a: "fresh" });
      if (mode === "preflight") {
        fake.setLocked(true);
        expect(mirror.emitAction(ID, sendA("fresh"))).toBe(true);
      } else {
        fake.agent.upsert(ID, { components: twoFieldForm });
        fake.setLocked(true);
      }
      await flush();
      fake.setLocked(false);
      fake.agent.patch(ID, [{ path: "/state/item", value: 1 }]);
      await flush();
      g.release();
      await flush();
      expect(mirror.draft(ID)).toEqual({ a: "fresh" });
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/a": "fresh" });
      mirror.dispose();
    }

    // 6. Group 7 (R812, R813): version-bound sent markers allow equal retype after unlock, and
    //    unscoped locked typing never vetoes delayed action retirement.
    {
      // R812
      const fake = createMemoryA2uiTransport();
      fake.setOwner("A");
      fake.agent.upsert(ID, { components: twoFieldForm });
      fake.seedTyped(ID, { "/draft/a": "sent" });
      const g = deferred();
      let reads = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const n = op === "a2ui.typed_get" ? ++reads : 0;
            const ans = await fake.transport.call(op, input);
            if (n === 4) await g.wait;
            return ans;
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      expect(mirror.emitAction(ID, sendA("sent"))).toBe(true);
      await flush();
      expect(fake.peekTyped(ID)).toBeNull();
      fake.setLocked(true);
      fake.agent.patch(ID, [{ path: "/state/item", value: 1 }]);
      await flush();
      fake.setLocked(false);
      fake.agent.patch(ID, [{ path: "/state/item", value: 2 }]);
      await flush();
      mirror.rememberDraft(ID, { a: "sent" });
      g.release();
      await flush();
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(mirror.draft(ID)).toEqual({ a: "sent" });
      expect(fake.peekTyped(ID)).toEqual({ "/draft/a": "sent" });
      mirror.dispose();
    }
    {
      // R813
      const fake = createMemoryA2uiTransport();
      fake.setOwner("A");
      fake.agent.upsert(ID, { components: twoFieldForm });
      fake.seedTyped(ID, { "/draft/a": "sent" });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
      mirror.start();
      await flush();
      fake.setHoldActions(true);
      expect(mirror.emitAction(ID, sendA("sent"))).toBe(true);
      await flush();
      fake.setLocked(true);
      fake.agent.patch(ID, [{ path: "/state/item", value: 1 }]);
      await flush();
      mirror.rememberDraft(ID, { a: "unscoped" });
      fake.releaseActions();
      await flush();
      fake.setLocked(false);
      fake.agent.patch(ID, [{ path: "/state/item", value: 2 }]);
      await flush();
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toBeNull();
      mirror.dispose();
    }

    // 7. Group 8 (R815, R820): stop/restart with empty opening detaches omitted surface so edits
    //    are refused until a fresh createSurface arrives.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("A");
      fake.agent.upsert(ID, { components: twoFieldForm });
      fake.seedTyped(ID, { "/draft/a": "A-only" });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
      const stopSub = mirror.start();
      await flush();
      expect(mirror.draft(ID)).toEqual({ a: "A-only" });
      stopSub();
      fake.agent.remove(ID);
      fake.setOwner("B");
      mirror.start();
      await flush();
      expect(mirror.draft(ID)).toBeUndefined();
      expect(mirror.store.getState().surfaces[ID]).toBeUndefined();
      mirror.rememberDraft(ID, { a: "private-after-omit" });
      expect(mirror.draft(ID)).toBeUndefined();
      mirror.dispose();
    }

    // 8. Group 9 (R809, R810, R822): bidirectional recursive container classification & normalization.
    {
      const nestedMixed = [
        { id: "root", component: "Column", children: ["f1", "f2"] },
        { id: "f1", component: "TextField", label: "A", value: { "@path": "/draft/rows/0" } },
        { id: "f2", component: "TextField", label: "B", value: { "@path": "/draft/rows/name" } },
      ];
      const nestedNumeric = [
        { id: "root", component: "Column", children: ["f1", "f2"] },
        { id: "f1", component: "TextField", label: "A", value: { "@path": "/draft/rows/0" } },
        { id: "f2", component: "TextField", label: "B", value: { "@path": "/draft/rows/1" } },
      ];
      const namedOnlyRoot = [
        { id: "root", component: "Column", children: ["f1", "f2"] },
        { id: "f1", component: "TextField", label: "A", value: { "@path": "/draft/name" } },
        { id: "f2", component: "TextField", label: "B", value: { "@path": "/draft/other" } },
      ];
      expect(
        prepareSurfaceDraft(
          { rows: { "0": "old" } },
          mixedDraftContainersOf(nestedNumeric),
          false,
          draftContainerKindsOf(nestedNumeric),
        ),
      ).toEqual({ rows: ["old"] });
      expect(
        prepareSurfaceDraft(
          ["old"],
          mixedDraftContainersOf(namedOnlyRoot),
          false,
          draftContainerKindsOf(namedOnlyRoot),
        ),
      ).toEqual({ "0": "old" });
      expect(
        prepareSurfaceDraft(
          { rows: { "0": "old", name: "keep" } },
          mixedDraftContainersOf(nestedNumeric),
          false,
          draftContainerKindsOf(nestedNumeric),
        ),
      ).toEqual({ rows: { "0": "old", name: "keep" } });
      expect(draftContainerKindsOf(nestedMixed).get("/draft/rows")).toBe("object");
    }

    // 9. Group 10 (R821): failed automatic write re-arms debounce for a newer dirty version
    //    without retrying an unchanged failing version indefinitely.
    vi.useFakeTimers();
    try {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("A");
      fake.agent.upsert(ID, { components: twoFieldForm });
      const g = deferred();
      let writes = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const n = op === "a2ui.typed_keep" ? ++writes : 0;
            const ans = await fake.transport.call(op, input);
            if (n === 1) {
              await g.wait;
              throw new Error("reply lost");
            }
            return ans;
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await vi.advanceTimersByTimeAsync(0);
      mirror.rememberDraft(ID, { a: "one" });
      await vi.advanceTimersByTimeAsync(2_100);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/a": "one" });
      mirror.rememberDraft(ID, { a: "two" });
      fake.setLocked(true);
      fake.agent.patch(ID, [{ path: "/state/item", value: 1 }]);
      await vi.advanceTimersByTimeAsync(0);
      fake.setLocked(false);
      fake.agent.patch(ID, [{ path: "/state/item", value: 2 }]);
      await vi.advanceTimersByTimeAsync(0);
      expect(mirror.draft(ID)).toEqual({ a: "two" });
      g.release();
      await vi.advanceTimersByTimeAsync(0);
      await vi.advanceTimersByTimeAsync(5_000);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/a": "two" });
      expect(writes).toBe(2);
      mirror.dispose();
    } finally {
      vi.useRealTimers();
    }
  });

  it("enforces Round 9 dispatch-time request ordering, sibling follow-up sweeps, draftless lock gaps, redraw preflight invalidation, same-turn opening preservation, flush version failures, deletion discard/unknown-surface accounting, scalar-to-container rebinding, and recreated lower-rev openings (R901-R926)", async () => {
    const twoFieldForm = [
      { id: "root", component: "Column", children: ["first", "second", "send"] },
      { id: "first", component: "TextField", label: "First", value: { "@path": "/draft/a" } },
      { id: "second", component: "TextField", label: "Second", value: { "@path": "/draft/b" } },
      {
        id: "send",
        component: "Button",
        label: "Send",
        action: { event: { name: "send", context: { a: { "@path": "/draft/a" } } } },
      },
    ];
    const noBindings = [{ id: "root", component: "Text", text: "no form" }];
    const sendA = (a = "sent") => ({ sourceComponentId: "send", event: "send", context: { a } });
    const deferred = () => {
      let release!: () => void;
      const wait = new Promise<void>((resolve) => {
        release = resolve;
      });
      return { release, wait };
    };
    const flush = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

    // 1. R914 (regression): older successful typed_keep reply must NOT mask a later locked patch
    //    or preflight rejection.
    vi.useFakeTimers();
    try {
      for (const mode of ["patch", "preflight"] as const) {
        const fake = createMemoryA2uiTransport();
        fake.setOwner("A");
        fake.agent.upsert(ID, { components: twoFieldForm });
        const oldWrite = deferred();
        const newRead = deferred();
        let writes = 0;
        let reads = 0;
        const mirror = createA2uiMirror(
          {
            subscribe: fake.transport.subscribe,
            call: async (op, input) => {
              const wn = op === "a2ui.typed_keep" ? ++writes : 0;
              const rn = op === "a2ui.typed_get" ? ++reads : 0;
              try {
                return await fake.transport.call(op, input);
              } finally {
                if (wn === 1) await oldWrite.wait;
                if (rn === 2) await newRead.wait;
              }
            },
          },
          { report: vi.fn(), onPaint: vi.fn() },
        );
        mirror.start();
        await vi.advanceTimersByTimeAsync(0);
        mirror.rememberDraft(ID, { a: "sent" });
        await vi.advanceTimersByTimeAsync(2_100);
        expect(fake.peekTyped(ID)).toEqual({ "/draft/a": "sent" });
        fake.setOwner("B");
        fake.setLocked(true);
        if (mode === "patch") {
          fake.agent.patch(ID, [{ path: "/state/item", value: 1 }]);
        } else {
          expect(mirror.emitAction(ID, sendA("sent"))).toBe(true);
        }
        await vi.advanceTimersByTimeAsync(0);
        oldWrite.release();
        await vi.advanceTimersByTimeAsync(0);
        newRead.release();
        await vi.advanceTimersByTimeAsync(0);
        expect(mirror.draft(ID)).toBeUndefined();
        expect(fake.peekTyped(ID)).toBeNull();
        mirror.dispose();
      }
    } finally {
      vi.useRealTimers();
    }

    // 2. R906 / R907: second owner (C) or lock (locked C) first seen by an outstanding sibling
    //    sweep read rechecks already-restored siblings in bounded follow-up reads.
    for (const lockedC of [false, true]) {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("A");
      fake.agent.upsert(ID, { components: twoFieldForm });
      fake.seedTyped(ID, { "/draft/a": "A" });
      const g = deferred();
      let reads = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            if (op === "a2ui.typed_get" && ++reads === 3) {
              await g.wait;
            }
            return fake.transport.call(op, input);
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      fake.agent.upsert("side", { components: twoFieldForm });
      await flush();
      fake.setOwner("B");
      fake.seedTyped("side", { "/draft/a": "B-only" });
      fake.agent.patch("side", [{ path: "/state/n", value: 1 }]);
      await flush();
      expect(mirror.draft("side")).toEqual({ a: "B-only" });

      fake.setOwner("C");
      if (lockedC) {
        fake.setLocked(true);
      } else {
        fake.seedTyped(ID, { "/draft/a": "C" });
      }
      g.release();
      await flush();
      expect(mirror.draft("side")).toBeUndefined();
      expect(mirror.draft(ID)).toEqual(lockedC ? undefined : { a: "C" });
      expect(reads).toBeLessThan(12);
      mirror.dispose();
    }

    // 3. R908: turnless patch OR turnless revision gap on a draftless panel revalidates siblings.
    for (const withGap of [false, true]) {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("A");
      fake.agent.upsert(ID, { components: twoFieldForm });
      fake.seedTyped(ID, { "/draft/a": "A-only" });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
      mirror.start();
      await flush();
      fake.agent.upsert("side", { components: noBindings });
      await flush();
      fake.setOwner("B");
      fake.setLocked(true);
      if (withGap) {
        fake.dropNextBatch();
        fake.agent.patch("side", [{ path: "/state/n", value: 1 }]);
      }
      fake.agent.patch("side", [{ path: "/state/n", value: 2 }]);
      await flush();
      expect(mirror.draft(ID)).toBeUndefined();
      mirror.dispose();
    }

    // 4. R915: preflight with changed turn still invalidates and revalidates after a redraw.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("A");
      fake.agent.upsert(ID, { components: twoFieldForm });
      fake.seedTyped(ID, { "/draft/a": "sent" });
      const g = deferred();
      let reads = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            if (op === "a2ui.typed_get" && ++reads === 2) {
              await g.wait;
            }
            return fake.transport.call(op, input);
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      expect(mirror.emitAction(ID, sendA("sent"))).toBe(true);
      await flush();
      fake.agent.upsert(ID, { components: twoFieldForm });
      await flush();
      fake.setOwner("B");
      g.release();
      await flush();
      expect(fake.actions).toHaveLength(0);
      expect(mirror.draft(ID)).toBeUndefined();
      mirror.dispose();
    }

    // 5. R909 / R926: same-turn full opening (`createSurface` on reconnect or `fell_behind`)
    //    preserves hidden scoped edits; uncertain (locked) opening quarantines and rechecks.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("A");
      fake.agent.upsert(ID, { components: twoFieldForm });
      fake.seedTyped(ID, { "/draft/a": "was" });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { a: "fresh" });
      mirror.start()();
      fake.agent.upsert(ID, { components: noBindings });
      mirror.start();
      await flush();
      expect(await mirror.flushTyped(ID)).toBe(true);
      fake.agent.upsert(ID, { components: twoFieldForm });
      await flush();
      expect(mirror.draft(ID)).toEqual({ a: "fresh" });
      expect(fake.peekTyped(ID)).toEqual({ "/draft/a": "fresh" });

      // Uncertain (locked) full opening quarantines instead of discarding, then recovers on same turn.
      mirror.rememberDraft(ID, { a: "locked-fresh" });
      mirror.start()();
      fake.setLocked(true);
      fake.agent.upsert(ID, { components: noBindings });
      mirror.start();
      await flush();
      expect(mirror.draft(ID)).toBeUndefined();
      fake.setLocked(false);
      fake.agent.upsert(ID, { components: twoFieldForm });
      await flush();
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/a": "locked-fresh" });
      mirror.dispose();
    }
    {
      // R926: Core transport `fell_behind` full opening retains hidden edit.
      let deliver!: (frame: CoreFrame) => void;
      let watchId = 0;
      let seq = 0;
      const call = vi.fn(async () => ({
        surface_id: ID,
        turn: 1,
        typed: { "/draft/a": "was" },
      }));
      const wire: CoreTransport = {
        call,
        watch: async (_operation, _input, onFrame) => {
          deliver = onFrame;
          return ++watchId;
        },
        cancel: vi.fn(async () => undefined),
        describe: vi.fn(),
      };
      const client = createCoreClient(wire);
      const mirror = createA2uiMirror(
        createCoreA2uiTransport(() => client),
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      const sendOpening = (revision: number, components: Record<string, unknown>[]) => {
        deliver({
          type: "event",
          seq: ++seq,
          output: {
            surfaceId: ID,
            revision,
            turn: 1,
            messages: [
              { version: "1.0", createSurface: { surfaceId: ID, catalogId: A2UI_CATALOG_ID } },
              { version: "1.0", updateComponents: { surfaceId: ID, components } },
              { version: "1.0", updateDataModel: { surfaceId: ID, path: "/state", value: {} } },
            ],
          },
        });
        deliver({ type: "event", seq: ++seq, output: { opening_complete: { count: 1 } } });
      };
      sendOpening(1, twoFieldForm);
      await flush();
      expect(mirror.draft(ID)).toEqual({ a: "was" });
      mirror.rememberDraft(ID, { a: "fresh" });
      deliver({
        type: "end",
        error: {
          code: "RESOURCE_EXHAUSTED",
          reason: "fell_behind",
          message: "reopen",
          retryable: true,
        },
      });
      await flush();
      expect(watchId).toBe(2);
      sendOpening(2, noBindings);
      await flush();
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(call).toHaveBeenCalledWith(
        "a2ui.typed_keep",
        expect.objectContaining({ typed: { "/draft/a": "fresh" } }),
      );
      mirror.dispose();
    }

    // 6. R901 / R902: flush joining an older failed save attributes failure strictly to the
    //    attempted version, drains the newer version, and keeps unchanged failed versions bounded.
    vi.useFakeTimers();
    try {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("A");
      fake.agent.upsert(ID, { components: twoFieldForm });
      const g = deferred();
      let writes = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const wn = op === "a2ui.typed_keep" ? ++writes : 0;
            const ans = await fake.transport.call(op, input);
            if (wn === 1) {
              await g.wait;
              throw new Error("lost first reply");
            }
            return ans;
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await vi.advanceTimersByTimeAsync(0);
      mirror.rememberDraft(ID, { a: "one" });
      await vi.advanceTimersByTimeAsync(2_100);
      mirror.rememberDraft(ID, { a: "two" });
      const joined = mirror.flushTyped(ID);
      await vi.advanceTimersByTimeAsync(0);
      g.release();
      await vi.advanceTimersByTimeAsync(0);
      expect(await joined).toBe(false);
      await vi.advanceTimersByTimeAsync(6_000);
      expect(fake.peekTyped(ID)).toEqual({ "/draft/a": "two" });
      expect(writes).toBe(2);
      expect(mirror.hasPendingTyped(ID)).toBe(false);
      mirror.dispose();
    } finally {
      vi.useRealTimers();
    }

    // 7. R916 / R923: live deletion records discard for active flush windows (scoped & unscoped),
    //    and unknown-surface typed_keep returns false instead of falsely confirming.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("A");
      fake.agent.upsert(ID, { components: twoFieldForm });
      fake.setLocked(true);
      const [onTypedBegan, onTypedLost] = [vi.fn(), vi.fn()];
      const mirror = createA2uiMirror(fake.transport, {
        report: vi.fn(),
        onTypedBegan,
        onTypedLost,
      });
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { a: "late-locked" });
      expect([onTypedBegan.mock.calls.length, onTypedLost.mock.calls.length]).toEqual([1, 0]);
      fake.agent.remove(ID);
      await flush();
      expect(onTypedLost).toHaveBeenCalled();
      mirror.dispose();
    }
    {
      // R923: dropped deletion -> a2ui_unknown_surface on typed_keep returns false.
      const fake = createMemoryA2uiTransport();
      fake.setOwner("A");
      fake.agent.upsert(ID, { components: twoFieldForm });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
      mirror.start();
      await flush();
      mirror.rememberDraft(ID, { a: "unsaved" });
      fake.dropNextBatch();
      fake.agent.remove(ID);
      expect(await mirror.flushTyped(ID)).toBe(false);
      expect(fake.peekTyped(ID)).toBeNull();
      mirror.dispose();
    }

    // 8. R922: rebinding a former scalar path as an array or object container separates the
    //    incompatible scalar and initializes the bound container.
    {
      const arrayKids = [
        { id: "root", component: "Column", children: ["f1", "f2"] },
        { id: "f1", component: "TextField", label: "First", value: { "@path": "/draft/rows/0" } },
        { id: "f2", component: "TextField", label: "Second", value: { "@path": "/draft/rows/1" } },
      ];
      const objectKids = [
        { id: "root", component: "Column", children: ["f1", "f2"] },
        {
          id: "f1",
          component: "TextField",
          label: "First",
          value: { "@path": "/draft/user/first" },
        },
        {
          id: "f2",
          component: "TextField",
          label: "Second",
          value: { "@path": "/draft/user/last" },
        },
      ];
      expect(
        prepareSurfaceDraft(
          { rows: "old" },
          mixedDraftContainersOf(arrayKids),
          false,
          draftContainerKindsOf(arrayKids),
        ),
      ).toEqual({ rows: [] });
      expect(
        prepareSurfaceDraft(
          { user: "old" },
          mixedDraftContainersOf(objectKids),
          false,
          draftContainerKindsOf(objectKids),
        ),
      ).toEqual({ user: {} });
    }

    // 9. R910: restarted watch opening replacing a deleted panel at a lower revision replaces the
    //    retained entry and hydrates the new owner's text.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("A");
      fake.agent.upsert(ID, { components: twoFieldForm });
      fake.seedTyped(ID, { "/draft/a": "A-only" });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
      mirror.start();
      await flush();
      fake.agent.patch(ID, [{ path: "/state/item", value: 1 }]);
      await flush();
      expect(mirror.store.getState().surfaces[ID]?.revision).toBe(2);
      mirror.start()();
      fake.agent.remove(ID);
      fake.setOwner("B");
      fake.agent.upsert(ID, { components: twoFieldForm });
      fake.seedTyped(ID, { "/draft/a": "B" });
      mirror.start();
      await flush();
      expect(mirror.store.getState().surfaces[ID]?.revision).toBe(1);
      expect(mirror.draft(ID)).toEqual({ a: "B" });
      mirror.dispose();
    }
  });

  it("round 10a regressions: ambiguous UNAVAILABLE revalidation, same-session surfaceGen bumps, lock-sweep peer recheck, and equal-revision recreation", async () => {
    const ID = "review_form";
    const sendA = (a: string) => ({
      sourceComponentId: "send_btn",
      event: "submit",
      context: { a },
    });
    const deferred = () => {
      let release!: () => void;
      const wait = new Promise<void>((resolve) => {
        release = resolve;
      });
      return { release, wait };
    };
    const flush = () => new Promise<void>((resolve) => setTimeout(resolve, 0));
    const twoFieldForm = [
      { id: "root", component: "Column", children: ["f1", "f2", "send_btn"] },
      { id: "f1", component: "TextField", label: "A", value: { "@path": "/draft/a" } },
      { id: "f2", component: "TextField", label: "B", value: { "@path": "/draft/b" } },
      {
        id: "send_btn",
        component: "Button",
        label: "Send",
        action: { event: { name: "submit", context: { a: { "@path": "/draft/a" } } } },
      },
    ];
    const secretForm = [
      { id: "root", component: "Column", children: ["f1"] },
      {
        id: "f1",
        component: "TextField",
        label: "Secret",
        secret: true,
        value: { "@path": "/draft/a" },
      },
    ];

    // 1. R1001 / R1002b / R1003: ambiguous UNAVAILABLE ordering after a newer confirmed watch
    //    patch triggers non-replacing revalidation so a real lock hides A's draft instead of
    //    leaving it visible.
    for (const kind of ["preflight", "hydrate", "action_emit"] as const) {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("A");
      fake.agent.upsert(ID, { components: twoFieldForm });
      fake.seedTyped(ID, { "/draft/a": "A-secret" });
      const gate = deferred();
      let reads = 0;
      let emits = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            if (kind === "preflight" && op === "a2ui.typed_get" && ++reads === 2) {
              await gate.wait;
            }
            if (kind === "hydrate" && op === "a2ui.typed_get" && ++reads === 2) {
              await gate.wait;
            }
            if (kind === "action_emit" && op === "a2ui.action_emit" && ++emits === 1) {
              await gate.wait;
            }
            return fake.transport.call(op, input);
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      expect(mirror.draft(ID)).toEqual({ a: "A-secret" });
      if (kind === "preflight" || kind === "action_emit") {
        expect(mirror.emitAction(ID, sendA("A-secret"))).toBe(true);
      } else {
        fake.agent.upsert(ID, { components: twoFieldForm });
      }
      await flush();
      // Same-turn watch patch confirms while the earlier RPC is still in flight.
      fake.agent.patch(ID, [{ path: "/state/tick", value: 1 }]);
      await flush();
      fake.setOwner("B");
      fake.setLocked(true);
      gate.release();
      await flush();
      expect(mirror.draft(ID)).toBeUndefined();
      mirror.dispose();
    }

    // 2. R1004 / R1005 / R1006: same-turn `invalidateAccount()` bumping `surfaceGen` while
    //    keeping `(turn, turnSessionId)` does not drop held preflight or `action_emit`
    //    owner-change / lock signals.
    for (const mode of ["preflight_owner", "preflight_lock", "action_owner"] as const) {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("A");
      fake.agent.upsert(ID, { components: twoFieldForm });
      fake.seedTyped(ID, { "/draft/a": "A-secret" });
      const gate = deferred();
      let reads = 0;
      let emits = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            if (
              (mode === "preflight_owner" || mode === "preflight_lock") &&
              op === "a2ui.typed_get" &&
              ++reads === 2
            ) {
              await gate.wait;
            }
            if (mode === "action_owner" && op === "a2ui.action_emit" && ++emits === 1) {
              await gate.wait;
            }
            return fake.transport.call(op, input);
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      expect(mirror.emitAction(ID, sendA("A-secret"))).toBe(true);
      await flush();
      // Same-turn revalidation bumps `surfaceGen` while preserving `(turn, turnSessionId)`.
      mirror.invalidateAccount();
      await flush();
      expect(mirror.draft(ID)).toEqual({ a: "A-secret" });
      fake.setOwner("B");
      if (mode === "preflight_lock") {
        fake.setLocked(true);
      } else {
        fake.seedTyped(ID, { "/draft/a": "B-clean" });
      }
      gate.release();
      await flush();
      if (mode === "preflight_lock") {
        expect(mirror.draft(ID)).toBeUndefined();
      } else {
        expect(mirror.draft(ID)).toEqual({ a: "B-clean" });
      }
      mirror.dispose();
    }

    // 3. R1008: lock-sweep peer read racing a brief unlock sets `recheckAfterResolve` and re-reads
    //    fresh instead of painting stale B text under locked C.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("A");
      fake.agent.upsert(ID, { components: twoFieldForm });
      fake.agent.upsert("panel_2", { components: twoFieldForm });
      fake.agent.upsert("panel_3", { components: twoFieldForm });
      fake.seedTyped(ID, { "/draft/a": "A1" });
      fake.seedTyped("panel_2", { "/draft/a": "A2" });
      fake.seedTyped("panel_3", { "/draft/a": "A3" });
      const p2Reply = deferred();
      const p1Exec = deferred();
      let p2Reads = 0;
      let p1Reads = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const sid = (input as { surface_id?: string }).surface_id;
            if (op === "a2ui.typed_get" && sid === "panel_2" && ++p2Reads === 2) {
              fake.setLocked(false);
              const res = await fake.transport.call(op, input);
              fake.setOwner("C");
              fake.setLocked(true);
              await p2Reply.wait;
              return res;
            }
            if (op === "a2ui.typed_get" && sid === ID && ++p1Reads === 2) {
              await p1Exec.wait;
            }
            return fake.transport.call(op, input);
          },
        },
        { report: vi.fn(), onPaint: vi.fn() },
      );
      mirror.start();
      await flush();
      fake.setOwner("B");
      fake.seedTyped("panel_2", { "/draft/a": "B-secret" });
      fake.setLocked(true);
      fake.agent.patch("panel_3", [{ path: "/state/x", value: 1 }]);
      await flush();
      p1Exec.release();
      await flush();
      p2Reply.release();
      await flush();
      expect(mirror.draft("panel_2")).toBeUndefined();
      expect(mirror.draft(ID)).toBeUndefined();
      expect(mirror.draft("panel_3")).toBeUndefined();
      mirror.dispose();
    }

    // 4. R1018: equal-revision recreated watch opening for a different owner replaces components
    //    (including `secret: true`) and `/state` cleanly instead of leaving stale A state.
    {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("A");
      fake.agent.upsert(ID, { components: twoFieldForm });
      fake.agent.patch(ID, [{ path: "/state/item", value: 1 }]);
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
      mirror.start();
      await flush();
      expect(mirror.store.getState().surfaces[ID]?.revision).toBe(2);
      mirror.start()();
      fake.agent.remove(ID);
      fake.setOwner("B");
      fake.agent.upsert(ID, { components: secretForm });
      fake.agent.patch(ID, [{ path: "/state/recreated", value: true }]);
      mirror.start();
      await flush();
      expect(mirror.store.getState().surfaces[ID]?.state).toEqual({ recreated: true });
      mirror.rememberDraft(ID, { a: "top-secret-password" });
      expect(await mirror.flushTyped(ID)).toBe(true);
      expect(fake.peekTyped(ID)).toBeNull();
      mirror.dispose();
    }
  });

  it.each<[string, (fake: MemoryA2uiTransport, first: boolean) => void, object]>([
    [
      "who drew it",
      (fake, first) => {
        const origin = { told_by: "agent", agent: first ? "Sedge" : "Rush" } as const;
        fake.agent.upsert(ID, { components: COMPONENTS, origin });
      },
      { origin: { told_by: "agent", agent: "Rush" } },
    ],
    [
      "that a saved state says so",
      (fake, first) => {
        const origin = { told_by: "agent", agent: "Sedge" } as const;
        fake.agent.upsert(ID, { components: COMPONENTS, origin, fromSaved: !first });
      },
      { fromSaved: true },
    ],
    [
      "that nobody hears of it",
      (fake, first) => {
        fake.agent.upsert(ID, { components: COMPONENTS });
        if (first) fake.agent.upsert(ID, { components: COMPONENTS });
        else fake.agent.adopt(ID);
      },
      { unheard: true },
    ],
  ])("takes a panel drawn anew meanwhile for another where only this differs: %s", async (_, draw, says) => {
    const fake = createMemoryA2uiTransport();
    draw(fake, true);
    const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
    const stop = mirror.start();
    await flush();
    const before = mirror.store.getState().surfaces[ID];
    stop();
    fake.agent.remove(ID);
    draw(fake, false);
    mirror.start();
    await flush();
    const after = mirror.store.getState().surfaces[ID];
    expect(after?.revision).toBe(before?.revision);
    expect(before).not.toMatchObject(says);
    expect(after).toMatchObject(says);
    mirror.dispose();
  });
});
