import { useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import { logFailure } from "@/lib/failure";
import {
  type GitRetirementNoticeVm,
  gitRetirementDismiss,
  gitRetirementNotice,
} from "@/lib/ipc/client";
import { syncErrorMessage } from "@/lib/stores/sync";

export const GIT_RETIREMENT_NOTICE_TITLE = "Git sync has ended";
export const GIT_RETIREMENT_NOTICE_SENTENCE =
  "keeper no longer syncs these git drives on this device or offers them from your other devices. Each folder stays on disk as it is, .git included.";
export const GIT_RETIREMENT_HERE_LABEL = "synced here";
export const GIT_RETIREMENT_OFFERED_LABEL = "offered from another device";
export const GIT_RETIREMENT_DISMISS_LABEL = "Dismiss";

export function GitRetirementNotice() {
  const [notice, setNotice] = useState<GitRetirementNoticeVm | null>(null);
  const [dismissing, setDismissing] = useState(false);
  const [dismissError, setDismissError] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    void (async () => {
      try {
        const pending = await gitRetirementNotice();
        if (live) {
          setNotice(pending);
        }
      } catch (raw) {
        logFailure("sync.gitRetirementNotice")(raw);
      }
    })();
    return () => {
      live = false;
    };
  }, []);

  if (notice === null) {
    return null;
  }

  const dismiss = async () => {
    setDismissing(true);
    setDismissError(null);
    try {
      await gitRetirementDismiss();
      setNotice(null);
    } catch (raw) {
      logFailure("sync.gitRetirementDismiss")(raw);
      setDismissError(syncErrorMessage(raw));
    } finally {
      setDismissing(false);
    }
  };

  return (
    <section
      aria-labelledby="settings-sync-retired-title"
      className="mt-1 flex flex-col gap-2 border-border border-t pt-3"
    >
      <p id="settings-sync-retired-title" className="font-medium">
        {GIT_RETIREMENT_NOTICE_TITLE}
      </p>
      <p className="text-muted-foreground">{GIT_RETIREMENT_NOTICE_SENTENCE}</p>
      <ul className="flex flex-col gap-2">
        {notice.drives.map((drive) => (
          <li
            key={`${drive.name}\0${drive.remoteHost}\0${drive.here ? "1" : "0"}`}
            className="flex min-w-0 flex-col gap-1"
          >
            <span className="truncate font-medium" title={drive.name}>
              {drive.name}
            </span>
            <span className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 text-muted-foreground text-xs">
              <span className="truncate font-mono" title={drive.remoteHost}>
                {drive.remoteHost}
              </span>
              <span>{drive.here ? GIT_RETIREMENT_HERE_LABEL : GIT_RETIREMENT_OFFERED_LABEL}</span>
            </span>
          </li>
        ))}
      </ul>
      <div className="flex items-center gap-2">
        <Button
          type="button"
          variant="outline"
          size="sm"
          disabled={dismissing}
          onClick={() => void dismiss()}
        >
          {GIT_RETIREMENT_DISMISS_LABEL}
        </Button>
        {dismissError !== null && (
          <p className="text-destructive text-xs" role="alert">
            {dismissError}
          </p>
        )}
      </div>
    </section>
  );
}
