/**
 * The Files pane's writes on a drive whose domain is open (`files_writes: open`): upload (picked
 * or dropped files and folders), a new folder, and per entry Open, Reveal (in Finder or the file
 * manager), Rename and Delete.
 *
 * Rust (`keeper_files::organise`) plans and words everything: the upload's summary, the one
 * collision question and its answers, every refusal and outcome, the delete confirmation and
 * what can be recovered. This module renders those view models and sends back only what the
 * person chose — a drive, a drive-relative path, a name, a collision answer, and the absolute
 * paths the person picked or dropped (AD-65). Nothing here composes a path.
 */

import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { FolderPlus, MoreHorizontal, Upload } from "lucide-react";
import { type FormEvent, type ReactNode, useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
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
  | { phase: "running"; plan: UploadPlanVm; progress: UploadProgressVm | null }
  | { phase: "done"; run: UploadRunVm }
  | { phase: "failed"; message: string };

/**
 * One upload, from the plan Rust makes of `sources` to what became of each file. Asks the
 * collision question once for the whole batch; `onClose(changed)` says whether anything may
 * have reached the drive, so the listing is read again.
 */
export function UploadPanel({
  drive,
  folder,
  sources,
  onClose,
}: {
  drive: DriveRef;
  folder: string;
  sources: string[];
  onClose: (changed: boolean) => void;
}) {
  const [state, setState] = useState<UploadPhase>({ phase: "planning" });
  const runId = useRef<string | null>(null);

  useEffect(() => {
    let cancelled = false;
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
  }, [drive.domain, drive.drive, folder, sources]);

  async function run(plan: UploadPlanVm, collide: Collide): Promise<void> {
    // `crypto.randomUUID` exists only in a secure context; `getRandomValues` exists in every one.
    const id = Array.from(crypto.getRandomValues(new Uint8Array(16)), (byte) =>
      byte.toString(16).padStart(2, "0"),
    ).join("");
    runId.current = id;
    setState({ phase: "running", plan, progress: null });
    try {
      const done = await filesUploadRun(
        drive.domain,
        drive.drive,
        folder,
        sources,
        collide,
        id,
        (progress) => {
          if (runId.current === id) setState({ phase: "running", plan, progress });
        },
      );
      if (runId.current === id) setState({ phase: "done", run: done });
    } catch (raw: unknown) {
      logFailure("files.uploadRun")(raw);
      if (runId.current === id) setState({ phase: "failed", message: syncErrorMessage(raw) });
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
      {state.phase === "planned" ? CANCEL_LABEL : CLOSE_LABEL}
    </Button>
  );

  return (
    <section
      aria-label={UPLOAD_PANEL_LABEL}
      className="mx-3 flex flex-col gap-2 rounded-md border p-3 text-sm"
    >
      {state.phase === "planning" && (
        <p role="status" className="text-muted-foreground">
          {UPLOAD_PLANNING_SENTENCE}
        </p>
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
          onStop={() => {
            if (runId.current !== null) {
              void filesUploadCancel(runId.current).catch(logFailure("files.uploadCancel"));
            }
          }}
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
  onStop,
}: {
  plan: UploadPlanVm;
  progress: UploadProgressVm | null;
  onStop: () => void;
}) {
  const [stopping, setStopping] = useState(false);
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
          disabled={stopping}
          onClick={() => {
            setStopping(true);
            onStop();
          }}
        >
          {UPLOAD_STOP_LABEL}
        </Button>
      </div>
    </>
  );
}

/** The paths a person picks with the system's chooser; `null` when they picked nothing. */
export async function pickUploadSources(folders: boolean): Promise<string[] | null> {
  const picked = await openDialog({ multiple: true, directory: folders });
  if (picked === null) return null;
  const list = Array.isArray(picked) ? picked : [picked];
  return list.length === 0 ? null : list;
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
  | { mode: "delete"; plan: DeletePlanVm | null };

/**
 * One entry's writes, behind a "More" disclosure so a narrow row keeps its name readable:
 * Open and Reveal (a desktop's file), Rename, Delete. Each refusal is Rust's sentence,
 * handed to `onNotice`.
 */
export function EntryWriteActions({
  drive,
  entry,
  phone,
  busy,
  onChanged,
  onNotice,
}: {
  drive: DriveRef;
  entry: ReadOnlyEntryVm;
  phone: boolean;
  busy: boolean;
  onChanged: () => void;
  onNotice: (message: string | null) => void;
}) {
  const [state, setState] = useState<RowMode>({ mode: "closed" });
  const [name, setName] = useState(entry.name);
  const [working, setWorking] = useState(false);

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
      setState({ mode: "delete", plan });
    } catch (raw: unknown) {
      logFailure("files.deletePlan")(raw);
      setState({ mode: "closed" });
      onNotice(syncErrorMessage(raw));
    }
  }

  const disabled = busy || working;
  const file = entry.kind !== "folder";
  return (
    <>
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
      {state.mode === "menu" && (
        <div className="flex basis-full flex-wrap gap-2 pb-2 pl-9">
          {file && !phone && (
            <>
              <Button
                type="button"
                variant="outline"
                size="sm"
                className="min-h-11"
                disabled={disabled}
                onClick={() =>
                  void attempt(
                    "files.openHere",
                    () => filesOpenHere(drive.domain, drive.drive, entry.path),
                    true,
                  )
                }
              >
                {OPEN_LABEL}
              </Button>
              <Button
                type="button"
                variant="outline"
                size="sm"
                className="min-h-11"
                disabled={disabled}
                onClick={() =>
                  void attempt(
                    "files.revealHere",
                    () => filesRevealHere(drive.domain, drive.drive, entry.path),
                    true,
                  )
                }
              >
                {REVEAL_LABEL}
              </Button>
            </>
          )}
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="min-h-11"
            disabled={disabled}
            onClick={() => {
              setName(entry.name);
              setState({ mode: "rename" });
            }}
          >
            {RENAME_LABEL}
          </Button>
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="min-h-11"
            disabled={disabled}
            onClick={() => void askDelete()}
          >
            {DELETE_LABEL}
          </Button>
        </div>
      )}
      {state.mode === "rename" && (
        <form
          className="flex basis-full flex-wrap items-center gap-2 pb-2 pl-9"
          onSubmit={(event) => {
            event.preventDefault();
            void attempt(
              "files.rename",
              () => filesRename(drive.domain, drive.drive, entry.path, name),
              true,
            );
          }}
        >
          <Input
            aria-label={RENAME_NAME_LABEL}
            className="min-h-11 w-auto min-w-0 flex-1"
            value={name}
            autoFocus
            onChange={(event) => setName(event.target.value)}
          />
          <Button
            type="submit"
            size="sm"
            className="min-h-11"
            disabled={disabled || name.length === 0}
          >
            {SAVE_LABEL}
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className="min-h-11"
            onClick={() => setState({ mode: "closed" })}
          >
            {CANCEL_LABEL}
          </Button>
        </form>
      )}
      {state.mode === "delete" && (
        <fieldset
          aria-label={state.plan?.question ?? DELETE_LABEL}
          className="flex basis-full flex-col gap-2 pb-2 pl-9 text-sm"
        >
          {state.plan !== null && (
            <>
              <p className="font-medium">{state.plan.question}</p>
              <p className="text-muted-foreground">{state.plan.detail}</p>
              {state.plan.refusal !== null && (
                <p role="alert" className="text-destructive">
                  {state.plan.refusal}
                </p>
              )}
              <div className="flex flex-wrap gap-2">
                {state.plan.refusal === null && (
                  <Button
                    type="button"
                    variant="destructive"
                    size="sm"
                    className="min-h-11"
                    disabled={disabled}
                    onClick={() =>
                      void attempt(
                        "files.delete",
                        () => filesDelete(drive.domain, drive.drive, entry.path),
                        true,
                      )
                    }
                  >
                    {state.plan.confirm}
                  </Button>
                )}
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  className="min-h-11"
                  onClick={() => setState({ mode: "closed" })}
                >
                  {CANCEL_LABEL}
                </Button>
              </div>
            </>
          )}
        </fieldset>
      )}
    </>
  );
}
