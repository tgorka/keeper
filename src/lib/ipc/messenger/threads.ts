/** A room's threads (D-52; Companion E05 S3). */
import { subscribe, type TimelineBatch } from "@/lib/ipc/client";

/**
 * Open a view of the thread that begins at the message view `view` draws under `rootKey`, and answer
 * the new view: what every act in the thread names. Its batches arrive as a room's do, and
 * `unsubscribeTimeline` closes it. Rejects with the `IpcError` envelope (`code: "unsupported"`) and
 * its sentence while threads are not built.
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
