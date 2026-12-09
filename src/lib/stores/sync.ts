/**
 * Shared IPC error message extractor.
 *
 * Kept at this path because surfaces across the app import
 * {@link syncErrorMessage} from here.
 */

/** Last-resort message when a rejection carries no readable one. */
export const SYNC_UNKNOWN_ERROR = "Sync failed for an unknown reason.";

/**
 * The human message carried by an {@link IpcError} rejection, or the honest
 * fallback.
 */
export function syncErrorMessage(raw: unknown, fallback: string = SYNC_UNKNOWN_ERROR): string {
  if (typeof raw === "object" && raw !== null && "message" in raw) {
    const { message } = raw as { message: unknown };
    if (typeof message === "string" && message.trim() !== "") {
      return message;
    }
  }
  return fallback;
}
