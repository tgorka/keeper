/**
 * Settings › Companion › Saved conversations (E01-REQ-16, CO/AD-13): which projects' conversations
 * are saved in which drive, and why nothing is saved where that stopped.
 *
 * Nothing is chosen for the person, and before the yes the drive's readers are named. The yes sends
 * back exactly the readers that were on screen, so keeper can tell when they changed.
 */
import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { Lamp } from "@/components/ui/lamp";
import { coreClient } from "@/lib/core";
import { goToView } from "@/lib/go-to-view";
import type { CompanionChoiceVm } from "@/lib/ipc/gen/CompanionChoiceVm";
import type { CompanionDriveVm } from "@/lib/ipc/gen/CompanionDriveVm";
import type { CompanionSettingsVm } from "@/lib/ipc/gen/CompanionSettingsVm";
import { notifyCompanionKeepingChanged } from "@/lib/stores/companion";
import {
  DRIVE_GONE,
  DRIVE_OPENING,
  driveName,
  KEEP_ADD,
  KEEP_ALL,
  KEEP_CANCEL,
  KEEP_CHOOSE,
  KEEP_DRIVE,
  KEEP_ELSEWHERE,
  KEEP_IS_A_FILE,
  KEEP_NO_DRIVE,
  KEEP_NONE,
  KEEP_NOT_CONNECTED,
  KEEP_NOTE,
  KEEP_OF,
  KEEP_PROJECT_GONE,
  KEEP_READERS_MOVED,
  KEEP_READERS_UNKNOWN,
  KEEP_STOPPED_STEP,
  KEEP_TITLE,
  KEEP_ZONE_LATER,
  projectName,
  readerNames,
  stoppedWords,
} from "./companion-words";
import { useHeldFocus } from "./use-held-focus";

/** Whose conversations: a project's id, or every project's. */
type Scope = { projectId: string } | "all";

const scopeOf = ({ projectId }: CompanionChoiceVm): Scope =>
  projectId === null ? "all" : { projectId };
const scopeKey = (scope: Scope): string => (scope === "all" ? "" : scope.projectId);

interface KeepProps {
  settings: CompanionSettingsVm;
  /** Else what was chosen is told, and can only be taken back. */
  connected: boolean;
  busy: boolean;
  /** Do it, say what refused it, and read the settings again; whether it was done. */
  act(call: () => Promise<unknown>): Promise<boolean>;
}

const keep = async (scope: Scope, drive: CompanionDriveVm | null) => {
  const result = await coreClient().call("companion.keep", {
    ...(scope === "all" ? { scope: "all" } : { scope: "project", projectId: scope.projectId }),
    drive: drive?.id ?? null,
    readersSeen: (drive?.readers ?? []).map(({ id }) => id),
  });
  notifyCompanionKeepingChanged();
  return result;
};

export function CompanionKeep({ settings, connected, busy, act }: KeepProps) {
  const id = useId();
  const { choices, projects, drives, status } = settings;
  /** What is being chosen: the scope it starts at, and whether that is an earlier choice. */
  const [asking, setAsking] = useState<{ scope: Scope; again: boolean } | null>(null);
  // A question goes with the connection, and does not come back with it.
  useEffect(() => {
    if (!connected) setAsking(null);
  }, [connected]);
  const opener = useRef<HTMLElement | null>(null);
  const start = useRef<HTMLButtonElement>(null);
  const title = useRef<HTMLHeadingElement>(null);
  // A question or a choice that goes had the focus: back to what asked, or what stands in its place.
  const focus = useHeldFocus(busy, () =>
    opener.current?.isConnected ? opener.current : (start.current ?? title.current),
  );

  // The button itself: a press does not give it the focus in every webview.
  const ask = (scope: Scope, again: boolean, by: HTMLElement) => {
    opener.current = by;
    setAsking({ scope, again });
  };
  const close = () => setAsking(null);

  const nameOf = (scope: Scope): string => {
    if (scope === "all") return KEEP_ALL;
    const project = projects.find((one) => one.id === scope.projectId);
    if (project !== undefined) return projectName(project);
    const { projectTitle = null } = choices.find((one) => one.projectId === scope.projectId) ?? {};
    // Before the list was read nobody knows whether it is still there.
    if (projects.length === 0) return projectTitle ?? "One project";
    return projectTitle === null
      ? "A project that is gone"
      : `${projectTitle}, a project that is gone`;
  };
  const free = projects.filter(({ id }) => !choices.some(({ projectId }) => projectId === id));
  const first: Scope | null = !choices.some(({ scope }) => scope === "all")
    ? "all"
    : free.length > 0
      ? { projectId: free[0].id }
      : null;

  return (
    <div className="flex min-w-0 flex-col gap-2" {...focus}>
      <h4 ref={title} tabIndex={-1} className="font-medium">
        {KEEP_TITLE}
      </h4>
      <p className="text-muted-foreground">{connected ? KEEP_NOTE : KEEP_NOT_CONNECTED}</p>
      {choices.length === 0 ? (
        <p>
          {connected && status.history === "stopped"
            ? `${status.sentence} ${KEEP_STOPPED_STEP}`
            : KEEP_NONE}
        </p>
      ) : (
        <ul aria-label={KEEP_TITLE} className="flex min-w-0 flex-col gap-2">
          {choices.map((choice) => {
            const scope = scopeOf(choice);
            return (
              <Choice
                key={scopeKey(scope)}
                choice={choice}
                name={nameOf(scope)}
                drive={drives.find((one) => one.id === choice.drive)}
                starting={status.history === "starting"}
                connected={connected}
                busy={busy}
                onChange={(by) => ask(scope, true, by)}
                onStop={() => void act(() => keep(scope, null))}
              />
            );
          })}
        </ul>
      )}
      {!connected ? null : asking !== null ? (
        <Ask
          key={`${id}-${scopeKey(asking.scope)}`}
          scope={asking.scope}
          scopes={
            asking.again
              ? [asking.scope]
              : [
                  ...(first === "all" ? (["all"] as const) : []),
                  ...free.map((project) => ({ projectId: project.id })),
                ]
          }
          nameOf={nameOf}
          drives={drives}
          chosen={
            asking.again
              ? (choices.find((one) => scopeKey(scopeOf(one)) === scopeKey(asking.scope))?.drive ??
                null)
              : null
          }
          busy={busy}
          onYes={async (scope, drive) => {
            if (await act(() => keep(scope, drive))) close();
          }}
          onCancel={close}
        />
      ) : (
        first !== null && (
          <Button
            ref={start}
            type="button"
            variant="outline"
            size="sm"
            className="self-start"
            disabled={busy}
            onClick={(event) => ask(first, false, event.currentTarget)}
          >
            {choices.length === 0 ? KEEP_CHOOSE : first === "all" ? KEEP_ADD : KEEP_ELSEWHERE}
          </Button>
        )
      )}
    </div>
  );
}

function Choice({
  choice,
  name,
  drive,
  starting,
  connected,
  busy,
  onChange,
  onStop,
}: {
  choice: CompanionChoiceVm;
  name: string;
  /** The drive it names; none when it is not on this device any more. */
  drive: CompanionDriveVm | undefined;
  /** keeper has not opened every drive yet: one that is not among them may only be on its way. */
  starting: boolean;
  connected: boolean;
  busy: boolean;
  onChange(by: HTMLElement): void;
  onStop(): void;
}) {
  const where = drive === undefined ? "" : driveName(drive);
  // Nothing new is saved in a drive whose sessions folder is not kept, before keeper tried too.
  const reason = choice.stopped ?? (drive?.sessionsKept === false ? "zone_not_kept" : null);
  const opening = drive === undefined && starting;
  const stopped = opening
    ? null
    : drive === undefined
      ? DRIVE_GONE
      : reason === null
        ? null
        : stoppedWords(reason, where);
  const seen = new Set(choice.readersSeen);
  const added = (drive?.readers ?? []).filter(({ id }) => !seen.has(id));
  const stop = (
    <Button
      type="button"
      size="sm"
      variant="outline"
      disabled={busy}
      aria-label={`Stop saving ${name}`}
      onClick={onStop}
    >
      Stop saving
    </Button>
  );
  if (!connected) {
    return (
      <li className="flex min-w-0 flex-col items-start gap-1 rounded-md border p-2 [overflow-wrap:anywhere]">
        <p>
          <span className="font-medium">{name}</span>
          {drive === undefined
            ? ": chosen for a drive that is not on this device."
            : `: chosen for ${where}.`}
        </p>
        {stop}
      </li>
    );
  }
  return (
    <li className="flex min-w-0 flex-col gap-1 rounded-md border p-2 [overflow-wrap:anywhere]">
      <p className="flex min-w-0 items-baseline gap-2">
        <Lamp state={opening ? "idle" : stopped === null ? "live" : "fault"} label={null} />
        <span>
          <span className="font-medium">{name}</span>
          {opening
            ? `: waiting. ${DRIVE_OPENING}`
            : stopped === null
              ? `: saved in ${where} since ${new Date(choice.sinceMs).toLocaleDateString()}.`
              : `: not saved. ${stopped.why}`}
        </span>
      </p>
      {stopped !== null && (
        <p>
          {reason === "readers_changed" && added.length > 0
            ? `New since then: ${readerNames(added)}. `
            : null}
          {stopped.step}
        </p>
      )}
      <div className="flex flex-wrap gap-2">
        {drive !== undefined && reason === "zone_not_kept" && (
          <Button type="button" size="sm" onClick={() => goToView("files")}>
            Open Files
          </Button>
        )}
        <Button
          type="button"
          size="sm"
          variant={reason === "readers_changed" ? "default" : "outline"}
          disabled={busy}
          aria-label={
            reason === "readers_changed"
              ? `Choose again where ${name} is saved`
              : `Change where ${name} is saved`
          }
          onClick={(event) => onChange(event.currentTarget)}
        >
          {reason === "readers_changed" ? "Choose again" : "Change"}
        </Button>
        {stop}
      </div>
    </li>
  );
}

/** What a chosen drive was on screen: its id, and who read it. */
const pickOf = (drive: CompanionDriveVm | undefined) =>
  drive === undefined
    ? null
    : { id: drive.id, readers: JSON.stringify(drive.readers?.map(({ id }) => id) ?? null) };

/** The select's value while what it was at is gone; no project has it. */
const GONE = " ";

/** Whose conversations, in which drive; the drive's readers by name; then the yes. */
function Ask({
  scope: start,
  scopes,
  nameOf,
  drives,
  chosen,
  busy,
  onYes,
  onCancel,
}: {
  scope: Scope;
  scopes: readonly Scope[];
  nameOf(scope: Scope): string;
  drives: readonly CompanionDriveVm[];
  /** The drive it is saved in already. */
  chosen: string | null;
  busy: boolean;
  onYes(scope: Scope, drive: CompanionDriveVm): void;
  onCancel(): void;
}) {
  const id = useId();
  const [scope, setScope] = useState(start);
  // A drive is chosen with the readers it had on screen: with others it is not chosen any more.
  const [picked, setPicked] = useState(() =>
    pickOf(drives.find((one) => one.id === chosen && one.readers !== null)),
  );
  const now = drives.find((one) => one.id === picked?.id);
  const drive = now !== undefined && pickOf(now)?.readers === picked?.readers ? now : undefined;
  const readers = drive?.readers ?? null;
  const gone = !scopes.some((one) => scopeKey(one) === scopeKey(scope));
  const form = useRef<HTMLFormElement>(null);
  const choosable = drives.some((one) => one.readers !== null);
  // Asked for by a press: the first thing to choose has the focus, else the way out.
  useLayoutEffect(() => {
    const at = (selector: string) => form.current?.querySelector<HTMLElement>(selector);
    const to =
      at("select:not(:disabled)") ??
      at("input:checked:not(:disabled)") ??
      at("input:not(:disabled)") ??
      at("[data-cancel]");
    to?.focus();
  }, []);
  return (
    <form
      ref={form}
      aria-label={KEEP_CHOOSE}
      className="flex min-w-0 flex-col gap-3 rounded-md border p-3"
      onSubmit={(event) => {
        event.preventDefault();
        if (!gone && drive !== undefined && readers !== null) onYes(scope, drive);
      }}
      onKeyDown={(event) => {
        if (event.key !== "Escape") return;
        event.stopPropagation();
        if (!busy) onCancel();
      }}
    >
      {scopes.length === 1 && !gone ? (
        <p>
          {KEEP_OF}: <span className="font-medium">{nameOf(scope)}</span>
        </p>
      ) : (
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <label htmlFor={`${id}-of`}>{KEEP_OF}</label>
          <select
            id={`${id}-of`}
            className="min-h-8 min-w-0 max-w-full rounded-md border border-input bg-transparent px-2"
            value={gone ? GONE : scopeKey(scope)}
            disabled={busy}
            aria-describedby={gone ? `${id}-gone` : undefined}
            onChange={(event) =>
              setScope(event.target.value === "" ? "all" : { projectId: event.target.value })
            }
          >
            {gone && (
              <option value={GONE} disabled>
                Choose
              </option>
            )}
            {scopes.map((one) => (
              <option key={scopeKey(one)} value={scopeKey(one)}>
                {nameOf(one)}
              </option>
            ))}
          </select>
          {gone && (
            <p id={`${id}-gone`} role="alert">
              {KEEP_PROJECT_GONE}
            </p>
          )}
        </div>
      )}
      <fieldset disabled={busy}>
        <legend className="mb-1">{KEEP_DRIVE}</legend>
        <div id={`${id}-drives`} className="flex min-w-0 flex-col gap-1">
          {drives.length === 0 && <p>{KEEP_NO_DRIVE}</p>}
          {drives.map((one) => {
            const says =
              one.readers === null
                ? KEEP_READERS_UNKNOWN
                : one.sessionsKept
                  ? null
                  : KEEP_ZONE_LATER;
            return (
              <div key={one.id} className="flex min-w-0 flex-col">
                <label className="flex items-center gap-2">
                  <input
                    type="radio"
                    className="accent-primary"
                    name={`${id}-drive`}
                    value={one.id}
                    checked={one.id === drive?.id}
                    disabled={one.readers === null}
                    aria-describedby={says === null ? undefined : `${id}-${one.id}`}
                    onChange={() => setPicked(pickOf(one))}
                  />
                  {driveName(one)}
                </label>
                {says !== null && (
                  <p id={`${id}-${one.id}`} className="pl-6 text-muted-foreground text-xs">
                    {says}
                  </p>
                )}
              </div>
            );
          })}
        </div>
      </fieldset>
      {/* Always there, so that a change of drive is heard; the yes is described by it. */}
      <div id={`${id}-readers`} aria-live="polite" className="[overflow-wrap:anywhere]">
        {picked !== null && drive === undefined && <p>{KEEP_READERS_MOVED}</p>}
        {drive !== undefined && readers !== null && (
          <>
            <p className="font-medium">
              {`Who can read ${driveName(drive)}: ${readerNames(readers)}.`}
            </p>
            <p className="text-muted-foreground">{KEEP_IS_A_FILE}</p>
          </>
        )}
      </div>
      <div className="flex flex-wrap gap-2">
        <Button
          type="submit"
          size="sm"
          disabled={busy || gone || drive === undefined || readers === null}
          aria-describedby={`${id}-readers`}
        >
          {drive === undefined ? "Save them" : `Save them in ${driveName(drive)}`}
        </Button>
        <Button
          type="button"
          size="sm"
          variant="outline"
          data-cancel=""
          // What is being saved is not taken back by it.
          disabled={busy}
          aria-describedby={choosable ? undefined : `${id}-drives`}
          onClick={onCancel}
        >
          {KEEP_CANCEL}
        </Button>
      </div>
    </form>
  );
}
