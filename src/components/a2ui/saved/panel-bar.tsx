/**
 * keeper's bar at an agent's panel (D-125): `Save state`, `Saved states N` and `Dismiss`, and the one pane
 * they open beside the drawing.
 *
 * It is keeper's chrome: nothing an agent wrote is in it, and no control of the drawing reaches it. A panel
 * nobody listens to says so here. The pane is put into the host's stage, so it stands beside the drawing and
 * never in it; while it lies over the drawing nothing under it can be reached.
 */
import { ChevronDown, ChevronUp } from "lucide-react";
import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { BAR_CLASS, type PanelBarProps } from "@/components/a2ui/surface-host";
import { Button } from "@/components/ui/button";
import { savedIn } from "@/lib/stores/a2ui/saved-states";
import { a2uiApp } from "@/lib/stores/a2ui-app";
import { useA2uiSurfaceEntry } from "@/lib/stores/a2ui-mirror";
import { cn } from "@/lib/utils";
import { barOpened, barUsed, type OpenBar, rememberSaved } from "./open-bars";
import type { SavedView, StatesProps } from "./saved-pane";
import { usePanelStates } from "./use-panel-states";

/** What a panel says that no agent hears of (AD-19). */
export const UNHEARD_SENTENCE = "No agent is listening to this panel.";

/** From this width of the stage on the list stands beside the drawing; below, it lies over it. */
const BESIDE_FROM = 820;

const SavedPane = lazy(() => import("./saved-pane"));

/** No room for it in the narrowest panel; `aria-expanded` and the pane say the same. */
const CHEVRON = "@max-[340px]/panel:hidden";

/** What was done, said in the bar, with the way back where there is one. */
export interface Notice {
  readonly text: string;
  /** The panel it is about. */
  readonly surfaceId?: string;
  readonly undo?: () => Promise<void>;
}

/** The width of `element` as it is now. */
function useWidth(element: HTMLElement | null): number {
  const [width, setWidth] = useState(0);
  useEffect(() => {
    // The stage has no box of its own; its parent is what the drawing and the pane share.
    const box = element?.parentElement ?? null;
    if (box === null) return;
    setWidth(box.clientWidth);
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => setWidth(box.clientWidth));
    observer.observe(box);
    return () => observer.disconnect();
  }, [element]);
  return width;
}

export default function PanelBar({
  surfaceId,
  name,
  layout,
  stage,
  onCover,
  dismiss,
}: PanelBarProps) {
  const entry = useA2uiSurfaceEntry(a2uiApp(), surfaceId);
  const [view, setView] = useState<SavedView | null>(null);
  const [notice, setNotice] = useState<Notice | null>(null);
  const [undoing, setUndoing] = useState(false);
  const states = usePanelStates(surfaceId, name, entry?.definitionRev ?? 0);
  const width = useWidth(stage);
  const save = useRef<HTMLButtonElement>(null);
  const list = useRef<HTMLButtonElement>(null);

  const kind = view?.kind ?? null;
  const beside = layout === "panel" && width >= BESIDE_FROM;
  useEffect(() => {
    onCover({
      inert: kind !== null && !(beside && kind === "list"),
      hidden: kind === "read" || (layout === "slot" && kind === "list"),
    });
  }, [kind, beside, layout, onCover]);
  // Without this bar nothing covers the drawing.
  useEffect(() => () => onCover({ inert: false, hidden: false }), [onCover]);

  const { reload } = states;
  /** The focus is on its way back to the bar. */
  const returning = useRef(0);
  const open = useCallback(
    (next: SavedView) => {
      cancelAnimationFrame(returning.current);
      setNotice(null);
      setView(next);
      // Another device may have saved one since, and an agent's change left one.
      if (next.kind === "list") void reload();
    },
    [reload],
  );
  const me = useMemo<OpenBar>(
    () => ({
      surfaceId,
      save: () => open({ kind: "save" }),
      focus: () => list.current?.focus(),
    }),
    [surfaceId, open],
  );
  useEffect(() => barOpened(me), [me]);
  const { device } = states;
  useEffect(() => {
    if (device !== null && device !== "failed") rememberSaved(surfaceId, savedIn(device));
  }, [surfaceId, device]);
  const used = () => barUsed(me);

  /** Closes the pane and gives the focus back to what opened it. */
  const close = useCallback(() => {
    const from = view?.kind === "save" ? save : list;
    setView(null);
    // Once the drawing can be reached again.
    returning.current = requestAnimationFrame(() => from.current?.focus());
  }, [view?.kind]);

  const here = entry !== null;
  const count = states.count;
  const pane: StatesProps = {
    surfaceId,
    title: name,
    layout,
    beside,
    states,
    view: view ?? { kind: "list" },
    onView: setView,
    onClose: close,
    onNotice: setNotice,
  };
  return (
    <>
      <fieldset
        className={cn(BAR_CLASS, "min-w-0")}
        aria-label="This panel’s state"
        onFocus={used}
        onPointerDown={used}
      >
        <Button
          ref={save}
          type="button"
          variant="outline"
          size="sm"
          disabled={!here}
          aria-expanded={kind === "save"}
          onClick={() => (kind === "save" ? close() : open({ kind: "save" }))}
        >
          Save state
        </Button>
        <Button
          ref={list}
          type="button"
          variant="outline"
          size="sm"
          aria-expanded={kind === "list" || kind === "read"}
          onClick={() => (kind === "list" || kind === "read" ? close() : open({ kind: "list" }))}
        >
          Saved states {count !== null && <span className="font-mono tabular-nums">{count}</span>}
          {kind === "list" || kind === "read" ? (
            <ChevronUp aria-hidden className={CHEVRON} />
          ) : (
            <ChevronDown aria-hidden className={CHEVRON} />
          )}
        </Button>
        {dismiss}
      </fieldset>
      {entry?.unheard === true && (
        <p className="shrink-0 border-b border-border px-3 py-1.5 text-meta text-muted-foreground">
          <span className="font-medium text-foreground">{UNHEARD_SENTENCE}</span> You can use its
          fields, but nothing is sent.
        </p>
      )}
      <div
        role="status"
        className={cn(
          "flex shrink-0 flex-wrap items-center gap-2 px-3 text-sm",
          notice !== null && "border-b border-border py-1.5",
        )}
      >
        {notice !== null && (
          <>
            <span className="min-w-0 flex-1">{notice.text}</span>
            {notice.undo !== undefined && (
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={undoing}
                aria-busy={undoing}
                onClick={() => {
                  setUndoing(true);
                  void notice.undo?.().finally(() => setUndoing(false));
                }}
              >
                Undo restore
              </Button>
            )}
          </>
        )}
      </div>
      {view !== null &&
        stage !== null &&
        createPortal(
          <Suspense fallback={null}>
            <SavedPane {...pane} />
          </Suspense>,
          stage,
        )}
    </>
  );
}
