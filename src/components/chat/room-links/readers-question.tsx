/**
 * Who reads the drive, before a room or a person is written into a session's README there (D-52): their
 * names, that a README is an ordinary file, and the person's yes. In keeper's main window alone, over
 * whatever asked; what is asked, and when, `src/lib/people/readers.ts` says.
 */
import { useEffect, useState } from "react";
import { useStore } from "zustand";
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
import { driveName, readerNames } from "@/lib/drive-words";
import { plain } from "@/lib/people/people";
import { hostReaders, type ReadersQuestion as Question, readersStore } from "@/lib/people/readers";
import { asWritten } from "@/lib/people/sessions";

/** What the README will say once it is written, before the address or the path itself. */
const HOLDS = {
  rooms: "The session's README will hold the room's address, which names the server it is on:",
  people: "The session's README will hold the path of their note:",
};
const IS_A_FILE =
  "The README is an ordinary file there: they, and every agent of theirs, can read it.";
const UNKNOWN_READS =
  "The README is an ordinary file there: whoever can read the drive can read it, agents too.";

export function ReadersQuestion() {
  const question = useStore(readersStore, (s) => s.question);
  // The dialog fades out with the words it was opened with.
  const [shown, setShown] = useState<Question | null>(question);
  useEffect(hostReaders, []);
  useEffect(() => {
    if (question !== null) setShown(question);
  }, [question]);
  const about = question ?? shown;
  if (about === null) return null;
  const { key, entry, session, drive, domain, readers, moved } = about;
  const where = plain(driveName({ name: drive, domain }));
  const what = key === "rooms" ? "room" : "person";
  const names = readers && plain(readerNames(readers));
  return (
    <AlertDialog
      open={question !== null}
      onOpenChange={(next) => {
        if (!next) question?.answer(false);
      }}
    >
      <AlertDialogContent className="[overflow-wrap:anywhere]">
        <AlertDialogHeader>
          <AlertDialogTitle>{`Add this ${what} to “${plain(session)}”?`}</AlertDialogTitle>
          <AlertDialogDescription asChild>
            <div className="flex min-w-0 flex-col gap-2">
              {moved && <p>{`Who can read ${where} changed just now.`}</p>}
              <p className="font-medium text-foreground">
                {names === null
                  ? `keeper could not read who can read ${where}.`
                  : `Who can read ${where}: ${names}.`}
              </p>
              <p>{names === null ? UNKNOWN_READS : IS_A_FILE}</p>
              <p>
                {HOLDS[key]} <span className="font-mono text-xs">{asWritten(entry)}</span>
              </p>
            </div>
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>Cancel</AlertDialogCancel>
          <AlertDialogAction onClick={() => question?.answer(true)}>
            {names === null ? `Add the ${what} anyway` : `Add the ${what}`}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
