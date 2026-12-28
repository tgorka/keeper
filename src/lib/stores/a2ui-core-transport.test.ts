import { describe, expect, it, vi } from "vitest";

const logged = vi.hoisted(() => [] as { source: string; raw: unknown }[]);

vi.mock("@/lib/failure", () => ({
  logFailure: (source: string) => (raw: unknown) => {
    logged.push({ source, raw });
  },
}));

import { toast } from "sonner";
import { type CoreFrame, type CoreTransport, createCoreClient } from "@/lib/core";
import type { A2uiBatchVm } from "@/lib/ipc/gen/A2uiBatchVm";
import { A2UI_STORE_FAILED, createCoreA2uiTransport } from "./a2ui-core-transport";
import { createA2uiMirror } from "./a2ui-mirror";

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

function batch(surfaceId: string, revision: number): A2uiBatchVm {
  return {
    surfaceId,
    revision,
    messages: [{ version: "1.0", deleteSurface: { surfaceId } }],
  };
}

/**
 * A Core API whose watch the test drives by hand: the frames of each watch started, its start's
 * answer, and the cancels; a real `CoreClient` over it.
 */
function core() {
  const watches: {
    operation: string;
    send: (frame: CoreFrame) => void;
    answer: (id: number) => void;
    refuse: (error: unknown) => void;
  }[] = [];
  let seq = 0;
  const transport: CoreTransport = {
    call: vi.fn(async () => ({ surface_id: "triage_1" })),
    watch: vi.fn(
      (operation: string, _input: unknown, onFrame: (frame: CoreFrame) => void) =>
        new Promise<number>((resolve, reject) => {
          watches.push({ operation, send: onFrame, answer: resolve, refuse: reject });
        }),
    ),
    cancel: vi.fn(async () => undefined),
    describe: vi.fn(),
  };
  const client = createCoreClient(transport);
  const last = () => {
    const watch = watches[watches.length - 1];
    if (watch === undefined) {
      throw new Error("no watch started");
    }
    return watch;
  };
  return {
    transport,
    client: () => client,
    watches,
    event: (output: unknown) => {
      seq += 1;
      last().send({ type: "event", seq, output });
    },
    boundary: (count: number) => {
      seq += 1;
      last().send({ type: "event", seq, output: { opening_complete: { count } } });
    },
    end: (error?: { code: string; reason: string; message: string; retryable: boolean }) =>
      last().send(error === undefined ? { type: "end" } : { type: "end", error }),
    answer: (id: number) => last().answer(id),
    refuse: (error: unknown) => last().refuse(error),
  };
}

const FELL_BEHIND = {
  code: "RESOURCE_EXHAUSTED",
  reason: "fell_behind",
  message: "the subscriber fell behind; open the stream again",
  retryable: true,
};

describe("the A2UI transport over the Core API (E01-REQ-08, E01-REQ-18)", () => {
  it("delivers the opening's batches, sent before the start answers too, and opens only at the boundary", async () => {
    const fake = core();
    const order: string[] = [];
    createCoreA2uiTransport(fake.client).subscribe(
      (sent) => order.push(`${sent.surfaceId}@${sent.revision}`),
      () => order.push("opened"),
    );
    await flush();
    expect(fake.watches.map((watch) => watch.operation)).toEqual(["a2ui.state_watch"]);
    fake.event(batch("triage_1", 3));
    fake.event(batch("orders_1", 1));
    fake.answer(7);
    await flush();
    expect(order).toEqual(["triage_1@3", "orders_1@1"]);
    fake.boundary(2);
    fake.event(batch("triage_1", 4));
    expect(order).toEqual(["triage_1@3", "orders_1@1", "opened", "triage_1@4"]);

    // E01-REQ-18: a mirror over it shows nothing as ready before the boundary.
    const other = core();
    const mirror = createA2uiMirror(createCoreA2uiTransport(other.client));
    mirror.start();
    await flush();
    other.event(batch("triage_1", 1));
    other.answer(8);
    await flush();
    expect(mirror.store.getState().opened).toBe(false);
    other.boundary(1);
    expect(mirror.store.getState().opened).toBe(true);
    mirror.dispose();
  });

  it("watches again once after falling behind: the new opening resyncs and opens nothing twice", async () => {
    logged.length = 0;
    const fake = core();
    const order: string[] = [];
    createCoreA2uiTransport(fake.client).subscribe(
      (sent) => order.push(`${sent.surfaceId}@${sent.revision}`),
      () => order.push("opened"),
    );
    await flush();
    fake.answer(1);
    fake.event(batch("triage_1", 3));
    fake.boundary(1);
    fake.end(FELL_BEHIND);
    await flush();
    expect(fake.watches).toHaveLength(2);
    fake.answer(2);
    fake.event(batch("triage_1", 9));
    fake.boundary(1);
    expect(order).toEqual(["triage_1@3", "opened", "triage_1@9"]);
    expect(logged.map((entry) => entry.source)).toEqual(["a2ui.subscribe"]);
    // Events came since: a fall is watched again; a second fall before any event ends it.
    fake.end(FELL_BEHIND);
    await flush();
    expect(fake.watches).toHaveLength(3);
    fake.end(FELL_BEHIND);
    await flush();
    fake.answer(3);
    await flush();
    expect(fake.watches).toHaveLength(3);
    expect(fake.transport.cancel).toHaveBeenCalledWith(3);
    fake.event(batch("triage_1", 10));
    expect(order).toEqual(["triage_1@3", "opened", "triage_1@9"]);
  });

  it("opens at once on an empty opening, exactly once", async () => {
    const fake = core();
    const onOpened = vi.fn();
    const onBatch = vi.fn();
    createCoreA2uiTransport(fake.client).subscribe(onBatch, onOpened);
    await flush();
    fake.answer(1);
    fake.boundary(0);
    expect(onOpened).toHaveBeenCalledTimes(1);
    fake.event(batch("triage_1", 1));
    fake.boundary(0);
    expect(onBatch).toHaveBeenCalledTimes(1);
    expect(onOpened).toHaveBeenCalledTimes(1);
  });

  it("delivers nothing after the unsubscribe, never opens, and cancels the watch", async () => {
    const fake = core();
    const onBatch = vi.fn();
    const onOpened = vi.fn();
    const stop = createCoreA2uiTransport(fake.client).subscribe(onBatch, onOpened);
    await flush();
    fake.answer(4);
    await flush();
    stop();
    fake.event(batch("triage_1", 1));
    fake.boundary(1);
    expect(onBatch).not.toHaveBeenCalled();
    expect(onOpened).not.toHaveBeenCalled();
    expect(fake.transport.cancel).toHaveBeenCalledWith(4);
  });

  it("logs a refused start under a2ui.subscribe and delivers nothing", async () => {
    logged.length = 0;
    const fake = core();
    const onBatch = vi.fn();
    const onOpened = vi.fn();
    createCoreA2uiTransport(fake.client).subscribe(onBatch, onOpened);
    await flush();
    const refusal = {
      code: "UNAVAILABLE",
      reason: "a2ui_unavailable",
      message: "no",
      retryable: false,
    };
    fake.refuse(refusal);
    await flush();
    expect(logged).toEqual([{ source: "a2ui.subscribe", raw: refusal }]);
    expect(onBatch).not.toHaveBeenCalled();
    expect(onOpened).not.toHaveBeenCalled();
  });

  it("never starts a watch it was asked to stop before the start ran", async () => {
    const fake = core();
    const stop = createCoreA2uiTransport(fake.client).subscribe(vi.fn(), vi.fn());
    stop();
    await flush();
    expect(fake.transport.watch).not.toHaveBeenCalled();
  });

  it("ends a stream that ends before its opening: onFailed once, and a later frame is dropped", async () => {
    logged.length = 0;
    const fake = core();
    const onBatch = vi.fn();
    const onFailed = vi.fn();
    createCoreA2uiTransport(fake.client).subscribe(onBatch, vi.fn(), onFailed);
    await flush();
    fake.answer(1);
    const failed = {
      code: "UNAVAILABLE",
      reason: "a2ui_store_failed",
      message: "no store",
      retryable: false,
    };
    fake.end(failed);
    await flush();
    fake.event(batch("triage_1", 2));
    expect(onFailed).toHaveBeenCalledTimes(1);
    expect(onFailed).toHaveBeenCalledWith(failed);
    expect(onBatch).not.toHaveBeenCalled();
    expect(logged).toEqual([{ source: "a2ui.subscribe", raw: failed }]);
  });

  it("tells the person in one sentence that the store did not open, and of no other end", async () => {
    const told = vi.spyOn(toast, "error").mockReturnValue("told");
    const refused = (reason: string) => ({
      code: "UNAVAILABLE",
      reason,
      message: "Rust's words",
      retryable: false,
    });
    for (const reason of ["a2ui_unavailable", "a2ui_store_failed"]) {
      const fake = core();
      createCoreA2uiTransport(fake.client).subscribe(vi.fn(), vi.fn());
      await flush();
      fake.refuse(refused(reason));
      await flush();
    }
    expect(told.mock.calls.map(([sentence]) => sentence)).toEqual([A2UI_STORE_FAILED]);
    told.mockRestore();
  });

  it("logs a start that throws instead of throwing into the caller", async () => {
    logged.length = 0;
    const throwing = () => {
      throw new Error("no shell");
    };
    const onFailed = vi.fn();
    expect(() =>
      createCoreA2uiTransport(throwing).subscribe(vi.fn(), vi.fn(), onFailed),
    ).not.toThrow();
    await flush();
    expect(logged).toEqual([{ source: "a2ui.subscribe", raw: expect.any(Error) }]);
    expect(onFailed).toHaveBeenCalledTimes(1);
  });

  it("forwards a call to the Core API with its operation and input, and its answer back", async () => {
    const fake = core();
    const answer = await createCoreA2uiTransport(fake.client).call("a2ui.surface_delete", {
      surface_id: "triage_1",
    });
    expect(fake.transport.call).toHaveBeenCalledWith("a2ui.surface_delete", {
      surface_id: "triage_1",
    });
    expect(answer).toEqual({ surface_id: "triage_1" });
  });

  it("propagates per-watch opening status across automatic fell_behind reconnects so equal-revision owner switches replace drafts", async () => {
    logged.length = 0;
    const fake = core();
    const surfaceId = "reconnect_form";
    const components = [
      { id: "root", component: "Column", children: ["first"] },
      { id: "first", component: "TextField", label: "First", value: { "@path": "/draft/a" } },
    ];
    let turn = 1;
    vi.mocked(fake.transport.call).mockImplementation(async () => ({
      surface_id: surfaceId,
      typed: { "/draft/a": turn === 1 ? "alpha-only" : "beta-saved" },
      turn,
    }));
    const openingBatch = (batchTurn: number): A2uiBatchVm => ({
      surfaceId,
      revision: 1,
      turn: batchTurn,
      messages: [
        { version: "1.0", createSurface: { surfaceId, catalogId: "keeper:a2ui/v1" } },
        { version: "1.0", updateComponents: { surfaceId, components } },
        { version: "1.0", updateDataModel: { surfaceId, path: "/state", value: {} } },
      ],
    });

    const mirror = createA2uiMirror(createCoreA2uiTransport(fake.client), { report: vi.fn() });
    mirror.start();
    await flush();
    fake.answer(1);
    fake.event(openingBatch(1));
    fake.boundary(1);
    await flush();
    expect(mirror.draft(surfaceId)).toEqual({ a: "alpha-only" });

    fake.end(FELL_BEHIND);
    await flush();
    expect(fake.watches).toHaveLength(2);
    turn = 2;
    fake.answer(2);
    fake.event(openingBatch(2));
    fake.boundary(1);
    await flush();
    expect(mirror.draft(surfaceId)).toEqual({ a: "beta-saved" });
    mirror.dispose();
  });

  it("reconciles panels omitted from an automatic fell_behind reconnect while keeping onOpened strictly one-shot and superseding turnless rewatches (R714, R715, R728)", async () => {
    logged.length = 0;
    const fake = core();
    const surfaceId = "omitted_form";
    const components = [
      { id: "root", component: "Column", children: ["first"] },
      { id: "first", component: "TextField", label: "First", value: { "@path": "/draft/a" } },
    ];
    const definitionBatch = (turn?: number): A2uiBatchVm => ({
      surfaceId,
      revision: 1,
      ...(turn === undefined ? {} : { turn }),
      messages: [
        { version: "1.0", createSurface: { surfaceId, catalogId: "keeper:a2ui/v1" } },
        { version: "1.0", updateComponents: { surfaceId, components } },
        { version: "1.0", updateDataModel: { surfaceId, path: "/state", value: {} } },
      ],
    });

    // 1. Empty automatic reconnect hides private draft of omitted surface.
    vi.mocked(fake.transport.call).mockImplementation(async () => ({
      surface_id: surfaceId,
      typed: { "/draft/a": "alpha-only" },
      turn: 1,
    }));
    const mirror = createA2uiMirror(createCoreA2uiTransport(fake.client), { report: vi.fn() });
    mirror.start();
    await flush();
    fake.answer(1);
    fake.event(definitionBatch(1));
    fake.boundary(1);
    await flush();
    expect(mirror.draft(surfaceId)).toEqual({ a: "alpha-only" });

    fake.end(FELL_BEHIND);
    await flush();
    fake.answer(2);
    fake.boundary(0);
    await flush();
    expect(mirror.draft(surfaceId)).toBeUndefined();
    mirror.dispose();

    // 2. Turnless locked rewatch followed by authoritative same-turn rewatch supersedes delayed locked rejection.
    const fake2 = core();
    let releaseLocked!: () => void;
    const lockedGate = new Promise<void>((resolve) => {
      releaseLocked = resolve;
    });
    let locked = false;
    vi.mocked(fake2.transport.call).mockImplementation(async () => {
      if (locked) {
        await lockedGate;
        throw Object.assign(new Error("locked"), {
          code: "UNAVAILABLE",
          reason: "locked",
          retryable: true,
        });
      }
      return { surface_id: surfaceId, typed: { "/draft/a": "old" }, turn: 1 };
    });
    const mirror2 = createA2uiMirror(createCoreA2uiTransport(fake2.client), { report: vi.fn() });
    mirror2.start();
    await flush();
    fake2.answer(1);
    fake2.event(definitionBatch(1));
    fake2.boundary(1);
    await flush();
    mirror2.rememberDraft(surfaceId, { a: "new" });

    fake2.end(FELL_BEHIND);
    await flush();
    locked = true;
    fake2.answer(2);
    fake2.event(definitionBatch());
    fake2.boundary(1);
    await flush();

    fake2.end(FELL_BEHIND);
    await flush();
    locked = false;
    fake2.answer(3);
    fake2.event(definitionBatch(1));
    fake2.boundary(1);
    await flush();

    releaseLocked();
    await flush();
    expect(mirror2.draft(surfaceId)).toEqual({ a: "new" });
    mirror2.dispose();
  });
});
