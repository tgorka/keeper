/**
 * One agent surface, drawn (A2UI/AD-13). The lazy chunk's entry: only `lazy-surface.tsx` reaches
 * this module, and only through `React.lazy`, so `@a2ui/*` never lands in an initial chunk.
 */
import { A2uiSurface } from "@a2ui/react";
import { useLayoutEffect } from "react";
import { A2uiActionPendingContext, A2uiActionTakenContext } from "@/components/a2ui/catalog";
import { A2UI_CATALOG_UNKNOWN_SENTENCE } from "@/components/a2ui/lazy-surface";
import { SurfaceErrorBoundary } from "@/components/a2ui/surface-error-boundary";
import { useSurfaceSession } from "@/components/a2ui/surface-session";
import { PANEL_RESOLVING_SENTENCE, PanelReason } from "@/lib/panel-kinds";
import { type A2uiMirror, useA2uiSurfaceEntry } from "@/lib/stores/a2ui-mirror";

/** What the view says when the mirror holds no such surface. */
export const A2UI_SURFACE_GONE_SENTENCE = "This surface is gone.";

/** What the view says when the surface is drawn from a catalog this keeper does not know. */
export { A2UI_CATALOG_UNKNOWN_SENTENCE };

export default function A2uiSurfaceView({
  mirror,
  surfaceId,
}: {
  mirror: A2uiMirror;
  surfaceId: string;
}) {
  const entry = useA2uiSurfaceEntry(mirror, surfaceId);
  const { surface, refused, painted } = useSurfaceSession(mirror, surfaceId);

  const drawn = entry?.catalogKnown === true && surface !== null && refused === null;

  useLayoutEffect(() => {
    if (painted === null || !drawn) {
      return;
    }
    // The first frame callback runs before that frame is painted; the second, after it.
    let frame = requestAnimationFrame(() => {
      frame = requestAnimationFrame(() => {
        mirror.reportPaint({
          surfaceId,
          revision: painted.revision,
          receivedAt: painted.receivedAt,
        });
      });
    });
    return () => cancelAnimationFrame(frame);
  }, [mirror, surfaceId, painted, drawn]);

  if (entry === null) {
    return <PanelReason reason={A2UI_SURFACE_GONE_SENTENCE} />;
  }
  if (!entry.catalogKnown) {
    return <PanelReason reason={A2UI_CATALOG_UNKNOWN_SENTENCE} />;
  }
  if (refused !== null) {
    return (
      <div
        role="alert"
        data-a2ui-surface-refused={surfaceId}
        className="rounded-md border border-destructive bg-card p-3 text-sm text-destructive"
      >
        keeper refused to draw this agent surface ({refused.code}).
      </div>
    );
  }
  if (surface === null) {
    return <PanelReason reason={PANEL_RESOLVING_SENTENCE} />;
  }
  return (
    <A2uiActionPendingContext.Provider value={entry.pendingActionId !== null}>
      <A2uiActionTakenContext.Provider value={entry.takenActionId ?? null}>
        <SurfaceErrorBoundary
          key={surfaceId}
          surfaceId={surfaceId}
          revision={entry.revision}
          onRenderError={(error) => {
            mirror.recordError(surfaceId, "RENDER_FAILED", error.message);
          }}
        >
          <A2uiSurface surface={surface} />
        </SurfaceErrorBoundary>
      </A2uiActionTakenContext.Provider>
    </A2uiActionPendingContext.Provider>
  );
}
