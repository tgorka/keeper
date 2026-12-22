/** Other programs' drafts in the browser rig (Companion E05 S5): the person's three operations. */
import type { CoreError } from "@/lib/ipc/gen/CoreError";

const unbuilt = (): Promise<never> =>
  Promise.reject({
    code: "UNAVAILABLE",
    reason: "drafts_unavailable",
    message: "Drafts from other programs are not available in this build of keeper.",
    retryable: false,
  } satisfies CoreError);

/** A program's own operation is refused to every window (`window_gate::admit_effect`). */
const refused = (): Promise<never> =>
  Promise.reject({
    code: "REFUSED",
    reason: "core_window_refused",
    message: "this window does not reach keeper's Core API",
    retryable: false,
  } satisfies CoreError);

export const draftOperations: Record<string, (input: unknown) => Promise<unknown>> = {
  "messages.draft": refused,
  "messages.drafts": unbuilt,
  "messages.next": unbuilt,
  "messages.settle": unbuilt,
};
