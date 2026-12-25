import { X } from "lucide-react";
import { type FormEvent, useId, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { NAME_MISSING, refusal } from "./words";

/** What a name is asked for. */
export interface NameRequest {
  /** "Rename page", "New notebook". */
  readonly heading: string;
  readonly initial: string;
  /** Sentence for a refusal the shelf gives no words for. */
  readonly fallback: string;
  /** Rejects with a `ShelfFailure`; the draft stays then. */
  readonly submit: (name: string) => Promise<void>;
}

/** One field, Name, and Done. A name that is refused stays in the field to be mended. */
export function NameDialog({
  request,
  onClose,
  returnFocus,
}: {
  readonly request: NameRequest;
  readonly onClose: () => void;
  readonly returnFocus: () => void;
}) {
  const id = useId();
  const field = useRef<HTMLInputElement>(null);
  const [name, setName] = useState(request.initial);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  async function done(event: FormEvent) {
    event.preventDefault();
    const wanted = name.trim();
    if (wanted === "") {
      setError(NAME_MISSING);
      field.current?.focus();
      return;
    }
    if (wanted === request.initial) {
      onClose();
      return;
    }
    setBusy(true);
    setError(null);
    try {
      await request.submit(wanted);
      onClose();
    } catch (raw) {
      setBusy(false);
      setError(refusal("keeperbook.name", request.fallback, raw));
      field.current?.focus();
    }
  }

  return (
    <Dialog open onOpenChange={(open) => !open && !busy && onClose()}>
      <DialogContent
        aria-describedby={undefined}
        showCloseButton={false}
        className="gap-2 p-4 sm:max-w-xs"
        onOpenAutoFocus={(event) => {
          event.preventDefault();
          field.current?.select();
        }}
        onCloseAutoFocus={(event) => {
          event.preventDefault();
          returnFocus();
        }}
      >
        <DialogHeader className="h-11 flex-row items-center justify-between">
          <DialogTitle>{request.heading}</DialogTitle>
          <DialogClose asChild>
            <Button variant="ghost" size="icon" className="-mr-2 size-11 rounded-sm" title="Close">
              <X aria-hidden="true" />
              <span className="sr-only">Close</span>
            </Button>
          </DialogClose>
        </DialogHeader>
        <form noValidate className="flex flex-col gap-3" onSubmit={(event) => void done(event)}>
          <label htmlFor={`${id}-name`} className="text-meta text-muted-foreground">
            Name
          </label>
          <Input
            ref={field}
            id={`${id}-name`}
            value={name}
            readOnly={busy}
            aria-invalid={error !== null}
            aria-describedby={error === null ? undefined : `${id}-error`}
            className="-mt-2 h-11 border-muted-foreground"
            onChange={(event) => {
              setName(event.target.value);
              setError(null);
            }}
          />
          {error !== null && (
            <p id={`${id}-error`} role="alert" className="text-destructive text-sm">
              {error}
            </p>
          )}
          <Button
            type="submit"
            variant="secondary"
            className="h-11 rounded-sm border-0"
            disabled={busy}
          >
            Done
          </Button>
        </form>
      </DialogContent>
    </Dialog>
  );
}
