/**
 * The {@link A2uiTransport} over the shell's two commands (A2UI/AD-12, E03.1b): `a2ui_call` for one
 * `a2ui.*` operation as the person, and `a2ui_subscribe` for every surface's batches over one
 * `Channel`. The shell decides nothing; neither does this: it orders what arrives and keeps the
 * seam's promises.
 *
 * The opening boundary: `a2ui_subscribe` sends one full batch per live surface before it answers
 * with their count `n`. A batch can still reach the channel before the answer does, so every batch
 * is buffered until the answer, then handed on in arrival order; `onOpened` fires once, right after
 * the `n`-th (at once when `n` is 0). Nothing reaches `onBatch` after the unsubscribe, and an
 * unsubscribe before the start runs starts nothing. A start that fails is logged here
 * (`logFailure("a2ui.subscribe")`), since nobody awaits it, ends the subscription and calls
 * `onFailed`.
 *
 * This module imports no `@a2ui/*`: only `src/components/a2ui/**` may (A2UI/AD-13).
 */
import { logFailure } from "@/lib/failure";
import { a2uiCall, a2uiSubscribe } from "@/lib/ipc/client";
import type { A2uiBatchVm } from "@/lib/ipc/gen/A2uiBatchVm";
import type { A2uiCalls, A2uiTransport } from "@/lib/stores/a2ui-transport";

/** The two shell calls the transport is written over; injected by its tests. */
export interface A2uiTauriIpc {
  a2uiCall(operation: string, input: unknown): Promise<unknown>;
  a2uiSubscribe(onBatch: (batch: A2uiBatchVm) => void): Promise<number>;
}

/** The shell's, read when called rather than at import, so a module that mocks the client loads. */
const SHELL: A2uiTauriIpc = {
  a2uiCall: (operation, input) => a2uiCall(operation, input),
  a2uiSubscribe: (onBatch) => a2uiSubscribe(onBatch),
};

export function createTauriA2uiTransport(ipc: A2uiTauriIpc = SHELL): A2uiTransport {
  return {
    call<K extends keyof A2uiCalls>(
      operation: K,
      input: A2uiCalls[K]["input"],
    ): Promise<A2uiCalls[K]["output"]> {
      // The shell answers the operation's output as the store wrote it (`op.rs`).
      return ipc.a2uiCall(operation, input) as Promise<A2uiCalls[K]["output"]>;
    },
    subscribe(onBatch, onOpened, onFailed) {
      let live = true;
      let opening: number | null = null;
      let delivered = 0;
      const early: A2uiBatchVm[] = [];
      const deliver = (batch: A2uiBatchVm) => {
        if (!live) {
          return;
        }
        onBatch(batch);
        delivered += 1;
        if (delivered === opening) {
          onOpened?.();
        }
      };
      const onChannel = (batch: A2uiBatchVm) => {
        if (!live) {
          return;
        }
        if (opening === null) {
          early.push(batch);
        } else {
          deliver(batch);
        }
      };
      // Through a promise, so a start that throws is a rejection logged below, never a throw into
      // the caller's render. An unsubscribe before the microtask runs starts nothing: the shell
      // keeps one subscription per process, and a new one would end the live one's forwarder.
      void Promise.resolve()
        .then(() => (live ? ipc.a2uiSubscribe(onChannel) : null))
        .then((count) => {
          if (count === null) {
            return;
          }
          if (!live) {
            return;
          }
          opening = count;
          if (count === 0) {
            onOpened?.();
          }
          for (const batch of early.splice(0)) {
            deliver(batch);
          }
        })
        .catch((error: unknown) => {
          logFailure("a2ui.subscribe")(error);
          // Nothing more comes of this start: no batch, no opening.
          const failed = live;
          live = false;
          early.length = 0;
          if (failed) {
            onFailed?.(error);
          }
        });
      return () => {
        live = false;
        early.length = 0;
      };
    },
  };
}
