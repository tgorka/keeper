/**
 * The Journey pager beside the right bank (EXPERIENCE.md › Component patterns; E02-REQ-14): how much
 * of the bank is drawn, previous and next, and Reveal for what priority hides.
 */
import { ChevronDown, ChevronUp } from "lucide-react";
import type { GraphRiverBankVm } from "@/lib/core/gen/operations";
import { pagerCopy } from "./layout";

const BAR_BUTTON =
  "inline-flex items-center gap-1 rounded-md border border-border bg-card px-2 py-1 text-xs text-foreground hover:bg-secondary focus-visible:outline-2 focus-visible:outline-ring disabled:cursor-not-allowed disabled:text-muted-foreground";

export interface PagerProps {
  bank: GraphRiverBankVm;
  revealed: boolean;
  onTurn(delta: 1 | -1): void;
  onReveal(): void;
}

/** "1–4 of 11 collections" / "7 hidden by priority", previous and next, and Reveal. */
export function Pager({ bank, revealed, onTurn, onReveal }: PagerProps) {
  const copy = pagerCopy(bank);
  return (
    <div className="journey-bank-pager-inner flex items-center gap-2" data-testid="journey-pager">
      <button
        type="button"
        className={BAR_BUTTON}
        aria-label="Previous collections"
        disabled={!copy.canPrevious}
        onClick={() => onTurn(-1)}
      >
        <ChevronUp className="size-3.5" aria-hidden />
      </button>
      <p className="text-center text-xs leading-tight" aria-live="polite">
        <span className="block font-semibold text-foreground">{copy.range}</span>
        {copy.hidden !== null && <span className="block text-muted-foreground">{copy.hidden}</span>}
      </p>
      <button
        type="button"
        className={BAR_BUTTON}
        aria-label="Next collections"
        disabled={!copy.canNext}
        onClick={() => onTurn(1)}
      >
        <ChevronDown className="size-3.5" aria-hidden />
      </button>
      {!revealed && copy.belowPriority > 0 && (
        <button type="button" className={BAR_BUTTON} onClick={onReveal}>
          Reveal
        </button>
      )}
    </div>
  );
}
