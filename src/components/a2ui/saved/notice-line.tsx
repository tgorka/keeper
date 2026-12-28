/** What was just done with a panel's states, said once, with the way back where there is one (D-125). */
import { useState } from "react";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import { type Gate, HELD, resting } from "./gate";
import type { Notice } from "./panel-bar";

export type Say = (notice: Notice | null) => void;

export function NoticeLine({
  notice,
  gate,
  onUndone,
}: {
  notice: Notice | null;
  gate: Gate;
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
              {...resting(gate.busy)}
              aria-busy={undoing}
              onClick={() => {
                // It waits its turn: a press while something else runs begins nothing and takes nothing away.
                void gate
                  .alone(async () => {
                    setUndoing(true);
                    await undo().finally(() => setUndoing(false));
                  })
                  .then((end) => {
                    if (end !== HELD) onUndone?.();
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
