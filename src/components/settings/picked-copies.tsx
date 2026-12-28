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
import { useReturnFocus } from "@/hooks/use-return-focus";
import { logFailure } from "@/lib/failure";
import { pickedDelete, pickedLeft } from "@/lib/ipc/client";
import type { PickedAskVm } from "@/lib/ipc/gen/PickedAskVm";
import type { PickedLeftVm } from "@/lib/ipc/gen/PickedLeftVm";
import { syncErrorMessage } from "@/lib/stores/sync";

const logLeft = logFailure("settings.pickedLeft");
/** How soon it is asked whether keeper is done looking through the drives. */
const LOOK_AGAIN_MS = 2_000;

export function PickedCopies({ open }: { open: boolean }) {
  const [left, setLeft] = useState<PickedLeftVm | null>(null);
  const [asked, setAsked] = useState<PickedAskVm | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [done, setDone] = useState(false);
  const { onCloseAutoFocus } = useReturnFocus(asked !== null);
  useEffect(() => {
    if (!open) return;
    let live = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const read = (again: boolean) =>
      pickedLeft(again).then((vm) => {
        if (!live) return;
        setLeft(vm);
        if (vm.looking) timer = setTimeout(() => void read(false), LOOK_AGAIN_MS);
      }, logLeft);
    void read(true);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [open]);

  async function confirm({ ids, known }: PickedAskVm) {
    setDeleting(true);
    setDone(false);
    try {
      const vm = await pickedDelete(ids, known);
      setLeft(vm);
      setDone(vm.said === null);
    } catch (raw: unknown) {
      logFailure("settings.pickedDelete")(raw);
      const said = syncErrorMessage(raw, "keeper could not delete this.");
      setLeft((was) => (was === null ? null : { ...was, said }));
    } finally {
      setDeleting(false);
      setAsked(null);
    }
  }

  if (left === null || (left.sentence === null && left.said === null && !done)) return null;
  return (
    <div className="flex min-w-0 flex-col gap-1 text-muted-foreground">
      {left.sentence !== null && <p>{left.sentence}</p>}
      {/* Always there, so that what comes of a delete is heard. */}
      <p role="status">
        {left.looking ? "keeper is looking for second copies in your drives…" : done && "Deleted."}
      </p>
      {left.said !== null && (
        <p role="alert" className="text-destructive [overflow-wrap:anywhere]">
          {left.said}
        </p>
      )}
      {left.files.length > 0 && (
        <details>
          <summary className="min-h-11 content-center">Show them</summary>
          <ul className="flex flex-col gap-1">
            {left.files.map((file) => (
              <li
                key={file.id}
                className="flex min-w-0 flex-wrap items-center justify-between gap-2"
              >
                <span className="min-w-0 [overflow-wrap:anywhere]">{file.text}</span>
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
          {left.more !== null && <p>{left.more}</p>}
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
        <AlertDialogContent onCloseAutoFocus={onCloseAutoFocus}>
          <AlertDialogHeader>
            <AlertDialogTitle className="[overflow-wrap:anywhere]">
              {asked?.question}
            </AlertDialogTitle>
            <AlertDialogDescription className="[overflow-wrap:anywhere]">
              {asked?.says}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel className="min-h-11" disabled={deleting}>
              Cancel
            </AlertDialogCancel>
            <AlertDialogAction
              variant="destructive"
              className="min-h-11"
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
