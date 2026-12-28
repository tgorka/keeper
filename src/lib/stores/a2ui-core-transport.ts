/**
 * The {@link A2uiTransport} over keeper's Core API (KD/AD-2): `CoreClient.call` for one `a2ui.*`
 * operation as the person, and `CoreClient.watch("a2ui.state_watch")` for every surface's batches.
 * The shell decides nothing; neither does this: it orders what arrives and keeps the seam's
 * promises.
 *
 * The opening boundary is the stream's own (KD/AD-9): one full batch per live surface, then one
 * `opening_complete` event, which the client hands to `onOpeningComplete`. `onOpened` fires once,
 * at the first boundary, so the mirror shows no surface as ready before it. Nothing reaches
 * `onBatch` after the unsubscribe, and an unsubscribe before the start runs starts nothing.
 *
 * A start that fails — the runtime refuses the watch, or the stream ends before its opening (no
 * store: the module's `UNAVAILABLE`) — is logged here (`logFailure("a2ui.subscribe")`), since nobody
 * awaits it, ends the subscription and calls `onFailed`. A stream the store cut off for falling
 * behind (`RESOURCE_EXHAUSTED` `fell_behind`) is watched again, once: the new opening's full batches
 * reach the mirror as ordinary batches and its revision rules resync. A second such end before any
 * event, or any other end, stops the subscription (logged).
 *
 * This module imports no `@a2ui/*`: only `src/components/a2ui/**` may (A2UI/AD-13).
 */
import { toast } from "sonner";
import {
  type CoreCallId,
  type CoreClient,
  type CoreError,
  type CoreInput,
  type CoreOutput,
  type CoreWatch,
  coreClient,
} from "@/lib/core";
import { logFailure } from "@/lib/failure";
import { A2UI_STORE_FAILED_REASON, isA2uiCallError } from "@/lib/ipc/a2ui-call-error";
import type { A2uiCalls, A2uiTransport } from "@/lib/stores/a2ui-transport";

/** The reason a follower the store cut off for lagging ends with (`keeper-a2ui`'s `FELL_BEHIND`). */
export const A2UI_FELL_BEHIND_REASON = "fell_behind";

/** Whether every `T` is a `U`. */
type Assignable<T, U> = [T] extends [U] ? true : false;

/**
 * The A2UI calls whose hand-written types (`a2ui-transport.ts`) disagree with the catalogue's
 * generated ones: an input that is not the operation's input, or an output the hand-written type
 * does not accept. `never` while they agree.
 */
type A2uiCallsDrift = {
  [K in keyof A2uiCalls]: K extends CoreCallId
    ? Assignable<A2uiCalls[K]["input"], CoreInput<K>> extends true
      ? Assignable<CoreOutput<K>, A2uiCalls[K]["output"]> extends true
        ? never
        : K
      : K
    : K;
}[keyof A2uiCalls];

/**
 * Compile-time: `true` only while {@link A2uiCallsDrift} is `never`, so a catalogue change that
 * drifts from `A2uiCalls` fails `tsc` here, naming the operation, instead of hiding behind the
 * call's cast below.
 */
export const A2UI_CALLS_AGREE: [A2uiCallsDrift] extends [never] ? true : A2uiCallsDrift = true;

/** Said once a window, whose person sees no agent's panel then: the store is a newer keeper's, or damaged (D-125). */
export const A2UI_STORE_FAILED =
  "Agents' panels could not be opened on this device. Everything else in keeper works.";

/** The stream ended before its opening, with no error of its own. */
function endedEarly(): Error {
  return new Error("the surfaces stream ended before its opening");
}

/** The transport over `client` (the document's, read when used, unless a test hands one). */
export function createCoreA2uiTransport(client: () => CoreClient = coreClient): A2uiTransport {
  return {
    call<K extends keyof A2uiCalls>(
      operation: K,
      input: A2uiCalls[K]["input"],
    ): Promise<A2uiCalls[K]["output"]> {
      // `A2UI_CALLS_AGREE` holds each call's types to the catalogue's; TypeScript cannot carry
      // that across the generic `K`, so the call names it.
      const id = operation as K & CoreCallId;
      return client().call(id, input as CoreInput<typeof id>) as Promise<A2uiCalls[K]["output"]>;
    },
    subscribe(onBatch, onOpened, onFailed, onOpeningComplete) {
      let live = true;
      let opened = false;
      let current: CoreWatch | null = null;
      let watchSeq = 0;
      /** A `fell_behind` end was watched again, and no event has come since. */
      let rewatched = false;

      const fail = (error: unknown) => {
        logFailure("a2ui.subscribe")(error);
        if (isA2uiCallError(error) && error.reason === A2UI_STORE_FAILED_REASON) {
          toast.error(A2UI_STORE_FAILED, { id: "a2ui-store-failed" });
        }
        const failed = live && !opened;
        live = false;
        current?.stop();
        // Nothing more comes of this subscription: no batch, and no opening if none came.
        if (failed) {
          onFailed?.(error);
        }
      };

      const onEnd = (error: CoreError | null) => {
        if (!live) {
          return;
        }
        if (error?.reason === A2UI_FELL_BEHIND_REASON && !rewatched) {
          logFailure("a2ui.subscribe")(error);
          rewatched = true;
          start();
          return;
        }
        fail(error ?? endedEarly());
      };

      const start = () => {
        const mySeq = ++watchSeq;
        let watchOpened = false;
        const watch = client().watch(
          "a2ui.state_watch",
          {},
          {
            onEvent: (batch) => {
              if (!live || mySeq !== watchSeq) {
                return;
              }
              rewatched = false;
              onBatch(batch, { opening: !watchOpened, openingId: mySeq });
            },
            onOpeningComplete: () => {
              if (!live || mySeq !== watchSeq || watchOpened) {
                return;
              }
              watchOpened = true;
              rewatched = false;
              onOpeningComplete?.(mySeq);
              if (!opened) {
                opened = true;
                onOpened?.();
              }
            },
            onEnd: (error) => {
              if (mySeq === watchSeq) {
                onEnd(error);
              }
            },
          },
        );
        current = watch;
        watch.started.catch((error: unknown) => {
          if (live && mySeq === watchSeq) {
            fail(error);
          }
        });
      };

      // Through a promise, so a start that throws is a failure logged above, never a throw into the
      // caller's render. An unsubscribe before the microtask runs starts nothing.
      void Promise.resolve().then(() => {
        if (!live) {
          return;
        }
        try {
          start();
        } catch (error: unknown) {
          fail(error);
        }
      });
      return () => {
        live = false;
        current?.stop();
      };
    },
  };
}
