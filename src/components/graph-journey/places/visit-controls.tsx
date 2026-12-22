/**
 * Back and Forward at the head of the breadcrumb (epic-journey-places, E06-REQ-06): always there, so
 * the path never shifts, and disabled when there is nowhere to go. Rendered right before
 * `Breadcrumb`, the two are one pill (`visit-controls.css`).
 */
import "./visit-controls.css";
import { ArrowLeft, ArrowRight, type LucideIcon } from "lucide-react";

export interface VisitControlsProps {
  /** What Back returns to, by name; `null` when there is nothing behind. */
  back: string | null;
  forward: string | null;
  onBack(): void;
  onForward(): void;
}

export function VisitControls({ back, forward, onBack, onForward }: VisitControlsProps) {
  return (
    // biome-ignore lint/a11y/useSemanticElements: two buttons that belong together, not a form's fieldset.
    <div role="group" aria-label="Back and Forward" className="journey-visits">
      <VisitStep label="Back" to={back} keys="Alt+ArrowLeft [" icon={ArrowLeft} onStep={onBack} />
      <VisitStep
        label="Forward"
        to={forward}
        keys="Alt+ArrowRight ]"
        icon={ArrowRight}
        onStep={onForward}
      />
    </div>
  );
}

function VisitStep(props: {
  label: string;
  to: string | null;
  keys: string;
  icon: LucideIcon;
  onStep(): void;
}) {
  const { label, to, keys, icon: Icon, onStep } = props;
  const name = to === null ? label : `${label} to ${to}`;
  return (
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
  );
}
