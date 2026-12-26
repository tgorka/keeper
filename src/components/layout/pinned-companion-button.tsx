/**
 * Main-window one-press button for the device's pinned companion conversation
 * (Story 2.3, C2-REQ-07, C2-REQ-08).
 *
 * Renders the setting's own label — never a hardcoded name — in the desktop
 * sidebar (both expanded and folded rail). Absent when nothing is pinned.
 * On refusal (unpaired link, asleep machine, companion off/down), shows the
 * refusal sentence in a toast so the person knows what to do.
 */
import { Pin } from "lucide-react";
import { type ReactNode, useState } from "react";
import { toast } from "sonner";
import { FOLD_STRIP } from "@/components/layout/fold-strip";
import { Button } from "@/components/ui/button";
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuTrigger,
} from "@/components/ui/context-menu";
import { IconHint } from "@/components/ui/tooltip";
import { type CompanionWhere, PLACE_WORDS, useOtherPlaces } from "@/lib/stores/companion-inside";
import { openPinnedConversation, usePinnedCompanion } from "@/lib/stores/pinned-companion";

export function PinnedCompanionButton({ collapsed }: { collapsed: boolean }) {
  const pinned = usePinnedCompanion((s) => s.pinned);
  const [opening, setOpening] = useState(false);
  const others = useOtherPlaces();

  if (pinned === null) return null;

  const label = pinned.label;
  const open = (where?: CompanionWhere) => {
    if (opening) return;
    setOpening(true);
    void openPinnedConversation(undefined, { where })
      .then((refusal) => {
        if (refusal !== null) toast.error(refusal);
      })
      .finally(() => setOpening(false));
  };

  // Where it can open in several places, its menu offers those a press does not take.
  const placed = (button: ReactNode) =>
    others.length === 0 ? (
      button
    ) : (
      <ContextMenu>
        <ContextMenuTrigger asChild>{button}</ContextMenuTrigger>
        <ContextMenuContent>
          {others.map((other) => (
            <ContextMenuItem key={other} onSelect={() => open(other)}>
              {PLACE_WORDS[other]}
            </ContextMenuItem>
          ))}
        </ContextMenuContent>
      </ContextMenu>
    );

  if (collapsed) {
    return placed(
      <div className="flex shrink-0 justify-center border-border border-t p-1.5">
        <IconHint label={label} side="right">
          <Button
            type="button"
            variant="ghost"
            size={FOLD_STRIP.controlSize}
            aria-label={label}
            data-slot="pinned-companion-open"
            disabled={opening}
            onClick={() => open()}
          >
            <Pin aria-hidden="true" />
          </Button>
        </IconHint>
      </div>,
    );
  }

  return placed(
    <div className="border-border border-t px-2 py-1.5">
      <Button
        type="button"
        variant="ghost"
        size="sm"
        data-slot="pinned-companion-open"
        disabled={opening}
        title={label}
        className="w-full justify-start gap-2"
        onClick={() => open()}
      >
        <Pin aria-hidden="true" className="size-4 shrink-0" />
        <span className="min-w-0 truncate">{label}</span>
      </Button>
    </div>,
  );
}
