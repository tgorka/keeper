/** Longest stretch of work between two breaths, in milliseconds: well inside one frame. */
const SLICE_MS = 5;
/** A window that is never idle still gets its thumbnails, a slice at a time. */
const IDLE_TIMEOUT_MS = 400;

/** Resolves when the window has nothing better to do. */
export function idle(): Promise<void> {
  return new Promise((resolve) => {
    if (typeof requestIdleCallback === "function") {
      requestIdleCallback(() => resolve(), { timeout: IDLE_TIMEOUT_MS });
    } else {
      setTimeout(resolve, 16);
    }
  });
}

/** Cuts long work into slices; throws the signal's reason once nobody wants the result. */
export interface Pace {
  breathe(): Promise<void>;
}

export function pace(signal: AbortSignal, rest: () => Promise<void> = idle): Pace {
  let since = performance.now();
  return {
    async breathe() {
      if (performance.now() - since < SLICE_MS) {
        return;
      }
      await rest();
      signal.throwIfAborted();
      since = performance.now();
    },
  };
}
