/**
 * An older version of a file in the viewer the file has, read only (graph-modules E09 S1). Its bytes
 * come into this device's cache with the press that asks for it, and from there as a read-only root's
 * file does: a text over `files_readonly_text`, a PDF over `files_readonly_bytes`, a picture, a video or
 * a sound over `keeper-hq-file://`, each named by the version's content id.
 */
import { Suspense, useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import { isCoreError } from "@/lib/core";
import type { FileVersion } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { formatFileSize } from "@/lib/file-size";
import { filesReadonlyBytes, filesReadonlyGet, filesReadonlyText } from "@/lib/ipc/client";
import {
  loadPdfCanvasViewer,
  type PdfCanvasViewerComponent,
  PLAIN_TEXT_ENTRY,
  readOnlyFileUrl,
  resolveViewer,
  UnknownViewer,
  type ViewerFile,
  viewerComponentFor,
} from "@/lib/viewers";
import { readsBody } from "@/lib/viewers/from-cache";
import { RawRenderedView } from "./raw-rendered-view";
import { TextEditorSurface } from "./text-viewer";

export const VERSION_NOT_HERE = "keeper cannot show this kind of file here.";
export const VERSION_UNREADABLE = "keeper could not bring this version to this device.";
const READ_ONLY = "An older version is read only.";

type Shown =
  | { kind: "coming" }
  | { kind: "text"; text: string }
  | { kind: "pdf"; bytes: Uint8Array; Viewer: PdfCanvasViewerComponent }
  | { kind: "viewer" }
  | { kind: "refused"; sentence: string }
  | { kind: "failed" };

/** The reasons a body that is here is not shown as a text or a PDF. */
const NOT_SHOWN = new Set(["too_large", "not_text"]);

export interface VersionBodyProps {
  domain: string;
  entryId: string;
  /** The file's name and kind now, which the viewer is chosen by. */
  name: string;
  kind: ViewerFile["kind"];
  version: FileVersion;
}

export function VersionBody({ domain, entryId, name, kind, version }: VersionBodyProps) {
  const { revision, content_id: contentId } = version;
  const file: ViewerFile = {
    name,
    kind,
    relativePath: "",
    profileId: null,
    absolutePath: null,
    sizeLabel: version.size == null ? null : formatFileSize(version.size),
    openWith: null,
    writeCaveat: null,
    writeCaveatShort: null,
    writeRefusal: READ_ONLY,
    assetUrl: readOnlyFileUrl(domain, entryId, undefined, contentId),
    drive: { domain, entryId, contentId },
  };
  const entry = resolveViewer(file);
  const shows = readsBody(entry);
  const { viewer } = entry;
  const [shown, setShown] = useState<Shown>({ kind: "coming" });
  const [attempt, setAttempt] = useState(0);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `attempt` asks for the same version again.
  useEffect(() => {
    let live = true;
    const bring = async (): Promise<Shown> => {
      // Nothing is brought to this device for what is not drawn here.
      if (!shows) return { kind: "refused", sentence: VERSION_NOT_HERE };
      await filesReadonlyGet(domain, entryId, revision);
      if (viewer !== "text" && viewer !== "unknown" && viewer !== "document") {
        return { kind: "viewer" };
      }
      try {
        if (viewer === "text" || viewer === "unknown") {
          const { text } = await filesReadonlyText(domain, entryId, contentId);
          return { kind: "text", text };
        }
        const bytes = await filesReadonlyBytes(domain, entryId, contentId);
        return {
          kind: "pdf",
          bytes: new Uint8Array(bytes),
          Viewer: await loadPdfCanvasViewer(),
        };
      } catch (error: unknown) {
        if (!isCoreError(error) || !NOT_SHOWN.has(error.reason)) throw error;
        // A PDF over the bound is still drawn by the webview's own viewer.
        return viewer === "document" && error.reason === "too_large"
          ? { kind: "viewer" }
          : { kind: "refused", sentence: error.message };
      }
    };
    setShown({ kind: "coming" });
    bring().then(
      (next) => {
        if (live) setShown(next);
      },
      (error: unknown) => {
        if (!live) return;
        logFailure("files.version")(error);
        setShown({ kind: "failed" });
      },
    );
    return () => {
      live = false;
    };
  }, [domain, entryId, revision, contentId, viewer, shows, attempt]);

  const coming = (
    <p role="status" className="px-3 py-2 text-xs text-muted-foreground">
      Bringing this version to this device…
    </p>
  );
  switch (shown.kind) {
    case "coming":
      return coming;
    case "failed":
      return (
        <div role="alert" className="flex flex-col items-start gap-2 px-3 py-2 text-sm">
          <p>{VERSION_UNREADABLE}</p>
          <Button
            type="button"
            size="sm"
            variant="outline"
            onClick={() => setAttempt((n) => n + 1)}
          >
            Try again
          </Button>
        </div>
      );
    case "refused":
      return <UnknownViewer file={file} entry={entry} reason={shown.sentence} />;
    case "text": {
      const textEntry = entry.viewer === "unknown" ? PLAIN_TEXT_ENTRY : entry;
      return (
        <RawRenderedView
          fileName={name}
          loadedFrom={{ profileOrVaultId: null, relativePath: file.assetUrl ?? "" }}
          format={textEntry.format}
          rendered={textEntry.rendered}
          language={textEntry.language}
          content={shown.text}
          sizeLabel={file.sizeLabel ?? undefined}
          readOnly
          foldProperties
          preview={{ vaultId: null }}
          editor={TextEditorSurface}
        />
      );
    }
    case "pdf":
      return (
        <Suspense fallback={coming}>
          <shown.Viewer bytes={shown.bytes} title={name} />
        </Suspense>
      );
    case "viewer": {
      const { Component, entry: resolved } = viewerComponentFor(file);
      return <Component file={file} entry={resolved} />;
    }
  }
}
