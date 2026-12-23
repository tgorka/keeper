/** A room's threads (D-52; Companion E05 S3). */
import { subscribe, type TimelineBatch } from "@/lib/ipc/client";

/**
 * Open a view of the thread of the message view `view` draws under `rootKey` — its first message, one
 * of its answers, or one nobody answered yet — or of the thread keeper calls `rootKey`. Answers the
 * new view, which every act in the thread names. Its batches arrive as a room's do, the first with
 * what keeper calls the thread, and `unsubscribeTimeline` closes it.
 */
export async function subscribeThread(
  accountId: string,
  roomId: string,
  view: number,
  rootKey: string,
  onBatch: (batch: TimelineBatch) => void,
): Promise<number> {
  return await subscribe<TimelineBatch>("thread_subscribe", onBatch, {
    accountId,
    roomId,
    view,
    rootKey,
  });
}
