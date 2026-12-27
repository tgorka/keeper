/**
 * Shared lightweight conversation-state sign and accessible words (story 3.4, A3-REQ-06).
 *
 * Extracted from `sidebar/row.tsx` so desktop Inspector surfaces (`NodeConversations`) reuse the
 * exact same status glyphs and accessible labels without importing the sidebar tree.
 */
import {
  Archive,
  Circle,
  CircleCheck,
  CircleHelp,
  CircleX,
  Loader,
  type LucideIcon,
  Moon,
  TriangleAlert,
} from "lucide-react";
import { asOf, says } from "@/lib/companion-rows";
import type { ThreadNeeds } from "@/lib/ipc/gen/ThreadNeeds";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import type { ThreadState } from "@/lib/ipc/gen/ThreadState";
import { plain } from "@/lib/people/people";
import { cn } from "@/lib/utils";

/** Each state by a shape of its own; the colour only helps. */
export const STATE_SIGN: Record<ThreadState, { icon: LucideIcon; ink: string; word: string }> = {
  needs_you: { icon: TriangleAlert, ink: "text-held", word: "Needs you" },
  working: { icon: Loader, ink: "text-bridge-healthy", word: "Working" },
  failed: { icon: CircleX, ink: "text-destructive", word: "Failed" },
  snoozed: { icon: Moon, ink: "text-muted-foreground", word: "Snoozed" },
  idle: { icon: Circle, ink: "text-muted-foreground", word: "Idle" },
  settled: { icon: CircleCheck, ink: "text-muted-foreground", word: "Settled" },
  archived: { icon: Archive, ink: "text-muted-foreground", word: "Archived" },
};

export const STATE_WORD = (state: ThreadState): string => STATE_SIGN[state].word;

export function StateSign({
  row,
  className,
}: {
  row: { state: ThreadState; needs: ThreadNeeds | null };
  className?: string;
}) {
  const { icon, ink } = STATE_SIGN[row.state];
  const Icon = row.state === "needs_you" && row.needs === "question" ? CircleHelp : icon;
  return (
    <Icon
      aria-hidden="true"
      className={cn("size-3.5 shrink-0", row.state === "idle" && "size-2.5 mx-0.5", ink, className)}
    />
  );
}

/** Accessible state words from a minimal live status (`state` + `needs`). */
export function liveStateWords(row: { state: ThreadState; needs: ThreadNeeds | null }): string {
  if (row.state === "needs_you") {
    return row.needs === "approval"
      ? "Needs your approval"
      : row.needs === "question"
        ? "Asks you a question"
        : "Needs you";
  }
  return STATE_WORD(row.state);
}

/**
 * A row's state in words: the companion's, with what the error or the snooze says, and from when it is
 * where its machine does not answer for it.
 */
export const stateWords = (row: ThreadRowVm, now: number): string =>
  [plain(says(row, now) ?? STATE_WORD(row.state)), asOf(row, now)].filter(Boolean).join(", ");
