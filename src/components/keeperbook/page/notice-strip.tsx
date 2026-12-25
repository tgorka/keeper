import { Button } from "@/components/ui/button";
import { Lamp } from "@/components/ui/lamp";
import { cn } from "@/lib/utils";
import { ACTION_WORDS, type Notice, type NoticeAction } from "./save-state";

/** What has to be known before the page can be left. It takes no stroke and stops no pen. */
export function NoticeStrip({
  notice,
  atTop,
  board,
  railSide,
  busy,
  onAction,
}: {
  readonly notice: Notice;
  /** The words being written are at the bottom, so the notice goes to the other edge. */
  readonly atTop: boolean;
  readonly board: boolean;
  readonly railSide: "left" | "right";
  readonly busy: boolean;
  onAction(action: NoticeAction): void;
}) {
  return (
    <div
      role={notice.tone === "fault" ? "alert" : "status"}
      data-keeperbook-chrome=""
      className={cn(
        "absolute z-20 flex flex-wrap items-center gap-x-3 gap-y-1 rounded-xl border border-border bg-card px-3 py-[3px] text-sm",
        atTop
          ? board
            ? "top-[calc(12px+var(--safe-top))]"
            : "top-[calc(64px+var(--safe-top))]"
          : board
            ? "bottom-[calc(12px+var(--safe-bottom))]"
            : "bottom-[calc(76px+var(--safe-bottom))]",
        // Clear of the rail on its side.
        railSide === "left"
          ? "right-[calc(12px+var(--safe-right))] left-[calc(76px+var(--safe-left))]"
          : "right-[calc(76px+var(--safe-right))] left-[calc(12px+var(--safe-left))]",
      )}
    >
      <Lamp
        state={notice.tone === "fault" ? "fault" : "idle"}
        label={null}
        className={notice.tone === "fault" ? undefined : "text-held"}
      />
      <p className="min-w-40 grow basis-0 py-2">{notice.words}</p>
      <div className="flex flex-wrap gap-1">
        {notice.actions.map((action) => (
          <Button
            key={action}
            type="button"
            variant="outline"
            className="h-11 px-4"
            disabled={busy}
            onClick={() => onAction(action)}
          >
            {ACTION_WORDS[action]}
          </Button>
        ))}
      </div>
    </div>
  );
}
