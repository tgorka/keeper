/**
 * The questions about an account, and what is shown of one (all-in-river E04-REQ-03): signing out with what is kept, what keeper can
 * sync of a Beeper account, the setup QR code, and Settings as a dialog. The shell mounts them once, beside its other dialogs, so
 * they open whoever asked, the menu or Options of the map, and stay when that goes. Which one stands and about whom is
 * `account-dialogs.ts`; only a person answers.
 */
import { type MouseEvent, useEffect, useLayoutEffect, useRef, useState } from "react";
import { AccountShareSheet } from "@/components/account/account-share-sheet";
import { BeeperCoverageDisclosure } from "@/components/auth/beeper-coverage-disclosure";
import { SettingsDialog } from "@/components/settings/settings-dialog";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { useReturnFocus } from "@/hooks/use-return-focus";
import { useSignOut } from "@/hooks/use-sign-out";
import { isBeeperAccount } from "@/lib/beeper";
import { logFailure } from "@/lib/failure";
import { NOTHING_TO_KEEP } from "@/lib/field-marks";
import type { AccountVm } from "@/lib/ipc/client";
import { followPresses, meantForAnother } from "@/lib/presses";
import {
  type AccountQuestion,
  accountDialogsStore,
  followAccounts,
  useAccountQuestion,
} from "@/lib/stores/account-dialogs";
import { useAccountsStore } from "@/lib/stores/accounts";
import { settingsUiStore, useSettingsOpen } from "@/lib/stores/settings-ui";

/**
 * The per-Beeper-account coverage disclosure, opened from the account's acts. Its own
 * Dialog is controlled by the store so it survives the menu closing.
 */
function BeeperCoverageDialog({
  userId,
  open,
  onOpenChange,
}: {
  userId: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const { onCloseAutoFocus } = useReturnFocus(open);
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent
        aria-label={`Beeper coverage for ${userId}`}
        onCloseAutoFocus={onCloseAutoFocus}
      >
        <DialogHeader>
          <DialogTitle>Beeper coverage</DialogTitle>
          <DialogDescription>What keeper can and cannot sync for this Account.</DialogDescription>
        </DialogHeader>
        <BeeperCoverageDisclosure />
        <DialogFooter>
          <DialogClose asChild>
            <Button type="button" variant="outline">
              Close
            </Button>
          </DialogClose>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/**
 * The sign-out confirmation for one account (UX-DR20, Story 5.7). Defaults to the
 * keep-local-archive path; a reversible destructive option arms the
 * "…and delete this Account's archive" path, gated behind typing the account
 * identity exactly. When armed, the title/description switch to a destructive
 * framing (never the keep-archive copy) and the arming control is a
 * secondary/non-destructive button; only the actual confirm is destructive.
 */
function SignOutDialog({
  account,
  open,
  onOpenChange,
}: {
  account: AccountVm;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const signOut = useSignOut();
  const { onCloseAutoFocus } = useReturnFocus(open);
  const [signingOut, setSigningOut] = useState(false);
  // Whether the destructive delete-archive path is armed (reveals the identity
  // field and destructive framing). Reversible without closing the dialog.
  const [armed, setArmed] = useState(false);
  // The typed identity used to gate the destructive confirm (trimmed-equals).
  const [typedIdentity, setTypedIdentity] = useState("");
  // A dialog-local error for a sign-out FAILURE only (which keeps the account, so
  // the dialog stays mounted). Archive-purge failures are always surfaced via the
  // hook's toast — the account row unmounts before the purge resolves, so a
  // dialog-local error would never be seen.
  const [error, setError] = useState<string | null>(null);
  // When the question came, and when its buttons became the others. They stand where the menu that asked, or a button of the dialog's
  // own, had been a moment ago: the second click of two answers nothing here, and turns nothing back.
  const cameAt = useRef(0);
  useLayoutEffect(() => {
    if (open || armed) cameAt.current = Date.now();
  }, [open, armed]);
  const isForAnother = (event: MouseEvent) =>
    event.detail > 0 && meantForAnother(cameAt.current, event);
  const userId = account.userId;
  // Guard against a degenerate empty `userId`: an empty confirm field must never
  // enable the destructive action.
  const identityMatches = userId.length > 0 && typedIdentity.trim() === userId;

  // Reset all destructive-path state whenever the dialog closes, so reopening it
  // always starts from the keep-archive default.
  function close() {
    setArmed(false);
    setTypedIdentity("");
    setError(null);
    setSigningOut(false);
    onOpenChange(false);
  }

  function handleOpenChange(next: boolean) {
    if (next) onOpenChange(true);
    // Under way it cannot be taken back, so nothing here says that it can.
    else if (!signingOut) close();
  }

  async function handleKeepArchiveConfirm() {
    setSigningOut(true);
    setError(null);
    try {
      await signOut(account.accountId);
      // On success this row unmounts (account removed); no need to close.
    } catch (raw) {
      logFailure("account.signOut")(raw);
      // A cleanup failure keeps the account signed in, which is said here.
      setSigningOut(false);
      setError("Could not sign out. Please try again.");
    }
  }

  async function handleDeleteArchiveConfirm() {
    setSigningOut(true);
    setError(null);
    try {
      await signOut(account.accountId, { deleteArchive: true });
      // On success this row unmounts (account removed). A purge failure is NOT
      // thrown here (the hook removes the account first, then surfaces a purge
      // rejection via toast), so reaching a rejection means the sign-out itself
      // failed — the account stays; show a dialog-local retry error.
    } catch (raw) {
      logFailure("account.signOutDeleteArchive")(raw);
      setSigningOut(false);
      setError("Could not sign out. Please try again.");
    }
  }

  return (
    <AlertDialog open={open} onOpenChange={handleOpenChange}>
      <AlertDialogContent onCloseAutoFocus={onCloseAutoFocus}>
        <AlertDialogHeader>
          <AlertDialogTitle>
            {armed ? "Delete this Account's archive" : "Sign out, keep local archive"}
          </AlertDialogTitle>
          <AlertDialogDescription>
            {armed ? (
              <>
                This permanently deletes {userId}'s entire local archive from this Mac — its
                messages and search history cannot be recovered. What you typed and have not sent
                goes with it. Your other accounts are unaffected. Type{" "}
                <span className="font-medium text-foreground">{userId}</span> to confirm.
              </>
            ) : (
              <>
                You'll be signed out of {userId} on this device. Your local archive stays on this
                Mac and your other accounts keep syncing. Drafts in its chats and messages that have
                not gone out yet are deleted from this device. Other text you typed and have not
                sent, such as an answer in a thread or an edited message, stays on it, and only this
                account sees it when you sign in again. Content that was never synced and decrypted
                before you sign out is not recoverable.
              </>
            )}
          </AlertDialogDescription>
        </AlertDialogHeader>

        {armed && (
          <div className="flex flex-col gap-2">
            <Input
              {...NOTHING_TO_KEEP}
              aria-label={`Type ${userId} to confirm deletion`}
              autoComplete="off"
              value={typedIdentity}
              onChange={(event) => setTypedIdentity(event.target.value)}
              className="focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
            />
          </div>
        )}
        {error && (
          <p role="alert" className="text-destructive text-sm">
            {error}
          </p>
        )}

        <AlertDialogFooter className="sm:flex-col sm:items-stretch sm:gap-2">
          {armed ? (
            <>
              <AlertDialogAction
                variant="destructive"
                disabled={signingOut || !identityMatches}
                onClick={(event) => {
                  event.preventDefault();
                  if (!isForAnother(event)) void handleDeleteArchiveConfirm();
                }}
              >
                {signingOut ? "Deleting…" : "Sign out and delete archive"}
              </AlertDialogAction>
              <div className="flex justify-between gap-2">
                <Button
                  type="button"
                  variant="outline"
                  disabled={signingOut}
                  onClick={(event) => {
                    if (isForAnother(event)) return;
                    // Reversible: return to the keep-archive choice in place.
                    setArmed(false);
                    setTypedIdentity("");
                    setError(null);
                  }}
                >
                  Keep archive instead
                </Button>
                <AlertDialogCancel disabled={signingOut}>Cancel</AlertDialogCancel>
              </div>
            </>
          ) : (
            <>
              <AlertDialogAction
                variant="destructive"
                disabled={signingOut}
                onClick={(event) => {
                  // Keep the dialog mounted while the async sign-out runs.
                  event.preventDefault();
                  if (!isForAnother(event)) void handleKeepArchiveConfirm();
                }}
              >
                {signingOut ? "Signing out…" : "Sign out, keep local archive"}
              </AlertDialogAction>
              <div className="flex justify-between gap-2">
                <Button
                  type="button"
                  variant="secondary"
                  disabled={signingOut}
                  onClick={(event) => {
                    if (isForAnother(event)) return;
                    setArmed(true);
                    setError(null);
                  }}
                >
                  …and delete this Account's archive
                </Button>
                <AlertDialogCancel disabled={signingOut}>Cancel</AlertDialogCancel>
              </div>
            </>
          )}
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

const answered = (open: boolean) => {
  if (!open) accountDialogsStore.getState().close();
};
const isOf = (
  question: AccountQuestion | null,
  what: "sign-out" | "coverage",
  { accountId }: AccountVm,
) => question?.what === what && question.accountId === accountId;

/** One dialog for each account, as the menu's rows had them: no question can pass from one account to another. */
export function AccountDialogs() {
  const accounts = useAccountsStore((s) => s.accounts);
  const question = useAccountQuestion();
  const settingsOpen = useSettingsOpen();
  useEffect(followAccounts, []);
  useEffect(followPresses, []);
  return (
    <>
      <SettingsDialog
        open={settingsOpen}
        onOpenChange={settingsUiStore.getState().setSettingsOpen}
      />
      {accounts.map((account) => (
        <SignOutDialog
          key={account.accountId}
          account={account}
          open={isOf(question, "sign-out", account)}
          onOpenChange={answered}
        />
      ))}
      {accounts.filter(isBeeperAccount).map((account) => (
        <BeeperCoverageDialog
          key={account.accountId}
          userId={account.userId}
          open={isOf(question, "coverage", account)}
          onOpenChange={answered}
        />
      ))}
      <AccountShareSheet open={question?.what === "share"} onOpenChange={answered} />
    </>
  );
}
