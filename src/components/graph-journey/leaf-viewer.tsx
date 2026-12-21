/**
 * A leaf file viewer (journey E02 S4, 0.14.2 E04-REQ-01..03; INV-14, RJ/AD-8): renders a drive
 * leaf inside a standalone native OS window (`standalone: true`, loaded at
 * `journey.html?link=…&mode=file`) or in dialog mode when mounted directly by tests.
 *
 * The bytes come the way the Files pane's read-only root brings them:
 * 1. `graph.view_node` names the row's drive entry (`locator.entry_id`, through `CoreClient`);
 * 2. `files_readonly_get` brings its body into the device cache (showing an animated downloading
 *    indicator when remote bytes must be fetched) and returns the entry's real filename, media
 *    type and size;
 * 3. the viewer resolves from the real filename, media type and locator format — classifying
 *    images, video and audio with their true `ViewerFile["kind"]` so `MediaViewer` draws them,
 *    Markdown notes in rendered Preview mode, HTML through `html-view.ts`'s inert allowlist (no
 *    script, iframe, object or network request), PDFs through the lazily loaded high-DPI
 *    `PdfCanvasViewer` over `files_readonly_bytes` (working cleanly on Linux WebKitGTK and macOS),
 *    and any other text format in the raw editor.
 */
import { openUrl } from "@tauri-apps/plugin-opener";
import {
  ArrowLeft,
  Copy,
  Download,
  FileText,
  FolderOpen,
  Loader2,
  RefreshCw,
  X,
} from "lucide-react";
import {
  type KeyboardEvent,
  type MouseEvent,
  Suspense,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { safeHref } from "@/components/viewers/html-view";
import { RawRenderedView } from "@/components/viewers/raw-rendered-view";
import { TextEditorSurface } from "@/components/viewers/text-viewer";
import { type CoreClient, coreClient, isCoreError } from "@/lib/core";
import type { DomainVm, GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import {
  filesReadonlyBytes,
  filesReadonlyGet,
  filesReadonlyText,
  type ReadOnlyGetVm,
} from "@/lib/ipc/client";
import { readOnlyFileUrl } from "@/lib/viewers/file-asset-url";
import { extensionOf, resolveViewer } from "@/lib/viewers/registry";
import type { ViewerComponent, ViewerEntry, ViewerFile } from "@/lib/viewers/types";
import { UnknownViewer } from "@/lib/viewers/unknown-viewer";
import { Breadcrumb } from "./breadcrumb";
import {
  menuPoint,
  RiverContextMenu,
  type RiverMenuEntry,
  type RiverMenuState,
  wantsNativeContextMenu,
} from "./context-menu";

/** A row with no drive file behind it. */
export const NO_FILE_SENTENCE = "This entry has no file to show.";
/** A failed read, when the failure carries no sentence of its own. */
export const UNREADABLE_SENTENCE = "keeper could not bring this file to this device.";
/** What the viewer says of a format it cannot draw here. */
export const NOT_HERE_SENTENCE = "keeper cannot show this kind of file here.";

/** The extension a locator's format or MIME type reads as, when the name has none. */
const FORMAT_EXTENSIONS: Record<string, string> = {
  markdown: "md",
  md: "md",
  note: "md",
  "text/markdown": "md",
  "text/x-markdown": "md",
  html: "html",
  htm: "html",
  "text/html": "html",
  pdf: "pdf",
  "application/pdf": "pdf",
  toml: "toml",
  "application/toml": "toml",
  json: "json",
  "application/json": "json",
  yaml: "yaml",
  yml: "yaml",
  "application/yaml": "yaml",
  "text/yaml": "yaml",
  csv: "csv",
  "text/csv": "csv",
  png: "png",
  "image/png": "png",
  jpg: "jpg",
  jpeg: "jpg",
  "image/jpeg": "jpg",
  webp: "webp",
  "image/webp": "webp",
  gif: "gif",
  "image/gif": "gif",
  avif: "avif",
  "image/avif": "avif",
  bmp: "bmp",
  "image/bmp": "bmp",
  heic: "heic",
  "image/heic": "heic",
  heif: "heif",
  "image/heif": "heif",
  mp4: "mp4",
  "video/mp4": "mp4",
  webm: "webm",
  "video/webm": "webm",
  mov: "mov",
  "video/quicktime": "mov",
  mp3: "mp3",
  "audio/mpeg": "mp3",
  wav: "wav",
  "audio/wav": "wav",
  "audio/x-wav": "wav",
  ogg: "ogg",
  "audio/ogg": "ogg",
  m4a: "m4a",
  "audio/mp4": "m4a",
  "audio/x-m4a": "m4a",
};

const IMAGE_EXTS = new Set(["png", "jpg", "jpeg", "webp", "gif", "avif", "bmp", "heic", "heif"]);
const VIDEO_EXTS = new Set(["mp4", "webm", "mov", "m4v", "mkv", "ogv"]);
const AUDIO_EXTS = new Set(["mp3", "wav", "ogg", "m4a", "flac", "aac", "opus"]);

/**
 * The viewer `kind` for a leaf file: images, videos and audio MUST carry their media kind so
 * `resolveViewer` routes them to `MediaViewer` (registry.ts never matches media extensions under
 * `kind: "file"`).
 */
export function leafViewerKind(
  name: string,
  format: string | null | undefined,
  mediaType?: string | null,
): ViewerFile["kind"] {
  const mime = (mediaType ?? "").trim().toLowerCase();
  if (mime.startsWith("image/") && mime !== "image/svg+xml") return "image";
  if (mime.startsWith("video/")) return "video";
  if (mime.startsWith("audio/")) return "audio";

  const fmt = (format ?? "").trim().toLowerCase();
  if (fmt === "image" || (fmt.startsWith("image/") && fmt !== "image/svg+xml")) return "image";
  if (fmt === "video" || fmt.startsWith("video/")) return "video";
  if (fmt === "audio" || fmt.startsWith("audio/")) return "audio";

  const ext = extensionOf(name);
  if (ext !== null) {
    if (IMAGE_EXTS.has(ext)) return "image";
    if (VIDEO_EXTS.has(ext)) return "video";
    if (AUDIO_EXTS.has(ext)) return "audio";
  }
  return "file";
}

/**
 * The file name the registry resolves a row on. The locator's format (or Rust entry media_type /
 * real filename) decides first (`markdown` → `.md`, `html` → `.html`, `pdf` → `.pdf`, `image/png`
 * → `.png`, …): it is the drive's word for what the bytes are, where a title is only a person's
 * name for them. Without a known format, the entry's real filename or title's own extension, else
 * `.txt`.
 */
export function leafFileName(
  title: string,
  format: string | null | undefined,
  meta?: Pick<ReadOnlyGetVm, "name" | "media_type"> | null,
): string {
  const knownFromFormat = FORMAT_EXTENSIONS[(format ?? "").trim().toLowerCase()];
  const knownFromMime = FORMAT_EXTENSIONS[(meta?.media_type ?? "").trim().toLowerCase()];
  const known = knownFromFormat ?? knownFromMime;
  const preferredBase =
    meta?.name !== undefined && meta.name.trim() !== "" ? meta.name.trim() : title;
  const own = extensionOf(title);
  const metaOwn = extensionOf(preferredBase);
  if (known !== undefined) {
    if (own === known) return title;
    if (metaOwn === known) return preferredBase;
    return `${title}.${known}`;
  }
  if (own !== null) return title;
  if (metaOwn !== null) return preferredBase;
  return `${title}.txt`;
}

/** The viewers that draw a read-only root's file from the cache: text, media, and a PDF. */
const FROM_CACHE: ReadonlySet<string> = new Set(["text", "image", "video", "audio"]);

/**
 * Whether the viewer for `entry` can draw a file of a read-only root at all: text (read whole),
 * an image, a video or a sound, or a PDF. Any other — an unknown format, a document keeper draws
 * only from a synced folder, a transcript — shows a sentence from the name alone, so nothing is
 * brought to this device for it.
 */
export function readsBody(entry: ViewerEntry): boolean {
  if (entry.viewer === "document") return entry.format === "pdf";
  return FROM_CACHE.has(entry.viewer);
}

/** Format a byte size compactly for display in the viewer header. */
function formatBytes(bytes: bigint | number | null | undefined): string | null {
  if (bytes == null) return null;
  const n = typeof bytes === "bigint" ? Number(bytes) : bytes;
  if (!Number.isFinite(n) || n < 0) return null;
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / (1024 * 1024)).toFixed(1)} MB`;
}

/** The viewer's file: a read-only root's entry, served from the cache by its domain and id. */
export function leafViewerFile(
  domain: string,
  entryId: string,
  name: string,
  kind: ViewerFile["kind"] = "file",
  sizeLabel: string | null = null,
): ViewerFile {
  return {
    name,
    kind,
    relativePath: "",
    profileId: null,
    absolutePath: null,
    sizeLabel,
    openWith: null,
    writeCaveat: null,
    writeCaveatShort: null,
    writeRefusal: null,
    assetUrl: readOnlyFileUrl(domain, entryId),
  };
}

/** The reasons `files_readonly_text` refuses a body that is here: the unknown viewer says so. */
const NOT_SHOWN = new Set(["too_large", "not_text"]);

type LoadingPhase = "resolving" | "downloading";

type Shown =
  | { kind: "loading"; phase: LoadingPhase }
  | { kind: "no-file" }
  | { kind: "failed"; sentence: string; retryable: boolean }
  | { kind: "text"; file: ViewerFile; entry: ViewerEntry; text: string }
  | { kind: "pdf"; file: ViewerFile; entry: ViewerEntry; bytes: Uint8Array }
  | { kind: "refused"; file: ViewerFile; entry: ViewerEntry; sentence: string }
  | { kind: "asset"; file: ViewerFile; entry: ViewerEntry; Component: ViewerComponent };

function retryableOf(error: unknown): boolean {
  if (isCoreError(error)) return error.retryable;
  if (typeof error === "object" && error !== null && "retriable" in error) {
    return error.retriable === true;
  }
  return true;
}

function sentenceOf(error: unknown): string {
  if (isCoreError(error) && error.message.trim() !== "") return error.message;
  if (
    typeof error === "object" &&
    error !== null &&
    "message" in error &&
    typeof error.message === "string" &&
    error.message.trim() !== ""
  ) {
    return error.message;
  }
  return UNREADABLE_SENTENCE;
}

type PdfCanvasViewerComponent =
  typeof import("@/components/viewers/pdf-canvas-viewer").PdfCanvasViewer;

let cachedPdfCanvasViewer: PdfCanvasViewerComponent | null = null;

async function loadPdfCanvasViewer(): Promise<PdfCanvasViewerComponent> {
  if (cachedPdfCanvasViewer !== null) return cachedPdfCanvasViewer;
  const mod = await import("@/components/viewers/pdf-canvas-viewer");
  cachedPdfCanvasViewer = mod.PdfCanvasViewer;
  return mod.PdfCanvasViewer;
}

/**
 * Read what the viewer shows for `node`: its entry, the body brought into the cache (reporting the
 * downloading phase so uncached remote files animate cleanly while transferring), then its text,
 * PDF bytes or media viewer.
 */
async function read(
  client: CoreClient,
  domain: DomainVm,
  node: GraphRiverNodeVm,
  onPhase: (phase: LoadingPhase) => void,
): Promise<Shown> {
  onPhase("resolving");
  const answer = await client.call("graph.view_node", {
    target: { server: domain.server, domain: domain.domain },
    node: node.id,
  });
  const entryId = answer.locator?.entry_id ?? null;
  if (entryId === null || entryId === "") return { kind: "no-file" };

  const locatorFormat = answer.locator?.format ?? null;
  const preliminaryName = leafFileName(node.title, locatorFormat);
  const preliminaryKind = leafViewerKind(preliminaryName, locatorFormat);
  const preliminaryFile = leafViewerFile(domain.domain, entryId, preliminaryName, preliminaryKind);
  const preliminaryEntry = resolveViewer(preliminaryFile);

  // When the node title already carries an explicit extension keeper does not render (e.g. `.zip`,
  // `.docx`) and no renderable locator format overrides it, skip bringing bytes to this device.
  const hasExplicitExtension = extensionOf(node.title) !== null;
  if (!readsBody(preliminaryEntry) && (hasExplicitExtension || locatorFormat !== null)) {
    return preliminaryEntry.viewer === "unknown"
      ? {
          kind: "asset",
          file: preliminaryFile,
          entry: preliminaryEntry,
          Component: (await import("@/lib/viewers")).viewerComponentFor(preliminaryFile).Component,
        }
      : {
          kind: "refused",
          file: preliminaryFile,
          entry: preliminaryEntry,
          sentence: NOT_HERE_SENTENCE,
        };
  }

  onPhase("downloading");
  const meta = await filesReadonlyGet(domain.domain, entryId);
  const name = leafFileName(node.title, locatorFormat, meta);
  const kind = leafViewerKind(name, locatorFormat, meta?.media_type);
  const sizeLabel = formatBytes(meta?.size_bytes);
  const file = leafViewerFile(domain.domain, entryId, name, kind, sizeLabel);
  const entry = resolveViewer(file);

  if (!readsBody(entry)) {
    return entry.viewer === "unknown"
      ? {
          kind: "asset",
          file,
          entry,
          Component: (await import("@/lib/viewers")).viewerComponentFor(file).Component,
        }
      : { kind: "refused", file, entry, sentence: NOT_HERE_SENTENCE };
  }

  if (entry.viewer === "document" && entry.format === "pdf") {
    try {
      const buffer = await filesReadonlyBytes(domain.domain, entryId);
      if (buffer instanceof ArrayBuffer && buffer.byteLength > 0) {
        await loadPdfCanvasViewer();
        return { kind: "pdf", file, entry, bytes: new Uint8Array(buffer) };
      }
    } catch (error: unknown) {
      // For PDFs over the 50 MiB binary IPC cap (`too_large`), fall back to `DocumentViewer`
      // (`<embed>`) rather than refusing so large PDFs still open on macOS (0.14.2 review L2).
      if (isCoreError(error) && error.reason !== "too_large" && NOT_SHOWN.has(error.reason)) {
        return { kind: "refused", file, entry, sentence: error.message };
      }
      // If binary IPC is unavailable (e.g., stubbed unit test) or PDF exceeds cap, fall back.
    }
    const { viewerComponentFor } = await import("@/lib/viewers");
    const resolved = viewerComponentFor(file);
    return { kind: "asset", file, entry: resolved.entry, Component: resolved.Component };
  }

  if (entry.viewer !== "text") {
    const { viewerComponentFor } = await import("@/lib/viewers");
    const resolved = viewerComponentFor(file);
    return { kind: "asset", file, entry: resolved.entry, Component: resolved.Component };
  }

  try {
    const { text } = await filesReadonlyText(domain.domain, entryId);
    return { kind: "text", file, entry, text };
  } catch (error: unknown) {
    if (isCoreError(error) && NOT_SHOWN.has(error.reason)) {
      return { kind: "refused", file, entry, sentence: error.message };
    }
    throw error;
  }
}

export interface LeafViewerProps {
  domain: DomainVm;
  /** The row opened. */
  node: GraphRiverNodeVm;
  /** The path from the domain's root to the row's stone: the breadcrumb ends with the row. */
  path: readonly GraphRiverNodeVm[];
  /** Esc, the close button or Back to river (ignored when `standalone` is true unless provided). */
  onClose(): void;
  /** A crumb above the row: the map travels there (or opens that collection in standalone mode). */
  onJump(node: GraphRiverNodeVm, depth: number): void;
  /**
   * A `keeper://` link the file holds was clicked: resolved through `link.resolve`.
   */
  onKeeperLink?(link: string): void;
  /** Open an `http(s):` or `mailto:` address outside keeper (the system opener). */
  openExternal?(url: string): Promise<void>;
  /**
   * When true, fills the entire native standalone OS window (0.14.2 E04-REQ-01) with no floating
   * modal backdrop or "Back to river" footer.
   */
  standalone?: boolean;
  /** Optional callback fired whenever the resolved filename changes (updates standalone window title). */
  onResolvedName?(name: string): void;
}

/** What a link the file holds does when clicked: the webview itself never navigates. */
export type LinkAction =
  | { kind: "external"; url: string }
  | { kind: "keeper"; link: string }
  | { kind: "none" };

export function linkAction(raw: string | null): LinkAction {
  const href = raw === null ? null : safeHref(raw);
  if (href === null) return { kind: "none" };
  const scheme = /^([a-zA-Z][a-zA-Z0-9+.-]*):/.exec(href)?.[1]?.toLowerCase();
  if (scheme === "http" || scheme === "https" || scheme === "mailto") {
    return { kind: "external", url: href };
  }
  if (scheme === "keeper") return { kind: "keeper", link: href };
  return { kind: "none" };
}

function anchorOf(event: MouseEvent<HTMLElement>): HTMLAnchorElement | null {
  for (const target of event.nativeEvent.composedPath()) {
    if (target instanceof HTMLAnchorElement) return target;
    if (target === event.currentTarget) break;
  }
  return null;
}

function ExternalLink({
  url,
  onOpen,
  onCancel,
}: {
  url: string;
  onOpen(): void;
  onCancel(): void;
}) {
  return (
    <div className="journey-viewer-link" role="alertdialog" aria-label="Open a link outside keeper">
      <p>
        Open <span className="journey-viewer-url">{url}</span> outside keeper?
      </p>
      <button type="button" className="journey-viewer-button" onClick={onOpen}>
        Open
      </button>
      <button type="button" className="journey-viewer-button" onClick={onCancel}>
        Cancel
      </button>
    </div>
  );
}

function LoadingState({ phase, title }: { phase: LoadingPhase; title: string }) {
  const downloading = phase === "downloading";
  return (
    <div
      className="journey-viewer-loading"
      data-testid="journey-viewer-loading"
      data-phase={phase}
      aria-busy="true"
      role="status"
    >
      <div className="journey-viewer-spinner-wrap" aria-hidden>
        {downloading ? (
          <Download className="journey-viewer-spinner-icon" />
        ) : (
          <Loader2 className="journey-viewer-spinner-icon journey-spin" />
        )}
        <span className="journey-viewer-ring" />
      </div>
      <p className="journey-viewer-loading-title">
        {downloading ? `Downloading “${title}”…` : `Opening “${title}”…`}
      </p>
      <p className="journey-viewer-loading-sub">
        {downloading
          ? "Bringing this file to your device so keeper can render it."
          : "Checking file details…"}
      </p>
      <div className="journey-viewer-progress-track" aria-hidden>
        <div className="journey-viewer-progress-bar" />
      </div>
    </div>
  );
}

function Body({ shown, title, onRetry }: { shown: Shown; title: string; onRetry(): void }) {
  switch (shown.kind) {
    case "loading":
      return <LoadingState phase={shown.phase} title={title} />;
    case "no-file":
      return <p className="journey-viewer-note">{NO_FILE_SENTENCE}</p>;
    case "failed":
      return (
        <div className="journey-viewer-note" role="alert">
          <p>{shown.sentence}</p>
          {shown.retryable && (
            <button type="button" className="journey-viewer-button" onClick={onRetry}>
              Retry
            </button>
          )}
        </div>
      );
    case "refused":
      return <UnknownViewer file={shown.file} entry={shown.entry} reason={shown.sentence} />;
    case "pdf": {
      const PdfViewer = cachedPdfCanvasViewer;
      if (PdfViewer === null) {
        return <LoadingState phase="resolving" title={shown.file.name} />;
      }
      return (
        <Suspense fallback={<LoadingState phase="resolving" title={shown.file.name} />}>
          <PdfViewer bytes={shown.bytes} title={shown.file.name} />
        </Suspense>
      );
    }
    case "text":
      return (
        <div className="flex h-full min-h-0 flex-1 flex-col">
          <RawRenderedView
            fileName={shown.file.name}
            loadedFrom={{ profileOrVaultId: null, relativePath: shown.file.assetUrl ?? "" }}
            format={shown.entry.format}
            rendered={shown.entry.rendered}
            language={shown.entry.language}
            content={shown.text}
            sizeLabel={shown.file.sizeLabel ?? undefined}
            readOnly
            preview={{ vaultId: null }}
            editor={TextEditorSurface}
          />
        </div>
      );
    case "asset": {
      const { Component } = shown;
      return (
        <div className="flex h-full min-h-0 flex-1 flex-col">
          <Component file={shown.file} entry={shown.entry} />
        </div>
      );
    }
  }
}

export function LeafViewer({
  domain,
  node,
  path,
  onClose,
  onJump,
  onKeeperLink,
  openExternal = openUrl,
  standalone = false,
  onResolvedName,
}: LeafViewerProps) {
  const client = useMemo<CoreClient>(() => coreClient(), []);
  const [shown, setShown] = useState<Shown>({ kind: "loading", phase: "resolving" });
  const [external, setExternal] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [menu, setMenu] = useState<RiverMenuState | null>(null);
  const containerRef = useRef<HTMLDivElement>(null);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `attempt` is Retry/Reload.
  useEffect(() => {
    let live = true;
    setShown({ kind: "loading", phase: "resolving" });
    read(client, domain, node, (phase) => {
      if (live) setShown({ kind: "loading", phase });
    }).then(
      (next) => {
        if (live) setShown(next);
      },
      (error: unknown) => {
        if (!live) return;
        logFailure("journey.viewer")(error);
        setShown({ kind: "failed", sentence: sentenceOf(error), retryable: retryableOf(error) });
      },
    );
    return () => {
      live = false;
    };
  }, [client, domain, node, attempt]);

  useEffect(() => {
    if (!standalone) containerRef.current?.focus();
  }, [standalone]);

  const name =
    shown.kind === "text" ||
    shown.kind === "pdf" ||
    shown.kind === "asset" ||
    shown.kind === "refused"
      ? shown.file.name
      : node.title;

  useEffect(() => {
    onResolvedName?.(name);
  }, [name, onResolvedName]);

  const onLinkClick = (event: MouseEvent<HTMLDivElement>) => {
    const anchor = anchorOf(event);
    if (anchor === null) return;
    event.preventDefault();
    event.stopPropagation();
    const action = linkAction(anchor.getAttribute("href"));
    if (action.kind === "external") setExternal(action.url);
    if (action.kind === "keeper") onKeeperLink?.(action.link);
  };

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (standalone || event.key !== "Escape") return;
    event.preventDefault();
    event.stopPropagation();
    onClose();
  };

  const onViewerContextMenu = (event: MouseEvent<HTMLDivElement>) => {
    if (wantsNativeContextMenu(event.target)) return;
    event.preventDefault();
    const { x, y } = menuPoint(event);
    const parent = path[path.length - 1] ?? null;
    const entries: RiverMenuEntry[] = [
      {
        kind: "item",
        id: "reload",
        label: "Reload file",
        icon: <RefreshCw className="size-3.5" />,
        onSelect: () => setAttempt((n) => n + 1),
      },
    ];
    if (parent !== null) {
      entries.push({
        kind: "item",
        id: "parent",
        label: `Open ${parent.title} in river`,
        icon: <FolderOpen className="size-3.5" />,
        onSelect: () => {
          if (!standalone) onClose();
          onJump(parent, path.length);
        },
      });
    }
    entries.push(
      { kind: "separator", id: "sep-copy" },
      {
        kind: "item",
        id: "copy-name",
        label: "Copy file name",
        icon: <Copy className="size-3.5" />,
        onSelect: () => void navigator.clipboard?.writeText(name).catch(() => {}),
      },
      {
        kind: "item",
        id: "copy-link",
        label: "Copy keeper link",
        icon: <Copy className="size-3.5" />,
        onSelect: () => void navigator.clipboard?.writeText(node.link).catch(() => {}),
      },
    );
    setMenu({ x, y, label: `${name} actions`, entries });
  };

  const content = (
    <>
      <header className="journey-viewer-head">
        <span className="journey-viewer-brand">keeper</span>
        <span className="journey-viewer-name">
          <FileText className="size-4 shrink-0" aria-hidden />
          <span className="truncate">{name}</span>
        </span>
        {standalone ? (
          <button
            type="button"
            className="journey-viewer-button"
            aria-label="Reload file"
            onClick={() => setAttempt((n) => n + 1)}
          >
            <RefreshCw className="size-3.5" aria-hidden />
            Reload
          </button>
        ) : (
          <button
            type="button"
            className="journey-viewer-close"
            aria-label="Close viewer"
            onClick={onClose}
          >
            <X className="size-4" aria-hidden />
          </button>
        )}
      </header>
      <div className="journey-viewer-crumbs">
        <Breadcrumb
          path={path}
          row={node}
          domain={domain.domain}
          onJump={(crumb, depth) => {
            if (!standalone) onClose();
            onJump(crumb, depth);
          }}
        />
      </div>
      {external !== null && (
        <ExternalLink
          url={external}
          onOpen={() => {
            const url = external;
            setExternal(null);
            openExternal(url).catch(logFailure("journey.viewer.link"));
          }}
          onCancel={() => setExternal(null)}
        />
      )}
      <div
        className="journey-viewer-body"
        data-testid="journey-viewer-body"
        onClickCapture={onLinkClick}
        onAuxClickCapture={onLinkClick}
      >
        <Body shown={shown} title={name} onRetry={() => setAttempt((n) => n + 1)} />
      </div>
      {!standalone && (
        <footer className="journey-viewer-foot">
          <button type="button" className="journey-viewer-button" onClick={onClose}>
            <ArrowLeft className="size-3.5" aria-hidden />
            Back to river
          </button>
        </footer>
      )}
      <RiverContextMenu menu={menu} onClose={() => setMenu(null)} />
    </>
  );

  if (standalone) {
    return (
      <section
        ref={containerRef}
        aria-label={node.title}
        className="journey-viewer journey-viewer-standalone"
        data-testid="journey-viewer"
        data-standalone="true"
        onContextMenu={onViewerContextMenu}
      >
        {content}
      </section>
    );
  }
  return (
    <div className="journey-viewer-backdrop">
      <div
        ref={containerRef}
        role="dialog"
        aria-modal="true"
        aria-label={node.title}
        tabIndex={-1}
        className="journey-viewer"
        data-testid="journey-viewer"
        onKeyDown={onKeyDown}
        onContextMenu={onViewerContextMenu}
      >
        {content}
      </div>
    </div>
  );
}
