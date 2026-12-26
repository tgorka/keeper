/**
 * keeper lost its access to T3 Code while a conversation is on screen. T3's page stays, for what was typed
 * there is in it and it says nothing of this itself: keeper's own line does, with the one thing to do.
 */
import { Button } from "@/components/ui/button";
import { useCompanion } from "@/lib/stores/companion";
import { useCompanionInside } from "@/lib/stores/companion-inside";
import { cn } from "@/lib/utils";
import { toCompanionSettings } from "./settings-door";

export function AccessLost({ className }: { className?: string }) {
  const status = useCompanion((s) => s.status);
  const inClient = useCompanionInside((s) => s.vm.state === "ready" && s.vm.place === "inside");
  const lost = status?.reason === "revoked" || status?.reason === "not_connected";
  // Without the client in sight, what stands in its place says this.
  if (!lost || !inClient) return null;
  return (
    <div role="status" className={cn("flex flex-wrap items-center gap-2 text-sm", className)}>
      <p className="min-w-0 flex-1 basis-40 [overflow-wrap:anywhere]">{status.sentence}</p>
      <Button type="button" size="sm" onClick={toCompanionSettings}>
        Open Companion settings
      </Button>
    </div>
  );
}
