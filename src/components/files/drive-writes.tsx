/**
 * The Files pane's writes on a drive whose domain is open (`files_writes: open`): upload (picked
 * or dropped files and folders, onto the open folder or a folder row), a new folder, per entry
 * Open, Reveal (in Finder or the file manager), New folder inside (a folder), Rename and Delete
 * — from "More" and, on a desktop, the row's context menu — and an empty drive's own delete.
 *
 * Rust (`keeper_files::organise`) plans and words everything: the upload's summary, the one
 * collision question and its answers, every refusal and outcome, the delete confirmation and
 * what can be recovered. This module renders those view models and sends back only what the
 * person chose — a drive, a drive-relative path, a name, a collision answer, and the absolute
 * paths the person picked or dropped (AD-65). Nothing here composes a path.
 */

import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { FolderPlus, MoreHorizontal, Trash2, Upload } from "lucide-react";
import { type FormEvent, Fragment, type ReactNode, useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuSeparator,
  ContextMenuTrigger,
} from "@/components/ui/context-menu";
import { Input } from "@/components/ui/input";
import { Progress } from "@/components/ui/progress";
import { logFailure } from "@/lib/failure";
import {
  filesDelete,
  filesDeletePlan,
  filesMakeFolder,
  filesOpenHere,
  filesRename,
  filesRevealHere,
  filesUploadCancel,
  filesUploadPlan,
  filesUploadRun,
} from "@/lib/ipc/client";
import type { Collide } from "@/lib/ipc/gen/Collide";
import type { DeletePlanVm } from "@/lib/ipc/gen/DeletePlanVm";
import type { ReadOnlyEntryVm } from "@/lib/ipc/gen/ReadOnlyEntryVm";
import type { UploadPlanVm } from "@/lib/ipc/gen/UploadPlanVm";
import type { UploadProgressVm } from "@/lib/ipc/gen/UploadProgressVm";
import type { UploadRunVm } from "@/lib/ipc/gen/UploadRunVm";
import { renamedPage } from "@/lib/keeperbook/page-naming";
import { pickedFiles } from "@/lib/picked-files";
import { REVEAL_LABEL as PLATFORM_REVEAL_LABEL } from "@/lib/stores/platform";
import { syncErrorMessage } from "@/lib/stores/sync";

export const UPLOAD_FILES_LABEL = "Upload files…";
export const UPLOAD_FOLDER_LABEL = "Upload a folder…";
export const NEW_FOLDER_LABEL = "New folder";
export const NEW_FOLDER_NAME_LABEL = "Name of the new folder";
export const CREATE_LABEL = "Create";
export const CANCEL_LABEL = "Cancel";
export const CLOSE_LABEL = "Close";
export const UPLOAD_LABEL = "Upload";
export const UPLOAD_STOP_LABEL = "Stop after this file";
export const UPLOAD_PANEL_LABEL = "Upload";
export const UPLOAD_PROGRESS_LABEL = "Upload progress";
export const UPLOAD_PLANNING_SENTENCE = "Looking at what you picked…";
export const OPEN_LABEL = "Open";
/** Rust's word for the file manager's reveal ("Reveal in Finder" / "Show in file manager"). */
export const REVEAL_LABEL = PLATFORM_REVEAL_LABEL;
export const RENAME_LABEL = "Rename";
export const RENAME_NAME_LABEL = "New name";
export const SAVE_LABEL = "Save";
export const DELETE_LABEL = "Delete";
/** A folder row's action: a new folder made inside it, without opening it. */
export const NEW_FOLDER_INSIDE_LABEL = "New folder inside";
export const NEW_FOLDER_INSIDE_NAME_LABEL = (name: string) => `Name of the new folder in ${name}`;
export const DELETE_DRIVE_LABEL = "Delete this drive";
export const MORE_LABEL = (name: string) => `More for ${name}`;
/** How many refused or outcome lines show before the rest fold away. */
export const LINES_SHOWN = 5;

/** A drive the writes act on, as the listing names it. */
export type DriveRef = { domain: string; drive: string };

/**
 * Lines a person reads one by one, with the rest folded behind one control. Each `key` is unique
 * in `lines`: two picks may share a target (one refused for the other), so callers key by place.
 */
function FoldedLines({ label, lines }: { label: string; lines: { key: string; text: string }[] }) {
  const [all, setAll] = useState(false);
  if (lines.length === 0) return null;
  const shown = all ? lines : lines.slice(0, LINES_SHOWN);
  return (
    <div className="flex flex-col gap-1">
      <ul aria-label={label} className="flex flex-col gap-1 text-sm">
        {shown.map((line) => (
          <li key={line.key} className="break-words">
            {line.text}
          </li>
        ))}
      </ul>
      {lines.length > LINES_SHOWN && (
        <Button
          type="button"
          variant="ghost"
          size="sm"
          className="min-h-11 self-start"
          onClick={() => setAll((was) => !was)}
        >
          {all ? "Show fewer" : `Show all ${lines.length}`}
        </Button>
      )}
    </div>
  );
}

type UploadPhase =
  | { phase: "planning" }
  | { phase: "planned"; plan: UploadPlanVm }
  | {
      phase: "running";
      id: string;
      plan: UploadPlanVm;
      progress: UploadProgressVm | null;
      /** The person asked it to stop, or did and that did not arrive. */
      stop: "asked" | "lost" | null;
    }
  | { phase: "done"; run: UploadRunVm }
  | { phase: "failed"; message: string };

/** One upload asked for: the paths picked or dropped into the folder listed then, and how far it is. */
export type UploadBatch = { id: number; folder: string; sources: string[]; state: UploadPhase };

/** Changes how far the upload `id` is, from how far it is by then. */
export type UploadStateSetter = (id: number, next: (was: UploadPhase) => UploadPhase) => void;

/**
 * One upload, from the plan Rust makes of its sources to what became of each file. Asks the
 * collision question once for the whole batch; `onClose(changed)` says whether anything may
 * have reached the drive, so the listing is read again. How far it is lies with the caller
 * (`onState`, a function that stays the same): a panel that was away while a file was open goes on
 * from there and never sends its files a second time.
 */
export function UploadPanel({
  drive,
  batch,
  onState,
  onClose,
}: {
  drive: DriveRef;
  batch: UploadBatch;
  onState: UploadStateSetter;
  onClose: (changed: boolean) => void;
}) {
  const { id: batchId, folder, sources, state } = batch;
  const planning = state.phase === "planning";

  useEffect(() => {
    if (!planning) return;
    let cancelled = false;
    const setState = (next: UploadPhase) => onState(batchId, () => next);
    filesUploadPlan(drive.domain, drive.drive, folder, sources).then(
      (plan) => {
        if (!cancelled) setState({ phase: "planned", plan });
      },
      (raw: unknown) => {
        if (cancelled) return;
        logFailure("files.uploadPlan")(raw);
        setState({ phase: "failed", message: syncErrorMessage(raw) });
      },
    );
    return () => {
      cancelled = true;
    };
  }, [drive.domain, drive.drive, folder, sources, planning, batchId, onState]);

  /** The upload `id`, for as long as it goes on. */
  function change(id: string, what: { progress: UploadProgressVm } | { stop: "asked" | "lost" }) {
    onState(batchId, (was) =>
      was.phase === "running" && was.id === id ? { ...was, ...what } : was,
    );
  }

  async function stop(id: string): Promise<void> {
    change(id, { stop: "asked" });
    try {
      await filesUploadCancel(id);
    } catch (raw: unknown) {
      logFailure("files.uploadCancel")(raw);
      change(id, { stop: "lost" });
    }
  }

  async function run(plan: UploadPlanVm, collide: Collide): Promise<void> {
    const setState = (next: UploadPhase) => onState(batchId, () => next);
    // `crypto.randomUUID` exists only in a secure context; `getRandomValues` exists in every one.
    const id = Array.from(crypto.getRandomValues(new Uint8Array(16)), (byte) =>
      byte.toString(16).padStart(2, "0"),
    ).join("");
    setState({ phase: "running", id, plan, progress: null, stop: null });
    try {
      const done = await filesUploadRun(
        drive.domain,
        drive.drive,
        folder,
        sources,
        collide,
        id,
        // A step that is told after the answer changes nothing: it runs no more.
        (progress) => change(id, { progress }),
      );
      setState({ phase: "done", run: done });
    } catch (raw: unknown) {
      logFailure("files.uploadRun")(raw);
      setState({ phase: "failed", message: syncErrorMessage(raw) });
    }
  }

  const close = (
    <Button
      type="button"
      variant="outline"
      size="sm"
      className="min-h-11"
      onClick={() => onClose(state.phase === "done" || state.phase === "failed")}
    >
      {state.phase === "planning" || state.phase === "planned" ? CANCEL_LABEL : CLOSE_LABEL}
    </Button>
  );

  return (
    <section
      aria-label={UPLOAD_PANEL_LABEL}
      className="mx-3 flex flex-col gap-2 rounded-md border p-3 text-sm"
    >
      {state.phase === "planning" && (
        <>
          <p role="status" className="text-muted-foreground">
            {UPLOAD_PLANNING_SENTENCE}
          </p>
          <div>{close}</div>
        </>
      )}
      {state.phase === "failed" && (
        <>
          <p role="alert" className="text-destructive">
            {state.message}
          </p>
          <div>{close}</div>
        </>
      )}
      {state.phase === "planned" && <PlannedUpload plan={state.plan} onRun={run} close={close} />}
      {state.phase === "running" && (
        <RunningUpload
          plan={state.plan}
          progress={state.progress}
          stop={state.stop}
          onStop={() => void stop(state.id)}
        />
      )}
      {state.phase === "done" && (
        <>
          <p role="status" className="font-medium">
            {state.run.summary}
          </p>
          <FoldedLines
            label="What did not go as sent"
            lines={state.run.outcomes
              .map((outcome, at) => ({ outcome, key: `${at}:${outcome.target}` }))
              .filter(({ outcome }) => outcome.kind !== "sent")
              .map(({ outcome, key }) => ({
                key,
                text: `${outcome.target}: ${outcome.sentence}`,
              }))}
          />
          <div>{close}</div>
        </>
      )}
    </section>
  );
}

function PlannedUpload({
  plan,
  onRun,
  close,
}: {
  plan: UploadPlanVm;
  onRun: (plan: UploadPlanVm, collide: Collide) => Promise<void>;
  close: ReactNode;
}) {
  const refused = plan.items
    .map((item, at) => ({ item, key: `${at}:${item.target}` }))
    .filter(({ item }) => item.refusal !== null)
    .map(({ item, key }) => ({ key, text: `${item.target}: ${item.refusal}` }));
  return (
    <>
      <p className="font-medium">{plan.summary}</p>
      {plan.refusal !== null && (
        <p role="alert" className="text-destructive">
          {plan.refusal}
        </p>
      )}
      <FoldedLines label="Not uploaded" lines={refused} />
      {plan.refusal === null && plan.files > 0 && plan.question !== null && (
        <fieldset className="flex flex-col gap-2">
          <legend className="mb-1">{plan.question}</legend>
          {plan.choices.map((choice) => (
            <div key={choice.choice} className="flex flex-wrap items-center gap-2">
              <Button
                type="button"
                variant={choice.choice === "keep_both" ? "default" : "outline"}
                size="sm"
                className="min-h-11"
                onClick={() => void onRun(plan, choice.choice)}
              >
                {choice.label}
              </Button>
              <span className="min-w-0 flex-1 text-muted-foreground">{choice.sentence}</span>
            </div>
          ))}
        </fieldset>
      )}
      <div className="flex flex-wrap gap-2">
        {plan.refusal === null && plan.files > 0 && plan.question === null && (
          <Button
            type="button"
            size="sm"
            className="min-h-11"
            onClick={() => void onRun(plan, "skip")}
          >
            <Upload className="size-4" aria-hidden="true" />
            {UPLOAD_LABEL}
          </Button>
        )}
        {close}
      </div>
    </>
  );
}

function RunningUpload({
  plan,
  progress,
  stop,
  onStop,
}: {
  plan: UploadPlanVm;
  progress: UploadProgressVm | null;
  stop: "asked" | "lost" | null;
  onStop: () => void;
}) {
  const percent =
    progress === null || progress.total === 0
      ? 0
      : Math.floor((progress.done * 100) / progress.total);
  return (
    <>
      <p className="font-medium">{plan.summary}</p>
      <Progress value={percent} aria-label={UPLOAD_PROGRESS_LABEL} />
      <p role="status" className="break-words text-muted-foreground">
        {progress === null ? UPLOAD_PLANNING_SENTENCE : `${progress.sentence} (${percent}%)`}
      </p>
      <div>
        <Button
          type="button"
          variant="outline"
          size="sm"
          className="min-h-11"
          disabled={stop === "asked"}
          onClick={onStop}
        >
          {UPLOAD_STOP_LABEL}
        </Button>
      </div>
      {stop === "lost" && (
        <p role="alert" className="text-destructive">
          The stop did not arrive, so it goes on. Press it again.
        </p>
      )}
    </>
  );
}

/** The paths a person picks with the system's chooser; `null` when they picked nothing. */
export async function pickUploadSources(folders: boolean): Promise<string[] | null> {
  return await pickedFiles(await openDialog({ multiple: true, directory: folders }));
}

/**
 * The folder's write controls: upload files (and, on a desktop, a folder) and a new folder.
 * `canPick` is Rust's word on whether the system's chooser can feed an upload here (it cannot on
 * Android); `onUpload` receives the picked paths; `onChanged` asks for the listing again.
 */
export function DriveWriteBar({
  drive,
  path,
  phone,
  canPick,
  busy,
  onUpload,
  onChanged,
  onNotice,
}: {
  drive: DriveRef;
  path: string;
  phone: boolean;
  canPick: boolean;
  busy: boolean;
  onUpload: (sources: string[]) => void;
  onChanged: () => void;
  onNotice: (message: string | null) => void;
}) {
  const [naming, setNaming] = useState(false);
  const [name, setName] = useState("");
  const [working, setWorking] = useState(false);

  async function pick(folders: boolean): Promise<void> {
    try {
      const sources = await pickUploadSources(folders);
      if (sources !== null) onUpload(sources);
    } catch (raw: unknown) {
      logFailure("files.uploadPick")(raw);
      onNotice(syncErrorMessage(raw));
    }
  }

  async function create(event: FormEvent): Promise<void> {
    event.preventDefault();
    setWorking(true);
    onNotice(null);
    try {
      await filesMakeFolder(drive.domain, drive.drive, path, name);
      setNaming(false);
      setName("");
      onChanged();
    } catch (raw: unknown) {
      logFailure("files.makeFolder")(raw);
      onNotice(syncErrorMessage(raw));
    } finally {
      setWorking(false);
    }
  }

  return (
    <div className="flex flex-col gap-2 px-3">
      <div className="flex flex-wrap gap-2">
        {canPick && (
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="min-h-11"
            disabled={busy}
            onClick={() => void pick(false)}
          >
            <Upload className="size-4" aria-hidden="true" />
            {UPLOAD_FILES_LABEL}
          </Button>
        )}
        {/* A phone's picker chooses files only (Tauri's dialog answers file URIs there). */}
        {canPick && !phone && (
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="min-h-11"
            disabled={busy}
            onClick={() => void pick(true)}
          >
            <Upload className="size-4" aria-hidden="true" />
            {UPLOAD_FOLDER_LABEL}
          </Button>
        )}
        <Button
          type="button"
          variant="outline"
          size="sm"
          className="min-h-11"
          disabled={busy || naming}
          onClick={() => setNaming(true)}
        >
          <FolderPlus className="size-4" aria-hidden="true" />
          {NEW_FOLDER_LABEL}
        </Button>
      </div>
      {naming && (
        <form className="flex flex-wrap items-center gap-2" onSubmit={(e) => void create(e)}>
          <Input
            aria-label={NEW_FOLDER_NAME_LABEL}
            className="min-h-11 w-auto min-w-0 flex-1"
            value={name}
            autoFocus
            onChange={(e) => setName(e.target.value)}
          />
          <Button
            type="submit"
            size="sm"
            className="min-h-11"
            disabled={working || name.length === 0}
          >
            {CREATE_LABEL}
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className="min-h-11"
            onClick={() => {
              setNaming(false);
              setName("");
            }}
          >
            {CANCEL_LABEL}
          </Button>
        </form>
      )}
    </div>
  );
}

type RowMode =
  | { mode: "closed" }
  | { mode: "menu" }
  | { mode: "rename" }
  | { mode: "newFolder" }
  | { mode: "delete"; plan: DeletePlanVm | null };

/** One thing a person may do to an entry: the same list feeds "More" and the context menu. */
export type EntryAction = {
  key: "open" | "reveal" | "newFolder" | "rename" | "delete";
  label: string;
  run: () => void;
};

/** An entry's writes as one row uses them (see {@link useEntryWrites}). */
export type EntryWrites = {
  /** Open and Reveal (a desktop's file), New folder inside (a folder), Rename, Delete. */
  actions: EntryAction[];
  /** True while a write is under way or the pane is busy: every action waits. */
  disabled: boolean;
  /** Ask Rust what deleting the entry would do and show its confirmation (never deletes). */
  askDelete: () => void;
  /** The "More" disclosure's button. */
  more: ReactNode;
  /** What opens below the row: the action list, a name form, or the delete confirmation. */
  panel: ReactNode;
  /** Focus the open name form's field, if one is open (a menu closing hands focus here). */
  focusPanel: () => void;
};

/**
 * Rust's delete confirmation: its question, what happens and what can be recovered, and its
 * refusal (then no confirming button). Cancel takes focus when it appears, so a key that asked
 * for the confirmation can never also confirm it.
 */
function DeleteConfirm({
  plan,
  label,
  disabled,
  className,
  onConfirm,
  onCancel,
}: {
  plan: DeletePlanVm | null;
  label: string;
  disabled: boolean;
  className: string;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  return (
    <fieldset aria-label={plan?.question ?? label} className={className}>
      {plan !== null && (
        <>
          <p className="font-medium">{plan.question}</p>
          <p className="text-muted-foreground">{plan.detail}</p>
          {plan.refusal !== null && (
            <p role="alert" className="text-destructive">
              {plan.refusal}
            </p>
          )}
          <div className="flex flex-wrap gap-2">
            {plan.refusal === null && (
              <Button
                type="button"
                variant="destructive"
                size="sm"
                className="min-h-11"
                disabled={disabled}
                onClick={onConfirm}
              >
                {plan.confirm}
              </Button>
            )}
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="min-h-11"
              autoFocus
              onClick={onCancel}
            >
              {CANCEL_LABEL}
            </Button>
          </div>
        </>
      )}
    </fieldset>
  );
}

/**
 * One entry's writes, worded and refused by Rust: a file's Open and Reveal (desktop), a folder's
 * New folder inside (made in that folder without opening it), Rename and Delete. The row shows
 * `more` (a "More" disclosure, so a narrow row keeps its name readable) and `panel`, and a
 * desktop row hands `actions` to {@link EntryContextMenu}; `askDelete` is what the row's
 * Delete/Backspace key asks for. `onDismiss` hands focus back to the row when a form closes.
 */
export function useEntryWrites({
  drive,
  entry,
  phone,
  busy,
  onChanged,
  onNotice,
  onDismiss,
}: {
  drive: DriveRef;
  entry: ReadOnlyEntryVm;
  phone: boolean;
  busy: boolean;
  onChanged: () => void;
  onNotice: (message: string | null) => void;
  onDismiss?: () => void;
}): EntryWrites {
  const [state, setState] = useState<RowMode>({ mode: "closed" });
  const [name, setName] = useState(entry.name);
  const [working, setWorking] = useState(false);
  const fieldRef = useRef<HTMLInputElement | null>(null);

  function dismiss(): void {
    setState({ mode: "closed" });
    onDismiss?.();
  }

  async function attempt(what: string, call: () => Promise<unknown>, changes: boolean) {
    setWorking(true);
    onNotice(null);
    try {
      await call();
      setState({ mode: "closed" });
      if (changes) onChanged();
    } catch (raw: unknown) {
      logFailure(what)(raw);
      onNotice(syncErrorMessage(raw));
    } finally {
      setWorking(false);
    }
  }

  async function askDelete(): Promise<void> {
    setState({ mode: "delete", plan: null });
    onNotice(null);
    try {
      const plan = await filesDeletePlan(drive.domain, drive.drive, entry.path);
      setState((was) => (was.mode === "delete" ? { mode: "delete", plan } : was));
    } catch (raw: unknown) {
      logFailure("files.deletePlan")(raw);
      setState({ mode: "closed" });
      onNotice(syncErrorMessage(raw));
    }
  }

  const disabled = busy || working;
  const file = entry.kind !== "folder";
  const actions: EntryAction[] = [];
  if (file && !phone) {
    actions.push(
      {
        key: "open",
        label: OPEN_LABEL,
        run: () =>
          void attempt(
            "files.openHere",
            () => filesOpenHere(drive.domain, drive.drive, entry.path),
            true,
          ),
      },
      {
        key: "reveal",
        label: REVEAL_LABEL,
        run: () =>
          void attempt(
            "files.revealHere",
            () => filesRevealHere(drive.domain, drive.drive, entry.path),
            true,
          ),
      },
    );
  }
  if (!file) {
    actions.push({
      key: "newFolder",
      label: NEW_FOLDER_INSIDE_LABEL,
      run: () => {
        setName("");
        setState({ mode: "newFolder" });
      },
    });
  }
  actions.push(
    {
      key: "rename",
      label: RENAME_LABEL,
      run: () => {
        setName(entry.name);
        setState({ mode: "rename" });
      },
    },
    { key: "delete", label: DELETE_LABEL, run: () => void askDelete() },
  );

  const more = (
    <Button
      type="button"
      variant="ghost"
      size="sm"
      className="min-h-11 min-w-11"
      aria-label={MORE_LABEL(entry.name)}
      aria-expanded={state.mode !== "closed"}
      onClick={() =>
        setState((was) => (was.mode === "closed" ? { mode: "menu" } : { mode: "closed" }))
      }
    >
      <MoreHorizontal className="size-4" aria-hidden="true" />
    </Button>
  );

  const nameForm = (
    label: string,
    submit: string,
    what: string,
    call: () => Promise<unknown>,
  ): ReactNode => (
    <form
      className="flex basis-full flex-wrap items-center gap-2 pb-2 pl-9"
      onSubmit={(event) => {
        event.preventDefault();
        void attempt(what, call, true);
      }}
    >
      <Input
        ref={fieldRef}
        aria-label={label}
        className="min-h-11 w-auto min-w-0 flex-1"
        value={name}
        autoFocus
        onChange={(event) => setName(event.target.value)}
      />
      <Button type="submit" size="sm" className="min-h-11" disabled={disabled || name.length === 0}>
        {submit}
      </Button>
      <Button type="button" variant="ghost" size="sm" className="min-h-11" onClick={dismiss}>
        {CANCEL_LABEL}
      </Button>
    </form>
  );

  const panel = (
    <>
      {state.mode === "menu" && (
        <div className="flex basis-full flex-wrap gap-2 pb-2 pl-9">
          {actions.map((action) => (
            <Button
              key={action.key}
              type="button"
              variant="outline"
              size="sm"
              className="min-h-11"
              disabled={disabled}
              onClick={action.run}
            >
              {action.label}
            </Button>
          ))}
        </div>
      )}
      {state.mode === "rename" &&
        nameForm(RENAME_NAME_LABEL, SAVE_LABEL, "files.rename", () =>
          filesRename(
            drive.domain,
            drive.drive,
            entry.path,
            // A page of Keeperbook stays one; any other file is called just what was typed.
            (file ? renamedPage(name, entry.name) : null) ?? name,
          ),
        )}
      {state.mode === "newFolder" &&
        nameForm(NEW_FOLDER_INSIDE_NAME_LABEL(entry.name), CREATE_LABEL, "files.makeFolder", () =>
          filesMakeFolder(drive.domain, drive.drive, entry.path, name),
        )}
      {state.mode === "delete" && (
        <DeleteConfirm
          plan={state.plan}
          label={DELETE_LABEL}
          disabled={disabled}
          className="flex basis-full flex-col gap-2 pb-2 pl-9 text-sm"
          onConfirm={() =>
            void attempt(
              "files.delete",
              () => filesDelete(drive.domain, drive.drive, entry.path),
              true,
            )
          }
          onCancel={dismiss}
        />
      )}
    </>
  );

  return {
    actions,
    disabled,
    askDelete: () => void askDelete(),
    more,
    panel,
    focusPanel: () => fieldRef.current?.focus(),
  };
}

/**
 * A desktop row's right-click menu: the entry's actions, item for item the "More" list, with
 * Delete last behind a rule so the item under the pointer when it opens never removes anything.
 */
export function EntryContextMenu({
  writes,
  children,
}: {
  writes: EntryWrites;
  children: ReactNode;
}) {
  return (
    <ContextMenu>
      <ContextMenuTrigger asChild>{children}</ContextMenuTrigger>
      {/* The chosen action's form takes focus; the menu must not hand it back to the row. */}
      <ContextMenuContent
        onCloseAutoFocus={(event) => {
          event.preventDefault();
          writes.focusPanel();
        }}
      >
        {writes.actions.map((action) => (
          <Fragment key={action.key}>
            {action.key === "delete" && <ContextMenuSeparator />}
            <ContextMenuItem
              disabled={writes.disabled}
              variant={action.key === "delete" ? "destructive" : "default"}
              onSelect={action.run}
            >
              {action.label}
            </ContextMenuItem>
          </Fragment>
        ))}
      </ContextMenuContent>
    </ContextMenu>
  );
}

/**
 * "Delete this drive", offered only where Rust's listing says the drive is writable and empty
 * (`deleteDrive`). Its confirmation is Rust's plan for the drive's top folder (`""`); the
 * server decides whether this person may, and its refusal is shown as it is said.
 */
export function DriveDelete({
  drive,
  busy,
  onDeleted,
  onNotice,
}: {
  drive: DriveRef;
  busy: boolean;
  onDeleted: () => void;
  onNotice: (message: string | null) => void;
}) {
  const [asked, setAsked] = useState<{ plan: DeletePlanVm | null } | null>(null);
  const [working, setWorking] = useState(false);

  async function ask(): Promise<void> {
    setAsked({ plan: null });
    onNotice(null);
    try {
      const plan = await filesDeletePlan(drive.domain, drive.drive, "");
      setAsked((was) => (was === null ? was : { plan }));
    } catch (raw: unknown) {
      logFailure("files.deleteDrivePlan")(raw);
      setAsked(null);
      onNotice(syncErrorMessage(raw));
    }
  }

  async function confirm(): Promise<void> {
    setWorking(true);
    onNotice(null);
    try {
      await filesDelete(drive.domain, drive.drive, "");
      setAsked(null);
      onDeleted();
    } catch (raw: unknown) {
      logFailure("files.deleteDrive")(raw);
      onNotice(syncErrorMessage(raw));
    } finally {
      setWorking(false);
    }
  }

  return (
    <div className="flex flex-col gap-2 px-3">
      {asked === null ? (
        <div>
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="min-h-11"
            disabled={busy}
            onClick={() => void ask()}
          >
            <Trash2 className="size-4" aria-hidden="true" />
            {DELETE_DRIVE_LABEL}
          </Button>
        </div>
      ) : (
        <DeleteConfirm
          plan={asked.plan}
          label={DELETE_DRIVE_LABEL}
          disabled={busy || working}
          className="flex flex-col gap-2 rounded-md border p-3 text-sm"
          onConfirm={() => void confirm()}
          onCancel={() => setAsked(null)}
        />
      )}
    </div>
  );
}
