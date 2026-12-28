/**
 * What is left on an iPhone of the files a person picked. keeper deletes a copy by itself only when a
 * drive is sure to have the same content; the rest is named here, and goes when the person says so.
 * Rust words it, says of each whether it knows a second copy, and looks again before anything goes.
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
import { Button } from "@/components/ui/button";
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
  // Apart from what it asks, which is still read while it closes.
  const [asking, setAsking] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [done, setDone] = useState(false);
  // A tapped button does not take the focus in every webview, so what asked is kept.
  const opener = useRef<HTMLElement | null>(null);
  const summary = useRef<HTMLElement>(null);
  const all = useRef<HTMLDivElement>(null);
  const ask = (what: PickedAskVm | null, by: HTMLElement) => {
    opener.current = by;
    setAsked(what);
    setAsking(true);
  };
  useEffect(() => {
    if (!open) return;
    let live = true;
    pickedLeft(true).then((vm) => {
      if (live) setLeft(vm);
    }, logLeft);
    return () => {
      live = false;
    };
  }, [open]);
  // While keeper looks, whoever set it to work, what it found is asked for again.
  useEffect(() => {
    if (!open || !left?.looking) return;
    let live = true;
    const timer = setTimeout(() => {
      pickedLeft(false).then(
        (vm) => {
          if (live) setLeft({ ...vm, said: left.said });
        },
        (raw: unknown) => {
          logLeft(raw);
          // A new one, so that it is asked again.
          if (live) setLeft({ ...left });
        },
      );
    }, LOOK_AGAIN_MS);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [open, left]);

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
      setAsking(false);
    }
  }

  if (left === null || (left.sentence === null && left.said === null && !done)) return null;
  return (
    <div
      ref={all}
      tabIndex={-1}
      className="flex min-w-0 flex-col gap-1 text-muted-foreground outline-none"
    >
      {left.sentence !== null && <p>{left.sentence}</p>}
      {/* Always there, so that what comes of a delete is heard. */}
      <p role="status" aria-live="polite">
        {left.looking ? "keeper is looking for second copies in your drives…" : done && "Deleted."}
      </p>
      {left.said !== null && (
        <p role="alert" className="text-destructive [overflow-wrap:anywhere]">
          {left.said}
        </p>
      )}
      {left.files.length > 0 && (
        <details>
          <summary ref={summary} className="min-h-11 content-center">
            Show them
          </summary>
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
                    onClick={(event) => ask(file.ask, event.currentTarget)}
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
              onClick={(event) => ask(left.all, event.currentTarget)}
            >
              {left.all.label}
            </Button>
          )}
        </details>
      )}
      <AlertDialog
        open={asking}
        onOpenChange={(next) => {
          // Under way it cannot be taken back.
          if (!next && !deleting) setAsking(false);
        }}
      >
        <AlertDialogContent
          onCloseAutoFocus={(event) => {
            // What asked went with its copy: then the list has the focus, or what is said once there is
            // none.
            const by = opener.current?.isConnected ? opener.current : null;
            const back = by ?? summary.current ?? all.current;
            if (back === null) return;
            event.preventDefault();
            back.focus();
          }}
        >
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
              disabled={deleting || !asking}
              onClick={(event) => {
                // Kept open until it is done.
                event.preventDefault();
                // Still there as it closes, and then it asks no more.
                if (asking && asked !== null) void confirm(asked);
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
