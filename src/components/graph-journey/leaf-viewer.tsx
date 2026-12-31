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
  AppWindow,
  ArrowLeft,
  Check,
  Copy,
  Download,
  FileText,
  FolderOpen,
  History,
  Loader2,
  MessageCirclePlus,
  MessageSquarePlus,
  Minimize2,
  Pencil,
  RefreshCw,
  Save,
  Trash2,
  X,
} from "lucide-react";
import {
  type KeyboardEvent,
  lazy,
  type MouseEvent,
  Suspense,
  type SyntheticEvent,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import { flushSync } from "react-dom";
import { useStore } from "zustand";
import {
  UnreadableDraftBanner,
  UnreadableDraftBannerHost,
} from "@/components/files/unreadable-drafts";
import { safeHref } from "@/components/viewers/html-view";
import type {
  LiveEditorBridge,
  LiveFileSession,
  LiveFileState,
  RawLiveJoinAnswer,
} from "@/components/viewers/live/live-file";
import { RawRenderedView } from "@/components/viewers/raw-rendered-view";
import { isOversizeForEditing, TextEditorSurface } from "@/components/viewers/text-viewer";
import { WithVersions } from "@/components/viewers/with-versions";
import { useSettingsPublication } from "@/hooks/use-settings-publication";
import { type CoreClient, coreClient, isCoreError } from "@/lib/core";
import type { DomainVm, GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { holdsClose } from "@/lib/hold-close";
import {
  companionOpen,
  connectionKeep,
  type EditedFile,
  filesDelete,
  filesDeletePlan,
  filesReadonlyBytes,
  filesReadonlyGet,
  filesReadonlyText,
  filesRename,
  type ReadOnlyGetVm,
} from "@/lib/ipc/client";
import type { KeptTextVm } from "@/lib/ipc/gen/KeptTextVm";
import { type HeldFile, holdFile, keptTextsStore } from "@/lib/kept-texts";
import { followPresses, heldSince, meantForAnother } from "@/lib/presses";
import { leafDraftsStore } from "@/lib/stores/leaf-drafts";
import { cn } from "@/lib/utils";
import type {
  PassageComment,
  PassageSelection,
  PutCommentsInChat,
} from "@/lib/viewers/comment-types";
import { readOnlyFileUrl } from "@/lib/viewers/file-asset-url";
import type { FileFrame } from "@/lib/viewers/file-frame";
import { readsBody } from "@/lib/viewers/from-cache";
import { leafViewerKind } from "@/lib/viewers/leaf-kind";
import { useMayChange } from "@/lib/viewers/may-change";
import { loadPdfCanvasViewer, type PdfCanvasViewerComponent } from "@/lib/viewers/pdf-canvas";
import { extensionOf, PLAIN_TEXT_ENTRY, resolveViewer } from "@/lib/viewers/registry";
import type { ViewerComponent, ViewerEntry, ViewerFile, ViewerHolds } from "@/lib/viewers/types";
import { UnknownViewer } from "@/lib/viewers/unknown-viewer";
import { ASK_ABOUT_FILE } from "./ask-gate";
import { Breadcrumb } from "./breadcrumb";
import {
  menuPoint,
  type RiverMenuEntry,
  type RiverMenuState,
  wantsNativeContextMenu,
} from "./context-menu";
import { actionErrorSentence, describeAnew, saveFileText } from "./drive-save";
import { BothTexts, FileOrigin, useOrigin } from "./file-origin";
import type { JourneyActionOutcome, JourneyActionRequest } from "./journey-action-dialog";
import type { HostFrame, HostStand } from "./open-file/frame-store";
import { type LeafActs, leafSays } from "./open-file/leaf-says";
import type { JourneyFilesShell } from "./shell-port";

export { leafViewerKind };

/** A row with no drive file behind it. */
export const NO_FILE_SENTENCE = "This entry has no file to show.";
/** A failed read, when the failure carries no sentence of its own. */
export const UNREADABLE_SENTENCE = "keeper could not bring this file to this device.";
/** What the viewer says of a format it cannot draw here. */
export const NOT_HERE_SENTENCE = "keeper cannot show this kind of file here.";
/** Why no older version may be put back while the file has unsaved text. */
export const RESTORE_AFTER_SAVE = "Save your changes first, or reload the file to discard them.";
/** Why no variant is made while the file has unsaved text: it would start without it. */
export const VARIANT_AFTER_SAVE = "Save the file first: a variant starts as what is saved.";
/** Why no text may be chosen while the file has unsaved text of its own. */
export const CHOOSE_AFTER_SAVE = "Save your changes first, or reload the file to discard them.";
/** A version came back while the person went on writing: their text stays, and is not saved. */
export const RESTORED_UNDER_EDIT =
  "An older version was restored while you were writing. Here is your text, not the file's: save it to make it the newest version, or reload the file.";
/** Over unsaved text that came back to a file someone else changed meanwhile (INV-3). */
export const CHANGED_MEANWHILE =
  "This file changed while you were away. Here is your unsaved text, not the file's: save again to replace the file, or reload to see the newer version.";
/** The person typed on while a save ran that was to be the last thing here: nothing goes on over that. */
export const TYPED_MEANWHILE =
  "Saved, and you typed more meanwhile. That is not saved yet, so the file stays open.";
/** Over unsaved text when the open file changed on disk or by an agent (story 1.5, C1-REQ-18). */
export const CHANGED_ON_DISK =
  "This file changed while you have unsaved edits. Your edits are still here.";

/** Over what this device has of a file and the drive has not got yet. */
export const NOT_SENT_YET =
  "Not sent yet: this is what was last saved on this device. The drive gets it once its server can be reached and takes it.";

/** Over the drive's text, where what was saved here after it cannot be shown: why, and what to do. */
export const NOT_SHOWN_HERE: Record<string, string> = {
  waits:
    "A newer version of this file was saved on this device and waits to be sent, and keeper cannot show it yet. This is the drive's version. Reload the file once the newer one is sent; until then nothing can be saved over it.",
  lost: "What was last saved of this file on this device was changed or removed before it was sent, so keeper cannot show or send it. This is the drive's version, and you can go on from it.",
  unknown:
    "keeper cannot read what waits to be sent on this device, so a newer version of this file may be among it. This is the drive's version. Nothing can be saved until that is readable: restart keeper, and if this stays, copy your text elsewhere.",
};
/** A save over words that wait here and that this text was not made from. */
export const NOT_OVER_WAITING =
  "Not saved: another version of this file was saved on this device and waits to be sent. Your text stays here. Save it again once that one is sent, or copy it into a new file.";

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
  docx: "docx",
  "application/vnd.openxmlformats-officedocument.wordprocessingml.document": "docx",
  pptx: "pptx",
  "application/vnd.openxmlformats-officedocument.presentationml.presentation": "pptx",
  xlsx: "xlsx",
  "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet": "xlsx",
  "image/svg+xml": "svg",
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

/** Whether `name`'s own extension already maps to `known` under {@link FORMAT_EXTENSIONS}. */
function hasKnownExtension(name: string, known: string): boolean {
  const own = extensionOf(name);
  if (own === null) return false;
  return own === known || FORMAT_EXTENSIONS[own] === known;
}

/**
 * The file name the viewer resolves on: derived ONLY from the file's own name (`meta.name`), the
 * locator's format, and the media type — NEVER from the node's title (C1-REQ-07).
 *
 * When the drive supplies an explicit format or media type that disagrees with the filename's
 * extension (e.g. `format: "markdown"` over `evil.html`), the drive's format still wins (security
 * review L8).
 */
export function leafViewerName(
  format: string | null | undefined,
  meta?: Pick<ReadOnlyGetVm, "name" | "media_type"> | null,
): string {
  const knownFromFormat = FORMAT_EXTENSIONS[(format ?? "").trim().toLowerCase()];
  const knownFromMime = FORMAT_EXTENSIONS[(meta?.media_type ?? "").trim().toLowerCase()];
  const known = knownFromFormat ?? knownFromMime;
  const ownName = meta?.name !== undefined ? meta.name.trim() : "";
  if (ownName !== "") {
    if (known !== undefined && !hasKnownExtension(ownName, known)) {
      return `${ownName}.${known}`;
    }
    return ownName;
  }
  if (known !== undefined) {
    return `file.${known}`;
  }
  return "";
}

/**
 * The display file name for a leaf viewer header. Prefers the entry's real filename (`meta.name`)
 * when available; falls back to `title` (suffixed with the known format extension when present)
 * only when the backend supplied no filename metadata.
 */
export function leafFileName(
  title: string,
  format: string | null | undefined,
  meta?: Pick<ReadOnlyGetVm, "name" | "media_type"> | null,
): string {
  const knownFromFormat = FORMAT_EXTENSIONS[(format ?? "").trim().toLowerCase()];
  const knownFromMime = FORMAT_EXTENSIONS[(meta?.media_type ?? "").trim().toLowerCase()];
  const known = knownFromFormat ?? knownFromMime;
  const ownName = meta?.name !== undefined ? meta.name.trim() : "";
  if (ownName !== "") {
    if (known !== undefined && !hasKnownExtension(ownName, known)) {
      return `${ownName}.${known}`;
    }
    return ownName;
  }
  if (known !== undefined) {
    return hasKnownExtension(title, known) ? title : `${title}.${known}`;
  }
  return title;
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
  server?: string,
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
    drive: { server, domain, entryId },
  };
}

/** The file read again: a picture of the same address would come from the webview's memory. */
const anew = (file: ViewerFile, attempt: number): ViewerFile => ({
  ...file,
  assetUrl: `${file.assetUrl}?v=${attempt}`,
});

/** The reasons `files_readonly_text` refuses a body that is here: the unknown viewer says so. */
const NOT_SHOWN = new Set(["too_large", "not_text"]);

type LoadingPhase = "resolving" | "downloading";

type Shown =
  | { kind: "loading"; phase: LoadingPhase }
  | { kind: "no-file" }
  | { kind: "failed"; sentence: string; retryable: boolean }
  | {
      kind: "text";
      entryId: string;
      /** The entry it was opened by: a file recreated by a save has another, at the same path. */
      openedId: string;
      file: ViewerFile;
      entry: ViewerEntry;
      text: string;
      /** The drive its media blocks are resolved in; `null` while that has no folder on this device. */
      driveId: string | null;
      unsent?: string;
      /** Why something newer that was saved here is not what is shown. */
      notShown?: string;
    }
  | {
      kind: "pdf";
      entryId: string;
      file: ViewerFile;
      entry: ViewerEntry;
      bytes: Uint8Array;
      unsent?: string;
    }
  | { kind: "refused"; entryId: string; file: ViewerFile; entry: ViewerEntry; sentence: string }
  | {
      kind: "asset";
      entryId: string;
      file: ViewerFile;
      entry: ViewerEntry;
      Component: ViewerComponent;
      /** The content of what is shown, while it waits on this device to be sent. */
      unsent?: string;
    };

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

let cachedPdfCanvasViewer: PdfCanvasViewerComponent | null = null;
type CommentsPanelComponent =
  typeof import("@/components/viewers/comments/comments-panel").CommentsPanel;
let cachedCommentsPanel: CommentsPanelComponent | null = null;
const KeptOffer = lazy(() => import("./kept-offer"));
type ActionDialogComponent = typeof import("./journey-action-dialog").JourneyActionDialog;
let cachedActionDialog: ActionDialogComponent | null = null;
type LiveStatusBarComponent = typeof import("@/components/viewers/live/live-file").LiveStatusBar;
let cachedLiveStatusBar: LiveStatusBarComponent | null = null;
type ContextMenuView = typeof import("./river-menu").RiverContextMenu;
const logLeafFailure = logFailure("journey.leafViewer");

async function ensurePdfCanvasViewer(): Promise<PdfCanvasViewerComponent> {
  if (cachedPdfCanvasViewer !== null) return cachedPdfCanvasViewer;
  cachedPdfCanvasViewer = await loadPdfCanvasViewer();
  return cachedPdfCanvasViewer;
}

/**
 * Read what the viewer shows for `node`: its entry, the body brought into the cache (reporting the
 * downloading phase when it is not here), then its text, PDF bytes or media viewer. `ofEntry` is a file
 * the map has no node for: what it is, its own name and media type say.
 *
 * A body that is here is handed out only once the server lets this person have it, and that is asked
 * for the file and again for its text (`Files::may_hand_out`, 119.6). So both are asked at once where the
 * drive says it is a text; an HTML file may be a page of Keeperbook, which is none. A body that is not
 * here is refused before anybody is asked: that alone is a download.
 */
async function read(
  client: CoreClient,
  domain: DomainVm,
  node: GraphRiverNodeVm,
  onPhase: (phase: LoadingPhase) => void,
  onEntryId?: (entryId: string) => void,
  ofEntry?: string,
): Promise<Shown> {
  onPhase("resolving");
  const { locator } =
    ofEntry === undefined
      ? await client.call("graph.view_node", {
          target: { server: domain.server, domain: domain.domain },
          node: node.id,
        })
      : { locator: { entry_id: ofEntry, format: null } };
  const entryId = locator?.entry_id ?? null;
  if (entryId === null || entryId === "") return { kind: "no-file" };
  onEntryId?.(entryId);

  const locatorFormat = locator?.format ?? null;
  // When the drive's locator format itself names a format keeper cannot draw from cache (e.g.
  // `docx`, `pptx`, `xlsx`), skip bringing bytes to this device. Never decide from `node.title`:
  // a title like `Release 0.14.2` is not a file extension (C1-REQ-07).
  let asText = false;
  if (locatorFormat !== null) {
    const preliminaryViewerName = leafViewerName(locatorFormat);
    const preliminaryKind = leafViewerKind(preliminaryViewerName, locatorFormat);
    const preliminaryEntry = resolveViewer({
      name: preliminaryViewerName,
      kind: preliminaryKind,
    });
    if (!readsBody(preliminaryEntry)) {
      const preliminaryName = leafFileName(node.title, locatorFormat);
      const preliminaryFile = leafViewerFile(
        domain.domain,
        entryId,
        preliminaryName,
        preliminaryKind,
      );
      return {
        kind: "refused",
        entryId,
        file: preliminaryFile,
        entry: preliminaryEntry,
        sentence: NOT_HERE_SENTENCE,
      };
    }
    asText = preliminaryEntry.viewer === "text" && preliminaryEntry.format !== "html";
  }

  const readText = () => filesReadonlyText(domain.domain, entryId);
  const notHere = (error: unknown) => isCoreError(error) && error.reason === "not_cached";
  let coming = true;
  const early = asText ? readText() : null;
  early?.catch((error: unknown) => {
    if (coming && notHere(error)) onPhase("downloading");
  });
  const got = await filesReadonlyGet(domain.domain, entryId);
  // Of a file without a node the title is its own name in the drive, and no words of a person's.
  const meta =
    ofEntry === undefined || got?.name
      ? got
      : {
          media_type: null,
          size_bytes: null,
          fetched: false,
          drive_id: null,
          ...got,
          name: node.title,
        };
  coming = false;
  const viewerName = leafViewerName(locatorFormat, meta);
  const name = leafFileName(node.title, locatorFormat, meta);
  const kind = leafViewerKind(viewerName, locatorFormat, meta?.media_type);
  const sizeLabel = formatBytes(meta?.size_bytes);
  const file = leafViewerFile(domain.domain, entryId, name, kind, sizeLabel, domain.server);
  const entry = resolveViewer({ name: viewerName, kind });

  if (!readsBody(entry)) {
    return { kind: "refused", entryId, file, entry, sentence: NOT_HERE_SENTENCE };
  }

  // A page of Keeperbook tells by itself what of it is not sent.
  const unsent = entry.viewer === "keeperbook-page" ? undefined : meta?.unsent;
  if (entry.viewer === "document" && entry.format === "pdf") {
    try {
      const buffer = await filesReadonlyBytes(domain.domain, entryId);
      if (buffer instanceof ArrayBuffer && buffer.byteLength > 0) {
        await ensurePdfCanvasViewer();
        const bytes = new Uint8Array(buffer);
        return { kind: "pdf", entryId, file, entry, bytes, unsent };
      }
    } catch (error: unknown) {
      // For PDFs over the 50 MiB binary IPC cap (`too_large`), fall back to `DocumentViewer`
      // (`<embed>`) rather than refusing so large PDFs still open on macOS (0.14.2 review L2).
      if (isCoreError(error) && error.reason !== "too_large" && NOT_SHOWN.has(error.reason)) {
        return { kind: "refused", entryId, file, entry, sentence: error.message };
      }
      // If binary IPC is unavailable (e.g., stubbed unit test) or PDF exceeds cap, fall back.
    }
    const { resolveViewerComponent } = await import("@/lib/viewers");
    const Component = resolveViewerComponent(entry);
    return { kind: "asset", entryId, file, entry, Component, unsent };
  }

  if (entry.viewer !== "text" && entry.viewer !== "unknown") {
    const { resolveViewerComponent } = await import("@/lib/viewers");
    const Component = resolveViewerComponent(entry);
    return { kind: "asset", entryId, file, entry, Component, unsent };
  }

  try {
    // What was brought just now, or mended, is read as it is now.
    const {
      text,
      unsent,
      not_shown: notShown,
    } = await (early === null || meta?.fetched
      ? readText()
      : early.catch((error: unknown) => {
          if (notHere(error)) return readText();
          throw error;
        }));
    // A page that lost the ending of its name in a rename says itself what it is.
    if (entry.format === "html") {
      const page = (await import("@/lib/viewers/page-by-its-text")).pageByItsText(text);
      if (page) return { kind: "asset", entryId, file, ...page };
    }
    // An unregistered extension or extensionless file whose bytes are valid UTF-8 opens as
    // editable plain text (C1-REQ-05); non-UTF-8 or >2 MiB falls into `refused` below.
    const resolvedEntry = entry.viewer === "unknown" ? PLAIN_TEXT_ENTRY : entry;
    const driveId = meta?.drive_id ?? null;
    const opened = { entryId, openedId: entryId, file, entry: resolvedEntry };
    return { kind: "text", ...opened, text, driveId, unsent, notShown };
  } catch (error: unknown) {
    if (isCoreError(error) && NOT_SHOWN.has(error.reason)) {
      return { kind: "refused", entryId, file, entry, sentence: error.message };
    }
    throw error;
  }
}

export interface LeafViewerProps {
  domain: DomainVm;
  /** The row opened. */
  node: GraphRiverNodeVm;
  /**
   * It was opened as this entry of its drive, for the map had no node for it: then `node` above is its name
   * alone, and stays what it is for as long as the file is open (`src/lib/leaf-key.ts`). `node` here is what the
   * map has got for it since. Until then nothing is offered that acts on a node.
   */
  entry?: { readonly id: string; readonly node: GraphRiverNodeVm | null };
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
  /**
   * When true, fills the in-app `FileWorkspace` covering the map (epic-open-and-read, story 1.3)
   * without a modal backdrop or 52rem dialog cap, while keeping Escape, Close and Back to river.
   */
  embedded?: boolean;
  /**
   * Optional action to pop this file out into a separate OS window (C1-REQ-12); shown in the
   * header and viewer context menu when the host supports separate file windows.
   */
  onOpenInWindow?(): void;
  /** Optional callback fired whenever the resolved filename changes (updates standalone window title). */
  onResolvedName?(name: string): void;
  /** Optional callback fired after this file is renamed or deleted from inside the viewer. */
  onMutated?(outcome: JourneyActionOutcome): void;
  /**
   * Optional thread id passed to `companion_open { threadId, prompt }` when putting passage
   * comments into the chat (story 1.4, CV/AD-9).
   */
  commentThreadId?: string;
  /**
   * Optional handler that receives the finished comments draft (at most 8,000 characters) instead
   * of opening the companion window (story 1.5 feeds the docked chat composer here; story 6.7
   * feeds the docked room composer when the rooms side is active).
   */
  onPutCommentsInChat?: PutCommentsInChat;
  /** Optional label for the comments hand-over button ("Put in the chat" vs "Put in the room"). */
  commentDestinationLabel?: string;
  /** Called once the file's drive entry id and display name resolve (story 6.7). */
  onFileResolved?: (info: { entryId: string | null; fileName?: string }) => void;
  /** Called when the person's read access to this open file ends (story 6.7). */
  onFileAccessLost?: (sentence?: string) => void;
  /**
   * The frame it stands in on the map (D-115): where its bar stands, this draws no head, path or foot and
   * says there what they would. Absent in a window of its own.
   */
  frame?: HostFrame;
  /** Whether a text's media blocks have their player here (`JourneyShell.playsMedia`). */
  playsMedia?: boolean;
  /** Optional River frame action for unbarred, non-standalone leaves (shown once beside Back). */
  onAskAboutFile?(options?: { keyboard?: boolean }): void;
  askHint?: string;
  linuxAskShortcuts?: boolean;
}

const NEVER = () => () => {};
const NOWHERE = () => null;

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
          : "Your server is asked first…"}
      </p>
      <div className="journey-viewer-progress-track" aria-hidden>
        <div className="journey-viewer-progress-bar" />
      </div>
    </div>
  );
}

function Body({
  shown,
  title,
  draft,
  live,
  liveReadOnly,
  onChange,
  onSave,
  onRetry,
  onPassageSelect,
  views,
  fileFrame,
  onHolds,
  playsMedia,
}: {
  shown: Shown;
  title: string;
  draft: string;
  live: LiveEditorBridge | null;
  liveReadOnly: boolean;
  onChange(next: string): void;
  onSave(next: string): Promise<void>;
  onRetry(): void;
  onPassageSelect(selection: PassageSelection | null): void;
  /** Where the views of a text stand in the frame's bar. */
  views: HTMLElement | null;
  fileFrame?: FileFrame;
  onHolds(holds: ViewerHolds | null): void;
  playsMedia: boolean;
}) {
  const mayChange = useMayChange();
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
    case "text": {
      const isMarkdown = shown.entry.format === "markdown";
      const savable =
        mayChange && !liveReadOnly && shown.entry.writable && !isOversizeForEditing(shown.text);
      return (
        <div className="flex h-full min-h-0 flex-1 flex-col">
          <RawRenderedView
            fileName={shown.file.name}
            loadedFrom={{ profileOrVaultId: null, relativePath: shown.file.assetUrl ?? "" }}
            format={shown.entry.format}
            rendered={shown.entry.rendered}
            language={shown.entry.language}
            content={draft}
            sizeLabel={shown.file.sizeLabel ?? undefined}
            readOnly={!savable}
            writingTools={isMarkdown && savable}
            noteMode={isMarkdown && savable}
            onChange={savable ? onChange : undefined}
            onSave={savable ? onSave : undefined}
            preview={{ vaultId: null, mediaDrive: playsMedia ? shown.driveId : null }}
            editor={TextEditorSurface}
            onPassageSelect={onPassageSelect}
            live={live}
            viewsInto={views}
            foldProperties
          />
        </div>
      );
    }
    case "asset": {
      const { Component } = shown;
      return (
        <div className="flex h-full min-h-0 flex-1 flex-col">
          <Component
            file={shown.file}
            entry={shown.entry}
            fileFrame={fileFrame}
            onHolds={onHolds}
          />
        </div>
      );
    }
  }
}

const LEAF_FILES_SHELL: JourneyFilesShell = {
  rename: filesRename,
  deletePlan: filesDeletePlan,
  delete: filesDelete,
};

type PendingNav =
  | { kind: "close" }
  | { kind: "window" }
  | { kind: "reload" }
  | { kind: "jump"; node: GraphRiverNodeVm; depth: number }
  | { kind: "link"; link: string }
  /** The frame asks whether the file may go; where to is the frame's. */
  | { kind: "leave"; answer(may: boolean): void }
  /** The window whose map this is closes. */
  | { kind: "shut" };

export function LeafViewer({
  domain,
  node,
  entry,
  path,
  onClose,
  onJump,
  onKeeperLink,
  openExternal = openUrl,
  standalone = false,
  embedded = false,
  onOpenInWindow,
  onResolvedName,
  onMutated,
  commentThreadId,
  onPutCommentsInChat,
  commentDestinationLabel,
  onFileResolved,
  onFileAccessLost,
  frame,
  playsMedia = false,
  onAskAboutFile,
  askHint,
  linuxAskShortcuts = false,
}: LeafViewerProps) {
  const stand = useSyncExternalStore<HostStand | null>(
    frame?.subscribe ?? NEVER,
    frame?.stand ?? NOWHERE,
  );
  const barred = stand?.bar === true;
  const mayChange = useMayChange();
  const client = useMemo<CoreClient>(() => coreClient(), []);
  const [shown, setShown] = useState<Shown>({ kind: "loading", phase: "resolving" });
  const [draft, setDraft] = useState("");
  const [savedText, setSavedText] = useState("");
  const [saving, setSaving] = useState(false);
  const [saveMessage, setSaveMessage] = useState<string | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [pendingNav, showNav] = useState<PendingNav | null>(null);
  const navRef = useRef<PendingNav | null>(null);
  /** The question over unsaved text, or none. A frame whose question another one replaced hears no. */
  const setPendingNav = useCallback((nav: PendingNav | null) => {
    const before = navRef.current;
    navRef.current = nav;
    showNav(nav);
    if (before?.kind === "leave" && before !== nav) before.answer(false);
  }, []);
  /** The frame asked while the text was being saved: it hears what became of that. */
  const [leaving, setLeaving] = useState<{ answer(may: boolean): void } | null>(null);
  const [displayNameOverride, setDisplayNameOverride] = useState<string | null>(null);
  const [actionDialog, setActionDialog] = useState<JourneyActionRequest | null>(null);
  const [external, setExternal] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [menu, setMenu] = useState<RiverMenuState | null>(null);
  /** Most who read a file never ask for its menu: the first who does loads it. */
  const [ContextMenu, setContextMenu] = useState<ContextMenuView | null>(null);
  useEffect(() => {
    if (menu !== null) {
      import("./river-menu").then(
        ({ RiverContextMenu }) => setContextMenu(() => RiverContextMenu),
        logLeafFailure,
      );
    }
  }, [menu]);
  const [versionsOpen, setVersionsOpen] = useState(false);
  const [saves, setSaves] = useState(0);
  const [bothOpen, setBothOpen] = useState(false);
  const [diskConflict, setDiskConflict] = useState<{ text: string; open: boolean } | null>(null);
  const [passageSelection, setPassageSelection] = useState<PassageSelection | null>(null);
  const [comments, setComments] = useState<readonly PassageComment[]>([]);
  const [commentsAsked, setCommentsOpen] = useState(false);
  /** A comment is for a conversation, and where nothing is changed there is none to put it in. */
  const commentsOpen = mayChange && commentsAsked;
  const [commentComposing, setCommentComposing] = useState(false);
  const [CommentsPanelView, setCommentsPanelView] = useState<CommentsPanelComponent | null>(
    () => cachedCommentsPanel,
  );
  const [ActionDialogView, setActionDialogView] = useState<ActionDialogComponent | null>(
    () => cachedActionDialog,
  );
  const [liveState, setLiveState] = useState<LiveFileState | null>(null);
  /** It is known that nobody writes in this file live. Not known is what it is until the core has answered. */
  const [notLive, setNotLive] = useState(false);
  const [LiveStatusBarView, setLiveStatusBarView] = useState<LiveStatusBarComponent | null>(
    () => cachedLiveStatusBar,
  );
  const liveSessionRef = useRef<LiveFileSession | null>(null);
  const liveStateRef = useRef<LiveFileState | null>(null);
  liveStateRef.current = liveState;
  const localAfterRoleLostRef = useRef(false);
  const notLiveRef = useRef(notLive);
  notLiveRef.current = notLive;
  /** A choice between its two texts was on its way when that was told last. */
  const waited = useRef(false);
  const containerRef = useRef<HTMLDivElement>(null);
  const embeddedRef = useRef<HTMLElement>(null);
  const discardBarRef = useRef<HTMLDivElement>(null);
  const savingRef = useRef(false);
  const refreshingRef = useRef(false);
  const loadGenRef = useRef(0);
  const dirtyRef = useRef(false);
  /** The text of the file as this viewer has it: all that is said of it is said to this (`kept-texts.ts`). */
  const heldRef = useRef<HeldFile | null>(null);
  const draftRef = useRef("");
  const savedTextRef = useRef("");
  const baseTextRef = useRef("");
  const overChangedRef = useRef(false);
  const shownRef = useRef<Shown>(shown);
  shownRef.current = shown;
  const nodeRef = useRef(node);
  nodeRef.current = node;
  const entryRef = useRef(entry);
  entryRef.current = entry;
  /** The file's node on the map; `null` while it has none. */
  const known = entry === undefined ? node : entry.node;
  const itself = known ?? node;
  const onFileResolvedRef = useRef(onFileResolved);
  onFileResolvedRef.current = onFileResolved;
  const onFileAccessLostRef = useRef(onFileAccessLost);
  onFileAccessLostRef.current = onFileAccessLost;
  /** The node a file recreated by a save stands for now, in place of `node`. */
  const recreatedRef = useRef<{ of: string; id: string } | null>(null);
  /** The file that was shown last: what the list of versions is of while it is read again. */
  const openedRef = useRef<Extract<Shown, { entryId: string }> | null>(null);
  /** The text an older version was put back over: its node hears of the new one once that is read. */
  const restoredOverRef = useRef<string | null>(null);

  const nodeId = useCallback((): string | null => {
    if (recreatedRef.current?.of === nodeRef.current.id) return recreatedRef.current.id;
    const { current: entry } = entryRef;
    return entry === undefined ? nodeRef.current.id : (entry.node?.id ?? null);
  }, []);

  // biome-ignore lint/correctness/useExhaustiveDependencies: reset display name override when opening a different node.
  useEffect(() => {
    setDisplayNameOverride(null);
    setVersionsOpen(false);
    setBothOpen(false);
    setDiskConflict(null);
    setPassageSelection(null);
    setComments([]);
    setCommentsOpen(false);
    setCommentComposing(false);
    waited.current = false;
    openedRef.current = null;
    restoredOverRef.current = null;
  }, [node.id]);

  // Load the comments UI chunk only on first use (leaf-viewer chunk budget).
  useEffect(() => {
    if (!commentsOpen || cachedCommentsPanel !== null) return;
    let live = true;
    import("@/components/viewers/comments/comments-panel").then((mod) => {
      cachedCommentsPanel = mod.CommentsPanel;
      if (live) setCommentsPanelView(() => mod.CommentsPanel);
    }, logLeafFailure);
    return () => {
      live = false;
    };
  }, [commentsOpen]);

  // Load the rename/delete/variant action dialog only when first opened (keeps leaf-viewer &
  // standalone-file-window well under the 30 KB chunk budget).
  useEffect(() => {
    if (actionDialog === null || cachedActionDialog !== null) return;
    let live = true;
    import("./journey-action-dialog").then((mod) => {
      cachedActionDialog = mod.JourneyActionDialog;
      if (live) setActionDialogView(() => mod.JourneyActionDialog);
    }, logLeafFailure);
    return () => {
      live = false;
    };
  }, [actionDialog]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: keyed on scalar identity + `attempt` so parent re-renders never wipe an active draft.
  useEffect(() => {
    let live = true;
    loadGenRef.current += 1;
    setShown({ kind: "loading", phase: "resolving" });
    setSaveMessage(null);
    setSaveError(null);
    setDiskConflict(null);
    setPendingNav(null);
    read(
      client,
      { server: domain.server, domain: domain.domain },
      nodeRef.current,
      (phase) => {
        if (live) setShown({ kind: "loading", phase });
      },
      (resolvedEntryId) => {
        if (live && !standalone) {
          leafDraftsStore
            .getState()
            .setOpenLeafEntryId(domain.domain, nodeRef.current.id, resolvedEntryId);
        }
      },
      // A save may have made it again as another entry.
      entryRef.current && (openedRef.current?.entryId ?? entryRef.current.id),
    ).then(
      (next) => {
        if (!live) return;
        setShown(
          attempt === 0 || !("file" in next) ? next : { ...next, file: anew(next.file, attempt) },
        );
        const before = restoredOverRef.current;
        restoredOverRef.current = null;
        if (next.kind === "text") {
          onFileResolvedRef.current?.({ entryId: next.entryId, fileName: next.file.name });
          const its = nodeId();
          const held = holdFile(domain.domain, next.entryId, its ?? next.entryId, next.file.name);
          heldRef.current = held;
          const keptComments = held.comments;
          setComments(keptComments);
          if (keptComments.length > 0) setCommentsOpen(true);
          const kept = held.draft;
          if (kept !== null && kept.draft !== next.text) {
            baseTextRef.current = kept.baseText;
            overChangedRef.current = kept.baseText !== next.text;
            draftRef.current = kept.draft;
            savedTextRef.current = next.text;
            setDraft(kept.draft);
            setSavedText(next.text);
            if (overChangedRef.current) setSaveError(CHANGED_MEANWHILE);
          } else {
            held.saved(next.text);
            baseTextRef.current = next.text;
            overChangedRef.current = false;
            draftRef.current = next.text;
            savedTextRef.current = next.text;
            setDraft(next.text);
            setSavedText(next.text);
          }
          if (before !== null && its !== null) {
            const at = { server: domain.server, domain: domain.domain };
            describeAnew(client, at, { nodeId: its, before }, next.text).then((notice) => {
              if (live && notice !== null) setSaveError(notice);
            }, logLeafFailure);
          }
        } else {
          heldRef.current = null;
          onFileResolvedRef.current?.({
            entryId: "entryId" in next ? next.entryId : null,
            fileName: "file" in next ? next.file.name : undefined,
          });
          setComments([]);
          setCommentsOpen(false);
          setCommentComposing(false);
          setPassageSelection(null);
          baseTextRef.current = "";
          overChangedRef.current = false;
          draftRef.current = "";
          savedTextRef.current = "";
          setDraft("");
          setSavedText("");
        }
      },
      (error: unknown) => {
        if (!live) return;
        logFailure("journey.viewer")(error);
        setShown({ kind: "failed", sentence: sentenceOf(error), retryable: retryableOf(error) });
      },
    );
    return () => {
      live = false;
      heldRef.current?.close();
      heldRef.current = null;
    };
  }, [client, domain.server, domain.domain, node.id, attempt, nodeId, setPendingNav]);

  useEffect(() => {
    if (!standalone) (embedded ? embeddedRef.current : containerRef.current)?.focus();
  }, [standalone, embedded]);

  // Silent in-place refresh when the open file changes on disk or by an agent (story 1.5, C1-REQ-18).
  // While a file is live (story 6.6, C6-REQ-15), outside changes are merged by the server into
  // `files_live` and streamed via `files.live_follow`, so no "changed on disk" prompt or conflict
  // copy appears.
  const refreshInPlace = useCallback(async () => {
    if (liveStateRef.current?.active) return;
    const current = shownRef.current;
    if (current.kind !== "text" || savingRef.current || refreshingRef.current) return;
    const gen = loadGenRef.current;
    refreshingRef.current = true;
    try {
      let entryId = current.entryId;
      try {
        await filesReadonlyGet(domain.domain, entryId);
      } catch (err: unknown) {
        if (
          isCoreError(err) &&
          (err.code === "NOT_FOUND" || err.code === "PERMISSION_DENIED" || err.code === "FORBIDDEN")
        ) {
          try {
            const node = nodeId();
            const answer =
              node === null
                ? null
                : await client.call("graph.view_node", {
                    target: { server: domain.server, domain: domain.domain },
                    node,
                  });
            if (answer?.locator?.entry_id) {
              entryId = answer.locator.entry_id;
              await filesReadonlyGet(domain.domain, entryId);
            } else {
              setShown({
                kind: "failed",
                sentence: "You no longer have access to this file.",
                retryable: false,
              });
              onFileAccessLostRef.current?.("You no longer have access to this file.");
              return;
            }
          } catch (accessErr: unknown) {
            if (
              isCoreError(accessErr) &&
              (accessErr.code === "NOT_FOUND" ||
                accessErr.code === "PERMISSION_DENIED" ||
                accessErr.code === "FORBIDDEN")
            ) {
              const sentence = sentenceOf(accessErr);
              setShown({ kind: "failed", sentence, retryable: false });
              onFileAccessLostRef.current?.(sentence);
              return;
            }
            throw accessErr;
          }
        } else {
          throw err;
        }
      }
      const now = await filesReadonlyText(domain.domain, entryId);
      const { text: nextText, unsent, not_shown: notShown } = now;
      if (loadGenRef.current !== gen) return;
      setShown((prev) =>
        prev.kind === "text" && (prev.unsent !== unsent || prev.notShown !== notShown)
          ? { ...prev, unsent, notShown }
          : prev,
      );
      if (nextText === savedTextRef.current) return;

      if (entryId !== current.entryId) {
        heldRef.current?.moved(entryId, nodeId() ?? entryId);
        if (!standalone) {
          leafDraftsStore.getState().setOpenLeafEntryId(domain.domain, nodeRef.current.id, entryId);
        }
        setShown((prev) => (prev.kind === "text" ? { ...prev, entryId } : prev));
      }

      if (dirtyRef.current && draftRef.current !== nextText) {
        overChangedRef.current = true;
        savedTextRef.current = nextText;
        setSavedText(nextText);
        setSaveError(CHANGED_ON_DISK);
        setDiskConflict((prev) => ({ text: nextText, open: prev?.open ?? false }));
        return;
      }

      heldRef.current?.saved(nextText);
      savedTextRef.current = nextText;
      baseTextRef.current = nextText;
      overChangedRef.current = false;
      draftRef.current = nextText;
      setDiskConflict(null);
      setSaveError(null);
      setSavedText(nextText);
      setDraft(nextText);
      setShown((prev) => (prev.kind === "text" ? { ...prev, text: nextText } : prev));
    } catch (error: unknown) {
      logLeafFailure(error);
    } finally {
      refreshingRef.current = false;
    }
  }, [client, domain.domain, domain.server, nodeId, standalone]);

  useEffect(() => {
    let live = true;
    const watch = client.watch(
      "graph.watch",
      { target: { server: domain.server, domain: domain.domain } },
      {
        onEvent: (event) => {
          if (!live) return;
          const node = nodeId();
          if (
            event.more ||
            event.changed.length === 0 ||
            node === null ||
            event.changed.includes(node) ||
            event.changed.includes(nodeRef.current.id)
          ) {
            void refreshInPlace();
          }
        },
        onEnd: () => {},
      },
    );
    watch.started.catch(logLeafFailure);
    return () => {
      live = false;
      watch.stop();
    };
  }, [client, domain.server, domain.domain, nodeId, refreshInPlace]);

  // Automatically join live co-editing when opening a text file on a domain whose server supports
  // live files (story 6.6, C6-REQ-14, -15). Probes `files.live_join` first so servers that do not
  // know live files load zero live chunks and offer nothing at all.
  const textEntryId = shown.kind === "text" ? shown.entryId : null;
  const shownEntryId = "entryId" in shown ? shown.entryId : null;
  /** The content of what is open here, while it waits on this device to be sent. */
  const unsent = ("unsent" in shown && shown.unsent) || null;
  const notShown = (shown.kind === "text" && shown.notShown) || null;
  const isUnsent = unsent !== null || notShown !== null;
  useEffect(() => {
    // Not in a window of its own: the core has one session of a file for all of keeper's windows, and
    // the first of them to leave would close it under the other. A page of Keeperbook joins again by
    // itself; a text there is edited and saved by itself, as it always was.
    // Nor where nothing may change: it is read there, and read again as the map is told of it.
    // Nor over what the drive has not got: the live text would be the one from before it.
    setNotLive(standalone || isUnsent);
    if (textEntryId === null || standalone || !mayChange || isUnsent) {
      setLiveState(null);
      return;
    }
    let cancelled = false;
    localAfterRoleLostRef.current = false;
    // Whatever comes late is said of this text, and not of the one that is open by then.
    const held = heldRef.current;
    const target = { server: domain.server, domain: domain.domain };
    const callRaw = client.call as (op: string, input: unknown) => Promise<unknown>;
    const unsaved =
      draftRef.current !== baseTextRef.current
        ? { base_text: baseTextRef.current, draft_text: draftRef.current }
        : null;
    // Snapshot the exact text the viewer holds at join start so letters typed while
    // `files.live_join` is in flight are OT-mapped over the server's text instead of overwritten
    // (review Finding 3).
    const joinTypedBase = draftRef.current;

    void (async () => {
      let raw: RawLiveJoinAnswer;
      try {
        raw = (await callRaw("files.live_join", {
          target,
          entry_id: textEntryId,
          unsaved,
        })) as RawLiveJoinAnswer;
      } catch {
        // Older server or transport without live support -> offer nothing, load zero live chunks.
        if (!cancelled) setNotLive(true);
        return;
      }
      if (cancelled) return;
      if (raw.status === "unsupported" || raw.status === "unavailable") {
        setNotLive(true);
        setLiveState(null);
        return;
      }

      // Lazy-load the live bar, session & collab chunks ONLY now that the server answered with a
      // live state (live, read_only, too_large, offline, etc.).
      const [sessionMod, collabMod, barMod] = await Promise.all([
        import("@/components/viewers/live/live-file"),
        import("@/components/viewers/live/live-file"),
        cachedLiveStatusBar === null ? import("@/components/viewers/live/live-file") : null,
      ]);
      if (cancelled) return;
      if (barMod !== null) {
        cachedLiveStatusBar = barMod.LiveStatusBar;
        setLiveStatusBarView(() => barMod.LiveStatusBar);
      }

      const attached = sessionMod.LiveFileSession.attach(
        client,
        target,
        textEntryId,
        raw,
        {
          onState: (next) => {
            if (cancelled) return;
            setLiveState(next);
            if (next.active) {
              setDiskConflict(null);
            }
          },
          onRemoteChange: (change, nextText) => {
            if (cancelled || localAfterRoleLostRef.current) return;
            const prevText = draftRef.current;
            draftRef.current = nextText;
            setDraft(nextText);
            setDiskConflict(null);
            // Keep passage comment line anchors aligned across remote edits (Finding 1).
            setComments((prev) => {
              const next = collabMod.remapPassageComments(prev, prevText, change);
              if (next !== prev && held !== null) held.comments = next;
              return next;
            });
          },
        },
        {
          typedBaseText: joinTypedBase,
          currentViewText: draftRef.current,
        },
      );
      if (cancelled) {
        void attached.session?.leave(true, savedTextRef.current);
        return;
      }
      liveSessionRef.current = attached.session;
      setNotLive(!attached.state.active);
      setLiveState(attached.state);
      if (attached.state.active && attached.text !== null) {
        draftRef.current = attached.text;
        setDraft(attached.text);
        if (!attached.state.dirty) {
          savedTextRef.current = attached.text;
          baseTextRef.current = attached.text;
          setSavedText(attached.text);
        } else if (raw.text !== null && raw.text !== undefined && !raw.dirty) {
          savedTextRef.current = raw.text;
          baseTextRef.current = raw.text;
          setSavedText(raw.text);
        }
        overChangedRef.current = false;
        setDiskConflict(null);
        setSaveError(null);
      }
    })();

    // Flush any 250 ms coalesced edits & preserve unsaved draft if the tab/window closes
    // (review Finding 4). After role loss, prefer the local draft over the older live session.
    const persistAndFlush = () => {
      const s = liveSessionRef.current;
      const roleLost = liveStateRef.current?.roleLost === true || localAfterRoleLostRef.current;
      const localText = s !== null && !roleLost ? s.viewText() : draftRef.current;
      if (s !== null && !roleLost) void s.flushNow();
      if (localText !== savedTextRef.current) held?.write(localText, baseTextRef.current);
    };
    const onVisibilityChange = () => {
      if (document.visibilityState === "hidden") persistAndFlush();
    };
    window.addEventListener("beforeunload", persistAndFlush);
    window.addEventListener("pagehide", persistAndFlush);
    document.addEventListener("visibilitychange", onVisibilityChange);

    return () => {
      cancelled = true;
      window.removeEventListener("beforeunload", persistAndFlush);
      window.removeEventListener("pagehide", persistAndFlush);
      document.removeEventListener("visibilitychange", onVisibilityChange);
      const activeSession = liveSessionRef.current;
      liveSessionRef.current = null;
      const fallbackText = draftRef.current;
      const fallbackSaved = savedTextRef.current;
      const roleLostAtLeave =
        liveStateRef.current?.roleLost === true || localAfterRoleLostRef.current;
      if (activeSession !== null) {
        const persistDraft = (text: string, savedBase: string) => {
          if (text !== savedBase) held?.write(text, savedBase);
        };
        void activeSession
          .leave(true, fallbackSaved)
          .then((res) => {
            if (roleLostAtLeave || liveStateRef.current?.roleLost) {
              // Role was removed mid-edit: prefer local draft over the older live session snapshot.
              persistDraft(fallbackText, res.savedText || fallbackSaved);
            } else if (res.dirty) {
              persistDraft(res.text, res.savedText);
            }
          })
          .catch(() => {
            // `leave()` failed: ALWAYS keep unsaved text as a draft (Finding 4).
            persistDraft(fallbackText, fallbackSaved);
          });
      }
    };
  }, [client, domain.server, domain.domain, textEntryId, standalone, mayChange, isUnsent]);

  const liveActive = liveState?.active === true;
  // Readers watch live read-only; editors whose role was removed (roleLost) MAY keep editing
  // their unsaved text as a local draft with clear notice (Finding 5).
  const liveReadOnly = liveActive && liveState.role === "reader";
  const liveRoleLost = liveActive && liveState.roleLost;
  const liveBridge = useMemo<LiveEditorBridge | null>(() => {
    if (!liveActive || liveSessionRef.current === null || liveRoleLost) return null;
    // Re-snapshot bridge whenever `liveState` (peers/role/closed) updates.
    void liveState;
    const bridge = liveSessionRef.current.bridge();
    return {
      ...bridge,
      // Told of what is written here alone; the editor's `onChange` hears of everybody's.
      onEditChange: (change) => {
        if (heldRef.current !== null) heldRef.current.wrote = true;
        bridge.onEditChange(change);
      },
      onComposing: () => {
        if (heldRef.current !== null) heldRef.current.wrote = true;
      },
    };
  }, [liveActive, liveState, liveRoleLost]);

  const savable =
    mayChange &&
    shown.kind === "text" &&
    !liveReadOnly &&
    !liveRoleLost &&
    shown.entry.writable &&
    !isOversizeForEditing(shown.text);
  const savableRef = useRef(savable);
  savableRef.current = savable;
  const editableLocally =
    mayChange &&
    shown.kind === "text" &&
    !liveReadOnly &&
    shown.entry.writable &&
    !isOversizeForEditing(shown.text);
  const dirty =
    editableLocally && (liveActive ? liveState.dirty || draft !== savedText : draft !== savedText);
  dirtyRef.current = dirty;
  // A settings document is a whole TOML file; Rust says whether this one is. Saving is offered
  // while one may still be published, though nothing changed.
  const settingsEntry = savable && shown.entry.language === "toml" ? shown.openedId : null;
  const edited = useMemo<EditedFile | null>(
    () =>
      settingsEntry === null
        ? null
        : {
            server: domain.server,
            domain: domain.domain,
            entryId: settingsEntry,
            name: displayNameOverride ?? undefined,
          },
    [settingsEntry, domain.server, domain.domain, displayNameOverride],
  );
  const { publication, saved } = useSettingsPublication(edited, savedText);
  const canSave = dirty || (savable && publication?.again === true);

  /** What the viewer holds by itself, as a page its ink: asked before it goes, as this host asks for an unsaved text. */
  const holds = useRef<ViewerHolds | null>(null);
  const [unkept, setUnkept] = useState(false);
  const onHolds = useCallback((next: ViewerHolds | null) => {
    holds.current = next;
    setUnkept(next?.unkept ?? false);
  }, []);
  /** The way that was pressed last, while the viewer is asked. */
  const wayOut = useRef<(() => void) | null>(null);
  const askViewer = useCallback(
    (go: () => void) => {
      const asked = holds.current?.canLeave;
      if (asked === undefined) return go();
      // The frame has ways of its own beside these, and takes the last of all.
      if (frame !== undefined) return frame.ask(go);
      wayOut.current = go;
      asked().then((may) => {
        // Another one was pressed, or it has gone another way meanwhile.
        if (may && wayOut.current === go && holds.current?.canLeave === asked) go();
      }, logLeafFailure);
    },
    [frame],
  );

  /** Whether an earlier run kept a text that is in no editor: of this file or another. */
  const offered = useStore(keptTextsStore, ({ offers }) => offers.length > 0);
  /** The person goes on with it here; `false` where they wrote here meanwhile, left, or went to another file. */
  const goOnWith = (kept: KeptTextVm): boolean => {
    const held = heldRef.current;
    if (
      held === null ||
      dirtyRef.current ||
      savingRef.current ||
      !savableRef.current ||
      !notLiveRef.current ||
      liveStateRef.current?.active ||
      savedTextRef.current !== kept.baseText ||
      baseTextRef.current !== kept.baseText
    ) {
      return false;
    }
    // The person said so: from here on it is their draft, as if they had typed it.
    if (!held.putBack(kept, savedTextRef.current)) return false;
    draftRef.current = kept.text;
    setDraft(kept.text);
    return true;
  };

  // In standalone OS windows, and in a node's own window with its map, intercept the window close
  // button / Cmd+W while edits are unsaved or the viewer has what is kept nowhere, and only then: while the page holds the close it is the
  // page's to finish, so a window with nothing to lose is closed by the system alone, whatever state
  // the page is in.
  const shut = standalone ? onClose : frame?.closeWindow;
  useEffect(() => {
    const held = dirty || unkept;
    if (shut === undefined || !held || !("__TAURI_INTERNALS__" in window)) return;
    const nav: PendingNav = standalone ? { kind: "close" } : { kind: "shut" };
    return holdsClose(() => {
      const s = liveSessionRef.current;
      if (s !== null) {
        void s.flushNow().finally(() => {
          if (dirtyRef.current) setPendingNav(nav);
          else askViewer(shut);
        });
      } else if (dirtyRef.current) {
        setPendingNav(nav);
      } else {
        askViewer(shut);
      }
    });
  }, [standalone, dirty, unkept, shut, setPendingNav, askViewer]);

  // The frame asks at every way off the file. With nothing unsaved the answer is at once yes; what is
  // being saved is waited for; else the person is asked as at any way out of a file.
  const canLeave = useCallback(
    () =>
      new Promise<boolean>((answer) => {
        if (!savingRef.current && !dirtyRef.current) answer(true);
        else setLeaving({ answer });
      }),
    [],
  );
  useEffect(() => {
    if (leaving === null || saving) return;
    setLeaving(null);
    // Only read while others wrote in it live: their words go on there, and the draft keeps them too.
    const theirs = liveActive && heldRef.current?.wrote !== true;
    if (dirty && !theirs) setPendingNav({ kind: "leave", answer: leaving.answer });
    else leaving.answer(true);
  }, [leaving, saving, dirty, liveActive, setPendingNav]);

  /** What had the focus before the question took it. */
  const askedFrom = useRef<Element | null>(null);
  /** When it came, and whether a key went down on it since: what is held since before was no answer. */
  const askedAtMs = useRef(0);
  const answered = useRef(false);
  useEffect(followPresses, []);
  useLayoutEffect(() => {
    if (pendingNav === null) return;
    askedFrom.current = document.activeElement;
    askedAtMs.current = Date.now();
    answered.current = false;
  }, [pendingNav]);
  /** Enter held on what led here goes with the focus to the first button, and would press it. */
  const onlyAnswers = (event: SyntheticEvent) => {
    const { nativeEvent: made } = event;
    if (made instanceof globalThis.KeyboardEvent) {
      if (made.key !== "Enter" && made.key !== " ") return;
      if (!made.repeat) {
        answered.current = true;
        return;
      }
    } else {
      // The second click of two was for what led here, and may fall on `Discard`. A click without any press is a screen reader's.
      const click = made as globalThis.MouseEvent;
      if (
        click.detail > 0
          ? !meantForAnother(askedAtMs.current, click)
          : answered.current || !heldSince(askedAtMs.current)
      )
        return;
    }
    event.preventDefault();
    event.stopPropagation();
  };
  const asks = stand?.asks ?? 1;
  useEffect(() => {
    if (pendingNav !== null && asks > 0)
      discardBarRef.current?.querySelector<HTMLButtonElement>("button")?.focus();
  }, [pendingNav, asks]);
  /** The person stays: the question goes, and the focus is where they were. */
  const stay = () => {
    const from = askedFrom.current;
    // The frame hears it first: once the question is gone, what covered the file may cover it again.
    frame?.stays?.(from);
    flushSync(() => setPendingNav(null));
    if (frame !== undefined) return;
    const own = embedded ? embeddedRef.current : containerRef.current;
    const there = from instanceof HTMLElement && from !== document.body && from.isConnected;
    (there ? from : own)?.focus({ preventScroll: true });
  };

  const baseName =
    shown.kind === "text" ||
    shown.kind === "pdf" ||
    shown.kind === "asset" ||
    shown.kind === "refused"
      ? shown.file.name
      : itself.title;
  const name = displayNameOverride ?? baseName;

  useEffect(() => {
    onResolvedName?.(name);
  }, [name, onResolvedName]);

  const save = useCallback(
    async (nextText: string): Promise<boolean> => {
      const held = heldRef.current;
      if (shown.kind !== "text" || held === null || !savable || savingRef.current) return false;
      /** Whether the file has all that stands here. The person may go on typing while it is saved. */
      const isAll = (text: string) => {
        if (draftRef.current === text) return true;
        if (navRef.current !== null) setSaveError(TYPED_MEANWHILE);
        return false;
      };
      // While a file is live, Save checkpoints through `files.live_checkpoint` (`files.put`),
      // never creating a conflict copy (story 6.6, C6-REQ-15).
      if (liveSessionRef.current !== null && liveStateRef.current?.active) {
        const gen = loadGenRef.current;
        const session = liveSessionRef.current;
        savingRef.current = true;
        setSaving(true);
        setSaveError(null);
        setSaveMessage(null);
        try {
          const res = await session.checkpoint();
          if (loadGenRef.current !== gen) return false;
          // If role was lost or the live session ended while checkpoint was in flight, never
          // overwrite post-role-loss local typing or permit navigation based on older collab text.
          if (
            liveSessionRef.current !== session ||
            localAfterRoleLostRef.current ||
            liveStateRef.current?.roleLost === true
          ) {
            if (!res.checkpointed) {
              setSaveError(res.message ?? "keeper could not save this live file.");
            }
            return false;
          }
          draftRef.current = res.viewText;
          setDraft(res.viewText);
          if (!res.checkpointed) {
            if (held.wrote || res.viewText !== savedTextRef.current) {
              held.write(res.viewText, baseTextRef.current);
            }
            setSaveError(res.message ?? "keeper could not save this live file.");
            return false;
          }
          setSaves((n) => n + 1);
          baseTextRef.current = res.text;
          savedTextRef.current = res.text;
          // Preserve any letters typed while `checkpoint()` was in flight (Finding 3)!
          if (res.dirty || res.viewText !== res.text) {
            held.wrote = true;
            held.write(res.viewText, res.text);
          } else {
            held.saved(res.text);
            held.wrote = false;
          }
          overChangedRef.current = false;
          setDiskConflict(null);
          setSavedText(res.text);
          if (res.dirty) {
            setSaveError(res.message ?? TYPED_MEANWHILE);
            return false;
          }
          setSaveMessage(res.mergedOutside ? "Saved and merged outside changes." : "Saved.");
          if (edited !== null) await saved(edited, res.text);
          return isAll(res.text);
        } catch (error: unknown) {
          if (loadGenRef.current !== gen) return false;
          logLeafFailure(error);
          setSaveError(actionErrorSentence(error, "keeper could not save this live file."));
          return false;
        } finally {
          savingRef.current = false;
          setSaving(false);
        }
      }
      if (overChangedRef.current) {
        overChangedRef.current = false;
        setSaveError(CHANGED_MEANWHILE);
        return false;
      }
      const gen = loadGenRef.current;
      let changed = false;
      savingRef.current = true;
      setSaving(true);
      setSaveError(null);
      setSaveMessage(null);
      try {
        const its = nodeId();
        const document = its === null ? undefined : { nodeId: its, before: savedText };
        const { entryId } = shown;
        const res = await saveFileText(client, domain, entryId, nextText, document, unsent);
        // Said of the text that was saved, whoever is here and whatever is open by now.
        if (!res.conflictCopy) held.saved(nextText);
        if (res.recreated && res.entryId !== shown.entryId) {
          held.moved(res.entryId, res.nodeId ?? held.nodeId);
        }
        if (loadGenRef.current !== gen) return false;
        if (res.recreated && res.entryId !== shown.entryId) {
          if (res.nodeId) recreatedRef.current = { of: nodeRef.current.id, id: res.nodeId };
          if (!standalone) {
            leafDraftsStore
              .getState()
              .setOpenLeafEntryId(
                domain.domain,
                nodeRef.current.id,
                res.entryId,
                res.nodeId ?? undefined,
              );
          }
          setShown((prev) => (prev.kind === "text" ? { ...prev, entryId: res.entryId } : prev));
        }
        if (res.conflictCopy) {
          // The open entry holds the other device's bytes; warn without marking original clean.
          setSaveError(res.sentence);
          return false;
        }
        setShown((prev) =>
          prev.kind === "text" ? { ...prev, unsent: res.unsent, notShown: undefined } : prev,
        );
        setSaves((n) => n + 1);
        // Advance `savedText` without overwriting `draft`, preserving any characters typed in flight.
        baseTextRef.current = nextText;
        savedTextRef.current = nextText;
        held.wrote = draftRef.current !== nextText;
        // What was typed meanwhile is unsaved over the file as it is now.
        if (held.wrote) held.write(draftRef.current, nextText);
        overChangedRef.current = false;
        setDiskConflict(null);
        setSavedText(nextText);
        setSaveMessage(res.sentence);
        if (res.notice !== undefined) setSaveError(res.notice);
        // The one place here a document is published: the person's Save wrote the file. A
        // proposal wrote nothing yet, and accepting it later publishes nothing either.
        if (edited !== null && res.outcome !== "proposed") await saved(edited, nextText);
        return isAll(nextText);
      } catch (error: unknown) {
        if (loadGenRef.current !== gen) return false;
        logLeafFailure(error);
        // Another window saved it meanwhile: its text is read, and stands beside this one.
        changed = isCoreError(error) && error.reason === "files.changed";
        const failed = "keeper could not save this file.";
        setSaveError(changed ? NOT_OVER_WAITING : actionErrorSentence(error, failed));
        return false;
      } finally {
        savingRef.current = false;
        setSaving(false);
        if (changed) void refreshInPlace();
      }
    },
    [
      client,
      domain,
      shown,
      savable,
      savedText,
      edited,
      saved,
      nodeId,
      standalone,
      unsent,
      refreshInPlace,
    ],
  );

  const runNav = useCallback(
    (nav: PendingNav) => {
      overChangedRef.current = false;
      dirtyRef.current = false;
      if (navRef.current === nav) navRef.current = null;
      if (nav.kind === "leave") {
        // Whoever asked goes on at once, and looks whether a question still stands: after a save the page
        // would be drawn only later.
        flushSync(() => setPendingNav(null));
        nav.answer(true);
        return;
      }
      setPendingNav(null);
      if (nav.kind === "shut") {
        shut?.();
      } else if (nav.kind === "close") {
        onClose();
      } else if (nav.kind === "window") {
        onOpenInWindow?.();
      } else if (nav.kind === "reload") {
        setAttempt((n) => n + 1);
      } else if (nav.kind === "jump") {
        if (!standalone) onClose();
        onJump(nav.node, nav.depth);
      } else if (nav.kind === "link") {
        onKeeperLink?.(nav.link);
      }
    },
    [onClose, onJump, onKeeperLink, onOpenInWindow, standalone, shut, setPendingNav],
  );

  const guardNav = useCallback(
    (nav: PendingNav) => {
      if (dirty && !savingRef.current) {
        setPendingNav(nav);
        return;
      }
      if (!savingRef.current) askViewer(() => runNav(nav));
    },
    [dirty, runNav, setPendingNav, askViewer],
  );

  const onLinkClick = (event: MouseEvent<HTMLDivElement>) => {
    const anchor = anchorOf(event);
    if (anchor === null) return;
    event.preventDefault();
    event.stopPropagation();
    const action = linkAction(anchor.getAttribute("href"));
    if (action.kind === "external") setExternal(action.url);
    if (action.kind === "keeper" && onKeeperLink !== undefined) {
      guardNav({ kind: "link", link: action.link });
    }
  };

  const updateComments = useCallback(
    (updater: (prev: readonly PassageComment[]) => readonly PassageComment[]) => {
      setComments((prev) => {
        const next = updater(prev);
        if (heldRef.current !== null) heldRef.current.comments = next;
        return next;
      });
    },
    [],
  );

  const putCommentsInChat = useCallback<PutCommentsInChat>(
    async (draftText) => {
      if (onPutCommentsInChat !== undefined) return await onPutCommentsInChat(draftText);
      return await companionOpen(
        commentThreadId !== undefined
          ? { threadId: commentThreadId, prompt: draftText }
          : { prompt: draftText },
      );
    },
    [onPutCommentsInChat, commentThreadId],
  );

  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (event.defaultPrevented) return;
    if (
      shown.kind === "text" &&
      event.altKey &&
      event.shiftKey &&
      !event.ctrlKey &&
      !event.metaKey &&
      // macOS types another letter with Option held, so the key itself counts too.
      (event.code === "KeyC" || event.key.toLowerCase() === "c")
    ) {
      event.preventDefault();
      event.stopPropagation();
      setCommentsOpen(true);
      setCommentComposing(true);
      return;
    }
    if (
      savable &&
      (event.ctrlKey || event.metaKey) &&
      !event.altKey &&
      !event.shiftKey &&
      event.key.toLowerCase() === "s"
    ) {
      event.preventDefault();
      event.stopPropagation();
      if (canSave) void save(draft);
      return;
    }
    if (event.key !== "Escape") return;
    if (pendingNav !== null) {
      event.preventDefault();
      event.stopPropagation();
      if (!saving) stay();
      return;
    }
    if (bothOpen) {
      event.preventDefault();
      event.stopPropagation();
      setBothOpen(false);
      return;
    }
    if (diskConflict?.open) {
      event.preventDefault();
      event.stopPropagation();
      setDiskConflict((prev) => (prev === null ? null : { ...prev, open: false }));
      return;
    }
    if (commentsOpen) {
      event.preventDefault();
      event.stopPropagation();
      setCommentComposing(false);
      setCommentsOpen(false);
      return;
    }
    // On the map the frame knows where Escape leads, and asks here first.
    if (standalone || frame !== undefined) return;
    event.preventDefault();
    event.stopPropagation();
    guardNav({ kind: "close" });
  };

  const openedFile = "entryId" in shown ? shown : null;
  if (openedFile !== null) openedRef.current = openedFile;
  // The list stays while the file is read again, as after a restore.
  const versionsOf = versionsOpen ? (openedFile ?? openedRef.current) : null;
  const canManageFile = openedFile !== null;
  const toggleVersions = () => {
    setBothOpen(false);
    setVersionsOpen((open) => !open);
  };
  const [told, askOrigin] = useOrigin(
    domain.domain,
    openedFile?.entryId ?? null,
    openedFile?.kind === "text" ? savedText : null,
    saves + attempt,
  );
  const origin = told ?? null;
  const conflict = origin?.conflict ?? null;
  const conflictOf = origin?.connection ?? null;
  const bothShown =
    bothOpen && origin !== null && conflict !== null && conflictOf !== null && openedFile !== null
      ? {
          provider: origin.provider,
          conflict,
          name: openedFile.file.name,
          kind: openedFile.file.kind,
          keep: mayChange
            ? async (side: "here" | "outside") => {
                const why = await connectionKeep(
                  domain.domain,
                  conflictOf,
                  openedFile.entryId,
                  side,
                );
                askOrigin();
                return why;
              }
            : undefined,
        }
      : null;
  // A choice that was made is over: what the file holds may be the other text now.
  useEffect(() => {
    if (told === undefined) return;
    // A file no run lists has nothing to tell once its conflict is over, not even where it is from.
    const left = told?.conflict ?? null;
    if (waited.current && left === null) {
      setBothOpen(false);
      if (!dirtyRef.current) askViewer(() => setAttempt((n) => n + 1));
    }
    waited.current = left?.settle?.chosen != null;
  }, [told, askViewer]);

  const onViewerContextMenu = (event: MouseEvent<HTMLElement>) => {
    if (wantsNativeContextMenu(event.target)) return;
    event.preventDefault();
    const { x, y } = menuPoint(event);
    const parent = path[path.length - 1] ?? null;
    const entries: RiverMenuEntry[] = [];
    if (savable) {
      entries.push({
        kind: "item",
        id: "save",
        label: "Save changes",
        icon: <Save className="size-3.5" />,
        shortcut: "Ctrl S",
        disabled: !canSave || saving,
        onSelect: () => void save(draft),
      });
    }
    if (shown.kind === "text" && mayChange) {
      entries.push({
        kind: "item",
        id: "comment-selection",
        label: "Comment on selection",
        icon: <MessageSquarePlus className="size-3.5" />,
        shortcut: "Alt Shift C",
        disabled: passageSelection === null,
        onSelect: () => {
          setCommentsOpen(true);
          setCommentComposing(true);
        },
      });
    }
    entries.push({
      kind: "item",
      id: "reload",
      label: "Reload file",
      icon: <RefreshCw className="size-3.5" />,
      onSelect: () => guardNav({ kind: "reload" }),
    });
    entries.push({
      kind: "item",
      id: "versions",
      label: "Versions",
      icon: <History className="size-3.5" />,
      checked: versionsOpen,
      disabled: !canManageFile,
      onSelect: toggleVersions,
    });
    if (onOpenInWindow !== undefined) {
      entries.push({
        kind: "item",
        id: "open-window",
        label: "Open in a window",
        icon: <AppWindow className="size-3.5" />,
        onSelect: () => guardNav({ kind: "window" }),
      });
    }
    if (parent !== null) {
      entries.push({
        kind: "item",
        id: "parent",
        label: `Open ${parent.title} in river`,
        icon: <FolderOpen className="size-3.5" />,
        onSelect: () => guardNav({ kind: "jump", node: parent, depth: path.length }),
      });
    }
    const manageEntries = (node: GraphRiverNodeVm): RiverMenuEntry[] => [
      { kind: "separator", id: "sep-manage" },
      {
        kind: "item",
        id: "rename-file",
        label: "Rename…",
        icon: <Pencil className="size-3.5" />,
        disabled: !canManageFile,
        onSelect: () => setActionDialog({ kind: "rename", node, currentName: name }),
      },
      {
        kind: "item",
        id: "delete-file",
        label: "Delete…",
        icon: <Trash2 className="size-3.5" />,
        disabled: !canManageFile,
        onSelect: () => setActionDialog({ kind: "delete", node }),
      },
    ];
    entries.push(
      ...(mayChange && known !== null ? manageEntries(known) : []),
      { kind: "separator", id: "sep-copy" },
      {
        kind: "item",
        id: "copy-name",
        label: "Copy file name",
        icon: <Copy className="size-3.5" />,
        onSelect: () => void navigator.clipboard?.writeText(name).catch(logLeafFailure),
      },
      {
        kind: "item",
        id: "copy-link",
        label: "Copy keeper link",
        icon: <Copy className="size-3.5" />,
        onSelect: () => void navigator.clipboard?.writeText(itself.link).catch(logLeafFailure),
      },
    );
    // Of a file that is open: a variant has no row of its own on the map (D-90).
    if (mayChange && known !== null) {
      entries.push({
        kind: "later",
        id: "variants",
        async load() {
          const { variantEntries } = await import("./variant-entries");
          const place = { drive: domain, id: nodeId() ?? known.id };
          // A file a save made again stands for another node by now.
          const make = () => setActionDialog({ kind: "variant", node: { ...known, id: place.id } });
          const acts = { open() {}, make };
          const entries = await variantEntries(client, [place], acts, "make");
          return dirtyRef.current
            ? entries.map((one) =>
                one.kind === "item" ? { ...one, why: VARIANT_AFTER_SAVE } : one,
              )
            : entries;
        },
      });
    }
    setMenu({ x, y, label: `${name} actions`, entries });
  };

  const modalLocked = actionDialog !== null;

  const acts = useRef<LeafActs | null>(null);
  acts.current = {
    save: () => void save(draft),
    versions: toggleVersions,
    comment: () => {
      setCommentsOpen(true);
      setCommentComposing(true);
    },
    comments: () => setCommentsOpen((open) => !open),
    reload: () => guardNav({ kind: "reload" }),
    rename: () => known && setActionDialog({ kind: "rename", node: known, currentName: name }),
    remove: () => known && setActionDialog({ kind: "delete", node: known }),
    window: () => guardNav({ kind: "window" }),
  };
  const said = useMemo(() => {
    const act = (what: keyof LeafActs) => () => acts.current?.[what]();
    return leafSays(
      {
        title: displayNameOverride ?? itself.title,
        fileName: name,
        page: shown.kind === "asset" && shown.entry.viewer === "keeperbook-page",
        text: shown.kind === "text",
        savable,
        canSave,
        dirty,
        saving,
        refused: saveError !== null,
        live: liveState,
        managed: canManageFile,
        fixed: !mayChange,
        bare: known === null,
        versionsOpen,
        commentsOpen,
        comments: comments.length,
        selected: passageSelection !== null,
        windows: onOpenInWindow !== undefined,
        modal: modalLocked,
        onlyFull: false,
      },
      {
        save: act("save"),
        versions: act("versions"),
        comment: act("comment"),
        comments: act("comments"),
        reload: act("reload"),
        rename: act("rename"),
        remove: act("remove"),
        window: act("window"),
      },
    );
  }, [
    displayNameOverride,
    itself.title,
    known,
    name,
    shown,
    savable,
    canSave,
    dirty,
    saving,
    saveError,
    liveState,
    canManageFile,
    versionsOpen,
    commentsOpen,
    comments.length,
    passageSelection,
    onOpenInWindow,
    modalLocked,
    mayChange,
  ]);
  useEffect(
    () => frame?.say({ ...said, canLeave, ...(pendingNav !== null ? { leavePrompt: true } : {}) }),
    [frame, said, canLeave, pendingNav],
  );
  // Gone before it answered: whoever waits is not kept waiting.
  const waiting = useRef(leaving);
  waiting.current = leaving;
  useEffect(
    () => () => {
      waiting.current?.answer(false);
      if (navRef.current?.kind === "leave") navRef.current.answer(false);
    },
    [],
  );

  const content = (
    <>
      {!barred && (
        <header className="journey-viewer-head" inert={modalLocked}>
          <span className="journey-viewer-brand">keeper</span>
          <span className="journey-viewer-name">
            <FileText className="size-4 shrink-0" aria-hidden />
            <span className="truncate">{name}</span>
            {dirty && <span className="journey-viewer-dirty">Unsaved</span>}
          </span>
          <div className="journey-viewer-actions">
            {savable && (
              <button
                type="button"
                className="journey-viewer-button journey-viewer-save"
                disabled={!canSave || saving}
                onClick={() => void save(draft)}
              >
                {saving ? (
                  <Loader2 className="size-3.5 journey-spin" aria-hidden />
                ) : !dirty && saveMessage !== null ? (
                  <Check className="size-3.5" aria-hidden />
                ) : (
                  <Save className="size-3.5" aria-hidden />
                )}
                {saving ? "Saving…" : "Save"}
              </button>
            )}
            {shown.kind === "text" && mayChange && (
              <>
                <button
                  type="button"
                  className="journey-viewer-button"
                  aria-label="Comment on selection"
                  aria-keyshortcuts="Alt+Shift+C"
                  disabled={passageSelection === null}
                  onMouseDown={(e) => e.preventDefault()}
                  onClick={() => {
                    setCommentsOpen(true);
                    setCommentComposing(true);
                  }}
                >
                  <MessageSquarePlus className="size-3.5" aria-hidden />
                  Comment
                </button>
                <button
                  type="button"
                  className="journey-viewer-button"
                  aria-expanded={commentsOpen}
                  onClick={() => setCommentsOpen((open) => !open)}
                >
                  Comments{comments.length > 0 ? ` (${comments.length})` : ""}
                </button>
              </>
            )}
            <button
              type="button"
              className="journey-viewer-button"
              aria-expanded={versionsOpen}
              disabled={!canManageFile}
              onClick={toggleVersions}
            >
              <History className="size-3.5" aria-hidden />
              Versions
            </button>
            {mayChange && known !== null && (
              <>
                <button
                  type="button"
                  className="journey-viewer-button"
                  aria-label="Rename file"
                  disabled={!canManageFile}
                  onClick={() =>
                    setActionDialog({ kind: "rename", node: known, currentName: name })
                  }
                >
                  <Pencil className="size-3.5" aria-hidden />
                  Rename
                </button>
                <button
                  type="button"
                  className="journey-viewer-button"
                  aria-label="Delete file"
                  disabled={!canManageFile}
                  onClick={() => setActionDialog({ kind: "delete", node: known })}
                >
                  <Trash2 className="size-3.5" aria-hidden />
                  Delete
                </button>
              </>
            )}
            {onOpenInWindow !== undefined && !standalone && (
              <button
                type="button"
                className="journey-viewer-button"
                aria-label="Open in a window"
                onClick={() => guardNav({ kind: "window" })}
              >
                <AppWindow className="size-3.5" aria-hidden />
                Open in window
              </button>
            )}
            {stand?.rooms.includes("stone") && (
              <button
                type="button"
                className="journey-viewer-button"
                onClick={() => frame?.requestRoom("stone")}
              >
                <Minimize2 className="size-3.5" aria-hidden />
                Back to the stone
              </button>
            )}
            {standalone ? (
              <button
                type="button"
                className="journey-viewer-button"
                aria-label="Reload file"
                onClick={() => guardNav({ kind: "reload" })}
              >
                <RefreshCw className="size-3.5" aria-hidden />
                Reload
              </button>
            ) : (
              <button
                type="button"
                className="journey-viewer-close"
                aria-label="Close viewer"
                onClick={() => guardNav({ kind: "close" })}
              >
                <X className="size-4" aria-hidden />
              </button>
            )}
          </div>
        </header>
      )}
      {!barred && (
        <div className="journey-viewer-crumbs" inert={modalLocked}>
          <Breadcrumb
            path={path}
            row={displayNameOverride === null ? itself : { ...itself, title: displayNameOverride }}
            domain={domain.domain}
            onJump={(crumb, depth) => guardNav({ kind: "jump", node: crumb, depth })}
          />
        </div>
      )}
      {origin !== null && (
        <div inert={modalLocked}>
          <FileOrigin
            origin={origin}
            bothOpen={bothOpen}
            onBoth={() => {
              setVersionsOpen(false);
              setBothOpen((open) => !open);
            }}
            onOriginal={(url) => openExternal(url).catch(logFailure("journey.viewer.original"))}
          />
        </div>
      )}
      {LiveStatusBarView !== null && liveState !== null && (
        <div inert={modalLocked}>
          <LiveStatusBarView
            state={liveState}
            onSave={savable ? () => void save(draft) : undefined}
          />
        </div>
      )}
      {shownEntryId !== null && (
        <div inert={modalLocked}>
          <UnreadableDraftBanner
            domain={domain.domain}
            entryId={shownEntryId}
            readOnlyActions={standalone}
          />
        </div>
      )}
      {(saveMessage !== null || saveError !== null || isUnsent) && (
        <div
          className={saveError !== null ? "journey-viewer-banner-error" : "journey-viewer-banner"}
          role={saveError !== null ? "alert" : "status"}
          inert={modalLocked}
        >
          <span>
            {saveError ??
              saveMessage ??
              (notShown !== null ? NOT_SHOWN_HERE[notShown] : NOT_SENT_YET)}
          </span>
          {diskConflict !== null && (
            <button
              type="button"
              className="journey-viewer-button ml-auto"
              aria-expanded={diskConflict.open}
              onClick={() =>
                setDiskConflict((prev) => (prev === null ? null : { ...prev, open: !prev.open }))
              }
            >
              {diskConflict.open ? "Back to the file" : "Show both texts"}
            </button>
          )}
        </div>
      )}
      {offered && shownEntryId !== null && (
        <Suspense fallback={null}>
          <KeptOffer
            domain={domain.domain}
            entryId={shownEntryId}
            fileLink={itself.link}
            showFileOffer={textEntryId !== null}
            current={savedText}
            live={!notLive || liveState?.active === true}
            busy={dirty || saving || !savable}
            onPutBack={goOnWith}
          />
        </Suspense>
      )}
      {publication !== null && (
        <div
          className={
            publication.state === "notPublished"
              ? "journey-viewer-banner-error"
              : "journey-viewer-banner"
          }
          role="status"
          data-slot="settings-publication"
          data-state={publication.state}
          inert={modalLocked}
        >
          <span>{publication.sentence}</span>
        </div>
      )}
      {pendingNav !== null && (
        <div
          ref={discardBarRef}
          className="journey-viewer-link"
          role="alertdialog"
          aria-label="Unsaved changes"
          inert={modalLocked}
          onKeyDownCapture={onlyAnswers}
          onClickCapture={onlyAnswers}
        >
          <p>You have unsaved changes in “{name}”.</p>
          <button
            type="button"
            className="journey-viewer-button"
            disabled={saving}
            onClick={async () => {
              const target = pendingNav;
              const ok = await save(draft);
              if (ok) runNav(target);
            }}
          >
            {pendingNav.kind === "reload" ? "Save & reload" : "Save & continue"}
          </button>
          <button
            type="button"
            className="journey-viewer-button"
            disabled={saving}
            onClick={() => {
              heldRef.current?.discard();
              runNav(pendingNav);
            }}
          >
            Discard
          </button>
          <button type="button" className="journey-viewer-button" disabled={saving} onClick={stay}>
            Keep editing
          </button>
        </div>
      )}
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
      {bothShown !== null && (
        <div
          className="flex min-h-0 flex-1 flex-col"
          inert={modalLocked}
          onClickCapture={onLinkClick}
          onAuxClickCapture={onLinkClick}
        >
          <BothTexts
            {...bothShown}
            domain={domain.domain}
            server={domain.server}
            off={dirty || saving ? CHOOSE_AFTER_SAVE : null}
          />
        </div>
      )}
      {diskConflict?.open && (
        <section
          aria-label="Two texts of one file"
          data-testid="unsaved-both-texts"
          className="flex min-h-0 flex-1 flex-col bg-background text-foreground"
          inert={modalLocked}
        >
          <div className="flex shrink-0 flex-wrap items-center gap-2 border-b px-3 py-2 text-xs">
            <span className="font-medium">Compare your unsaved edits with the newer file</span>
            <span className="ml-auto flex flex-wrap gap-1.5">
              <button
                type="button"
                className="journey-viewer-button"
                onClick={() => {
                  overChangedRef.current = false;
                  setDiskConflict(null);
                  setSaveError(null);
                }}
              >
                Keep my edits
              </button>
              <button
                type="button"
                className="journey-viewer-button"
                onClick={() => {
                  const newer = diskConflict.text;
                  heldRef.current?.discard();
                  savedTextRef.current = newer;
                  baseTextRef.current = newer;
                  overChangedRef.current = false;
                  draftRef.current = newer;
                  setDiskConflict(null);
                  setSaveError(null);
                  setSavedText(newer);
                  setDraft(newer);
                  setShown((prev) => (prev.kind === "text" ? { ...prev, text: newer } : prev));
                }}
              >
                Use the newer file
              </button>
              <button
                type="button"
                className="journey-viewer-button"
                onClick={() =>
                  setDiskConflict((prev) => (prev === null ? null : { ...prev, open: false }))
                }
              >
                Back to the file
              </button>
            </span>
          </div>
          <div className="grid min-h-0 flex-1 grid-cols-1 divide-y overflow-hidden md:grid-cols-2 md:divide-x md:divide-y-0">
            <div className="flex min-h-0 flex-col overflow-hidden">
              <div className="shrink-0 border-b bg-muted/40 px-3 py-1.5 font-medium text-xs">
                Your unsaved text
              </div>
              <pre
                data-testid="unsaved-both-yours"
                className="min-h-0 flex-1 overflow-auto whitespace-pre-wrap break-words p-3 font-mono text-xs"
              >
                {draft}
              </pre>
            </div>
            <div className="flex min-h-0 flex-col overflow-hidden">
              <div className="shrink-0 border-b bg-muted/40 px-3 py-1.5 font-medium text-xs">
                Newer file on disk
              </div>
              <pre
                data-testid="unsaved-both-disk"
                className="min-h-0 flex-1 overflow-auto whitespace-pre-wrap break-words p-3 font-mono text-xs"
              >
                {diskConflict.text}
              </pre>
            </div>
          </div>
        </section>
      )}
      <div
        // The file keeps its text and its place while both texts stand there.
        className={cn(
          "min-h-0 flex-1 flex-col",
          bothShown === null && !diskConflict?.open ? "flex" : "hidden",
        )}
        inert={modalLocked}
        onClickCapture={onLinkClick}
        onAuxClickCapture={onLinkClick}
      >
        <WithVersions
          versions={
            versionsOf !== null
              ? {
                  file: {
                    domain: domain.domain,
                    server: domain.server,
                    at: { entry: versionsOf.entryId },
                    name: versionsOf.file.name,
                    kind: versionsOf.file.kind,
                  },
                  canRestore: mayChange,
                  canName: mayChange,
                  restoreOff: dirty || saving ? RESTORE_AFTER_SAVE : null,
                  saves,
                  onAnother: (restored) => {
                    if (dirtyRef.current) {
                      if (restored) setSaveError(RESTORED_UNDER_EDIT);
                      return;
                    }
                    if (restored && shown.kind === "text") restoredOverRef.current = savedText;
                    askViewer(() => setAttempt((n) => n + 1));
                  },
                  onClose: () => setVersionsOpen(false),
                }
              : null
          }
        >
          <div className="journey-viewer-split">
            <div className="journey-viewer-body" data-testid="journey-viewer-body">
              <UnreadableDraftBannerHost hosted={shownEntryId !== null}>
                <Body
                  shown={shown}
                  playsMedia={playsMedia}
                  title={name}
                  draft={draft}
                  live={liveBridge}
                  liveReadOnly={liveReadOnly}
                  onChange={(next) => {
                    frame?.markEdited?.();
                    const held = heldRef.current;
                    if (liveBridge === null && held !== null) held.wrote = true;
                    if (liveRoleLost) localAfterRoleLostRef.current = true;
                    draftRef.current = next;
                    setDraft(next);
                    setSaveMessage(null);
                    setSaveError(
                      diskConflict !== null
                        ? CHANGED_ON_DISK
                        : overChangedRef.current
                          ? CHANGED_MEANWHILE
                          : null,
                    );
                    // Typed back to what the file has, there is nothing of it to keep.
                    if (next !== savedText) held?.write(next, baseTextRef.current);
                    else if (!overChangedRef.current) held?.discard();
                  }}
                  onSave={async (next) => {
                    await save(next);
                  }}
                  onRetry={() => setAttempt((n) => n + 1)}
                  onPassageSelect={setPassageSelection}
                  views={stand?.views ?? null}
                  fileFrame={frame?.viewer}
                  onHolds={onHolds}
                />
              </UnreadableDraftBannerHost>
            </div>
            {commentsOpen && shown.kind === "text" && CommentsPanelView !== null && (
              <CommentsPanelView
                fileLink={itself.link}
                fileName={name}
                selection={passageSelection}
                composing={commentComposing}
                onComposingChange={setCommentComposing}
                comments={comments}
                onAddComment={(item) => updateComments((prev) => [...prev, item])}
                onRemoveComment={(id) =>
                  updateComments((prev) => prev.filter((item) => item.id !== id))
                }
                onClearComments={() => updateComments(() => [])}
                onPutInChat={putCommentsInChat}
                submitLabel={commentDestinationLabel}
                onClose={() => {
                  setCommentComposing(false);
                  setCommentsOpen(false);
                }}
              />
            )}
          </div>
        </WithVersions>
      </div>
      {!standalone && !barred && (
        <footer className="journey-viewer-foot" inert={modalLocked}>
          <button
            type="button"
            className="journey-viewer-button"
            onClick={() => guardNav({ kind: "close" })}
          >
            <ArrowLeft className="size-3.5" aria-hidden />
            Back to river
          </button>
          {onAskAboutFile !== undefined && (
            <button
              type="button"
              className="journey-viewer-button"
              data-testid="leaf-ask-about"
              title={askHint}
              aria-keyshortcuts={linuxAskShortcuts ? "Alt+A" : undefined}
              onClick={(event) => onAskAboutFile({ keyboard: event.detail === 0 })}
            >
              <MessageCirclePlus className="size-3.5" aria-hidden />
              {ASK_ABOUT_FILE}
            </button>
          )}
        </footer>
      )}
      {ContextMenu !== null && <ContextMenu menu={menu} onClose={() => setMenu(null)} />}
      {actionDialog !== null && ActionDialogView !== null && (
        <ActionDialogView
          request={actionDialog}
          client={client}
          domain={domain}
          // The organise commands are the app window's alone (`window_gate.rs`).
          filesShell={standalone ? undefined : LEAF_FILES_SHELL}
          onClose={() => setActionDialog(null)}
          onComplete={(outcome) => {
            onMutated?.(outcome);
            if (outcome.kind === "renamed") {
              const prevExt = extensionOf(name);
              const nextExt = extensionOf(outcome.name);
              if (!outcome.proposed) {
                setDisplayNameOverride(outcome.name);
                heldRef.current?.renamed(outcome.name);
                if (!standalone) {
                  leafDraftsStore
                    .getState()
                    .renameOpenLeaf(domain.domain, nodeId() ?? node.id, outcome.name);
                }
                setSaveMessage(`Renamed to “${outcome.name}”.`);
                if (prevExt !== nextExt && !dirty) {
                  askViewer(() => setAttempt((n) => n + 1));
                }
              } else {
                setSaveMessage(`Rename to “${outcome.name}” saved as a proposal.`);
              }
            } else if (outcome.kind === "created") {
              // Why it is on the drive and no variant, the dialog says itself.
              const { name: made, notice } = outcome.item;
              if (notice === undefined) setSaveMessage(`Made the variant “${made}”.`);
            } else if (outcome.kind === "deleted") {
              if (outcome.proposed) {
                setSaveMessage("Delete saved as a proposal awaiting review.");
              } else {
                const held = heldRef.current;
                if (held !== null) {
                  held.discard();
                  held.comments = [];
                }
                leafDraftsStore.getState().setOpenLeaf(null);
                dirtyRef.current = false;
                onClose();
              }
            }
          }}
        />
      )}
    </>
  );

  if (standalone) {
    return (
      <section
        aria-label={name}
        className="journey-viewer journey-viewer-standalone"
        data-testid="journey-viewer"
        data-standalone="true"
        onKeyDown={onKeyDown}
        onContextMenu={onViewerContextMenu}
      >
        {content}
      </section>
    );
  }
  if (embedded) {
    return (
      <section
        ref={embeddedRef}
        aria-label={name}
        tabIndex={-1}
        className="journey-viewer journey-viewer-embedded"
        data-testid="journey-viewer"
        data-embedded="true"
        onKeyDown={onKeyDown}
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
        aria-label={name}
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
