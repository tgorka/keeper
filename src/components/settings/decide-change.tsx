/**
 * `Approve` and `Reject` of one proposed change, on the Changes stone and in Settings alike (all-in-river story 4.5). They hear a
 * press only on the whole card, once that has stood still for its moment (`standing-still.ts`), and send what stood on it.
 */
import { type MouseEvent, type RefObject, useState } from "react";
import { Button } from "@/components/ui/button";
import type { WireProposalVm } from "@/lib/ipc/client";
import { useStandsStill } from "@/lib/standing-still";
import {
  canApprove,
  canReject,
  type Decision,
  decideChange,
  keyOf,
  useProposedChanges,
} from "@/lib/stores/proposed-changes";
import { cn } from "@/lib/utils";

interface DecideChangeProps {
  proposal: WireProposalVm;
  /** The whole card: what the person reads. */
  card: RefObject<HTMLElement | null>;
  /** It is decided. Not called while the answer may still land. */
  onDecided?(decision: Decision): void;
}

export function DecideChange({ proposal, card, onDecided }: DecideChangeProps) {
  const key = keyOf(proposal);
  const sending = useProposedChanges((state) => state.sending);
  const decided = useProposedChanges((state) => state.decided[key]);
  const [refused, setRefused] = useState<string | null>(null);
  // Everything the person reads there: another text, another revision, wants another look.
  const still = useStandsStill(card, JSON.stringify([key, proposal.status, proposal.operations]));

  const decide = async (decision: Decision, event: MouseEvent) => {
    if (!still.counts(event.nativeEvent)) return;
    setRefused(null);
    const sentence = await decideChange(proposal, decision);
    if (sentence === null) onDecided?.(decision);
    else setRefused(sentence);
  };

  const button = (decision: Decision, label: string, can: boolean) => {
    const isOff = !can || sending !== null || decided !== undefined;
    return (
      <Button
        type="button"
        variant={decision === "approve" ? "default" : "outline"}
        disabled={isOff}
        // Not ready yet: it says so by its look and keeps its place and the focus.
        aria-disabled={!isOff && !still.ready ? true : undefined}
        className={cn(!isOff && !still.ready && "cursor-default opacity-50")}
        onClick={(event) => void decide(decision, event)}
      >
        {label}
      </Button>
    );
  };

  const pending = decided?.pending ?? null;
  return (
    <div className="flex flex-col gap-2">
      <div className="flex items-center gap-2 pt-1">
        {button("approve", "Approve", canApprove(proposal))}
        {button("reject", "Reject", canReject(proposal))}
      </div>
      {pending !== null ? (
        <p role="status" className="text-muted-foreground text-sm">
          {pending}
        </p>
      ) : refused !== null ? (
        <p role="alert" className="text-destructive text-sm">
          {refused}
        </p>
      ) : null}
    </div>
  );
}
