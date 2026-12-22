/**
 * The breadcrumb (E02-REQ-10, INV-14): the path from the domain's root to the focus, in every
 * state — a frame's path when there is one, ending with the selected row when one is selected
 * (Flow A step 6); else the domain alone; else that no drive is here, once the drives answered
 * none; else a loading crumb (the drives are being read, or could not be). Each segment but the last jumps there.
 */
import { ChevronRight, Database } from "lucide-react";
import { type MouseEvent, useLayoutEffect, useRef } from "react";
import type { GraphRiverNodeVm } from "@/lib/core/gen/operations";

export interface BreadcrumbProps {
  path: readonly GraphRiverNodeVm[];
  /** The selected row: the crumb after the focus. */
  row?: GraphRiverNodeVm | null;
  /** The domain's name: the root's segment while no frame has a path. */
  domain: string | null;
  /** The drives answered none: the only state that says "No drive". */
  noDrive?: boolean;
  onJump(node: GraphRiverNodeVm, depth: number): void;
  onCrumbContextMenu?(event: MouseEvent<HTMLElement>, node: GraphRiverNodeVm, depth: number): void;
}

/** The path as one line of text, "tgdrive › Notes", for the map's landmark label. */
export function pathLabel(path: readonly GraphRiverNodeVm[], domain: string | null): string {
  if (path.length > 0) return path.map((node) => node.title).join(" › ");
  return domain ?? "no drive";
}

const SEGMENT_BUTTON =
  "truncate rounded-sm px-1 text-muted-foreground hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring";

export function Breadcrumb({
  path,
  row = null,
  domain,
  noDrive = false,
  onJump,
  onCrumbContextMenu,
}: BreadcrumbProps) {
  const crumbs = row === null ? path : [...path, row];
  const last = crumbs.length - 1;
  // Longer than its room, the path shows its end: where the map is. Its room changes too: an
  // unfolded search takes some of it.
  const nav = useRef<HTMLElement>(null);
  const end = crumbs[last]?.id;
  // biome-ignore lint/correctness/useExhaustiveDependencies: a new last crumb is what scrolls it.
  useLayoutEffect(() => {
    const el = nav.current;
    if (el === null) return;
    const toEnd = () => {
      el.scrollLeft = el.scrollWidth;
    };
    toEnd();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(toEnd);
    observer.observe(el);
    return () => observer.disconnect();
  }, [end]);
  return (
    <nav ref={nav} aria-label="Breadcrumb" className="journey-breadcrumb min-w-0">
      <ol className="flex min-w-0 items-center gap-1 text-sm">
        {crumbs.length === 0 ? (
          <li className="flex items-center gap-1.5 text-muted-foreground">
            <Database className="size-4 shrink-0" aria-hidden />
            <span aria-current="page">{domain ?? (noDrive ? "No drive" : "Reading drives…")}</span>
          </li>
        ) : (
          crumbs.map((node, index) => (
            <li key={node.id} className="flex min-w-0 items-center gap-1">
              {index === 0 && <Database className="size-4 shrink-0" aria-hidden />}
              {index < last ? (
                <button
                  type="button"
                  className={SEGMENT_BUTTON}
                  title={node.title}
                  onClick={() => onJump(node, index + 1)}
                  onContextMenu={(event) => {
                    if (onCrumbContextMenu === undefined) return;
                    event.stopPropagation();
                    onCrumbContextMenu(event, node, index + 1);
                  }}
                  onKeyDown={(event) => {
                    // Enter jumps here (and not again as the button's own click).
                    if (event.key !== "Enter" || event.repeat) return;
                    event.preventDefault();
                    onJump(node, index + 1);
                  }}
                >
                  {node.title}
                </button>
              ) : (
                // biome-ignore lint/a11y/noStaticElementInteractions: context menu on the current crumb complements the button crumbs beside it (E04-REQ-08).
                <span
                  aria-current="page"
                  className="truncate px-1 font-semibold"
                  onContextMenu={(event) => {
                    if (onCrumbContextMenu === undefined) return;
                    event.stopPropagation();
                    onCrumbContextMenu(event, node, index + 1);
                  }}
                >
                  {node.title}
                </span>
              )}
              {index < last && (
                <ChevronRight className="size-3.5 shrink-0 text-muted-foreground" aria-hidden />
              )}
            </li>
          ))
        )}
      </ol>
    </nav>
  );
}
