/**
 * Back and Forward at the head of the breadcrumb (epic-journey-places, E06-REQ-06): always there, so
 * the path never shifts, and disabled when there is nowhere to go. Rendered right before
 * `Breadcrumb`, the two are one pill (`visit-controls.css`). What an arrow unfolds into stands beside it
 * once it is here (`ways-back.tsx`); its room is kept.
 */
import "./visit-controls.css";
import { ArrowLeft, ArrowRight, type LucideIcon } from "lucide-react";
import type { ReactNode } from "react";
import type { Way } from "./visits";

export interface VisitControlsProps {
  /** What Back returns to, by name; `null` when there is nothing behind. */
  back: string | null;
  forward: string | null;
  onBack(): void;
  onForward(): void;
  /** What stands beside the arrow of that way. */
  unfold?(way: Way): ReactNode;
}

export function VisitControls({ back, forward, onBack, onForward, unfold }: VisitControlsProps) {
  return (
    // biome-ignore lint/a11y/useSemanticElements: two buttons that belong together, not a form's fieldset.
    <div role="group" aria-label="Back and Forward" className="journey-visits">
      <VisitStep label="Back" to={back} keys="Alt+ArrowLeft [" icon={ArrowLeft} onStep={onBack}>
        {unfold?.("back")}
      </VisitStep>
      <VisitStep
        label="Forward"
        to={forward}
        keys="Alt+ArrowRight ]"
        icon={ArrowRight}
        onStep={onForward}
      >
        {unfold?.("forward")}
      </VisitStep>
    </div>
  );
}

function VisitStep(props: {
  label: string;
  to: string | null;
  keys: string;
  icon: LucideIcon;
  onStep(): void;
  children: ReactNode;
}) {
  const { label, to, keys, icon: Icon, onStep, children } = props;
  const name = to === null ? label : `${label} to ${to}`;
  return (
    <span className="journey-visit-way">
      <button
        type="button"
        className="journey-visit"
        aria-label={name}
        aria-keyshortcuts={keys}
        title={name}
        disabled={to === null}
        onClick={onStep}
      >
        <Icon className="size-4" aria-hidden />
      </button>
      {children}
    </span>
  );
}
