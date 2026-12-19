/**
 * How an `a2ui.*` operation refuses (A2UI/AD-12, KD/AD-2): the Core API's own error shape
 * (`CoreError`), which `client.ts`'s `invoke` passes through unchanged and the A2UI stores read.
 * Here, beside the client, so the A2UI stores keep their one import of it.
 */
import { isCoreError } from "@/lib/core/error";
import type { CoreError } from "@/lib/ipc/gen/CoreError";

/** The store's reason for a surface it does not hold: Dismiss treats only this `NOT_FOUND` as gone. */
export const A2UI_UNKNOWN_SURFACE_REASON = "a2ui_unknown_surface";

/**
 * A refused or failed `a2ui.*` call, as the Core API answers it: the runtime's code (`NOT_FOUND`,
 * …), the module's reason, its detail and whether the same call may succeed later. Not an
 * `IpcError`: a gone surface (`NOT_FOUND`) must be told from a failure.
 */
export type A2uiCallError = CoreError;

/** Whether a rejection is the Core API's {@link A2uiCallError}. */
export const isA2uiCallError: (value: unknown) => value is A2uiCallError = isCoreError;
