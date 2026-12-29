/** What was just done with a panel's states, said once, with the way back where there is one (D-125). */
import { useCallback, useLayoutEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { principalNow } from "@/lib/keeperbook/session/principal";
import { cn } from "@/lib/utils";
import { type Gate, HELD, resting } from "./gate";
import type { Notice } from "./panel-bar";
import { sayOver } from "./say";

export type Say = (notice: Notice | null) => void;

/**
 * The notice of a bar or a dialog, and how it is given one. Whatever a person did hears its end somewhere: an act
 * that ends after what it was done in is gone (`stands` no more) says it over the window, with its `Undo`.
 */
export function useNotice(stands = true): readonly [Notice | null, Say] {
  const [notice, setNotice] = useState<Notice | null>(null);
  const who = useRef(principalNow());
  const there = useRef(false);
  useLayoutEffect(() => {
    there.current = stands;
    return () => {
      there.current = false;
    };
  }, [stands]);
  const say = useCallback<Say>((next) => {
    // Never escalate a prior person's late notice to a window toast after a principal switch.
    if (principalNow() !== who.current) return;
    if (there.current) setNotice(next);
    else if (next !== null) void sayOver(next);
  }, []);
  return [notice, say];
}

export function NoticeLine({
  notice,
  gate,
  onUndone,
  barInstance,
}: {
  notice: Notice | null;
  gate: Gate;
  /** After the way back was gone, whatever came of it. */
  onUndone?: () => void;
  /** Identifies the enclosing `PanelBar` instance for focus retention across principal switches. */
  barInstance?: string;
}) {
  const [undoing, setUndoing] = useState(false);
  const undo = notice?.undo;
  return (
    <div
      role="status"
      data-panel-bar-instance={barInstance}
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
