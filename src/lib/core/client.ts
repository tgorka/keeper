/**
 * `CoreClient`: the one TypeScript client of keeper's Core API (KD/AD-2). The Core API is the
 * operation catalogue; this client calls an operation, follows a stream and reads the live
 * description, typed from the catalogue's own schemas (`./gen/operations.ts`, generated from
 * `catalogue/modules/*.json` by `bun run gen:core-types`).
 *
 * The client holds no state of record (INV-9): a call answers what the runtime answers, a watch
 * hands on what the runtime streams. Where the runtime runs is the transport's business: the shell's
 * `core_*` commands today (`./tauri-transport.ts`), a native-messaging port later (KD/AD-6).
 *
 * A stream's opening boundary (KD/AD-9: an event whose output is `{"opening_complete":{"count":n}}`,
 * after the opening set of a stream that has one) reaches `onOpeningComplete(n)`, never `onEvent`.
 */
import { logFailure } from "@/lib/failure";
import type { CoreDescriptionVm } from "@/lib/ipc/gen/CoreDescriptionVm";
import type { CoreError } from "@/lib/ipc/gen/CoreError";
import type { CoreFrame } from "@/lib/ipc/gen/CoreFrame";
import type { CoreOperations } from "./gen/operations";

export { isCoreError } from "./error";
export type { CoreDescriptionVm, CoreError, CoreFrame, CoreOperations };

/** Every operation id of the catalogue. */
export type CoreOperationId = keyof CoreOperations;

/** The operations answered once: queries and commands. */
export type CoreCallId = {
  [K in CoreOperationId]: CoreOperations[K]["kind"] extends "stream" ? never : K;
}[CoreOperationId];

/** The operations followed: streams. */
export type CoreStreamId = {
  [K in CoreOperationId]: CoreOperations[K]["kind"] extends "stream" ? K : never;
}[CoreOperationId];

/** An operation's input, as its schema declares it. */
export type CoreInput<K extends CoreOperationId> = CoreOperations[K]["input"];

/** An operation's output (a stream's: one event's), as its schema declares it. */
export type CoreOutput<K extends CoreOperationId> = CoreOperations[K]["output"];

/** The reserved key of a stream's opening boundary (`keeper_runtime_api::OPENING_COMPLETE`). */
export const OPENING_COMPLETE = "opening_complete";

/**
 * The count a stream event carries when it is the opening boundary, else `null`: an object whose one
 * key is {@link OPENING_COMPLETE}, holding `{count: n}` (as Rust's `opening_count` reads it).
 */
export function openingCount(output: unknown): number | null {
  if (typeof output !== "object" || output === null || Array.isArray(output)) {
    return null;
  }
  const keys = Object.keys(output);
  if (keys.length !== 1 || keys[0] !== OPENING_COMPLETE) {
    return null;
  }
  const inner = (output as Record<string, unknown>)[OPENING_COMPLETE];
  if (typeof inner !== "object" || inner === null || Array.isArray(inner)) {
    return null;
  }
  const innerKeys = Object.keys(inner);
  const count = (inner as Record<string, unknown>).count;
  return innerKeys.length === 1 &&
    typeof count === "number" &&
    Number.isInteger(count) &&
    count >= 0
    ? count
    : null;
}

/** What a channel to the runtime does; untyped, the client types it. */
export interface CoreTransport {
  /** One call; rejects with a {@link CoreError}. */
  call(operation: string, input: unknown): Promise<unknown>;
  /**
   * Follow a stream: every frame reaches `onFrame`, which is armed before the start, so frames the
   * runtime sends before the start answers are not lost. Resolves with the watch's id; rejects with
   * a {@link CoreError} when the runtime refuses to start it.
   */
  watch(operation: string, input: unknown, onFrame: (frame: CoreFrame) => void): Promise<number>;
  /** End watch `watch`; an unknown or ended id is a no-op. */
  cancel(watch: number): Promise<void>;
  /** The live runtime's version, catalogue digest and operations. */
  describe(): Promise<CoreDescriptionVm>;
}

/** Where a watch's frames go. */
export interface CoreWatchHandlers<T> {
  /** One event of the stream (never the opening boundary). */
  onEvent(output: T): void;
  /** The stream's opening boundary: `count` events of the opening came before it. */
  onOpeningComplete?(count: number): void;
  /** The stream ended: with the error it ended with, or `null` when it simply finished. */
  onEnd?(error: CoreError | null): void;
}

/** A running watch. */
export interface CoreWatch {
  /**
   * Settles once the start has: resolves when the runtime follows the stream, rejects with what it
   * answered when it refused (unknown operation, not a stream, …). Never settles for a watch stopped
   * before its start ran, which starts nothing.
   */
  readonly started: Promise<void>;
  /** End the watch: no handler is called after it, however late a frame arrives. */
  stop(): void;
}

/** The Core API, typed from the catalogue. */
export interface CoreClient {
  /** Call a query or a command; rejects with a {@link CoreError}. */
  call<K extends CoreCallId>(operation: K, input: CoreInput<K>): Promise<CoreOutput<K>>;
  /**
   * Follow a stream. Returns at once; the start runs on a later microtask, so a watch stopped before
   * it starts nothing.
   */
  watch<K extends CoreStreamId>(
    operation: K,
    input: CoreInput<K>,
    handlers: CoreWatchHandlers<CoreOutput<K>>,
  ): CoreWatch;
  /** The live runtime's description. */
  describe(): Promise<CoreDescriptionVm>;
}

/** A {@link CoreClient} over `transport`. */
export function createCoreClient(transport: CoreTransport): CoreClient {
  return {
    async call(operation, input) {
      // The runtime answers the operation's output as its schema declares it.
      return (await transport.call(operation, input)) as CoreOutput<typeof operation>;
    },
    watch(operation, input, handlers) {
      let live = true;
      let id: number | null = null;
      const onFrame = (frame: CoreFrame) => {
        if (!live) {
          return;
        }
        if (frame.type === "event") {
          const count = openingCount(frame.output);
          if (count === null) {
            handlers.onEvent(frame.output as CoreOutput<typeof operation>);
          } else {
            handlers.onOpeningComplete?.(count);
          }
          return;
        }
        live = false;
        handlers.onEnd?.(frame.error ?? null);
      };
      const started = new Promise<void>((resolve, reject) => {
        // Through a promise, so a start that throws is a rejection, never a throw into the caller.
        void Promise.resolve()
          .then(() => (live ? transport.watch(operation, input, onFrame) : null))
          .then(
            (watchId) => {
              if (watchId === null) {
                return;
              }
              id = watchId;
              if (!live) {
                // Stopped while starting, or already ended: the runtime forgets an ended watch,
                // so a cancel is a no-op there.
                void transport.cancel(watchId).catch(logFailure("core.cancel"));
              }
              resolve();
            },
            (error: unknown) => {
              live = false;
              reject(error);
            },
          );
      });
      return {
        started,
        stop() {
          const wasLive = live;
          live = false;
          if (wasLive && id !== null) {
            void transport.cancel(id).catch(logFailure("core.cancel"));
          }
        },
      };
    },
    describe() {
      return transport.describe();
    },
  };
}
