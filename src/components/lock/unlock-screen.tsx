/**
 * Standalone unlock window UI (`unlock_mode`, Story 2.5: `E02-REQ-23..25`,
 * `INV-3`, `INV-6`, `INV-7`).
 *
 * Covers `screens.md` rows:
 * - 01–06 (1Password key entry, refusal, checking status)
 * - 07 (service unavailable, probe-only Try again)
 * - 51–52 (paper recovery key entry, Q4 checksum distinction, refusal)
 * - 53, 58, 59, 64–68 (read-only recovery / refusal diagnostics + Check again)
 *
 * Secret hygiene:
 * - No `localStorage` / `sessionStorage`, no analytics, no clipboard writes,
 *   no secret reveal control, no echoing of typed characters in errors or ARIA.
 * - Clears input state and returns focus to the field on refusal, method
 *   switch, and unmount.
 */
import { type FormEvent, useCallback, useEffect, useId, useRef, useState } from "react";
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
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Lamp, type LampState } from "@/components/ui/lamp";
import {
  type UnlockMethod,
  type UnlockScreenKind,
  type UnlockStateVm,
  type UnlockSubmitVm,
  unlockRetry,
  unlockState,
  unlockSubmit,
} from "@/lib/lock/unlock-ipc";
import { SECRET } from "@/lib/typed-fields";

export interface UnlockScreenIpc {
  getState: () => Promise<UnlockStateVm>;
  submit: (method: UnlockMethod, secret: string) => Promise<UnlockSubmitVm>;
  retry: () => Promise<UnlockStateVm>;
}

const DEFAULT_IPC: UnlockScreenIpc = {
  getState: unlockState,
  submit: unlockSubmit,
  retry: unlockRetry,
};

interface DiagnosticCopy {
  heading: string;
  body: readonly string[];
  action: string;
  lamp: LampState;
}

const DIAGNOSTIC_COPY: Record<Exclude<UnlockScreenKind, "entry">, DiagnosticCopy> = {
  service_unavailable: {
    heading: "Keeper cannot start",
    body: ["The keeper service is unavailable. Start it to unlock keeper."],
    action: "Try again",
    lamp: "fault",
  },
  envelope_missing: {
    heading: "Recovery file needed",
    body: [
      "Keeper cannot find the information that opens your data.",
      "Nothing was changed. Restore your key file or recovery file before trying again.",
    ],
    action: "Check again",
    lamp: "fault",
  },
  envelope_damaged: {
    heading: "Keeper could not check the key file",
    body: ["Nothing was changed.", "Restore a verified copy of the key file before trying again."],
    action: "Check again",
    lamp: "fault",
  },
  envelope_older: {
    heading: "The key file is out of date",
    body: [
      "This device has seen a newer key file.",
      "Nothing was changed. Check your backup or newer key file before trying again.",
    ],
    action: "Check again",
    lamp: "fault",
  },
  latch_differs: {
    heading: "The key file is out of date",
    body: [
      "The key file does not match this device's record.",
      "Nothing was changed. Restore both parts together before trying again.",
    ],
    action: "Check again",
    lamp: "fault",
  },
  other_version: {
    heading: "Keeper needs a newer version",
    body: [
      "This key file was written by another version of keeper.",
      "Nothing was changed. Update keeper and try again.",
    ],
    action: "Check again",
    lamp: "fault",
  },
  folder_older: {
    heading: "The two copies do not match",
    body: [
      "The encrypted folder is older than the data directory.",
      "Keeper cannot open or sync this data.",
      "Restore both parts together from the same backup made after a clean stop. Restoring an older backup can lose later changes.",
    ],
    action: "Check again",
    lamp: "fault",
  },
  directory_older: {
    heading: "The two copies do not match",
    body: [
      "The data directory is older than the encrypted folder.",
      "Keeper cannot open or sync this data.",
      "Restore both parts together from the same backup made after a clean stop. Restoring an older backup can lose later changes.",
    ],
    action: "Check again",
    lamp: "fault",
  },
  pair_mismatch: {
    heading: "The two copies do not match",
    body: [
      "The encrypted folder and the data directory do not belong together.",
      "Keeper cannot open or sync this data.",
      "Restore both parts together from the same backup made after a clean stop. Restoring an older backup can lose later changes.",
    ],
    action: "Check again",
    lamp: "fault",
  },
  store_damaged: {
    heading: "Keeper cannot open the data",
    body: [
      "A required database is missing or damaged.",
      "Keeper will not replace it with an empty one.",
      "Restore both parts together from the same backup made after a clean stop. Restoring an older backup can lose later changes.",
    ],
    action: "Check again",
    lamp: "fault",
  },
  bare_folder_not_empty: {
    heading: "Keeper cannot open the folder",
    body: [
      "There are files in ~/keeper.",
      "Keeper will not hide them. Move those files to a safe place before trying again.",
    ],
    action: "Check again",
    lamp: "fault",
  },
  bare_folder_damaged: {
    heading: "Keeper cannot open the folder",
    body: [
      "The encrypted folder's marker is missing or damaged.",
      "Nothing was changed. Check the folder and try again.",
    ],
    action: "Check again",
    lamp: "fault",
  },
  mount_unavailable: {
    heading: "Keeper cannot open the folder",
    body: [
      "The encrypted folder could not be mounted on this device.",
      "Check that gocryptfs is installed and up to date, then try again.",
    ],
    action: "Check again",
    lamp: "fault",
  },
  no_session: {
    heading: "Keeper cannot start",
    body: ["There is no active login session to unlock keeper in."],
    action: "Try again",
    lamp: "fault",
  },
};

export interface UnlockScreenProps {
  /** Override IPC transport in tests; defaults to real Tauri `unlock_*` commands. */
  ipc?: UnlockScreenIpc;
}

export function UnlockScreen({ ipc = DEFAULT_IPC }: UnlockScreenProps) {
  const [screen, setScreen] = useState<UnlockScreenKind | null>(null);
  const [method, setMethod] = useState<UnlockMethod>("entry");
  const [secret, setSecret] = useState("");
  const [checking, setChecking] = useState(false);
  const [retrying, setRetrying] = useState(false);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const inputId = useId();
  const hintId = useId();
  const errorId = useId();

  const focusInput = useCallback(() => {
    window.requestAnimationFrame(() => {
      inputRef.current?.focus();
    });
  }, []);

  useEffect(() => {
    let active = true;
    void ipc
      .getState()
      .then((vm) => {
        if (!active) return;
        setScreen(vm.screen);
        setErrorMessage(vm.message);
      })
      .catch(() => {
        if (!active) return;
        setScreen("service_unavailable");
        setErrorMessage(null);
      });
    return () => {
      active = false;
      setSecret("");
    };
  }, [ipc]);

  useEffect(() => {
    if (screen === "entry" && !checking) {
      focusInput();
    }
  }, [screen, checking, focusInput]);

  const switchMethod = useCallback(
    (next: UnlockMethod) => {
      if (checking) return;
      setSecret("");
      setErrorMessage(null);
      setMethod(next);
      focusInput();
    },
    [checking, focusInput],
  );

  const handleSubmit = useCallback(
    async (event: FormEvent<HTMLFormElement>) => {
      event.preventDefault();
      if (checking || secret.length === 0) {
        return;
      }
      const attempt = secret;
      setSecret("");
      setErrorMessage(null);
      setChecking(true);
      try {
        const reply = await ipc.submit(method, attempt);
        if (reply.outcome === "opened") {
          return;
        }
        if (reply.outcome === "diagnostic") {
          setScreen(reply.screen);
          setErrorMessage(reply.message);
          return;
        }
        if (reply.outcome === "busy") {
          return;
        }
        setErrorMessage(
          reply.message ??
            (method === "entry"
              ? "That key did not open keeper. Check the entry and try again."
              : "That key did not open keeper. Check the sheet and try again."),
        );
        focusInput();
      } catch {
        setScreen("service_unavailable");
        setErrorMessage(null);
      } finally {
        setChecking(false);
      }
    },
    [checking, secret, ipc, method, focusInput],
  );

  const handleRetry = useCallback(async () => {
    if (retrying) return;
    setRetrying(true);
    setErrorMessage(null);
    try {
      const next = await ipc.retry();
      setScreen(next.screen);
      setErrorMessage(next.message);
    } catch {
      setScreen("service_unavailable");
      setErrorMessage(null);
    } finally {
      setRetrying(false);
    }
  }, [retrying, ipc]);

  if (screen === null) {
    return (
      <main className="flex min-h-dvh items-center justify-center bg-background p-6 text-foreground">
        <Card className="w-full max-w-md border border-border">
          <CardHeader>
            <div className="flex items-center gap-2">
              <Lamp state="working" label="Checking" />
              <span className="text-meta text-muted-foreground">keeper</span>
            </div>
            <CardTitle>
              <h1>Unlock keeper</h1>
            </CardTitle>
            <CardDescription role="status" aria-live="polite">
              Checking lock status…
            </CardDescription>
          </CardHeader>
        </Card>
      </main>
    );
  }

  if (screen !== "entry") {
    const copy = DIAGNOSTIC_COPY[screen];
    return (
      <main className="flex min-h-dvh items-center justify-center bg-background p-6 text-foreground">
        <Card className="w-full max-w-md border border-border">
          <CardHeader>
            <div className="flex items-center gap-2">
              <Lamp state={retrying ? "working" : copy.lamp} label={null} />
              <span className="text-meta text-muted-foreground">keeper</span>
            </div>
            <CardTitle>
              <h1>{copy.heading}</h1>
            </CardTitle>
          </CardHeader>
          <CardContent className="flex flex-col gap-3">
            {copy.body.map((paragraph) => (
              <p key={paragraph} className="text-sm text-muted-foreground">
                {paragraph}
              </p>
            ))}
            {errorMessage && (
              <Alert variant="destructive">
                <AlertDescription>{errorMessage}</AlertDescription>
              </Alert>
            )}
          </CardContent>
          <CardFooter>
            <Button
              type="button"
              onClick={() => void handleRetry()}
              disabled={retrying}
              className="w-full"
            >
              {retrying ? "Checking…" : copy.action}
            </Button>
          </CardFooter>
        </Card>
      </main>
    );
  }

  const isEntry = method === "entry";
  const heading = isEntry ? "Unlock keeper" : "Use the recovery key";
  const intro = isEntry
    ? "Everything is locked. Enter the key for this device."
    : "Find the recovery sheet for this device.";
  const fieldLabel = isEntry ? "Key from 1Password" : "Recovery key";
  const fieldHint = isEntry
    ? "Fill from 1Password or paste the key from your Private vault."
    : "Enter all 58 characters, with or without hyphens. Use capital letters.";
  const describedBy = errorMessage ? `${hintId} ${errorId}` : hintId;

  return (
    <main className="flex min-h-dvh items-center justify-center bg-background p-6 text-foreground">
      <Card className="w-full max-w-md border border-border">
        <CardHeader>
          <div className="flex items-center gap-2">
            <Lamp state={checking ? "working" : "idle"} label={null} />
            <span className="text-meta text-muted-foreground">keeper</span>
          </div>
          <CardTitle>
            <h1>{heading}</h1>
          </CardTitle>
          <CardDescription>{intro}</CardDescription>
        </CardHeader>

        <CardContent>
          <form onSubmit={(e) => void handleSubmit(e)} className="flex flex-col gap-4" noValidate>
            <div className="flex flex-col gap-2">
              <Label htmlFor={inputId}>{fieldLabel}</Label>
              <Input
                {...SECRET}
                ref={inputRef}
                id={inputId}
                name={isEntry ? "password" : "recovery-key"}
                type="password"
                value={secret}
                onChange={(e) => setSecret(e.target.value)}
                disabled={checking}
                autoComplete={isEntry ? "current-password" : "off"}
                autoCorrect="off"
                autoCapitalize={isEntry ? "none" : "characters"}
                spellCheck={false}
                aria-describedby={describedBy}
                aria-invalid={errorMessage !== null}
                className={isEntry ? undefined : "font-mono"}
              />
              <p id={hintId} className="text-xs text-muted-foreground">
                {fieldHint}
              </p>
            </div>

            {errorMessage && (
              <Alert variant="destructive" id={errorId}>
                <AlertDescription>{errorMessage}</AlertDescription>
              </Alert>
            )}

            {checking ? (
              <p role="status" aria-live="polite" className="text-sm text-muted-foreground">
                Checking the key…
              </p>
            ) : (
              <div className="flex flex-col gap-2">
                <Button type="submit" disabled={secret.length === 0} className="w-full">
                  Unlock keeper
                </Button>
                <Button
                  type="button"
                  variant="ghost"
                  onClick={() => switchMethod(isEntry ? "recovery" : "entry")}
                  className="w-full"
                >
                  {isEntry ? "Use the recovery key" : "Use 1Password"}
                </Button>
              </div>
            )}
          </form>
        </CardContent>

        <CardFooter>
          <p className="text-xs text-muted-foreground">
            Sync is paused. If you use Omi, downloads stop and Omi overwrites its oldest audio when
            full.
          </p>
        </CardFooter>
      </Card>
    </main>
  );
}
