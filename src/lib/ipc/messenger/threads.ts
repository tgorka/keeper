/** A room's threads (D-52; Companion E05 S3). */
import { Channel } from "@tauri-apps/api/core";
import { invoke, type TimelineBatch } from "@/lib/ipc/client";
import type { ThreadViewVm } from "@/lib/ipc/gen/ThreadViewVm";

/**
 * Open a view of the thread of the message view `view` draws under `rootKey` — its first message, one
 * of its answers, or one nobody answered yet — or of the thread keeper calls `rootKey`. Answers the
 * new view, which every act in the thread names, and what keeper calls the thread. Its batches arrive
 * as a room's do, and `unsubscribeTimeline` closes it.
 */
export async function subscribeThread(
  accountId: string,
  roomId: string,
  view: number,
  rootKey: string,
  onBatch: (batch: TimelineBatch) => void,
): Promise<ThreadViewVm> {
  const channel = new Channel<TimelineBatch>();
  // Before the call: a batch sent to a channel nobody hears is lost.
  channel.onmessage = onBatch;
  return await invoke<ThreadViewVm>("thread_subscribe", {
    accountId,
    roomId,
    view,
    rootKey,
    channel,
  });
}
