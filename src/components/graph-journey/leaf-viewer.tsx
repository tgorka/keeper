/**
 * A leaf opened over the map (journey E02 S4; E02-REQ-33, E02-REQ-34, INV-14, RJ/AD-8): a floating
 * keeper viewer with its own breadcrumb from the domain's root to the row and "Back to river".
 *
 * The bytes come the way the Files pane's read-only root brings them: `graph.view_node` names the
 * row's drive entry (`locator.entry_id`, through `CoreClient`), `files_readonly_get` brings its body
 * into the device cache, and then
 *
 * - a text format (Markdown, HTML, TOML, plain…) is read back whole by `files_readonly_text` and
 *   shown by keeper's raw/rendered viewer, read-only — Markdown rendered, HTML through
 *   `html-view.ts`'s inert allowlist (no script, iframe, object or request; RJ/AD-8), anything else
 *   as text in the raw editor;
 * - any other format (a PDF) is the registry's own viewer over `keeper-hq-file://`, as the Files
 *   pane mounts it.
 *
 * Which viewer is the registry's answer (`resolveViewer`) for the row's title when it has an
 * extension, else for its locator's format. Nothing here renders a byte as markup. Closing it (Esc,
 * the close button, Back to river) changes nothing on the map.
 */
import { openUrl } from "@tauri-apps/plugin-opener";
import { ArrowLeft, FileText, X } from "lucide-react";
import { type KeyboardEvent, type MouseEvent, useEffect, useMemo, useRef, useState } from "react";
import { safeHref } from "@/components/viewers/html-view";
import { RawRenderedView } from "@/components/viewers/raw-rendered-view";
import { TextEditorSurface } from "@/components/viewers/text-viewer";
import { type CoreClient, coreClient, isCoreError } from "@/lib/core";
import type { DomainVm, GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { filesReadonlyGet, filesReadonlyText } from "@/lib/ipc/client";
// The registry's leaf modules by name; its components only through the index, loaded when a
// format needs one (`read`): `components.tsx` and the index import each other through the viewers,
// and a static edge from this lazy chunk to one of them would split the pair across chunks.
import { readOnlyFileUrl } from "@/lib/viewers/file-asset-url";
import { extensionOf, resolveViewer } from "@/lib/viewers/registry";
import type { ViewerComponent, ViewerEntry, ViewerFile } from "@/lib/viewers/types";
import { UnknownViewer } from "@/lib/viewers/unknown-viewer";
import { Breadcrumb } from "./breadcrumb";

/** A row with no drive file behind it. */
export const NO_FILE_SENTENCE = "This entry has no file to show.";
/** A failed read, when the failure carries no sentence of its own. */
export const UNREADABLE_SENTENCE = "keeper could not bring this file to this device.";

/** The extension a locator's format reads as, when the row's title has none. */
const FORMAT_EXTENSIONS: Record<string, string> = {
  markdown: "md",
  html: "html",
  pdf: "pdf",
  toml: "toml",
};

/**
 * The file name the registry resolves a row on. The locator's format decides first (`markdown` →
 * `.md`, `html` → `.html`, `pdf` → `.pdf`, `toml` → `.toml`): it is the drive's word for what the
 * bytes are, where a title is only a person's name for them. Without a format keeper knows, the
 * title's own extension, else `.txt`.
 */
export function leafFileName(title: string, format: string | null | undefined): string {
  const known = FORMAT_EXTENSIONS[(format ?? "").toLowerCase()];
  const own = extensionOf(title);
  if (known !== undefined) return own === known ? title : `${title}.${known}`;
  return own !== null ? title : `${title}.txt`;
}

/** The viewers that draw a read-only root's file from the cache: text, media, and a PDF. */
const FROM_CACHE: ReadonlySet<string> = new Set(["text", "image", "video", "audio"]);

/**
 * Whether the viewer for `entry` can draw a file of a read-only root at all: text (read whole),
 * an image, a video or a sound, or a PDF (over `keeper-hq-file://`). Any other — an unknown format,
 * a document keeper draws only from a synced folder, a transcript — shows a sentence from the name
 * alone, so nothing is brought to this device for it.
 */
export function readsBody(entry: ViewerEntry): boolean {
  if (entry.viewer === "document") return entry.format === "pdf";
  return FROM_CACHE.has(entry.viewer);
}

/** What the viewer says of a format it cannot draw here. */
export const NOT_HERE_SENTENCE = "keeper cannot show this kind of file here.";

/** The viewer's file: a read-only root's entry, served from the cache by its domain and id. */
export function leafViewerFile(domain: string, entryId: string, name: string): ViewerFile {
  return {
    name,
    kind: "file",
    relativePath: "",
    profileId: null,
    absolutePath: null,
    sizeLabel: null,
    openWith: null,
    writeCaveat: null,
    writeCaveatShort: null,
    writeRefusal: null,
    assetUrl: readOnlyFileUrl(domain, entryId),
  };
}

/** The reasons `files_readonly_text` refuses a body that is here: the unknown viewer says so. */
const NOT_SHOWN = new Set(["too_large", "not_text"]);

type Shown =
  | { kind: "loading" }
  | { kind: "no-file" }
  | { kind: "failed"; sentence: string; retryable: boolean }
  | { kind: "text"; file: ViewerFile; entry: ViewerEntry; text: string }
  | { kind: "refused"; file: ViewerFile; entry: ViewerEntry; sentence: string }
  | { kind: "asset"; file: ViewerFile; entry: ViewerEntry; Component: ViewerComponent };

/**
 * Whether asking again may succeed: the Core API's `retryable`, the shell's `retriable`; a failure
 * that says neither (a dropped connection, a thrown error) is worth a Retry.
 */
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

/**
 * Read what the viewer shows for `node`: its entry, the body brought into the cache, then its text
 * or its format's viewer. The caller drops an answer that arrives after it moved on.
 */
async function read(client: CoreClient, domain: DomainVm, node: GraphRiverNodeVm): Promise<Shown> {
  const answer = await client.call("graph.view_node", {
    target: { server: domain.server, domain: domain.domain },
    node: node.id,
  });
  const entryId = answer.locator?.entry_id ?? null;
  if (entryId === null || entryId === "") return { kind: "no-file" };
  const name = leafFileName(node.title, answer.locator?.format);
  const file = leafViewerFile(domain.domain, entryId, name);
  const entry = resolveViewer(file);
  if (!readsBody(entry)) {
    // The registry's word for the format, from its name: nothing is brought to this device.
    return entry.viewer === "unknown"
      ? {
          kind: "asset",
          file,
          entry,
          Component: (await import("@/lib/viewers")).viewerComponentFor(file).Component,
        }
      : { kind: "refused", file, entry, sentence: NOT_HERE_SENTENCE };
  }
  await filesReadonlyGet(domain.domain, entryId);
  if (entry.viewer !== "text") {
    // The registry's own component for the format (a PDF: the document viewer over the URL).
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
  /** Esc, the close button or Back to river. */
  onClose(): void;
  /** A crumb above the row: the map travels there (the viewer closes first). */
  onJump(node: GraphRiverNodeVm, depth: number): void;
  /**
   * A `keeper://` link the file holds was clicked: the River view resolves it through
   * `link.resolve` and travels there when it names a node of the river.
   */
  onKeeperLink?(link: string): void;
  /** Open an `http(s):` or `mailto:` address outside keeper (the system opener). */
  openExternal?(url: string): Promise<void>;
}

/** What a link the file holds does when clicked: the webview itself never navigates. */
export type LinkAction =
  | { kind: "external"; url: string }
  | { kind: "keeper"; link: string }
  | { kind: "none" };

/**
 * The action for a clicked link's `href` (security review H1): `http(s):` and `mailto:` open
 * outside keeper after the person confirms the address; `keeper:` goes through `link.resolve`;
 * anything else does nothing. The sanitizer already dropped every other scheme — this is the
 * second layer, read from the attribute as it is.
 */
export function linkAction(raw: string | null): LinkAction {
  // Read again as the sanitizer reads it: the address shown and opened is the parsed one.
  const href = raw === null ? null : safeHref(raw);
  if (href === null) return { kind: "none" };
  const scheme = /^([a-zA-Z][a-zA-Z0-9+.-]*):/.exec(href)?.[1]?.toLowerCase();
  if (scheme === "http" || scheme === "https" || scheme === "mailto") {
    return { kind: "external", url: href };
  }
  if (scheme === "keeper") return { kind: "keeper", link: href };
  return { kind: "none" };
}

/** The anchor a click inside the viewer landed on, through open shadow roots. */
function anchorOf(event: MouseEvent<HTMLElement>): HTMLAnchorElement | null {
  for (const target of event.nativeEvent.composedPath()) {
    if (target instanceof HTMLAnchorElement) return target;
    if (target === event.currentTarget) break;
  }
  return null;
}

/** The address bar a clicked external link waits in: the person sees it before it opens. */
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

function Body({ shown, onRetry }: { shown: Shown; onRetry(): void }) {
  switch (shown.kind) {
    case "loading":
      return (
        <p className="journey-viewer-note" aria-busy="true">
          Opening the file…
        </p>
      );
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
    case "text":
      return (
        <RawRenderedView
          fileName={shown.file.name}
          loadedFrom={{ profileOrVaultId: null, relativePath: shown.file.assetUrl ?? "" }}
          format={shown.entry.format}
          rendered={shown.entry.rendered}
          language={shown.entry.language}
          content={shown.text}
          readOnly
          preview={{ vaultId: null }}
          editor={TextEditorSurface}
        />
      );
    case "asset": {
      const { Component } = shown;
      return <Component file={shown.file} entry={shown.entry} />;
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
}: LeafViewerProps) {
  const client = useMemo<CoreClient>(() => coreClient(), []);
  const [shown, setShown] = useState<Shown>({ kind: "loading" });
  const [external, setExternal] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const dialogRef = useRef<HTMLDivElement>(null);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `attempt` is Retry.
  useEffect(() => {
    let live = true;
    setShown({ kind: "loading" });
    read(client, domain, node).then(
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

  // The dialog takes focus as it opens; closing hands it back to the map (the River view).
  useEffect(() => {
    dialogRef.current?.focus();
  }, []);

  // Every link click in the file is keeper's, never the webview's: a navigation would take this
  // window (and the person's authority in it) to whatever the file named.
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
    if (event.key !== "Escape") return;
    event.preventDefault();
    event.stopPropagation();
    onClose();
  };

  const name =
    shown.kind === "text" || shown.kind === "asset" || shown.kind === "refused"
      ? shown.file.name
      : node.title;

  return (
    <div className="journey-viewer-backdrop">
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-label={node.title}
        tabIndex={-1}
        className="journey-viewer"
        data-testid="journey-viewer"
        onKeyDown={onKeyDown}
      >
        <header className="journey-viewer-head">
          <span className="journey-viewer-brand">keeper</span>
          <span className="journey-viewer-name">
            <FileText className="size-4 shrink-0" aria-hidden />
            <span className="truncate">{name}</span>
          </span>
          <button
            type="button"
            className="journey-viewer-close"
            aria-label="Close viewer"
            onClick={onClose}
          >
            <X className="size-4" aria-hidden />
          </button>
        </header>
        <div className="journey-viewer-crumbs">
          <Breadcrumb
            path={path}
            row={node}
            domain={domain.domain}
            onJump={(crumb, depth) => {
              onClose();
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
          <Body shown={shown} onRetry={() => setAttempt((n) => n + 1)} />
        </div>
        <footer className="journey-viewer-foot">
          <button type="button" className="journey-viewer-button" onClick={onClose}>
            <ArrowLeft className="size-3.5" aria-hidden />
            Back to river
          </button>
        </footer>
      </div>
    </div>
  );
}
