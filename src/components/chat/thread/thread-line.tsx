/**
 * What a message in a room says of its thread (D-52; Companion E05 S3): under the message a thread
 * begins with, how many answered, who last and when; under an answer, that it is in one. Either opens
 * the thread. The words come from Rust's own count, and nothing here counts.
 */
import { MessagesSquare } from "lucide-react";
import { formatRoomTimestamp } from "@/lib/format-time";
import type { ThreadVm } from "@/lib/ipc/gen/ThreadVm";
import { cn } from "@/lib/utils";

/** What the mark on an answer says. */
export const IN_A_THREAD = "In a thread";

/** `3 replies · last from Ben · 14:02`, or as much of it as keeper knows. */
export function threadWords(thread: Extract<ThreadVm, { kind: "begins" }>): string {
  const { answers, last } = thread;
  const parts = [answers === 1 ? "1 reply" : `${answers} replies`];
  if (last !== null) {
    parts.push(`last from ${last.senderDisplayName ?? last.sender}`);
    const when = formatRoomTimestamp(last.timestamp);
    if (when !== "") {
      parts.push(when);
    }
  }
  return parts.join(" · ");
}

export function ThreadLine({ thread, onOpen }: { thread: ThreadVm; onOpen: () => void }) {
  return (
    <button
      type="button"
      onClick={onOpen}
      className={cn(
        "mt-1 flex max-w-full items-center gap-1.5 rounded-sm px-1 text-left text-muted-foreground text-xs",
        "underline-offset-2 hover:text-foreground hover:underline",
        "outline-none focus-visible:ring-2 focus-visible:ring-ring pointer-coarse:min-h-11",
      )}
    >
      <MessagesSquare aria-hidden="true" className="size-3.5 shrink-0" />
      <span className="figures truncate">
        {thread.kind === "begins" ? threadWords(thread) : IN_A_THREAD}
      </span>
    </button>
  );
}
