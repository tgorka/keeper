/**
 * Where the keeper web extension's port to keeper stands, for the page's state line: a mirror of
 * the native-port transport's {@link NativeState} (INV-9: it holds nothing of record).
 */
import type { NativeState } from "@/lib/core/native-transport";

/** The connection's state, as React reads it (`useSyncExternalStore`). */
export interface Connection {
  state(): NativeState;
  subscribe(listener: () => void): () => void;
}

/** A {@link Connection} and the `onState` the transport reports into. */
export function createConnection(
  initial: NativeState = { status: "idle", hello: null, error: null },
): { connection: Connection; onState: (state: NativeState) => void } {
  let current = initial;
  const listeners = new Set<() => void>();
  return {
    connection: {
      state: () => current,
      subscribe(listener) {
        listeners.add(listener);
        return () => {
          listeners.delete(listener);
        };
      },
    },
    onState(state) {
      current = state;
      for (const listener of [...listeners]) {
        listener();
      }
    },
  };
}
