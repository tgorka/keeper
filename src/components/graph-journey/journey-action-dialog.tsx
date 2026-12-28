/**
 * Reusable River Journey modal dialog for creating files (`.md`), adding files, creating folders
 * (stones), adding web pages and other addresses, making variants of a file, renaming files/folders, and
 * confirming deletions (with Rust's `deletePlan` when available).
 *
 * In a drive with an inbox something new waits there, meant for the place it was made on; the dialog
 * says so, and `Put it there now` skips the wait for this one alone (graph-modules E04).
 *
 * Uses only Riverlight/semantic CSS tokens (`check:design`-clean), attaches a window-level Escape
 * guard so Escape always works even during loading/refusal, restores focus on close, and never
 * auto-focuses the destructive Delete button.
 */

import {
  CopyPlus,
  FilePlus,
  Files,
  FolderPlus,
  Globe,
  Loader2,
  Pencil,
  Trash2,
  X,
} from "lucide-react";
import { type FormEvent, useCallback, useEffect, useId, useRef, useState } from "react";
import type { LeftOutPort } from "@/hooks/use-left-out";
import type { CoreClient } from "@/lib/core";
import type { DomainVm, GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { splitEnding } from "@/lib/keeperbook/page-naming";
import { type Click, followPresses, meantForAnother } from "@/lib/presses";
import { keptAddress, programScheme } from "@/lib/sources/program";
import { takesPrograms, WEB_ALONE } from "@/lib/sources/takes";
import type { Place } from "./atlas";
import {
  type AddedPage,
  AsksAnew,
  actionErrorSentence,
  addDriveFiles,
  addWebPage,
  type CreatedItem,
  createDriveFile,
  createDriveFolder,
  type DeleteNodePlan,
  deleteJourneyNode,
  destinationOf,
  driveNameOf,
  type FileToDelete,
  makeVariant,
  planDeleteJourneyNode,
  planVariant,
  renameJourneyNode,
} from "./drive-actions";
import { DriveMark } from "./drive-marks";
import type {
  JourneyConversationShell,
  JourneyFilesShell,
  JourneyPromoteShell,
} from "./shell-port";
import type { TopicDone } from "./topics";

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
    | { kind: "add-files"; parentId: string; parentTitle: string }
    | { kind: "create-folder"; parentId: string; parentTitle: string }
    /** `address` is one that was pasted on the place. */
    | { kind: "add-page"; parentId: string; parentTitle: string; address?: string }
    | { kind: "rename"; node: GraphRiverNodeVm; currentName: string }
    /** With `file` the drive's file is named too, and the map may have no node for it. */
    | { kind: "delete"; node: GraphRiverNodeVm; file?: FileToDelete }
    /** A file of its own that starts as this one is, kept beside its main file (D-90). */
    | { kind: "variant"; node: GraphRiverNodeVm }
    // Other dialogs' (`LeaveOutDialog`, `RulesDialog`, `BundleDialog`, `PromoteDialog`, `ConversationChatDialog`), which stand in this one's place.
    | { kind: "leave-out"; node: GraphRiverNodeVm }
    | { kind: "rules"; node: GraphRiverNodeVm }
    | { kind: "export"; node: GraphRiverNodeVm }
    | {
        kind: "promote";
        node: GraphRiverNodeVm;
        rootId: string;
        sessionId: string;
        sessionTitle: string;
      }
    | {
        kind: "chat";
        node: GraphRiverNodeVm;
        threadId: string;
        environmentId: string;
        title: string;
      }
  );

/** What asks before a file goes, for whoever leads to it from elsewhere. */
export type DeleteRequest = Extract<JourneyActionRequest, { kind: "delete" }>;

export type JourneyActionOutcome =
  | {
      kind: "added";
      page: AddedPage;
      drive: DomainVm;
      title: string;
      parentTitle: string;
      /** Built here for non-stood pages so River stays lean until this dialog is pressed. */
      done: TopicDone;
      /** Sentence shown when a stood page is still pending on this device. */
      pendingSentence: string;
    }
  | { kind: "created"; item: CreatedItem }
  | { kind: "renamed"; nodeId: string; name: string; title: string; proposed?: boolean }
  | { kind: "deleted"; nodeId: string; isCollection: boolean; proposed?: boolean }
  /** A place's rules were written: the line that says so, with its way back. */
  | { kind: "ruled"; done: TopicDone };

/** Another dialog's request, which stands in this one's place. */
const isElsewhere = (
  request: JourneyActionRequest,
): request is Extract<
  JourneyActionRequest,
  { kind: "leave-out" | "rules" | "export" | "promote" | "chat" }
> =>
  request.kind === "leave-out" ||
  request.kind === "rules" ||
  request.kind === "export" ||
  request.kind === "promote" ||
  request.kind === "chat";

export interface JourneyActionDialogProps {
  request: JourneyActionRequest | null;
  client: CoreClient;
  /** The drive of a request that names no place. */
  domain: DomainVm;
  filesShell?: JourneyFilesShell;
  /** What a drive leaves out of the search: the other dialog's alone. */
  leftOut?: LeftOutPort;
  /** Asks for a folder of this computer: the export's alone. */
  pickFolder?(): Promise<string | null>;
  /** Session promotion panel bridge (main window only, story 2.6). */
  promote?: JourneyPromoteShell;
  /** Saved conversation chat / T3 opener bridge (story 2.6). */
  conversation?: JourneyConversationShell;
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
  const pageTitleId = useId();
  const inputRef = useRef<HTMLInputElement>(null);
  const pageTitleRef = useRef<HTMLInputElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const previousFocusRef = useRef<HTMLElement | null>(null);
  const busyRef = useRef(false);
  /** The files under way can be stopped: `null` while there are none, `true` once it was asked. */
  const [stopping, setStopping] = useState<boolean | null>(null);
  const stopRef = useRef(false);
  const runIdRef = useRef<string | null>(null);
  const [name, setName] = useState("");
  /** The title of what is added by its address, which is the name. */
  const [pageTitle, setPageTitle] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /** What the map did not take of an action the drive did: said before the dialog closes. */
  const [notice, setNotice] = useState<string | null>(null);
  const [deletePlan, setDeletePlan] = useState<DeleteNodePlan | null>(null);
  const [planningDelete, setPlanningDelete] = useState(false);
  /** The question on the screen holds no more: the next press asks it anew, and `turn` counts how often it was. */
  const [asksAnew, setAsksAnew] = useState(false);
  const [turn, setTurn] = useState(0);
  const askedTurn = useRef(turn);
  /** When `Delete` could first be pressed: a press begun before that, or the second of two, was for what stood there. */
  const deletableAt = useRef(0);
  /** The click that sends the form, which says itself when it was made. */
  const clicked = useRef<Click | undefined>(undefined);
  useEffect(followPresses, []);
  const [files, setFiles] = useState<readonly File[]>([]);
  /** Absolute paths chosen via the desktop OS picker (files or folders, streamed by path). */
  const [sourcePaths, setSourcePaths] = useState<readonly string[]>([]);
  const canPickByPath =
    filesShell?.pickSources !== undefined &&
    filesShell?.uploadPlan !== undefined &&
    filesShell?.uploadRun !== undefined;
  /** Whether the drive takes the address of a place in a program; `null` until that is known. */
  const [programs, setPrograms] = useState<boolean | null>(null);
  /** Where this goes unless it is put there now: whether it waits in the inbox, and for a place. */
  const [waits, setWaits] = useState<{ meant: boolean } | null>(null);
  /** The main file a variant will stand beside, once it is known. */
  const [beside, setBeside] = useState<string | null>(null);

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
    if (request === null || isElsewhere(request)) return;
    if (previousFocusRef.current === null && document.activeElement instanceof HTMLElement) {
      previousFocusRef.current = document.activeElement;
    }
    busyRef.current = false;
    setBusy(false);
    setError(null);
    setNotice(null);
    setDeletePlan(null);
    setPlanningDelete(false);
    setAsksAnew(false);
    if (request.kind === "variant") {
      const typed = () => inputRef.current !== null && inputRef.current.value !== filled.current;
      setBeside(null);
      if (!again || !typed()) {
        filled.current = "";
        setName("");
        requestAnimationFrame(() => inputRef.current?.focus());
      }
      let open = true;
      planVariant(client, domain, target).then(
        ({ copied, main }) => {
          if (!open) return;
          setBeside(main.name);
          if (typed()) return;
          // It begins as the file's own name: what tells this one apart is written behind it.
          const stem = splitEnding(copied.name)[0].length;
          filled.current = `${copied.name.slice(0, stem)} ${copied.name.slice(stem)}`;
          setName(filled.current);
          requestAnimationFrame(() => {
            inputRef.current?.focus();
            inputRef.current?.setSelectionRange(stem + 1, stem + 1);
          });
        },
        (err: unknown) => {
          if (open) setError(actionErrorSentence(err, "keeper could not read this file's name."));
        },
      );
      return () => {
        open = false;
      };
    }
    if (request.kind === "rename") {
      const show = (shown: string) => {
        filled.current = shown;
        setName(shown);
        requestAnimationFrame(() => {
          const el = inputRef.current;
          if (el === null) return;
          el.focus();
          const [stem, ending] = splitEnding(shown);
          if (ending !== "" && request.node.kind !== "Collection") {
            el.setSelectionRange(0, stem.length);
          } else el.select();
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
    if (request.kind !== "delete") {
      if (again) return;
      const given = request.kind === "add-page" ? keptAddress(request.address ?? "") : "";
      setName(given);
      setPageTitle("");
      setFiles([]);
      setSourcePaths([]);
      requestAnimationFrame(() => (given === "" ? inputRef : pageTitleRef).current?.focus());
      return;
    }
    // Delete confirmation: focus Cancel immediately (never the destructive Delete button),
    // and ask Rust for the exact delete plan.
    let live = true;
    setPlanningDelete(true);
    // Also when it is asked anew: the button that did it would answer the new question.
    if (!again || askedTurn.current !== turn)
      requestAnimationFrame(() => cancelRef.current?.focus());
    askedTurn.current = turn;
    const { node, file } = request;
    void planDeleteJourneyNode(client, domain, { ...node, id: target }, filesShell, file).then(
      (plan) => {
        if (!live) return;
        deletableAt.current = Date.now();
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
  }, [request, client, domain, target, filesShell, turn]);

  const adds = request?.kind === "create-file" || request?.kind === "add-files";
  useEffect(() => {
    setWaits(null);
    if (!adds) return;
    let live = true;
    destinationOf(client, domain, target).then(
      (to) => {
        if (live && to?.waits === true) setWaits({ meant: to.meantFor !== null });
      },
      // What keeps it from being told is said when it is made.
      () => undefined,
    );
    return () => {
      live = false;
    };
  }, [adds, client, domain, target]);

  const adding = request?.kind === "add-page";
  useEffect(() => {
    setPrograms(null);
    if (!adding) return;
    let live = true;
    void takesPrograms(client, domain).then((takes) => {
      if (live) setPrograms(takes);
    });
    return () => {
      live = false;
    };
  }, [adding, client, domain]);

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

  if (request === null || isElsewhere(request)) return null;

  const heading =
    request.kind === "create-file"
      ? `New file in ${request.parentTitle}`
      : request.kind === "add-files"
        ? `Add files to ${request.parentTitle}`
        : request.kind === "create-folder"
          ? `New folder in ${request.parentTitle}`
          : request.kind === "add-page"
            ? `${programs ? "Add an address" : "Add a web page"} to ${request.parentTitle}`
            : request.kind === "rename"
              ? `Rename “${request.currentName}”`
              : request.kind === "variant"
                ? `Make a variant of ${request.node.title}`
                : deletePlan?.question ||
                  request.file?.question ||
                  `Delete “${request.node.title}”?`;

  const submit = async (now: boolean) => {
    if (busyRef.current || notice !== null) return;
    if (asksAnew) {
      setTurn((count) => count + 1);
      return;
    }
    if (
      request.kind === "delete" &&
      (planningDelete ||
        deletePlan === null ||
        deletePlan.refusal !== null ||
        meantForAnother(deletableAt.current, clicked.current))
    ) {
      return;
    }
    busyRef.current = true;
    setBusy(true);
    setStopping(null);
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
      if (request.kind === "add-files") {
        stopRef.current = false;
        runIdRef.current = null;
        setStopping(false);
        if (
          sourcePaths.length > 0 &&
          filesShell?.uploadPlan !== undefined &&
          filesShell?.uploadRun !== undefined
        ) {
          const { resolveInboxDestination, finalizeUploadedPaths } = await import(
            "./inbox-drop-actions"
          );
          const dest = await resolveInboxDestination(client, domain, target, { now });
          const plan = await filesShell.uploadPlan(
            domain.domain,
            dest.folder.drive,
            dest.folder.path,
            [...sourcePaths],
          );
          if (plan.refusal !== null) {
            throw new Error(plan.refusal);
          }
          // Stopped before a file of it went: as a Cancel.
          if (stopRef.current) {
            restoreFocusAndClose();
            return;
          }
          const runId = Array.from(crypto.getRandomValues(new Uint8Array(16)), (b) =>
            b.toString(16).padStart(2, "0"),
          ).join("");
          runIdRef.current = runId;
          const run = await filesShell.uploadRun(
            domain.domain,
            dest.folder.drive,
            dest.folder.path,
            [...sourcePaths],
            "keep_both",
            runId,
            () => {},
          );
          const { items, refused } = await finalizeUploadedPaths(client, domain, dest, run);
          for (const item of items) onComplete({ kind: "created", item });
          const said = [
            ...refused.map(({ name: itemName, why }) => `${itemName}: ${why}`),
            ...items.flatMap(({ name: itemName, notice: itemNotice }) =>
              itemNotice === undefined ? [] : [`${itemName}: ${itemNotice}`],
            ),
          ];
          if (stopRef.current) said.unshift(run.summary);
          finish(said.length === 0 ? undefined : said.join(" "));
          return;
        }
        const { items, refused } = await addDriveFiles(
          client,
          domain,
          target,
          files,
          { now },
          () => stopRef.current,
        );
        for (const item of items) onComplete({ kind: "created", item });
        const said = [
          ...refused.map(({ name, why }) => `${name}: ${why}`),
          ...items.flatMap(({ name, notice }) =>
            notice === undefined ? [] : [`${name}: ${notice}`],
          ),
        ];
        if (stopRef.current) {
          said.unshift(`${items.length} of ${files.length} went before it was stopped.`);
        }
        finish(said.length === 0 ? undefined : said.join(" "));
        return;
      }
      if (request.kind === "add-page") {
        // Shown as it will stand, also where it is refused.
        const address = keptAddress(name);
        setName(address);
        const title = pageTitle.trim();
        const page = await addWebPage(client, domain, target, address, title);
        // The line above the map says what became of it and takes the focus, or the page's row does.
        previousFocusRef.current = null;
        restoreFocusAndClose();
        const { parentTitle } = request;
        const done: TopicDone = {
          act: "done",
          title: `New ${page.program ? "address" : "page"} “${title}” in ${parentTitle}`,
          lines: [page.sentence],
          undo:
            page.nodeId === null
              ? null
              : {
                  drive: domain,
                  edit: { kind: "archive_node", node_id: page.nodeId },
                  title: `“${title}” is taken back`,
                },
        };
        onComplete({
          kind: "added",
          page,
          drive: domain,
          title,
          parentTitle,
          done,
          pendingSentence: `${page.sentence} The map shows it once it was sent.`,
        });
        return;
      }
      if (request.kind === "create-file" || request.kind === "create-folder") {
        const item =
          request.kind === "create-file"
            ? await createDriveFile(client, domain, target, name, { now })
            : await createDriveFolder(client, domain, target, name);
        onComplete({ kind: "created", item });
        finish(item.notice);
        return;
      }
      if (request.kind === "variant") {
        const item = await makeVariant(client, domain, target, name);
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
        request.file,
      );
      // What the node stands for is still there: the map goes on as it is.
      if (deleted.isOtherNode !== true || request.file?.bare) {
        onComplete({
          kind: "deleted",
          nodeId: request.node.id,
          isCollection: request.node.kind === "Collection",
          proposed: deleted.proposed,
        });
      }
      finish(deleted.notice);
    } catch (err: unknown) {
      setAsksAnew(err instanceof AsksAnew);
      setError(
        actionErrorSentence(
          err,
          request.kind === "delete"
            ? "keeper could not delete this item."
            : request.kind === "rename"
              ? "keeper could not rename this item."
              : request.kind === "add-page"
                ? "keeper could not add this address."
                : request.kind === "variant"
                  ? "keeper could not make this variant."
                  : "keeper could not create this item.",
        ),
      );
      busyRef.current = false;
      setBusy(false);
    }
  };

  const onSubmit = (event: FormEvent) => {
    event.preventDefault();
    void submit(false);
  };
  const plural = files.length + sourcePaths.length > 1;
  const kept = adding ? keptAddress(name) : "";
  /** The scheme of a program's address, which this drive may take or not. */
  const scheme = adding ? programScheme(kept) : null;
  const refused = scheme !== null && programs === false;
  const ready =
    request.kind === "add-files"
      ? files.length > 0 || sourcePaths.length > 0
      : name.trim() !== "" && (!adding || pageTitle.trim() !== "");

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
            {request.kind === "add-files" && <Files className="size-4 shrink-0" aria-hidden />}
            {request.kind === "create-folder" && (
              <FolderPlus className="size-4 shrink-0" aria-hidden />
            )}
            {adding && <Globe className="size-4 shrink-0" aria-hidden />}
            {request.kind === "rename" && <Pencil className="size-4 shrink-0" aria-hidden />}
            {request.kind === "variant" && <CopyPlus className="size-4 shrink-0" aria-hidden />}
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

        <form
          onSubmit={onSubmit}
          onClickCapture={(event) => {
            clicked.current = event;
          }}
          className="journey-action-form"
        >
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
                {request.kind === "add-files"
                  ? canPickByPath
                    ? "Files or folders"
                    : "Files (up to 2.9 MB each)"
                  : request.kind === "create-file"
                    ? "File name (defaults to .md)"
                    : request.kind === "create-folder"
                      ? "Folder name"
                      : adding
                        ? "Address"
                        : request.kind === "variant"
                          ? "Name of the variant"
                          : "New name"}
              </label>
              {request.kind === "add-files" && canPickByPath ? (
                <div className="flex flex-col gap-2">
                  <div className="flex flex-wrap gap-2">
                    <button
                      type="button"
                      className="journey-action-btn"
                      disabled={busy}
                      onClick={() => {
                        void filesShell
                          ?.pickSources?.(false)
                          .then((picked) => {
                            if (picked !== null) {
                              setSourcePaths(picked);
                              setFiles([]);
                              if (error !== null) setError(null);
                            }
                          })
                          .catch((err: unknown) =>
                            setError(
                              actionErrorSentence(err, "keeper could not open the file picker."),
                            ),
                          );
                      }}
                    >
                      Choose files…
                    </button>
                    <button
                      type="button"
                      className="journey-action-btn"
                      disabled={busy}
                      onClick={() => {
                        void filesShell
                          ?.pickSources?.(true)
                          .then((picked) => {
                            if (picked !== null) {
                              setSourcePaths(picked);
                              setFiles([]);
                              if (error !== null) setError(null);
                            }
                          })
                          .catch((err: unknown) =>
                            setError(
                              actionErrorSentence(err, "keeper could not open the folder picker."),
                            ),
                          );
                      }}
                    >
                      Choose folder…
                    </button>
                  </div>
                  {sourcePaths.length > 0 && (
                    <p className="journey-action-hint" role="status">
                      {sourcePaths.length === 1
                        ? `Selected: ${sourcePaths[0].split(/[\\/]/).pop() ?? sourcePaths[0]}`
                        : `${sourcePaths.length} items selected`}
                    </p>
                  )}
                </div>
              ) : request.kind === "add-files" ? (
                <input
                  id={inputId}
                  ref={inputRef}
                  type="file"
                  multiple
                  className="journey-action-input"
                  disabled={busy}
                  onChange={(event) => {
                    setFiles([...(event.target.files ?? [])]);
                    if (error !== null) setError(null);
                  }}
                />
              ) : (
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
                        : request.kind === "add-page"
                          ? programs
                            ? "https:// or obsidian://"
                            : "https://"
                          : request.kind === "variant"
                            ? request.node.title
                            : request.currentName
                  }
                  {...(adding ? { spellCheck: false, inputMode: "url" as const } : {})}
                  onChange={(event) => {
                    setName(event.target.value);
                    if (error !== null) setError(null);
                  }}
                />
              )}
              {adding && !refused && kept !== name.trim() && (
                <p className="journey-action-hint journey-action-kept" role="status">
                  keeper will keep <span className="journey-action-kept-address">{kept}</span>
                </p>
              )}
              {scheme !== null && programs !== null && error === null && (
                <p className="journey-action-hint" role="status">
                  {refused ? WEB_ALONE : `This opens in the program for ${scheme} addresses.`}
                </p>
              )}
              {adding && (
                <>
                  <label htmlFor={pageTitleId} className="journey-action-label">
                    Title
                  </label>
                  <input
                    id={pageTitleId}
                    ref={pageTitleRef}
                    type="text"
                    className="journey-action-input"
                    value={pageTitle}
                    disabled={busy}
                    onChange={(event) => setPageTitle(event.target.value)}
                  />
                  <p className="journey-action-hint">
                    {scheme === null
                      ? "keeper keeps the address and the title, and reads nothing of the page."
                      : "keeper keeps the address and the title, and reads nothing behind it."}
                  </p>
                </>
              )}
              {request.kind === "variant" && (
                <p className="journey-action-hint" role="status">
                  A file of its own with the same content, kept beside{" "}
                  {beside === null ? "the main file" : `“${beside}”`}. The map lists the main file
                  and says how many variants it has.
                </p>
              )}
              {adds && waits !== null && (
                <p className="journey-action-hint" role="status">
                  {waits.meant
                    ? `${plural ? "They wait" : "It waits"} in the inbox, meant for ${"parentTitle" in request ? request.parentTitle : ""}.`
                    : `${plural ? "They wait" : "It waits"} in the inbox, without a place yet.`}
                </p>
              )}
              {error !== null && (
                <p className="journey-action-error" role="alert">
                  {error}
                </p>
              )}
            </div>
          )}

          <footer className="journey-action-foot">
            {busy && stopping !== null ? (
              <button
                type="button"
                className="journey-action-btn"
                disabled={stopping}
                onClick={() => {
                  stopRef.current = true;
                  setStopping(true);
                  setError(null);
                  if (runIdRef.current !== null) {
                    filesShell?.uploadCancel?.(runIdRef.current).catch((raw: unknown) => {
                      logFailure("river.uploadCancel")(raw);
                      // It goes on: it can be asked again.
                      if (!busyRef.current) return;
                      stopRef.current = false;
                      setStopping((was) => (was === null ? null : false));
                      setError("The stop did not arrive, so it goes on. Press it again.");
                    });
                  }
                }}
              >
                Stop after this file
              </button>
            ) : (
              <button
                ref={cancelRef}
                type="button"
                className="journey-action-btn"
                disabled={busy}
                onClick={restoreFocusAndClose}
              >
                {notice === null ? "Cancel" : "Close"}
              </button>
            )}
            {adds && waits?.meant === true && notice === null && (
              <button
                type="button"
                className="journey-action-btn"
                disabled={busy || !ready}
                onClick={() => void submit(true)}
              >
                {plural ? "Put them there now" : "Put it there now"}
              </button>
            )}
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
                  : !ready)
              }
            >
              {busy && <Loader2 className="size-3.5 journey-spin" aria-hidden />}
              {request.kind === "delete"
                ? asksAnew
                  ? "Ask once more"
                  : "Delete"
                : request.kind === "rename"
                  ? "Rename"
                  : request.kind === "add-files" || adding
                    ? "Add"
                    : "Create"}
            </button>
          </footer>
        </form>
      </div>
    </div>
  );
}
