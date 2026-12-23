/**
 * Reusable River Journey modal dialog for creating files (`.md`), creating folders (stones),
 * renaming files/folders, and confirming deletions (with Rust's `deletePlan` when available).
 *
 * Uses only Riverlight/semantic CSS tokens (`check:design`-clean), attaches a window-level Escape
 * guard so Escape always works even during loading/refusal, restores focus on close, and never
 * auto-focuses the destructive Delete button.
 */
import { FilePlus, FolderPlus, Loader2, Pencil, Trash2, X } from "lucide-react";
import { type FormEvent, useCallback, useEffect, useId, useRef, useState } from "react";
import type { LeftOutPort } from "@/hooks/use-left-out";
import type { CoreClient } from "@/lib/core";
import type { DomainVm, GraphRiverNodeVm } from "@/lib/core/gen/operations";
import type { Place } from "./atlas";
import {
  actionErrorSentence,
  type CreatedItem,
  createDriveFile,
  createDriveFolder,
  type DeleteNodePlan,
  deleteJourneyNode,
  driveNameOf,
  planDeleteJourneyNode,
  renameJourneyNode,
} from "./drive-actions";
import { DriveMark } from "./drive-marks";
import type { JourneyFilesShell } from "./shell-port";

/**
 * Where an action may be done: the folder something new goes to, or the node renamed or deleted, in
 * each drive that has it. Without any, the ids of the request are `domain`'s own.
 */
interface InDrives {
  places?: readonly Place[];
}

export type JourneyActionRequest = InDrives &
  (
    | { kind: "create-file"; parentId: string; parentTitle: string }
    | { kind: "create-folder"; parentId: string; parentTitle: string }
    | { kind: "rename"; node: GraphRiverNodeVm; currentName: string }
    | { kind: "delete"; node: GraphRiverNodeVm }
    // Another dialog's ({@link LeaveOutDialog}), which stands in this one's place.
    | { kind: "leave-out"; node: GraphRiverNodeVm }
  );

export type JourneyActionOutcome =
  | { kind: "created"; item: CreatedItem }
  | { kind: "renamed"; nodeId: string; name: string; title: string; proposed?: boolean }
  | { kind: "deleted"; nodeId: string; isCollection: boolean; proposed?: boolean };

export interface JourneyActionDialogProps {
  request: JourneyActionRequest | null;
  client: CoreClient;
  /** The drive of a request that names no place. */
  domain: DomainVm;
  filesShell?: JourneyFilesShell;
  /** What a drive leaves out of the search: the other dialog's alone. */
  leftOut?: LeftOutPort;
  onClose(): void;
  onComplete(outcome: JourneyActionOutcome): void;
}

export function JourneyActionDialog({
  request,
  client,
  domain: only,
  filesShell,
  onClose,
  onComplete,
}: JourneyActionDialogProps) {
  const [picked, setPicked] = useState<{ request: JourneyActionRequest; at: number } | null>(null);
  const places = request?.places ?? [];
  const place = places[picked !== null && picked.request === request ? picked.at : 0];
  const domain = place?.drive ?? only;
  const target =
    place?.id ?? (request === null ? "" : "node" in request ? request.node.id : request.parentId);
  /** The request on screen: another drive picked for it keeps what was typed. */
  const started = useRef<JourneyActionRequest | null>(null);
  /** The name the dialog filled in itself: anything else in the field is the person's. */
  const filled = useRef("");
  const titleId = useId();
  const descId = useId();
  const inputId = useId();
  const inputRef = useRef<HTMLInputElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const previousFocusRef = useRef<HTMLElement | null>(null);
  const busyRef = useRef(false);
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /** What the map did not take of an action the drive did: said before the dialog closes. */
  const [notice, setNotice] = useState<string | null>(null);
  const [deletePlan, setDeletePlan] = useState<DeleteNodePlan | null>(null);
  const [planningDelete, setPlanningDelete] = useState(false);

  const restoreFocusAndClose = useCallback(() => {
    const returnTo = previousFocusRef.current;
    previousFocusRef.current = null;
    onClose();
    if (returnTo?.isConnected) {
      requestAnimationFrame(() => returnTo.focus());
    }
  }, [onClose]);

  useEffect(() => {
    const again = started.current === request;
    started.current = request;
    if (request === null || request.kind === "leave-out") return;
    if (previousFocusRef.current === null && document.activeElement instanceof HTMLElement) {
      previousFocusRef.current = document.activeElement;
    }
    busyRef.current = false;
    setBusy(false);
    setError(null);
    setNotice(null);
    setDeletePlan(null);
    setPlanningDelete(false);
    if (request.kind === "rename") {
      const show = (shown: string) => {
        filled.current = shown;
        setName(shown);
        requestAnimationFrame(() => {
          const el = inputRef.current;
          if (el === null) return;
          el.focus();
          const dot = shown.lastIndexOf(".");
          if (dot > 0 && request.node.kind !== "Collection") el.setSelectionRange(0, dot);
          else el.select();
        });
      };
      const typed = () => inputRef.current !== null && inputRef.current.value !== filled.current;
      if (again && typed()) return;
      show(request.currentName);
      // The map's title is not the file's name (`plan.md` is `Plan`): the drive's own is edited.
      let open = true;
      driveNameOf(client, domain, target).then(
        (own) => {
          if (open && own !== null && !typed()) show(own);
        },
        () => undefined,
      );
      return () => {
        open = false;
      };
    }
    if (request.kind === "create-file" || request.kind === "create-folder") {
      if (again) return;
      setName("");
      requestAnimationFrame(() => inputRef.current?.focus());
      return;
    }
    // Delete confirmation: focus Cancel immediately (never the destructive Delete button),
    // and ask Rust for the exact delete plan.
    let live = true;
    setPlanningDelete(true);
    if (!again) requestAnimationFrame(() => cancelRef.current?.focus());
    void planDeleteJourneyNode(client, domain, { ...request.node, id: target }, filesShell).then(
      (plan) => {
        if (!live) return;
        setDeletePlan(plan);
        setPlanningDelete(false);
      },
      (err: unknown) => {
        if (!live) return;
        setPlanningDelete(false);
        setError(actionErrorSentence(err, "keeper could not check what deleting this will do."));
      },
    );
    return () => {
      live = false;
    };
  }, [request, client, domain, target, filesShell]);

  // Window-level Escape listener guarantees Escape closes the modal even while delete planning
  // is loading or when the Delete button is disabled by a refusal.
  useEffect(() => {
    if (request === null) return;
    const onWindowKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || busyRef.current) return;
      event.preventDefault();
      event.stopPropagation();
      restoreFocusAndClose();
    };
    window.addEventListener("keydown", onWindowKeyDown, true);
    return () => window.removeEventListener("keydown", onWindowKeyDown, true);
  }, [request, restoreFocusAndClose]);

  if (request === null || request.kind === "leave-out") return null;

  const heading =
    request.kind === "create-file"
      ? `New file in ${request.parentTitle}`
      : request.kind === "create-folder"
        ? `New folder in ${request.parentTitle}`
        : request.kind === "rename"
          ? `Rename “${request.currentName}”`
          : deletePlan?.question || `Delete “${request.node.title}”?`;

  const onSubmit = async (event: FormEvent) => {
    event.preventDefault();
    if (busyRef.current || notice !== null) return;
    if (
      request.kind === "delete" &&
      (planningDelete || deletePlan === null || deletePlan.refusal !== null)
    ) {
      return;
    }
    busyRef.current = true;
    setBusy(true);
    setError(null);
    // Done on the drive; a notice stays until it is read.
    const finish = (said: string | undefined) => {
      if (said === undefined) {
        restoreFocusAndClose();
        return;
      }
      setNotice(said);
      busyRef.current = false;
      setBusy(false);
      requestAnimationFrame(() => cancelRef.current?.focus());
    };
    try {
      if (request.kind === "create-file" || request.kind === "create-folder") {
        const create = request.kind === "create-file" ? createDriveFile : createDriveFolder;
        const item = await create(client, domain, target, name);
        onComplete({ kind: "created", item });
        finish(item.notice);
        return;
      }
      if (request.kind === "rename") {
        const renamed = await renameJourneyNode(
          client,
          domain,
          { ...request.node, id: target },
          name,
          filesShell,
        );
        onComplete({
          kind: "renamed",
          nodeId: request.node.id,
          name: renamed.name,
          title: renamed.title,
          proposed: renamed.proposed,
        });
        finish(renamed.notice);
        return;
      }
      const deleted = await deleteJourneyNode(
        client,
        domain,
        { ...request.node, id: target },
        deletePlan as DeleteNodePlan,
        filesShell,
      );
      onComplete({
        kind: "deleted",
        nodeId: request.node.id,
        isCollection: request.node.kind === "Collection",
        proposed: deleted.proposed,
      });
      finish(deleted.notice);
    } catch (err: unknown) {
      setError(
        actionErrorSentence(
          err,
          request.kind === "delete"
            ? "keeper could not delete this item."
            : request.kind === "rename"
              ? "keeper could not rename this item."
              : "keeper could not create this item.",
        ),
      );
      busyRef.current = false;
      setBusy(false);
    }
  };

  return (
    <div className="journey-action-backdrop">
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={request.kind === "delete" ? descId : undefined}
        className="journey-action-dialog"
        data-testid="journey-action-dialog"
        onKeyDown={(event) => {
          event.stopPropagation();
        }}
      >
        <header className="journey-action-head">
          <h2 id={titleId} className="journey-action-title">
            {request.kind === "create-file" && <FilePlus className="size-4 shrink-0" aria-hidden />}
            {request.kind === "create-folder" && (
              <FolderPlus className="size-4 shrink-0" aria-hidden />
            )}
            {request.kind === "rename" && <Pencil className="size-4 shrink-0" aria-hidden />}
            {request.kind === "delete" && <Trash2 className="size-4 shrink-0" aria-hidden />}
            <span>{heading}</span>
          </h2>
          <button
            type="button"
            className="journey-action-close"
            aria-label="Cancel"
            disabled={busy}
            onClick={restoreFocusAndClose}
          >
            <X className="size-4" aria-hidden />
          </button>
        </header>

        <form onSubmit={onSubmit} className="journey-action-form">
          {places.length > 1 && notice === null && (
            <fieldset className="journey-action-drives" disabled={busy}>
              <legend className="journey-action-label">Drive</legend>
              {places.map((one, index) => (
                <label key={`${one.drive.server} ${one.drive.domain}`}>
                  <input
                    type="radio"
                    name={`${titleId}-drive`}
                    checked={one === place}
                    onChange={() => setPicked({ request, at: index })}
                  />
                  <DriveMark drive={one.drive} />
                  {one.drive.domain}
                </label>
              ))}
            </fieldset>
          )}
          {notice !== null ? (
            <div className="journey-action-body">
              <p className="journey-action-hint" role="status">
                {notice}
              </p>
            </div>
          ) : request.kind === "delete" ? (
            <div className="journey-action-body" id={descId}>
              {planningDelete ? (
                <p className="journey-action-hint">
                  <Loader2 className="size-3.5 journey-spin" aria-hidden />
                  Checking what will be removed…
                </p>
              ) : deletePlan?.refusal ? (
                <p className="journey-action-error" role="alert">
                  {deletePlan.refusal}
                </p>
              ) : (
                deletePlan?.detail && <p className="journey-action-hint">{deletePlan.detail}</p>
              )}
              {error !== null && (
                <p className="journey-action-error" role="alert">
                  {error}
                </p>
              )}
            </div>
          ) : (
            <div className="journey-action-body">
              <label htmlFor={inputId} className="journey-action-label">
                {request.kind === "create-file"
                  ? "File name (defaults to .md)"
                  : request.kind === "create-folder"
                    ? "Folder name"
                    : "New name"}
              </label>
              <input
                id={inputId}
                ref={inputRef}
                type="text"
                className="journey-action-input"
                value={name}
                disabled={busy}
                placeholder={
                  request.kind === "create-file"
                    ? "note.md"
                    : request.kind === "create-folder"
                      ? "New collection"
                      : request.currentName
                }
                onChange={(event) => {
                  setName(event.target.value);
                  if (error !== null) setError(null);
                }}
              />
              {error !== null && (
                <p className="journey-action-error" role="alert">
                  {error}
                </p>
              )}
            </div>
          )}

          <footer className="journey-action-foot">
            <button
              ref={cancelRef}
              type="button"
              className="journey-action-btn"
              disabled={busy}
              onClick={restoreFocusAndClose}
            >
              {notice === null ? "Cancel" : "Close"}
            </button>
            <button
              type="submit"
              hidden={notice !== null}
              className={
                request.kind === "delete"
                  ? "journey-action-btn journey-action-btn-danger"
                  : "journey-action-btn journey-action-btn-primary"
              }
              disabled={
                busy ||
                (request.kind === "delete"
                  ? planningDelete || deletePlan === null || deletePlan.refusal !== null
                  : name.trim() === "")
              }
            >
              {busy && <Loader2 className="size-3.5 journey-spin" aria-hidden />}
              {request.kind === "delete"
                ? "Delete"
                : request.kind === "rename"
                  ? "Rename"
                  : "Create"}
            </button>
          </footer>
        </form>
      </div>
    </div>
  );
}
