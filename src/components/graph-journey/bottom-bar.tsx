/**
 * The map's bottom bar (EXPERIENCE.md › Component patterns): the level inset, the Journey pager
 * with Reveal (E02-REQ-14) or the Chart's zoom stops and hidden-by-priority Reveal (E02-REQ-19),
 * the panel toggles — "N incoming" / "Hide incoming", the inspector and the results (E02-REQ-26,
 * E02-REQ-30; riverlight 04/05) — and the legend with the keys the map answers (E02-REQ-20).
 */
import {
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ChevronUp,
  Info,
  Link2,
  List,
  Mouse,
  Search,
} from "lucide-react";
import type { GraphRiverBankVm } from "@/lib/core/gen/operations";
import { cn } from "@/lib/utils";
import { levelTitle, pagerCopy, useSearchChordLabel, ZOOM_STOPS, type ZoomId } from "./layout";
import type { RiverLayout } from "./use-river";

export const BAR_BUTTON =
  "inline-flex items-center gap-1 rounded-md border border-border bg-card px-2 py-1 text-xs text-foreground hover:bg-secondary focus-visible:outline-2 focus-visible:outline-ring disabled:cursor-not-allowed disabled:text-muted-foreground";

/** "River bend · Level 2 · Notes", with a river thumbnail whose dot marks the depth. */
export function LevelInset({ depth, focus }: { depth: number; focus: string }) {
  const dot = Math.min(Math.max(depth, 1), 4);
  return (
    <div className="journey-level flex items-center gap-2" data-testid="journey-level">
      <svg viewBox="0 0 48 32" className="journey-inset" aria-hidden="true">
        <path className="journey-inset-water" d="M2 30 C 18 28, 10 16, 24 14 S 34 4, 46 2" />
        <circle className="journey-inset-dot" cx={2 + dot * 10} cy={30 - dot * 6.5} r="2.5" />
      </svg>
      <p className="text-xs leading-tight">
        <span className="block font-semibold text-foreground">{levelTitle(depth)}</span>
        <span className="sr-only"> · </span>
        <span className="block text-muted-foreground">
          Level {depth} · {focus}
        </span>
      </p>
    </div>
  );
}

export interface PagerProps {
  bank: GraphRiverBankVm;
  revealed: boolean;
  onTurn(delta: 1 | -1): void;
  onReveal(): void;
  /** Compact in-map vertical style next to the right-bank sub-stones. */
  vertical?: boolean;
}

/** "1–4 of 11 collections" / "7 hidden by priority", previous and next, and Reveal. */
export function Pager({ bank, revealed, onTurn, onReveal, vertical = false }: PagerProps) {
  const copy = pagerCopy(bank);
  return (
    <div
      className={cn("flex items-center gap-2", vertical && "journey-bank-pager-inner")}
      data-testid="journey-pager"
    >
      <button
        type="button"
        className={BAR_BUTTON}
        aria-label="Previous collections"
        disabled={!copy.canPrevious}
        onClick={() => onTurn(-1)}
      >
        {vertical ? (
          <ChevronUp className="size-3.5" aria-hidden />
        ) : (
          <ChevronLeft className="size-3.5" aria-hidden />
        )}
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
        {vertical ? (
          <ChevronDown className="size-3.5" aria-hidden />
        ) : (
          <ChevronRight className="size-3.5" aria-hidden />
        )}
      </button>
      {!revealed && copy.belowPriority > 0 && (
        <button type="button" className={BAR_BUTTON} onClick={onReveal}>
          Reveal
        </button>
      )}
    </div>
  );
}

export interface ChartControlsProps {
  zoom: ZoomId;
  onZoom(zoom: ZoomId): void;
  /** Collections not drawn because they are below the shown priority (not past the budget). */
  belowPriority: number;
  revealed: boolean;
  onReveal(): void;
}

/**
 * The zoom stops Drive · Groups · Items · Detail and "Hidden by priority" with Reveal: the
 * collections below the shown priority, never those past the budget (the frame counts no links
 * below priority, so none are named).
 */
export function ChartControls(props: ChartControlsProps) {
  const { zoom, onZoom, belowPriority, revealed, onReveal } = props;
  return (
    <div className="flex items-center gap-4">
      {/* biome-ignore lint/a11y/useSemanticElements: a toolbar's group of toggle buttons, not a
          form's fieldset. */}
      <div role="group" aria-label="Zoom" className="flex items-center gap-1">
        {ZOOM_STOPS.map((stop) => (
          <button
            key={stop.id}
            type="button"
            aria-pressed={stop.id === zoom}
            className={cn(BAR_BUTTON, stop.id === zoom && "border-ring font-semibold")}
            onClick={() => onZoom(stop.id)}
          >
            {stop.label}
          </button>
        ))}
      </div>
      {belowPriority > 0 && (
        <p className="text-xs leading-tight" data-testid="journey-hidden">
          <span className="block text-muted-foreground">Hidden by priority</span>
          <span className="sr-only">: </span>
          <span className="block text-foreground">
            {belowPriority} {belowPriority === 1 ? "collection" : "collections"}
          </span>
        </p>
      )}
      {!revealed && belowPriority > 0 && (
        <button type="button" className={BAR_BUTTON} onClick={onReveal}>
          Reveal
        </button>
      )}
    </div>
  );
}

export interface PanelTogglesProps {
  /** The selected row's incoming links, when it has any. */
  incoming: number;
  /** Whether the map draws incoming links now. */
  incomingShown: boolean;
  onIncoming(): void;
  inspectorOpen: boolean;
  onInspector(): void;
  resultsOpen: boolean;
  layout: RiverLayout;
  onResults(): void;
}

/** "3 incoming" / "Hide incoming", "Close inspector" / "Inspector", "Close results" / "Entries". */
export function PanelToggles(props: PanelTogglesProps) {
  return (
    <div className="journey-actions flex items-center gap-2">
      {(props.incomingShown || props.incoming > 0) && (
        <button type="button" className={BAR_BUTTON} onClick={props.onIncoming}>
          <Link2 className="size-3.5" aria-hidden />
          {props.incomingShown ? "Hide incoming" : `${props.incoming} incoming`}
        </button>
      )}
      <button
        type="button"
        className={BAR_BUTTON}
        onClick={props.onInspector}
        data-inspector-trigger={props.layout === "journey" ? "" : undefined}
        aria-label={
          props.layout === "journey"
            ? props.inspectorOpen
              ? "Fold inspector"
              : "Unfold inspector"
            : undefined
        }
      >
        <Info className="size-3.5" aria-hidden />
        {props.layout === "journey"
          ? "Inspector"
          : props.inspectorOpen
            ? "Close inspector"
            : "Inspector"}
      </button>
      <button type="button" className={BAR_BUTTON} onClick={props.onResults}>
        {props.layout === "journey" ? (
          <>
            <Search className="size-3.5" aria-hidden />
            Filter
          </>
        ) : (
          <>
            <List className="size-3.5" aria-hidden />
            {props.resultsOpen ? "Close results" : "Entries"}
          </>
        )}
      </button>
    </div>
  );
}

/** The legend and the keys (E02-REQ-20; `L` light and `M` motion, E02-REQ-36, E02-REQ-43). */
export function Legend({ layout }: { layout: RiverLayout }) {
  const chord = useSearchChordLabel();
  const keys: [string, string][] = [
    ["←", "Parent"],
    ["→", "First child"],
    ["↑ ↓", "Move"],
    ["Enter", "Open"],
    ["I", "Inspector"],
    [chord, "Search"],
    ["Esc", "Close · deselect"],
    ["Ctrl Enter", "New window"],
    ["L", "Light"],
    ["M", "Motion"],
  ];
  if (layout === "chart") keys.push(["U", "Unfold"]);
  return (
    <div className="journey-legend flex flex-wrap items-center gap-x-4 gap-y-1 text-xs text-muted-foreground">
      {layout === "journey" && (
        <span className="journey-click-hint">
          <Mouse className="size-3.5" aria-hidden />
          Right-click for options
        </span>
      )}
      <span className="flex items-center gap-1.5">
        <svg viewBox="0 0 20 4" className="journey-legend-line" aria-hidden="true">
          <path className="journey-legend-contains" d="M0 2 H20" />
        </svg>
        Contains
      </span>
      <span className="flex items-center gap-1.5">
        <svg viewBox="0 0 20 4" className="journey-legend-line" aria-hidden="true">
          <path className="journey-legend-links" d="M0 2 H20" />
        </svg>
        Links to
      </span>
      {keys.map(([key, action]) => (
        <span key={action} data-key={key} className="flex items-center gap-1">
          <kbd className="rounded border border-border px-1 font-mono text-meta">{key}</kbd>
          {action}
        </span>
      ))}
    </div>
  );
}
