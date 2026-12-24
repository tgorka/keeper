/**
 * Quiet keeper-owned sign for `window.show` (CV/AD-7, C3-REQ-08):
 * - Marks what an agent showed with keeper's own label for the caller (never caller-supplied text).
 * - Offers a single Back press that restores the person's place, selection and drafts.
 * - When the foreground rate limit was reached or somebody is typing, waits quietly with a sign
 *   (Show / Dismiss) and never steals keyboard focus.
 */
import { ArrowLeft, X } from "lucide-react";
import { useStore } from "zustand";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  agentShowByBadge,
  agentShowByLabel,
  agentShowStore,
  agentShowSummary,
} from "@/lib/links/agent-show";

export function AgentShowBanner() {
  const waiting = useStore(agentShowStore, (s) => s.waiting);
  const active = useStore(agentShowStore, (s) => s.active);
  const returnTo = useStore(agentShowStore, (s) => s.returnTo);

  if (waiting !== null) {
    return (
      <div
        role="status"
        aria-live="polite"
        data-testid="agent-show-waiting"
        className="flex shrink-0 items-center gap-2 border-b border-border bg-muted/60 px-3 py-1.5 text-xs text-foreground"
      >
        <Badge variant="outline" className="shrink-0">
          {agentShowByBadge(waiting.by)}
        </Badge>
        <span className="min-w-0 truncate">Wants to show {agentShowSummary(waiting)}</span>
        <div className="ml-auto flex shrink-0 items-center gap-1">
          <Button
            type="button"
            variant="secondary"
            size="sm"
            className="h-6 px-2 text-xs"
            onClick={() => agentShowStore.getState().apply(waiting)}
          >
            Show
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className="h-6 w-6 p-0"
            aria-label="Dismiss agent request"
            onClick={() => agentShowStore.getState().dismissWaiting()}
          >
            <X className="size-3.5" aria-hidden />
          </Button>
        </div>
      </div>
    );
  }

  if (active === null) {
    return null;
  }

  return (
    <section
      aria-label="Shown by an agent"
      data-testid="agent-show-active"
      className="flex shrink-0 items-center gap-2 border-b border-border bg-muted/40 px-3 py-1.5 text-xs text-foreground"
    >
      <Badge variant="outline" className="shrink-0">
        {agentShowByBadge(active.by)}
      </Badge>
      <span className="min-w-0 truncate">Shown by {agentShowByLabel(active.by)}</span>
      <div className="ml-auto flex shrink-0 items-center gap-1">
        {returnTo !== null && (
          <Button
            type="button"
            variant="secondary"
            size="sm"
            className="h-6 gap-1 px-2 text-xs"
            onClick={() => agentShowStore.getState().goBack()}
          >
            <ArrowLeft className="size-3.5" aria-hidden />
            Back
          </Button>
        )}
        <Button
          type="button"
          variant="ghost"
          size="sm"
          className="h-6 w-6 p-0"
          aria-label="Dismiss agent notice"
          onClick={() => agentShowStore.getState().dismissActive()}
        >
          <X className="size-3.5" aria-hidden />
        </Button>
      </div>
    </section>
  );
}
