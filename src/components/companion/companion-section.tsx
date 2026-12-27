/**
 * Settings › Companion (companion E01 S6, E01-REQ-16): the switch, what was found on this computer,
 * connect and disconnect, and which conversations are saved in which drive.
 *
 * Everything shown is `companion.settings`' answer, read when Settings opens and again after each
 * thing the person does. While the switch is off keeper answers it without asking T3 Code anything.
 * Where keeper has no companion the section is not there.
 */
import { useCallback, useEffect, useId, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { Label } from "@/components/ui/label";
import { Lamp } from "@/components/ui/lamp";
import { Switch } from "@/components/ui/switch";
import { coreClient, isCoreError } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import { wireSettingsSet } from "@/lib/ipc/client";
import type { CompanionSettingsVm } from "@/lib/ipc/gen/CompanionSettingsVm";
import { companionSettingsSaid, companionSwitched, useCompanion } from "@/lib/stores/companion";
import { hydratePinnedCompanion, usePinnedCompanion } from "@/lib/stores/pinned-companion";
import { syncErrorMessage } from "@/lib/stores/sync";
import { CompanionKeep } from "./companion-keep";
import { CompanionMachines } from "./companion-machines";
import { CompanionPinned } from "./companion-pinned";
import { CompanionTell } from "./companion-tell";
import {
  COMPANION_CHECK,
  COMPANION_CONNECT,
  COMPANION_CONNECT_AGAIN,
  COMPANION_DISCONNECT,
  COMPANION_DISCONNECT_NOTE,
  COMPANION_LOOKING,
  COMPANION_NOTE,
  COMPANION_OFF,
  COMPANION_READ_FAILED,
  COMPANION_STEP,
  COMPANION_SWITCH,
  COMPANION_TITLE,
} from "./companion-words";
import { useHeldFocus } from "./use-held-focus";

/** No such operation on this keeper: it hosts no companion. */
const isAbsent = (raw: unknown) =>
  isCoreError(raw) && (raw.code === "NOT_FOUND" || raw.code === "UNSUPPORTED");

export function CompanionSection({ open }: { open: boolean }) {
  const id = useId();
  const [settings, setSettings] = useState<CompanionSettingsVm | null>(null);
  const [absent, setAbsent] = useState(false);
  const [busy, setBusy] = useState(false);
  const [alert, setAlert] = useState<string | null>(null);
  const turn = useRef(0);
  const on = useCompanion((state) => state.on);
  const pinned = usePinnedCompanion((state) => state.pinned);
  const title = useRef<HTMLHeadingElement>(null);
  const focus = useHeldFocus(busy, () => title.current);

  const read = useCallback(async () => {
    turn.current += 1;
    const mine = turn.current;
    try {
      const next = await coreClient().call("companion.settings", {});
      if (mine !== turn.current) return;
      setSettings(next);
      // The place on the map and any open chat hear of status and keeping choices from here.
      companionSettingsSaid(next);
    } catch (raw: unknown) {
      if (mine !== turn.current) return;
      if (isAbsent(raw)) {
        setAbsent(true);
        return;
      }
      logFailure("companion.settings")(raw);
      setAlert(syncErrorMessage(raw, COMPANION_READ_FAILED));
    }
  }, []);

  /** Do `call`, say why where it is refused, and show how things stand after it. */
  const act = useCallback(
    async (call: () => Promise<unknown>): Promise<boolean> => {
      setBusy(true);
      setAlert(null);
      let done = true;
      try {
        await call();
      } catch (raw: unknown) {
        logFailure("companion.act")(raw);
        setAlert(syncErrorMessage(raw, "That did not work."));
        done = false;
      }
      await read();
      setBusy(false);
      return done;
    },
    [read],
  );

  useEffect(() => {
    if (!open) return;
    setAlert(null);
    void read();
    void hydratePinnedCompanion();
    return () => {
      // An answer after Settings closed is nobody's.
      turn.current += 1;
    };
  }, [open, read]);

  if (!open || absent || (settings === null && alert === null)) return null;
  const status = settings?.status;
  if (status?.reason === "unavailable" && !status.enabled) return null;

  // What the switch answered stands though the rest could not be read after it.
  const enabled = on ?? status?.enabled ?? false;
  const current = status?.enabled === enabled;
  const connected = enabled && (status?.connected ?? false);
  const reason = status?.reason ?? null;
  const step = reason === null ? null : COMPANION_STEP[reason];
  const canConnect = enabled && current && (reason === "not_connected" || reason === "revoked");
  const found = settings?.server ?? null;
  const turnTo = (companion: boolean) =>
    act(async () => companionSwitched((await wireSettingsSet({ companion })).companion));

  return (
    <section
      aria-labelledby={`${id}-title`}
      aria-busy={busy}
      className="flex min-w-0 flex-col gap-3 border-t pt-4 text-sm"
      {...focus}
    >
      <h3 ref={title} tabIndex={-1} id={`${id}-title`} className="font-medium">
        {COMPANION_TITLE}
      </h3>
      {!connected && <p className="text-muted-foreground">{COMPANION_NOTE}</p>}
      {status !== undefined && (
        <div className="flex items-center justify-between gap-2">
          <Label htmlFor={`${id}-switch`}>{COMPANION_SWITCH}</Label>
          <Switch
            id={`${id}-switch`}
            checked={enabled}
            disabled={busy}
            aria-describedby={enabled ? undefined : `${id}-says`}
            onCheckedChange={(on) => void turnTo(on)}
          />
        </div>
      )}
      {alert !== null && (
        <p role="alert" className="text-destructive [overflow-wrap:anywhere]">
          {alert}
        </p>
      )}
      <div id={`${id}-says`} role="status" className="flex min-w-0 flex-col gap-1">
        {status === undefined || (enabled && !current && !busy) ? null : !enabled ? (
          <p className="text-muted-foreground">{COMPANION_OFF}</p>
        ) : busy && !connected ? (
          <p className="text-muted-foreground">{COMPANION_LOOKING}</p>
        ) : (
          <>
            {found !== null && (
              <p className="flex min-w-0 items-baseline gap-2 [overflow-wrap:anywhere]">
                <Lamp state={connected ? "live" : "idle"} label={null} />
                <span>
                  {connected ? "Connected to" : "Found"} T3 Code {found.version}, at{" "}
                  <span className="font-mono">{found.origin.replace(/^https?:\/\//, "")}</span>.
                  {connected && found.accessEndsAtMs !== null
                    ? ` keeper renews its access before it ends on ${new Date(found.accessEndsAtMs).toLocaleDateString()}.`
                    : null}
                </span>
              </p>
            )}
            {!connected && (
              <p className="[overflow-wrap:anywhere]">
                {status.sentence}
                {step !== null && ` ${step}`}
              </p>
            )}
          </>
        )}
      </div>
      <div className="flex flex-wrap items-center gap-2">
        {canConnect && (
          <Button
            type="button"
            size="sm"
            disabled={busy}
            onClick={() => void act(() => coreClient().call("companion.connect", {}))}
          >
            {reason === "revoked" ? COMPANION_CONNECT_AGAIN : COMPANION_CONNECT}
          </Button>
        )}
        {(status === undefined || (enabled && !connected && !canConnect)) && (
          <Button
            type="button"
            size="sm"
            variant="outline"
            disabled={busy}
            onClick={() => void act(async () => {})}
          >
            {COMPANION_CHECK}
          </Button>
        )}
        {connected && (
          <>
            <Button
              type="button"
              size="sm"
              variant="outline"
              disabled={busy}
              aria-describedby={`${id}-gives-back`}
              onClick={() => void act(() => coreClient().call("companion.disconnect", {}))}
            >
              {COMPANION_DISCONNECT}
            </Button>
            <p id={`${id}-gives-back`} className="min-w-0 flex-1 basis-48 text-muted-foreground">
              {COMPANION_DISCONNECT_NOTE}
            </p>
          </>
        )}
      </div>
      {connected && <CompanionTell />}
      {settings !== null && connected && (
        <CompanionMachines machines={settings.otherMachines} busy={busy} act={act} />
      )}
      {/* A yes can be taken back whatever T3 Code does, with the switch off too. */}
      {settings !== null && (connected || settings.choices.length > 0) && (
        <CompanionKeep settings={settings} connected={connected} busy={busy} act={act} />
      )}
      {settings !== null && (connected || pinned !== null) && <CompanionPinned busy={busy} />}
    </section>
  );
}
