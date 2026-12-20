/**
 * The Core API's error guard, apart from the client so `@/lib/ipc/client` (whose `invoke` passes a
 * `CoreError` through) imports nothing else of `@/lib/core`.
 */
import type { CoreError } from "@/lib/ipc/gen/CoreError";

/** Whether a rejection is the Core API's {@link CoreError}: the code, reason, detail and retry. */
export function isCoreError(value: unknown): value is CoreError {
  if (typeof value !== "object" || value === null) {
    return false;
  }
  const candidate = value as Record<string, unknown>;
  return (
    typeof candidate.code === "string" &&
    typeof candidate.reason === "string" &&
    typeof candidate.message === "string" &&
    typeof candidate.retryable === "boolean"
  );
}
