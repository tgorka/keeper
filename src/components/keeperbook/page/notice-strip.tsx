import type { Ref } from "react";
import { Button } from "@/components/ui/button";
import { Lamp } from "@/components/ui/lamp";
import { cn } from "@/lib/utils";
import { ACTION_WORDS, type Notice, type NoticeAction } from "./save-state";

/** What stands at the edges of the page, and is kept clear. */
export interface Clear {
  readonly header: boolean;
  /** Where zoom stands: at the foot, or above a bar that lies there. */
  readonly zoom: "foot" | "above" | false;
  /** Where the writing bar stands on the page; `null` for outside of it. */
  readonly rail: "left" | "right" | "bottom" | null;
}

/** What has to be known before the page can be left. It takes no stroke and stops no pen. */
export function NoticeStrip({
  tone,
  words,
  actions,
  atTop,
  clear,
  busy,
  writing,
  onAction,
  ref,
}: {
  /** What there is to say at this moment. */
  readonly tone: Notice["tone"] | null;
  readonly words: string;
  /** Its buttons; those of an older notice for as long as one of them is held down. */
  readonly actions: readonly NoticeAction[];
  /** The words being written are at the bottom, so the notice goes to the other edge. */
  readonly atTop: boolean;
  readonly clear: Clear;
  /** What was asked for and has not ended: it is not asked for twice. Everything else can be. */
  readonly busy: ReadonlySet<NoticeAction>;
  /** The pen is down: a palm on a button presses nothing. */
  readonly writing: boolean;
  onAction(action: NoticeAction): void;
  readonly ref?: Ref<HTMLDivElement>;
}) {
  return (
    <div
      ref={ref}
      role={tone === "fault" ? "alert" : "status"}
      className={cn(
        // Only its buttons take a press: a stroke may begin on its words.
        "pointer-events-none absolute z-20 flex flex-wrap items-center gap-x-3 gap-y-1 rounded-xl border border-border bg-card px-3 py-[3px] text-sm",
        atTop
          ? clear.header
            ? "top-[calc(64px+var(--safe-top))]"
            : "top-[calc(12px+var(--safe-top))]"
          : clear.zoom === "above"
            ? "bottom-[calc(132px+var(--safe-bottom))]"
            : clear.zoom || clear.rail === "bottom"
              ? "bottom-[calc(76px+var(--safe-bottom))]"
              : "bottom-[calc(12px+var(--safe-bottom))]",
        clear.rail === "left"
          ? "left-[calc(76px+var(--safe-left))]"
          : "left-[calc(12px+var(--safe-left))]",
        clear.rail === "right"
          ? "right-[calc(76px+var(--safe-right))]"
          : "right-[calc(12px+var(--safe-right))]",
      )}
    >
      <Lamp
        state={tone === "fault" ? "fault" : tone === null ? "live" : "idle"}
        label={null}
        className={tone === "warning" ? "text-held" : undefined}
      />
      <p className="min-w-40 grow basis-0 py-2">{words}</p>
      <div
        data-keeperbook-chrome=""
        data-keeperbook-stays=""
        className={cn("flex flex-wrap gap-1", !writing && "pointer-events-auto")}
      >
        {actions.map((action) => (
          <Button
            key={action}
            type="button"
            variant="outline"
            className="h-11 px-4"
            disabled={busy.has(action)}
            // Writing goes on where it was: a press here takes no caret and closes no keyboard under the finger.
            onMouseDown={(event) => event.preventDefault()}
            onClick={() => onAction(action)}
          >
            {ACTION_WORDS[action]}
          </Button>
        ))}
      </div>
    </div>
  );
}
