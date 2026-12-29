/**
 * keeper's bar at an agent's panel (D-125): `Save state`, `Saved states N` and `Dismiss`, and the one pane
 * they open beside the drawing.
 *
 * It is keeper's chrome: nothing an agent wrote is in it, and no control of the drawing reaches it. A panel
 * nobody listens to says so here. The pane is put into the host's stage, so it stands beside the drawing and
 * never in it; while it lies over the drawing nothing under it can be reached.
 */
import { ChevronDown, ChevronUp } from "lucide-react";
import {
  lazy,
  Suspense,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import { createPortal } from "react-dom";
import { useStore } from "zustand";
import { BAR_CLASS, type PanelBarProps } from "@/components/a2ui/surface-host";
import { Button } from "@/components/ui/button";
import { onPrincipal, principalNow } from "@/lib/keeperbook/session/principal";
import { shownName } from "@/lib/stores/a2ui/saved-names";
import { savedIn } from "@/lib/stores/a2ui/saved-states";
import { unsentOf } from "@/lib/stores/a2ui/unsent";
import { a2uiApp } from "@/lib/stores/a2ui-app";
import { useA2uiSurfaceEntry } from "@/lib/stores/a2ui-mirror";
import { type PanelSubject, tellSubject } from "@/lib/stores/a2ui-stone";
import { cn } from "@/lib/utils";
import { useGate } from "./gate";
import { NoticeLine, useNotice } from "./notice-line";
import { barOpened, barUsed, type OpenBar, rememberSaved } from "./open-bars";
import type { SavedView, StatesProps } from "./saved-pane";
import { type DriveGroup, usePanelStates } from "./use-panel-states";

/** What a panel says that no agent hears of (AD-19). */
export const UNHEARD_SENTENCE = "No agent is listening to this panel.";

/**
 * What a panel says after a press on it that failed. Whether the agent has it nobody can say for certain: the
 * answer alone may be lost, and then a second press is a second one. Worded so it stays true if another person
 * signs in or a redraw took the button away.
 */
export const UNSENT_SENTENCE =
  "The last press here may not have reached the agent. Press again if it is still needed.";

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
  /** What its button says; of a restore without it. */
  readonly undoLabel?: string;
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

/** What a conversation can be asked about the panel: its folder, on the person's own drive before any other. */
function subjectOf(drives: readonly DriveGroup[]): PanelSubject | null {
  const saved = drives.filter(({ link }) => link !== null);
  const one = saved.find(({ place }) => place.own) ?? saved[0];
  if (one === undefined || one.link === null || one.folder === null) return null;
  return { title: shownName(one.folder.split("/").pop() ?? ""), link: one.link };
}

/**
 * Keyed by the signed-in person (`onPrincipal`): when another person or nobody is signed in, the entire bar
 * with everything it opened (form, list, open state, notice) is taken down and begins anew. A different
 * sign-in of the same person (`clientId` rotation) keeps the same principal and does not tear it down.
 */
export default function PanelBar(props: PanelBarProps) {
  const who = useSyncExternalStore(onPrincipal, principalNow);
  return <PanelBarForPerson key={who ?? ""} {...props} />;
}

function PanelBarForPerson({ surfaceId, name, layout, stage, onCover, dismiss }: PanelBarProps) {
  const entry = useA2uiSurfaceEntry(a2uiApp(), surfaceId);
  const [view, setView] = useState<SavedView | null>(null);
  const [notice, say] = useNotice();
  const states = usePanelStates(surfaceId, name, entry?.definitionRev ?? 0);
  const gate = useGate();
  const width = useWidth(stage);
  const bar = useRef<HTMLFieldSetElement>(null);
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
      say(null);
      setView(next);
      // Another device may have saved one since, and an agent's change left one.
      if (next.kind === "list") void reload();
    },
    [reload, say],
  );
  const me = useMemo<OpenBar>(
    () => ({
      surfaceId,
      save: () => open({ kind: "save" }),
      focus: () => list.current?.focus(),
      stand: () => bar.current?.focus({ preventScroll: true }),
    }),
    [surfaceId, open],
  );
  useEffect(() => barOpened(me), [me]);
  const { device } = states;
  useEffect(() => {
    if (device !== null && device !== "failed") rememberSaved(surfaceId, savedIn(device));
  }, [surfaceId, device]);
  const subjectToken = useRef<symbol | null>(null);
  if (subjectToken.current === null) subjectToken.current = Symbol("panel-bar");
  const from = subjectToken.current;
  const { drives, drivesBy } = states;
  useEffect(() => {
    tellSubject(surfaceId, drives === null ? null : subjectOf(drives), drivesBy, from);
  }, [surfaceId, drives, drivesBy, from]);
  useEffect(() => () => tellSubject(surfaceId, null, null, from), [surfaceId, from]);
  const unsent = useStore(unsentOf(a2uiApp()), (all) => all[surfaceId] ?? 0);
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
    onNotice: say,
    gate,
  };
  return (
    <>
      <fieldset
        ref={bar}
        tabIndex={-1}
        className={cn(
          BAR_CLASS,
          "min-w-0 outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset",
        )}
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
      {unsent > 0 && (
        <p
          key={unsent}
          role="alert"
          className="shrink-0 border-b border-border px-3 py-1.5 text-sm font-medium text-destructive"
        >
          {UNSENT_SENTENCE}
        </p>
      )}
      <NoticeLine
        notice={notice}
        gate={gate}
        onUndone={() =>
          // What was pressed is gone. An open list takes the focus as it is read again; without one its button does.
          requestAnimationFrame(() => {
            if (kind !== "list" && document.activeElement === document.body) list.current?.focus();
          })
        }
      />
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
