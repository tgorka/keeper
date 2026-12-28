/**
 * A save of which nobody knows the end (D-125): it was sent, and the answer did not come or was no answer. The
 * file may be on the drive, may wait on this device, or may be nowhere. Nothing here says more than is known,
 * and whatever the person does next says that it may still arrive.
 */
import type { Ref } from "react";
import { Button } from "@/components/ui/button";
import type { OpenSave } from "@/lib/stores/a2ui/saved-files";
import { apart } from "@/lib/stores/a2ui/saved-names";

export const mayArrive = ({ name, place }: OpenSave): string =>
  `“${apart(name)}” may still arrive on ${place.label}.`;

export const notKnown = (open: OpenSave): string =>
  `keeper does not know whether “${apart(open.name)}” reached ${open.place.label}. The file may still arrive there.`;

export function SaveOpen({
  open,
  why,
  failed,
  busy,
  heading,
  onAsk,
  onKeep,
  onAnother,
  onClose,
}: {
  open: OpenSave;
  /** Why keeper only looked for it. */
  why: string | null;
  /** Why it could not be kept on this device. */
  failed: string | null;
  busy: boolean;
  heading: Ref<HTMLHeadingElement>;
  onAsk: () => void;
  onKeep: () => void;
  /** Goes on to the question of a new save. */
  onAnother: () => void;
  onClose: () => void;
}) {
  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex min-h-0 flex-1 flex-col gap-2 overflow-y-auto p-3">
        <h3 ref={heading} tabIndex={-1} className="text-title outline-none">
          This state may be saved
        </h3>
        <p role="alert" className="min-w-0 break-words text-sm">
          {notKnown(open)}
        </p>
        {why !== null && <p className="min-w-0 break-words text-sm text-muted-foreground">{why}</p>}
        <p className="text-sm text-muted-foreground">
          Ask again before you save another, so that you do not get it twice.
        </p>
      </div>
      <footer className="flex shrink-0 flex-col gap-2 border-t border-border p-3">
        {failed !== null && (
          <p role="alert" className="text-sm font-medium text-destructive">
            {failed}
          </p>
        )}
        <div className="flex flex-wrap justify-end gap-2">
          <Button type="button" variant="ghost" disabled={busy} onClick={onClose}>
            Close
          </Button>
          <Button type="button" variant="outline" disabled={busy} onClick={onAnother}>
            Save another
          </Button>
          <Button type="button" variant="outline" disabled={busy} onClick={onKeep}>
            Keep on this device
          </Button>
          <Button type="button" disabled={busy} aria-busy={busy} onClick={onAsk}>
            Ask again
          </Button>
        </div>
      </footer>
    </div>
  );
}
