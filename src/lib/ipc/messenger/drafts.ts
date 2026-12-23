/**
 * The drafts other programs left for the person (D-52; Companion E05 S5): the three operations
 * keeper's main window may dispatch, of which the messages window has the two that read. What a program calls, `messages.draft`, is refused
 * to every window. Each rejects with the `CoreError` (`reason: "drafts_unavailable"`) and its sentence
 * while drafts are not built.
 */
import { coreClient } from "@/lib/core";
import type { MessagesDraftsVm } from "@/lib/ipc/gen/MessagesDraftsVm";
import type { MessagesSettledVm } from "@/lib/ipc/gen/MessagesSettledVm";
import type { MessagesStep } from "@/lib/ipc/gen/MessagesStep";

/** Every draft that waits, oldest first, and the list's revision. */
export async function waitingDrafts(): Promise<MessagesDraftsVm> {
  return await coreClient().call("messages.drafts", {});
}

/** The same, once the list's revision is another than `revision`: a long poll. */
export async function nextDrafts(revision: number): Promise<MessagesDraftsVm> {
  return await coreClient().call("messages.next", { revision });
}

/**
 * Record what the person did with a draft. It sends nothing. `sending` answers a `hold` on the draft,
 * and `sent` and `failed` say which hold they end: one that is over ends nothing.
 */
export async function settleDraft(
  draft: string,
  step: MessagesStep,
  hold?: string,
): Promise<MessagesSettledVm> {
  const input = hold === undefined ? { draft, step } : { draft, step, hold };
  const { revision, hold: given = null } = await coreClient().call("messages.settle", input);
  return { revision, hold: given };
}
