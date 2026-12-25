/**
 * Above the map, once five flags stand (MW/AD-3): what was just pinned stands in Pins without one, and can
 * be given one. The region is there before its words come, or a screen reader would not say them.
 */
export interface PinnedLineProps {
  /** What was just pinned without a flag; `null` says nothing. */
  title: string | null;
  /** Something stands over the map. */
  inert: boolean;
  onGiveFlag(): void;
  onDismiss(): void;
}

export function PinnedLine({ title, inert, onGiveFlag, onDismiss }: PinnedLineProps) {
  return (
    <div
      role="status"
      className={title === null ? undefined : "journey-error"}
      data-pinned-line=""
      inert={inert}
    >
      {title !== null && (
        <>
          <p>{title} stands in Pins without a flag.</p>
          <button type="button" className="journey-error-retry" onClick={onGiveFlag}>
            Give it a flag
          </button>
          <button type="button" className="journey-error-retry" onClick={onDismiss}>
            Dismiss
          </button>
        </>
      )}
    </div>
  );
}
