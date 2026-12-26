/**
 * Settings › Companion › "Tell me when an agent needs me" (A4-REQ-01): on until the person switches it
 * off. The shell reads it before each notice.
 */
import { useEffect, useId, useState } from "react";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import { logFailure } from "@/lib/failure";
import { companionTellGet, companionTellSet } from "@/lib/ipc/companion-inside";
import { syncErrorMessage } from "@/lib/stores/sync";
import { COMPANION_TELL, COMPANION_TELL_FAILED, COMPANION_TELL_NOTE } from "./companion-words";

export function CompanionTell() {
  const id = useId();
  const [on, setOn] = useState<boolean | null>(null);
  const [saving, setSaving] = useState(false);
  const [alert, setAlert] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    companionTellGet().then((kept) => {
      if (live) setOn(kept);
    }, logFailure("companion.tell.read"));
    return () => {
      live = false;
    };
  }, []);

  if (on === null) return null;
  const change = async (next: boolean) => {
    setSaving(true);
    setAlert(null);
    try {
      await companionTellSet(next);
      setOn(next);
    } catch (raw: unknown) {
      logFailure("companion.tell.set")(raw);
      setAlert(syncErrorMessage(raw, COMPANION_TELL_FAILED));
    }
    setSaving(false);
  };
  return (
    <div className="flex min-w-0 flex-col gap-1">
      <div className="flex items-center justify-between gap-2">
        <Label htmlFor={id}>{COMPANION_TELL}</Label>
        <Switch
          id={id}
          checked={on}
          aria-disabled={saving}
          aria-describedby={`${id}-note`}
          onCheckedChange={(next) => {
            if (!saving) void change(next);
          }}
        />
      </div>
      <p id={`${id}-note`} className="text-muted-foreground">
        {COMPANION_TELL_NOTE}
      </p>
      {alert !== null && (
        <p role="alert" className="text-destructive [overflow-wrap:anywhere]">
          {alert}
        </p>
      )}
    </div>
  );
}
