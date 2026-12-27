/**
 * An opened stone's overview, folded to a few lines and unfolded in place (D-72). Folded it is what
 * the stone draws without this part, line for line, so nothing moves when the part comes; the control
 * is there only when a cut hides something. Unfolded it is each drive's own, whole, under its name, and
 * the list below gives it room.
 *
 * It comes with the first opened stone that has an overview (`pressed.ts`).
 */
import "./stone-overview.css";
import { ChevronDown } from "lucide-react";
import { type ReactNode, useLayoutEffect, useRef, useState } from "react";
import { driveKey, type Overview } from "./atlas";
import { DriveMark } from "./drive-marks";
import { Said } from "./said";

export interface StoneOverviewProps {
  overviews: readonly Overview[];
  /** The stone is in several drives: each text says whose it is. */
  shared: boolean;
  /** The owning stone node identity for keyboard Ask targeting. */
  nodeId?: string;
  title?: string;
  /** The first of them, folded. */
  children: ReactNode;
}

export function StoneOverview({ overviews, shared, nodeId, title, children }: StoneOverviewProps) {
  const box = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);
  const [cut, setCut] = useState(false);
  // biome-ignore lint/correctness/useExhaustiveDependencies: another text is cut elsewhere.
  useLayoutEffect(() => {
    const text = box.current?.querySelector(".journey-said");
    if (open || text == null) return;
    const look = () => setCut(text.scrollHeight > text.clientHeight + 1);
    look();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(look);
    observer.observe(text);
    return () => observer.disconnect();
  }, [open, overviews]);
  // A text that got shorter while it was unfolded can still be folded.
  const foldable = open || cut || overviews.length > 1;
  return (
    <div
      ref={box}
      className="journey-overview"
      data-open={open ? "" : undefined}
      data-ask-node={nodeId}
      data-ask-title={title}
    >
      {open ? (
        <section
          className="journey-overview-whole"
          aria-label="Overview"
          // biome-ignore lint/a11y/noNoninteractiveTabindex: a long text is scrolled with the keys.
          tabIndex={0}
          onKeyDown={(event) => {
            // They scroll the text here; on the map they go from stone to stone.
            if (event.key === "ArrowUp" || event.key === "ArrowDown") event.stopPropagation();
          }}
        >
          {overviews.map(({ drive, said }) => (
            <div key={driveKey(drive)}>
              {shared && (
                <h4 className="journey-overview-drive">
                  <DriveMark drive={drive} />
                  {drive.domain}
                </h4>
              )}
              <Said said={said} />
            </div>
          ))}
        </section>
      ) : (
        children
      )}
      {foldable && (
        <button
          type="button"
          className="journey-overview-more"
          aria-expanded={open}
          aria-label="Whole overview"
          title={open ? "Show less" : "Show the whole overview"}
          onClick={() => setOpen(!open)}
        >
          <ChevronDown className="size-4" aria-hidden />
        </button>
      )}
    </div>
  );
}
