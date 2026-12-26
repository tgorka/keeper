/** What was done with a conversation, with its way back, or why it was not: in a line of its own. */
import { X } from "lucide-react";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import { type Notice, notice as say } from "./acts";

export function NoticeLine({ notice, className }: { notice: Notice; className?: string }) {
  const { text, refused, undo } = notice;
  return (
    <div
      role={refused ? "alert" : "status"}
      className={cn(
        "flex shrink-0 items-center gap-2 border-border bg-card px-3 py-1.5 text-xs",
        refused && "text-destructive",
        className,
      )}
    >
      <span className="line-clamp-4 min-w-0 flex-1 [overflow-wrap:anywhere] [unicode-bidi:plaintext]">
        {text}
      </span>
      {undo !== undefined && (
        <Button
          type="button"
          size="xs"
          variant="outline"
          title="Undo (Ctrl Z)"
          aria-keyshortcuts="Control+Z"
          onClick={undo}
        >
          Undo
        </Button>
      )}
      {refused && (
        <Button
          type="button"
          size="icon-xs"
          variant="ghost"
          aria-label="Dismiss"
          title="Dismiss"
          onClick={() => say(null)}
        >
          <X aria-hidden="true" />
        </Button>
      )}
    </div>
  );
}
