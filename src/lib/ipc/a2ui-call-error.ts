/**
 * How the shell's `a2ui_call` refuses (A2UI/AD-12, E03.1b): its own error shape, which
 * `client.ts`'s `invoke` passes through unchanged and the A2UI stores read. Here, beside the
 * client, so `lib/ipc` imports no store.
 */

/** The store's reason for a surface it does not hold: Dismiss treats only this `NOT_FOUND` as gone. */
export const A2UI_UNKNOWN_SURFACE_REASON = "a2ui_unknown_surface";

/**
 * A refused or failed `a2ui_call`, as the shell answers it: the runtime's code (`NOT_FOUND`, …), the
 * module's reason, its detail and whether the same call may succeed later. Not an `IpcError`: a
 * gone surface (`NOT_FOUND`) must be told from a failure.
 */
export interface A2uiCallError {
  code: string;
  reason: string;
  message: string;
  retryable: boolean;
}

/** Whether a rejection is the shell's {@link A2uiCallError}. */
export function isA2uiCallError(value: unknown): value is A2uiCallError {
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
