/**
 * The breadcrumb (E02-REQ-10, INV-14): the path from the domain's root to the focus, in every
 * state — a frame's path when there is one, ending with the selected row when one is selected
 * (Flow A step 6); else the domain alone; else that no drive is here, once the drives answered
 * none; else a loading crumb (the drives are being read, or could not be). Each segment but the last jumps there.
 *
 * A path longer than its room keeps both ends, the drive and where the map is, and folds what is
 * between them into one "…", which unfolds it.
 */
import { ChevronRight, Database } from "lucide-react";
import { type MouseEvent, useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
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

/** The crumbs that stay at the end of a folded path: the folder, and what is selected in it. */
const FOLDED_END = 2;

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
  const nav = useRef<HTMLElement>(null);
  const here = crumbs.map((node) => node.id).join("/");
  // The path whose middle is folded, and the one the person unfolded: another path starts anew.
  const [tooLong, setTooLong] = useState<string | null>(null);
  const [unfolded, setUnfolded] = useState<string | null>(null);
  const foldable = crumbs.length > FOLDED_END + 1 && unfolded !== here;
  const folded = foldable && tooLong === here;
  /** Nothing more folds: what is still too long is cut, the name of where one is last (`river-controls.css`). */
  const tight = folded || crumbs.length <= FOLDED_END + 1;
  const settle = useCallback(() => {
    const el = nav.current;
    if (el === null) return;
    if (foldable && !folded && el.scrollWidth > el.clientWidth + 1) setTooLong(here);
    // What still does not fit shows its end: where the map is.
    else el.scrollLeft = el.scrollWidth;
  }, [foldable, folded, here]);
  useLayoutEffect(settle, [settle]);
  // Its room changes too: an unfolded search takes some of it, and gives it back.
  useEffect(() => {
    const row = nav.current?.parentElement;
    if (row == null || typeof ResizeObserver === "undefined") return;
    // An observer begins by saying how wide all is: no change of it, or a folded path would unfold for it,
    // fold again, and never come to rest.
    let begun = false;
    const observer = new ResizeObserver(() => {
      if (folded && begun) setTooLong(null);
      else if (!folded) settle();
      begun = true;
    });
    observer.observe(row);
    for (const part of row.children) if (part !== nav.current) observer.observe(part);
    return () => observer.disconnect();
  }, [settle, folded]);
  const unfold = () => {
    setUnfolded(here);
    // The "…" goes with the press; the first name it stood for takes the focus.
    requestAnimationFrame(() => nav.current?.querySelectorAll("button")[1]?.focus());
  };
  return (
    <nav
      ref={nav}
      aria-label="Breadcrumb"
      className="journey-breadcrumb min-w-0"
      data-folded={folded ? "" : undefined}
      data-tight={tight ? "" : undefined}
      data-file={row === null ? undefined : ""}
    >
      <ol className="flex min-w-0 items-center gap-1 text-sm">
        {crumbs.length === 0 ? (
          <li className="flex items-center gap-1.5 text-muted-foreground">
            <Database className="size-4 shrink-0" aria-hidden />
            <span aria-current="page">{domain ?? (noDrive ? "No drive" : "Reading drives…")}</span>
          </li>
        ) : (
          crumbs.map((node, index) => {
            if (folded && index > 0 && index <= last - FOLDED_END) {
              if (index > 1) return null;
              const between = crumbs.slice(1, last - FOLDED_END + 1).map(({ title }) => title);
              return (
                <li key="folded" className="flex shrink-0 items-center gap-1">
                  <button
                    type="button"
                    className={SEGMENT_BUTTON}
                    data-ask-none=""
                    aria-label={`Show the whole path: ${between.join(", ")}`}
                    title={between.join(" › ")}
                    onClick={unfold}
                  >
                    …
                  </button>
                  <ChevronRight className="size-3.5 shrink-0 text-muted-foreground" aria-hidden />
                </li>
              );
            }
            return (
              <li key={node.id} className="flex min-w-0 items-center gap-1">
                {index === 0 && <Database className="size-4 shrink-0" aria-hidden />}
                {index < last ? (
                  <button
                    type="button"
                    className={SEGMENT_BUTTON}
                    data-crumb-node={node.id}
                    data-crumb-title={node.title}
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
                    data-crumb-node={node.id}
                    data-crumb-title={node.title}
                    className="truncate px-1 font-semibold"
                    title={node.title}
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
            );
          })
        )}
      </ol>
    </nav>
  );
}
