import { useState } from "react";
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
import type { PageEntry } from "@/lib/keeperbook/shelf";
import { refusal, trashDetail, trashQuestion } from "./words";

/** Asks before a page goes to the trash; only the answer here moves it. */
export function TrashDialog({
  page,
  remove,
  onClose,
  returnFocus,
}: {
  readonly page: PageEntry;
  readonly remove: (page: PageEntry) => Promise<void>;
  readonly onClose: () => void;
  readonly returnFocus: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function confirm() {
    setBusy(true);
    setError(null);
    try {
      await remove(page);
      onClose();
    } catch (raw) {
      setBusy(false);
      setError(refusal("keeperbook.trash", "Couldn’t move the page to the trash.", raw));
    }
  }

  return (
    <AlertDialog open onOpenChange={(open) => !open && !busy && onClose()}>
      <AlertDialogContent
        onCloseAutoFocus={(event) => {
          event.preventDefault();
          returnFocus();
        }}
      >
        <AlertDialogHeader>
          <AlertDialogTitle>{trashQuestion(page.title)}</AlertDialogTitle>
          <AlertDialogDescription>{trashDetail(page.drive)}</AlertDialogDescription>
        </AlertDialogHeader>
        {error !== null && (
          <p role="alert" className="text-destructive text-sm">
            {error}
          </p>
        )}
        <AlertDialogFooter>
          <AlertDialogCancel className="h-11" disabled={busy}>
            Cancel
          </AlertDialogCancel>
          <AlertDialogAction
            variant="destructive"
            className="h-11"
            disabled={busy}
            onClick={(event) => {
              event.preventDefault();
              void confirm();
            }}
          >
            Move to trash
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
