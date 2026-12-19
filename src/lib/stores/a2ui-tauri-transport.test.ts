import { describe, expect, it, vi } from "vitest";

const logged = vi.hoisted(() => [] as { source: string; raw: unknown }[]);

vi.mock("@/lib/failure", () => ({
  logFailure: (source: string) => (raw: unknown) => {
    logged.push({ source, raw });
  },
}));

import type { A2uiBatchVm } from "@/lib/ipc/gen/A2uiBatchVm";
import { type A2uiTauriIpc, createTauriA2uiTransport } from "./a2ui-tauri-transport";

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

function batch(surfaceId: string, revision: number): A2uiBatchVm {
  return {
    surfaceId,
    revision,
    messages: [{ version: "1.0", deleteSurface: { surfaceId } }],
  };
}

/** A shell whose subscribe answer the test releases by hand, with the channel it was handed. */
function shell() {
  let channel: ((batch: A2uiBatchVm) => void) | null = null;
  let answer: (count: number) => void = () => undefined;
  let refuse: (error: unknown) => void = () => undefined;
  const ipc: A2uiTauriIpc = {
    a2uiCall: vi.fn(async () => ({ surface_id: "triage_1" })),
    a2uiSubscribe: vi.fn(
      (onBatch: (batch: A2uiBatchVm) => void) =>
        new Promise<number>((resolve, reject) => {
          channel = onBatch;
          answer = resolve;
          refuse = reject;
        }),
    ),
  };
  return {
    ipc,
    send: (sent: A2uiBatchVm) => channel?.(sent),
    answer: (count: number) => answer(count),
    refuse: (error: unknown) => refuse(error),
  };
}

describe("the shell's A2UI transport (E03-REQ-03)", () => {
  it("buffers batches sent before the answer, then delivers them in order and opens after the n-th", async () => {
    const fake = shell();
    const order: string[] = [];
    createTauriA2uiTransport(fake.ipc).subscribe(
      (sent) => order.push(`${sent.surfaceId}@${sent.revision}`),
      () => order.push("opened"),
    );
    await flush();
    fake.send(batch("triage_1", 3));
    fake.send(batch("orders_1", 1));
    expect(order).toEqual([]);
    fake.answer(2);
    await flush();
    fake.send(batch("triage_1", 4));
    expect(order).toEqual(["triage_1@3", "orders_1@1", "opened", "triage_1@4"]);
  });

  it("opens after the n-th even when some opening batches arrive after the answer", async () => {
    const fake = shell();
    const order: string[] = [];
    createTauriA2uiTransport(fake.ipc).subscribe(
      (sent) => order.push(`${sent.surfaceId}@${sent.revision}`),
      () => order.push("opened"),
    );
    await flush();
    fake.send(batch("triage_1", 3));
    fake.answer(2);
    await flush();
    expect(order).toEqual(["triage_1@3"]);
    fake.send(batch("orders_1", 1));
    fake.send(batch("orders_1", 2));
    expect(order).toEqual(["triage_1@3", "orders_1@1", "opened", "orders_1@2"]);
  });

  it("opens at once on an empty opening, exactly once", async () => {
    const fake = shell();
    const onOpened = vi.fn();
    const onBatch = vi.fn();
    createTauriA2uiTransport(fake.ipc).subscribe(onBatch, onOpened);
    await flush();
    fake.answer(0);
    await flush();
    expect(onOpened).toHaveBeenCalledTimes(1);
    fake.send(batch("triage_1", 1));
    expect(onBatch).toHaveBeenCalledTimes(1);
    expect(onOpened).toHaveBeenCalledTimes(1);
  });

  it("delivers nothing after the unsubscribe, buffered or late, and never opens", async () => {
    const fake = shell();
    const onBatch = vi.fn();
    const onOpened = vi.fn();
    const stop = createTauriA2uiTransport(fake.ipc).subscribe(onBatch, onOpened);
    await flush();
    fake.send(batch("triage_1", 1));
    stop();
    fake.answer(1);
    await flush();
    fake.send(batch("triage_1", 2));
    expect(onBatch).not.toHaveBeenCalled();
    expect(onOpened).not.toHaveBeenCalled();
  });

  it("logs a refused start under a2ui.subscribe and delivers nothing", async () => {
    logged.length = 0;
    const fake = shell();
    const onBatch = vi.fn();
    const onOpened = vi.fn();
    createTauriA2uiTransport(fake.ipc).subscribe(onBatch, onOpened);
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

  it("never starts a subscription it was asked to stop before the start ran (review (Neon) 4)", async () => {
    const fake = shell();
    const stop = createTauriA2uiTransport(fake.ipc).subscribe(vi.fn(), vi.fn());
    stop();
    await flush();
    // The shell keeps one subscription per process: a start here would end the live one's.
    expect(fake.ipc.a2uiSubscribe).not.toHaveBeenCalled();
  });

  it("ends a refused start: onFailed once, and a batch the channel still carries is dropped (review (Neon) 4)", async () => {
    logged.length = 0;
    const fake = shell();
    const onBatch = vi.fn();
    const onFailed = vi.fn();
    createTauriA2uiTransport(fake.ipc).subscribe(onBatch, vi.fn(), onFailed);
    await flush();
    fake.send(batch("triage_1", 1));
    fake.refuse(new Error("no store"));
    await flush();
    fake.send(batch("triage_1", 2));
    expect(onFailed).toHaveBeenCalledTimes(1);
    expect(onBatch).not.toHaveBeenCalled();
  });

  it("logs a start that throws instead of throwing into the caller", async () => {
    logged.length = 0;
    const ipc: A2uiTauriIpc = {
      a2uiCall: vi.fn(),
      a2uiSubscribe: () => {
        throw new Error("no shell");
      },
    };
    expect(() => createTauriA2uiTransport(ipc).subscribe(vi.fn())).not.toThrow();
    await flush();
    expect(logged).toEqual([{ source: "a2ui.subscribe", raw: expect.any(Error) }]);
  });

  it("forwards a call to a2ui_call with its operation and input, and its answer back", async () => {
    const fake = shell();
    const answer = await createTauriA2uiTransport(fake.ipc).call("a2ui.surface_delete", {
      surface_id: "triage_1",
    });
    expect(fake.ipc.a2uiCall).toHaveBeenCalledWith("a2ui.surface_delete", {
      surface_id: "triage_1",
    });
    expect(answer).toEqual({ surface_id: "triage_1" });
  });
});
