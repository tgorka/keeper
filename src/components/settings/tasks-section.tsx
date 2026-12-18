import { useCallback, useEffect, useId, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { logFailure } from "@/lib/failure";
import {
  filesReadonlyRoots,
  notesVaults,
  type ReadOnlyRootVm,
  recordingDestinationProfiles,
  type SyncProfileVm,
  syncProfiles,
  syncTasks,
  syncTasksLedger,
  syncTasksLedgerSet,
  type TasksLedgerVm,
  type TaskVm,
} from "@/lib/ipc/client";
import { syncErrorMessage } from "@/lib/stores/sync";

/**
 * The prefix of a held `keeper-files` drive's id where keeper carries a profile id
 * (`keeper_files_api::roles::DRIVE_ID_PREFIX`): `sync_tasks_ledger_set` stores such an id as
 * the drive's `files:` reference (119.4-AC12).
 */
const FILES_DRIVE_ID_PREFIX = "files-";

type LedgerDrive = { id: string; name: string };

/**
 * The held Files drives, as the surfaces that already list them by id answer: the recording
 * destinations (a drive with a `recordings` role) and the notes vaults (a drive with a `notes`
 * role). Those name a drive by its bare name (`main`); the Files pane's root label
 * (`tgdrive · main`) names its domain too, and is taken where exactly one root has that drive
 * name — two domains' `main` cannot be told apart by name, so they keep the bare one.
 */
function heldDrives(
  lists: ReadonlyArray<ReadonlyArray<LedgerDrive>>,
  roots: ReadonlyArray<ReadOnlyRootVm>,
): LedgerDrive[] {
  const drives = new Map<string, LedgerDrive>();
  for (const row of lists.flat()) {
    if (!row.id.startsWith(FILES_DRIVE_ID_PREFIX) || drives.has(row.id)) continue;
    const named = roots.filter((root) => root.drive === row.name);
    drives.set(row.id, { id: row.id, name: named.length === 1 ? named[0].label : row.name });
  }
  return [...drives.values()];
}

export function TasksSection({ open }: { open: boolean }) {
  const id = useId();
  const [ledger, setLedger] = useState<TasksLedgerVm | null>(null);
  const [profiles, setProfiles] = useState<SyncProfileVm[]>([]);
  const [drives, setDrives] = useState<LedgerDrive[]>([]);
  const [tasks, setTasks] = useState<TaskVm[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [subfolder, setSubfolder] = useState("tasks");
  const generation = useRef(0);
  const reload = useCallback(() => {
    const mine = ++generation.current;
    if (!open) return;
    setBusy(true);
    setError(null);
    void Promise.all([
      syncTasksLedger(),
      syncProfiles(),
      syncTasks(),
      recordingDestinationProfiles(),
      notesVaults(),
      // Labels only: a drive whose roots cannot be read is still offered, by its bare name.
      filesReadonlyRoots().catch((cause: unknown) => {
        logFailure("tasks.ledgerDriveLabels")(cause);
        return [];
      }),
    ])
      .then(([next, folders, listing, destinations, vaults, roots]) => {
        if (mine !== generation.current) return;
        setLedger(next);
        setSubfolder(next.subfolder);
        setProfiles(folders);
        setDrives(heldDrives([destinations, vaults], roots));
        setTasks(listing.tasks.filter((task) => task.kind === "copy"));
      })
      .catch((cause: unknown) => {
        logFailure("tasks.ledgerRead")(cause);
        if (mine === generation.current) setError(syncErrorMessage(cause));
      })
      .finally(() => {
        if (mine === generation.current) setBusy(false);
      });
  }, [open]);
  useEffect(() => {
    reload();
    return () => {
      generation.current += 1;
    };
  }, [reload]);

  const choose = async (profileId: string, folder = subfolder) => {
    if (busy) return;
    const mine = ++generation.current;
    setBusy(true);
    setError(null);
    try {
      // A Files drive has no task subfolder: the command stores the drive's reference and
      // writes no folder file, so no subfolder is sent for it.
      const takesSubfolder = profileId !== "" && !profileId.startsWith(FILES_DRIVE_ID_PREFIX);
      const next = await syncTasksLedgerSet(profileId || null, takesSubfolder ? folder : null);
      const listing = await syncTasks();
      if (mine !== generation.current) return;
      setLedger(next);
      setSubfolder(next.subfolder);
      setTasks(listing.tasks.filter((task) => task.kind === "copy"));
    } catch (cause) {
      logFailure("tasks.ledgerSet")(cause);
      if (mine === generation.current) setError(syncErrorMessage(cause));
    } finally {
      if (mine === generation.current) setBusy(false);
    }
  };

  const chosenDrive = ledger?.chosenProfileId?.startsWith(FILES_DRIVE_ID_PREFIX)
    ? (drives.find((drive) => drive.id === ledger.chosenProfileId) ?? {
        id: ledger.chosenProfileId,
        name: ledger.chosenProfileId,
      })
    : null;

  return (
    <section
      id="settings-tasks"
      aria-labelledby={`${id}-title`}
      className="flex min-w-0 flex-col gap-3 border-t pt-4 text-sm"
    >
      <h3 id={`${id}-title`} className="font-medium">
        Tasks
      </h3>
      <p className="text-muted-foreground text-xs">
        Task configuration and run ledgers live in the folder resolved by the engine. This choice
        applies on this machine; it does not move older logs.
      </p>
      <Label htmlFor={`${id}-folder`}>Ledger folder</Label>
      <select
        id={`${id}-folder`}
        disabled={busy || ledger === null}
        className="h-9 w-full min-w-0 rounded-md border border-input bg-background px-2 text-sm outline-none focus-visible:ring-2 focus-visible:ring-ring"
        value={ledger?.chosenProfileId ?? ""}
        onChange={(event) => void choose(event.target.value)}
      >
        <option value="">Keeper decides</option>
        {ledger?.chosenProfileId &&
          !profiles.some((profile) => profile.id === ledger.chosenProfileId) &&
          !drives.some((drive) => drive.id === ledger.chosenProfileId) && (
            <option value={ledger.chosenProfileId}>{ledger.chosenProfileId} — unavailable</option>
          )}
        {profiles.map((profile) => (
          <option key={profile.id} value={profile.id}>
            {profile.name}
          </option>
        ))}
        {drives.length > 0 && (
          <optgroup label="Files drives">
            {drives.map((drive) => (
              <option key={drive.id} value={drive.id}>
                {drive.name}
              </option>
            ))}
          </optgroup>
        )}
      </select>
      {chosenDrive ? (
        <p className="text-muted-foreground text-xs">
          A Files drive has no task subfolder. Copy tasks write their ledgers in a git sync folder
          only, so runs keep using the engine's folder shown below.
        </p>
      ) : (
        <>
          <Label htmlFor={`${id}-subfolder`}>Task subfolder</Label>
          <div className="flex min-w-0 gap-2">
            <Input
              id={`${id}-subfolder`}
              value={subfolder}
              disabled={busy || ledger === null}
              onChange={(event) => setSubfolder(event.target.value)}
            />
            <Button
              variant="outline"
              disabled={busy || !ledger?.chosenProfileId}
              onClick={() => void choose(ledger?.chosenProfileId ?? "")}
            >
              Save subfolder
            </Button>
          </div>
        </>
      )}
      {busy && (
        <p role="status" className="text-xs">
          Reading task ledger settings…
        </p>
      )}
      {error && (
        <div role="alert">
          <p>{error}</p>
          <Button size="sm" variant="ghost" disabled={busy} onClick={reload}>
            Retry
          </Button>
        </div>
      )}
      {ledger && (
        <>
          <div className="flex min-w-0 flex-col gap-1">
            <p className="font-medium">Engine's resolved ledger folder</p>
            <p>{ledger.resolvedProfileName ?? "No ledger folder configured"}</p>
            {ledger.root && (
              <p className="font-mono text-xs leading-5 [overflow-wrap:anywhere]">{ledger.root}</p>
            )}
            <p className="text-muted-foreground text-xs">Task subfolder: {ledger.subfolder}</p>
            <p className="text-muted-foreground text-xs">
              Subfolder source: {ledger.subfolderSource}. Folder file writable:{" "}
              {ledger.writable ? "yes" : "no"}.
            </p>
            {ledger.root && (
              <p className="text-muted-foreground text-xs">
                {ledger.exists
                  ? "The ledger folder exists."
                  : "The ledger folder will be created by the first run."}
              </p>
            )}
            {ledger.notice && (
              <p role="status" className="text-xs">
                {ledger.notice}
              </p>
            )}
            {!ledger.writable && ledger.subfolderSource === "default" && (
              <p role="status" className="text-xs">
                The folder file could not be written. The engine default keeps task logs on this
                machine.
              </p>
            )}
            {chosenDrive ? (
              <p role="status" className="text-xs">
                {chosenDrive.name} is this machine's ledger choice. Copy tasks write their ledgers
                in a git sync folder only, so the engine keeps the folder shown above
                {ledger.resolvedProfileName === null
                  ? ", and with none, runs record no ledger"
                  : ""}
                .
              </p>
            ) : (
              ledger.chosenProfileId !== null &&
              ledger.chosenProfileId !== ledger.resolvedProfileId && (
                <p role="status" className="text-xs">
                  The chosen folder could not be honoured. The engine is using the resolved folder
                  shown above.
                </p>
              )
            )}
          </div>
          {tasks.length === 0 && (
            <p className="text-muted-foreground text-xs">No copy tasks configured.</p>
          )}
          {tasks.map((task) => (
            <div key={task.id} className="flex min-w-0 flex-col gap-1 border-t pt-2">
              <h4 className="font-medium [overflow-wrap:anywhere]">
                {task.description?.trim() || task.id}
              </h4>
              <p className="text-xs">Task configuration (task.toml) and run ledgers:</p>
              <p className="font-mono text-xs leading-5 [overflow-wrap:anywhere]">
                {task.ledgerPath ?? "No ledger folder configured"}
              </p>
              <p className="text-xs">Destination copy logs (keeper-copy-*.log):</p>
              <p className="font-mono text-xs leading-5 [overflow-wrap:anywhere]">
                {task.copyDestination ?? "No destination configured"}
              </p>
            </div>
          ))}
        </>
      )}
    </section>
  );
}
