/**
 * What a message in a room says of its thread (D-53; Companion E05 S3): under the message a thread
 * begins with, how many answered, who last and when; under an answer, that it is in one. Either opens
 * the thread. The words come from Rust's own count, and nothing here counts.
 */
import { MessagesSquare } from "lucide-react";
import { formatRoomTimestamp } from "@/lib/format-time";
import type { ThreadVm } from "@/lib/ipc/gen/ThreadVm";
import { cn } from "@/lib/utils";

/** What the mark on an answer says. */
export const IN_A_THREAD = "In a thread";

/**
 * `3 replies · last from Ben · 14:02`, or as much of it as keeper knows. The name is somebody else's
 * text beside facts of keeper's: isolated, so that no direction mark in it turns those around.
 */
function Answers({ thread }: { thread: Extract<ThreadVm, { kind: "begins" }> }) {
  const { answers, last } = thread;
  const when = last === null ? "" : formatRoomTimestamp(last.timestamp);
  return (
    <>
      {answers === 1 ? "1 reply" : `${answers} replies`}
      {last !== null && (
        <>
          {" · last from "}
          <bdi>{last.senderDisplayName ?? last.sender}</bdi>
        </>
      )}
      {when !== "" && ` · ${when}`}
    </>
  );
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
      <span className="truncate">
        {thread.kind === "begins" ? <Answers thread={thread} /> : IN_A_THREAD}
      </span>
    </button>
  );
}
