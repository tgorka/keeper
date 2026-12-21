/**
 * Lazy loader for the multi-page PDF.js canvas viewer (`0.14.2 E04-REQ-03`). Kept behind a
 * dynamic import inside `@/lib/viewers` so features like `graph-journey` never cross-import
 * `components/viewers/*` directly (`feature-imports.test.ts`) and zero PDF.js bytes enter initial
 * chunks (`check:journey-chunks`).
 */
export type PdfCanvasViewerComponent =
  typeof import("@/components/viewers/pdf-canvas-viewer").PdfCanvasViewer;

let cached: PdfCanvasViewerComponent | null = null;

export async function loadPdfCanvasViewer(): Promise<PdfCanvasViewerComponent> {
  if (cached !== null) return cached;
  const mod = await import("@/components/viewers/pdf-canvas-viewer");
  cached = mod.PdfCanvasViewer;
  return mod.PdfCanvasViewer;
}
