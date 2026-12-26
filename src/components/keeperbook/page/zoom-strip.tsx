import { useRef } from "react";
import type { PageView, SurfaceHandle } from "@/lib/keeperbook/tools";
import { cn } from "@/lib/utils";
import { ChromeButton } from "./chrome-button";
import { Icon } from "./icons";
import { useRoving } from "./roving";

const STEP = 1.25;
const LEAST = 0.5;
const MOST = 4;

export function zoomBy(surface: SurfaceHandle | null, view: PageView | null, out: boolean): void {
  if (surface === null || view === null) return;
  const percent = view.scale / view.fit;
  const next = Math.min(MOST, Math.max(LEAST, out ? percent / STEP : percent * STEP));
  surface.zoomTo(next * view.fit);
}

/** The zoom as a person reads it: 100 is Fit width. */
export const percentOf = (view: PageView | null): number =>
  view === null ? 100 : Math.round((view.scale / view.fit) * 100);
export const canZoom = (percent: number, out: boolean): boolean =>
  out ? percent > LEAST * 100 : percent < MOST * 100;

export function ZoomStrip({
  view,
  hidden,
  side,
  bar = null,
  onZoom,
  onFit,
}: {
  readonly view: PageView | null;
  readonly hidden: boolean;
  readonly side: "left" | "right";
  /** The writing bar lies at the foot: this stands above it, or beside it where there is room. */
  readonly bar?: "above" | "beside" | null;
  onZoom(out: boolean): void;
  onFit(): void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const onKeyDown = useRoving(ref);
  const percent = percentOf(view);
  return (
    <div
      ref={ref}
      role="toolbar"
      aria-label="Zoom"
      data-keeperbook-chrome=""
      onKeyDown={onKeyDown}
      className={cn(
        "absolute z-10 flex rounded-xl border border-border bg-card p-[3px] transition-opacity duration-[120ms] ease-out motion-reduce:transition-none",
        bar === "above"
          ? "bottom-[calc(68px+var(--safe-bottom))]"
          : bar === "beside"
            ? "bottom-[calc(4px+var(--safe-bottom))]"
            : "bottom-[calc(12px+var(--safe-bottom))]",
        side === "right"
          ? "right-[calc(12px+var(--safe-right))]"
          : "left-[calc(12px+var(--safe-left))]",
        hidden && "pointer-events-none opacity-0",
      )}
    >
      <ChromeButton
        label="Zoom out"
        onClick={() => onZoom(true)}
        disabled={!canZoom(percent, true)}
      >
        <Icon name="minus" className="size-4" />
      </ChromeButton>
      <ChromeButton
        label={`Fit width, ${percent}%`}
        className="min-w-16 font-mono text-xs tabular-nums"
        onClick={onFit}
      >
        {percent}%
      </ChromeButton>
      <ChromeButton
        label="Zoom in"
        onClick={() => onZoom(false)}
        disabled={!canZoom(percent, false)}
      >
        <Icon name="plus" className="size-4" />
      </ChromeButton>
    </div>
  );
}
