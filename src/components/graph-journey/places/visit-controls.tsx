/**
 * Back and Forward at the head of the breadcrumb (epic-journey-places, E06-REQ-05). Story 3 fills
 * this in.
 */
export interface VisitControlsProps {
  /** What Back returns to, by name; `null` when there is nothing behind. */
  back: string | null;
  forward: string | null;
  onBack(): void;
  onForward(): void;
}

export function VisitControls(_props: VisitControlsProps) {
  return null;
}
