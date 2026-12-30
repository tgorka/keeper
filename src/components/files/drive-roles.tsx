/**
 * A `keeper-files` drive's roles on this device (story 119.4, AC12): which
 * folder of the drive is the notes vault, the recordings, the voices bank and
 * the sessions zone. Stored beside the drive's folder and pins, carried by
 * the device's own file without either, so a reinstall gets them back; once
 * a drive holds a role, the vault, the recordings destination and the
 * ledger may be set to it.
 */

import { useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { logFailure } from "@/lib/failure";
import { savedWhen } from "@/lib/field-marks";
import { filesRoles, filesSetRoles } from "@/lib/ipc/client";
import { syncErrorMessage } from "@/lib/stores/sync";

export const DRIVE_ROLES_LEGEND = "What this drive holds";
export const DRIVE_ROLES_SAVE_LABEL = "Save roles";
export const DRIVE_ROLES_ROOT_PLACEHOLDER = "The drive's top folder";
/** The one role that is never the drive itself. */
export const DRIVE_ROLES_NOTES_PLACEHOLDER = "A folder in the drive, for example notes";

/** The roles `keeper-files` stores and never interprets, in display order. */
export const DRIVE_ROLES: ReadonlyArray<{ role: string; label: string; none?: string }> = [
  { role: "notes", label: "Notes vault", none: DRIVE_ROLES_NOTES_PLACEHOLDER },
  { role: "recordings", label: "Recordings" },
  { role: "voices", label: "Voices" },
  { role: "sessions", label: "Sessions" },
];

type Draft = Record<string, { on: boolean; folder: string }>;

function draftOf(roles: Record<string, string>): Draft {
  const draft: Draft = {};
  for (const { role } of DRIVE_ROLES) {
    draft[role] = { on: role in roles, folder: roles[role] ?? "" };
  }
  return draft;
}

/** The roles a draft sets: each one ticked, with its folder trimmed of `/`. */
export function rolesOf(draft: Draft): Record<string, string> {
  const roles: Record<string, string> = {};
  for (const { role } of DRIVE_ROLES) {
    const entry = draft[role];
    if (entry?.on) roles[role] = entry.folder.trim().replace(/^\/+|\/+$/g, "");
  }
  return roles;
}

export function DriveRoles({ domain, drive }: { domain: string; drive: string }) {
  const [draft, setDraft] = useState<Draft | null>(null);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [isSaved, setSaved] = useState(true);

  useEffect(() => {
    let live = true;
    filesRoles(domain, drive)
      .then((roles) => {
        if (live) setDraft(draftOf(roles));
      })
      .catch((raw: unknown) => {
        logFailure("files.roles")(raw);
        if (live) setNotice(syncErrorMessage(raw));
      });
    return () => {
      live = false;
    };
  }, [domain, drive]);

  if (draft === null) {
    return notice === null ? null : (
      <p role="alert" className="px-3 text-sm text-destructive">
        {notice}
      </p>
    );
  }

  async function save(current: Draft): Promise<void> {
    setBusy(true);
    setNotice(null);
    try {
      await filesSetRoles(domain, drive, rolesOf(current));
      setNotice("Saved.");
      setSaved(true);
    } catch (raw: unknown) {
      logFailure("files.setRoles")(raw);
      setNotice(syncErrorMessage(raw));
    } finally {
      setBusy(false);
    }
  }

  return (
    <fieldset className="flex flex-col gap-2 px-3" disabled={busy}>
      <legend className="text-sm font-medium">{DRIVE_ROLES_LEGEND}</legend>
      {DRIVE_ROLES.map(({ role, label, none = DRIVE_ROLES_ROOT_PLACEHOLDER }) => {
        const entry = draft[role] ?? { on: false, folder: "" };
        const id = `drive-role-${role}`;
        return (
          <div key={role} className="flex min-h-11 flex-wrap items-center gap-2">
            <Checkbox
              id={id}
              checked={entry.on}
              onCheckedChange={(checked) =>
                setDraft({ ...draft, [role]: { ...entry, on: checked === true } })
              }
            />
            <label htmlFor={id} className="w-28 text-sm">
              {label}
            </label>
            <Input
              {...savedWhen(isSaved)}
              aria-label={`${label} folder`}
              className="min-w-0 flex-1"
              disabled={!entry.on}
              placeholder={none}
              value={entry.folder}
              onChange={(event) => {
                setSaved(false);
                setDraft({ ...draft, [role]: { ...entry, folder: event.target.value } });
              }}
            />
          </div>
        );
      })}
      <div className="flex items-center gap-2">
        <Button
          type="button"
          variant="outline"
          size="sm"
          className="min-h-11"
          onClick={() => void save(draft)}
        >
          {DRIVE_ROLES_SAVE_LABEL}
        </Button>
        {notice !== null && (
          <p role="status" className="text-sm text-muted-foreground">
            {notice}
          </p>
        )}
      </div>
    </fieldset>
  );
}
