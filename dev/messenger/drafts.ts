/** Other programs' drafts in the browser rig (Companion E05 S5): the person's three operations. */
import type { CoreError } from "@/lib/ipc/gen/CoreError";
import type { Unbuilt } from "./shape";

export const unbuilt: readonly Unbuilt[] = [
  {
    rust: "keeper-messages-api/src/lib.rs",
    sentence: "Drafts from other programs are not available in this build of keeper.",
    // It has operations and no command of its own.
    commands: [],
    // The line above the composer: the drafts, and whether one names this room.
    window: ["core_call", "rooms_at"],
  },
];

const saySo = (): Promise<never> =>
  Promise.reject({
    code: "UNAVAILABLE",
    reason: "drafts_unavailable",
    message: unbuilt[0].sentence,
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
  "messages.drafts": saySo,
  "messages.next": saySo,
  "messages.settle": saySo,
};
