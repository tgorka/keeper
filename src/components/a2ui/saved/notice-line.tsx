/** What was just done with a panel's states, said once, with the way back where there is one (D-125). */
import { useState } from "react";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import type { Notice } from "./panel-bar";

export type Say = (notice: Notice | null) => void;

export function NoticeLine({
  notice,
  onUndone,
}: {
  notice: Notice | null;
  /** After the way back was gone, whatever came of it. */
  onUndone?: () => void;
}) {
  const [undoing, setUndoing] = useState(false);
  const undo = notice?.undo;
  return (
    <div
      role="status"
      className={cn(
        "flex shrink-0 flex-wrap items-center gap-2 px-3 text-sm",
        notice !== null && "border-b border-border py-1.5",
      )}
    >
      {notice !== null && (
        <>
          <span className="min-w-0 flex-1 break-words">{notice.text}</span>
          {undo !== undefined && (
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={undoing}
              aria-busy={undoing}
              onClick={() => {
                setUndoing(true);
                void undo().finally(() => {
                  setUndoing(false);
                  onUndone?.();
                });
              }}
            >
              {notice.undoLabel ?? "Undo restore"}
            </Button>
          )}
        </>
      )}
    </div>
  );
}
