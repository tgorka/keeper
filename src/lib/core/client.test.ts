import { describe, expect, expectTypeOf, it, vi } from "vitest";
import {
  type CoreClient,
  type CoreFrame,
  type CoreTransport,
  createCoreClient,
  isCoreError,
  openingCount,
} from "./client";
import type { CoreOperations } from "./gen/operations";

/** A transport whose one watch the test drives by hand. */
function transport() {
  let onFrame: (frame: CoreFrame) => void = () => undefined;
  let answer: (id: number) => void = () => undefined;
  let refuse: (error: unknown) => void = () => undefined;
  const fake: CoreTransport = {
    call: vi.fn(async () => ({ version: "1", build: "b", snapshot_digest: "d" })),
    watch: vi.fn(
      (_operation: string, _input: unknown, frames: (frame: CoreFrame) => void) =>
        new Promise<number>((resolve, reject) => {
          onFrame = frames;
          answer = resolve;
          refuse = reject;
        }),
    ),
    cancel: vi.fn(async () => undefined),
    describe: vi.fn(async () => ({
      appVersion: "1",
      catalogueDigest: "d",
      moduleDigests: {},
      operations: [],
    })),
  };
  return {
    fake,
    send: (frame: CoreFrame) => onFrame(frame),
    answer: (id: number) => answer(id),
    refuse: (error: unknown) => refuse(error),
  };
}

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

describe("CoreClient (KD/AD-2, E01-REQ-07)", () => {
  it("calls through the transport and types the answer as the operation's output", async () => {
    const { fake } = transport();
    const client = createCoreClient(fake);
    const version = await client.call("app.version", {});
    expectTypeOf(version).toEqualTypeOf<CoreOperations["app.version"]["output"]>();
    expectTypeOf(version.snapshot_digest).toEqualTypeOf<string>();
    expect(fake.call).toHaveBeenCalledWith("app.version", {});
    expect(version.snapshot_digest).toBe("d");
  });

  it("refuses an unknown operation, and a stream called, at compile time", () => {
    const client: CoreClient = createCoreClient(transport().fake);
    const never = (): void => {
      // @ts-expect-error -- no such operation
      void client.call("nope.nothing", {});
      // @ts-expect-error -- a stream is followed, never called
      void client.call("a2ui.state_watch", {});
      // @ts-expect-error -- a query is called, never followed
      client.watch("app.version", {}, { onEvent: () => undefined });
    };
    expect(typeof never).toBe("function");
  });

  it("hands events to onEvent, the boundary to onOpeningComplete and the end to onEnd", async () => {
    const driven = transport();
    const seen: string[] = [];
    const watch = createCoreClient(driven.fake).watch(
      "a2ui.state_watch",
      {},
      {
        onEvent: (batch) => seen.push(`event ${batch.surfaceId}`),
        onOpeningComplete: (count) => seen.push(`opening ${count}`),
        onEnd: (error) => seen.push(`end ${error?.reason ?? "none"}`),
      },
    );
    await flush();
    expect(driven.fake.watch).toHaveBeenCalledWith("a2ui.state_watch", {}, expect.any(Function));
    driven.send({
      type: "event",
      seq: 1,
      output: { surfaceId: "triage_1", revision: 1, messages: [] },
    });
    driven.answer(3);
    await watch.started;
    driven.send({ type: "event", seq: 2, output: { opening_complete: { count: 1 } } });
    driven.send({
      type: "end",
      error: { code: "RESOURCE_EXHAUSTED", reason: "fell_behind", message: "", retryable: true },
    });
    driven.send({
      type: "event",
      seq: 3,
      output: { surfaceId: "late", revision: 2, messages: [] },
    });
    expect(seen).toEqual(["event triage_1", "opening 1", "end fell_behind"]);
    watch.stop();
    expect(driven.fake.cancel).not.toHaveBeenCalled();
  });

  it("stops: cancels the watch by its id, and nothing reaches a handler after", async () => {
    const driven = transport();
    const onEvent = vi.fn();
    const watch = createCoreClient(driven.fake).watch("a2ui.state_watch", {}, { onEvent });
    await flush();
    driven.answer(5);
    await watch.started;
    watch.stop();
    driven.send({ type: "event", seq: 1, output: {} });
    expect(onEvent).not.toHaveBeenCalled();
    expect(driven.fake.cancel).toHaveBeenCalledWith(5);
  });

  it("cancels a watch stopped while it starts, and starts none stopped before", async () => {
    const driven = transport();
    const starting = createCoreClient(driven.fake).watch(
      "a2ui.state_watch",
      {},
      { onEvent: vi.fn() },
    );
    await flush();
    starting.stop();
    driven.answer(9);
    await starting.started;
    expect(driven.fake.cancel).toHaveBeenCalledWith(9);

    const never = transport();
    createCoreClient(never.fake).watch("a2ui.state_watch", {}, { onEvent: vi.fn() }).stop();
    await flush();
    expect(never.fake.watch).not.toHaveBeenCalled();
  });

  it("rejects started with the runtime's refusal", async () => {
    const driven = transport();
    const watch = createCoreClient(driven.fake).watch("a2ui.state_watch", {}, { onEvent: vi.fn() });
    await flush();
    const refusal = {
      code: "NOT_FOUND",
      reason: "unknown_operation",
      message: "no such operation, domain or entity",
      retryable: false,
    };
    driven.refuse(refusal);
    await expect(watch.started).rejects.toBe(refusal);
    expect(isCoreError(refusal)).toBe(true);
  });

  it("reads the opening boundary and nothing else as one", async () => {
    expect(openingCount({ opening_complete: { count: 3 } })).toBe(3);
    expect(openingCount({ opening_complete: { count: 0 } })).toBe(0);
    for (const other of [
      { surfaceId: "a", revision: 1, messages: [] },
      { opening_complete: { count: 1 }, revision: 2 },
      { opening_complete: { count: -1 } },
      { opening_complete: { count: 1, extra: true } },
      { opening_complete: 1 },
      "opening_complete",
      null,
      [],
    ]) {
      expect(openingCount(other)).toBeNull();
    }
    expect(isCoreError({ code: "x", reason: "y", message: "z" })).toBe(false);
    await expect(createCoreClient(transport().fake).describe()).resolves.toEqual({
      appVersion: "1",
      catalogueDigest: "d",
      moduleDigests: {},
      operations: [],
    });
  });
});
