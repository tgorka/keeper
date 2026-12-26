/**
 * Settings › Companion › "Show conversations of my other machines" (AA/AD-11): off until the person
 * switches it on. On takes a second, narrower access from T3 Code on this computer; off gives it back.
 */
import { useId } from "react";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import { coreClient } from "@/lib/core";
import type { OtherMachinesVm } from "@/lib/ipc/gen/OtherMachinesVm";
import { COMPANION_MACHINES, COMPANION_MACHINES_NOTE } from "./companion-words";

export function CompanionMachines({
  machines,
  busy,
  act,
}: {
  machines: OtherMachinesVm;
  busy: boolean;
  /** Does it, says why where it is refused, and reads the settings again. */
  act(call: () => Promise<unknown>): Promise<boolean>;
}) {
  const id = useId();
  const { access, sentence } = machines;
  return (
    <div className="flex min-w-0 flex-col gap-1">
      <div className="flex items-center justify-between gap-2">
        <Label htmlFor={id}>{COMPANION_MACHINES}</Label>
        <Switch
          id={id}
          // Where keeper could not tell, it may hold the access: a press gives it back.
          checked={access === "on" || access === "unknown"}
          disabled={busy}
          aria-describedby={`${id}-note`}
          onCheckedChange={(on) =>
            void act(() => coreClient().call("companion.other_machines", { on }))
          }
        />
      </div>
      <p id={`${id}-note`} className="text-muted-foreground">
        {COMPANION_MACHINES_NOTE}
      </p>
      {sentence !== null && <p className="[overflow-wrap:anywhere]">{sentence}</p>}
    </div>
  );
}
