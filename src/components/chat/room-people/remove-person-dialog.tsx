/**
 * Removing somebody names them and asks first; only Remove here removes. A refusal keeps the dialog
 * open with Rust's sentence, and the list stays as the server has it.
 */
import { useEffect, useRef, useState } from "react";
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
import { logFailure } from "@/lib/failure";
import type { RoomPersonVm } from "@/lib/ipc/gen/RoomPersonVm";
import { roomPersonRemove } from "@/lib/ipc/messenger/rooms";
import { plain } from "@/lib/people/people";
import { syncErrorMessage } from "@/lib/stores/sync";
import { Address, calledOf } from "./who";

export const REMOVE_FAILED = "They were not removed.";

export function RemovePersonDialog({
  accountId,
  roomId,
  person,
  onClose,
  focusAfter,
}: {
  accountId: string;
  roomId: string;
  /** Who is asked about; the dialog is open while it is not null. */
  person: RoomPersonVm | null;
  onClose: (removed: boolean) => void;
  /** Put the focus back: on the button it came from, whose row is gone once they are `removed`. */
  focusAfter: (removed: boolean) => void;
}) {
  // The dialog fades out with the words it was opened with.
  const [asked, setAsked] = useState(person);
  const [removing, setRemoving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    if (person !== null) {
      setAsked(person);
      setError(null);
    }
  }, [person]);
  const who = person ?? asked;
  const gone = useRef(false);
  /** Set at once, where the state is a render late: a second press in the same tick does nothing. */
  const acting = useRef(false);

  const remove = async () => {
    if (person === null || acting.current) return;
    acting.current = true;
    setRemoving(true);
    setError(null);
    try {
      await roomPersonRemove(accountId, roomId, person.userId);
      gone.current = true;
      onClose(true);
    } catch (raw) {
      logFailure("roomPeople.remove")(raw);
      setError(plain(syncErrorMessage(raw, REMOVE_FAILED)));
    } finally {
      acting.current = false;
      setRemoving(false);
    }
  };

  return (
    <AlertDialog
      open={person !== null}
      onOpenChange={(next) => {
        if (!next && !removing) onClose(false);
      }}
    >
      <AlertDialogContent
        onCloseAutoFocus={(event) => {
          event.preventDefault();
          focusAfter(gone.current);
          gone.current = false;
        }}
      >
        <AlertDialogHeader>
          <AlertDialogTitle className="break-words">
            {who?.invited ? "Take back the invitation of " : "Remove "}
            <bdi>{who && calledOf(who)}</bdi>?
          </AlertDialogTitle>
          <AlertDialogDescription className="break-words">
            <Address>{who?.userId ?? ""}</Address>
            {who?.invited
              ? " will no longer be invited to this room."
              : " will leave this room and stop receiving its messages."}
          </AlertDialogDescription>
        </AlertDialogHeader>
        {error !== null && (
          <p role="alert" className="break-words text-destructive text-sm">
            {error}
          </p>
        )}
        <AlertDialogFooter>
          <AlertDialogCancel disabled={removing}>Cancel</AlertDialogCancel>
          <AlertDialogAction
            variant="destructive"
            aria-disabled={removing}
            onClick={(event) => {
              event.preventDefault();
              void remove();
            }}
          >
            {removing ? "Removing…" : who?.invited ? "Take back" : "Remove"}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
