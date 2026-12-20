/**
 * Settings › Background & dock › Background service (stories E03 S1 and S2, KD/AD-12): whether
 * keeper's background service, `keeperd`, starts with the session — a systemd user unit on Linux, a
 * per-user LaunchAgent on macOS. The row exists only when Rust answers `daemonServiceGet`;
 * elsewhere it rejects `unsupported` and the row is absent.
 *
 * Rust decides everything: on a Nix install the switch is disabled and says who sets it
 * (`setBy`, "Set by your system configuration"); the sentence under it (`note`) is Rust's. A
 * failed switch reverts and says why in Rust's words (systemctl's own message).
 */
import { useEffect, useRef, useState } from "react";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import { logFailure, sayFailure } from "@/lib/failure";
import { type DaemonServiceVm, daemonServiceGet, daemonServiceSet } from "@/lib/ipc/client";

export const BACKGROUND_SERVICE_LABEL = "Background service";

export function BackgroundServiceRow({ open }: { open: boolean }) {
  // `undefined` = loading or absent (no answer, or not Linux); otherwise Rust's state.
  const [vm, setVm] = useState<DaemonServiceVm | undefined>(undefined);
  const writeId = useRef(0);
  // A switch in flight: the control stays disabled until it settles, so an on and an off never
  // race on separate threads.
  const [pending, setPending] = useState(false);

  useEffect(() => {
    if (!open) {
      return;
    }
    setVm(undefined);
    let cancelled = false;
    void daemonServiceGet()
      .then((value) => {
        if (!cancelled) {
          setVm(value);
        }
      })
      .catch(logFailure("settings.daemonServiceGet"));
    return () => {
      cancelled = true;
    };
  }, [open]);

  if (vm === undefined) {
    return null;
  }

  const onChange = (next: boolean) => {
    writeId.current += 1;
    const id = writeId.current;
    const prev = vm;
    setVm({ ...vm, on: next });
    setPending(true);
    void daemonServiceSet(next)
      .then((after) => {
        if (id === writeId.current) {
          setVm(after);
        }
      })
      .catch((raw: unknown) => {
        sayFailure(
          "settings.daemonServiceSet",
          "keeper couldn't switch its background service.",
        )(raw);
        if (id === writeId.current) {
          setVm(prev);
        }
      })
      .finally(() => {
        setPending(false);
      });
  };

  return (
    <div className="flex flex-col gap-1">
      <div className="flex items-center justify-between gap-2">
        <Label htmlFor="background-service">{BACKGROUND_SERVICE_LABEL}</Label>
        <Switch
          id="background-service"
          checked={vm.on}
          disabled={vm.setBy !== null || pending}
          onCheckedChange={onChange}
        />
      </div>
      {vm.setBy !== null && <p className="text-muted-foreground">{vm.setBy}</p>}
      {vm.note !== null && <p className="text-muted-foreground">{vm.note}</p>}
    </div>
  );
}
