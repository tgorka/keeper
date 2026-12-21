/**
 * Multi-page PDF canvas viewer powered by Mozilla PDF.js (`pdfjs-dist`, Apache-2.0; 0.14.2
 * E04-REQ-03). Renders crisply on Linux WebKitGTK (where `<embed type="application/pdf">` has no
 * built-in viewer) as well as macOS WKWebView, with:
 * - virtualized sliding-window page mounting (±3 pages around the viewport, O(1) DOM nodes and
 *   zero per-page IntersectionObservers so 1,000-page PDFs stay responsive — review M2);
 * - explicit GPU/canvas release (`canvas.width = 0; canvas.height = 0;`) and `page.cleanup()` on
 *   unmount so scrolling long documents never exhausts WebKit memory (review M2);
 * - per-canvas pixel cap (`MAX_CANVAS_PIXELS`) clamping DPR on oversized pages;
 * - local same-origin `/pdfjs/{wasm,cmaps,standard_fonts,iccs}/` resource URLs for JPX/JBIG2
 *   scanned images, CJK CMaps, standard fonts and ICC profiles with zero remote network calls
 *   (review M3).
 *
 * Loaded strictly behind dynamic `import()` so zero bytes enter `main`, `capture`, `voice`,
 * `journey` or `graph-journey` chunks (`check:journey-chunks`).
 */
import { Loader2, Maximize2, ZoomIn, ZoomOut } from "lucide-react";
import type { PDFDocumentProxy, PDFPageProxy, RenderTask } from "pdfjs-dist";
import { useCallback, useEffect, useRef, useState } from "react";
import { logFailure } from "@/lib/failure";

const logPdfFailure = logFailure("viewers.pdf");

export const PDF_CANVAS_VIEWER_TESTID = "pdf-canvas-viewer";

const MIN_ZOOM = 0.5;
const MAX_ZOOM = 3;
const ZOOM_STEP = 0.25;
/** Pages rendered above and below the currently visible page (virtualization window). */
const RENDER_RADIUS = 3;
/** Maximum backing pixels per rendered page canvas (matches pdf.js viewer safety cap). */
const MAX_CANVAS_PIXELS = 4096 * 4096;
/** Vertical gap between pages in pixels (`gap-4` = 16 px). */
const PAGE_GAP_PX = 16;
/** Fallback page aspect ratio (US Letter / A4 portrait) before page 1 is measured. */
const DEFAULT_ASPECT = 11 / 8.5;

let workerConfigured = false;

async function loadPdfJs() {
  const pdfjs = await import("pdfjs-dist");
  if (!workerConfigured) {
    pdfjs.GlobalWorkerOptions.workerSrc = new URL(
      "pdfjs-dist/build/pdf.worker.min.mjs",
      import.meta.url,
    ).toString();
    workerConfigured = true;
  }
  return pdfjs;
}

function pdfResourceUrl(dir: "cmaps" | "standard_fonts" | "iccs" | "wasm"): string | undefined {
  if (typeof window === "undefined") return undefined;
  try {
    return new URL(`/pdfjs/${dir}/`, window.location.href).toString();
  } catch {
    return undefined;
  }
}

interface PdfPageCanvasProps {
  doc: PDFDocumentProxy;
  pageNumber: number;
  scale: number;
  containerWidth: number;
  fitWidth: boolean;
  estimatedHeight: number;
  onMeasuredHeight(pageNumber: number, height: number): void;
}

function PdfPageCanvas({
  doc,
  pageNumber,
  scale,
  containerWidth,
  fitWidth,
  estimatedHeight,
  onMeasuredHeight,
}: PdfPageCanvasProps) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const [height, setHeight] = useState(estimatedHeight);

  useEffect(() => {
    let cancelled = false;
    let task: RenderTask | null = null;
    let loadedPage: PDFPageProxy | null = null;

    void (async () => {
      try {
        const page = await doc.getPage(pageNumber);
        if (cancelled) {
          page.cleanup();
          return;
        }
        loadedPage = page;
        const baseViewport = page.getViewport({ scale: 1 });
        const effectiveScale =
          fitWidth && containerWidth > 64
            ? ((containerWidth - 48) / baseViewport.width) * scale
            : scale * 1.25;
        const clampedScale = Math.max(0.25, Math.min(4, effectiveScale));
        const viewport = page.getViewport({ scale: clampedScale });
        const cssWidth = Math.max(1, Math.round(viewport.width));
        const cssHeight = Math.max(1, Math.round(viewport.height));

        // Cap backing pixels so huge vector/CAD pages never OOM WebKitGTK or WKWebView.
        const rawDpr = Math.min(window.devicePixelRatio || 1, 2.5);
        const maxDprForBudget = Math.sqrt(MAX_CANVAS_PIXELS / Math.max(1, cssWidth * cssHeight));
        const dpr = Math.max(0.5, Math.min(rawDpr, maxDprForBudget));
        const renderViewport = page.getViewport({ scale: clampedScale * dpr });

        setHeight(cssHeight);
        onMeasuredHeight(pageNumber, cssHeight);

        const canvas = canvasRef.current;
        if (canvas === null || cancelled) return;
        const context = canvas.getContext("2d");
        if (context === null) return;

        canvas.width = Math.max(1, Math.floor(renderViewport.width));
        canvas.height = Math.max(1, Math.floor(renderViewport.height));
        canvas.style.width = `${cssWidth}px`;
        canvas.style.height = `${cssHeight}px`;

        task = page.render({ canvas, canvasContext: context, viewport: renderViewport });
        await task.promise;
      } catch (err: unknown) {
        if (!cancelled && !(err instanceof Error && err.name === "RenderingCancelledException")) {
          logPdfFailure(err);
        }
      }
    })();

    return () => {
      cancelled = true;
      task?.cancel();
      // Release GPU/canvas backing store immediately when leaving the sliding window (M2).
      const canvas = canvasRef.current;
      if (canvas !== null) {
        canvas.width = 0;
        canvas.height = 0;
      }
      loadedPage?.cleanup();
    };
  }, [doc, pageNumber, scale, containerWidth, fitWidth, onMeasuredHeight]);

  return (
    <div
      data-pdf-page={pageNumber}
      className="flex justify-center"
      style={{ minHeight: `${height}px` }}
    >
      <canvas
        ref={canvasRef}
        aria-label={`Page ${pageNumber}`}
        className="block rounded bg-white shadow-md"
      />
    </div>
  );
}

export interface PdfCanvasViewerProps {
  /** Raw PDF bytes loaded from keeper's device cache via `files_readonly_bytes`. */
  bytes: Uint8Array;
  /** Accessible document title. */
  title: string;
}

export function PdfCanvasViewer({ bytes, title }: PdfCanvasViewerProps) {
  const scrollRef = useRef<HTMLDivElement>(null);
  const measuredHeightsRef = useRef<Map<number, number>>(new Map());
  const [doc, setDoc] = useState<PDFDocumentProxy | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [pageCount, setPageCount] = useState(0);
  const [currentPage, setCurrentPage] = useState(1);
  const [zoom, setZoom] = useState(1);
  const [fitWidth, setFitWidth] = useState(true);
  const [containerWidth, setContainerWidth] = useState(760);
  const [defaultPageHeight, setDefaultPageHeight] = useState(920);
  const [heightVersion, setHeightVersion] = useState(0);

  useEffect(() => {
    const el = scrollRef.current;
    if (el === null) return;
    const measure = () => setContainerWidth(el.clientWidth || 760);
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  // Recompute fallback page height when zoom or container width changes.
  useEffect(() => {
    measuredHeightsRef.current.clear();
    const estimatedWidth = fitWidth
      ? Math.max(240, (containerWidth - 48) * zoom)
      : 612 * zoom * 1.25;
    setDefaultPageHeight(Math.max(240, Math.round(estimatedWidth * DEFAULT_ASPECT)));
    setHeightVersion((v) => v + 1);
  }, [containerWidth, zoom, fitWidth]);

  useEffect(() => {
    let active = true;
    let task: ReturnType<Awaited<ReturnType<typeof loadPdfJs>>["getDocument"]> | null = null;
    setDoc(null);
    setError(null);
    setPageCount(0);
    setCurrentPage(1);
    measuredHeightsRef.current.clear();

    void (async () => {
      try {
        const pdfjs = await loadPdfJs();
        // Copy once so React StrictMode double-mounts never see a worker-detached ArrayBuffer.
        const data = bytes.slice();
        const loadingTask = pdfjs.getDocument({
          data,
          cMapUrl: pdfResourceUrl("cmaps"),
          cMapPacked: true,
          standardFontDataUrl: pdfResourceUrl("standard_fonts"),
          iccUrl: pdfResourceUrl("iccs"),
          wasmUrl: pdfResourceUrl("wasm"),
          useSystemFonts: true,
        });
        task = loadingTask;
        const pdf = await loadingTask.promise;
        if (!active) {
          void loadingTask.destroy();
          return;
        }
        setDoc(pdf);
        setPageCount(pdf.numPages);
      } catch (err: unknown) {
        if (!active) return;
        const message =
          err instanceof Error && err.message.trim() !== ""
            ? err.message
            : "keeper could not render this PDF.";
        setError(message);
      }
    })();

    return () => {
      active = false;
      if (task !== null) void task.destroy();
    };
  }, [bytes]);

  const pageHeightOf = useCallback(
    (pageNumber: number) => measuredHeightsRef.current.get(pageNumber) ?? defaultPageHeight,
    [defaultPageHeight],
  );

  const onMeasuredHeight = useCallback((pageNumber: number, height: number) => {
    const prev = measuredHeightsRef.current.get(pageNumber);
    if (prev !== height) {
      measuredHeightsRef.current.set(pageNumber, height);
      setHeightVersion((v) => v + 1);
    }
  }, []);

  const handleScroll = useCallback(() => {
    const el = scrollRef.current;
    if (el === null || pageCount === 0) return;
    const targetY = el.scrollTop + el.clientHeight * 0.35;
    let acc = 0;
    let found = pageCount;
    for (let p = 1; p <= pageCount; p += 1) {
      acc += pageHeightOf(p) + PAGE_GAP_PX;
      if (acc >= targetY) {
        found = p;
        break;
      }
    }
    setCurrentPage((prev) => (prev === found ? prev : found));
  }, [pageCount, pageHeightOf]);

  const zoomOut = () => {
    setFitWidth(false);
    setZoom((z) => Math.max(MIN_ZOOM, Math.round((z - ZOOM_STEP) * 100) / 100));
  };
  const zoomIn = () => {
    setFitWidth(false);
    setZoom((z) => Math.min(MAX_ZOOM, Math.round((z + ZOOM_STEP) * 100) / 100));
  };
  const resetFit = () => {
    setFitWidth(true);
    setZoom(1);
  };

  if (error !== null) {
    return (
      <div
        data-testid={PDF_CANVAS_VIEWER_TESTID}
        role="alert"
        className="flex flex-1 flex-col items-center justify-center gap-2 p-6 text-muted-foreground text-sm"
      >
        <p>{error}</p>
      </div>
    );
  }

  // Sliding virtualization window: only pages in [windowStart, windowEnd] mount a canvas.
  const windowStart = Math.max(1, currentPage - RENDER_RADIUS);
  const windowEnd = Math.min(pageCount, currentPage + RENDER_RADIUS);
  let topSpacer = 0;
  let bottomSpacer = 0;
  // Read heightVersion so spacers refresh when a page reports its measured height.
  if (heightVersion >= 0 && pageCount > 0) {
    for (let p = 1; p < windowStart; p += 1) {
      topSpacer += pageHeightOf(p) + PAGE_GAP_PX;
    }
    for (let p = windowEnd + 1; p <= pageCount; p += 1) {
      bottomSpacer += pageHeightOf(p) + PAGE_GAP_PX;
    }
  }
  const visiblePages: number[] = [];
  for (let p = windowStart; p <= windowEnd; p += 1) visiblePages.push(p);

  return (
    <section
      data-testid={PDF_CANVAS_VIEWER_TESTID}
      data-format="pdf"
      aria-label={title}
      className="flex h-full min-h-0 flex-1 flex-col bg-muted/40"
    >
      <div className="flex shrink-0 items-center justify-between gap-3 border-border border-b bg-card px-3 py-1.5 text-xs">
        <span className="font-mono text-muted-foreground">
          {pageCount > 0 ? `Page ${currentPage} of ${pageCount}` : "Preparing PDF…"}
        </span>
        <div className="flex items-center gap-1">
          <button
            type="button"
            className="inline-flex items-center justify-center rounded border border-border bg-secondary p-1 text-foreground hover:bg-secondary/80 disabled:opacity-40"
            aria-label="Zoom out"
            disabled={zoom <= MIN_ZOOM && !fitWidth}
            onClick={zoomOut}
          >
            <ZoomOut className="size-3.5" aria-hidden />
          </button>
          <span className="min-w-12 text-center font-mono text-muted-foreground">
            {fitWidth ? "Fit" : `${Math.round(zoom * 100)}%`}
          </span>
          <button
            type="button"
            className="inline-flex items-center justify-center rounded border border-border bg-secondary p-1 text-foreground hover:bg-secondary/80 disabled:opacity-40"
            aria-label="Zoom in"
            disabled={zoom >= MAX_ZOOM}
            onClick={zoomIn}
          >
            <ZoomIn className="size-3.5" aria-hidden />
          </button>
          <button
            type="button"
            className="inline-flex items-center gap-1 rounded border border-border bg-secondary px-2 py-1 text-foreground hover:bg-secondary/80"
            aria-label="Fit width"
            onClick={resetFit}
          >
            <Maximize2 className="size-3" aria-hidden />
            Fit
          </button>
        </div>
      </div>
      <div ref={scrollRef} onScroll={handleScroll} className="flex-1 min-h-0 overflow-auto p-6">
        {doc === null ? (
          <div
            className="flex h-full min-h-48 items-center justify-center gap-2 text-muted-foreground text-sm"
            aria-busy="true"
          >
            <Loader2 className="size-4 animate-spin" aria-hidden />
            <span>Rendering PDF…</span>
          </div>
        ) : (
          <div className="flex flex-col items-center gap-4">
            {topSpacer > 0 && (
              <div style={{ height: `${topSpacer}px`, flexShrink: 0 }} aria-hidden />
            )}
            {visiblePages.map((pageNumber) => (
              <PdfPageCanvas
                key={`pdf-page-${pageNumber}`}
                doc={doc}
                pageNumber={pageNumber}
                scale={zoom}
                containerWidth={containerWidth}
                fitWidth={fitWidth}
                estimatedHeight={pageHeightOf(pageNumber)}
                onMeasuredHeight={onMeasuredHeight}
              />
            ))}
            {bottomSpacer > 0 && (
              <div style={{ height: `${bottomSpacer}px`, flexShrink: 0 }} aria-hidden />
            )}
          </div>
        )}
      </div>
    </section>
  );
}

export default PdfCanvasViewer;
