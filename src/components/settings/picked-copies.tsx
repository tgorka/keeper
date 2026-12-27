/**
 * What is left on an iPhone of the files a person picked. keeper deletes a copy by itself only when a
 * drive is sure to have the same content; the rest is named here, and goes when the person says so.
 * Rust words it, says of each whether it knows a second copy, and looks again before anything goes.
 */
import { useEffect, useState } from "react";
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
import { logFailure } from "@/lib/failure";
import { pickedDelete, pickedLeft } from "@/lib/ipc/client";
import type { PickedAskVm } from "@/lib/ipc/gen/PickedAskVm";
import type { PickedLeftVm } from "@/lib/ipc/gen/PickedLeftVm";
import { syncErrorMessage } from "@/lib/stores/sync";

const logLeft = logFailure("settings.pickedLeft");

export function PickedCopies({ open }: { open: boolean }) {
  const [left, setLeft] = useState<PickedLeftVm | null>(null);
  const [asked, setAsked] = useState<PickedAskVm | null>(null);
  const [deleting, setDeleting] = useState(false);
  useEffect(() => {
    if (!open) return;
    let live = true;
    pickedLeft().then((vm) => {
      if (live) setLeft(vm);
    }, logLeft);
    return () => {
      live = false;
    };
  }, [open]);

  async function confirm({ ids, known }: PickedAskVm) {
    setDeleting(true);
    try {
      setLeft(await pickedDelete(ids, known));
    } catch (raw: unknown) {
      logFailure("settings.pickedDelete")(raw);
      const said = syncErrorMessage(raw, "keeper could not delete this.");
      setLeft((was) => (was === null ? null : { ...was, said }));
    } finally {
      setDeleting(false);
      setAsked(null);
    }
  }

  if (left === null || (left.sentence === null && left.said === null)) return null;
  return (
    <div className="flex min-w-0 flex-col gap-1 text-muted-foreground">
      {left.sentence !== null && <p>{left.sentence}</p>}
      {left.said !== null && (
        <p role="alert" className="text-destructive">
          {left.said}
        </p>
      )}
      {left.files.length > 0 && (
        <details>
          <summary className="min-h-11 content-center">Show them</summary>
          <ul className="flex flex-col gap-1">
            {left.files.map((file) => (
              <li
                key={file.ask?.ids[0] ?? file.text}
                className="flex min-w-0 flex-wrap items-center justify-between gap-2"
              >
                <span className="min-w-0 break-words">{file.text}</span>
                {file.ask !== null && (
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    className="min-h-11"
                    aria-label={file.ask.label}
                    onClick={() => setAsked(file.ask)}
                  >
                    Delete
                  </Button>
                )}
              </li>
            ))}
          </ul>
          {left.all !== null && (
            <Button
              type="button"
              variant="outline"
              size="sm"
              className="mt-2 min-h-11"
              onClick={() => setAsked(left.all)}
            >
              {left.all.label}
            </Button>
          )}
        </details>
      )}
      <AlertDialog
        open={asked !== null}
        onOpenChange={(next) => {
          // Under way it cannot be taken back.
          if (!next && !deleting) setAsked(null);
        }}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{asked?.question}</AlertDialogTitle>
            <AlertDialogDescription>{asked?.says}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={deleting}>Cancel</AlertDialogCancel>
            <AlertDialogAction
              variant="destructive"
              disabled={deleting}
              onClick={(event) => {
                // Kept open until it is done.
                event.preventDefault();
                if (asked !== null) void confirm(asked);
              }}
            >
              {deleting ? "Deleting…" : "Delete"}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}
