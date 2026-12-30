/**
 * What stands under keeper's header of an agent's panel, in the strip and in a journey slot alike (D-125):
 * keeper's bar (`Save state`, `Saved states`, `Dismiss`), the drawing, and the pane the bar opens.
 *
 * Only this frame and `Dismiss` are in keeper's first load. The bar comes with the first panel shown, and
 * what it opens with the first press; where it cannot be loaded or fails, `Dismiss` alone stands in its
 * place, so a person can always send a panel away.
 */
import {
  Component,
  type ComponentType,
  lazy,
  type ReactNode,
  Suspense,
  useCallback,
  useRef,
  useState,
} from "react";
import { Button } from "@/components/ui/button";
import { logFailure } from "@/lib/failure";
import { dismissA2uiSurface, slotOfSurface } from "@/lib/stores/a2ui-app";
import { cn } from "@/lib/utils";

/** Dismiss's visible word, in every host. */
export const A2UI_DISMISS_LABEL = "Dismiss";

/** Where the host stands: the strip's panel fills its height, a slot's is as high as what is in it. */
export type HostLayout = "panel" | "slot";

/** What the open pane does to the drawing under it, which stays mounted whatever it is. */
export interface Cover {
  /** Nothing of it can be used or reached. */
  readonly inert: boolean;
  /** Nor seen. */
  readonly hidden: boolean;
}

export interface PanelBarProps {
  readonly surfaceId: string;
  /** The panel's name in keeper's header. */
  readonly name: string;
  readonly layout: HostLayout;
  /** Where the pane is put: beside the drawing, never inside it. */
  readonly stage: HTMLElement | null;
  readonly onCover: (cover: Cover) => void;
  readonly dismiss: ReactNode;
}

const NO_COVER: Cover = { inert: false, hidden: false };

/** In the narrowest panel the strip has (280px) its three buttons stand in one row, a little closer. */
export const BAR_CLASS =
  "flex min-h-10 shrink-0 flex-wrap items-center justify-end gap-1.5 border-b border-border px-3 py-1 @max-[340px]/panel:gap-1 @max-[340px]/panel:px-2 @max-[340px]/panel:[&>button]:px-2 @max-[280px]/panel:min-h-8 @max-[280px]/panel:gap-0.5 @max-[280px]/panel:px-1.5 @max-[280px]/panel:py-0.5 @max-[280px]/panel:[&>button]:h-7 @max-[280px]/panel:[&>button]:px-1.5 @max-[280px]/panel:[&>button]:text-xs";

const BareBar: ComponentType<PanelBarProps> = ({ dismiss }) => (
  <div className={BAR_CLASS}>{dismiss}</div>
);

const PanelBar = lazy<ComponentType<PanelBarProps>>(async () => {
  try {
    return await import("./saved/panel-bar");
  } catch (error: unknown) {
    logFailure("a2ui.bar")(error);
    return { default: BareBar };
  }
});

/** Keeps a fault in the bar to the bar: `Dismiss` stands in its place. */
class BarBoundary extends Component<
  { bare: ReactNode; children: ReactNode; onFault: () => void },
  { failed: boolean }
> {
  override state = { failed: false };

  static getDerivedStateFromError() {
    return { failed: true };
  }

  override componentDidCatch(error: Error): void {
    // Its name alone: a message may quote what was drawn.
    logFailure("a2ui.bar")(new Error(error.name));
    this.props.onFault();
  }

  override render(): ReactNode {
    return this.state.failed ? this.props.bare : this.props.children;
  }
}

export function A2uiSurfaceHost({
  surfaceId,
  name,
  layout,
  dismissName,
  children,
}: Pick<PanelBarProps, "surfaceId" | "name" | "layout"> & {
  /** `Dismiss`'s accessible name, which starts with the word (WCAG 2.5.3). */
  dismissName: string;
  /** The drawing. */
  children: ReactNode;
}) {
  const [stage, setStage] = useState<HTMLElement | null>(null);
  const [cover, setCover] = useState(NO_COVER);
  const [dismissing, setDismissing] = useState(false);
  // A second press before the first re-render must not send a second delete.
  const pending = useRef(false);
  const onDismiss = (byKey: boolean) => {
    if (pending.current) return;
    // Gone, it would not tell.
    const slot = slotOfSurface(surfaceId);
    pending.current = true;
    setDismissing(true);
    void dismissA2uiSurface(surfaceId)
      .then(async (gone) => {
        if (gone) await (await import("./saved/say")).sayDismissed(surfaceId, { slot, byKey });
      })
      .catch(logFailure("a2ui.dismissed"))
      .finally(() => {
        pending.current = false;
        setDismissing(false);
      });
  };
  const bar: PanelBarProps = {
    surfaceId,
    name,
    layout,
    stage,
    onCover: setCover,
    dismiss: (
      <Button
        type="button"
        variant="ghost"
        size="sm"
        className="shrink-0"
        aria-label={dismissName}
        aria-busy={dismissing}
        disabled={dismissing}
        onClick={(event) => onDismiss(event.detail === 0)}
      >
        {A2UI_DISMISS_LABEL}
      </Button>
    ),
  };
  const onFault = useCallback(() => setCover(NO_COVER), []);
  const panel = layout === "panel";
  return (
    <div className={cn("@container/panel flex min-w-0 flex-col", panel && "min-h-0 flex-1")}>
      <BarBoundary bare={<BareBar {...bar} />} onFault={onFault}>
        <Suspense fallback={<BareBar {...bar} />}>
          <PanelBar {...bar} />
        </Suspense>
      </BarBoundary>
      <div className={cn("relative flex min-w-0", panel ? "min-h-0 flex-1" : "flex-col")}>
        <div
          className={cn(
            "min-w-0",
            panel ? "min-h-0 flex-1 overflow-auto p-3" : "pt-2",
            // In a panel it keeps its place and its scroll under the pane; a slot has no room for both.
            cover.hidden && (panel ? "invisible" : "hidden"),
          )}
          data-a2ui-drawing={surfaceId}
          inert={cover.inert}
        >
          {children}
        </div>
        <div ref={setStage} className="contents" />
      </div>
    </div>
  );
}
