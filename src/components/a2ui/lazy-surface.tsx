/**
 * The one door from the shell to the A2UI renderer (A2UI/AD-13, E03-REQ-09).
 *
 * The `a2ui` panel kind's binding (story 3.1b) renders this. It reaches the renderer only through
 * `React.lazy`, so `@a2ui/*`, `lit` and the catalog load with the first surface a person opens and
 * never with keeper's initial chunks (`bun run check:a2ui-chunks`). Its static imports are React,
 * `@/lib/panel-kinds`, the surface's error boundary and the `@a2ui`-free mirror; nothing that
 * reaches `@a2ui/*`.
 *
 * The shell's `Slot` has no boundary (A-15), so the boundary sits here too: a renderer chunk that
 * fails to load, or a session that throws, blanks this surface alone (INV-6).
 */
import { lazy, Suspense } from "react";
import { SurfaceErrorBoundary } from "@/components/a2ui/surface-error-boundary";
import { PANEL_RESOLVING_SENTENCE, PanelReason } from "@/lib/panel-kinds";
import { type A2uiMirror, useA2uiSurfaceEntry } from "@/lib/stores/a2ui-mirror";

const A2uiSurfaceView = lazy(() => import("./surface-view"));

export function A2uiLazySurface({ mirror, surfaceId }: { mirror: A2uiMirror; surfaceId: string }) {
  // A newer revision clears a failure here too, as the view's own boundary does.
  const revision = useA2uiSurfaceEntry(mirror, surfaceId)?.revision ?? 0;
  return (
    <SurfaceErrorBoundary
      key={surfaceId}
      surfaceId={surfaceId}
      revision={revision}
      onRenderError={(error) => {
        mirror.recordError(surfaceId, "RENDER_FAILED", error.message);
      }}
    >
      <Suspense fallback={<PanelReason reason={PANEL_RESOLVING_SENTENCE} />}>
        <A2uiSurfaceView mirror={mirror} surfaceId={surfaceId} />
      </Suspense>
    </SurfaceErrorBoundary>
  );
}
