/** The new name of a saved state (D-125): the one field, committed by Enter. */
import { type FormEvent, useEffect, useId, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { isAName } from "@/lib/stores/a2ui/state-acts";
import { resting } from "./gate";

export function RenameForm({
  name,
  busy,
  failed,
  onCancel,
  onRename,
}: {
  name: string;
  busy: boolean;
  failed: string | null;
  onCancel: () => void;
  onRename: (name: string) => void;
}) {
  const [next, setNext] = useState(name);
  const field = useRef<HTMLInputElement>(null);
  const id = useId();
  useEffect(() => {
    field.current?.focus();
    field.current?.select();
  }, []);
  const onSubmit = (event: FormEvent) => {
    event.preventDefault();
    if (!busy && isAName(next)) onRename(next);
  };
  return (
    <form
      aria-label="Rename this state"
      className="flex min-w-0 flex-col gap-2 px-2 pt-1 pb-3"
      onSubmit={onSubmit}
    >
      <Label htmlFor={`${id}-name`}>New name</Label>
      <Input
        ref={field}
        id={`${id}-name`}
        value={next}
        maxLength={60}
        readOnly={busy}
        aria-invalid={failed !== null}
        aria-describedby={failed === null ? undefined : `${id}-failed`}
        onChange={(event) => setNext(event.target.value)}
      />
      {failed !== null && (
        <p id={`${id}-failed`} role="alert" className="text-sm font-medium text-destructive">
          {failed}
        </p>
      )}
      <div className="flex flex-wrap gap-2">
        <Button
          type="button"
          variant="outline"
          size="sm"
          {...resting(busy)}
          onClick={() => !busy && onCancel()}
        >
          Cancel
        </Button>
        <Button
          type="submit"
          size="sm"
          disabled={!isAName(next)}
          {...resting(busy)}
          aria-busy={busy}
        >
          Rename
        </Button>
      </div>
    </form>
  );
}
