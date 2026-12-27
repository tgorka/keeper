/**
 * In-window lock gate (`screens.md` row 09 / 14, `E02-REQ-26`, binding Q3 Option B).
 *
 * Mounted at the root of `Mode::Shell` whenever the window starts locked (or
 * locks later in Story 2.6). Deliberately holds:
 * - ZERO password / key inputs (`P`, `R`, and `K` NEVER enter `Mode::Shell`),
 * - ZERO personal names, room titles, file lists, paths, or hidden editor text,
 * - Clean `lock_window_unlock` seam for Story 2.6's polkit/system challenge.
 */
import { useCallback, useState } from "react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardDescription,
  CardFooter,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import { Lamp } from "@/components/ui/lamp";
import {
  lockWindowUnlock,
  type WindowLockStateVm,
  type WindowUnlockAnswerVm,
} from "@/lib/ipc/client";

export interface LockGateProps {
  state: WindowLockStateVm;
  onUnlocked: () => void;
  requestUnlock?: () => Promise<WindowUnlockAnswerVm>;
}

export function LockGate({ state, onUnlocked, requestUnlock = lockWindowUnlock }: LockGateProps) {
  const [waiting, setWaiting] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);

  const handleUnlock = useCallback(async () => {
    if (waiting) return;
    setWaiting(true);
    setNotice(null);
    try {
      const answer = await requestUnlock();
      if (answer.unlocked) {
        onUnlocked();
        return;
      }
      setNotice(answer.message ?? "The system did not unlock the window.");
    } catch {
      setNotice("The system did not unlock the window.");
    } finally {
      setWaiting(false);
    }
  }, [waiting, requestUnlock, onUnlocked]);

  const subtitle =
    state.reason === "idle"
      ? "There was no input on this computer for 15 minutes. Sync and background work can continue."
      : "Sync and background work can continue.";

  return (
    <main className="flex min-h-dvh items-center justify-center bg-background p-6 text-foreground">
      <Card className="w-full max-w-md border border-border">
        <CardHeader>
          <div className="flex items-center gap-2">
            <Lamp state={waiting ? "working" : "idle"} label={null} />
            <span className="text-meta text-muted-foreground">keeper</span>
          </div>
          <CardTitle>
            <h1>Window locked</h1>
          </CardTitle>
          <CardDescription>{subtitle}</CardDescription>
        </CardHeader>

        <CardContent className="flex flex-col gap-3">
          {notice && (
            <Alert variant="destructive">
              <AlertDescription>{notice}</AlertDescription>
            </Alert>
          )}
          <p className="text-sm text-muted-foreground">
            Your system will ask for your fingerprint or login password.
          </p>
          {waiting && (
            <p role="status" aria-live="polite" className="text-sm text-muted-foreground">
              Waiting for the system…
            </p>
          )}
        </CardContent>

        <CardFooter>
          <Button
            type="button"
            onClick={() => void handleUnlock()}
            disabled={waiting}
            className="w-full"
          >
            Unlock window
          </Button>
        </CardFooter>
      </Card>
    </main>
  );
}
