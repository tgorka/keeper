/**
 * Story 118.4: the root of a drive of a held domain — a read-only copy while its domain is
 * shadowed (`files_writes: shadow`), writable once it is open.
 *
 * Rust decides every label, write verdict, reason, and freshness sentence; this module renders
 * them verbatim and composes nothing beyond the local "As of" timestamp. A read-only copy has
 * no write control; an open drive's writes (upload — picked, or dropped on the folder or a folder
 * row — new folder, per-row actions, an empty drive's delete) are `drive-writes.tsx`'s, shown only
 * when the listing's verdict is writable. Files open through
 * `keeper-hq-file://` URLs served from the device cache after `filesReadonlyGet` brings the
 * bytes down; a writable drive with a folder here hands its viewers the drive's id
 * (`listing.editId`) so they read and save it in that folder.
 */

import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open as openFolder } from "@tauri-apps/plugin-dialog";
import { ChevronLeft, FolderOpen, History, Library, Lock, X } from "lucide-react";
import { type ReactNode, useCallback, useEffect, useRef, useState } from "react";
import { DriveRoles } from "@/components/files/drive-roles";
import {
  DriveDelete,
  DriveWriteBar,
  EntryContextMenu,
  type UploadBatch,
  UploadPanel,
  type UploadStateSetter,
  useEntryWrites,
} from "@/components/files/drive-writes";
import {
  DriveCard,
  EntryTags,
  FileActions,
  LocalStateMark,
  PinButton,
} from "@/components/files/local-state";
import { EntryNodeButton, useGraphHeld } from "@/components/graph/entry-node-button";
import { Button } from "@/components/ui/button";
import { WithVersions } from "@/components/viewers/with-versions";
import { logFailure } from "@/lib/failure";
import {
  filesDehydrate,
  filesMaterialize,
  filesPin,
  filesReadonlyGet,
  filesReadonlyList,
  filesReadonlyRoots,
  filesReleaseNow,
  filesSetFolder,
  filesUnpin,
} from "@/lib/ipc/client";
import type { ReadOnlyEntryVm } from "@/lib/ipc/gen/ReadOnlyEntryVm";
import type { ReadOnlyListingVm } from "@/lib/ipc/gen/ReadOnlyListingVm";
import type { ReadOnlyRootVm } from "@/lib/ipc/gen/ReadOnlyRootVm";
import { openInKeeperbook } from "@/lib/keeperbook/open-in-keeperbook";
import { isPageName } from "@/lib/keeperbook/page-name";
import { leaveKeepingDrafts } from "@/lib/kept-drafts";
import { useRoom } from "@/lib/room/room";
import { filesTargetStore, useFilesTarget } from "@/lib/stores/files-target";
import { syncErrorMessage } from "@/lib/stores/sync";
import { cn } from "@/lib/utils";
import { readOnlyFileUrl, VIEWER_ICON, type ViewerFile, viewerComponentFor } from "@/lib/viewers";

export const READ_ONLY_BADGE = "Read-only";
export const READ_ONLY_ROOTS_SLOT = "files-read-only-roots";
export const READ_ONLY_ROW_TESTID = "files-read-only-row";
export const READ_ONLY_UP_LABEL = "Up one folder";
export const READ_ONLY_CLOSE_LABEL = "Close file";
export const READ_ONLY_LOAD_MORE_LABEL = "Load more";
/** A text from outside stands beside the file until a person chooses one of the two (D-95). */
export const TWO_TEXTS_LABEL = "two texts";
export const READ_ONLY_VERSIONS_LABEL = "Versions";
/** Choose where a drive's pinned and downloaded files live on this device (119.1). */
export const CHOOSE_FOLDER_LABEL = "Choose a folder on this device";
export const READ_ONLY_OPENING_SENTENCE = "Bringing the file to this device…";

type WriteVerdictLike = {
  writable: boolean;
  reason: string | null;
};

/**
 * The "as of" line (UX-DR-E118-1): the time of the git commit the copy holds, said as a commit's
 * time so a quiet repository (no new commit, copy current) is not read as a copy that stopped.
 */
export function readOnlyAsOfText(asOfMs: number | null): string | null {
  if (asOfMs === null) return null;
  const formatted = new Date(asOfMs).toLocaleString(undefined, {
    dateStyle: "medium",
    timeStyle: "short",
  });
  return `As of the git commit of ${formatted}`;
}

export function readOnlyViewerFile(
  root: ReadOnlyRootVm,
  entry: ReadOnlyEntryVm,
  write: WriteVerdictLike,
  editId: string | null = null,
): ViewerFile {
  return {
    name: entry.name,
    kind: entry.kind,
    relativePath: entry.path,
    // Rust's id for a writable drive with a folder here (`files-<hex>`): the viewers read and
    // save the file in that folder. `null` keeps a read-only preview from the cache.
    profileId: editId,
    absolutePath: null,
    sizeLabel: null,
    openWith: null,
    writeCaveat: null,
    writeCaveatShort: null,
    writeRefusal: write.writable ? null : write.reason,
    assetUrl: readOnlyFileUrl(root.domain, entry.id),
    drive: { domain: root.domain, entryId: entry.id },
  };
}

export function useReadOnlyRoots(reload = 0): ReadOnlyRootVm[] | null {
  const [roots, setRoots] = useState<ReadOnlyRootVm[] | null>(null);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `reload` asks for the roots again after a phone round.
  useEffect(() => {
    let cancelled = false;
    filesReadonlyRoots().then(
      (list) => {
        if (!cancelled) setRoots(list);
      },
      (raw: unknown) => {
        if (cancelled) return;
        logFailure("files.readOnlyRoots")(raw);
        setRoots([]);
      },
    );
    return () => {
      cancelled = true;
    };
  }, [reload]);

  return roots;
}

function parentPath(currentPath: string): string {
  const slash = currentPath.lastIndexOf("/");
  return slash <= 0 ? "" : currentPath.slice(0, slash);
}

function iconForKind(kind: ReadOnlyEntryVm["kind"]) {
  switch (kind) {
    case "folder":
      return VIEWER_ICON.folder;
    case "image":
      return VIEWER_ICON["file-image"];
    case "video":
      return VIEWER_ICON["file-video"];
    case "audio":
      return VIEWER_ICON["file-audio"];
    case "file":
      return VIEWER_ICON["file-question"];
  }
}

export function ReadOnlyRootSummary({
  root,
  titled = true,
  children,
}: {
  root: ReadOnlyRootVm;
  /** False where the surrounding header already names the root (the phone's level title). */
  titled?: boolean;
  /** The drive's own controls, below its name (an empty drive's delete). */
  children?: ReactNode;
}) {
  const asOf = readOnlyAsOfText(root.freshness.asOfMs);

  return (
    <div data-testid="files-read-only-summary" className="flex flex-col gap-1 px-3 py-2">
      <div className="flex flex-wrap items-center gap-2">
        {titled && <span className="text-sm font-medium">{root.label}</span>}
        {!root.write.writable && (
          <span className="inline-flex items-center gap-1 text-xs text-muted-foreground">
            <Lock className="size-3" aria-hidden="true" />
            {READ_ONLY_BADGE}
          </span>
        )}
      </div>
      {asOf !== null && <p className="text-xs text-muted-foreground">{asOf}</p>}
      {root.freshness.sentence !== null && (
        <p role="status" className="text-sm text-muted-foreground">
          {root.freshness.sentence}
        </p>
      )}
      {root.write.reason !== null && (
        <p className="text-sm text-muted-foreground">{root.write.reason}</p>
      )}
      {children}
    </div>
  );
}

function ReadOnlyViewer({
  root,
  entry,
  write,
  editId,
  fresh,
}: {
  root: ReadOnlyRootVm;
  entry: ReadOnlyEntryVm;
  write: WriteVerdictLike;
  editId: string | null;
  /** Not 0: the file holds something else since, and its address must not answer from memory. */
  fresh: number;
}) {
  const listed = readOnlyViewerFile(root, entry, write, editId);
  const file = fresh === 0 ? listed : { ...listed, assetUrl: `${listed.assetUrl}?v=${fresh}` };
  const { Component, entry: viewerEntry } = viewerComponentFor(file);
  return (
    <div data-testid="files-read-only-viewer" className="flex min-h-0 flex-1 flex-col">
      <Component file={file} entry={viewerEntry} />
    </div>
  );
}

type PendingFocus = { to: "up" } | { to: "close" } | { to: "row"; path: string };

export function ReadOnlyRootBrowser({
  root,
  titled = true,
  phone = false,
  reloadSignal = 0,
  onDriveDeleted,
}: {
  root: ReadOnlyRootVm;
  /** False where the surrounding header already names the root (the phone's level title). */
  titled?: boolean;
  /** True on a phone, where Rust owns the drive's folder and no folder picker exists. */
  phone?: boolean;
  /** Incremented by the host pane after a foreground sync round to re-list the current folder. */
  reloadSignal?: number;
  /** The drive was deleted from here (it was empty): the host reads its roots again. */
  onDriveDeleted?: () => void;
}) {
  const [path, setPath] = useState("");
  const [listing, setListing] = useState<ReadOnlyListingVm | null>(null);
  const [loadingInitial, setLoadingInitial] = useState(false);
  const [loadingMore, setLoadingMore] = useState(false);
  const seekingPagesRef = useRef(0);
  const [notice, setNotice] = useState<string | null>(null);
  const [opening, setOpening] = useState<string | null>(null);
  const [open, setOpen] = useState<ReadOnlyEntryVm | null>(null);
  const [versionsOpen, setVersionsOpen] = useState(false);
  const room = useRoom();
  // Inside a room, Escape/Back closes versions first, then the inline file viewer, before leaving Files.
  useEffect(() => {
    if (!versionsOpen && open === null) return;
    return room.within(() => {
      if (versionsOpen) {
        setVersionsOpen(false);
        return true;
      }
      if (open !== null) {
        pendingFocusRef.current = { to: "row", path: open.path };
        setOpen(null);
        return true;
      }
      return false;
    });
  }, [room, versionsOpen, open]);
  // Counts the times it holds something else beside the list: each is another file to the viewer.
  const [reread, setReread] = useState(0);
  const listTokenRef = useRef(0);
  // A device-local action in flight (pin, download, release); the listing is
  // read again when it settles (119.1).
  const [busy, setBusy] = useState(false);
  const [reload, setReload] = useState(0);
  const openTokenRef = useRef(0);
  // The control pressed unmounts on each step, so focus is moved to the target the design
  // record names (UX-DR-E118-1) once it is on screen, never left to fall to the document.
  const pendingFocusRef = useRef<PendingFocus | null>(null);
  const upRef = useRef<HTMLButtonElement | null>(null);
  const closeRef = useRef<HTMLButtonElement | null>(null);
  const rowRefs = useRef(new Map<string, HTMLButtonElement>());
  const sectionRef = useRef<HTMLElement | null>(null);
  // The uploads into this drive, the first one under way and any dropped or picked meanwhile
  // waiting behind it (each planned, and asked, when its turn comes), so none is lost.
  const [uploads, setUploads] = useState<UploadBatch[]>([]);
  const uploadSeq = useRef(0);
  const upload = uploads[0] ?? null;
  const queueUpload = useCallback((folder: string, sources: string[]) => {
    uploadSeq.current += 1;
    const batch: UploadBatch = {
      id: uploadSeq.current,
      folder,
      sources,
      state: { phase: "planning" },
    };
    setUploads((queued) => [...queued, batch]);
  }, []);
  const setUploadState = useCallback<UploadStateSetter>((id, next) => {
    setUploads((queued) =>
      queued.map((batch) => (batch.id === id ? { ...batch, state: next(batch.state) } : batch)),
    );
  }, []);
  const writable = listing?.write.writable === true && listing.card.error === null;
  const listedFolder = listing?.path ?? path;
  // What a drop lands in is read when it lands, from the listing on screen then.
  const listingRef = useRef(listing);
  listingRef.current = listing;
  const listedFolderRef = useRef(listedFolder);
  listedFolderRef.current = listedFolder;
  // The folder row a Finder drag is over (its entry id), lit while it is.
  const [dropOver, setDropOver] = useState<string | null>(null);
  const dropUpload = writable && listing?.dropUpload === true;
  const graphHeld = useGraphHeld(root.domain);
  const target = useFilesTarget(root.domain, root.drive);
  // The entry "Open in Files" asked for, marked until the folder changes.
  const [selected, setSelected] = useState<string | null>(null);
  // The entry still to select once its folder lists; dropped when the person goes elsewhere.
  const [seeking, setSeeking] = useState<{
    folder: string;
    entryId: string;
    open: boolean;
  } | null>(null);
  /** The file that was found and is to be open, until it is asked for. */
  const [found, setFound] = useState<ReadOnlyEntryVm | null>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: a new folder clears the selection.
  useEffect(() => {
    setSelected(null);
  }, [path]);

  useEffect(() => {
    const pending = pendingFocusRef.current;
    if (pending === null) return;
    const target =
      pending.to === "up"
        ? upRef.current
        : pending.to === "close"
          ? closeRef.current
          : (rowRefs.current.get(pending.path) ?? null);
    if (target === null) return;
    pendingFocusRef.current = null;
    target.focus();
  });

  const listingMatches =
    listing !== null &&
    listing.domain === root.domain &&
    listing.drive === root.drive &&
    listing.path === path;

  // biome-ignore lint/correctness/useExhaustiveDependencies: `reload` asks for the same folder again after an action.
  useEffect(() => {
    const token = ++listTokenRef.current;
    const prev = listingRef.current;
    const preserveCount =
      prev !== null &&
      prev.domain === root.domain &&
      prev.drive === root.drive &&
      prev.path === path &&
      prev.entries.length > 500
        ? prev.entries.length
        : 0;
    setNotice(null);
    setLoadingInitial(true);
    setLoadingMore(false);
    void (async () => {
      try {
        const first = await filesReadonlyList(root.domain, root.drive, path);
        if (listTokenRef.current !== token) return;
        if (preserveCount === 0 || first.next == null) {
          setListing(first);
          return;
        }
        const entries = [...first.entries];
        const seen = new Set(entries.map((entry) => entry.id));
        let cursor: string | null | undefined = first.next;
        let total = first.total;
        while (entries.length < preserveCount && cursor != null) {
          const page = await filesReadonlyList(root.domain, root.drive, path, { after: cursor });
          if (listTokenRef.current !== token) return;
          for (const entry of page.entries) {
            if (!seen.has(entry.id)) {
              seen.add(entry.id);
              entries.push(entry);
            }
          }
          total = page.total ?? total;
          cursor = page.next != null && page.next !== cursor ? page.next : undefined;
        }
        setListing({ ...first, entries, next: cursor ?? undefined, total });
      } catch (raw: unknown) {
        if (listTokenRef.current !== token) return;
        logFailure("files.readOnlyList")(raw);
        setNotice(syncErrorMessage(raw));
      } finally {
        if (listTokenRef.current === token) {
          setLoadingInitial(false);
        }
      }
    })();
    return () => {
      listTokenRef.current += 1;
    };
  }, [root.domain, root.drive, path, reload, reloadSignal]);

  // "Open in Files" from a graph node's file: go to its folder and let the target go at once,
  // so a folder that is gone or fails to list never holds this browser; the entry is selected
  // and focused once that folder's listing is on screen.
  useEffect(() => {
    if (target === null) return;
    openTokenRef.current += 1;
    setOpening(null);
    setOpen(null);
    setPath(target.folder);
    seekingPagesRef.current = 0;
    setFound(null);
    setSeeking({ folder: target.folder, entryId: target.entryId, open: target.open === true });
    filesTargetStore.getState().take(target.seq);
  }, [target]);

  const handleLoadMore = useCallback(async (): Promise<void> => {
    const current = listingRef.current;
    if (
      loadingMore ||
      loadingInitial ||
      current === null ||
      current.domain !== root.domain ||
      current.drive !== root.drive ||
      current.path !== path ||
      current.next == null
    ) {
      return;
    }
    const cursor = current.next;
    const token = listTokenRef.current;
    setLoadingMore(true);
    setNotice(null);
    try {
      const page = await filesReadonlyList(root.domain, root.drive, path, { after: cursor });
      if (listTokenRef.current !== token) return;
      setListing((prev) => {
        if (prev === null || prev.path !== page.path) return page;
        const seen = new Set(prev.entries.map((entry) => entry.id));
        const appended = page.entries.filter((entry) => !seen.has(entry.id));
        return {
          ...prev,
          entries: [...prev.entries, ...appended],
          next: page.next,
          total: page.total ?? prev.total,
        };
      });
    } catch (raw: unknown) {
      if (listTokenRef.current !== token) return;
      logFailure("files.readOnlyList")(raw);
      setNotice(syncErrorMessage(raw));
    } finally {
      if (listTokenRef.current === token) {
        setLoadingMore(false);
      }
    }
  }, [loadingMore, loadingInitial, root.domain, root.drive, path]);

  useEffect(() => {
    if (seeking === null) return;
    if (path !== seeking.folder) {
      setSeeking(null);
      return;
    }
    if (!listingMatches || loadingInitial || loadingMore) return;
    const entry = listing.entries.find((e) => e.id === seeking.entryId);
    if (entry) {
      setSelected(entry.id);
      pendingFocusRef.current = { to: "row", path: entry.path };
      if (seeking.open && entry.kind !== "folder") setFound(entry);
      setSeeking(null);
      return;
    }
    if (listing.next != null && seekingPagesRef.current < 50) {
      seekingPagesRef.current += 1;
      void handleLoadMore();
      return;
    }
    setSelected(null);
    setSeeking(null);
  }, [seeking, path, listing, listingMatches, loadingInitial, loadingMore, handleLoadMore]);

  async function act(what: string, call: () => Promise<unknown>): Promise<void> {
    setBusy(true);
    setNotice(null);
    try {
      await call();
    } catch (raw: unknown) {
      logFailure(what)(raw);
      setNotice(syncErrorMessage(raw));
    } finally {
      setBusy(false);
      setReload((n) => n + 1);
    }
  }

  async function chooseFolder(): Promise<void> {
    const picked = await openFolder({ directory: true, multiple: false });
    if (typeof picked !== "string") return;
    await act("files.setFolder", () => filesSetFolder(root.domain, root.drive, picked));
  }

  useEffect(() => {
    return () => {
      openTokenRef.current += 1;
    };
  }, []);

  // Files and folders dropped from Finder onto this drive while Rust says a drop uploads here
  // (writable, a desktop): the webview's drag hands absolute paths and a position in PHYSICAL
  // pixels. Only a drag over this drive's own section is taken, so two drives on one screen never
  // both upload it; over a folder row it goes into that folder (the row's path as Rust listed
  // it), anywhere else in the section into the folder listed.
  useEffect(() => {
    if (phone || !dropUpload) return;
    let unlisten: (() => void) | null = null;
    let cancelled = false;
    getCurrentWebview()
      .onDragDropEvent((event) => {
        const payload = event.payload;
        if (payload.type === "leave") {
          setDropOver(null);
          return;
        }
        const scale = window.devicePixelRatio || 1;
        const over = document.elementFromPoint(
          payload.position.x / scale,
          payload.position.y / scale,
        );
        const inside = over !== null && sectionRef.current?.contains(over) === true;
        const rowId = inside
          ? (over.closest("[data-drop-folder]")?.getAttribute("data-drop-folder") ?? null)
          : null;
        const folder =
          rowId === null
            ? null
            : (listingRef.current?.entries.find(
                (entry) => entry.id === rowId && entry.kind === "folder",
              ) ?? null);
        if (payload.type !== "drop") {
          setDropOver(folder?.id ?? null);
          return;
        }
        setDropOver(null);
        if (!inside || payload.paths.length === 0) return;
        queueUpload(folder?.path ?? listedFolderRef.current, payload.paths);
      })
      .then((fn) => {
        if (cancelled) {
          fn();
          return;
        }
        unlisten = fn;
      })
      .catch(logFailure("files.listenDragDrop"));
    return () => {
      cancelled = true;
      unlisten?.();
      setDropOver(null);
    };
  }, [phone, dropUpload, queueUpload]);

  async function handleOpenFile(entry: ReadOnlyEntryVm): Promise<void> {
    if (
      room.leadToOpen({
        domain: root.domain,
        node: entry.node?.id,
        entryId: entry.id,
        path: entry.path,
      })
    ) {
      return;
    }
    const token = ++openTokenRef.current;
    setNotice(null);
    setOpening(entry.id);
    try {
      // A page has Keeperbook's whole screen on a phone or a tablet: this pane's pull strip and the
      // level's swipe zone would take the pen (KB/AD-8).
      if (phone && isPageName(entry.name)) {
        if (await openInKeeperbook(root.domain, entry.id, entry.name)) return;
        if (openTokenRef.current !== token) return;
      }
      await filesReadonlyGet(root.domain, entry.id);
      if (openTokenRef.current !== token) return;
      setOpen(entry);
      setVersionsOpen(false);
      pendingFocusRef.current = { to: "close" };
    } catch (raw: unknown) {
      if (openTokenRef.current !== token) return;
      logFailure("files.readOnlyGet")(raw);
      setNotice(syncErrorMessage(raw));
    } finally {
      if (openTokenRef.current === token) {
        setOpening(null);
      }
    }
  }

  // biome-ignore lint/correctness/useExhaustiveDependencies: opened once, as a press on its row would.
  useEffect(() => {
    if (found === null) return;
    setFound(null);
    void handleOpenFile(found);
  }, [found]);

  return (
    <section
      ref={sectionRef}
      aria-label={root.label}
      className="flex min-h-0 flex-1 flex-col gap-2"
    >
      <ReadOnlyRootSummary root={root} titled={titled}>
        {listing?.deleteDrive === true && listing.card.error === null && (
          // Not while an upload into the drive is planned, asked or sent: the drive is
          // not empty for long, and Rust re-plans the delete when it is confirmed.
          <DriveDelete
            drive={root}
            busy={busy || upload !== null}
            onDeleted={() => onDriveDeleted?.()}
            onNotice={setNotice}
          />
        )}
      </ReadOnlyRootSummary>
      {/* On a phone an open file has the room. */}
      {listing !== null && (!phone || open === null) && (
        <DriveCard
          card={listing.card}
          busy={busy}
          folded={phone}
          onChanged={() => setReload((n) => n + 1)}
          onReleaseNow={() => void act("files.releaseNow", () => filesReleaseNow(root.domain))}
        />
      )}
      {!phone &&
        listing !== null &&
        listing.card.folder === null &&
        listing.card.error === null && (
          <div className="px-3">
            <Button
              type="button"
              variant="outline"
              size="sm"
              className="min-h-11"
              disabled={busy}
              onClick={() => void chooseFolder()}
            >
              <FolderOpen className="size-4" aria-hidden="true" />
              {CHOOSE_FOLDER_LABEL}
            </Button>
          </div>
        )}
      {listing !== null && path === "" && listing.write.writable && listing.card.error === null && (
        <DriveRoles domain={root.domain} drive={root.drive} />
      )}
      {listing?.collection != null && (
        <p className="flex items-center gap-1 px-3 text-sm text-muted-foreground">
          <Library className="size-4" aria-hidden="true" />
          {`Collection: ${listing.collection}`}
        </p>
      )}
      {notice !== null && (
        <p role="alert" className="px-3 py-2 text-sm text-destructive">
          {notice}
        </p>
      )}
      {open !== null ? (
        <div className="flex min-h-0 flex-1 flex-col gap-2">
          <div className="flex flex-wrap gap-2 px-3">
            <Button
              ref={closeRef}
              type="button"
              variant="outline"
              size="sm"
              className="min-h-11"
              onClick={() => {
                pendingFocusRef.current = { to: "row", path: open.path };
                setOpen(null);
              }}
            >
              <X className="size-4" aria-hidden="true" />
              {READ_ONLY_CLOSE_LABEL}
            </Button>
            <Button
              type="button"
              variant="outline"
              size="sm"
              className="min-h-11"
              aria-expanded={versionsOpen}
              onClick={() => setVersionsOpen((was) => !was)}
            >
              <History className="size-4" aria-hidden="true" />
              {READ_ONLY_VERSIONS_LABEL}
            </Button>
          </div>
          <WithVersions
            versions={
              versionsOpen
                ? {
                    file: {
                      domain: root.domain,
                      at: { entry: open.id },
                      name: open.name,
                      kind: open.kind,
                    },
                    canRestore: (listing?.write ?? root.write).writable,
                    onAnother: () => {
                      // What it holds now comes to this device before the viewer reads it, and
                      // unsaved text comes back over it, which the viewer says.
                      filesReadonlyGet(root.domain, open.id)
                        .catch(logFailure("files.readOnlyGet"))
                        .finally(() => leaveKeepingDrafts(() => setReread((n) => n + 1)));
                    },
                    onClose: () => setVersionsOpen(false),
                  }
                : null
            }
          >
            <ReadOnlyViewer
              key={reread}
              root={root}
              entry={open}
              write={listing?.write ?? root.write}
              editId={listing?.editId ?? null}
              fresh={reread}
            />
          </WithVersions>
        </div>
      ) : (
        <div className="-my-1 flex flex-col gap-1 py-1 [contain:layout_paint] [overflow-wrap:anywhere]">
          {writable && (
            <DriveWriteBar
              drive={root}
              path={listedFolder}
              phone={phone}
              canPick={listing?.pickUpload === true}
              busy={busy || upload !== null}
              onUpload={(sources) => queueUpload(listedFolder, sources)}
              onChanged={() => setReload((n) => n + 1)}
              onNotice={setNotice}
            />
          )}
          {upload !== null && (
            <UploadPanel
              key={upload.id}
              drive={root}
              batch={upload}
              onState={setUploadState}
              onClose={(changed) => {
                setUploads((queued) => queued.slice(1));
                if (changed) setReload((n) => n + 1);
              }}
            />
          )}
          {listing?.queued != null && (
            <p role="status" className="px-3 text-sm text-muted-foreground">
              {listing.queued}
            </p>
          )}
          {path !== "" && (
            <div className="px-3">
              <Button
                ref={upRef}
                type="button"
                variant="ghost"
                size="sm"
                className="min-h-11"
                onClick={() => {
                  openTokenRef.current += 1;
                  setOpening(null);
                  pendingFocusRef.current = { to: "row", path };
                  setPath(listing ? parentPath(listing.path) : "");
                }}
              >
                <ChevronLeft className="size-4" aria-hidden="true" />
                {READ_ONLY_UP_LABEL}
              </Button>
            </div>
          )}
          {opening !== null && (
            <p role="status" className="px-3 py-2 text-sm text-muted-foreground">
              {READ_ONLY_OPENING_SENTENCE}
            </p>
          )}
          {listing?.empty != null && (
            <p className="px-3 py-2 text-sm text-muted-foreground">{listing.empty}</p>
          )}
          {listing !== null && listing.entries.length > 0 && (
            <ul className="flex flex-col">
              {listing.entries.map((entry) => (
                <DriveEntryRow
                  key={entry.id}
                  root={root}
                  entry={entry}
                  phone={phone}
                  writable={writable}
                  graphHeld={graphHeld}
                  busy={busy}
                  selected={selected === entry.id}
                  dropOver={dropOver === entry.id}
                  registerRow={(node) => {
                    if (node === null) rowRefs.current.delete(entry.path);
                    else rowRefs.current.set(entry.path, node);
                  }}
                  onOpen={() => {
                    if (entry.kind === "folder") {
                      openTokenRef.current += 1;
                      setOpening(null);
                      pendingFocusRef.current = { to: "up" };
                      setPath(entry.path);
                    } else {
                      void handleOpenFile(entry);
                    }
                  }}
                  act={act}
                  onChanged={() => setReload((n) => n + 1)}
                  onNotice={setNotice}
                />
              ))}
            </ul>
          )}
          {listingMatches && listing.next != null && (
            <div className="flex items-center justify-between gap-2 px-3 py-2">
              <span className="text-xs text-muted-foreground">
                {listing.total != null
                  ? `Showing ${listing.entries.length} of ${listing.total}`
                  : `Showing ${listing.entries.length}`}
              </span>
              <Button
                type="button"
                variant="outline"
                size="sm"
                className="min-h-11"
                disabled={loadingMore || loadingInitial || busy}
                onClick={() => void handleLoadMore()}
              >
                {loadingMore ? "Loading…" : READ_ONLY_LOAD_MORE_LABEL}
              </Button>
            </div>
          )}
        </div>
      )}
    </section>
  );
}

/**
 * One entry of a listed folder: its row button (a folder opens, a file opens in its viewer), its
 * state on this device, its node and, on a writable drive, its writes — the "More" list, the same
 * list as a desktop's right-click menu, and Delete/Backspace on the focused row asking the same
 * confirmation. A folder row is a drop target while a drop uploads here (`dropOver` lights it).
 */
function DriveEntryRow({
  root,
  entry,
  phone,
  writable,
  graphHeld,
  busy,
  selected,
  dropOver,
  registerRow,
  onOpen,
  act,
  onChanged,
  onNotice,
}: {
  root: ReadOnlyRootVm;
  entry: ReadOnlyEntryVm;
  phone: boolean;
  writable: boolean;
  graphHeld: boolean;
  busy: boolean;
  selected: boolean;
  dropOver: boolean;
  registerRow: (node: HTMLButtonElement | null) => void;
  onOpen: () => void;
  act: (what: string, call: () => Promise<unknown>) => Promise<void>;
  onChanged: () => void;
  onNotice: (message: string | null) => void;
}) {
  const buttonRef = useRef<HTMLButtonElement | null>(null);
  const writes = useEntryWrites({
    drive: root,
    entry,
    phone,
    busy,
    onChanged,
    onNotice,
    onDismiss: () => buttonRef.current?.focus(),
  });
  const Icon = iconForKind(entry.kind);
  const folder = entry.kind === "folder";
  const row = (
    <li
      aria-current={selected ? "true" : undefined}
      data-drop-folder={writable && folder ? entry.id : undefined}
      data-drop-over={dropOver ? "" : undefined}
      className={cn(
        "flex flex-wrap items-center gap-1 rounded-md pr-3 pl-1",
        selected && "bg-accent",
        "data-[state=open]:bg-accent",
        dropOver && "bg-accent ring-2 ring-ring ring-inset",
      )}
    >
      <button
        ref={(node) => {
          buttonRef.current = node;
          registerRow(node);
        }}
        type="button"
        data-testid={`${READ_ONLY_ROW_TESTID}-${entry.id}`}
        // A row with more controls (writes, its node) keeps its name 8rem wide and
        // the controls wrap below it rather than squeezing it to a few letters.
        className={cn(
          "flex min-h-11 flex-1 items-center gap-2 py-2 pr-3 pl-2 text-sm",
          writable || graphHeld ? "min-w-32" : "min-w-0",
        )}
        onClick={onOpen}
        onKeyDown={(event) => {
          // Finder's keys for a delete (⌫, ⌘⌫, Delete): the confirmation, never the delete.
          if (
            writable &&
            (event.key === "Delete" || event.key === "Backspace") &&
            !event.altKey &&
            !event.ctrlKey &&
            !event.shiftKey
          ) {
            event.preventDefault();
            writes.askDelete();
          }
        }}
      >
        <Icon className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
        <span className="truncate">{entry.name}</span>
        {entry.outside !== undefined && (
          <span className="shrink-0 text-xs text-muted-foreground">{TWO_TEXTS_LABEL}</span>
        )}
      </button>
      {/* A folder holds no bytes: only its pin and what is still arriving show. */}
      {(!folder || entry.local.pinned !== "none") && (
        <LocalStateMark local={entry.local} folder={folder} />
      )}
      <EntryTags node={entry.node} tags={entry.tags} />
      {folder ? (
        <PinButton
          pinned={entry.local.pinned}
          busy={busy}
          onPin={() => void act("files.pin", () => filesPin(root.domain, root.drive, entry.path))}
          onUnpin={() =>
            void act("files.unpin", () => filesUnpin(root.domain, root.drive, entry.path))
          }
        />
      ) : (
        <FileActions
          local={entry.local}
          busy={busy}
          onDownload={() =>
            void act("files.materialize", () =>
              filesMaterialize(root.domain, root.drive, entry.path),
            )
          }
          onRelease={() =>
            void act("files.dehydrate", () => filesDehydrate(root.domain, root.drive, entry.path))
          }
        />
      )}
      {graphHeld && (entry.node !== null || writable) && (
        <EntryNodeButton
          domain={root.domain}
          entryId={entry.id}
          node={entry.node}
          held={graphHeld}
          writable={writable}
        />
      )}
      {writable && writes.more}
      {writable && writes.panel}
    </li>
  );
  return writable && !phone ? <EntryContextMenu writes={writes}>{row}</EntryContextMenu> : row;
}

export function ReadOnlyRootsSection({
  roots,
  onDriveDeleted,
}: {
  roots: ReadOnlyRootVm[];
  /** A drive was deleted from here: the host reads the roots again. */
  onDriveDeleted?: () => void;
}) {
  if (roots.length === 0) return null;
  return (
    <div data-slot={READ_ONLY_ROOTS_SLOT} className="flex flex-col gap-4">
      {roots.map((root) => (
        <ReadOnlyRootBrowser
          key={`${root.domain}/${root.drive}`}
          root={root}
          onDriveDeleted={onDriveDeleted}
        />
      ))}
    </div>
  );
}
