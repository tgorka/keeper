/**
 * A save of which nobody knows the end (D-125): it was sent, and the answer did not come or was no answer. The
 * file may be on the drive, on its way, or nowhere. Nothing here says more than is known, only a press sends it
 * again, and whatever else the person does says that it may still arrive.
 *
 * Where they kept a state on this device since, that was their last word: the file is let be unless they say
 * otherwise.
 */
import type { Ref } from "react";
import { Button } from "@/components/ui/button";
import type { OpenSave } from "@/lib/stores/a2ui/saved-files";
import { apart } from "@/lib/stores/a2ui/saved-names";
import type { Waiting } from "@/lib/stores/a2ui/saves-on-their-way";

export const mayArrive = ({ name, place }: OpenSave): string =>
  `“${apart(name)}” may still arrive on ${place.label}.`;

export const notKnown = (open: OpenSave): string =>
  `keeper does not know whether “${apart(open.name)}” reached ${open.place.label}. The file may still arrive there.`;

/** Where a file is that is on its way. */
export function onItsWay({ name, place, proposed, queued, refused }: Waiting): string {
  const what = `“${apart(name)}”`;
  if (proposed) return `${what} waits for a yes on ${place.label}.`;
  if (refused !== null) {
    return `${what} waits on this device, for ${place.label} did not take it.${refused && ` ${refused}`}`;
  }
  if (queued) return `${what} waits on this device and goes to ${place.label} by itself.`;
  return `${what} is on its way to ${place.label}.`;
}

export function SaveOpen({
  open,
  kept,
  taken,
  why,
  failed,
  busy,
  heading,
  onSend,
  onKeep,
  onAnother,
  onLetBe,
}: {
  open: OpenSave;
  /** The person kept a state on this device since. */
  kept: boolean;
  /** Another file has its name on the drive: it cannot be sent again. */
  taken: boolean;
  /** Why keeper only looked for it at the last press. */
  why: string | null;
  /** Why it could not be kept on this device. */
  failed: string | null;
  busy: boolean;
  heading: Ref<HTMLHeadingElement>;
  onSend: () => void;
  onKeep: () => void;
  /** Goes on to the question of a new save. */
  onAnother: () => void;
  /** The same, and nobody asks about this one any more. */
  onLetBe: () => void;
}) {
  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex min-h-0 flex-1 flex-col gap-2 overflow-y-auto p-3">
        <h3 ref={heading} tabIndex={-1} className="min-w-0 break-words text-title outline-none">
          Did “{apart(open.name)}” reach {open.place.label}?
        </h3>
        <p role="alert" className="min-w-0 break-words text-sm">
          {notKnown(open)}
        </p>
        {why !== null && <p className="min-w-0 break-words text-sm text-muted-foreground">{why}</p>}
        {taken && (
          <p className="min-w-0 break-words text-sm">
            Another file has this name on {open.place.label}, so it cannot be sent again.{" "}
            {!kept && "Save another instead."}
          </p>
        )}
        {(kept || !taken) && (
          <p className="text-sm text-muted-foreground">
            {kept
              ? "You kept a state of this panel on this device since."
              : "It is sent under the same name, so that it is not there twice."}
          </p>
        )}
      </div>
      <footer className="flex shrink-0 flex-col gap-2 border-t border-border p-3">
        {failed !== null && (
          <p role="alert" className="text-sm font-medium text-destructive">
            {failed}
          </p>
        )}
        <div className="flex flex-wrap justify-end gap-2">
          {kept ? (
            <>
              {!taken && (
                <Button
                  type="button"
                  variant="outline"
                  disabled={busy}
                  aria-busy={busy}
                  onClick={onSend}
                >
                  Send again
                </Button>
              )}
              <Button type="button" disabled={busy} onClick={onLetBe}>
                Let it be
              </Button>
            </>
          ) : (
            <>
              {!taken && (
                <Button type="button" variant="outline" disabled={busy} onClick={onAnother}>
                  Save another
                </Button>
              )}
              <Button type="button" variant="outline" disabled={busy} onClick={onKeep}>
                Keep on this device
              </Button>
              {taken ? (
                <Button type="button" disabled={busy} onClick={onAnother}>
                  Save another
                </Button>
              ) : (
                <Button type="button" disabled={busy} aria-busy={busy} onClick={onSend}>
                  Send again
                </Button>
              )}
            </>
          )}
        </div>
      </footer>
    </div>
  );
}
