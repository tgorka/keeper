/**
 * `Approve` and `Reject` of one proposed change, on the Changes stone and in Settings alike (all-in-river story 4.5). They hear a
 * press only on a card that has stood still in sight for its moment, `Approve` only once all of it was (`standing-still.ts`), and
 * send what stood on it. What came of an answer is said here, in keeper's plain words.
 */
import { type MouseEvent, type RefObject, useMemo, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import type { WireProposalVm } from "@/lib/ipc/client";
import { useStandsStill } from "@/lib/standing-still";
import {
  ANOTHER_SENDING,
  type Came,
  canApprove,
  canReject,
  type Decision,
  decideChange,
  isAnswered,
  keyOf,
  NO_NEWS,
  NOT_CONFIRMED,
  SENDING,
  useProposedChanges,
} from "@/lib/stores/proposed-changes";
import { cn } from "@/lib/utils";

/** To whoever presses `Approve` on a card longer than what shows of it: the next part to read has just come into sight. */
export const READ_FIRST = "Read the rest first.";
export const DECIDED: Readonly<Record<Decision, string>> = {
  approve: "You approved this change.",
  reject: "You rejected this change.",
};

interface DecideChangeProps {
  proposal: WireProposalVm;
  /** The whole card: what the person reads. This stands in it directly, under all that is to be read. */
  card: RefObject<HTMLElement | null>;
  /** What came of the answer, also when the person went elsewhere meanwhile. */
  onAnswer?(decision: Decision, came: NonNullable<Came>): void;
}

export function DecideChange({ proposal, card, onAnswer }: DecideChangeProps) {
  const key = keyOf(proposal);
  const sending = useProposedChanges((state) => state.sending);
  const decided = useProposedChanges((state) => state.decided[key]);
  const refused = useProposedChanges((state) => state.refused[key]);
  const isTold = useProposedChanges((state) => isAnswered(proposal, state));
  const buttons = useRef<HTMLDivElement>(null);
  // Whatever of it changes, the person wants another look: each member of it is somewhere on the card.
  const says = useMemo(() => JSON.stringify(proposal), [proposal]);
  // How often somebody pressed before they had read it all: resets if the card's text changes in place.
  const [early, setEarly] = useState(() => ({ says, times: 0 }));
  const earlyTimes = early.says === says ? early.times : 0;
  const still = useStandsStill(card, buttons, says);

  const decide = async (decision: Decision, event: MouseEvent) => {
    if (sending !== null || isTold) return;
    const heard = still.hears(event.nativeEvent, decision === "approve");
    if (heard === "rest") {
      setEarly((prev) => ({ says, times: (prev.says === says ? prev.times : 0) + 1 }));
    }
    if (heard !== "counts") return;
    const came = await decideChange(proposal, decision);
    if (came !== null) onAnswer?.(decision, came);
  };

  const button = (decision: Decision, label: string, can: boolean) => {
    // Not now: it says so by its look and keeps its place and the focus, which a button that is off loses.
    const isIdle =
      sending !== null || isTold || !still.ready || (decision === "approve" && !still.whole);
    return (
      <Button
        type="button"
        variant={decision === "approve" ? "default" : "outline"}
        disabled={!can}
        aria-disabled={can && isIdle ? true : undefined}
        className={cn(can && isIdle && "cursor-default opacity-50")}
        onClick={(event) => void decide(decision, event)}
      >
        {label}
      </Button>
    );
  };

  const told =
    sending !== null
      ? sending.key === key
        ? SENDING
        : ANOTHER_SENDING
      : decided === undefined
        ? null
        : { yes: DECIDED[decided.decision], coming: NOT_CONFIRMED, silent: NO_NEWS }[
            decided.confirmed
          ];
  return (
    <>
      <div ref={buttons} className="flex items-center gap-2 pt-1">
        {button("approve", "Approve", canApprove(proposal))}
        {button("reject", "Reject", canReject(proposal))}
      </div>
      {earlyTimes > 0 && !still.whole && (
        <p
          key={earlyTimes}
          role="alert"
          data-over-card=""
          className="sticky bottom-0 rounded-md border border-border bg-popover px-3 py-1.5 text-popover-foreground text-sm"
        >
          {READ_FIRST}
        </p>
      )}
      {/* Always there: a region is heard only when it stood before its words came. */}
      <p role="status" className="text-muted-foreground text-sm empty:hidden">
        {told}
      </p>
      {refused !== undefined && (
        <p role="alert" className="text-destructive text-sm">
          {refused}
        </p>
      )}
    </>
  );
}
