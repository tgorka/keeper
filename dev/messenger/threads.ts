/**
 * A room's threads in the browser rig (Companion E05 S3): every message begins a thread with two
 * answers, and older ones that a first page could not read when the page is opened with
 * `?thread=failed`. The rig sends nothing, so nothing arrives in it.
 */
import type { TimelineBatch, TimelineItemVm } from "@/lib/ipc/client";
import type { ThreadViewVm } from "@/lib/ipc/gen/ThreadViewVm";
import type { Handlers } from "./shape";

/** Views of threads, apart from the ids the rig's rooms count up from one. */
let nextView = 90_000;
const names = new Map<string, string>();

function said(
  key: string,
  sender: string,
  senderDisplayName: string,
  body: string,
  minutesAgo: number,
): TimelineItemVm {
  return {
    kind: "message",
    key,
    sender,
    senderDisplayName,
    body,
    timestamp: Date.now() - minutesAgo * 60_000,
    isOwn: sender === "@harness:example.org",
    sendState: null,
    isEdited: false,
    reply: null,
    reactions: [],
    media: null,
    readers: [],
  };
}

function openThread(payload: Record<string, unknown>): ThreadViewVm {
  const channel = payload.channel as { onmessage?: (batch: TimelineBatch) => void };
  const view = nextView++;
  const root = `${payload.roomId} ${payload.rootKey}`;
  const name = names.get(root) ?? `thread-${names.size}`;
  names.set(root, name);
  const failed = new URLSearchParams(window.location.search).get("thread") === "failed";
  channel.onmessage?.({
    ops: [
      {
        op: "reset",
        items: [
          said(`v${view}-0`, "@marta:example.org", "Marta", "See you on Friday", 15),
          said(`v${view}-1`, "@tola:example.org", "Tola Grey", "I'll bring the maps", 12),
          said(`v${view}-2`, "@harness:example.org", "Harness", "And I the tea", 9),
        ],
      },
    ],
    pagination: failed ? { state: "failed", hitStart: false } : { state: "idle", hitStart: true },
  });
  return { view, thread: name };
}

export const threadHandlers: Handlers = { thread_subscribe: openThread };
