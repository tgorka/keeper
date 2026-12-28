/** The question before something is deleted that others lose too, or that nothing brings back (D-125). */
import { type ReactNode, useEffect, useId, useRef } from "react";
import { Button } from "@/components/ui/button";
import { resting } from "./gate";
import { isHere } from "./list-place";

export function AskFirst({
  question,
  children,
  busy,
  failed,
  onCancel,
  onDelete,
}: {
  question: ReactNode;
  /** What is lost by it. */
  children: ReactNode;
  busy: boolean;
  failed: string | null;
  onCancel: () => void;
  onDelete: () => void;
}) {
  const cancel = useRef<HTMLButtonElement>(null);
  const id = useId();
  // Not from a person who went elsewhere while it was found out that this has to be asked.
  useEffect(() => {
    const list = cancel.current?.closest<HTMLElement>("[data-saved-list]") ?? null;
    if (isHere(list)) cancel.current?.focus();
  }, []);
  return (
    <fieldset
      aria-labelledby={`${id}-question`}
      className="flex min-w-0 flex-col gap-2 px-2 pt-1 pb-3 text-sm"
    >
      <p id={`${id}-question`} className="min-w-0 break-words font-medium">
        {question}
      </p>
      <p id={`${id}-loss`} className="min-w-0 break-words text-muted-foreground">
        {children}
      </p>
      {failed !== null && (
        <p role="alert" className="font-medium text-destructive">
          {failed}
        </p>
      )}
      <div className="flex flex-wrap gap-2">
        <Button
          ref={cancel}
          type="button"
          variant="outline"
          size="sm"
          aria-describedby={`${id}-question ${id}-loss`}
          {...resting(busy)}
          onClick={() => !busy && onCancel()}
        >
          Cancel
        </Button>
        <Button
          type="button"
          variant="destructive"
          size="sm"
          {...resting(busy)}
          aria-busy={busy}
          onClick={() => !busy && onDelete()}
        >
          Delete
        </Button>
      </div>
    </fieldset>
  );
}
